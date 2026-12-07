mod actions;
pub mod attack;
mod attacks;
mod carried_objects;
pub mod combat;
pub mod commands;
pub mod damage;
pub mod data;
pub mod draw_site;
pub mod flags;
#[cfg(test)]
mod flags_tests;
mod geometry_filter;
pub mod group_actions;
pub mod groups;
pub mod invisible;
mod knock_down;
pub mod knot;
pub mod legion;
pub mod lightning;
mod lightning_action;
pub mod local_groups;
pub mod map_actions;
pub mod mesh_effects;
pub mod model_effects;
mod models;
pub mod monsters;
mod move_marker_action;
mod movement;
pub mod net_commands;
pub mod net_game;
#[cfg(test)]
mod net_game_tests;
pub mod objects;
pub mod obstacles;
pub mod particles;
pub mod paths;
pub mod player_colours;
pub mod procs;
pub mod projectiles;
pub mod rng;
mod setup;
mod shaman;
pub mod sight;
pub mod sniffing;
pub mod sounds;
pub mod stains;
pub mod statistics;
pub mod suicide;
mod targets;
mod tc2_trace;
pub mod terrain;
#[cfg(test)]
#[path = "../../mandrake-common/tests/support/require_data.rs"]
pub(crate) mod test_data;
pub mod tracking;
pub mod trig;

use std::collections::HashMap;
use std::path::Path;

use mandrake_common::FourCC;

pub use actions::{Meander, Order};
pub use data::TflData;
pub use local_groups::{LocalGroupObject, LocalGroupSource, LocalGroupStart, LocalGroupTarget};
pub use models::ModelInstance;
pub use monsters::TflMonster;
pub use objects::TflObject;
pub use player_colours::{GameColours, game_colours, set_game_colours};
pub use projectiles::{ColourSource, TflProjectile};
pub use rng::{Draw, TflRng};
pub use setup::{MonsterInitializer, UnitCopy, film_monster_initializers};
pub use sounds::{SoundEvent, SoundKind, SoundSource};
pub use stains::{Blood, Footprint, Mark, Stain};

pub use mandrake_common::Stop;

pub(crate) mod be {
    #[inline]
    pub fn u16_at(b: &[u8], o: usize) -> Option<u16> {
        b.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
    }

    #[inline]
    pub fn i16_at(b: &[u8], o: usize) -> Option<i16> {
        u16_at(b, o).map(|v| v as i16)
    }

    #[inline]
    pub fn u32_at(b: &[u8], o: usize) -> Option<u32> {
        b.get(o..o + 4)
            .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    pub fn i32_at(b: &[u8], o: usize) -> Option<i32> {
        u32_at(b, o).map(|v| v as i32)
    }
}

pub fn film_difficulty(film: &[u8]) -> Result<i16, Stop> {
    be::u32_at(film, 0x30)
        .and_then(|d| be::i16_at(film, d as usize + 0x34))
        .ok_or_else(|| Stop::new(draw_site::FILM_HEADER_SHORT, "film header too short"))
}

pub fn film_game_options(film: &[u8]) -> Result<u32, Stop> {
    be::u32_at(film, 0x30)
        .and_then(|d| be::u32_at(film, d as usize + 0x28))
        .ok_or_else(|| Stop::new(draw_site::FILM_HEADER_SHORT, "film header too short"))
}

#[derive(Debug, PartialEq, Eq)]
pub struct SharedVec<T>(std::sync::Arc<Vec<T>>);

impl<T> Default for SharedVec<T> {
    fn default() -> Self {
        Self(std::sync::Arc::new(Vec::new()))
    }
}

impl<T> SharedVec<T> {
    pub fn new(data: Vec<T>) -> Self {
        Self(std::sync::Arc::new(data))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Clone for SharedVec<T> {
    fn clone(&self) -> Self {
        Self(std::sync::Arc::clone(&self.0))
    }
}

impl<T> From<Vec<T>> for SharedVec<T> {
    fn from(data: Vec<T>) -> Self {
        Self::new(data)
    }
}

impl<T> std::ops::Deref for SharedVec<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: Clone> std::ops::DerefMut for SharedVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        std::sync::Arc::make_mut(&mut self.0)
    }
}

impl<T> AsRef<[T]> for SharedVec<T> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}

