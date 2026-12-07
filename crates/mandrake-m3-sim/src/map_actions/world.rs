use std::collections::HashMap;

use mandrake_common::FourCC;

use crate::data::M3Data;
use crate::monsters::{MONS_FLAG_INACTIVE, MONS_FLAG_STOP, distance_2d};
use crate::physics::{OBJ_FLAG_INACTIVE, m3_arctangent as arctangent};
use crate::projectiles::M3Projectile;
use crate::rng::M3Rng;
use crate::setup::{M3Monster, M3Object};

use super::behaviors::{center_and_radius, polar_offset, teams_hostile};
use super::queries::issue_move_to;
use super::tactics::{SpatialSupergroup, legion_trig};
use super::*;

impl MapActionRuntime {
    pub(super) fn param_string(&self, idx: usize, name: &[u8; 4]) -> Option<String> {
        let vals = self.find_first_param_values(idx, name, Some(TYPE_STRING), 0)?;
        let bytes: Vec<u8> = vals
            .into_iter()
            .map(|v| (v & 0xff) as u8)
            .take_while(|&b| b != 0)
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub(super) fn collect_action_objects(
        &self,
        idx: usize,
        include_monsters: bool,
        include_objects: bool,
        include_scenery: bool,
        objects: &[M3Object],
        monsters: &[M3Monster],
    ) -> Vec<usize> {
        let mut out = Vec::new();
        if include_monsters {
            let mut ids = Vec::new();
            self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut ids);
            for id in ids {
                if let Some(m) = monsters
                    .iter()
                    .find(|m| m.alive && i32::from(m.identifier) == id)
                {
                    let oi = m.object_index;
                    if oi < objects.len() && !out.contains(&oi) {
                        out.push(oi);
                    }
                }
            }
        }
        if include_objects {
            let mut ids = Vec::new();
            self.collect_param_values_typed(idx, b"obje", TYPE_OBJECTS, 0, &mut ids);
            for id in ids {
                if id >= 0 {
                    let oi = id as usize;
                    if oi < objects.len() && !out.contains(&oi) {
                        out.push(oi);
                    }
                }
            }
        }
        if include_scenery {
            let mut ids = Vec::new();
            self.collect_param_values_typed(idx, b"sobj", TYPE_SCENERY_OBJECT, 0, &mut ids);
            for id in ids {
                if let Some(&oi) = self.scenery_by_marker_id.get(&(id as i16))
                    && oi < objects.len()
                    && !out.contains(&oi)
                {
                    out.push(oi);
                }
            }
        }
        out
    }

