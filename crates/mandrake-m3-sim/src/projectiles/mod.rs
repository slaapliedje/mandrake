mod death;
mod groups;
mod lightning;
mod spawn;
#[cfg(test)]
mod tests;
mod update;

pub(crate) use death::kill_monster_ctx;
pub use death::*;
pub use groups::*;
pub(crate) use groups::{
    DetonationOpts, detonate_projectile_ctx, emit_immediate_proj_lpgr, spawn_projectile_group_ctx,
    spawn_projectile_group_with_params_and_sound_id,
};
use lightning::*;
pub(crate) use lightning::{find_auto_target_monster, init_projectile_lightning};
pub use spawn::*;
pub(crate) use spawn::{
    free_projectile_object, spawn_projectile_inherited_attachment_with_id,
    spawn_projectile_with_id, wake_dormant_projectile,
};
pub(crate) use update::update_projectiles_ctx;
pub use update::*;

use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_math::engine::trig_tables;

use crate::ctx::M3SimCtx;
use crate::data::M3Data;
use crate::physics::{
    MOVE_FLAG_ENTERED_MEDIA, MOVE_FLAG_EXITED_MEDIA, MOVE_FLAG_OBJECT, MeshHeightMode,
    OBJ_FLAG_AT_REST, OBJ_FLAG_FLOATS, OBJ_FLAG_IN_MEDIA, OBJ_FLAG_INACTIVE,
    OBJ_FLAG_NO_OBJ_COLLISION, OBJ_FLAG_SUBMERGED, OBJE_FLAG_FOLLOWS_GROUND, get_mesh_height,
    line_segment_to_vector, mesh_cell,
};
use crate::rng::M3Rng;
use crate::setup::{M3Monster, M3Object, draw_skelmodel_instance, skmd_scaled_bounds};

pub const SITE_KILL_EXPLODE: u32 = 20;
pub const SITE_PRGR_COUNT: u32 = 21;
pub const SITE_PRGR_APPEAR: u32 = 22;
pub const SITE_PRGR_PART_Z: u32 = 23;
pub const SITE_PRGR_PART_DX: u32 = 24;
pub const SITE_PRGR_PART_DY: u32 = 25;
pub const SITE_PROJ_SCALE: u32 = 26;
pub const SITE_PROJ_VEL: u32 = 27;
pub const SITE_PROJ_JITTER_X: u32 = 28;
pub const SITE_PROJ_JITTER_Y: u32 = 29;
pub const SITE_PROJ_JITTER_Z: u32 = 30;
pub const SITE_PROJ_ANIM_SPEED: u32 = 31;
pub const SITE_PROJ_FLAG_20000: u32 = 32;
pub const SITE_SKAN_ANIM: u32 = 33;
pub const SITE_PROJ_LIFESPAN: u32 = 34;
pub const SITE_PROJ_DELAY: u32 = 35;
pub const SITE_PROJ_CONTRAIL: u32 = 36;
pub const SITE_PROJ_IMPACT: u32 = 37;
pub const SITE_PROJ_MEDIA_IMPACT: u32 = 38;
pub const SITE_PROJ_DUD: u32 = 39;
pub const SITE_PROJ_WEATHER_DUD: u32 = 50;
pub const SITE_LIGHTNING_CP: u32 = 51;
pub const SITE_STAIN_MESH: u32 = 111;

pub const DEATH_NORMAL: u32 = 0x2c;
pub const DEATH_EXPLODE: u32 = 0x2d;
pub const DEATH_VAPORIZE: u32 = 0x2e;

