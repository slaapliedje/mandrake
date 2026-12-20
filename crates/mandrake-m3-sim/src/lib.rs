pub mod combat;
pub mod commands;
pub mod ctx;
pub mod data;
pub mod fire;
pub mod formations;
pub mod map_actions;
pub mod monsters;
pub mod net_game;
pub mod pathfinding;
pub mod physics;
pub mod projectiles;
pub mod rng;
pub mod scoring;
pub mod setup;
pub mod snapshot;
pub mod sniffing;
pub mod statistics;

use std::collections::HashMap;
use std::path::Path;

use mandrake_common::FourCC;
use mandrake_rec::m3::M3MonsterInitializer;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::open_m3_tags;

pub use combat::TeamCombatStats;
pub use commands::M3PlayerCommand;
pub use ctx::M3SimCtx;
pub use data::{M3Data, MONSTER_SOUND_SLOTS, m3_dir, m3_films_dir, resolve_monster_group_sound};
pub use mandrake_common::Stop;
pub use map_actions::MapActionRuntime;
pub use monsters::ModelAnimationState;
pub use net_game::{
    CommandQueue, GAME_SPEEDS, GateStep, INCOMING_QUEUE_SIZE, M3ChatEvent, M3SketchEvent,
    MAX_TICKS_PER_FRAME, NET_LEAD, NET_LEAD_STEP, NET_STARVATIONS, NET_WINDOW, NOBODY,
    NORMAL_SPEED_INDEX, NetGame, NetGate, OutOfSync, PLANNING_COMMAND_MASK, SYNC_RESET,
};
pub use projectiles::{
    DEATH_EXPLODE, DEATH_NORMAL, DEATH_VAPORIZE, M3BloodMark, M3DeathVisualEvent,
    M3DormantProjectile, M3ExplosionVisualEvent, M3GroundStain, M3LpgrTargetBounds, M3Projectile,
    M3ProjectileVisualEvents, M3SpriteContrailEvent,
};
pub use rng::{Draw, M3Rng};
pub use scoring::{
    END_GAME_COUNTDOWN_TICKS, M3_HOST_OBSERVER, M3AllianceChange, M3DropEvent, M3FlagRecord,
    M3FlagState, M3GameType, M3MultiplayerState, M3OwnerChangeEvent, M3PlayerRuntime,
    M3TeamRuntime, M3TeamScoreSnapshot, M3UnitTradeRow, M3UnitTradingState,
};
pub use setup::{AttachedSkmdParts, InitializerSlot, M3Monster, M3Object};
pub use snapshot::{
    M3AttachedSkmdSnapshot, M3AttachedSkmds, M3CameraAction, M3CameraHint, M3CameraMove,
    M3CameraShake, M3CameraTarget, M3CarnageReport, M3FadeState, M3FireCellSnapshot, M3GameOutcome,
    M3GameOutcomeKind, M3LightningSnapshot, M3LocalLightSnapshot, M3MeshCellHeight,
    M3MeshEffectSnapshot, M3MonsterSnapshot, M3MultiplayerSnapshot, M3NarrationEvent,
    M3ProjectileSnapshot, M3ScenerySnapshot, M3SimSnapshot, M3SoundEvent, M3SoundSink,
    M3TeamCarnageRow, M3UnitCarnageRow,
};
pub use sniffing::{M3InputAction, M3Sniffed};
pub use statistics::{
    M3_INITIAL_SAMPLE_PERIOD, M3_MAX_STAT_SAMPLES, M3_MAX_STAT_TEAMS, M3SampleMatrix, M3Statistics,
    format_m3_damage, m3_ranking_columns,
};

pub const SYNC_SNAPSHOT_MASK: u32 = 0x1ff;
pub const M3_MAX_VETERANS: usize = 400;

