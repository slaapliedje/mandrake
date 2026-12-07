mod contrail;
mod ground_fire;
mod lpgr;
#[cfg(test)]
mod tests;
mod warlock;

use std::f32::consts::TAU;

use mandrake_m3_render::{
    FireSparkInstance, FireVolumeInstance, GroundFireCardInstance, LpgrParticle,
};

use crate::fire_fx::hash_f32;

use super::skmd::m3_fixed_f32_to_world;

pub(super) use contrail::{
    ContrailScratch, DocoContrailPoint, DocoProjectileTip, collect_doco_contrail_enhanced,
};
pub(super) use ground_fire::{GroundFireBirth, collect_ground_fire_cells};
pub(super) use lpgr::collect_lpgr_enhanced_fire;

pub(super) struct EnhancedFireSink<'a> {
    pub(super) ground_cards: &'a mut Vec<GroundFireCardInstance>,
    pub(super) volumes: &'a mut Vec<FireVolumeInstance>,
    pub(super) sparks: &'a mut Vec<FireSparkInstance>,
    pub(super) t_sec: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AirborneFireBrand {
    pub(super) world_pos: [f32; 3],
    pub(super) world_vel: [f32; 3],
    pub(super) speed: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FireballMotion {
    pub(super) head_pos: [f32; 3],
    pub(super) travel_dir: [f32; 3],
    pub(super) speed: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum GroundFireMotionState {
    Static,
    Airborne(AirborneFireBrand),
    Landed {
        elapsed_ticks: f32,
        just_landed: bool,
    },
}

pub(super) fn interp_particle_world(
    mesh: &mandrake_tag::mesh::MeshTag,
    p: &LpgrParticle,
    alpha: f32,
) -> [f32; 3] {
    let cur = p.world_fixed();
    let prev = p.prev_world_fixed;
    let ix = prev[0] as f32 + (cur[0] - prev[0]) as f32 * alpha;
    let iy = prev[1] as f32 + (cur[1] - prev[1]) as f32 * alpha;
    let iz = prev[2] as f32 + (cur[2] - prev[2]) as f32 * alpha;
    m3_fixed_f32_to_world(mesh, ix, iy, iz)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_rising_embers(
    origin: [f32; 3],
    radius: f32,
    height: f32,
    count: usize,
    t_sec: f32,
    seed: u32,
    fade: f32,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if fade <= 1e-3 {
        return;
    }
    for i in 0..count {
        let s0 = seed.wrapping_add((i as u32).wrapping_mul(7919));
        let cycle = 1.1 + hash_f32(s0 ^ 1) * 1.1;
        let phase = (t_sec / cycle + hash_f32(s0 ^ 2)).fract();
        let angle = hash_f32(s0 ^ 3) * TAU + phase * 3.8 + (hash_f32(s0 ^ 4) - 0.5) * 2.0;
        let spread = radius * (0.25 + phase * 1.15) * (0.4 + 0.6 * hash_f32(s0 ^ 5));
        let y = origin[1] + phase * height * 1.55;
        let x = origin[0] + angle.cos() * spread;
        let z = origin[2] + angle.sin() * spread;

        let vy = height / cycle;
        let vx = -angle.sin() * spread * 1.2;
        let vz = angle.cos() * spread * 1.2;
        let alpha = (phase * 6.0).min(1.0) * (1.0 - phase).powf(1.4) * fade * 0.9;
        let temp = (1.0 - phase * 0.85).clamp(0.1, 1.0);
        sparks.push(FireSparkInstance {
            pos_size: [x, y, z, 0.020 + hash_f32(s0 ^ 6) * 0.018],
            vel_temp: [vx, vy, vz, temp],
            alpha_stretch: [alpha, 0.45, hash_f32(s0 ^ 7), 0.0],
        });
    }
}

pub(super) fn sort_ground_fire_cards_back_to_front(
    cards: &mut [GroundFireCardInstance],
    camera_eye: [f32; 3],
) {
    if cards.len() <= 1 {
        return;
    }
    cards.sort_by(|a, b| {
        let da = (a.base_width[0] - camera_eye[0]).powi(2)
            + (a.base_width[1] - camera_eye[1]).powi(2)
            + (a.base_width[2] - camera_eye[2]).powi(2);
        let db = (b.base_width[0] - camera_eye[0]).powi(2)
            + (b.base_width[1] - camera_eye[1]).powi(2)
            + (b.base_width[2] - camera_eye[2]).powi(2);
        db.total_cmp(&da)
    });
}

pub(super) fn sort_fire_volumes_back_to_front(
    volumes: &mut [FireVolumeInstance],
    camera_eye: [f32; 3],
) {
    if volumes.len() <= 1 {
        return;
    }
    volumes.sort_by(|a, b| {
        let da = (a.center_kind[0] - camera_eye[0]).powi(2)
            + (a.center_kind[1] - camera_eye[1]).powi(2)
            + (a.center_kind[2] - camera_eye[2]).powi(2);
        let db = (b.center_kind[0] - camera_eye[0]).powi(2)
            + (b.center_kind[1] - camera_eye[1]).powi(2)
            + (b.center_kind[2] - camera_eye[2]).powi(2);
        db.total_cmp(&da)
    });
}
