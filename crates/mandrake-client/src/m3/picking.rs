use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_m3_sim::monsters::{monster_can_activate_object, monster_could_pick_up_object};
use mandrake_m3_sim::physics::OBJ_FLAG_INACTIVE;
use mandrake_m3_sim::{M3MonsterSnapshot, M3PlayerCommand, M3Sim, M3SimSnapshot};
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{SkanTag, SkmdTag};
use mandrake_view::camera::Camera;
use mandrake_view::m3::{PreparedSkmdPart, m3_model_matrix, resolve_skan_state_anim};
use mandrake_view::selection::PixelRect;

use crate::controls::{ControlAction, Controls, HeldKeys, MythKey};
use crate::picking::{ray_terrain_intersection, unproject_cursor};
use crate::selection_input::{
    self, ActionBuilder, MonsterPick, PollState, PressTarget, SelectionWorld,
};

use super::map::tag_data;
use super::skmd::{m3_fixed_to_world, transform_point};

pub(super) fn world_to_m3_fixed(mesh: &mandrake_tag::mesh::MeshTag, world: [f32; 3]) -> (i32, i32) {
    let half_w = f32::from(mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.cell_height) * 0.5;
    let col = half_w - world[0];
    let row = world[2] + half_d;
    ((col * 512.0).round() as i32, (row * 512.0).round() as i32)
}

