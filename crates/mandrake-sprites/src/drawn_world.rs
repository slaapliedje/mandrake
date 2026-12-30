//! The sim read once a frame into what the sprite path draws: the world view, units, monsters,
//! moving projectiles, parasites (cached per tick in `DrawnWorldCache`), and the landscape edits
//! that combat events make.

use mandrake_math::Fixed16;
use mandrake_sim::{CombatEvent, Simulation, UnitEntity};

use crate::corpse::LandscapeEdit;
use crate::interface_state;
use crate::media;
use crate::object_history;
use crate::object_sprites::DrawnObject;
use crate::projfx_log::ProjfxLog;
use crate::sprite_manager::SpriteManager;
use crate::unit_anim;
use crate::visibility as minimap;
use crate::world_view::{
    MinimapStart, MinimapView, UnitPose, ViewGame, ViewMonster, ViewScenery, ViewUnit, WorldView,
};

#[derive(Clone, PartialEq, Eq)]
struct DrawnWorldCacheKey {
    sim_ptr: usize,
    tick: u32,
    rng_state: u32,
    engine_stopped: bool,
    trace_present: bool,
    units_len: usize,
    monsters_len: usize,
    dormant_len: usize,
    flights_len: usize,
    projectiles_len: usize,
    fade_records_len: usize,
    object_history_len: usize,
    local_player: i16,
    mode: i16,
    game_type: i16,
    game_options: u32,
    // The sim's own alliance rows: comparing them needs no table (`game_alliances` built one
    // for every frame's key).
    alliances: mandrake_sim::ally::AllianceView,
    animator_ptr: usize,
    animator_gen: u64,
    /// The view the objects were culled for.
    culled: Option<[u32; 16]>,
}

/// Which units and objects a client draws: those whose position `keep` accepts.
#[derive(Clone, Copy)]
pub struct Cull<'a> {
    keep: &'a dyn Fn([f32; 3]) -> bool,
    /// The view `keep` stands for: the same bits, the same answers.
    view: [u32; 16],
}

impl<'a> Cull<'a> {
    /// `keep` must depend on nothing but `view`.
    pub fn new(keep: &'a dyn Fn([f32; 3]) -> bool, view: &mandrake_view::camera::Mat4) -> Self {
        let mut bits = [0; 16];
        for (b, v) in bits.iter_mut().zip(view.cols.as_flattened()) {
            *b = v.to_bits();
        }
        Self { keep, view: bits }
    }
}

impl DrawnWorldCacheKey {
    fn of(
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &SpriteManager,
        culled: Option<[u32; 16]>,
    ) -> Self {
        let w = &sim.engine;
        Self {
            sim_ptr: sim as *const Simulation as usize,
            tick: sim.current_tick,
            rng_state: sim.rng.state,
            engine_stopped: sim.engine_stop.is_some(),
            trace_present: sprite_mgr.projfx_log.is_some(),
            units_len: sim.units.len(),
            monsters_len: w.monsters.len(),
            dormant_len: sim.combat.flight.dormant.len(),
            flights_len: sim.combat.flight.flights.len(),
            projectiles_len: w.projectiles.len(),
            fade_records_len: w.fade_records.len(),
            object_history_len: w.object_history.len(),
            local_player: w.local_player,
            mode: w.mode,
            game_type: w.game_type,
            game_options: w.game_options,
            alliances: w.alliance_view(),
            animator_ptr: animator as *const unit_anim::UnitAnimator as usize,
            animator_gen: animator.generation(),
            culled,
        }
    }
}

struct MovingProjectileShape {
    collection: mandrake_common::FourCC,
    sequence: u8,
    frame: i32,
    view: u8,
    permutation: i16,
    shading_slot: u8,
    core: Option<mandrake_common::FourCC>,
}

struct MovingProjectileEntry {
    index: usize,
    history_motion: object_history::ObjectMotion,
    live_motion: object_history::ObjectMotion,
    history_shape: MovingProjectileShape,
    live_shape: MovingProjectileShape,
    motion_differs: bool,
    shape_differs: bool,
}