    pub(super) fn execute_mece(
        &mut self,
        idx: usize,
        data: &mut M3Data,
        objects: &mut [M3Object],
        monsters: &mut [M3Monster],
    ) -> u32 {
        let mut pnts_vals = Vec::new();
        self.collect_param_values_typed(idx, b"pnts", TYPE_POINT, 0, &mut pnts_vals);
        pnts_vals.truncate(0x100 * 2);

        let xoff = self
            .find_first_param_values(idx, b"xoff", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);
        let yoff = self
            .find_first_param_values(idx, b"yoff", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);

        let w = i32::from(data.mesh.mesh.cell_width);
        let h = i32::from(data.mesh.mesh.cell_height);
        if w <= 0 || h <= 0 {
            return 0;
        }
        let stride = w as usize;

        struct CellSnap {
            cx: i32,
            cy: i32,
            physical_height: i16,
            flags: u16,
            media_height: i16,
            render_height: i16,
        }

        let mut snaps: Vec<CellSnap> = Vec::new();
        for pair in pnts_vals.as_chunks::<2>().0 {
            let cx = pair[0] >> 9;
            let cy = pair[1] >> 9;
            if cx < 0 || cx >= w || cy < 0 || cy >= h {
                continue;
            }
            if snaps.iter().any(|s| s.cx == cx && s.cy == cy) {
                continue;
            }
            let sx = (cx + xoff).clamp(0, w - 1);
            let sy = (cy + yoff).clamp(0, h - 1);
            let src_idx = (sy as usize) * stride + (sx as usize);
            let Some(src) = data.mesh.mesh.cells.get(src_idx) else {
                continue;
            };
            let render_height = src
                .physical_height
                .wrapping_add(src.model_index)
                .wrapping_add(1);
            snaps.push(CellSnap {
                cx,
                cy,
                physical_height: src.physical_height,
                flags: src.flags,
                media_height: src.media_height,
                render_height,
            });
        }
        if snaps.is_empty() {
            return 0;
        }

        let mut clear_mask = 0u16;
        let mut or_mask = 0u16;
        if let Some(kill) = self.param_byte_flag(idx, b"kill") {
            clear_mask |= 0x4000;
            if kill {
                or_mask |= 0x4000;
            }
        }
        if let Some(teco) = self
            .find_first_param_values(idx, b"teco", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
        {
            clear_mask |= 0x00ff;
            or_mask |= (((teco << 4) | teco) & 0xffff) as u16;
        }

        let phhe_param = self
            .find_first_param_values(idx, b"phhe", Some(TYPE_DISTANCE), 0)
            .and_then(|v| v.first().copied());
        let phso_param = self
            .find_first_param_values(idx, b"phso", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied());
        let apply_phys = phhe_param.is_some() || phso_param.is_some();
        let phhe = phhe_param.unwrap_or(0);
        let phso = phso_param.unwrap_or(0);

        let rehe_param = self
            .find_first_param_values(idx, b"rehe", Some(TYPE_DISTANCE), 0)
            .and_then(|v| v.first().copied());
        let reso_param = self
            .find_first_param_values(idx, b"reso", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied());
        let apply_rend = rehe_param.is_some() || reso_param.is_some();
        let rehe = rehe_param.unwrap_or(0);
        let reso = reso_param.unwrap_or(1);

        let mehe_param = self
            .find_first_param_values(idx, b"mehe", Some(TYPE_DISTANCE), 0)
            .and_then(|v| v.first().copied());
        let meso_param = self
            .find_first_param_values(idx, b"meso", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied());
        let apply_media = mehe_param.is_some() || meso_param.is_some();
        let mehe = mehe_param.unwrap_or(0);
        let meso = meso_param.unwrap_or(2);

        let and_mask = !clear_mask;
        for s in snaps {
            let dst_idx = (s.cy as usize) * stride + (s.cx as usize);
            let Some(cell) = data.mesh_cells_mut().get_mut(dst_idx) else {
                continue;
            };
            cell.flags = (s.flags & and_mask) | or_mask;
            if apply_phys {
                let base = match phso {
                    1 => i32::from(s.render_height),
                    2 => i32::from(s.media_height),
                    _ => i32::from(s.physical_height),
                };
                let new_phys = base.wrapping_add(phhe) as i16;
                let old_phys = cell.physical_height;
                cell.model_index = cell
                    .model_index
                    .wrapping_sub(new_phys)
                    .wrapping_add(old_phys);
                cell.physical_height = new_phys;
            }
            if apply_rend {
                let base = match reso {
                    0 => i32::from(s.physical_height),
                    2 => i32::from(s.media_height),
                    _ => i32::from(s.render_height),
                };
                let new_rend = base.wrapping_add(rehe) as i16;
                cell.model_index = new_rend.wrapping_sub(cell.physical_height).wrapping_sub(1);
            }
            if apply_media {
                let base = match meso {
                    0 => i32::from(s.physical_height),
                    1 => i32::from(s.render_height),
                    _ => i32::from(s.media_height),
                };
                cell.media_height = base.wrapping_add(mehe) as i16;
            }
            if apply_rend || apply_media {
                self.touched_mesh_cells.push(dst_idx);
            }
            let min_x = (s.cx - 1).max(0);
            let max_x = (s.cx + 1).min(w - 1);
            let min_y = (s.cy - 1).max(0);
            let max_y = (s.cy + 1).min(h - 1);
            let update_monster_imp = |obj: &M3Object, monsters: &mut [M3Monster]| {
                if obj.owner_type == 2
                    && let Some(mi) = obj.owner_index.and_then(|i| monsters.get_mut(i))
                {
                    mi.flags |= 0x20;
                    let imp = data
                        .monster_defs
                        .get(&mi.monster_tag)
                        .map_or(0, |d| d.impassable_mask());
                    mi.cell_impassability_flags = crate::monsters::build_cell_impassability_flags(
                        &data.mesh.mesh,
                        imp,
                        obj.x,
                        obj.y,
                    );
                }
            };
            if self.datum_ids.object_grid.is_initialized() {
                for oy in min_y..=max_y {
                    for ox in min_x..=max_x {
                        for oi in self.datum_ids.object_grid.iter_cell(ox, oy) {
                            update_monster_imp(&objects[oi], monsters);
                        }
                    }
                }
            } else {
                for obj in objects.iter() {
                    if obj.owner_type == 2 {
                        let ox = obj.x >> 9;
                        let oy = obj.y >> 9;
                        if ox >= min_x && ox <= max_x && oy >= min_y && oy <= max_y {
                            update_monster_imp(obj, monsters);
                        }
                    }
                }
            }
            let mut adj_cells = [(s.cx, s.cy); 4];
            let mut adj_len = 1usize;
            if s.cx > 0 {
                adj_cells[adj_len] = (s.cx - 1, s.cy);
                adj_len += 1;
                if s.cy > 0 {
                    adj_cells[adj_len] = (s.cx - 1, s.cy - 1);
                    adj_len += 1;
                    adj_cells[adj_len] = (s.cx, s.cy - 1);
                    adj_len += 1;
                }
            } else if s.cy > 0 {
                adj_cells[adj_len] = (s.cx, s.cy - 1);
                adj_len += 1;
            }
            let mut scenery_z_changed = false;
            for &(ax, ay) in &adj_cells[..adj_len] {
                let cflags = data
                    .mesh
                    .mesh
                    .cells
                    .get((ay as usize) * stride + (ax as usize))
                    .map_or(0, |c| c.flags);
                let mut adjust_obj = |obj: &mut M3Object| {
                    if (obj.flags & OBJ_FLAG_INACTIVE) != 0
                        || (obj.flags & crate::physics::OBJ_FLAG_ON_GROUND) == 0
                    {
                        return;
                    }
                    let should_adjust = if obj.owner_type == 2 {
                        obj.owner_index
                            .and_then(|mi| monsters.get(mi))
                            .and_then(|m| data.monster_defs.get(&m.monster_tag))
                            .is_some_and(|d| (d.flags & 8) == 0)
                    } else {
                        obj.owner_type != 1
                    };
                    if should_adjust {
                        let mode = if (cflags & 0x1800) != 0
                            && (obj.flags & crate::physics::OBJ_FLAG_FLOATS) != 0
                        {
                            crate::physics::MeshHeightMode::Media
                        } else {
                            crate::physics::MeshHeightMode::Physical
                        };
                        let new_z =
                            crate::physics::get_mesh_height(&data.mesh.mesh, obj.x, obj.y, mode);
                        if obj.z != new_z {
                            obj.z = new_z;
                            if obj.scenery_tag.is_some() {
                                scenery_z_changed = true;
                            }
                        }
                    }
                };
                if self.datum_ids.object_grid.is_initialized() {
                    for oi in self.datum_ids.object_grid.iter_cell(ax, ay) {
                        adjust_obj(&mut objects[oi]);
                    }
                } else {
                    for obj in objects.iter_mut() {
                        if (obj.x >> 9) != ax || (obj.y >> 9) != ay {
                            continue;
                        }
                        adjust_obj(obj);
                    }
                }
            }
            if scenery_z_changed {
                self.datum_ids.scenery_dirty = true;
            }
        }
        2
    }

    pub(super) fn execute_moma(
        &mut self,
        idx: usize,
        data: &mut M3Data,
        objects: &mut [M3Object],
        monsters: &mut [M3Monster],
        groups: &[SpatialGroup],
    ) -> u32 {
        let mut subj_ids = Vec::new();
        self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut subj_ids);
        subj_ids.truncate(400);
        if subj_ids.is_empty() {
            return 2;
        }

        if let Some(team) = self
            .find_first_param_values(idx, b"team", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
        {
            let mut most = 0i16;
            let mut best_center: Option<(i32, i32)> = None;
            for g in groups.iter().filter_map(|g| g.seeded.as_ref()) {
                if i32::from(g.team) == team && g.members > most {
                    most = g.members;
                    best_center = Some(g.center);
                }
            }
            let Some(center) = best_center else {
                return 2;
            };
            let wmax = (i32::from(data.mesh.mesh.cell_width) - 1).max(0);
            let hmax = (i32::from(data.mesh.mesh.cell_height) - 1).max(0);
            let cx = i32::from((center.0 >> 9) as i16);
            let cy = i32::from((center.1 >> 9) as i16);
            let cell_taken = |x: i32, y: i32| {
                objects
                    .iter()
                    .any(|o| (o.flags & 0x600) == 0x400 && (o.x >> 9) == x && (o.y >> 9) == y)
            };
            let low = |c: i32, r: i32, max: i32| if c - r < 0 { 0 } else { (c - r).min(max) };
            let high = |c: i32, r: i32, max: i32| if c + r < 0 { 0 } else { (c + r).min(max) };
            let middle = |x: i32, y: i32| ((x << 9) + 0x100, (y << 9) + 0x100);
            let mut point = center;
            for r in 0..20 {
                let (x0, x1) = (low(cx, r, wmax), high(cx, r, wmax));
                let (y0, y1) = (low(cy, r, hmax), high(cy, r, hmax));
                let mut found = None;
                'ring: {
                    for y in y0..=y1 {
                        for x in [x0, x1] {
                            if !cell_taken(x, y) {
                                found = Some(middle(x, y));
                                break 'ring;
                            }
                        }
                    }
                    for x in x0..=x1 {
                        for y in [y0, y1] {
                            if !cell_taken(x, y) {
                                found = Some(middle(x, y));
                                break 'ring;
                            }
                        }
                    }
                }
                if let Some(p) = found {
                    if r + 1 != 20 {
                        point = p;
                    }
                    break;
                }
            }
            let z = i32::from(crate::physics::get_mesh_height(
                &data.mesh.mesh,
                center.0,
                center.1,
                crate::physics::MeshHeightMode::Physical,
            ) as i16);
            let yaw = arctangent(
                center.0.wrapping_sub(point.0),
                center.1.wrapping_sub(point.1),
            ) as i16;
            for &id in &subj_ids {
                if let Some(m) = data
                    .mesh
                    .mesh
                    .markers
                    .iter_mut()
                    .find(|m| m.marker_type == 3 && m.marker_id == id as i16)
                {
                    m.x = point.0;
                    m.y = point.1;
                    m.z = z;
                    m.yaw = yaw;
                }
            }
            return 2;
        }

        if let Some(dest_vals) = self.find_first_param_values(idx, b"dest", Some(TYPE_POINT), 0)
            && dest_vals.len() >= 2
        {
            let dest = (dest_vals[0], dest_vals[1]);
            let live: Vec<usize> = subj_ids
                .iter()
                .filter_map(|&id| {
                    monsters
                        .iter()
                        .position(|m| m.alive && i32::from(m.identifier) == id)
                })
                .collect();
            if live.is_empty() {
                return 2;
            }
            let (mut sx, mut sy) = (0i32, 0i32);
            for &mi in &live {
                let o = &objects[monsters[mi].object_index];
                sx = sx.wrapping_add(o.x);
                sy = sy.wrapping_add(o.y);
            }
            let n = live.len() as i32;
            let dx = dest.0.wrapping_sub(sx / n);
            let dy = dest.1.wrapping_sub(sy / n);
            for &mi in &live {
                let oi = monsters[mi].object_index;
                let nx = objects[oi].x.wrapping_add(dx);
                let ny = objects[oi].y.wrapping_add(dy);
                let nz = i32::from(crate::physics::get_mesh_height(
                    &data.mesh.mesh,
                    nx,
                    ny,
                    crate::physics::MeshHeightMode::Physical,
                ) as i16);
                objects[oi].x = nx;
                objects[oi].y = ny;
                objects[oi].z = nz;
                objects[oi].anim_origin = [nx, ny, nz];
                let next_order = self.datum_ids.alloc_cell_order();
                objects[oi].cell_order = next_order;
                self.datum_ids.object_grid.update_object(objects, oi);
            }
            return 2;
        }

        let mut targ_ids = Vec::new();
        self.collect_param_values_typed(idx, b"targ", TYPE_MONSTERS, 0, &mut targ_ids);
        targ_ids.truncate(400);
        let subjs: Vec<usize> = subj_ids
            .iter()
            .filter_map(|&id| {
                monsters
                    .iter()
                    .position(|m| m.alive && i32::from(m.identifier) == id)
            })
            .collect();
        let targs: Vec<usize> = targ_ids
            .iter()
            .filter_map(|&id| {
                monsters
                    .iter()
                    .position(|m| m.alive && i32::from(m.identifier) == id)
            })
            .collect();
        for (&s, &t) in subjs.iter().zip(&targs) {
            if s == t {
                continue;
            }
            let soi = monsters[s].object_index;
            let toi = monsters[t].object_index;
            let src = objects[toi].clone();
            objects[soi].x = src.x;
            objects[soi].y = src.y;
            objects[soi].z = src.z;
            let next_order = self.datum_ids.alloc_cell_order();
            objects[soi].cell_order = next_order;
            self.datum_ids.object_grid.update_object(objects, soi);
            objects[soi].vx = src.vx;
            objects[soi].vy = src.vy;
            objects[soi].vz = src.vz;
            objects[soi].facing = src.facing;
            objects[soi].pitch = src.pitch;
            objects[soi].roll = src.roll;
            objects[soi].scale = src.scale;
            objects[soi].vitality = src.vitality;
            objects[soi].max_vitality = src.max_vitality;
            objects[soi].col_radius = src.col_radius;
            objects[soi].min_z = src.min_z;
            objects[soi].max_z = src.max_z;
            objects[soi].anim_origin = [src.x, src.y, src.z];

            monsters[s].levels_survived = monsters[t].levels_survived;
            monsters[s].experience = monsters[t].experience;
            monsters[s].ammo_remaining = monsters[t].ammo_remaining;
            monsters[s].name_index = monsters[t].name_index;
            monsters[s].custom_name = std::mem::take(&mut monsters[t].custom_name);
            monsters[t].levels_survived = 0;
            monsters[t].experience = 0;
            monsters[t].name_index = 0;
        }
        2
    }