pub(super) fn facing_angle_between(from_fixed: (i32, i32), to_fixed: (i32, i32)) -> u16 {
    let dx = (to_fixed.0 - from_fixed.0) as f32;
    let dy = (to_fixed.1 - from_fixed.1) as f32;
    if dx.abs() < 1e-3 && dy.abs() < 1e-3 {
        return 0;
    }
    let turns = (dy.atan2(dx) / std::f32::consts::TAU).rem_euclid(1.0);
    (turns * 65536.0).round() as u16
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct M3LocalBounds {
    pub(super) min: [f32; 3],
    pub(super) max: [f32; 3],
}

impl M3LocalBounds {
    pub(super) const DEFAULT: Self = Self {
        min: [-0.45, 0.0, -0.45],
        max: [0.45, 1.8, 0.45],
    };

    pub(super) fn corners(self) -> [[f32; 3]; 8] {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        [
            [x0, y0, z0],
            [x1, y0, z0],
            [x0, y1, z0],
            [x1, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x0, y1, z1],
            [x1, y1, z1],
        ]
    }
}

const OBJ_FLAG_UNPICKABLE: u32 = 0x2000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct M3SkmdPickCylinder {
    pub(super) radius_fixed: i32,
    pub(super) min_z_fixed: i32,
    pub(super) max_z_fixed: i32,
}

#[derive(Default)]
pub(super) struct M3PickBoundsCache {
    pub(super) by_skmd: HashMap<FourCC, Option<M3LocalBounds>>,
    pub(super) pick_cylinders_by_skmd: HashMap<FourCC, Vec<M3SkmdPickCylinder>>,
}

impl M3PickBoundsCache {
    pub(super) fn ensure_for_monsters(
        &mut self,
        archive: &TagArchive,
        monsters: &[M3MonsterSnapshot],
    ) {
        for m in monsters {
            let Some(skmd_id) = m.skmd_tag else {
                continue;
            };
            self.by_skmd
                .entry(skmd_id)
                .or_insert_with(|| compute_skmd_local_bounds(archive, skmd_id));
        }
    }

    pub(super) fn get(&self, skmd_tag: Option<FourCC>) -> M3LocalBounds {
        skmd_tag
            .and_then(|id| self.by_skmd.get(&id).copied().flatten())
            .unwrap_or(M3LocalBounds::DEFAULT)
    }

    pub(super) fn pick_cylinder(
        &mut self,
        archive: &TagArchive,
        skmd_tag: FourCC,
        part_index: u16,
    ) -> Option<M3SkmdPickCylinder> {
        let parts = self
            .pick_cylinders_by_skmd
            .entry(skmd_tag)
            .or_insert_with(|| load_skmd_pick_cylinders(archive, skmd_tag));
        parts.get(usize::from(part_index)).copied()
    }
}

fn read_be_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn load_skmd_pick_cylinders(archive: &TagArchive, skmd_id: FourCC) -> Vec<M3SkmdPickCylinder> {
    let Some(raw) = tag_data(archive, b"skmd", skmd_id) else {
        return Vec::new();
    };
    let Ok(skmd) = SkmdTag::from_bytes(&raw) else {
        return Vec::new();
    };
    skmd.parts
        .iter()
        .map(|part| M3SkmdPickCylinder {
            radius_fixed: read_be_i32(&part.raw_data, 0x44).unwrap_or(0),
            min_z_fixed: read_be_i32(&part.raw_data, 0x48).unwrap_or(0),
            max_z_fixed: read_be_i32(&part.raw_data, 0x4c).unwrap_or(0),
        })
        .collect()
}

pub(super) fn compute_skmd_local_bounds(
    archive: &TagArchive,
    skmd_id: FourCC,
) -> Option<M3LocalBounds> {
    let raw = tag_data(archive, b"skmd", skmd_id)?;
    let skmd = SkmdTag::from_bytes(&raw).ok()?;
    let skan = skmd
        .skan_tag
        .and_then(|id| tag_data(archive, b"skan", id))
        .and_then(|d| SkanTag::from_bytes(&d).ok());
    let default_anim = skan
        .as_ref()
        .and_then(|s| resolve_skan_state_anim(s, "idle"))
        .unwrap_or(0);

    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for part in &skmd.parts {
        let Some(prepared) = PreparedSkmdPart::from_part(part) else {
            continue;
        };
        let verts = prepared.skin_frame(skan.as_ref(), default_anim, 0);
        for v in verts {
            let p = v.position;
            if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() {
                for axis in 0..3 {
                    min[axis] = min[axis].min(p[axis]);
                    max[axis] = max[axis].max(p[axis]);
                }
                any = true;
            }
        }
    }
    if !any {
        return None;
    }
    if max[0] - min[0] < 0.25 {
        let mid = 0.5 * (min[0] + max[0]);
        min[0] = mid - 0.125;
        max[0] = mid + 0.125;
    }
    if max[1] - min[1] < 0.4 {
        max[1] = min[1] + 0.4;
    }
    if max[2] - min[2] < 0.25 {
        let mid = 0.5 * (min[2] + max[2]);
        min[2] = mid - 0.125;
        max[2] = mid + 0.125;
    }
    Some(M3LocalBounds { min, max })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectedMonsterBounds {
    pub(super) min_x: f32,
    pub(super) max_x: f32,
    pub(super) min_y: f32,
    pub(super) max_y: f32,
    pub(super) min_depth: f32,
}

pub(super) fn project_world_to_screen_vp(
    vp: &mandrake_view::camera::Mat4,
    viewport: (u32, u32),
    world_pos: [f32; 3],
) -> Option<(f32, f32, f32)> {
    let clip = vp.transform_point3(world_pos);
    if !clip[0].is_finite() || !clip[1].is_finite() || clip[2] < 0.0 || clip[2] > 1.0 {
        return None;
    }
    let sx = (clip[0] * 0.5 + 0.5) * viewport.0 as f32;
    let sy = (0.5 - clip[1] * 0.5) * viewport.1 as f32;
    Some((sx, sy, clip[2]))
}

pub(super) fn project_world_to_screen(
    camera: &Camera,
    viewport: (u32, u32),
    world_pos: [f32; 3],
) -> Option<(f32, f32, f32)> {
    let aspect = viewport.0 as f32 / viewport.1.max(1) as f32;
    let vp = camera.view_proj_matrix(aspect);
    project_world_to_screen_vp(&vp, viewport, world_pos)
}

pub(super) fn project_monster_screen_bounds(
    m: &M3MonsterSnapshot,
    mesh: &mandrake_tag::mesh::MeshTag,
    vp: &mandrake_view::camera::Mat4,
    viewport: (u32, u32),
    local_bounds: M3LocalBounds,
) -> Option<ProjectedMonsterBounds> {
    let feet = m3_fixed_to_world(mesh, m.x, m.y, m.z);
    let scale = if m.scale > 0 {
        f32::from(m.scale) / 256.0
    } else {
        1.0
    };
    let model = m3_model_matrix(feet, m.facing, scale);
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_depth = f32::INFINITY;
    let mut any = false;
    for corner in local_bounds.corners() {
        let world = transform_point(&model, corner);
        if let Some((sx, sy, depth)) = project_world_to_screen_vp(vp, viewport, world) {
            min_x = min_x.min(sx);
            max_x = max_x.max(sx);
            min_y = min_y.min(sy);
            max_y = max_y.max(sy);
            min_depth = min_depth.min(depth);
            any = true;
        }
    }
    any.then_some(ProjectedMonsterBounds {
        min_x,
        max_x,
        min_y,
        max_y,
        min_depth,
    })
}

pub(super) fn monster_is_hidden_submerged_enemy(m: &M3MonsterSnapshot, local_team: i16) -> bool {
    local_team >= 0 && m.submerged && m.team_index != local_team
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pick_monster_at_screen<'a>(
    monsters: &'a [M3MonsterSnapshot],
    mesh: &mandrake_tag::mesh::MeshTag,
    camera: &Camera,
    viewport: (u32, u32),
    cursor: (f32, f32),
    slop_px: f32,
    bounds: &M3PickBoundsCache,
    local_team: i16,
) -> Option<&'a M3MonsterSnapshot> {
    let aspect = viewport.0 as f32 / viewport.1.max(1) as f32;
    let vp = camera.view_proj_matrix(aspect);
    let res_scale = (viewport.1 as f32 / 720.0).max(1.0);
    let effective_slop = slop_px.max(0.0) * res_scale;
    let min_w = 12.0 * res_scale;
    let min_h = 16.0 * res_scale;

    let mut best_direct: Option<(f32, &M3MonsterSnapshot)> = None;
    let mut best_near: Option<(f32, f32, &M3MonsterSnapshot)> = None;

    for m in monsters {
        if !m.active || m.is_ambient || monster_is_hidden_submerged_enemy(m, local_team) {
            continue;
        }
        let Some(proj) =
            project_monster_screen_bounds(m, mesh, &vp, viewport, bounds.get(m.skmd_tag))
        else {
            continue;
        };
        let mut min_x = proj.min_x;
        let mut max_x = proj.max_x;
        let mut min_y = proj.min_y;
        let mut max_y = proj.max_y;
        if max_x - min_x < min_w {
            let cx = 0.5 * (min_x + max_x);
            min_x = cx - 0.5 * min_w;
            max_x = cx + 0.5 * min_w;
        }
        if max_y - min_y < min_h {
            let cy = 0.5 * (min_y + max_y);
            min_y = cy - 0.5 * min_h;
            max_y = cy + 0.5 * min_h;
        }
        let dx = (min_x - cursor.0).max(cursor.0 - max_x).max(0.0);
        let dy = (min_y - cursor.1).max(cursor.1 - max_y).max(0.0);
        let outside = dx.max(dy);
        if outside <= 0.0 {
            if best_direct.is_none_or(|(best_d, _)| proj.min_depth < best_d) {
                best_direct = Some((proj.min_depth, m));
            }
        } else if outside <= effective_slop
            && best_near.is_none_or(|(best_out, best_d, _)| {
                outside < best_out || (outside == best_out && proj.min_depth < best_d)
            })
        {
            best_near = Some((outside, proj.min_depth, m));
        }
    }
    best_direct
        .map(|(_, m)| m)
        .or_else(|| best_near.map(|(_, _, m)| m))
}

pub(super) fn select_monsters_in_box(
    monsters: &[M3MonsterSnapshot],
    mesh: &mandrake_tag::mesh::MeshTag,
    camera: &Camera,
    viewport: (u32, u32),
    rect: [f32; 4],
    bounds: &M3PickBoundsCache,
    local_team: i16,
) -> Vec<i16> {
    if local_team < 0 {
        return Vec::new();
    }
    let min_x = rect[0].min(rect[2]);
    let max_x = rect[0].max(rect[2]);
    let min_y = rect[1].min(rect[3]);
    let max_y = rect[1].max(rect[3]);
    let aspect = viewport.0 as f32 / viewport.1.max(1) as f32;
    let vp = camera.view_proj_matrix(aspect);
    monsters
        .iter()
        .filter(|m| m.active && m.controllable && !m.is_ambient && m.team_index == local_team)
        .filter_map(|m| {
            let proj =
                project_monster_screen_bounds(m, mesh, &vp, viewport, bounds.get(m.skmd_tag))?;
            (proj.max_x >= min_x
                && proj.min_x <= max_x
                && proj.max_y >= min_y
                && proj.min_y <= max_y)
                .then_some(m.monster_id)
        })
        .collect()
}

pub(super) fn select_same_type_on_screen(
    monsters: &[M3MonsterSnapshot],
    mesh: &mandrake_tag::mesh::MeshTag,
    camera: &Camera,
    viewport: (u32, u32),
    unit_tag: FourCC,
    local_team: i16,
) -> Vec<i16> {
    if local_team < 0 {
        return Vec::new();
    }
    let vw = viewport.0 as f32;
    let vh = viewport.1 as f32;
    monsters
        .iter()
        .filter(|m| {
            m.active
                && m.controllable
                && !m.is_ambient
                && m.team_index == local_team
                && m.unit_tag == unit_tag
        })
        .filter_map(|m| {
            let feet = m3_fixed_to_world(mesh, m.x, m.y, m.z);
            let (sx, sy, _) = project_world_to_screen(camera, viewport, feet)?;
            (sx >= 0.0 && sx <= vw && sy >= 0.0 && sy <= vh).then_some(m.monster_id)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum M3InteractiveObjectPick {
    PickUp {
        object_index: i16,
        object_identifier: i16,
    },
    Activate {
        object_index: i16,
        object_identifier: i16,
        activate: bool,
    },
}

fn object_pick_cylinder_world(
    archive: &TagArchive,
    bounds: &mut M3PickBoundsCache,
    obj: &mandrake_m3_sim::setup::M3Object,
    center: [f32; 3],
) -> Option<(f32, f32, f32)> {
    let (radius, min_z, max_z) = if let Some(skmd_tag) = obj.skmd_tag {
        let cyl = bounds.pick_cylinder(archive, skmd_tag, obj.skmd_part)?;
        let scale = if obj.scale > 0 {
            f32::from(obj.scale) / (512.0 * 256.0)
        } else {
            1.0 / 512.0
        };
        (
            cyl.radius_fixed as f32 * scale,
            cyl.min_z_fixed as f32 * scale,
            cyl.max_z_fixed as f32 * scale,
        )
    } else {
        (
            f32::from(obj.col_radius) / 512.0,
            f32::from(obj.min_z) / 512.0,
            f32::from(obj.max_z) / 512.0,
        )
    };
    if radius <= 0.0 || max_z <= min_z {
        return None;
    }
    Some((radius, center[1] + min_z, center[1] + max_z))
}

fn ray_vertical_cylinder_intersection(
    origin: [f32; 3],
    dir: [f32; 3],
    center: [f32; 3],
    radius: f32,
    y_min: f32,
    y_max: f32,
) -> Option<f32> {
    if radius <= 0.0 || y_max <= y_min {
        return None;
    }
    let ox = origin[0] - center[0];
    let oz = origin[2] - center[2];
    let r2 = radius * radius;
    if ox * ox + oz * oz <= r2 && origin[1] >= y_min && origin[1] <= y_max {
        return Some(0.0);
    }

    let mut best_t: Option<f32> = None;
    let mut consider = |t: f32| {
        if t >= 0.0 && best_t.is_none_or(|b| t < b) {
            best_t = Some(t);
        }
    };

    let dx = dir[0];
    let dz = dir[2];
    let a = dx * dx + dz * dz;
    if a > 1e-8 {
        let b = 2.0 * (ox * dx + oz * dz);
        let c = ox * ox + oz * oz - r2;
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let sqrt_disc = disc.sqrt();
            let inv_2a = 0.5 / a;
            for t in [(-b - sqrt_disc) * inv_2a, (-b + sqrt_disc) * inv_2a] {
                if t >= 0.0 {
                    let y = origin[1] + t * dir[1];
                    if y >= y_min && y <= y_max {
                        consider(t);
                    }
                }
            }
        }
    }

    if dir[1].abs() > 1e-8 {
        for cap_y in [y_min, y_max] {
            let t = (cap_y - origin[1]) / dir[1];
            if t >= 0.0 {
                let px = ox + t * dx;
                let pz = oz + t * dz;
                if px * px + pz * pz <= r2 {
                    consider(t);
                }
            }
        }
    }

    best_t
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pick_interactive_object_at_screen(
    sim: &M3Sim,
    archive: &TagArchive,
    mesh: &mandrake_tag::mesh::MeshTag,
    camera: &Camera,
    viewport: (u32, u32),
    cursor: (f32, f32),
    unit_ids: &[i16],
    bounds: &mut M3PickBoundsCache,
) -> Option<M3InteractiveObjectPick> {
    if unit_ids.is_empty() {
        return None;
    }
    let subjects: Vec<usize> = unit_ids
        .iter()
        .filter_map(|&uid| {
            sim.monsters
                .iter()
                .position(|m| m.identifier == uid && m.alive)
        })
        .collect();
    if subjects.is_empty() {
        return None;
    }

    let (origin, raw_dir) = unproject_cursor(cursor.0, cursor.1, viewport.0, viewport.1, camera);
    let len = (raw_dir[0] * raw_dir[0] + raw_dir[1] * raw_dir[1] + raw_dir[2] * raw_dir[2]).sqrt();
    if len <= 1e-8 {
        return None;
    }
    let dir = [raw_dir[0] / len, raw_dir[1] / len, raw_dir[2] / len];
    let terrain_t = ray_terrain_intersection(origin, dir, mesh).map_or(f32::INFINITY, |hit| {
        let dx = hit[0] - origin[0];
        let dy = hit[1] - origin[1];
        let dz = hit[2] - origin[2];
        (dx * dir[0] + dy * dir[1] + dz * dir[2]).max(0.0)
    });

    let mut best: Option<(f32, M3InteractiveObjectPick)> = None;

    for (obj_idx, obj) in sim.objects.iter().enumerate() {
        if (obj.flags & (OBJ_FLAG_INACTIVE | OBJ_FLAG_UNPICKABLE)) != 0
            || !obj.is_skeletal
            || obj.owner_type == 0
            || obj.owner_type == 2
        {
            continue;
        }
        let pick = if monster_can_activate_object(&sim.objects, obj_idx, true) {
            M3InteractiveObjectPick::Activate {
                object_index: obj_idx as i16,
                object_identifier: obj.identifier,
                activate: true,
            }
        } else if monster_can_activate_object(&sim.objects, obj_idx, false) {
            M3InteractiveObjectPick::Activate {
                object_index: obj_idx as i16,
                object_identifier: obj.identifier,
                activate: false,
            }
        } else if subjects.iter().all(|&mi| {
            monster_could_pick_up_object(
                &sim.data,
                &sim.objects,
                &sim.monsters,
                mi,
                obj_idx,
                obj.generation,
            ) != 0
        }) {
            M3InteractiveObjectPick::PickUp {
                object_index: obj_idx as i16,
                object_identifier: obj.identifier,
            }
        } else {
            continue;
        };

        let center = m3_fixed_to_world(mesh, obj.x, obj.y, obj.z);
        let Some((radius, y_min, y_max)) = object_pick_cylinder_world(archive, bounds, obj, center)
        else {
            continue;
        };
        let Some(t) = ray_vertical_cylinder_intersection(origin, dir, center, radius, y_min, y_max)
        else {
            continue;
        };
        if t <= terrain_t + 1e-4 && best.is_none_or(|(best_t, _)| t < best_t) {
            best = Some((t, pick));
        }
    }

    best.map(|(_, p)| p)
}

pub(super) fn command_for_bottom_button(
    button_idx: usize,
    unit_ids: Vec<i16>,
) -> Option<M3PlayerCommand> {
    if unit_ids.is_empty() {
        return None;
    }
    match button_idx {
        // Buttons 0..=2 are multiplayer team commands (Detach, Whisper, Ally).
        0..=2 => None,
        3 => Some(M3PlayerCommand::Stop { unit_ids }),
        4 => Some(M3PlayerCommand::Guard { unit_ids }),
        5 => Some(M3PlayerCommand::Scatter { unit_ids }),
        6 => Some(M3PlayerCommand::Retreat { unit_ids }),
        7 => Some(M3PlayerCommand::Special {
            unit_ids,
            target_id: None,
            target_pos: None,
        }),
        8..=17 => Some(M3PlayerCommand::Formation {
            unit_ids,
            formation: (button_idx - 8) as i16,
        }),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct M3MouseState {
    pub(super) cursor: (i32, i32),
    pub(super) left: bool,
    pub(super) right: bool,
    pub(super) left_pressed: bool,
    pub(super) right_pressed: bool,
    pub(super) press_cursor: Option<(i32, i32)>,
    pub(super) actions: ActionBuilder,
}

impl M3MouseState {
    pub(super) fn press(&mut self, left: bool) {
        self.press_cursor = Some(self.cursor);
        if left {
            self.left = true;
            self.left_pressed = true;
        } else {
            self.right = true;
            self.right_pressed = true;
        }
    }

    pub(super) fn release(&mut self, left: bool) {
        if left {
            self.left = false;
        } else {
            self.right = false;
        }
    }

    pub(super) fn clear_buttons(&mut self) {
        self.left = false;
        self.right = false;
        self.left_pressed = false;
        self.right_pressed = false;
        self.press_cursor = None;
    }

    pub(super) fn poll(
        &mut self,
        size: (u32, u32),
        keys: &HeldKeys,
        controls: &Controls,
        clear_selection: bool,
    ) -> selection_input::InputAction {
        let cursor = self.press_cursor.take().unwrap_or(self.cursor);
        let clamp = |v: i32, limit: u32| v.clamp(0, limit.saturating_sub(1) as i32) as i16;
        let mods = keys.modifiers();
        let state = PollState {
            cursor: (clamp(cursor.0, size.0), clamp(cursor.1, size.1)),
            left: self.left || self.left_pressed,
            right: self.right || self.right_pressed,
            alt: mods.alt,
            option: keys.is_down(MythKey::OPTION),
            control: mods.ctrl,
            shift: mods.shift,
            clear_selection,
            attack_ground: controls.is_held(ControlAction::AttackGround, keys),
        };
        self.left_pressed = false;
        self.right_pressed = false;
        self.actions.poll(state)
    }
}

pub(super) struct M3SelectionWorld<'a> {
    pub(super) mesh: &'a mandrake_tag::mesh::MeshTag,
    pub(super) camera: &'a Camera,
    pub(super) viewport: (u32, u32),
    pub(super) snap: &'a M3SimSnapshot,
    pub(super) sim: Option<&'a M3Sim>,
    pub(super) pick_bounds: &'a M3PickBoundsCache,
    pub(super) selected: Vec<u32>,
    pub(super) local_team: i16,
}

impl SelectionWorld for M3SelectionWorld<'_> {
    fn press_target(&mut self, cursor: (i16, i16)) -> PressTarget {
        let pos = (f32::from(cursor.0), f32::from(cursor.1));
        if let Some(m) = pick_monster_at_screen(
            &self.snap.monsters,
            self.mesh,
            self.camera,
            self.viewport,
            pos,
            8.0,
            self.pick_bounds,
            self.local_team,
        ) {
            let id = u32::from(m.monster_id.max(0) as u16);
            let pick = if m.controllable && self.local_team >= 0 && m.team_index == self.local_team
            {
                MonsterPick::own(id, self.selected.contains(&id))
            } else {
                MonsterPick::enemy(id)
            };
            return PressTarget::Unit(pick);
        }
        self.polygon_target(cursor)
    }

    fn band_units(&mut self, rect: PixelRect) -> Vec<u32> {
        select_monsters_in_box(
            &self.snap.monsters,
            self.mesh,
            self.camera,
            self.viewport,
            [
                rect.left as f32,
                rect.top as f32,
                rect.right as f32,
                rect.bottom as f32,
            ],
            self.pick_bounds,
            self.local_team,
        )
        .into_iter()
        .filter_map(|id| (id >= 0).then_some(id as u32))
        .collect()
    }

    fn gesture_point(&mut self, cursor: (i16, i16)) -> Option<(i32, i32)> {
        let (origin, dir) = unproject_cursor(
            f32::from(cursor.0),
            f32::from(cursor.1),
            self.viewport.0,
            self.viewport.1,
            self.camera,
        );
        let world = ray_terrain_intersection(origin, dir, self.mesh)?;
        Some(world_to_m3_fixed(self.mesh, world))
    }

    fn unit_location(&mut self, id: u32) -> Option<(i32, i32)> {
        let target_id = id as i16;
        self.snap
            .monsters
            .iter()
            .find(|m| m.active && m.monster_id == target_id)
            .map(|m| (m.x, m.y))
    }

    fn same_type_flood(&mut self, base: u32) -> Vec<u32> {
        let base_id = base as i16;
        let Some(unit_tag) = self
            .snap
            .monsters
            .iter()
            .find(|m| m.active && m.monster_id == base_id)
            .map(|m| m.unit_tag)
        else {
            return vec![base];
        };
        select_same_type_on_screen(
            &self.snap.monsters,
            self.mesh,
            self.camera,
            self.viewport,
            unit_tag,
            self.local_team,
        )
        .into_iter()
        .filter_map(|id| (id >= 0).then_some(id as u32))
        .collect()
    }

    fn monster_visible(&mut self, id: u32) -> bool {
        let target_id = id as i16;
        self.snap.monsters.iter().any(|m| {
            m.active
                && !monster_is_hidden_submerged_enemy(m, self.local_team)
                && m.monster_id == target_id
        })
    }

    fn special_against_friendlies(&mut self, selection: &[u32]) -> Vec<u32> {
        let Some(sim) = self.sim else {
            return Vec::new();
        };
        let ids: Vec<i16> = selection.iter().map(|&id| id as i16).collect();
        sim.special_against_friendlies(&ids)
            .into_iter()
            .filter_map(|id| (id >= 0).then_some(id as u32))
            .collect()
    }

    fn all_controlled(&mut self, selection: &[u32]) -> bool {
        if self.local_team < 0 {
            return false;
        }
        selection.iter().all(|&id| {
            let target_id = id as i16;
            self.snap.monsters.iter().any(|m| {
                m.active
                    && m.controllable
                    && m.team_index == self.local_team
                    && m.monster_id == target_id
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "slow-tests")]
    use clap::Parser;

    #[cfg(feature = "slow-tests")]
    use crate::args::Args;

    use super::super::hud_sync::*;
    #[cfg(feature = "slow-tests")]
    use super::super::map::*;
    use super::super::picking::*;

    use super::super::test_support::*;

    #[cfg(feature = "slow-tests")]
    use super::super::game_scene::*;

    #[test]
    fn picking_box_select_and_same_type_selection() {
        let map = test_map();
        let camera = Camera::new([0.0, 0.0, 0.0], 18.0, 0.0, 0.7);
        let viewport = (1280, 720);
        let center_fixed = world_to_m3_fixed(&map.mesh.mesh, [0.0, 0.0, 0.0]);
        let right_fixed = world_to_m3_fixed(&map.mesh.mesh, [2.0, 0.0, 0.0]);
        let enemy_fixed = world_to_m3_fixed(&map.mesh.mesh, [-2.0, 0.0, 0.0]);

        let monsters = vec![
            make_monster(1, center_fixed.0, center_fixed.1, 0, true, *b"warr"),
            make_monster(2, right_fixed.0, right_fixed.1, 0, true, *b"warr"),
            make_monster(3, enemy_fixed.0, enemy_fixed.1, 1, false, *b"myrk"),
        ];

        let bounds = M3PickBoundsCache::default();
        let (sx, sy, _) = project_world_to_screen(&camera, viewport, [0.0, 0.5, 0.0])
            .expect("center monster projects on screen");
        let picked = pick_monster_at_screen(
            &monsters,
            &map.mesh.mesh,
            &camera,
            viewport,
            (sx, sy),
            8.0,
            &bounds,
            0,
        )
        .expect("picks center monster");
        assert_eq!(picked.monster_id, 1);

        let boxed = select_monsters_in_box(
            &monsters,
            &map.mesh.mesh,
            &camera,
            viewport,
            [0.0, 0.0, 1280.0, 720.0],
            &bounds,
            0,
        );
        assert_eq!(boxed, vec![1, 2]);

        let same_type = select_same_type_on_screen(
            &monsters,
            &map.mesh.mesh,
            &camera,
            viewport,
            FourCC::new(*b"warr"),
            0,
        );
        assert_eq!(same_type, vec![1, 2]);
    }

    #[test]
    fn bottom_bar_order_mapping_and_facing_angle() {
        for idx in 0..=2 {
            assert_eq!(command_for_bottom_button(idx, vec![1, 2]), None);
        }
        assert_eq!(
            command_for_bottom_button(3, vec![1, 2]),
            Some(M3PlayerCommand::Stop {
                unit_ids: vec![1, 2]
            })
        );
        assert_eq!(
            command_for_bottom_button(4, vec![1]),
            Some(M3PlayerCommand::Guard { unit_ids: vec![1] })
        );
        assert_eq!(
            command_for_bottom_button(5, vec![1]),
            Some(M3PlayerCommand::Scatter { unit_ids: vec![1] })
        );
        assert_eq!(
            command_for_bottom_button(6, vec![1]),
            Some(M3PlayerCommand::Retreat { unit_ids: vec![1] })
        );
        assert_eq!(
            command_for_bottom_button(7, vec![1]),
            Some(M3PlayerCommand::Special {
                unit_ids: vec![1],
                target_id: None,
                target_pos: None,
            })
        );
        assert_eq!(
            command_for_bottom_button(12, vec![1, 2]),
            Some(M3PlayerCommand::Formation {
                unit_ids: vec![1, 2],
                formation: 4,
            })
        );
        assert_eq!(command_for_bottom_button(18, vec![1]), None);
        assert_eq!(command_for_bottom_button(3, vec![]), None);

        assert_eq!(facing_angle_between((0, 0), (512, 0)), 0);
        assert_eq!(facing_angle_between((0, 0), (0, 512)), 0x4000);
        assert_eq!(facing_angle_between((0, 0), (-512, 0)), 0x8000);
        assert_eq!(facing_angle_between((0, 0), (0, -512)), 0xc000);
    }

    #[test]
    fn world_to_m3_fixed_round_trip_and_raycast_matches_x_flip() {
        let map = test_map();
        let mesh = &map.mesh.mesh;
        let half_w = f32::from(mesh.cell_width) * 0.5;
        let half_d = f32::from(mesh.cell_height) * 0.5;

        for &(fx, fy, fz) in &[
            (0, 0, 0),
            (512 * 16, 512 * 16, 0),
            (512 * 5 + 128, 512 * 23 + 384, 512 * 2),
            (512 * 31, 512, -256),
        ] {
            let w = m3_fixed_to_world(mesh, fx, fy, fz);
            assert!((w[0] - (half_w - fx as f32 / 512.0)).abs() < 1e-4);
            assert!((w[2] - (fy as f32 / 512.0 - half_d)).abs() < 1e-4);
            let (rx, ry) = world_to_m3_fixed(mesh, w);
            assert_eq!((rx, ry), (fx, fy));
        }

        let low_col = m3_fixed_to_world(mesh, 512 * 4, 512 * 16, 0);
        let high_col = m3_fixed_to_world(mesh, 512 * 20, 512 * 16, 0);
        assert!(low_col[0] > high_col[0]);

        let camera = Camera::new([0.0, 0.0, 0.0], 18.0, 0.0, 0.7);
        let viewport = (1280, 720);
        let target_world = [3.5, 0.0, -2.5];
        let (sx, sy, _) =
            project_world_to_screen(&camera, viewport, target_world).expect("target projects");
        let (origin, dir) = unproject_cursor(sx, sy, viewport.0, viewport.1, &camera);
        let hit = ray_terrain_intersection(origin, dir, mesh).expect("ray hits terrain");
        let expected = world_to_m3_fixed(mesh, target_world);
        let actual = world_to_m3_fixed(mesh, hit);
        assert!((actual.0 - expected.0).abs() <= 160);
        assert!((actual.1 - expected.1).abs() <= 160);
    }

    #[test]
    fn picking_hits_feet_torso_and_head_at_1080p_and_4k_zoomed_in() {
        let map = test_map();
        let mesh = &map.mesh.mesh;
        let skmd_id = FourCC::new(*b"tall");
        let mut bounds = M3PickBoundsCache::default();
        bounds.by_skmd.insert(
            skmd_id,
            Some(M3LocalBounds {
                min: [-0.5, 0.0, -0.5],
                max: [0.5, 2.2, 0.5],
            }),
        );

        let pos_fixed = world_to_m3_fixed(mesh, [0.0, 0.0, 0.0]);
        let mut unit = make_monster(7, pos_fixed.0, pos_fixed.1, 0, true, *b"warr");
        unit.skmd_tag = Some(skmd_id);
        unit.scale = 384;
        let monsters = vec![unit];

        for &(vw, vh) in &[(1920u32, 1080u32), (3840u32, 2160u32)] {
            let viewport = (vw, vh);
            let camera = Camera::new([0.0, 1.5, 0.0], 7.0, 0.0, 0.35);
            let vp = camera.view_proj_matrix(vw as f32 / vh as f32);
            let proj = project_monster_screen_bounds(
                &monsters[0],
                mesh,
                &vp,
                viewport,
                bounds.get(monsters[0].skmd_tag),
            )
            .expect("unit bounds project on screen");
            let screen_h = proj.max_y - proj.min_y;
            assert!(
                screen_h > 150.0,
                "expected zoomed-in height > 150px at {vw}x{vh}, got {screen_h:.1}"
            );

            for &(label, wy) in &[("feet", 0.1), ("torso", 1.65), ("head", 3.2)] {
                let (sx, sy, _) = project_world_to_screen(&camera, viewport, [0.0, wy, 0.0])
                    .expect("sample point projects");
                let hit = pick_monster_at_screen(
                    &monsters,
                    mesh,
                    &camera,
                    viewport,
                    (sx, sy),
                    0.0,
                    &bounds,
                    0,
                );
                assert_eq!(
                    hit.map(|m| m.monster_id),
                    Some(7),
                    "expected hit at {label} ({sx:.1}, {sy:.1}) on {vw}x{vh} (h={screen_h:.1})"
                );
            }

            let miss_points = [
                (proj.min_x - 80.0, 0.5 * (proj.min_y + proj.max_y)),
                (proj.max_x + 80.0, 0.5 * (proj.min_y + proj.max_y)),
                (0.5 * (proj.min_x + proj.max_x), proj.min_y - 80.0),
                (0.5 * (proj.min_x + proj.max_x), proj.max_y + 80.0),
            ];
            for (mx, my) in miss_points {
                assert!(
                    pick_monster_at_screen(
                        &monsters,
                        mesh,
                        &camera,
                        viewport,
                        (mx, my),
                        8.0,
                        &bounds,
                        0,
                    )
                    .is_none(),
                    "expected miss at ({mx:.1}, {my:.1}) outside bounds on {vw}x{vh}"
                );
            }

            let head_box = [
                proj.min_x + 5.0,
                proj.min_y + 5.0,
                proj.max_x - 5.0,
                proj.min_y + 25.0,
            ];
            assert_eq!(
                select_monsters_in_box(&monsters, mesh, &camera, viewport, head_box, &bounds, 0),
                vec![7]
            );
            let miss_box = [
                proj.max_x + 40.0,
                proj.min_y,
                proj.max_x + 120.0,
                proj.max_y,
            ];
            assert!(
                select_monsters_in_box(&monsters, mesh, &camera, viewport, miss_box, &bounds, 0)
                    .is_empty()
            );
        }
    }

    #[test]
    fn picking_prefers_closer_overlapping_unit_and_direct_hit_over_slop() {
        let map = test_map();
        let mesh = &map.mesh.mesh;
        let bounds = M3PickBoundsCache::default();
        let viewport = (1920, 1080);
        let camera = Camera::new([0.0, 0.8, 0.0], 10.0, 0.0, 0.25);

        let near_fixed = world_to_m3_fixed(mesh, [0.0, 0.0, 1.0]);
        let far_fixed = world_to_m3_fixed(mesh, [0.0, 0.0, -1.0]);
        let near = make_monster(10, near_fixed.0, near_fixed.1, 0, true, *b"warr");
        let far = make_monster(20, far_fixed.0, far_fixed.1, 1, false, *b"myrk");

        let (sx, sy, _) = project_world_to_screen(&camera, viewport, [0.0, 0.9, 1.0])
            .expect("near torso projects");
        for order in [
            &[far.clone(), near.clone()][..],
            &[near.clone(), far.clone()][..],
        ] {
            let picked =
                pick_monster_at_screen(order, mesh, &camera, viewport, (sx, sy), 8.0, &bounds, 0)
                    .expect("picks overlapping unit");
            assert_eq!(picked.monster_id, 10);
        }

        let mut tall_far = far;
        tall_far.scale = 512;
        let (head_x, head_y, _) = project_world_to_screen(&camera, viewport, [0.0, 3.4, -1.0])
            .expect("tall far head projects");
        let pair = [near, tall_far];
        let picked_head = pick_monster_at_screen(
            &pair,
            mesh,
            &camera,
            viewport,
            (head_x, head_y),
            8.0,
            &bounds,
            0,
        )
        .expect("direct hit on tall far head");
        assert_eq!(picked_head.monster_id, 20);
    }

    #[test]
    fn submerged_enemy_hidden_from_picking_and_hud_while_allied_and_surfaced_visible() {
        let map = test_map();
        let viewport = (1024u32, 768u32);
        let camera = Camera {
            target: [0.0, 0.0, 0.0],
            distance: 20.0,
            pitch: 0.7,
            ..Default::default()
        };

        let mut submerged_enemy = make_monster(1, 0, 0, 1, false, *b"wigh");
        submerged_enemy.submerged = true;
        let surfaced_enemy = make_monster(2, 2048, 0, 1, false, *b"wigh");
        let mut submerged_ally = make_monster(3, -2048, 0, 0, true, *b"berz");
        submerged_ally.submerged = true;

        let snap = test_snapshot(vec![
            submerged_enemy.clone(),
            surfaced_enemy.clone(),
            submerged_ally.clone(),
        ]);

        let hud_units = hud_units_from_snapshot(&map.mesh.mesh, &snap, &[], None);
        assert_eq!(
            hud_units.len(),
            2,
            "submerged enemy must be omitted from HUD units while surfaced enemy and submerged ally remain"
        );
        assert!(hud_units.iter().any(|u| u.team == 1 && !u.submerged));
        assert!(hud_units.iter().any(|u| u.team == 0 && u.submerged));

        let bounds = M3PickBoundsCache::default();
        let project_center = |m: &M3MonsterSnapshot| {
            let feet = m3_fixed_to_world(&map.mesh.mesh, m.x, m.y, m.z);
            let (sx, sy, _) =
                project_world_to_screen(&camera, viewport, feet).expect("project monster");
            (sx, sy)
        };

        let sub_enemy_px = project_center(&submerged_enemy);
        assert!(
            pick_monster_at_screen(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                sub_enemy_px,
                6.0,
                &bounds,
                0,
            )
            .is_none(),
            "submerged enemy must not be pickable"
        );

        let surf_enemy_px = project_center(&surfaced_enemy);
        assert_eq!(
            pick_monster_at_screen(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                surf_enemy_px,
                6.0,
                &bounds,
                0,
            )
            .map(|m| m.monster_id),
            Some(2),
            "surfaced enemy must be pickable"
        );

        let sub_ally_px = project_center(&submerged_ally);
        assert_eq!(
            pick_monster_at_screen(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                sub_ally_px,
                6.0,
                &bounds,
                0,
            )
            .map(|m| m.monster_id),
            Some(3),
            "submerged allied unit must remain pickable"
        );

        let mut world = M3SelectionWorld {
            mesh: &map.mesh.mesh,
            camera: &camera,
            viewport,
            snap: &snap,
            sim: None,
            pick_bounds: &bounds,
            selected: Vec::new(),
            local_team: 0,
        };
        assert!(!world.monster_visible(1));
        assert!(world.monster_visible(2));
        assert!(world.monster_visible(3));
    }

    #[test]
    fn non_zero_local_team_selects_own_units_and_treats_team_zero_as_enemy() {
        let map = test_map();
        let camera = Camera::new([0.0, 0.0, 0.0], 18.0, 0.0, 0.7);
        let viewport = (1280, 720);
        let own_a = world_to_m3_fixed(&map.mesh.mesh, [0.0, 0.0, 0.0]);
        let own_b = world_to_m3_fixed(&map.mesh.mesh, [2.0, 0.0, 0.0]);
        let team0 = world_to_m3_fixed(&map.mesh.mesh, [-2.0, 0.0, 0.0]);
        let sub_own = world_to_m3_fixed(&map.mesh.mesh, [4.0, 0.0, 0.0]);
        let sub_enemy = world_to_m3_fixed(&map.mesh.mesh, [-4.0, 0.0, 0.0]);

        let mut own_submerged = make_monster(4, sub_own.0, sub_own.1, 3, true, *b"wigh");
        own_submerged.submerged = true;
        let mut team0_submerged = make_monster(5, sub_enemy.0, sub_enemy.1, 0, false, *b"wigh");
        team0_submerged.submerged = true;

        let snap = test_snapshot(vec![
            make_monster(1, own_a.0, own_a.1, 3, true, *b"warr"),
            make_monster(2, own_b.0, own_b.1, 3, true, *b"warr"),
            make_monster(3, team0.0, team0.1, 0, true, *b"warr"),
            own_submerged,
            team0_submerged,
        ]);

        let bounds = M3PickBoundsCache::default();
        let boxed = select_monsters_in_box(
            &snap.monsters,
            &map.mesh.mesh,
            &camera,
            viewport,
            [0.0, 0.0, 1280.0, 720.0],
            &bounds,
            3,
        );
        assert_eq!(boxed, vec![1, 2, 4]);

        let same_type = select_same_type_on_screen(
            &snap.monsters,
            &map.mesh.mesh,
            &camera,
            viewport,
            FourCC::new(*b"warr"),
            3,
        );
        assert_eq!(same_type, vec![1, 2]);

        let mut world = M3SelectionWorld {
            mesh: &map.mesh.mesh,
            camera: &camera,
            viewport,
            snap: &snap,
            sim: None,
            pick_bounds: &bounds,
            selected: Vec::new(),
            local_team: 3,
        };
        let (own_sx, own_sy, _) =
            project_world_to_screen(&camera, viewport, [0.0, 0.5, 0.0]).expect("own unit projects");
        let (t0_sx, t0_sy, _) = project_world_to_screen(&camera, viewport, [-2.0, 0.5, 0.0])
            .expect("team 0 unit projects");

        assert_eq!(
            world.press_target((own_sx.round() as i16, own_sy.round() as i16)),
            PressTarget::Unit(MonsterPick::own(1, false))
        );
        assert_eq!(
            world.press_target((t0_sx.round() as i16, t0_sy.round() as i16)),
            PressTarget::Unit(MonsterPick::enemy(3))
        );
        assert_eq!(
            world.band_units(PixelRect {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            }),
            vec![1, 2, 4]
        );
        assert_eq!(world.same_type_flood(1), vec![1, 2]);
        assert!(world.all_controlled(&[1, 2]));
        assert!(!world.all_controlled(&[3]));
        assert!(world.monster_visible(4));
        assert!(!world.monster_visible(5));
    }

    #[test]
    fn observer_mode_cannot_own_or_box_select_and_sees_submerged_units() {
        let map = test_map();
        let camera = Camera::new([0.0, 0.0, 0.0], 18.0, 0.0, 0.7);
        let viewport = (1280, 720);
        let p0 = world_to_m3_fixed(&map.mesh.mesh, [0.0, 0.0, 0.0]);
        let p1 = world_to_m3_fixed(&map.mesh.mesh, [2.0, 0.0, 0.0]);

        let mut submerged = make_monster(2, p1.0, p1.1, 2, false, *b"wigh");
        submerged.submerged = true;
        let snap = test_snapshot(vec![
            make_monster(1, p0.0, p0.1, 0, true, *b"warr"),
            submerged,
        ]);

        let bounds = M3PickBoundsCache::default();
        assert!(
            select_monsters_in_box(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                [0.0, 0.0, 1280.0, 720.0],
                &bounds,
                -1,
            )
            .is_empty()
        );
        assert!(
            select_same_type_on_screen(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                FourCC::new(*b"warr"),
                -1,
            )
            .is_empty()
        );

        let mut world = M3SelectionWorld {
            mesh: &map.mesh.mesh,
            camera: &camera,
            viewport,
            snap: &snap,
            sim: None,
            pick_bounds: &bounds,
            selected: Vec::new(),
            local_team: -1,
        };
        let (sx, sy, _) =
            project_world_to_screen(&camera, viewport, [0.0, 0.5, 0.0]).expect("unit projects");
        assert_eq!(
            world.press_target((sx.round() as i16, sy.round() as i16)),
            PressTarget::Unit(MonsterPick::enemy(1))
        );
        assert!(!world.all_controlled(&[1]));
        assert!(world.monster_visible(2));
        let (sub_sx, sub_sy, _) = project_world_to_screen(&camera, viewport, [2.0, 0.5, 0.0])
            .expect("submerged projects");
        assert_eq!(
            pick_monster_at_screen(
                &snap.monsters,
                &map.mesh.mesh,
                &camera,
                viewport,
                (sub_sx, sub_sy),
                8.0,
                &bounds,
                -1,
            )
            .map(|m| m.monster_id),
            Some(2)
        );
    }

    #[test]
    fn ray_vertical_cylinder_intersection_hits_side_cap_and_rejects_near_miss() {
        let center = [0.0, 1.0, 0.0];
        let hit_side = ray_vertical_cylinder_intersection(
            [0.0, 1.5, 4.0],
            [0.0, 0.0, -1.0],
            center,
            0.5,
            1.0,
            2.0,
        );
        assert!((hit_side.expect("side hit") - 3.5).abs() < 1e-5);

        let hit_cap = ray_vertical_cylinder_intersection(
            [0.2, 5.0, 0.0],
            [0.0, -1.0, 0.0],
            center,
            0.5,
            1.0,
            2.0,
        );
        assert!((hit_cap.expect("top cap hit") - 3.0).abs() < 1e-5);

        let miss_outside = ray_vertical_cylinder_intersection(
            [0.51, 1.5, 4.0],
            [0.0, 0.0, -1.0],
            center,
            0.5,
            1.0,
            2.0,
        );
        assert_eq!(miss_outside, None);

        let miss_above = ray_vertical_cylinder_intersection(
            [0.0, 2.05, 4.0],
            [0.0, 0.0, -1.0],
            center,
            0.5,
            1.0,
            2.0,
        );
        assert_eq!(miss_above, None);
    }
}