pub struct M3Sim {
    pub data: M3Data,
    pub rng: M3Rng,
    pub difficulty: i16,
    pub tick: u32,
    pub sync_tick: u32,
    pub sync_seed: u32,
    pub sync_checks_passed: u32,
    pub last_sync_tick: Option<u32>,
    pub objects: Vec<M3Object>,
    pub monsters: Vec<M3Monster>,
    pub projectiles: Vec<M3Projectile>,
    pub explosions: Vec<combat::M3Explosion>,
    pub mesh_effects: Vec<Option<physics::M3MeshEffect>>,
    pub visual_events: M3ProjectileVisualEvents,
    pub sound_events: Vec<M3SoundEvent>,
    pub map_actions: MapActionRuntime,
    pub model_animations: Option<ModelAnimationState>,
    pub particle_clock: Option<setup::ParticleClockState>,
    pub fire: fire::FireState,
    pub mons_counters: HashMap<FourCC, i16>,
    pub initializers: Vec<InitializerSlot>,
    pub team_stats: HashMap<i16, TeamCombatStats>,
    pub statistics: M3Statistics,
    pub mp_state: scoring::M3MultiplayerState,
    pub chat_events: Vec<net_game::M3ChatEvent>,
    pub sketch_events: Vec<net_game::M3SketchEvent>,
    pub player_formations: [formations::FormationDefinition; 16],
    pub(crate) next_command_block: usize,
    pub(crate) pending_player_commands: Vec<M3PlayerCommand>,
    pub(crate) scenery_grid: physics::SceneryCollisionGrid,
    pub(crate) cached_local_lights: Vec<M3LocalLightSnapshot>,
    pub(crate) cached_minimap_hidden_mons_tags: Vec<FourCC>,
    pub(crate) path_scratch: pathfinding::PathScratch,
    pub(crate) scenery_snapshot_epoch: u64,
    pub(crate) scenery_snapshot_cache: std::sync::Mutex<Option<snapshot::ScenerySnapshotCache>>,
}

impl M3Sim {
    pub fn new(game_dir: &Path, film_bytes: &[u8]) -> Result<Self, Stop> {
        Self::new_with_recording(game_dir, film_bytes, false)
    }

    pub fn new_recording(game_dir: &Path, film_bytes: &[u8]) -> Result<Self, Stop> {
        Self::new_with_recording(game_dir, film_bytes, true)
    }

    pub fn new_with_archive(archive: &TagArchive, film_bytes: &[u8]) -> Result<Self, Stop> {
        let data = M3Data::load_bytes_from_archive(archive, film_bytes)?;
        Ok(Self::from_data(data, false))
    }

    pub fn new_recording_with_archive(
        archive: &TagArchive,
        film_bytes: &[u8],
    ) -> Result<Self, Stop> {
        let data = M3Data::load_bytes_from_archive(archive, film_bytes)?;
        Ok(Self::from_data(data, true))
    }

    pub fn from_recording(
        archive: &TagArchive,
        film: mandrake_rec::m3::M3Recording,
    ) -> Result<Self, Stop> {
        let data = M3Data::load_from_archive(archive, film)?;
        Ok(Self::from_data(data, false))
    }

    pub fn new_solo(
        archive: &TagArchive,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
    ) -> Result<Self, String> {
        Self::new_solo_with_veterans(archive, mesh_id, difficulty, random_seed, &[])
    }

    pub fn new_solo_with_veterans(
        archive: &TagArchive,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
        veterans: &[M3MonsterInitializer],
    ) -> Result<Self, String> {
        let data =
            M3Data::load_solo_with_veterans(archive, mesh_id, difficulty, random_seed, veterans)?;
        Ok(Self::from_data(data, false))
    }

    pub fn new_solo_from_dir(
        game_dir: &Path,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
    ) -> Result<Self, String> {
        Self::new_solo_from_dir_with_veterans(game_dir, mesh_id, difficulty, random_seed, &[])
    }

    pub fn new_solo_from_dir_with_veterans(
        game_dir: &Path,
        mesh_id: FourCC,
        difficulty: u8,
        random_seed: u32,
        veterans: &[M3MonsterInitializer],
    ) -> Result<Self, String> {
        let archive = open_m3_tags(game_dir).map_err(|e| format!("open archives: {e}"))?;
        Self::new_solo_with_veterans(&archive, mesh_id, difficulty, random_seed, veterans)
    }

    pub fn starting_veterans(&self) -> Vec<M3MonsterInitializer> {
        self.data.film.header.monster_initializers.clone()
    }