    pub(super) fn execute_skan(
        &mut self,
        idx: usize,
        data: &M3Data,
        rng: &mut M3Rng,
        objects: &mut [M3Object],
        monsters: &[M3Monster],
    ) -> u32 {
        let candidates = self.collect_action_objects(idx, true, true, true, objects, monsters);
        let skel_objs: Vec<usize> = candidates
            .into_iter()
            .filter(|&oi| {
                objects[oi].is_skeletal
                    && objects[oi]
                        .skmd_tag
                        .and_then(|t| data.skmd_defs.get(&t))
                        .and_then(|s| s.skan_tag)
                        .is_some_and(|k| data.skan_defs.contains_key(&k))
            })
            .collect();
        if skel_objs.is_empty() {
            return 0;
        }

        let tply = self.param_flag(idx, b"tply");
        let tstp = self.param_flag(idx, b"tstp");
        let inst = self.param_string(idx, b"inst");
        let nist = self.param_string(idx, b"nist");
        let done = self.param_flag(idx, b"done");
        let ndon = self.param_flag(idx, b"ndon");
        let stop = self.param_flag(idx, b"stop");
        let play = self.param_string(idx, b"play");
        let rate = self
            .find_first_param_values(idx, b"rate", Some(TYPE_FIXED), 0)
            .and_then(|v| v.first().copied());

        let mut all_ok = true;
        for oi in skel_objs {
            let Some(skan) = objects[oi]
                .skmd_tag
                .and_then(|t| data.skmd_defs.get(&t))
                .and_then(|s| s.skan_tag)
                .and_then(|k| data.skan_defs.get(&k))
            else {
                continue;
            };
            if tply && objects[oi].current_anim.is_none() {
                all_ok = false;
                continue;
            }
            if tstp && objects[oi].current_anim.is_some() {
                all_ok = false;
                continue;
            }
            if let Some(ref name) = inst {
                let found = skan.states.iter().position(|s| s.name == *name);
                if found.is_none_or(|st| objects[oi].current_state != st as i16) {
                    all_ok = false;
                    continue;
                }
            }
            if let Some(ref name) = nist {
                let found = skan.states.iter().position(|s| s.name == *name);
                if found.is_some_and(|st| objects[oi].current_state == st as i16) {
                    all_ok = false;
                    continue;
                }
            }
            if done && !objects[oi].anim_finished {
                all_ok = false;
                continue;
            }
            if ndon && objects[oi].anim_finished {
                all_ok = false;
                continue;
            }
            if stop {
                crate::monsters::pick_skan_animation(data, rng, &mut objects[oi], -1, 0);
                if objects[oi].scenery_tag.is_some() {
                    self.datum_ids.scenery_dirty = true;
                }
            }
            if let Some(ref name) = play {
                if let Some(st) = skan.states.iter().position(|s| s.name == *name) {
                    crate::monsters::pick_skan_animation(
                        data,
                        rng,
                        &mut objects[oi],
                        st as i16,
                        0x10000,
                    );
                    objects[oi].anim_finished = false;
                    if objects[oi].scenery_tag.is_some() {
                        self.datum_ids.scenery_dirty = true;
                    }
                } else {
                    all_ok = false;
                }
            }
            if let Some(r) = rate {
                objects[oi].anim_speed = r;
                if objects[oi].scenery_tag.is_some() {
                    self.datum_ids.scenery_dirty = true;
                }
            }
        }
        if all_ok { 2 } else { 0 }
    }