pub struct TflSim {
    pub data: TflData,
    pub rng: TflRng,
    pub difficulty: i16,
    pub tick: u32,
    pub objects: Vec<TflObject>,
    pub monsters: Vec<TflMonster>,
    pub(crate) mons_counters: HashMap<FourCC, i16>,
    pub(crate) unit_copies: Vec<setup::UnitCopy>,
    pub map_actions: map_actions::MapActions,
    pub orders: Vec<Order>,
    pub(crate) record_orders: bool,
    pub(crate) command_cursor: usize,
    pub(crate) cached_local_team: Option<(i16, Option<i16>, bool)>,
    pub meanders: HashMap<usize, Meander>,
    pub(crate) spatial_groups: Option<Vec<groups::Group>>,
    pub mesh_effects: mesh_effects::MeshEffects,
    pub(crate) spatial_supergroups: Option<Vec<groups::Supergroup>>,
    pub legions: HashMap<usize, legion::LegionState>,
    pub suicides: HashMap<usize, suicide::SuicideState>,
    pub game_mode: i16,
    pub cells: SharedVec<mandrake_tag::tfl::TflCell>,
    pub cell_heads: SharedVec<i16>,
    pub game_options: u32,
    pub obstacles: Vec<obstacles::Obstacle>,
    pub paths: paths::PathPool,
    pub winning_team: i16,
    pub media: terrain::MediaCoverage,
    pub object_pool: objects::DatumPool,
    pub monster_pool: objects::DatumPool,
    pub projectiles: projectiles::Projectiles,
    pub(crate) monster_initializers: Vec<setup::MonsterInitializer>,
    pub attack_ai: attack::AttackAi,
    pub sight: sight::SightMaps,
    pub explosions: damage::Explosions,
    pub lightning: lightning::Lightnings,
    pub(crate) model_instances: Vec<models::ModelInstance>,
    pub(crate) model_pool: objects::DatumPool,
    pub model_effects: model_effects::ModelEffects,
    pub(crate) marker_motion: Vec<[i16; 4]>,
    pub particles: Option<particles::ParticleSystem>,
    pub(crate) sound_events: Vec<sounds::SoundEvent>,
    pub(crate) sound_sources: Vec<sounds::SoundSource>,
    pub(crate) stains: Vec<stains::Stain>,
    pub(crate) marks: Vec<stains::Mark>,
    pub(crate) colour_sources: Vec<projectiles::ColourSource>,
    pub(crate) mark_count: u32,
    pub(crate) local_group_starts: Vec<local_groups::LocalGroupStart>,
    pub(crate) interest_events: Vec<tracking::InterestEvent>,
    pub(crate) local_projectile_group_orders: Vec<procs::LocalProjectileGroupOrder>,
    pub sniffer: Option<procs::Sniffer>,
    pub overhead_map_state: Option<i16>,
    pub camera_control_flags: u16,
    pub(crate) camera_movements: Vec<procs::CameraMoveEvent>,
    pub statistics: statistics::Statistics,
    pub flags: flags::FlagData,
    pub(crate) player_table: Option<net_commands::PlayerTable>,
    pub(crate) interface_commands: Vec<net_commands::InterfaceCommand>,
}

impl TflSim {
    pub fn new(game_dir: &Path, film: &[u8]) -> Result<Self, Stop> {
        Self::set_up(game_dir, film).map_err(|b| b.1)
    }

    pub fn new_with_plugin(
        game_dir: &Path,
        plugin_path: Option<&Path>,
        film: &[u8],
    ) -> Result<Self, Stop> {
        Self::set_up_with_plugin(game_dir, plugin_path, film).map_err(|b| b.1)
    }

    pub fn new_recording(game_dir: &Path, film: &[u8]) -> Result<Self, Stop> {
        Self::set_up_recording(game_dir, film).map_err(|b| b.1)
    }

    pub fn set_record_orders(&mut self, record: bool) {
        self.record_orders = record;
    }

    #[inline]
    pub(crate) fn record_order(&mut self, make: impl FnOnce() -> Order) {
        if self.record_orders {
            self.orders.push(make());
        }
    }

    #[inline]
    pub(crate) fn set_shape(
        &mut self,
        object: usize,
        seq: i16,
        speed: i32,
        flags: u8,
    ) -> Result<(), Stop> {
        let collection = self.objects[object].collection;
        let headers = self.data.sequences(collection)?;
        crate::objects::set_object_shape(
            &mut self.objects[object],
            headers,
            seq,
            speed,
            flags,
            &mut self.rng,
        )
    }