pub const MAX_GROUND_STAINS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3BloodMark {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub intensity: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3GroundStain {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub txst_tag: FourCC,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3SpriteContrailEvent {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub spri_tag: FourCC,
    pub scale: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3LpgrTargetBounds {
    pub origin: [i32; 3],
    pub radius: i16,
    pub min_z: i16,
    pub max_z: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3LpgrSpawnEvent {
    pub id: u64,
    pub tick: u32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub facing: u16,
    pub lpgr_tag: FourCC,
    pub team_index: Option<i16>,
    pub unit_tag: Option<FourCC>,
    pub team_colors: Option<([u8; 3], [u8; 3])>,
    pub start_fade_out: bool,
    pub target_bounds: Option<M3LpgrTargetBounds>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3DormantProjectile {
    pub def_tag: FourCC,
    pub object_index: usize,
    pub owner_monster: Option<usize>,
    pub visual_owner: Option<(i16, FourCC)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3DeathVisualEvent {
    pub tick: u32,
    pub object_index: usize,
    pub object_generation: u32,
    pub monster_index: usize,
    pub monster_tag: FourCC,
    pub skelmodel_id: u64,
    pub death_kind: u32,
    pub is_gibbed: bool,
    pub impact_origin: [i32; 3],
    pub impact_speed: i32,
    pub from_behind: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M3ExplosionVisualEvent {
    pub tick: u32,
    pub origin: [i32; 3],
    pub max_radius: i32,
    pub strength: i32,
    pub velocity_scale: i16,
    pub damage_type: i16,
}

#[derive(Debug, Clone, Default)]
pub struct M3ProjectileVisualEvents {
    pub blood_marks: Vec<M3BloodMark>,
    pub ground_stains: Vec<M3GroundStain>,
    pub sprite_contrails: Vec<M3SpriteContrailEvent>,
    pub lpgr_spawns: Vec<M3LpgrSpawnEvent>,
    pub dormant_projectiles: Vec<M3DormantProjectile>,
    pub death_events: Vec<M3DeathVisualEvent>,
    pub explosion_events: Vec<M3ExplosionVisualEvent>,
    pub(crate) total_ground_stains: usize,
    pub(crate) next_lpgr_spawn_id: u64,
    pub(crate) tain_holder: Option<usize>,
    pub(crate) touched_mesh_cells: std::collections::BTreeSet<usize>,
    pub(crate) mesh_height_epoch: u64,
}

impl M3ProjectileVisualEvents {
    pub fn push_death_event(&mut self, event: M3DeathVisualEvent) {
        self.death_events.push(event);
    }

    pub fn drain_death_events(&mut self) -> Vec<M3DeathVisualEvent> {
        std::mem::take(&mut self.death_events)
    }

    pub fn push_explosion_event(&mut self, event: M3ExplosionVisualEvent) {
        self.explosion_events.push(event);
    }

    pub fn drain_explosion_events(&mut self) -> Vec<M3ExplosionVisualEvent> {
        std::mem::take(&mut self.explosion_events)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_lpgr_spawn(
        &mut self,
        tick: u32,
        pos: [i32; 3],
        facing: u16,
        lpgr_tag: FourCC,
        team_index: Option<i16>,
        unit_tag: Option<FourCC>,
        target_bounds: Option<M3LpgrTargetBounds>,
    ) {
        self.emit_lpgr_spawn_with_fade_out(
            tick,
            pos,
            facing,
            lpgr_tag,
            team_index,
            unit_tag,
            false,
            target_bounds,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_lpgr_spawn_with_fade_out(
        &mut self,
        tick: u32,
        pos: [i32; 3],
        facing: u16,
        lpgr_tag: FourCC,
        team_index: Option<i16>,
        unit_tag: Option<FourCC>,
        start_fade_out: bool,
        target_bounds: Option<M3LpgrTargetBounds>,
    ) {
        self.next_lpgr_spawn_id = self.next_lpgr_spawn_id.wrapping_add(1);
        self.lpgr_spawns.push(M3LpgrSpawnEvent {
            id: self.next_lpgr_spawn_id,
            tick,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            facing,
            lpgr_tag,
            team_index,
            unit_tag,
            team_colors: None,
            start_fade_out,
            target_bounds,
        });
    }
}

#[derive(Debug, Clone)]
pub struct M3LightningState {
    pub ligh_tag: FourCC,
    pub origin: [i32; 3],
    pub dest: [i32; 3],
    pub cp1: [i32; 3],
    pub cp2: [i32; 3],
    pub prev_tip: [i32; 3],
    pub cur_tip: [i32; 3],
    pub origin_object: Option<(usize, u32)>,
    pub target_object: Option<(usize, u32)>,
    pub age: i32,
    pub state_ticks: i32,
    pub travel_ticks: i32,
    pub state: i16,
}

#[derive(Debug, Clone)]
pub struct M3Projectile {
    pub def_tag: FourCC,
    pub object_index: usize,
    pub flags: u16,
    pub vx: i16,
    pub vy: i16,
    pub vz: i16,
    pub contrail_ticks: i16,
    pub contrail_count: i16,
    pub contrail_fraction: u16,
    pub lifespan: i16,
    pub delay: i16,
    pub weather_dud_fraction: u16,
    pub last_stain_pos: [i32; 2],
    pub alive: bool,
    pub owner_monster: Option<usize>,
    pub visual_owner: Option<(i16, FourCC)>,
    pub owner_team: i16,
    pub target_monster: Option<usize>,
    pub target_pos: Option<[i32; 3]>,
    pub guided_speed: i32,
    pub min_target_dist: i32,
    pub lightning: Option<M3LightningState>,
    pub(crate) orphaned_lightning: Vec<M3LightningState>,
}

pub fn pick_skan_animation_index(
    data: &M3Data,
    rng: &mut M3Rng,
    skmd_tag: Option<FourCC>,
    state_index: i16,
    current_anim: Option<u16>,
) -> Option<u16> {
    if state_index < 0 {
        return None;
    }
    let skmd_id = skmd_tag?;
    let skan_id = data.skmd_defs.get(&skmd_id)?.skan_tag?;
    let skan = data.skan_defs.get(&skan_id)?;
    let state = skan.states.get(state_index as usize)?;
    if let Some(cur) = current_anim
        && state.anims.iter().any(|a| a.anim_index == cur)
    {
        return Some(cur);
    }
    if state.total_weight == 0 || state.anims.is_empty() {
        return state.anims.first().map(|a| a.anim_index);
    }
    let mut pick = (u32::from(rng.draw(SITE_SKAN_ANIM)) % state.total_weight) as i32;
    for entry in &state.anims {
        pick -= i32::from(entry.weight);
        if pick < 0 {
            return Some(entry.anim_index);
        }
    }
    state.anims.last().map(|a| a.anim_index)
}

#[derive(Debug, Clone, Copy)]
pub struct ProjectileSpawn {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub facing: u16,
    pub vx: i16,
    pub vy: i16,
    pub vz: i16,
}

#[derive(Debug, Clone, Copy)]
pub struct ProjectileGroupParams {
    pub flags: u32,
    pub origin: [i32; 3],
    pub speed: i32,
    pub vel: [i16; 3],
    pub owner_monster: Option<usize>,
    pub owner_object: Option<usize>,
    pub visual_owner: Option<(i16, FourCC)>,
}

pub(crate) const MAX_PROJECTILES: usize = 16_384;
const MAX_DETONATION_DEPTH: usize = 32;
