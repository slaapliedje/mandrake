use std::collections::HashMap;

use mandrake_m3_render::{FireSparkInstance, GroundFireCardInstance};
use mandrake_m3_sim::M3FireCellSnapshot;

use crate::fire_fx::{hash_f32, smoothstep_f32};

use super::emit_rising_embers;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::m3) struct GroundFireBirth {
    pub(in crate::m3) birth_t: f32,
    pub(in crate::m3) spread_from: Option<(i16, i16)>,
    pub(in crate::m3) last_seen_stamp: u64,
}

const GROUND_FIRE_SUB_DELAYS_SEC: [f32; 4] = [0.0, 0.16, 0.32, 0.48];
const GROUND_FIRE_SUB_GROW_SEC: f32 = 0.95;
const GROUND_FIRE_GROW_TOTAL_SEC: f32 = 1.43;
const GROUND_FIRE_DIE_TICKS: f32 = 24.0;
const GROUND_FIRE_SPREAD_HOP_WINDOW_SEC: f32 = 0.38;
const GROUND_FIRE_SPREAD_IGNITE_DELAY_SEC: f32 = 0.18;

fn find_burning_spread_source(
    ground_fire_birth: &HashMap<(i16, i16), GroundFireBirth>,
    cx: i16,
    cy: i16,
    t_sec: f32,
) -> Option<(i16, i16)> {
    const CARDINALS: [(i16, i16); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
    const DIAGONALS: [(i16, i16); 4] = [(-1, -1), (1, -1), (-1, 1), (1, 1)];
    let cutoff = t_sec - 0.05;
    for neighbors in [&CARDINALS[..], &DIAGONALS[..]] {
        let mut best: Option<((i16, i16), f32)> = None;
        for &(dx, dy) in neighbors {
            let key = (cx.wrapping_add(dx), cy.wrapping_add(dy));
            if let Some(entry) = ground_fire_birth.get(&key)
                && entry.birth_t < cutoff
                && best.is_none_or(|(_, best_t)| entry.birth_t < best_t)
            {
                best = Some((key, entry.birth_t));
            }
        }
        if let Some((key, _)) = best {
            return Some(key);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn emit_hopping_spread_sparks(
    mesh: &mandrake_tag::mesh::MeshTag,
    src_cell: (i16, i16),
    dst_cell: (i16, i16),
    age_sec: f32,
    cell_seed: u32,
    die_s: f32,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if die_s <= 1e-3 || age_sec < 0.0 || age_sec > GROUND_FIRE_SPREAD_HOP_WINDOW_SEC {
        return;
    }
    let half_w = f32::from(mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.cell_height) * 0.5;
    let src_col_base = f32::from(src_cell.0) + 0.5;
    let src_row_base = f32::from(src_cell.1) + 0.5;
    let dst_col_base = f32::from(dst_cell.0) + 0.5;
    let dst_row_base = f32::from(dst_cell.1) + 0.5;

    let schedules: [(f32, f32); 3] = [(0.00, 0.20), (0.06, 0.24), (0.12, 0.26)];
    for (i, &(launch_t, dur)) in schedules.iter().enumerate() {
        let u = (age_sec - launch_t) / dur;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let s0 = cell_seed.wrapping_add((i as u32 + 1).wrapping_mul(12_973));
        let src_col = src_col_base + (hash_f32(s0 ^ 1) - 0.5) * 0.52;
        let src_row = src_row_base + (hash_f32(s0 ^ 2) - 0.5) * 0.52;
        let dst_col = if i == 0 {
            dst_col_base + (hash_f32(cell_seed ^ 1) - 0.5) * 0.60
        } else {
            dst_col_base + (hash_f32(s0 ^ 3) - 0.5) * 0.64
        };
        let dst_row = if i == 0 {
            dst_row_base + (hash_f32(cell_seed ^ 2) - 0.5) * 0.60
        } else {
            dst_row_base + (hash_f32(s0 ^ 4) - 0.5) * 0.64
        };
        let p0 = [
            half_w - src_col,
            mesh.terrain_height_at(src_col, src_row) + 0.20 + hash_f32(s0 ^ 5) * 0.16,
            src_row - half_d,
        ];
        let p1 = [
            half_w - dst_col,
            mesh.terrain_height_at(dst_col, dst_row) + 0.03,
            dst_row - half_d,
        ];
        let peak_h = 0.36 + hash_f32(s0 ^ 6) * 0.26;
        let eval_arc = |t_u: f32| -> ([f32; 3], [f32; 3]) {
            let col = src_col + (dst_col - src_col) * t_u;
            let row = src_row + (dst_row - src_row) * t_u;
            let base_y = p0[1] + (p1[1] - p0[1]) * t_u;
            let ground_y = mesh.terrain_height_at(col, row) + 0.02;
            let y = base_y.max(ground_y) + 4.0 * peak_h * t_u * (1.0 - t_u);
            let pos = [
                p0[0] + (p1[0] - p0[0]) * t_u,
                y,
                p0[2] + (p1[2] - p0[2]) * t_u,
            ];
            let vel = [
                (p1[0] - p0[0]) / dur,
                ((p1[1] - p0[1]) + 4.0 * peak_h * (1.0 - 2.0 * t_u)) / dur,
                (p1[2] - p0[2]) / dur,
            ];
            (pos, vel)
        };
        let (pos, vel) = eval_arc(u);
        let alpha =
            smoothstep_f32(0.0, 0.08, u) * (1.0 - smoothstep_f32(0.84, 1.0, u)) * die_s * 1.15;
        if alpha <= 1e-3 {
            continue;
        }
        let temp = (0.82 - u * 0.36).clamp(0.32, 0.86);
        let size = 0.026 + hash_f32(s0 ^ 7) * 0.012;
        sparks.push(FireSparkInstance {
            pos_size: [pos[0], pos[1], pos[2], size],
            vel_temp: [vel[0], vel[1], vel[2], temp],
            alpha_stretch: [alpha, 0.48, hash_f32(s0 ^ 8), 0.0],
        });
        if i == 0 && u > 0.12 {
            let u_tail = (u - 0.11).clamp(0.0, 1.0);
            let (tail_pos, tail_vel) = eval_arc(u_tail);
            sparks.push(FireSparkInstance {
                pos_size: [tail_pos[0], tail_pos[1], tail_pos[2], size * 0.65],
                vel_temp: [
                    tail_vel[0] * 0.75,
                    tail_vel[1] * 0.75,
                    tail_vel[2] * 0.75,
                    (temp * 0.76).clamp(0.24, 0.78),
                ],
                alpha_stretch: [alpha * 0.60, 0.42, hash_f32(s0 ^ 9), 0.0],
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::m3) fn collect_ground_fire_cells(
    mesh: &mandrake_tag::mesh::MeshTag,
    fire_cells: &[M3FireCellSnapshot],
    cam_target: [f32; 3],
    cull_radius_sq: f32,
    sim_tick: u32,
    t_sec: f32,
    ground_fire_birth: &mut HashMap<(i16, i16), GroundFireBirth>,
    ground_fire_stamp: &mut u64,
    last_ground_fire_t: &mut Option<f32>,
    ground_cards: &mut Vec<GroundFireCardInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if last_ground_fire_t.is_some_and(|prev| t_sec + 1e-4 < prev) {
        ground_fire_birth.clear();
    }
    *last_ground_fire_t = Some(t_sec);
    if fire_cells.is_empty() {
        ground_fire_birth.clear();
        return;
    }

    *ground_fire_stamp = ground_fire_stamp.wrapping_add(1);
    if *ground_fire_stamp == 0 {
        *ground_fire_stamp = 1;
    }
    let stamp = *ground_fire_stamp;
    for cell in fire_cells {
        if let Some(entry) = ground_fire_birth.get_mut(&(cell.cx, cell.cy)) {
            entry.last_seen_stamp = stamp;
        }
    }
    ground_fire_birth.retain(|_, v| v.last_seen_stamp == stamp);

    let half_w = f32::from(mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.cell_height) * 0.5;

    for cell in fire_cells {
        let birth = if let Some(&existing) = ground_fire_birth.get(&(cell.cx, cell.cy)) {
            existing
        } else {
            let entry = if sim_tick == 0 {
                GroundFireBirth {
                    birth_t: t_sec - GROUND_FIRE_GROW_TOTAL_SEC,
                    spread_from: None,
                    last_seen_stamp: stamp,
                }
            } else {
                GroundFireBirth {
                    birth_t: t_sec,
                    spread_from: find_burning_spread_source(
                        ground_fire_birth,
                        cell.cx,
                        cell.cy,
                        t_sec,
                    ),
                    last_seen_stamp: stamp,
                }
            };
            ground_fire_birth.insert((cell.cx, cell.cy), entry);
            entry
        };
        let cell_seed =
            (cell.cx as u32).wrapping_mul(73_856_093) ^ (cell.cy as u32).wrapping_mul(19_349_663);
        let col_base = f32::from(cell.cx) + 0.5;
        let row_base = f32::from(cell.cy) + 0.5;
        let wx = half_w - col_base;
        let wz = row_base - half_d;
        let dx = wx - cam_target[0];
        let dz = wz - cam_target[2];
        if dx * dx + dz * dz > cull_radius_sq {
            continue;
        }
        let die_s = smoothstep_f32(
            0.0,
            1.0,
            (f32::from(cell.timer.max(0)) / GROUND_FIRE_DIE_TICKS).clamp(0.0, 1.0),
        );
        if die_s <= 1e-3 {
            continue;
        }
        let age_sec = (t_sec - birth.birth_t).max(0.0);
        if let Some(src_cell) = birth.spread_from {
            emit_hopping_spread_sparks(
                mesh,
                src_cell,
                (cell.cx, cell.cy),
                age_sec,
                cell_seed,
                die_s,
                sparks,
            );
        }
        let ignite_delay = if birth.spread_from.is_some() {
            GROUND_FIRE_SPREAD_IGNITE_DELAY_SEC
        } else {
            0.0
        };
        let ignite_age = (age_sec - ignite_delay).max(0.0);
        for (sub, &sub_delay) in GROUND_FIRE_SUB_DELAYS_SEC.iter().enumerate() {
            let local_t = ((ignite_age - sub_delay) / GROUND_FIRE_SUB_GROW_SEC).clamp(0.0, 1.0);
            let grow_s = smoothstep_f32(0.0, 1.0, local_t);
            let life_s = grow_s * die_s;
            let fade_eff = grow_s.powf(0.65) * die_s;
            if fade_eff <= 1e-3 {
                continue;
            }
            let s0 = cell_seed.wrapping_add((sub as u32).wrapping_mul(4099));
            let jx = (hash_f32(s0 ^ 1) - 0.5) * 0.84;
            let jz = (hash_f32(s0 ^ 2) - 0.5) * 0.84;
            let col = col_base + jx;
            let row = row_base + jz;
            let y = mesh.terrain_height_at(col, row) - 0.08 * life_s;
            let px = half_w - col;
            let pz = row - half_d;
            let w_base = 0.73 + hash_f32(s0 ^ 3) * 0.42;
            let h_base = w_base * (0.78 + hash_f32(s0 ^ 4) * 0.44);
            let w = w_base * (0.15 + 0.85 * life_s);
            let h = h_base * (0.08 + 0.92 * life_s);
            let lean_x = (hash_f32(s0 ^ 6) - 0.5) * 0.30;
            let lean_z = (hash_f32(s0 ^ 7) - 0.5) * 0.30;
            let flip = if (s0 & 1) == 0 { 1.0 } else { -1.0 };
            let layer_base = hash_f32(s0 ^ 8) * 5.0;
            let intensity = 0.68 + hash_f32(s0 ^ 9) * 0.24;
            ground_cards.push(GroundFireCardInstance {
                base_width: [px, y, pz, w],
                height_lean_seed: [h, lean_x, lean_z, hash_f32(s0 ^ 5)],
                layer_flip_int_fade: [layer_base, flip, intensity, fade_eff],
            });
            if sub == 0 && life_s > 0.15 {
                let ember_fade = smoothstep_f32(0.15, 0.75, life_s) * die_s * 0.70;
                emit_rising_embers(
                    [px, y, pz],
                    w * 0.48,
                    h * 1.25,
                    2,
                    t_sec,
                    s0,
                    ember_fade,
                    sparks,
                );
            }
        }
    }
}