    pub(super) fn execute_swsc(
        &mut self,
        idx: usize,
        data: &mut M3Data,
        rng: &mut M3Rng,
        objects: &mut [M3Object],
    ) -> u32 {
        let Some(scen_raw) = self
            .find_first_param_values(idx, b"scen", Some(TYPE_SCENERY_TAG), 0)
            .and_then(|v| v.first().copied())
        else {
            return 0;
        };
        let scen_tag = FourCC((scen_raw as u32).to_be_bytes());
        let targets = self.collect_action_objects(idx, false, false, true, objects, &[]);
        for oi in targets {
            let old = &objects[oi];
            let (
                x,
                y,
                z,
                facing,
                pitch,
                roll,
                cell_order,
                generation,
                identifier,
                was_dormant,
                was_anim,
            ) = (
                old.x,
                old.y,
                old.z,
                old.facing,
                old.pitch,
                old.roll,
                old.cell_order,
                old.generation,
                old.identifier,
                old.owner_type == 4,
                old.animating_scenery,
            );
            if let Some((mut new_obj, impassable)) = crate::setup::spawn_scenery_object(
                data, rng, scen_tag, x, y, z, facing, pitch, roll,
            ) {
                new_obj.cell_order = cell_order;
                new_obj.generation = generation.wrapping_add(1);
                new_obj.identifier = identifier;
                let is_anim = new_obj.owner_type == 1
                    && new_obj.animating_scenery
                    && new_obj.skmd_tag.is_some();
                let is_dormant = new_obj.owner_type == 4;
                objects[oi] = new_obj;
                self.datum_ids.scenery_dirty = true;
                if is_anim {
                    if let Err(pos) = self.datum_ids.animating_scenery_indices.binary_search(&oi) {
                        self.datum_ids.animating_scenery_indices.insert(pos, oi);
                    }
                } else if was_anim
                    && let Ok(pos) = self.datum_ids.animating_scenery_indices.binary_search(&oi)
                {
                    self.datum_ids.animating_scenery_indices.remove(pos);
                }
                if is_dormant {
                    self.datum_ids.register_dormant_proj(oi);
                } else if was_dormant {
                    self.datum_ids.unregister_dormant_proj(oi);
                }
                self.datum_ids.object_grid.update_object(objects, oi);
                if let Some((ix, iy, ir)) = impassable {
                    crate::setup::mark_cells_for_scenery(&mut data.mesh.mesh, ix, iy, ir);
                }
            }
        }
        2
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_spwn(
        &mut self,
        idx: usize,
        data: &M3Data,
        rng: &mut M3Rng,
        objects: &mut Vec<M3Object>,
        monsters: &mut Vec<M3Monster>,
        projectiles: &mut Vec<M3Projectile>,
        mons_counters: &mut HashMap<FourCC, i16>,
    ) -> u32 {
        let mut subj_ids = Vec::new();
        self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut subj_ids);
        subj_ids.truncate(0x12c);
        if subj_ids.is_empty() {
            return 0;
        }
        let total_subj = subj_ids.len();
        let mut unspawned: Vec<i32> = subj_ids
            .into_iter()
            .filter(|&id| {
                !monsters
                    .iter()
                    .any(|m| m.alive && m.identifier == id as i16)
            })
            .collect();
        if unspawned.is_empty() {
            return 0;
        }
        if self.param_flag(idx, b"wait") && unspawned.len() != total_subj {
            return 0;
        }
        if let Some(maxs) = self
            .find_first_param_values(idx, b"maxs", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
        {
            if maxs <= 0 {
                return 0;
            }
            if (maxs as usize) < unspawned.len() {
                unspawned.truncate(maxs as usize);
            }
        }

        let marker_ids: Vec<i16> = data
            .mesh
            .mesh
            .markers
            .iter()
            .filter(|m| m.marker_type == 3 && unspawned.contains(&i32::from(m.marker_id)))
            .map(|m| m.marker_id)
            .collect();
        for mid in marker_ids {
            if crate::setup::spawn_monster_by_marker_id(
                data,
                rng,
                mid,
                objects,
                monsters,
                projectiles,
                mons_counters,
                &mut self.datum_ids,
            )
            .is_some()
            {
                self.spawned_monster_markers.insert(mid);
            }
        }

        let (target_idx, mut field_tag) = if let Some(resu_id) = self
            .find_first_param_values(idx, b"resu", Some(TYPE_ACTIONS), 0)
            .and_then(|v| v.first().copied())
        {
            (self.find_by_id(resu_id as u16), FourCC(*b"subj"))
        } else {
            (Some(idx), FourCC(*b"resu"))
        };
        if let Some(refn) = self
            .find_first_param_values(idx, b"refn", Some(TYPE_TAG_NAME), 0)
            .and_then(|v| v.first().copied())
        {
            field_tag = FourCC((refn as u32).to_be_bytes());
        }
        if let Some(target) = target_idx {
            let count = unspawned.len() as i16;
            let params = &mut self.actions[target].record.parameters;
            params.retain(|p| !(p.name == field_tag && p.kind == TYPE_MONSTERS));
            params.push(mandrake_tag::MapActionParameter {
                kind: TYPE_MONSTERS,
                count,
                name: field_tag,
                values: unspawned,
            });
            self.sync_param_buf(target);
        }
        2
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_suic(
        &mut self,
        idx: usize,
        tick: i32,
        data: &M3Data,
        rng: &mut M3Rng,
        objects: &mut Vec<M3Object>,
        monsters: &mut Vec<M3Monster>,
        projectiles: &mut Vec<M3Projectile>,
        mons_counters: &mut HashMap<FourCC, i16>,
        groups: &[SpatialGroup],
    ) -> u32 {
        let mut state = match &self.actions[idx].extra {
            ActionExtra::Suicide(Some(s)) => s.clone(),
            _ => {
                let mut s = SuicideState {
                    radius: self
                        .find_first_param_values(idx, b"radi", Some(TYPE_DISTANCE), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0x6400),
                    fedu: self
                        .find_first_param_values(idx, b"fedu", Some(TYPE_INTEGER), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0x14),
                    deth: self
                        .find_first_param_values(idx, b"deth", Some(TYPE_INTEGER), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(3),
                    dith: self
                        .find_first_param_values(idx, b"dith", Some(TYPE_DISTANCE), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0xc00),
                    dera: self
                        .find_first_param_values(idx, b"dera", Some(TYPE_DISTANCE), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0x1000),
                    mipt: self
                        .find_first_param_values(idx, b"mipt", Some(TYPE_FIXED), 0)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0x10000),
                    suin: self
                        .find_first_param_values(idx, b"suin", Some(TYPE_ACTIONS), 0)
                        .and_then(|v| v.first().copied())
                        .and_then(|id| self.find_by_id(id as u16)),
                    ..SuicideState::default()
                };
                let dela = self
                    .find_first_param_values(idx, b"dela", Some(TYPE_INTEGER), 0)
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0);
                if self.param_flag(idx, b"dumb") {
                    s.flags |= SUICIDE_DUMB;
                }
                let mut subj_ids = Vec::new();
                self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut subj_ids);
                subj_ids.truncate(0x40);
                for id in subj_ids {
                    let timer = if dela > 0 {
                        ((u32::from(rng.draw(SITE_SUIC_DELAY)) as i32).wrapping_mul(dela) as u32
                            >> 16) as i16
                    } else {
                        0
                    };
                    s.entries.push(SuicideEntry {
                        monster: None,
                        identifier: id as i16,
                        flank: 0,
                        timer,
                    });
                }
                s
            }
        };

        let mut team: i16 = -1;
        let mut k = 0;
        let mut casualties = 0usize;
        while k < state.entries.len() {
            let e = state.entries[k];
            if e.timer != 0 {
                k += 1;
                continue;
            }
            let mut monster = e.monster;
            if monster.is_none() {
                if let Some(mi) = monsters
                    .iter()
                    .position(|m| m.alive && m.identifier == e.identifier)
                {
                    monsters[mi].flags &= !MONS_FLAG_INACTIVE;
                    let oi = monsters[mi].object_index;
                    objects[oi].flags &= !OBJ_FLAG_INACTIVE;
                    monster = Some(mi);
                } else if !self.spawned_monster_markers.contains(&e.identifier) {
                    monster = crate::setup::spawn_monster_by_marker_id(
                        data,
                        rng,
                        e.identifier,
                        objects,
                        monsters,
                        projectiles,
                        mons_counters,
                        &mut self.datum_ids,
                    );
                    if monster.is_some() {
                        self.spawned_monster_markers.insert(e.identifier);
                    }
                }
                state.entries[k].monster = monster;
            }
            if let Some(mi) = monster {
                if let Some(m) = monsters.get(mi)
                    && m.alive
                    && m.identifier != 0
                    && m.identifier == e.identifier
                {
                    team = m.team;
                    k += 1;
                    continue;
                }
                casualties += 1;
            }
            state.entries.remove(k);
        }
        if casualties > 0 {
            let casu_ids = self.param_ids(idx, b"casu");
            for _ in 0..casualties {
                for &id in &casu_ids {
                    if let Some(target) = self.find_by_id(id) {
                        self.activate_action(target, tick, rng);
                    }
                }
            }
        }
        if state.entries.is_empty() {
            return 4;
        }

        let running = state
            .suin
            .is_none_or(|si| (self.actions[si].record.flags & FLAG_SUCCEEDED) != 0);
        let mut target: Option<(i32, i32)> = None;
        let mut reach: Option<i32> = None;
        let cw = i32::from(data.mesh.mesh.cell_width);
        let ch = i32::from(data.mesh.mesh.cell_height);

        for entry in &mut state.entries {
            if entry.timer != 0 {
                if running {
                    entry.timer = entry.timer.wrapping_sub(1);
                }
                continue;
            }
            let Some(mi) = entry.monster else {
                continue;
            };
            let oi = monsters[mi].object_index;
            let p = (objects[oi].x, objects[oi].y);

            let mut enemy: Option<(&SpatialSupergroup, i32)> = None;
            let mut ally: Option<(&SpatialSupergroup, i32)> = None;
            for g in groups.iter().filter_map(|g| g.seeded.as_ref()) {
                let dx = p.0.wrapping_sub(g.center.0).wrapping_abs();
                let dy = p.1.wrapping_sub(g.center.1).wrapping_abs();
                let d = if dx > dy {
                    (dy >> 1).wrapping_add(dx)
                } else {
                    (dx >> 1).wrapping_add(dy)
                }
                .wrapping_sub(i32::from(g.radius));
                let allied = g.team == team;
                if !allied {
                    let take = match enemy {
                        None => true,
                        Some((b, bd)) => {
                            d < bd
                                || (i32::from(g.strength) > state.mipt >> 8
                                    && state.mipt > i32::from(b.strength))
                                || (g.strength > b.strength && d.wrapping_sub(state.dith) < bd)
                        }
                    };
                    if take {
                        enemy = Some((g, d));
                    }
                } else if (dx | dy) != 0 && ally.is_none_or(|(_, ad)| d < ad) {
                    ally = Some((g, d));
                }
            }

            let mut class_1: Option<(&SpatialGroup, i32)> = None;
            for g in groups {
                if g.team == team {
                    continue;
                }
                let is_class_1 = data
                    .monster_defs
                    .get(&g.monster_tag)
                    .is_some_and(|d| d.monster_class() == 1);
                if !is_class_1 {
                    continue;
                }
                let d = distance_2d(p.0, p.1, g.center.0, g.center.1)
                    .wrapping_sub(i32::from(g.radius) + i32::from(g.range));
                if d < 0x4000 && class_1.is_none_or(|(_, bd)| d < bd) {
                    class_1 = Some((g, d));
                }
            }

            let mut flank = entry.flank;
            let ally_near = ally.filter(|&(_, ad)| state.dera > ad);
            let mut mode: i8 = -1;
            let mut coming: Option<(&SpatialSupergroup, i32)> = None;

            if (state.flags & SUICIDE_DUMB) != 0 {
                if let Some((e, ed)) = enemy {
                    target = Some(e.center);
                    mode = 2;
                    coming = Some((e, ed));
                } else if let Some((a, _)) = ally_near {
                    target = Some(a.center);
                    reach = Some(i32::from(a.radius).wrapping_add(state.dera));
                    mode = 1;
                }
            } else {
                let at_enemy = match (ally_near, enemy) {
                    (Some((_, ad)), Some((_, ed))) if ad >= ed => true,
                    (Some((a, _)), e) => {
                        target = Some(a.center);
                        reach = Some(i32::from(a.radius).wrapping_add(state.dera));
                        mode = 1;
                        coming = e;
                        false
                    }
                    (None, Some(_)) => true,
                    (None, None) => false,
                };
                if at_enemy && let Some((e, ed)) = enemy {
                    mode = 2;
                    target = Some(e.center);
                    if let Some((g, gd)) = class_1
                        && gd < 0
                        && i32::from(e.radius).wrapping_add(ed) > state.dera
                    {
                        let (cos, sin) = legion_trig(i32::from(g.facing));
                        let dot =
                            p.0.wrapping_sub(g.center.0)
                                .wrapping_mul(cos)
                                .wrapping_add(sin.wrapping_mul(p.1.wrapping_sub(g.center.1)));
                        if dot > 0 {
                            flank = state.fedu as i16;
                        }
                        if flank != 0 {
                            target = Some(g.center);
                            reach = Some(i32::from(g.radius) + i32::from(g.range));
                            mode = 0;
                        }
                    }
                    coming = Some((e, ed));
                }
            }

            if let Some((e, ed)) = coming {
                let dot = e
                    .center
                    .0
                    .wrapping_sub(p.0)
                    .wrapping_mul(i32::from(e.velocity.0))
                    .wrapping_add(
                        e.center
                            .1
                            .wrapping_sub(p.1)
                            .wrapping_mul(i32::from(e.velocity.1)),
                    );
                if dot > 0 && i32::from(e.radius).wrapping_add(ed) < state.dera.wrapping_sub(0x200)
                {
                    mode = 3;
                }
            }

            let clamp_box = |v: i32, size: i32| if v < 0 { 0 } else { v.min((size - 5).max(0)) };
            let x0 = clamp_box((p.0 >> 9) - 2, cw);
            let y0 = clamp_box((p.1 >> 9) - 2, ch);
            let mut near_enemies = 0i16;
            for om in monsters.iter() {
                if !om.alive || om.team == team {
                    continue;
                }
                let oo = &objects[om.object_index];
                if (oo.flags & OBJ_FLAG_INACTIVE) != 0 {
                    continue;
                }
                let ocx = oo.x >> 9;
                let ocy = oo.y >> 9;
                if ocx >= x0 && ocx < x0 + 5 && ocy >= y0 && ocy < y0 + 5 {
                    near_enemies = near_enemies.wrapping_add(1);
                }
            }

            if i32::from(near_enemies) >= state.deth
                || enemy.is_some_and(|(e, _)| near_enemies >= e.members)
            {
                mode = 3;
            }

            if mode == 3 {
                let o = &objects[oi];
                let cell = crate::physics::mesh_cell(&data.mesh.mesh, p.0 >> 9, p.1 >> 9);
                let in_deep_media = (o.flags & 0x80) != 0
                    || ((o.flags & 0x40) != 0
                        && i32::from(o.max_z >> 1).wrapping_add(o.z)
                            < i32::from(cell.media_height));
                if in_deep_media {
                    mode = 2;
                }
            }

            match mode {
                0 | 1 => {
                    if let (Some(r), Some(t)) = (reach, target) {
                        let dest = if r != 0 {
                            let div = r.wrapping_mul(0x648) >> 8;
                            if div != 0 {
                                let mut off = (0x400_0000i32 / div).min(0x1000);
                                if (mi & 1) != 0 {
                                    off = off.wrapping_neg();
                                }
                                if distance_2d(p.0, p.1, t.0, t.1) < state.dera {
                                    off = 0;
                                }
                                let a = i32::from(arctangent(
                                    p.0.wrapping_sub(t.0),
                                    p.1.wrapping_sub(t.1),
                                ));
                                let (cos, sin) = legion_trig(off.wrapping_add(a));
                                let shifted = (
                                    t.0.wrapping_add(cos.wrapping_mul(r) >> 14),
                                    t.1.wrapping_add(sin.wrapping_mul(r) >> 14),
                                );
                                target = Some(shifted);
                                shifted
                            } else {
                                t
                            }
                        } else {
                            t
                        };
                        issue_move_to(objects, monsters, mi, dest, None);
                    }
                }
                2 => {
                    if let Some(dest) = target {
                        issue_move_to(objects, monsters, mi, dest, None);
                    }
                }
                3 => {
                    let is_class_0 = data
                        .monster_defs
                        .get(&monsters[mi].monster_tag)
                        .is_some_and(|d| d.monster_class() == 0);
                    let mut fl = (monsters[mi].flags & !0x0040_0000) | MONS_FLAG_STOP | 0x0080_0000;
                    if is_class_0 {
                        fl &= !0x8000_0000;
                    }
                    monsters[mi].flags = fl;
                    monsters[mi].special_requested = true;
                }
                _ => {}
            }

            entry.flank = if flank != 0 { flank.wrapping_sub(1) } else { 0 };
        }

        state.flags |= SUICIDE_INITIALISED;
        self.actions[idx].extra = ActionExtra::Suicide(Some(state));
        0
    }