    pub fn build_veterans(&self) -> Vec<M3MonsterInitializer> {
        let mut out: Vec<M3MonsterInitializer> = self
            .initializers
            .iter()
            .filter(|slot| !slot.used && (slot.init.experience as i8) > 0)
            .map(|slot| slot.init.clone())
            .collect();

        let players = &self.data.film.header.players;
        for m in &self.monsters {
            if out.len() >= M3_MAX_VETERANS {
                break;
            }
            if !m.alive || m.identifier == 0 || m.team < 0 {
                continue;
            }
            if matches!(
                m.action,
                monsters::ACTION_DYING | monsters::ACTION_DEAD | monsters::ACTION_ACTION_15
            ) {
                continue;
            }
            let player_id = if self.is_network_game() {
                if m.owner_player < 0 {
                    continue;
                }
                m.owner_player as u32
            } else if players.is_empty() {
                if m.team != 0 {
                    continue;
                }
                0u32
            } else {
                let Some(player) = players.iter().find(|p| p.team == m.team && p.field_02 == 0)
                else {
                    continue;
                };
                player.slot as u32
            };
            out.push(M3MonsterInitializer {
                player_id,
                unit_tag: m.unit_tag,
                monster_tag: m.monster_tag,
                experience: (m.experience as i8).clamp(0, 0x7f) as u8,
                field_8f_plus_one: m.levels_survived.saturating_add(1),
                permutation: m.unit_perm,
                name_index: m.name_index,
                name: m.custom_name.clone(),
            });
        }

        out.sort_by_key(|a| std::cmp::Reverse(a.experience as i8));
        out
    }

    pub fn map_end_veterans(&self, victory: bool) -> Vec<M3MonsterInitializer> {
        if victory {
            self.build_veterans()
        } else {
            self.starting_veterans()
        }
    }

    fn new_with_recording(game_dir: &Path, film_bytes: &[u8], record: bool) -> Result<Self, Stop> {
        let data = M3Data::load(game_dir, film_bytes)?;
        Ok(Self::from_data(data, record))
    }

    fn from_data(mut data: M3Data, record: bool) -> Self {
        let initial_seed = data.film.header.initial_seed;
        let mut rng = M3Rng::with_recording(initial_seed, record);
        let mut fire = fire::FireState::new(&data, &mut rng);
        let model_animations = monsters::init_model_animations(data.wind_def, &mut rng);
        data.wind_velocity = wind_velocity_from_state(&model_animations);
        let mut setup = setup::set_up_map(&mut data, &mut rng);
        data.particle_density_current = setup
            .particle_clock
            .as_ref()
            .map_or(0, setup::ParticleClockState::current_density);
        let mut map_actions = MapActionRuntime::from_data(&data, &setup.monsters, &setup.objects);
        map_actions.datum_ids = setup.datum_ids;
        let mut projectiles = setup.projectiles;
        let mut explosions = Vec::new();
        let mut team_stats = HashMap::new();
        let mut mesh_effects = Vec::new();
        map_actions.update(
            0,
            &mut data,
            &mut rng,
            &mut setup.objects,
            &mut setup.monsters,
            &mut projectiles,
            &mut explosions,
            &mut team_stats,
            &mut mesh_effects,
            &mut fire,
            &mut setup.particle_clock,
            &mut setup.mons_counters,
            &mut setup.initializers,
        );
        data.particle_density_current = setup
            .particle_clock
            .as_ref()
            .map_or(0, setup::ParticleClockState::current_density);

        let mut visual_events = M3ProjectileVisualEvents::default();
        for (x, y, z, facing, lpgr_tag, unit_tag) in map_actions.lpgr_spawns.drain(..) {
            visual_events.emit_lpgr_spawn(0, [x, y, z], facing, lpgr_tag, None, unit_tag, None);
        }
        if !map_actions.touched_mesh_cells.is_empty() {
            visual_events
                .touched_mesh_cells
                .extend(map_actions.touched_mesh_cells.drain(..));
            visual_events.mesh_height_epoch = visual_events.mesh_height_epoch.wrapping_add(1);
        }
        let initial_sounds = map_actions.sound_events.clone();
        let mut scenery_grid = physics::SceneryCollisionGrid::new(&data.mesh.mesh);
        scenery_grid.sync(&setup.objects, &data.skmd_defs);
        map_actions.datum_ids.scenery_dirty = false;
        let cached_local_lights = data
            .mesh
            .local_proj_group_markers()
            .filter_map(|marker| {
                let pal = data
                    .mesh
                    .local_proj_group_palettes()
                    .nth(marker.palette_index as usize)?;
                Some(M3LocalLightSnapshot {
                    x: marker.x,
                    y: marker.y,
                    z: marker.z,
                    tag: pal.tag_id,
                })
            })
            .collect();
        let mut cached_minimap_hidden_mons_tags: Vec<FourCC> = data
            .monster_defs
            .iter()
            .filter_map(|(&tag, def)| def.is_invisible_on_overhead_map().then_some(tag))
            .collect();
        cached_minimap_hidden_mons_tags.sort_unstable();
        let mut sim = Self {
            difficulty: data.film.header.difficulty,
            tick: 0,
            sync_tick: 0,
            sync_seed: initial_seed,
            sync_checks_passed: 0,
            last_sync_tick: None,
            objects: setup.objects,
            monsters: setup.monsters,
            projectiles,
            explosions,
            mesh_effects,
            visual_events,
            sound_events: initial_sounds,
            map_actions,
            model_animations,
            particle_clock: setup.particle_clock,
            fire,
            mons_counters: setup.mons_counters,
            initializers: setup.initializers,
            team_stats,
            statistics: M3Statistics::new(),
            mp_state: setup.mp_state,
            chat_events: Vec::new(),
            sketch_events: Vec::new(),
            player_formations: [data.formation_def; 16],
            next_command_block: 0,
            pending_player_commands: Vec::new(),
            scenery_grid,
            cached_local_lights,
            cached_minimap_hidden_mons_tags,
            path_scratch: pathfinding::PathScratch::default(),
            scenery_snapshot_epoch: 0,
            scenery_snapshot_cache: std::sync::Mutex::new(None),
            data,
            rng,
        };
        if sim.is_network_game() {
            sim.rebuild_mp_rankings();
        }
        sim
    }