    pub fn marker_motion(&self) -> &[[i16; 4]] {
        &self.marker_motion
    }

    pub fn sight(&self) -> &sight::SightMaps {
        &self.sight
    }

    pub fn step(&mut self) -> Result<(), Stop> {
        self.execute_monster_commands()?;
        self.update_lightning()?;
        self.update_projectiles()?;
        self.update_monsters()?;
        self.update_mesh_effects()?;
        self.update_map_actions()?;
        self.update_explosions()?;
        self.update_particle_clock();
        self.update_player_statistics()?;
        self.update_model_effects()?;
        self.tick += 1;
        self.update_game_time();
        Ok(())
    }

    fn place_marker_objects(&mut self) -> Result<(), Stop> {
        let mut monster_of = vec![None; self.objects.len()];
        for (k, m) in self.monsters.iter().enumerate() {
            if m.identifier != 0 {
                monster_of[m.object] = Some(k);
            }
        }
        for (o, owner) in monster_of.into_iter().enumerate() {
            if owner.is_none()
                && (self.objects[o].scenery.is_none() || self.objects[o].identifier == 0)
            {
                continue;
            }
            let (x, y) = (self.objects[o].x, self.objects[o].y);
            let ground = self.mesh_height(x, y)? as i16;
            let (physics, mask) = match owner {
                Some(k) => {
                    let mons = self.data.def(b"mons", self.monsters[k].definition)?;
                    (mons.tag(0x90), mons.closed_terrain())
                }
                None => (self.objects[o].physics, 0),
            };
            let obj = &mut self.objects[o];
            let z = i32::from(ground) + i32::from(obj.above_ground);
            obj.z = z;
            obj.above_ground = (z as i16).wrapping_sub(ground);
            obj.physics = physics;
            if obj.kind != crate::flags::OBJECT_KIND_FLAG {
                obj.terrain_mask = mask;
            }
            let cell = self.cell_at(x >> 10, y >> 10);
            let mut bits = 0;
            if z < 0 && self.cells[cell].flags & 0x18 != 0 && self.media_at(x, y)? {
                bits |= 0xc0;
            }
            self.objects[o].flags |= bits;
            self.objects[o].cell_flags = self.closed_sides(x, y, mask)?;
        }
        Ok(())
    }