/// A live unit in a culled build (`drawn_world_kept_into` with a filter): its view and drawn
/// object are made only on frames that keep it.
struct CulledUnit {
    id: u32,
    position: [f32; 3],
    /// Whether its drawn object changes within the tick, and that object when it does not.
    varies: std::cell::OnceCell<bool>,
    object: std::cell::OnceCell<Option<DrawnObject>>,
}

enum MonsterTickSlot {
    /// The same for the whole tick: made at the first frame that draws it (from the cache's own
    /// copy of the unit), then reused.
    Static(usize, std::cell::OnceCell<Option<DrawnObject>>),
    Dynamic(usize),
}

/// Appends the objects `kept` accepts, a block copy for each run of them (an iterator moves each
/// object through temporaries, a memcpy call each on the 68k).
fn push_kept_objects(
    out: &mut Vec<DrawnObject>,
    objects: &[DrawnObject],
    kept: &impl Fn(&DrawnObject) -> bool,
) {
    for run in objects.split(|o| !kept(o)) {
        if !run.is_empty() {
            out.extend_from_slice(run);
        }
    }
}

pub struct DrawnWorldCache {
    key: DrawnWorldCacheKey,
    tick: u32,
    engine_stopped: bool,
    game: ViewGame,
    origin: [f32; 2],
    units: Vec<ViewUnit>,
    minimap: Option<MinimapView>,
    blips: Vec<minimap::BlipMonster>,
    parasites: Vec<(u32, DrawnObject)>,
    base_objects: Vec<DrawnObject>,
    moving_objects: Vec<MovingProjectileEntry>,
    fade_copies_history: Vec<DrawnObject>,
    fade_copies_live: Vec<DrawnObject>,
    monster_slots: Vec<MonsterTickSlot>,
    /// In a culled build, every live unit in id order; `units` and `monster_slots` are empty.
    culled: Vec<CulledUnit>,
}