    pub fn take_chats(&mut self) -> Vec<net_game::M3ChatEvent> {
        std::mem::take(&mut self.chat_events)
    }

    pub fn take_sketches(&mut self) -> Vec<net_game::M3SketchEvent> {
        std::mem::take(&mut self.sketch_events)
    }

    pub fn take_alliance_events(&mut self) -> Vec<scoring::M3AllianceChange> {
        std::mem::take(&mut self.mp_state.alliance_events)
    }

    pub fn take_drop_events(&mut self) -> Vec<scoring::M3DropEvent> {
        std::mem::take(&mut self.mp_state.drop_events)
    }

    pub fn take_owner_changes(&mut self) -> Vec<scoring::M3OwnerChangeEvent> {
        std::mem::take(&mut self.mp_state.owner_changes)
    }

    pub fn drain_sound_events(&mut self) -> Vec<M3SoundEvent> {
        self.map_actions.sound_events.clear();
        std::mem::take(&mut self.sound_events)
    }

    pub fn drain_narration_events(&mut self) -> Vec<M3NarrationEvent> {
        std::mem::take(&mut self.map_actions.narration_events)
    }

    pub fn drain_camera_actions(&mut self) -> Vec<M3CameraAction> {
        std::mem::take(&mut self.map_actions.camera_actions)
    }

    pub fn drain_blood_marks(&mut self) -> Vec<M3BloodMark> {
        std::mem::take(&mut self.visual_events.blood_marks)
    }

    pub fn drain_ground_stains(&mut self) -> Vec<M3GroundStain> {
        std::mem::take(&mut self.visual_events.ground_stains)
    }

    pub fn drain_death_events(&mut self) -> Vec<M3DeathVisualEvent> {
        self.visual_events.drain_death_events()
    }

    pub fn drain_explosion_events(&mut self) -> Vec<M3ExplosionVisualEvent> {
        self.visual_events.drain_explosion_events()
    }