    pub(super) fn activate_param_actions(
        &mut self,
        idx: usize,
        name: &[u8; 4],
        tick: i32,
        rng: &mut M3Rng,
    ) {
        let Some(vals) = self.find_first_param_values(idx, name, Some(TYPE_ACTIONS), 0) else {
            return;
        };
        for v in vals.into_iter().take(0x1e) {
            if let Some(target) = self.find_by_id(v as u16) {
                self.activate_action(target, tick, rng);
            }
        }
    }

    pub(super) fn execute_wand(
        &self,
        idx: usize,
        rng: &mut M3Rng,
        objects: &mut [M3Object],
        monsters: &mut [M3Monster],
    ) -> u32 {
        let mut subj_ids = Vec::new();
        self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut subj_ids);
        subj_ids.truncate(0x12c);
        let subjects = self.resolve_alive_monsters(&subj_ids, monsters);
        if subjects.is_empty() {
            return 0;
        }
        let Some(cent_vals) = self.find_first_param_values(idx, b"cent", Some(TYPE_POINT), 0)
        else {
            return 0;
        };
        if cent_vals.len() < 2 {
            return 0;
        }
        let center = (cent_vals[0], cent_vals[1]);
        let Some(radi_vals) = self.find_first_param_values(idx, b"radi", Some(TYPE_DISTANCE), 0)
        else {
            return 0;
        };
        let radius = radi_vals[0];
        for mi in subjects {
            let angle = rng.draw(SITE_WAND_ANGLE);
            let r = i32::from(rng.draw(SITE_WAND_DIST));
            let dist = if radius != 0 { r % radius } else { 0 };
            let dest = polar_offset(center, angle, dist);
            issue_move_to(objects, monsters, mi, dest, None);
        }
        2
    }

    pub(super) fn execute_look(
        &self,
        idx: usize,
        objects: &[M3Object],
        monsters: &[M3Monster],
        groups: &[SpatialGroup],
    ) -> u32 {
        let mut subj_ids = Vec::new();
        self.collect_param_values_typed(idx, b"subj", TYPE_MONSTERS, 0, &mut subj_ids);
        subj_ids.truncate(0x190);
        let subjects = self.resolve_alive_monsters(&subj_ids, monsters);
        if subjects.is_empty() {
            return 2;
        }
        let (centre, radius) = center_and_radius(objects, monsters, &subjects);
        let team = monsters[subjects[0]].team;
        let seen = groups.iter().any(|g| {
            teams_hostile(team, g.team)
                && distance_2d(centre.0, centre.1, g.center.0, g.center.1).wrapping_sub(
                    i32::from(g.radius)
                        .wrapping_add(i32::from(g.range))
                        .wrapping_add(radius),
                ) < 0
        });
        if seen { 2 } else { 0 }
    }

    pub(super) fn next_own_nonempty_param(
        &self,
        idx: usize,
        cursor: &mut usize,
    ) -> Option<(u32, i16, i16, usize)> {
        let params = &self.actions[idx].record.parameters;
        while let Some(p) = params.get(*cursor) {
            let pos = *cursor;
            *cursor += 1;
            if p.count > 0 && !p.values.is_empty() {
                return Some((u32::from_be_bytes(p.name.0), p.kind, p.count, pos));
            }
        }
        None
    }

    pub(super) fn execute_mung(&mut self, idx: usize, tick: i32, rng: &mut M3Rng) -> u32 {
        const AACT: u32 = u32::from_be_bytes(*b"aact");
        const ADEA: u32 = u32::from_be_bytes(*b"adea");
        const ADEL: u32 = u32::from_be_bytes(*b"adel");
        const ASUC: u32 = u32::from_be_bytes(*b"asuc");
        const PINS: u32 = u32::from_be_bytes(*b"pins");
        const PREP: u32 = u32::from_be_bytes(*b"prep");
        const PDEL: u32 = u32::from_be_bytes(*b"pdel");
        const PAPP: u32 = u32::from_be_bytes(*b"papp");

        let mut cursor = 0usize;
        while let Some((mut name, kind, mut count, list_pos)) =
            self.next_own_nonempty_param(idx, &mut cursor)
        {
            if kind != TYPE_ACTIONS {
                continue;
            }
            let mut elem = 0i32;
            while elem < i32::from(count) {
                let id_opt = self.actions[idx]
                    .record
                    .parameters
                    .get(list_pos)
                    .filter(|p| p.kind == TYPE_ACTIONS)
                    .and_then(|p| p.values.get(elem as usize))
                    .copied();
                elem += 1;
                let Some(identifier) = id_opt else {
                    continue;
                };
                let Some(target) = self.find_by_id(identifier as u16) else {
                    continue;
                };
                match name {
                    AACT => self.activate_action(target, tick, rng),
                    ADEA => self.deactivate_action(target, tick, rng),
                    ADEL => {
                        let old_id = self.actions[target].record.identifier;
                        if old_id != 0 {
                            self.action_by_id.remove(&old_id);
                        }
                        self.actions[target].record.identifier = 0;
                        self.actions[target].record.flags &= !FLAG_ACTIVE;
                    }
                    ASUC => self.set_action_success(target, tick, rng),
                    PINS | PREP | PDEL | PAPP => {
                        let op = name;
                        let Some((n_name, _n_kind, n_count, n_pos)) =
                            self.next_own_nonempty_param(idx, &mut cursor)
                        else {
                            continue;
                        };
                        name = n_name;
                        count = n_count;
                        const MAX_MUNG_PARAMS: usize = 1024;
                        const MAX_MUNG_PARAM_VALUES: usize = 4096;
                        let source = self.actions[idx].record.parameters[n_pos].clone();
                        match op {
                            PINS => {
                                if self.actions[target].record.parameters.len() < MAX_MUNG_PARAMS {
                                    self.actions[target].record.parameters.push(source);
                                }
                            }
                            PREP => {
                                self.actions[target]
                                    .record
                                    .parameters
                                    .retain(|p| !(p.name == source.name && p.kind == source.kind));
                                if self.actions[target].record.parameters.len() < MAX_MUNG_PARAMS {
                                    self.actions[target].record.parameters.push(source);
                                }
                            }
                            PDEL => {
                                self.actions[target]
                                    .record
                                    .parameters
                                    .retain(|p| !(p.name == source.name && p.kind == source.kind));
                            }
                            PAPP => {
                                if let Some(existing) = self.actions[target]
                                    .record
                                    .parameters
                                    .iter_mut()
                                    .find(|p| p.name == source.name && p.kind == source.kind)
                                {
                                    if existing.values.len().saturating_add(source.values.len())
                                        <= MAX_MUNG_PARAM_VALUES
                                    {
                                        existing.values.extend_from_slice(&source.values);
                                        existing.count =
                                            existing.count.saturating_add(source.count);
                                    }
                                } else if self.actions[target].record.parameters.len()
                                    < MAX_MUNG_PARAMS
                                {
                                    self.actions[target].record.parameters.push(source);
                                }
                            }
                            _ => {}
                        }
                        self.sync_param_buf(target);
                    }
                    _ => {}
                }
            }
        }
        0
    }

    pub(super) fn execute_obac(
        &self,
        idx: usize,
        objects: &mut [M3Object],
        monsters: &[M3Monster],
    ) -> u32 {
        let mut objs = self.collect_action_objects(idx, false, false, true, objects, monsters);
        let mut all_matched = true;
        if self.param_flag(idx, b"teac") {
            let before = objs.len();
            objs.retain(|&oi| (objects[oi].activation_flags & 0x20) != 0);
            if objs.len() != before {
                all_matched = false;
            }
        }
        if self.param_flag(idx, b"tede") {
            let before = objs.len();
            objs.retain(|&oi| (objects[oi].activation_flags & 0x20) == 0);
            if objs.len() != before {
                all_matched = false;
            }
        }
        if self.param_flag(idx, b"acac") {
            for &oi in &objs {
                objects[oi].activation_flags |= 0x20;
            }
        }
        if self.param_flag(idx, b"acde") {
            for &oi in &objs {
                objects[oi].activation_flags &= !0x20;
            }
        }
        if all_matched { 2 } else { 0 }
    }

    pub(super) fn execute_obco(
        &self,
        idx: usize,
        rng: &mut M3Rng,
        objects: &mut [M3Object],
    ) -> u32 {
        let Some(type_vals) = self.find_first_param_values(idx, b"type", Some(TYPE_TAG_NAME), 0)
        else {
            return 0;
        };
        let target_tag = FourCC((type_vals[0] as u32).to_be_bytes());
        let mut found = Vec::new();
        for (oi, o) in objects.iter().enumerate() {
            if found.len() >= 0x10 {
                break;
            }
            if o.owner_type == 4 && o.dormant_proj_tag == Some(target_tag) {
                found.push(oi);
            }
        }
        if found.is_empty() {
            return 0;
        }
        let mut result = 0u32;
        if self.param_flag(idx, b"real") {
            for &oi in &found {
                objects[oi].flags &= !OBJ_FLAG_INACTIVE;
            }
            result = 2;
        }
        if self.param_flag(idx, b"rera") {
            let pick = rng.draw_scaled(SITE_OBCO_RERA, found.len() as i32) as usize;
            for (k, &oi) in found.iter().enumerate() {
                if k == pick {
                    objects[oi].flags &= !OBJ_FLAG_INACTIVE;
                } else {
                    objects[oi].flags |= OBJ_FLAG_INACTIVE;
                }
            }
            result |= 2;
        }
        result
    }

    pub(super) fn execute_snif(&mut self, idx: usize, tick: i32) -> u32 {
        let Some(case_vals) = self.find_first_param_values(idx, b"case", Some(TYPE_INTEGER), 0)
        else {
            return 0;
        };
        let case = case_vals[0] as i16;
        if case == 1 {
            return if self.overhead_map_visible { 2 } else { 0 };
        }
        if case == 0 {
            self.sniffer = None;
            return 0;
        }
        let mut flags = 8u32;
        if !self.param_flag(idx, b"nclr") {
            flags |= 1;
        }
        if self.param_flag(idx, b"keep") {
            flags |= 2;
        }
        let (delay, range) = match self.find_first_param_values(idx, b"time", Some(TYPE_INTEGER), 0)
        {
            Some(v) if v.len() == 2 => (v[0], v[1]),
            _ => (0x96, 0),
        };
        let timeout = self
            .find_first_param_values(idx, b"inde", Some(TYPE_INTEGER), 0)
            .and_then(|v| v.first().copied())
            .unwrap_or(0x96);
        self.sniffer = Some(SnifferState {
            case,
            flags,
            action_id: self.actions[idx].record.identifier,
            delay,
            range,
            deadline: tick.wrapping_add(timeout),
        });
        0
    }
}