impl DrawnWorldCache {
    fn build(
        key: DrawnWorldCacheKey,
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &SpriteManager,
        cull: Option<Cull<'_>>,
    ) -> Self {
        let trace = sprite_mgr.projfx_log.as_ref();
        let (base_objects, moving_objects, fade_copies_history, fade_copies_live, parasites) =
            match trace {
                Some(t) => {
                    let objs = t
                        .objects_at(sim.current_tick)
                        .iter()
                        .map(|v| {
                            let mut obj = DrawnObject::from(v);
                            if obj.core.is_none() {
                                obj.core =
                                    sprite_mgr.collection_cores.get(&obj.collection).copied();
                            }
                            obj
                        })
                        .collect();
                    (objs, Vec::new(), Vec::new(), Vec::new(), Vec::new())
                }
                None => {
                    let marker_views = object_history::marker_projectile_views(sim);
                    let mut base_objects =
                        Vec::with_capacity(key.flights_len + key.dormant_len + marker_views.len());
                    let mut moving_objects = Vec::new();
                    // Most objects of a battle lie off screen: they are left out before their
                    // views are made. One that moves is kept if either end of its tick is near.
                    let near_at = |world: [i32; 3]| {
                        cull.is_none_or(|c| {
                            let p = sim.world_units_to_sim(world);
                            (c.keep)([p.x.to_f32(), p.y.to_f32(), p.z.to_f32()])
                        })
                    };
                    let near = |object: i32, world: [i32; 3]| {
                        near_at(world)
                            || sim
                                .engine
                                .object_history
                                .get(&object)
                                .is_some_and(|h| h.position != world && near_at(h.position))
                    };
                    sim.each_projectile_view(near, |live_v| {
                        let index = base_objects.len();
                        if let Some(h) = sim.engine.object_history.get(&live_v.object) {
                            let history_motion = object_history::ObjectMotion {
                                world: h.position,
                                velocity: h.velocity,
                                facing: h.facing,
                                elevation: h.elevation,
                                scale: h.scale as i16,
                            };
                            let live_motion = object_history::ObjectMotion {
                                world: live_v.world,
                                velocity: live_v.velocity,
                                facing: live_v.facing,
                                elevation: live_v.elevation,
                                scale: live_v.scale as i16,
                            };
                            let motion_differs = history_motion != live_motion;
                            let shape_differs = h.collection != live_v.collection
                                || h.sequence != live_v.sequence
                                || i32::from(h.frame) != i32::from(live_v.frame)
                                || h.view != live_v.view
                                || h.permutation != live_v.permutation
                                || h.shading_slot != live_v.shading_slot
                                || h.core != live_v.core;
                            if motion_differs || shape_differs {
                                moving_objects.push(MovingProjectileEntry {
                                    index,
                                    history_motion,
                                    live_motion,
                                    history_shape: MovingProjectileShape {
                                        collection: h.collection,
                                        sequence: h.sequence,
                                        frame: i32::from(h.frame),
                                        view: h.view,
                                        permutation: h.permutation,
                                        shading_slot: h.shading_slot,
                                        core: h.core,
                                    },
                                    live_shape: MovingProjectileShape {
                                        collection: live_v.collection,
                                        sequence: live_v.sequence,
                                        frame: i32::from(live_v.frame),
                                        view: live_v.view,
                                        permutation: live_v.permutation,
                                        shading_slot: live_v.shading_slot,
                                        core: live_v.core,
                                    },
                                    motion_differs,
                                    shape_differs,
                                });
                            }
                        }
                        base_objects.push(DrawnObject::from(live_v));
                    });
                    base_objects.extend(marker_views.iter().map(DrawnObject::from));
                    let fade_copies_history = sim
                        .drawn_fade_copy_views()
                        .iter()
                        .map(DrawnObject::from)
                        .collect();
                    let fade_copies_live = sim
                        .fade_copy_views()
                        .iter()
                        .map(DrawnObject::from)
                        .collect();
                    let parasites = object_history::parasite_views(sim)
                        .iter()
                        .map(|p| (p.host, DrawnObject::from(&p.view)))
                        .collect();
                    (
                        base_objects,
                        moving_objects,
                        fade_copies_history,
                        fade_copies_live,
                        parasites,
                    )
                }
            };
        let (units, culled) = if key.culled.is_some() {
            let mut live: Vec<&UnitEntity> = sim.units.values().filter(|u| u.is_alive()).collect();
            crate::idmap::sort_by_id(&mut live, |u| u.id);
            let culled = live
                .iter()
                .map(|u| CulledUnit {
                    id: u.id,
                    position: u.position(),
                    varies: std::cell::OnceCell::new(),
                    object: std::cell::OnceCell::new(),
                })
                .collect();
            (Vec::new(), culled)
        } else {
            (live_unit_views(sim), Vec::new())
        };
        let minimap = minimap_view(sim);
        let blips = blip_monsters(&sim.engine);
        let hdr = header(sim);
        let monster_slots = units
            .iter()
            .enumerate()
            .map(|(idx, u)| {
                if animator.varies_with_fraction(u.id) {
                    MonsterTickSlot::Dynamic(idx)
                } else {
                    MonsterTickSlot::Static(idx, std::cell::OnceCell::new())
                }
            })
            .collect();
        Self {
            key,
            tick: hdr.tick,
            engine_stopped: hdr.engine_stopped,
            game: hdr.game,
            origin: hdr.origin,
            units,
            minimap,
            blips,
            parasites,
            base_objects,
            moving_objects,
            fade_copies_history,
            fade_copies_live,
            monster_slots,
            culled,
        }
    }