    fn make_sound_sink(tick: u32, events: &mut Vec<M3SoundEvent>) -> M3SoundSink<'_> {
        M3SoundSink { tick, events }
    }

    fn sim_ctx_without_fire(&mut self) -> M3SimCtx<'_> {
        M3SimCtx {
            tick: self.tick,
            data: &self.data,
            rng: &mut self.rng,
            objects: &mut self.objects,
            monsters: &mut self.monsters,
            projectiles: &mut self.projectiles,
            explosions: Some(&mut self.explosions),
            team_stats: &mut self.team_stats,
            visual_events: Some(&mut self.visual_events),
            sound: Some(Self::make_sound_sink(self.tick, &mut self.sound_events)),
            mesh_effects: Some(&mut self.mesh_effects),
            datum_ids: Some(&mut self.map_actions.datum_ids),
            fire: None,
            scenery_grid: None,
        }
    }

    pub fn update_object_grid(&mut self, oi: usize) {
        self.map_actions
            .datum_ids
            .object_grid
            .update_object(&self.objects, oi);
    }

    pub fn kill_monster(&mut self, monster_index: usize, death_kind: u32) {
        let mut ctx = self.sim_ctx_without_fire();
        projectiles::kill_monster_ctx(&mut ctx, monster_index, death_kind, None, None);
    }

    pub fn step(&mut self) -> Result<(), Stop> {
        self.step_inner(None)
    }

    pub fn step_with_commands(
        &mut self,
        commands: &[mandrake_rec::command::CommandPacket],
    ) -> Result<(), Stop> {
        self.step_inner(Some(commands))
    }

    fn step_inner(
        &mut self,
        external_commands: Option<&[mandrake_rec::command::CommandPacket]>,
    ) -> Result<(), Stop> {
        self.sound_events.clear();
        self.map_actions.sound_events.clear();
        self.map_actions.narration_events.clear();
        self.map_actions.camera_actions.clear();
        if self.tick != 0 && (self.tick & SYNC_SNAPSHOT_MASK) == 0 {
            self.sync_tick = self.tick;
            self.sync_seed = self.rng.state();
        }
        self.execute_tick_commands_with(external_commands)?;
        self.visual_events
            .sprite_contrails
            .retain(|ev| self.tick.saturating_sub(ev.tick) <= 60);
        self.visual_events
            .lpgr_spawns
            .retain(|ev| self.tick.saturating_sub(ev.tick) <= 60);
        if self.map_actions.datum_ids.scenery_dirty {
            self.scenery_grid.sync(&self.objects, &self.data.skmd_defs);
            self.map_actions.datum_ids.scenery_dirty = false;
            self.scenery_snapshot_epoch = self.scenery_snapshot_epoch.wrapping_add(1);
        }
        {
            let mut ctx = M3SimCtx {
                tick: self.tick,
                data: &self.data,
                rng: &mut self.rng,
                objects: &mut self.objects,
                monsters: &mut self.monsters,
                projectiles: &mut self.projectiles,
                explosions: Some(&mut self.explosions),
                team_stats: &mut self.team_stats,
                visual_events: Some(&mut self.visual_events),
                sound: Some(Self::make_sound_sink(self.tick, &mut self.sound_events)),
                mesh_effects: Some(&mut self.mesh_effects),
                datum_ids: Some(&mut self.map_actions.datum_ids),
                fire: Some(&mut self.fire),
                scenery_grid: Some(&self.scenery_grid),
            };
            projectiles::update_projectiles_ctx(&mut ctx);
        }
        setup::flush_impassable_updates(
            &mut self.data,
            &self.objects,
            &mut self.map_actions.datum_ids,
        );
        {
            let winning_team = if self.is_network_game() {
                self.mp_state.winning_team
            } else {
                self.map_actions.game_outcome.map(|o| match o.kind {
                    M3GameOutcomeKind::Victory => 0i16,
                    M3GameOutcomeKind::Defeat => 1i16,
                })
            };
            let mut ctx = M3SimCtx {
                tick: self.tick,
                data: &self.data,
                rng: &mut self.rng,
                objects: &mut self.objects,
                monsters: &mut self.monsters,
                projectiles: &mut self.projectiles,
                explosions: Some(&mut self.explosions),
                team_stats: &mut self.team_stats,
                visual_events: Some(&mut self.visual_events),
                sound: Some(Self::make_sound_sink(self.tick, &mut self.sound_events)),
                mesh_effects: Some(&mut self.mesh_effects),
                datum_ids: None,
                fire: None,
                scenery_grid: None,
            };
            monsters::update_monsters_ctx(
                &mut ctx,
                winning_team,
                Some(&mut self.map_actions),
                Some(&self.fire),
                Some(&mut self.path_scratch),
            );
        }
        setup::flush_impassable_updates(
            &mut self.data,
            &self.objects,
            &mut self.map_actions.datum_ids,
        );
        if physics::update_mesh_effects_with_grid(
            &mut self.data,
            &mut self.mesh_effects,
            &mut self.objects,
            &self.monsters,
            Some(&self.map_actions.datum_ids.object_grid),
            Some(&mut self.visual_events),
        ) {
            self.map_actions.datum_ids.scenery_dirty = true;
        }
        self.map_actions.lpgr_spawns.clear();
        self.map_actions.touched_mesh_cells.clear();
        self.map_actions.update(
            self.tick,
            &mut self.data,
            &mut self.rng,
            &mut self.objects,
            &mut self.monsters,
            &mut self.projectiles,
            &mut self.explosions,
            &mut self.team_stats,
            &mut self.mesh_effects,
            &mut self.fire,
            &mut self.particle_clock,
            &mut self.mons_counters,
            &mut self.initializers,
        );
        for (x, y, z, facing, lpgr_tag, unit_tag) in self.map_actions.lpgr_spawns.drain(..) {
            self.visual_events.emit_lpgr_spawn(
                self.tick,
                [x, y, z],
                facing,
                lpgr_tag,
                None,
                unit_tag,
                None,
            );
        }
        if !self.map_actions.touched_mesh_cells.is_empty() {
            self.visual_events
                .touched_mesh_cells
                .extend(self.map_actions.touched_mesh_cells.drain(..));
            self.visual_events.mesh_height_epoch =
                self.visual_events.mesh_height_epoch.wrapping_add(1);
        }
        setup::flush_impassable_updates(
            &mut self.data,
            &self.objects,
            &mut self.map_actions.datum_ids,
        );
        self.data.particle_density_current = self
            .particle_clock
            .as_ref()
            .map_or(0, setup::ParticleClockState::current_density);
        self.sound_events
            .extend(self.map_actions.sound_events.iter().copied());
        {
            let mut ctx = self.sim_ctx_without_fire();
            combat::update_explosions_ctx(&mut ctx);
        }
        setup::flush_impassable_updates(
            &mut self.data,
            &self.objects,
            &mut self.map_actions.datum_ids,
        );
        if let (Some(def), Some(clock)) = (self.data.particle_clock_def, &mut self.particle_clock) {
            clock.update(def, &mut self.rng);
            self.data.particle_density_current = clock.current_density();
        }
        {
            let mut ctx = M3SimCtx {
                tick: self.tick,
                data: &self.data,
                rng: &mut self.rng,
                objects: &mut self.objects,
                monsters: &mut self.monsters,
                projectiles: &mut self.projectiles,
                explosions: Some(&mut self.explosions),
                team_stats: &mut self.team_stats,
                visual_events: Some(&mut self.visual_events),
                sound: Some(Self::make_sound_sink(self.tick, &mut self.sound_events)),
                mesh_effects: Some(&mut self.mesh_effects),
                datum_ids: Some(&mut self.map_actions.datum_ids),
                fire: None,
                scenery_grid: None,
            };
            fire::update_fire(&mut ctx, &mut self.fire);
        }
        setup::flush_impassable_updates(
            &mut self.data,
            &self.objects,
            &mut self.map_actions.datum_ids,
        );
        for &oi in &self.map_actions.datum_ids.animating_scenery_indices {
            if let Some(obj) = self.objects.get_mut(oi)
                && (obj.flags & physics::OBJ_FLAG_INACTIVE) == 0
                && obj.owner_type == 1
                && obj.animating_scenery
                && obj.skmd_tag.is_some()
            {
                monsters::step_skan_animation(&self.data, &mut self.rng, obj);
            }
        }
        monsters::update_model_animations(&mut self.model_animations, &mut self.rng);
        self.data.wind_velocity = wind_velocity_from_state(&self.model_animations);
        self.statistics
            .record_tick(&self.team_stats, self.map_actions.game_outcome.is_some());
        if self.is_network_game() {
            self.update_mp_scoring();
        }
        self.tick = self.tick.saturating_add(1);
        Ok(())
    }

    pub fn run_to_tick(&mut self, target_tick: u32) -> Result<(), Stop> {
        while self.tick <= target_tick {
            let prev = self.tick;
            self.step()?;
            if self.tick == prev {
                break;
            }
        }
        Ok(())
    }

    pub fn run_to_end(&mut self) -> Result<(), Stop> {
        let end = self.data.film.header.end_tick;
        while self.tick < end {
            let prev = self.tick;
            self.step()?;
            if self.tick == prev {
                break;
            }
        }
        Ok(())
    }

    pub fn monster_impassable_mask(&self, monster_id: i16) -> Option<u16> {
        let monster = self.monsters.iter().find(|m| {
            m.identifier == monster_id && m.alive && (m.flags & monsters::MONS_FLAG_INACTIVE) == 0
        })?;
        self.data
            .monster_defs
            .get(&monster.monster_tag)
            .map(data::MonsterDef::impassable_mask)
    }

    pub fn selection_impassable_mask(&self, unit_ids: &[i16]) -> u16 {
        let mut combined = 0xffffu16;
        let mut any = false;
        for &id in unit_ids {
            if let Some(mask) = self.monster_impassable_mask(id) {
                combined &= mask;
                any = true;
            }
        }
        if any { combined } else { 0 }
    }

    pub fn is_point_impassable_for_mask(&self, impassable_mask: u16, x: i32, y: i32) -> bool {
        let mesh = &self.data.mesh.mesh;
        let col = x >> 9;
        let row = y >> 9;
        if col < 0
            || row < 0
            || col >= i32::from(mesh.cell_width)
            || row >= i32::from(mesh.cell_height)
        {
            return true;
        }
        let idx = row as usize * usize::from(mesh.cell_width) + col as usize;
        if idx >= mesh.cells.len() {
            return true;
        }
        let terrain = monsters::get_mesh_terrain_type(mesh, x, y);
        terrain >= 16 || (impassable_mask & (1u16 << terrain)) != 0
    }

    pub fn is_point_impassable_for_selection(&self, unit_ids: &[i16], x: i32, y: i32) -> bool {
        let mask = self.selection_impassable_mask(unit_ids);
        self.is_point_impassable_for_mask(mask, x, y)
    }

    pub fn checkpoint(&self) -> M3SimCheckpoint {
        M3SimCheckpoint {
            rng: self.rng.clone(),
            difficulty: self.difficulty,
            tick: self.tick,
            sync_tick: self.sync_tick,
            sync_seed: self.sync_seed,
            sync_checks_passed: self.sync_checks_passed,
            last_sync_tick: self.last_sync_tick,
            objects: self.objects.clone(),
            monsters: self.monsters.clone(),
            projectiles: self.projectiles.clone(),
            explosions: self.explosions.clone(),
            mesh_effects: self.mesh_effects.clone(),
            visual_events: self.visual_events.clone(),
            sound_events: self.sound_events.clone(),
            map_actions: self.map_actions.clone(),
            model_animations: self.model_animations.clone(),
            particle_clock: self.particle_clock,
            fire: self.fire.clone(),
            mons_counters: self.mons_counters.clone(),
            initializers: self.initializers.clone(),
            team_stats: self.team_stats.clone(),
            statistics: self.statistics.clone(),
            mp_state: self.mp_state.clone(),
            chat_events: self.chat_events.clone(),
            sketch_events: self.sketch_events.clone(),
            player_formations: self.player_formations,
            next_command_block: self.next_command_block,
            pending_player_commands: self.pending_player_commands.clone(),
            wind_velocity: self.data.wind_velocity,
            particle_density_current: self.data.particle_density_current,
            alliances: self.data.alliances,
            mesh_cells: self.data.snapshot_mesh_cells(),
            mesh_markers: self.data.mesh.mesh.markers.clone(),
        }
    }

    pub fn restore_checkpoint(&mut self, cp: &M3SimCheckpoint) {
        self.rng = cp.rng.clone();
        self.difficulty = cp.difficulty;
        self.tick = cp.tick;
        self.sync_tick = cp.sync_tick;
        self.sync_seed = cp.sync_seed;
        self.sync_checks_passed = cp.sync_checks_passed;
        self.last_sync_tick = cp.last_sync_tick;
        self.objects = cp.objects.clone();
        self.monsters = cp.monsters.clone();
        self.projectiles = cp.projectiles.clone();
        self.explosions = cp.explosions.clone();
        self.mesh_effects = cp.mesh_effects.clone();
        self.visual_events = cp.visual_events.clone();
        self.sound_events = cp.sound_events.clone();
        self.map_actions = cp.map_actions.clone();
        self.model_animations = cp.model_animations.clone();
        self.particle_clock = cp.particle_clock;
        self.fire = cp.fire.clone();
        self.mons_counters = cp.mons_counters.clone();
        self.initializers = cp.initializers.clone();
        self.team_stats = cp.team_stats.clone();
        self.statistics = cp.statistics.clone();
        self.mp_state = cp.mp_state.clone();
        self.chat_events = cp.chat_events.clone();
        self.sketch_events = cp.sketch_events.clone();
        self.player_formations = cp.player_formations;
        self.next_command_block = cp.next_command_block;
        self.pending_player_commands = cp.pending_player_commands.clone();

        self.data.wind_velocity = cp.wind_velocity;
        self.data.particle_density_current = cp.particle_density_current;
        self.data.alliances = cp.alliances;
        self.data.restore_mesh_cells(&cp.mesh_cells);
        self.data.mesh.mesh.markers = cp.mesh_markers.clone();

        self.scenery_grid.sync(&self.objects, &self.data.skmd_defs);
        self.scenery_snapshot_epoch = self.scenery_snapshot_epoch.wrapping_add(1);
        if let Ok(mut cache) = self.scenery_snapshot_cache.lock() {
            *cache = None;
        }
    }
}