    fn update_monsters(&mut self) -> Result<(), Stop> {
        self.update_monsters_first_loop()?;
        for i in 0..self.monsters.len() {
            let m = &self.monsters[i];
            if m.identifier == 0 || m.flags & 0x4000_0000 != 0 {
                continue;
            }
            let object = m.object;
            self.animate_object(object)?;
            let action = self.monsters[i].action;
            if !(8..=15).contains(&action) {
                if self.monsters[i].flags & 0x20 != 0 {
                    self.plan_movement(i)?;
                }
                let f = self.monsters[i].flags;
                if f & 0x40 != 0 {
                    self.set_monster_action(i, 1, 0)?;
                    if f & 0x80_0000 != 0 {
                        self.monsters[i].flags |= 0x80_0000;
                        let k = self.choose_attack(i, 3)?;
                        if k != -1 {
                            self.handle_monster_attack(i, k, 0)?;
                            self.monsters[i].flags |= 0x100_0000;
                        }
                        self.monsters[i].flags &= 0xff7f_ffff;
                    }
                    let m = &mut self.monsters[i];
                    m.flags &= 0xffff_efbf;
                    m.waypoint_count = 0;
                }
            }
            let m = &mut self.monsters[i];
            if matches!(m.action, 1..=4 | 6 | 9 | 11..=15) && m.field_4a >= 0 {
                m.field_4a -= 1;
            }
            match self.monsters[i].action {
                1 => self.monster_idle(i)?,
                2 => self.monster_celebrating(i)?,
                11 => self.monster_healing(i)?,
                12 => self.monster_paralyzed(i)?,
                3 | 4 | 6 | 7 => self.monster_moving(i)?,
                8 => self.monster_attacking(i)?,
                10 => self.monster_picking_up(i)?,
                13 => self.monster_stunned(i)?,
                14 => self.monster_knocked_down(i)?,
                15 => {
                    let o = self.monsters[i].object;
                    if self.objects[o].flags & 0x101 != 0 {
                        self.stop_moving(i)?;
                    }
                }
                9 => {
                    let m = &mut self.monsters[i];
                    m.substate = m.substate.wrapping_sub(1);
                    if (m.substate as i8) < 0 {
                        self.stop_moving(i)?;
                    }
                }
                a => {
                    return Err(Stop::new(
                        if matches!(a, 3 | 4 | 6 | 7) {
                            draw_site::UPDATE_MONSTER_ACTION
                        } else {
                            draw_site::UPDATE_MONSTER
                        },
                        format!(
                            "tick {}: monster {i}: action {a} in update_monsters",
                            self.tick
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct TflSimCheckpoint {
    rng: TflRng,
    difficulty: i16,
    tick: u32,
    objects: Vec<TflObject>,
    monsters: Vec<TflMonster>,
    mons_counters: HashMap<FourCC, i16>,
    unit_copies: Vec<setup::UnitCopy>,
    map_actions: map_actions::MapActions,
    orders: Vec<Order>,
    record_orders: bool,
    command_cursor: usize,
    cached_local_team: Option<(i16, Option<i16>, bool)>,
    meanders: HashMap<usize, Meander>,
    spatial_groups: Option<Vec<groups::Group>>,
    mesh_effects: mesh_effects::MeshEffects,
    spatial_supergroups: Option<Vec<groups::Supergroup>>,
    legions: HashMap<usize, legion::LegionState>,
    suicides: HashMap<usize, suicide::SuicideState>,
    game_mode: i16,
    cells: SharedVec<mandrake_tag::tfl::TflCell>,
    cell_heads: SharedVec<i16>,
    game_options: u32,
    obstacles: Vec<obstacles::Obstacle>,
    paths: paths::PathPool,
    winning_team: i16,
    object_pool: objects::DatumPool,
    monster_pool: objects::DatumPool,
    projectiles: projectiles::Projectiles,
    monster_initializers: Vec<setup::MonsterInitializer>,
    attack_ai: attack::AttackAi,
    sight: sight::SightMaps,
    explosions: damage::Explosions,
    lightning: lightning::Lightnings,
    model_instances: Vec<models::ModelInstance>,
    model_pool: objects::DatumPool,
    model_effects: model_effects::ModelEffects,
    marker_motion: Vec<[i16; 4]>,
    particles: Option<particles::ParticleSystem>,
    sound_events: Vec<sounds::SoundEvent>,
    sound_sources: Vec<sounds::SoundSource>,
    stains: Vec<stains::Stain>,
    marks: Vec<stains::Mark>,
    colour_sources: Vec<projectiles::ColourSource>,
    mark_count: u32,
    local_group_starts: Vec<local_groups::LocalGroupStart>,
    interest_events: Vec<tracking::InterestEvent>,
    local_projectile_group_orders: Vec<procs::LocalProjectileGroupOrder>,
    sniffer: Option<procs::Sniffer>,
    overhead_map_state: Option<i16>,
    camera_control_flags: u16,
    camera_movements: Vec<procs::CameraMoveEvent>,
    statistics: statistics::Statistics,
    flags: flags::FlagData,
    player_table: Option<net_commands::PlayerTable>,
    interface_commands: Vec<net_commands::InterfaceCommand>,
    markers: Vec<mandrake_tag::mesh::MarkerEntry>,
    defs: data::DefsSnapshot,
}

impl TflSimCheckpoint {
    pub fn tick(&self) -> u32 {
        self.tick
    }
}

impl TflSim {
    pub fn checkpoint(&self) -> TflSimCheckpoint {
        TflSimCheckpoint {
            rng: self.rng.clone(),
            difficulty: self.difficulty,
            tick: self.tick,
            objects: self.objects.clone(),
            monsters: self.monsters.clone(),
            mons_counters: self.mons_counters.clone(),
            unit_copies: self.unit_copies.clone(),
            map_actions: self.map_actions.clone(),
            orders: self.orders.clone(),
            record_orders: self.record_orders,
            command_cursor: self.command_cursor,
            cached_local_team: self.cached_local_team,
            meanders: self.meanders.clone(),
            spatial_groups: self.spatial_groups.clone(),
            mesh_effects: self.mesh_effects.clone(),
            spatial_supergroups: self.spatial_supergroups.clone(),
            legions: self.legions.clone(),
            suicides: self.suicides.clone(),
            game_mode: self.game_mode,
            cells: self.cells.clone(),
            cell_heads: self.cell_heads.clone(),
            game_options: self.game_options,
            obstacles: self.obstacles.clone(),
            paths: self.paths.clone(),
            winning_team: self.winning_team,
            object_pool: self.object_pool.clone(),
            monster_pool: self.monster_pool.clone(),
            projectiles: self.projectiles.clone(),
            monster_initializers: self.monster_initializers.clone(),
            attack_ai: self.attack_ai.clone(),
            sight: self.sight.clone(),
            explosions: self.explosions.clone(),
            lightning: self.lightning.clone(),
            model_instances: self.model_instances.clone(),
            model_pool: self.model_pool.clone(),
            model_effects: self.model_effects.clone(),
            marker_motion: self.marker_motion.clone(),
            particles: self.particles.clone(),
            sound_events: self.sound_events.clone(),
            sound_sources: self.sound_sources.clone(),
            stains: self.stains.clone(),
            marks: self.marks.clone(),
            colour_sources: self.colour_sources.clone(),
            mark_count: self.mark_count,
            local_group_starts: self.local_group_starts.clone(),
            interest_events: self.interest_events.clone(),
            local_projectile_group_orders: self.local_projectile_group_orders.clone(),
            sniffer: self.sniffer,
            overhead_map_state: self.overhead_map_state,
            camera_control_flags: self.camera_control_flags,
            camera_movements: self.camera_movements.clone(),
            statistics: self.statistics.clone(),
            flags: self.flags.clone(),
            player_table: self.player_table.clone(),
            interface_commands: self.interface_commands.clone(),
            markers: self.data.mesh.markers.clone(),
            defs: self.data.defs_snapshot(),
        }
    }

    pub fn restore_checkpoint(&mut self, cp: &TflSimCheckpoint) {
        self.rng = cp.rng.clone();
        self.difficulty = cp.difficulty;
        self.tick = cp.tick;
        self.objects = cp.objects.clone();
        self.monsters = cp.monsters.clone();
        self.mons_counters = cp.mons_counters.clone();
        self.unit_copies = cp.unit_copies.clone();
        self.map_actions = cp.map_actions.clone();
        self.orders = cp.orders.clone();
        self.record_orders = cp.record_orders;
        self.command_cursor = cp.command_cursor;
        self.cached_local_team = cp.cached_local_team;
        self.meanders = cp.meanders.clone();
        self.spatial_groups = cp.spatial_groups.clone();
        self.mesh_effects = cp.mesh_effects.clone();
        self.spatial_supergroups = cp.spatial_supergroups.clone();
        self.legions = cp.legions.clone();
        self.suicides = cp.suicides.clone();
        self.game_mode = cp.game_mode;
        self.cells = cp.cells.clone();
        self.cell_heads = cp.cell_heads.clone();
        self.game_options = cp.game_options;
        self.obstacles = cp.obstacles.clone();
        self.paths = cp.paths.clone();
        self.winning_team = cp.winning_team;
        self.object_pool = cp.object_pool.clone();
        self.monster_pool = cp.monster_pool.clone();
        self.projectiles = cp.projectiles.clone();
        self.monster_initializers = cp.monster_initializers.clone();
        self.attack_ai = cp.attack_ai.clone();
        self.sight = cp.sight.clone();
        self.explosions = cp.explosions.clone();
        self.lightning = cp.lightning.clone();
        self.model_instances = cp.model_instances.clone();
        self.model_pool = cp.model_pool.clone();
        self.model_effects = cp.model_effects.clone();
        self.marker_motion = cp.marker_motion.clone();
        self.particles = cp.particles.clone();
        self.sound_events = cp.sound_events.clone();
        self.sound_sources = cp.sound_sources.clone();
        self.stains = cp.stains.clone();
        self.marks = cp.marks.clone();
        self.colour_sources = cp.colour_sources.clone();
        self.mark_count = cp.mark_count;
        self.local_group_starts = cp.local_group_starts.clone();
        self.interest_events = cp.interest_events.clone();
        self.local_projectile_group_orders = cp.local_projectile_group_orders.clone();
        self.sniffer = cp.sniffer;
        self.overhead_map_state = cp.overhead_map_state;
        self.camera_control_flags = cp.camera_control_flags;
        self.camera_movements = cp.camera_movements.clone();
        self.statistics = cp.statistics.clone();
        self.flags = cp.flags.clone();
        self.player_table = cp.player_table.clone();
        self.interface_commands = cp.interface_commands.clone();
        self.data.mesh.markers = cp.markers.clone();
        self.data.restore_defs(&cp.defs);
    }
}