    fn materialize(
        &self,
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &SpriteManager,
        cull: Option<Cull<'_>>,
        out: &mut WorldView,
    ) {
        let keep = cull.map(|c| c.keep);
        let fraction = animator.fraction();
        let history_shape = object_history::shows_history_shape(fraction);
        let fade_copies = if history_shape {
            &self.fade_copies_history
        } else {
            &self.fade_copies_live
        };
        let objects = &mut out.objects;
        objects.clear();
        // Objects (projectiles, effects) far off screen make no sprites either: 10la keeps 200-400
        // splashes in flight, and building each one's sprite dominated the V4's frame.
        let kept = |o: &DrawnObject| keep.is_none_or(|keep| keep(o.position));
        // The objects that move or change within the tick, in the order of `base_objects`.
        let mut next = 0;
        for entry in &self.moving_objects {
            let still = &self.base_objects[next..entry.index];
            push_kept_objects(objects, still, &kept);
            next = entry.index + 1;
            let mut obj = self.base_objects[entry.index];
            if entry.shape_differs {
                let s = if history_shape {
                    &entry.history_shape
                } else {
                    &entry.live_shape
                };
                obj.collection = s.collection;
                obj.sequence = s.sequence;
                obj.frame = s.frame;
                obj.view = s.view;
                obj.permutation = s.permutation;
                obj.shading_slot = s.shading_slot;
                obj.core = s.core;
            }
            if entry.motion_differs {
                let m = object_history::ObjectMotion::interpolated(
                    &entry.history_motion,
                    &entry.live_motion,
                    fraction,
                );
                obj.world = m.world;
                let p = sim.world_units_to_sim(m.world);
                obj.position = [p.x.to_f32(), p.y.to_f32(), p.z.to_f32()];
                obj.velocity = m.velocity;
                obj.facing = m.facing;
                obj.scale = i32::from(m.scale);
            }
            if kept(&obj) {
                objects.push(obj);
            }
        }
        push_kept_objects(objects, &self.base_objects[next..], &kept);
        push_kept_objects(objects, fade_copies, &kept);

        let units = &mut out.units;
        units.clear();
        units.extend_from_slice(&self.units);
        for u in units.iter_mut() {
            if let Some(su) = sim.units.get(&u.id) {
                u.selected = su.selected;
            }
        }

        let monsters = &mut out.monsters;
        monsters.clear();
        if let Some(keep) = keep {
            for c in &self.culled {
                if !keep(c.position) {
                    continue;
                }
                let Some(su) = sim.units.get(&c.id) else {
                    continue;
                };
                let id = c.id as u16;
                let index = (id != 0)
                    .then(|| sim.engine.monster_index_by_identifier(id))
                    .flatten();
                let u = unit_view_with_index(sim, su, index);
                units.push(u);
                if *c.varies.get_or_init(|| animator.varies_with_fraction(c.id)) {
                    monsters.extend(unit_object(&u, &self.game, animator, sprite_mgr));
                } else {
                    let obj = c
                        .object
                        .get_or_init(|| unit_object(&u, &self.game, animator, sprite_mgr));
                    monsters.extend(obj.iter().copied());
                }
            }
        }
        for slot in &self.monster_slots {
            let idx = match slot {
                MonsterTickSlot::Static(idx, _) | MonsterTickSlot::Dynamic(idx) => *idx,
            };
            if keep.is_some_and(|k| !k(units[idx].position)) {
                continue;
            }
            match slot {
                MonsterTickSlot::Static(idx, obj) => {
                    let obj = obj.get_or_init(|| {
                        unit_object(&self.units[*idx], &self.game, animator, sprite_mgr)
                    });
                    monsters.extend(obj.iter().copied());
                }
                MonsterTickSlot::Dynamic(idx) => {
                    if let Some(obj) = unit_object(&units[*idx], &self.game, animator, sprite_mgr) {
                        monsters.push(obj);
                    }
                }
            }
        }

        out.tick = self.tick;
        out.engine_stopped = self.engine_stopped;
        out.game.clone_from(&self.game);
        out.parasites.clear();
        out.parasites.extend_from_slice(&self.parasites);
        out.origin = self.origin;
        out.minimap.clone_from(&self.minimap);
        out.blips.clear();
        out.blips.extend_from_slice(&self.blips);
        out.sight = None;
    }
}