#[derive(Debug, Clone)]
pub struct M3SimCheckpoint {
    rng: M3Rng,
    difficulty: i16,
    tick: u32,
    sync_tick: u32,
    sync_seed: u32,
    sync_checks_passed: u32,
    last_sync_tick: Option<u32>,
    objects: Vec<M3Object>,
    monsters: Vec<M3Monster>,
    projectiles: Vec<M3Projectile>,
    explosions: Vec<combat::M3Explosion>,
    mesh_effects: Vec<Option<physics::M3MeshEffect>>,
    visual_events: M3ProjectileVisualEvents,
    sound_events: Vec<M3SoundEvent>,
    map_actions: MapActionRuntime,
    model_animations: Option<ModelAnimationState>,
    particle_clock: Option<setup::ParticleClockState>,
    fire: fire::FireState,
    mons_counters: HashMap<FourCC, i16>,
    initializers: Vec<InitializerSlot>,
    team_stats: HashMap<i16, TeamCombatStats>,
    statistics: M3Statistics,
    mp_state: scoring::M3MultiplayerState,
    chat_events: Vec<net_game::M3ChatEvent>,
    sketch_events: Vec<net_game::M3SketchEvent>,
    player_formations: [formations::FormationDefinition; 16],
    next_command_block: usize,
    pending_player_commands: Vec<M3PlayerCommand>,
    wind_velocity: [i16; 3],
    particle_density_current: u16,
    alliances: [u16; 16],
    mesh_cells: std::sync::Arc<Vec<mandrake_tag::Myth2Cell>>,
    mesh_markers: Vec<mandrake_tag::mesh::MarkerEntry>,
}

impl M3SimCheckpoint {
    pub fn tick(&self) -> u32 {
        self.tick
    }
}

fn wind_velocity_from_state(state: &Option<monsters::ModelAnimationState>) -> [i16; 3] {
    state.as_ref().map_or([0, 0, 0], |w| {
        [
            (w.current[0] >> 16) as i16,
            (w.current[1] >> 16) as i16,
            (w.current[2] >> 16) as i16,
        ]
    })
}
