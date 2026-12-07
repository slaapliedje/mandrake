use mandrake_math::Fixed16;
use mandrake_sim::{CombatEvent, Simulation, UnitEntity};

use std::collections::HashMap;

use super::{
    MinimapStart, MinimapView, UnitPose, ViewGame, ViewMonster, ViewScenery, ViewUnit, WorldView,
};
use crate::corpse::LandscapeEdit;
use crate::interface_state;
use crate::map_load::LOCAL_PLAYER_TEAM;
use crate::media;
use crate::minimap;
use crate::object_history;
use crate::object_sprites::{DrawnObject, MonsterDraw, ObjectKind};
use crate::projfx_log::ProjfxLog;
use crate::scenery::SceneryObject;
use crate::sprite_manager::ClientSpriteManager;
use crate::unit_anim;
use crate::unit_billboards;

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
    alliances: mandrake_view::selection::state::Alliances,
    animator_ptr: usize,
    animator_gen: u64,
}

impl DrawnWorldCacheKey {
    fn of(
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &ClientSpriteManager,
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
            alliances: interface_state::game_alliances(w),
            animator_ptr: animator as *const unit_anim::UnitAnimator as usize,
            animator_gen: animator.generation(),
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

enum MonsterTickSlot {
    Static(Option<DrawnObject>),
    Dynamic(usize),
}

pub(crate) struct DrawnWorldCache {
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
}

impl DrawnWorldCache {
    fn build(
        key: DrawnWorldCacheKey,
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &ClientSpriteManager,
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
                    let live_views = sim.projectile_views();
                    let marker_views = object_history::marker_projectile_views(sim);
                    let mut base_objects =
                        Vec::with_capacity(live_views.len() + marker_views.len());
                    let mut moving_objects = Vec::new();
                    for (index, live_v) in live_views.iter().enumerate() {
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
                    }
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
        let units = live_unit_views(sim);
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
                    MonsterTickSlot::Static(unit_object(u, &hdr.game, animator, sprite_mgr))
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
        }
    }

    fn materialize(
        &self,
        sim: &Simulation,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &ClientSpriteManager,
    ) -> WorldView {
        let fraction = animator.fraction();
        let history_shape = object_history::shows_history_shape(fraction);
        let fade_copies = if history_shape {
            &self.fade_copies_history
        } else {
            &self.fade_copies_live
        };
        let mut objects = Vec::with_capacity(self.base_objects.len() + fade_copies.len());
        objects.extend_from_slice(&self.base_objects);
        for entry in &self.moving_objects {
            let obj = &mut objects[entry.index];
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
        }
        objects.extend_from_slice(fade_copies);

        let mut units = self.units.clone();
        for u in &mut units {
            if let Some(su) = sim.units.get(&u.id) {
                u.selected = su.selected;
            }
        }

        let mut monsters = Vec::with_capacity(self.monster_slots.len());
        for slot in &self.monster_slots {
            match slot {
                MonsterTickSlot::Static(Some(obj)) => monsters.push(obj.clone()),
                MonsterTickSlot::Static(None) => {}
                MonsterTickSlot::Dynamic(idx) => {
                    if let Some(obj) = unit_object(&units[*idx], &self.game, animator, sprite_mgr) {
                        monsters.push(obj);
                    }
                }
            }
        }

        WorldView {
            tick: self.tick,
            engine_stopped: self.engine_stopped,
            game: self.game.clone(),
            units,
            objects,
            parasites: self.parasites.clone(),
            monsters,
            origin: self.origin,
            minimap: self.minimap.clone(),
            blips: self.blips.clone(),
            sight: None,
        }
    }
}

pub(crate) fn drawn_world(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &ClientSpriteManager,
) -> WorldView {
    let key = DrawnWorldCacheKey::of(sim, animator, sprite_mgr);
    let mut cache = sprite_mgr.drawn_world_cache.borrow_mut();
    let entry = match cache.as_ref() {
        Some(c) if c.key == key => c,
        _ => cache.insert(DrawnWorldCache::build(key, sim, animator, sprite_mgr)),
    };
    entry.materialize(sim, animator, sprite_mgr)
}

pub(crate) fn drawn_units(
    sim: &Simulation,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &ClientSpriteManager,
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
    sprite_mgr: &ClientSpriteManager,
) -> Vec<DrawnObject> {
    world
        .units
        .iter()
        .filter_map(|u| unit_object(u, &world.game, animator, sprite_mgr))
        .collect()
}

pub(crate) fn world_view(sim: &Simulation, fraction: i32, trace: Option<&ProjfxLog>) -> WorldView {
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

pub(crate) fn units_view(sim: &Simulation) -> WorldView {
    WorldView {
        units: live_unit_views(sim),
        minimap: minimap_view(sim),
        blips: blip_monsters(&sim.engine),
        ..header(sim)
    }
}

pub(crate) fn header(sim: &Simulation) -> WorldView {
    let zero = sim.world_units_to_sim([0, 0, 0]);
    WorldView {
        tick: sim.current_tick,
        engine_stopped: sim.engine_stop.is_some(),
        game: game(sim),
        origin: [zero.x.to_f32(), zero.z.to_f32()],
        ..WorldView::default()
    }
}

pub(crate) fn game(sim: &Simulation) -> ViewGame {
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

fn underwater_game(sim: &Simulation) -> media::UnderwaterGame {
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
    units.sort_by_key(|u| u.id);
    let mut by_id: HashMap<u16, usize> = HashMap::with_capacity(sim.engine.monsters.len());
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

pub(crate) fn unit_view(sim: &Simulation, unit: &UnitEntity) -> ViewUnit {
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

pub(crate) fn unit_object(
    unit: &ViewUnit,
    game: &ViewGame,
    animator: &unit_anim::UnitAnimator,
    sprite_mgr: &ClientSpriteManager,
) -> Option<DrawnObject> {
    let visual = sprite_mgr.unit_visuals.get(&unit.archetype)?;
    let drawn = animator.drawn(unit);
    if drawn.hidden {
        return None;
    }
    let index = drawn
        .shape
        .map(|s| s.sequence)
        .filter(|i| visual.sequences.contains_key(i))
        .or_else(|| {
            visual
                .slot_index(unit.state_slot)
                .filter(|i| visual.sequences.contains_key(i))
        })?;
    let sequence = visual.sequences.get(&index)?;
    let scale = unit_billboards::unit_object_scale(unit, visual);
    let (hist_seq, live_seq, fraction) = drawn.bounds_sequences;
    let bounds = if hist_seq == live_seq {
        let s = live_seq
            .and_then(|i| visual.sequences.get(&i))
            .unwrap_or(sequence);
        mandrake_view::selection::ObjectBounds::from_sequence(s.object_bounds, scale as i16)
    } else {
        let of = |seq_idx: Option<usize>| {
            let s = seq_idx
                .and_then(|i| visual.sequences.get(&i))
                .unwrap_or(sequence);
            mandrake_view::selection::ObjectBounds::from_sequence(s.object_bounds, scale as i16)
        };
        crate::object_bounds::interpolated_bounds(of(hist_seq), of(live_seq), fraction)
    };
    let team = unit.monster.map_or(i16::from(unit.team), |m| m.team);
    let flags_8 = unit.monster.map_or(0, |m| m.flags_8);
    Some(DrawnObject {
        kind: ObjectKind::Dormant,
        object: unit.id as i32,
        world: drawn.world,
        position: drawn.position,
        velocity: drawn.motion.map_or([0; 3], |m| m.velocity),
        facing: drawn.facing,
        collection: unit.archetype,
        sequence: u8::try_from(index).ok().filter(|&s| s != 0xff)?,
        frame: drawn.shape.map_or(0, |s| s.frame as i32),
        view: drawn.shape.map_or(0, |s| s.view),
        scale: i32::from(scale),
        flags: drawn.flags,
        hidden: false,
        mirror_x: drawn.mirrored,
        mirror_y: false,
        permutation: unit.object.map_or(0, |o| o.permutation),
        player: -1,
        shading_slot: drawn.shape.map_or(0, |s| s.shading_slot),
        core: sprite_mgr.unit_core_ids.get(&unit.archetype).copied(),
        transfer: (0, 0, 0),
        monster: Some(MonsterDraw {
            id: unit.id,
            bob_height: drawn.bob_height,
            colour_row: unit.colour_row,
            bounds,
            still: drawn.motion.map_or(unit.still, |m| m.velocity == [0; 3]),
            definition_199: unit.monster.map_or(0, |m| m.definition_199),
            underwater: game.underwater.monster(team, flags_8),
            outer_ring: drawn.visibility.is_some_and(|v| !v.full),
        }),
    })
}

pub(crate) fn minimap_view(sim: &Simulation) -> Option<MinimapView> {
    let world = &sim.engine;
    Some(MinimapView {
        visibility: visibility_monsters(world),
        rules: game_blip_rules(world),
        local_team: local_team(world),
        game_options: world.game_options,
    })
}

pub(crate) fn scenery_view(
    world: &mandrake_sim::engine_rng::EngineWorld,
) -> impl Iterator<Item = ViewScenery> + '_ {
    world.scenery.iter().map(|s| ViewScenery {
        marker: s.marker,
        deleted: s.deleted,
        object: scenery_object(s, &world.flag_data),
    })
}

pub(crate) fn scenery_object(
    s: &mandrake_sim::engine_rng::EngineScenery,
    flags: &mandrake_sim::flags::FlagData,
) -> SceneryObject {
    SceneryObject {
        flag_team: (s.object.kind == mandrake_sim::flags::OBJECT_KIND_FLAG)
            .then(|| flags.flag(s.object.owner))
            .flatten()
            .map(|f| f.team),
        scale: s.object.scale.clamp(0, i32::from(u16::MAX)) as u16,
        frame: s.object.frame.max(0) as usize,
        view: usize::from(s.object.view),
        tick: s.object.tick,
        permutation: s.object.permutation,
        sequence: s.object.sequence,
        kind: s.object.kind,
    }
}

pub(crate) fn minimap_start(sim: &Simulation) -> Option<MinimapStart> {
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

pub(crate) fn team_blip_colors(players: &mandrake_sim::players::Players) -> Vec<[u16; 3]> {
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

pub use mandrake_sprites::visibility::{local_team, visibility_monsters};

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

pub(crate) fn landscape_edit(event: &CombatEvent, sim: &Simulation) -> Option<LandscapeEdit> {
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

impl super::pick::PickSim for Simulation {
    fn could_pick_up(&self, selection: &[u32], object: i32) -> Option<i16> {
        Simulation::could_pick_up(self, selection, object)
    }
}

impl super::pick::Myth2PickSim for Simulation {
    fn drawn_units(
        &self,
        animator: &unit_anim::UnitAnimator,
        sprite_mgr: &ClientSpriteManager,
    ) -> WorldView {
        drawn_units(self, animator, sprite_mgr)
    }

    fn drawn_objects(&self, fraction: i32, trace: Option<&ProjfxLog>) -> WorldView {
        world_view(self, fraction, trace)
    }

    fn monster_pick(&self, id: u32, selected: bool) -> crate::selection_input::MonsterPick {
        use crate::selection_rules;
        (selection_rules::monster_pick(&self.engine, id, selected)).unwrap_or_else(|| {
            let own = self
                .units
                .get(&id)
                .is_some_and(|u| i16::from(u.team) == LOCAL_PLAYER_TEAM);
            selection_rules::fallback_pick(id, own, selected)
        })
    }

    fn under_media(&self, id: u32, margin: i32) -> Option<bool> {
        let w = &self.engine;
        let i = w.monster_index_by_identifier(id as u16)?;
        Some(crate::selection_rules::under_media(w, i, margin))
    }

    fn band_eligible(&self, id: u32) -> bool {
        crate::selection_rules::band_eligible(&self.engine, id)
    }

    fn same_type_flood(&self, base: u32) -> Vec<u32> {
        crate::selection_rules::engine_same_type_flood(&self.engine, base)
    }

    fn all_controlled(&self, selection: &[u32]) -> bool {
        crate::selection_rules::all_controlled(&self.engine, selection)
    }

    fn special_against_friendlies(&self, selection: &[u32]) -> Vec<u32> {
        let w = &self.engine;
        selection
            .iter()
            .copied()
            .filter(|&id| {
                w.monster_index_by_identifier(id as u16).is_some_and(|i| {
                    crate::command_bar::special_against_friendlies(w, i).unwrap_or(false)
                })
            })
            .collect()
    }

    fn unit_location(&self, id: u32) -> Option<(i32, i32)> {
        if let Some(i) = self.engine.monster_index_by_identifier(id as u16) {
            return Some(self.engine.monsters[i].position);
        }
        let u = self.units.get(&id)?;
        Some(self.world_to_command_point(u.position))
    }

    fn command_point(&self, [x, y, z]: [f32; 3]) -> (i32, i32) {
        self.world_to_command_point(mandrake_math::Vec3Fixed::new(
            Fixed16::from_f32(x),
            Fixed16::from_f32(y),
            Fixed16::from_f32(z),
        ))
    }

    fn drawn_models<'a>(
        &'a self,
        region: &mandrake_view::view_region::ViewRegion,
        map: &'a media::MapMedia,
        _mesh_tag: &mandrake_tag::MeshTag,
    ) -> Vec<(
        &'a mandrake_view::model_surfaces::EngineGeometry,
        &'a mandrake_tag::model_hit::ModelPlacement,
    )> {
        let w = &self.engine;
        let frames = w.model_animations.frames();
        let width = w.cells.width;
        let mut seen = vec![false; w.models.len()];
        let mut drawn = Vec::new();
        for row in region.first_row..region.last_row {
            let Some((first, last)) = region.span(row) else {
                continue;
            };
            for col in i32::from(first)..i32::from(last) {
                let Some(&m) = w.cells.models.get((row * width + col) as usize) else {
                    continue;
                };
                let Some(record) = usize::try_from(m).ok().and_then(|i| w.models.get(i)) else {
                    continue;
                };
                if std::mem::replace(&mut seen[m as usize], true) {
                    continue;
                }
                let geometry = match frames.iter().find(|f| f.model == m) {
                    Some(f) => map.animation_frame_geometry(f.marker, f.frame),
                    None => map.placed_model_geometry(&record.placement),
                };
                if let Some(geometry) = geometry {
                    drawn.push((geometry, &record.placement));
                }
            }
        }
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;

    #[test]
    fn observer_underwater_game_passes_minus_one_local_team() {
        let mut sim = Simulation::command_line_game(1);
        sim.engine.mode = 1;
        sim.engine.local_player = -1;
        let ug = underwater_game(&sim);
        assert_eq!(ug.mode, 1);
        assert_eq!(ug.local_team, -1);
        assert_eq!(ug.monster(2, 0), media::UnderwaterVisibility::Visible);
    }

    #[test]
    fn morphed_unit_view_uses_morphed_archetype_colour_row_and_permutation() {
        let mut sim = Simulation::command_line_game(1);
        let orig = FourCC(*b"m&7v");
        let morphed = FourCC(*b"m&7u");
        let id = sim.spawn_unit_with_id(10001, orig, 0, mandrake_math::Vec3Fixed::ZERO);
        let mut obj = mandrake_sim::engine_rng::EngineObject::new(0, FourCC(*b"MMCr"));
        obj.permutation = 0;
        let mut mon = mandrake_sim::engine_rng::EngineMonster {
            index: 0,
            identifier: 10001,
            first_draw: 0,
            definition: 0,
            object: obj,
            mode: 1,
            anim_state: 0x1a,
            speed: 19,
            position: (0, 0),
            flags: 0,
            flags_8: 0x1000_0000,
            neighbours: 0,
            impassable: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            formation: Default::default(),
            cell_link: 0,
            flying_height: 0,
        };
        mon.object.permutation = 0;
        sim.engine.monsters.push(mon);
        sim.engine.combat_mut(0).unit = (u32::from_be_bytes(orig.0), 0);
        sim.engine.morphed_units.insert(
            0,
            mandrake_sim::engine_rng::MorphedUnitState {
                unit: morphed,
                original_core: Some(FourCC(*b"m&7e")),
                original_collection: FourCC(*b"MMSw"),
                original_permutation: 2,
            },
        );
        if let Some(u) = sim.units.get_mut(&id) {
            u.engine_object = Some(mandrake_sim::EngineUnitObject {
                scale: 0x100,
                vitality: 100,
                permutation: 2,
            });
        }
        let view = unit_view(&sim, &sim.units[&id]);
        assert_eq!(view.archetype, morphed);
        assert_eq!(view.colour_row, Some((morphed, 0)));
        assert_eq!(view.object.unwrap().permutation, 0);
    }
}