pub fn drawn_world(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> WorldView {
    drawn_world_kept(sim, animator, sprite_mgr, None)
}

/// As [`drawn_world`], but with only the units and objects `cull` keeps, and
/// the units' monsters (a client that culls off-screen units before drawing them: their views and
/// drawn objects are then not made at all).
pub fn drawn_world_kept(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &SpriteManager,
    cull: Option<Cull<'_>>,
) -> WorldView {
    let mut out = WorldView::default();
    drawn_world_kept_into(sim, animator, sprite_mgr, cull, &mut out);
    out
}

/// As [`drawn_world_kept`], but refilling `out`, whose lists keep their allocations from frame to
/// frame (a client that keeps one `WorldView`: no allocation, one block copy a list).
pub fn drawn_world_kept_into(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &SpriteManager,
    cull: Option<Cull<'_>>,
    out: &mut WorldView,
) {
    let key = DrawnWorldCacheKey::of(sim, animator, sprite_mgr, cull.map(|c| c.view));
    let mut cache = sprite_mgr.drawn_world_cache.borrow_mut();
    let entry = match cache.as_ref() {
        Some(c) if c.key == key => c,
        _ => cache.insert(DrawnWorldCache::build(key, sim, animator, sprite_mgr, cull)),
    };
    entry.materialize(sim, animator, sprite_mgr, cull, out);
}

pub fn drawn_units(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> WorldView {
    let mut world = WorldView {
        units: live_unit_views(sim),
        ..header(sim)
    };
    world.monsters = monsters(&world, animator, sprite_mgr);
    world
}

fn monsters(
    world: &WorldView,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &SpriteManager,
) -> Vec<DrawnObject> {
    world
        .units
        .iter()
        .filter_map(|u| unit_object(u, &world.game, animator, sprite_mgr))
        .collect()
}

pub fn world_view(sim: &Simulation, fraction: i32, trace: Option<&ProjfxLog>) -> WorldView {
    let objects = match trace {
        Some(t) => t.objects_at(sim.current_tick),
        None => object_history::drawn_projectile_views(sim, fraction),
    };
    let parasites = if trace.is_some() {
        Vec::new()
    } else {
        object_history::parasite_views(sim)
            .iter()
            .map(|p| (p.host, DrawnObject::from(&p.view)))
            .collect()
    };
    WorldView {
        objects: objects
            .iter()
            .map(|v| {
                let mut obj = DrawnObject::from(v);
                if trace.is_some() && obj.core.is_none() {
                    obj.core = sim.engine.collection_core(obj.collection);
                }
                obj
            })
            .collect(),
        parasites,
        ..units_view(sim)
    }
}

pub fn units_view(sim: &Simulation) -> WorldView {
    WorldView {
        units: live_unit_views(sim),
        minimap: minimap_view(sim),
        blips: blip_monsters(&sim.engine),
        ..header(sim)
    }
}

pub fn header(sim: &Simulation) -> WorldView {
    let zero = sim.world_units_to_sim([0, 0, 0]);
    WorldView {
        tick: sim.current_tick,
        engine_stopped: sim.engine_stop.is_some(),
        game: game(sim),
        origin: [zero.x.to_f32(), zero.z.to_f32()],
        ..WorldView::default()
    }
}

pub fn game(sim: &Simulation) -> ViewGame {
    let context = mandrake_view::selection::state::GameContext {
        game_mode: sim.engine.mode as u16,
        game_type: sim.engine.game_type as u16,
        local_team: sim.engine.local_team(),
        local_player: sim.engine.local_player as i8,
        controllable_flag: sim
            .engine
            .players
            .local_without_team(sim.engine.local_player),
    };
    ViewGame {
        context,
        alliances: interface_state::game_alliances(&sim.engine),

        underwater: underwater_game(sim),
    }
}

pub fn underwater_game(sim: &Simulation) -> media::UnderwaterGame {
    let options = sim
        .game_setup
        .as_ref()
        .map_or(mandrake_sim::players::COMMAND_LINE_GAME_OPTIONS, |s| {
            s.options
        });
    media::UnderwaterGame {
        local_team: sim.engine.local_team(),
        mode: sim.engine.mode,
        game_options_high: (options >> 16) as u16,
    }
}

fn live_unit_views(sim: &Simulation) -> Vec<ViewUnit> {
    let mut units: Vec<&UnitEntity> = sim.units.values().filter(|u| u.is_alive()).collect();
    crate::idmap::sort_by_id(&mut units, |u| u.id);
    let mut by_id: crate::fasthash::FastMap<u16, usize> =
        crate::fasthash::FastMap::with_capacity_and_hasher(
            sim.engine.monsters.len(),
            Default::default(),
        );
    for (i, m) in sim.engine.monsters.iter().enumerate() {
        let id = m.identifier as u16;
        if id != 0 {
            by_id.entry(id).or_insert(i);
        }
    }
    units
        .into_iter()
        .map(|u| {
            let id = u.id as u16;
            let index = (id != 0).then(|| by_id.get(&id).copied()).flatten();
            unit_view_with_index(sim, u, index)
        })
        .collect()
}

pub fn unit_view(sim: &Simulation, unit: &UnitEntity) -> ViewUnit {
    let index = sim.engine.monster_index_by_identifier(unit.id as u16);
    unit_view_with_index(sim, unit, index)
}

fn unit_view_with_index(sim: &Simulation, unit: &UnitEntity, index: Option<usize>) -> ViewUnit {
    let w = &sim.engine;
    let monster = index.map(|i| {
        let m = &w.monsters[i];
        let def = w.monster_definitions.get(m.definition);
        ViewMonster {
            team: m.team,
            owner: m.owner,
            flags: m.flags,
            flags_8: m.flags_8,
            definition_199: def.map_or(0, |d| d.field_199),
            mana: def.map(|d| (w.combat(i).mana, d.ai.word(0x214), d.ai.byte_198)),
        }
    });
    let morphed = index.and_then(|i| w.morphed_units.get(&i).map(|s| s.unit));
    let archetype = morphed.unwrap_or(unit.archetype);
    let colour_row = u16::try_from(unit.id).ok().and_then(|_| {
        let i = index?;
        if let Some(u) = morphed {
            Some((u, w.monsters[i].owner))
        } else {
            let (tag, player) = w.combat(i).unit;
            Some((mandrake_common::FourCC::new(tag.to_be_bytes()), player))
        }
    });
    let mut object = unit.object();
    if let (Some(o), Some(i)) = (object.as_mut(), index) {
        o.permutation = w.monsters[i].object.permutation;
    }
    ViewUnit {
        id: unit.id,
        archetype,
        team: unit.team,
        selected: unit.selected,
        position: unit.position(),
        engine_facing: unit.engine_facing(),
        state_slot: unit.state_slot(),
        still: unit.velocity.x == Fixed16::ZERO
            && unit.velocity.y == Fixed16::ZERO
            && unit.velocity.z == Fixed16::ZERO,
        health: unit.health.to_f32(),
        max_health: unit.max_health.to_f32(),
        object,
        monster,
        colour_row,
        pick: None,
    }
}

pub fn minimap_view(sim: &Simulation) -> Option<MinimapView> {
    let world = &sim.engine;
    Some(MinimapView {
        visibility: visibility_monsters(world),
        rules: game_blip_rules(world),
        local_team: local_team(world),
        game_options: world.game_options,
    })
}

pub fn scenery_view(
    world: &mandrake_sim::engine_rng::EngineWorld,
) -> impl Iterator<Item = ViewScenery> + '_ {
    world.scenery.iter().map(|s| ViewScenery {
        marker: s.marker,
        deleted: s.deleted,
        object: scenery_object(s, &world.flag_data),
    })
}

pub use crate::scenery::scenery_object;
pub use crate::unit_billboards::unit_object;

pub fn minimap_start(sim: &Simulation) -> Option<MinimapStart> {
    let world = &sim.engine;
    if std::env::var("MYTH2_MINIMAP_DUMP").is_ok() {
        for (i, m) in world.monsters.iter().enumerate() {
            let d = &world.monster_definitions[m.definition];
            eprintln!(
                "MM monster {i} id {} def {} team {} owner {} pos {:?} flags {:#x}/{:#x} class {} defflags {:#x} stencil {} obj {}",
                m.identifier,
                d.tag,
                m.team,
                m.owner,
                m.position,
                m.flags,
                m.flags_8,
                d.field_1b6,
                d.flags,
                d.ai.word(0x1f0),
                m.object.index
            );
        }
        eprintln!(
            "MM local team {} player {} mode {} opts {:#x}",
            local_team(world),
            world.local_player,
            world.mode,
            world.game_options
        );
    }
    Some(MinimapStart {
        mesh_cells: world.mesh_cells,
        team_colors: team_blip_colors(&world.players),
        team_mode: team_mode_for_new_game(world),
        view: minimap_view(sim)?,
    })
}

pub fn team_blip_colors(players: &mandrake_sim::players::Players) -> Vec<[u16; 3]> {
    let claimed: Vec<Option<[u16; 3]>> = players
        .teams
        .iter()
        .map(|t| {
            usize::try_from(t.player)
                .ok()
                .and_then(|p| players.colors.get(p))
                .map(|c| [c[0][0], c[0][1], c[0][2]])
        })
        .collect();
    minimap::team_blip_colors(&claimed)
}

pub use crate::visibility::{local_team, visibility_monsters};

pub fn solo_replay(world: &mandrake_sim::engine_rng::EngineWorld) -> bool {
    world.replay.is_some_and(|r| r.solo)
}

pub fn team_mode_for_new_game(world: &mandrake_sim::engine_rng::EngineWorld) -> bool {
    (world.mode == 0 && !solo_replay(world)) || (world.mode == 1 && local_team(world) == -1)
}

pub fn blip_monsters(world: &mandrake_sim::engine_rng::EngineWorld) -> Vec<minimap::BlipMonster> {
    world
        .monsters
        .iter()
        .map(|m| {
            let def = world.monster_definitions.get(m.definition);
            minimap::BlipMonster {
                used: m.identifier != 0,
                flag_7_40: m.flags & 0x4000_0000 != 0,
                flag_7_10: m.flags & 0x1000_0000 != 0,
                flag_9_10: m.flags_8 & 0x1000 != 0,
                flag_9_20: m.flags_8 & 0x2000 != 0,
                team: m.team,
                owner: m.owner,
                definition_flags: def.map_or(0, |d| d.flags),
                class: def.map_or(0, |d| d.field_1b6),
                object: m.object.index,
                object_flags: m.object.flags,
                object_33: m.object.sub_kind,
                position: m.position,
            }
        })
        .collect()
}

pub fn game_blip_rules(world: &mandrake_sim::engine_rng::EngineWorld) -> minimap::BlipRules {
    minimap::BlipRules {
        mode: world.mode,
        game_type: world.game_type,
        game_options: world.game_options,
        local_team: local_team(world),
        local_player: world.local_player,
        team_mode: false,
        solo_replay: solo_replay(world),
        allied_selectable: false,
        alliances: world.alliance_view(),
    }
}

const PROJECTILE_FLAG_BLOODY: u32 = 0x8000;

pub fn landscape_edit(event: &CombatEvent, sim: &Simulation) -> Option<LandscapeEdit> {
    match event {
        CombatEvent::StainMesh { stain, .. } => Some(LandscapeEdit::Stain(*stain)),
        CombatEvent::Footstep { point, .. } => Some(LandscapeEdit::Footstep { point: *point }),
        CombatEvent::ProjectileDetonated {
            tick,
            definition,
            position,
            ..
        } => {
            let flags = sim.engine.catalog.projectiles.get(definition)?.flags;
            (flags & PROJECTILE_FLAG_BLOODY != 0).then(|| LandscapeEdit::Bloody {
                tick: *tick,
                point: sim.world_to_command_point(*position),
            })
        }
        _ => None,
    }
}
