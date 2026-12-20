use super::*;

pub(super) fn alloc_projectile_slot(
    projectiles: &mut Vec<M3Projectile>,
    proj: M3Projectile,
) -> Option<usize> {
    if let Some(idx) = projectiles.iter().position(|p| !p.alive) {
        let mut orphaned = std::mem::take(&mut projectiles[idx].orphaned_lightning);
        if let Some(prev_bolt) = projectiles[idx].lightning.take() {
            orphaned.push(prev_bolt);
        }
        projectiles[idx] = proj;
        projectiles[idx].orphaned_lightning = orphaned;
        Some(idx)
    } else if projectiles.len() < MAX_PROJECTILES {
        let idx = projectiles.len();
        projectiles.push(proj);
        Some(idx)
    } else {
        None
    }
}

pub(crate) fn free_projectile_object(
    datum_ids: Option<&mut crate::setup::DatumIds>,
    objects: &mut [M3Object],
    obj_idx: usize,
) {
    crate::setup::delete_object_slot_opt(datum_ids, objects, obj_idx);
}

pub(super) fn adopt_dormant_projectile_object(
    objects: &mut [M3Object],
    projectiles: &mut [M3Projectile],
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
    dst_obj_idx: usize,
    proj_idx: usize,
    preserve_flag_mask: u32,
) {
    let tmp_obj_idx = projectiles[proj_idx].object_index;
    if dst_obj_idx != tmp_obj_idx {
        let mut woke = objects[tmp_obj_idx].clone();
        let old = &mut objects[dst_obj_idx];
        woke.identifier = old.identifier;
        woke.flags |= old.flags & preserve_flag_mask;
        woke.generation = old.generation;
        woke.skelmodel_id = old.skelmodel_id;
        woke.skmd_tag = old.skmd_tag;
        woke.is_skeletal = old.is_skeletal;
        woke.skmd_part = old.skmd_part;
        woke.attached_skmd_parts = std::mem::take(&mut old.attached_skmd_parts);
        woke.attached_skmds = std::mem::take(&mut old.attached_skmds);
        woke.txst_perm = old.txst_perm;
        woke.current_state = old.current_state;
        woke.current_anim = old.current_anim;
        woke.current_frame = old.current_frame;
        woke.prev_anim = old.prev_anim;
        woke.prev_frame = old.prev_frame;
        woke.anim_speed = old.anim_speed;
        woke.anim_accum = old.anim_accum;
        woke.blend_weight = old.blend_weight;
        woke.blend_duration = old.blend_duration;
        woke.anim_just_changed = old.anim_just_changed;
        woke.anim_finished = old.anim_finished;
        woke.owner_type = 3;
        woke.owner_index = Some(proj_idx);
        woke.dormant_proj_tag = None;
        woke.dormant_visual_owner = None;
        objects[dst_obj_idx] = woke;
        free_projectile_object(datum_ids.as_deref_mut(), objects, tmp_obj_idx);
    } else {
        let dst = &mut objects[dst_obj_idx];
        dst.owner_type = 3;
        dst.owner_index = Some(proj_idx);
        dst.dormant_proj_tag = None;
        dst.dormant_visual_owner = None;
    }
    if let Some(d) = datum_ids {
        d.unregister_dormant_proj(dst_obj_idx);
        d.object_grid.update_object(objects, dst_obj_idx);
    }
    projectiles[proj_idx].object_index = dst_obj_idx;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn wake_dormant_projectile(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    obj_idx: usize,
    owner_team: i16,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
) -> Option<usize> {
    let old_ref = objects.get(obj_idx)?;
    let def_tag = old_ref.dormant_proj_tag?;
    let dormant_visual_owner = old_ref.dormant_visual_owner;
    let orig_pitch = old_ref.pitch;
    let orig_roll = old_ref.roll;
    let spawn = ProjectileSpawn {
        x: old_ref.x,
        y: old_ref.y,
        z: old_ref.z,
        facing: old_ref.facing,
        vx: old_ref.vx,
        vy: old_ref.vy,
        vz: old_ref.vz,
    };
    let pi = spawn_projectile_with_inherited_skmd(
        data,
        rng,
        objects,
        projectiles,
        def_tag,
        spawn,
        None,
        sound,
        datum_ids.as_deref_mut(),
    )?;
    adopt_dormant_projectile_object(objects, projectiles, datum_ids, obj_idx, pi, 0x0010_0400);
    objects[obj_idx].pitch = orig_pitch;
    objects[obj_idx].roll = orig_roll;
    projectiles[pi].owner_monster = None;
    projectiles[pi].visual_owner = dormant_visual_owner;
    projectiles[pi].owner_team = owner_team;
    Some(pi)
}

pub fn spawn_projectile(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
) -> Option<usize> {
    spawn_projectile_with_sound(data, rng, objects, projectiles, proj_tag, spawn, None)
}

pub fn spawn_projectile_with_sound(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
) -> Option<usize> {
    spawn_projectile_with_inherited_skmd(
        data,
        rng,
        objects,
        projectiles,
        proj_tag,
        spawn,
        None,
        sound,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_projectile_with_id(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    datum_ids: Option<&mut crate::setup::DatumIds>,
) -> Option<usize> {
    spawn_projectile_with_inherited_skmd(
        data,
        rng,
        objects,
        projectiles,
        proj_tag,
        spawn,
        None,
        sound,
        datum_ids,
    )
}

pub(super) struct InheritedSkmd {
    tag: FourCC,
    skelmodel_id: u64,
    skmd_part: u16,
    txst_perm: u16,
    attached_skmd_parts: crate::setup::AttachedSkmdParts,
    attached_skmds: Vec<crate::setup::AttachedSkmd>,
    root_used: bool,
    attached_used: Vec<bool>,
    current_state: i16,
    current_anim: Option<u16>,
    current_frame: i16,
    prev_anim: Option<u16>,
    prev_frame: i16,
    anim_speed: i32,
    anim_accum: i32,
    blend_weight: f32,
    blend_duration: f32,
}

impl InheritedSkmd {
    pub(super) fn from_object(data: &M3Data, so: &M3Object) -> Option<Self> {
        let tag = so.skmd_tag?;
        let attached_len = data
            .skmd_defs
            .get(&tag)
            .and_then(|s| s.part_attached_skmds.get(usize::from(so.skmd_part)))
            .map_or(so.attached_skmd_parts.len(), Vec::len);
        Some(Self {
            tag,
            skelmodel_id: so.skelmodel_id,
            skmd_part: so.skmd_part,
            txst_perm: so.txst_perm,
            attached_skmd_parts: so.attached_skmd_parts.clone(),
            attached_skmds: so.attached_skmds.clone(),
            root_used: false,
            attached_used: vec![false; attached_len],
            current_state: so.current_state,
            current_anim: so.current_anim,
            current_frame: so.current_frame,
            prev_anim: so.prev_anim,
            prev_frame: so.prev_frame,
            anim_speed: so.anim_speed,
            anim_accum: so.anim_accum,
            blend_weight: so.blend_weight,
            blend_duration: so.blend_duration,
        })
    }
}

pub fn spawn_projectile_inherited_attachment(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
    inherited_part: u16,
) -> Option<usize> {
    spawn_projectile_inherited_attachment_with_id(
        data,
        rng,
        objects,
        projectiles,
        proj_tag,
        spawn,
        Some(inherited_part),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_projectile_inherited_attachment_with_id(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
    inherited_part: Option<u16>,
    datum_ids: Option<&mut crate::setup::DatumIds>,
) -> Option<usize> {
    let mut inherited = inherited_part.and_then(|part| {
        data.proj_defs
            .get(&proj_tag)
            .and_then(|pd| pd.tag.skmd_tag)
            .map(|tag| InheritedSkmd {
                tag,
                skelmodel_id: 0,
                skmd_part: part,
                txst_perm: 0,
                attached_skmd_parts: crate::setup::AttachedSkmdParts::new(),
                attached_skmds: Vec::new(),
                root_used: false,
                attached_used: Vec::new(),
                current_state: -1,
                current_anim: None,
                current_frame: 0,
                prev_anim: None,
                prev_frame: -1,
                anim_speed: 0x10000,
                anim_accum: 0,
                blend_weight: 0.0,
                blend_duration: 0.1,
            })
    });
    spawn_projectile_with_inherited_skmd(
        data,
        rng,
        objects,
        projectiles,
        proj_tag,
        spawn,
        inherited.as_mut(),
        None,
        datum_ids,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_projectile_with_inherited_skmd(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_tag: FourCC,
    spawn: ProjectileSpawn,
    inherited_skmd: Option<&mut InheritedSkmd>,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
) -> Option<usize> {
    let ProjectileSpawn {
        x,
        y,
        mut z,
        facing,
        mut vx,
        mut vy,
        mut vz,
    } = spawn;
    let proj = data.proj_defs.get(&proj_tag)?;
    if projectiles.len() >= MAX_PROJECTILES && !projectiles.iter().any(|p| !p.alive) {
        return None;
    }
    if objects.len() >= crate::setup::MAX_OBJECTS && !objects.iter().any(|o| o.identifier == 0) {
        return None;
    }
    let def_flags = proj.tag.flags;

    if (def_flags & 0x10000) != 0 {
        let cell = mesh_cell(&data.mesh.mesh, x >> 9, y >> 9);
        if (cell.flags & 0x1800) != 0 {
            let media_z = get_mesh_height(&data.mesh.mesh, x, y, MeshHeightMode::Media);
            if media_z > z {
                return None;
            }
        }
    }

    let obj_def = proj.tag.object_tag.and_then(|id| data.object_defs.get(&id));
    let scale = if let Some(od) = obj_def {
        let delta = if od.scale_range > 0 {
            rng.draw_scaled(SITE_PROJ_SCALE, i32::from(od.scale_range)) as i16
        } else {
            0
        };
        od.scale.wrapping_add(delta)
    } else {
        0
    };

    let vel_min = proj.i16_at(0x20);
    let vel_range = proj.i16_at(0x22);
    let vel_scale = i32::from(vel_min)
        + if vel_range > 0 {
            rng.draw_scaled(SITE_PROJ_VEL, i32::from(vel_range))
        } else {
            0
        };
    vx = ((i32::from(vx) * vel_scale) >> 8) as i16;
    vy = ((i32::from(vy) * vel_scale) >> 8) as i16;
    vz = ((i32::from(vz) * vel_scale) >> 8) as i16;

    let jitter_raw = proj.u16_at(0x24);
    if jitter_raw != 0 {
        let jitter = jitter_raw as i16;
        if jitter > 0 {
            let span = i32::from(jitter) * 2 + 1;
            let dx = rng.draw_scaled(SITE_PROJ_JITTER_X, span) - i32::from(jitter);
            let dy = rng.draw_scaled(SITE_PROJ_JITTER_Y, span) - i32::from(jitter);
            let dz = rng.draw_scaled(SITE_PROJ_JITTER_Z, span) - i32::from(jitter);
            vx = vx.wrapping_add(dx as i16);
            vy = vy.wrapping_add(dy as i16);
            vz = vz.wrapping_add(dz as i16);
        }
    }

    if (def_flags & 0x40) != 0 {
        vx = vx.wrapping_add(data.wind_velocity[0]);
        vy = vy.wrapping_add(data.wind_velocity[1]);
        vz = vz.wrapping_add(data.wind_velocity[2]);
    }

    if (def_flags & 0x200000) != 0 {
        let cell = mesh_cell(&data.mesh.mesh, x >> 9, y >> 9);
        z = i32::from(cell.media_height);
    }

    enum InheritedMatch<'a> {
        ExactSkmd {
            part: u16,
            is_root: bool,
            inh: &'a InheritedSkmd,
        },
        SameSkan {
            is_root: bool,
            inh: &'a InheritedSkmd,
        },
    }

    let matched_inherited = inherited_skmd.and_then(|inh| {
        let p_skmd = proj.tag.skmd_tag?;
        if !inh.root_used && p_skmd == inh.tag {
            inh.root_used = true;
            return Some(InheritedMatch::ExactSkmd {
                part: inh.skmd_part,
                is_root: true,
                inh: &*inh,
            });
        }
        let attached = data
            .skmd_defs
            .get(&inh.tag)
            .and_then(|s| s.part_attached_skmds.get(usize::from(inh.skmd_part)));
        if let Some(attached_idx) = attached.and_then(|list| {
            list.iter().enumerate().position(|(i, &c)| {
                c == p_skmd && !inh.attached_used.get(i).copied().unwrap_or(false)
            })
        }) {
            if let Some(used) = inh.attached_used.get_mut(attached_idx) {
                *used = true;
            }
            let child_part = inh
                .attached_skmd_parts
                .get(attached_idx)
                .copied()
                .unwrap_or(0);
            return Some(InheritedMatch::ExactSkmd {
                part: child_part,
                is_root: false,
                inh: &*inh,
            });
        }
        let p_skan = data.skmd_defs.get(&p_skmd).and_then(|s| s.skan_tag)?;
        if !inh.root_used && data.skmd_defs.get(&inh.tag).and_then(|s| s.skan_tag) == Some(p_skan) {
            inh.root_used = true;
            return Some(InheritedMatch::SameSkan {
                is_root: true,
                inh: &*inh,
            });
        }
        let attached_idx = attached.and_then(|list| {
            list.iter().enumerate().position(|(i, &c)| {
                !inh.attached_used.get(i).copied().unwrap_or(false)
                    && data.skmd_defs.get(&c).and_then(|s| s.skan_tag) == Some(p_skan)
            })
        })?;
        if let Some(used) = inh.attached_used.get_mut(attached_idx) {
            *used = true;
        }
        Some(InheritedMatch::SameSkan {
            is_root: false,
            inh: &*inh,
        })
    });
    let (skmd_part, txst_perm, attached_skmd_parts) = match &matched_inherited {
        Some(InheritedMatch::ExactSkmd { part, inh, .. }) => {
            (*part, inh.txst_perm, inh.attached_skmd_parts.clone())
        }
        Some(InheritedMatch::SameSkan { .. }) | None => {
            draw_skelmodel_instance(data, rng, proj.tag.skmd_tag, None)
        }
    };
    let (matched_is_root, matched_is_exact_skmd, matched_inherited) = match matched_inherited {
        Some(InheritedMatch::ExactSkmd { is_root, inh, .. }) => (is_root, true, Some(inh)),
        Some(InheritedMatch::SameSkan { is_root, inh }) => (is_root, false, Some(inh)),
        None => (false, false, None),
    };
    let radius = if let Some(od) = obj_def {
        let delta = if od.radius_range > 0 {
            rng.draw_scaled(crate::setup::SITE_OBJECT_RADIUS, i32::from(od.radius_range)) as i16
        } else {
            0
        };
        od.radius.wrapping_add(delta)
    } else {
        0
    };

    let lifespan_min = proj.i16_at(0x50);
    let lifespan_range = proj.i16_at(0x52);
    let lifespan = lifespan_min.wrapping_add(if lifespan_range > 0 {
        rng.draw_scaled(SITE_PROJ_LIFESPAN, i32::from(lifespan_range)) as i16
    } else {
        0
    });

    let delay_min = proj.i16_at(0x84);
    let delay_range = proj.i16_at(0x86);
    let delay = delay_min.wrapping_add(if delay_range > 0 {
        rng.draw_scaled(SITE_PROJ_DELAY, i32::from(delay_range)) as i16
    } else {
        0
    });

    let mut obj_flags = 0u32;
    if (def_flags & 0x40000) != 0 {
        obj_flags |= 0x2000;
    }
    if (def_flags & 0x100000) != 0 {
        obj_flags |= OBJ_FLAG_FLOATS;
    }
    if (def_flags & 0x200000) != 0 {
        obj_flags |= 0x4000;
    }
    if (def_flags & 0x8000) != 0 {
        obj_flags &= !(OBJ_FLAG_IN_MEDIA | OBJ_FLAG_SUBMERGED);
    }
    obj_flags &= !(OBJ_FLAG_AT_REST | 0x10);

    let anim_speed_range = proj.i16_at(0x4e);
    if anim_speed_range > 0 {
        let _ = rng.draw_scaled(SITE_PROJ_ANIM_SPEED, i32::from(anim_speed_range));
    }

    let anim_state = proj.i16_at(0x08);
    let proj_skan_id = proj
        .tag
        .skmd_tag
        .and_then(|id| data.skmd_defs.get(&id))
        .and_then(|s| s.skan_tag);
    let effective_anim_state = if anim_state >= 0
        && proj_skan_id
            .and_then(|id| data.skan_meta.get(&id))
            .and_then(|m| m.state_flags.get(anim_state as usize))
            .is_some_and(|&f| (f & 1) != 0)
    {
        -1
    } else {
        anim_state
    };
    let inherited_same_skmd = matched_inherited
        .as_ref()
        .filter(|_| matched_is_root && matched_is_exact_skmd);
    let keep_inherited_anim = inherited_same_skmd.is_some_and(|inh| {
        if anim_state < 0 {
            return true;
        }
        let Some(cur) = inh.current_anim else {
            return false;
        };
        let Some(skan) = proj_skan_id.and_then(|id| data.skan_defs.get(&id)) else {
            return false;
        };
        let frame_count = skan
            .animations
            .get(usize::from(cur))
            .map_or(0, |a| i32::from(a.frame_count));
        if i32::from(inh.current_frame) >= frame_count - 1 {
            return false;
        }
        skan.states
            .get(anim_state as usize)
            .is_some_and(|st| st.anims.iter().any(|a| a.anim_index == cur))
    });
    let (
        current_state,
        current_anim,
        current_frame,
        prev_anim,
        prev_frame,
        anim_speed,
        anim_accum,
        blend_weight,
        blend_duration,
    ) = if let Some(inh) = inherited_same_skmd
        && keep_inherited_anim
    {
        (
            if anim_state < 0 {
                inh.current_state
            } else {
                effective_anim_state
            },
            inh.current_anim,
            inh.current_frame,
            inh.prev_anim,
            inh.prev_frame,
            inh.anim_speed,
            inh.anim_accum,
            inh.blend_weight,
            inh.blend_duration,
        )
    } else if let Some(inh) = &matched_inherited
        && anim_state < 0
    {
        (
            inh.current_state,
            inh.current_anim,
            inh.current_frame,
            inh.prev_anim,
            inh.prev_frame,
            inh.anim_speed,
            inh.anim_accum,
            inh.blend_weight,
            inh.blend_duration,
        )
    } else {
        let ca = pick_skan_animation_index(data, rng, proj.tag.skmd_tag, anim_state, None);
        (effective_anim_state, ca, 0, None, -1, 0x10000, 0, 0.0, 0.1)
    };

    if delay != 0 {
        obj_flags |= OBJ_FLAG_INACTIVE;
    }
    if (def_flags & 0x800) != 0 && (rng.draw(SITE_PROJ_FLAG_20000) & 1) != 0 {
        obj_flags |= 0x20000;
    }
    if (def_flags & 0x4000) != 0 {
        obj_flags |= OBJ_FLAG_NO_OBJ_COLLISION;
    }

    let ground_z = get_mesh_height(&data.mesh.mesh, x, y, MeshHeightMode::Physical);
    let hover_height = if obj_def.is_some_and(|d| (d.flags & OBJE_FLAG_FOLLOWS_GROUND) != 0) {
        let surf_z = get_mesh_height(&data.mesh.mesh, x, y, MeshHeightMode::Surface);
        (z - surf_z) as i16
    } else {
        0
    };
    let (col_radius, min_z, max_z) = skmd_scaled_bounds(data, proj.tag.skmd_tag, skmd_part, scale);

    if (def_flags & 0x8000) == 0 {
        let cell = crate::physics::mesh_cell(&data.mesh.mesh, x >> 9, y >> 9);
        if z < i32::from(cell.media_height) && (cell.flags & 0x1800) != 0 {
            let px = ((x >> 6) << 6) + 0x20;
            let py = ((y >> 6) << 6) + 0x20;
            let phys = get_mesh_height(&data.mesh.mesh, px, py, MeshHeightMode::Physical);
            let media = get_mesh_height(&data.mesh.mesh, px, py, MeshHeightMode::Media);
            if phys < media {
                obj_flags |= OBJ_FLAG_IN_MEDIA;
                if z + i32::from(max_z) < i32::from(cell.media_height) {
                    obj_flags |= OBJ_FLAG_SUBMERGED;
                }
            }
        }
    }

    let (skelmodel_id, attached_skmds) = match inherited_same_skmd {
        Some(inh) if inh.skelmodel_id != 0 => (inh.skelmodel_id, inh.attached_skmds.clone()),
        _ => (
            if matched_is_root {
                matched_inherited.map_or(0, |inh| inh.skelmodel_id)
            } else {
                0
            },
            crate::setup::build_initial_attached_skmds(
                data,
                proj.tag.skmd_tag,
                skmd_part,
                &attached_skmd_parts,
            ),
        ),
    };
    let is_skeletal = proj
        .tag
        .skmd_tag
        .is_some_and(|id| data.skmd_defs.contains_key(&id));
    let initial_pitch = if (def_flags & crate::data::PROJ_FLAG_ALIGN_VELOCITY) != 0
        && (vx != 0 || vy != 0 || vz != 0)
    {
        let vx_i = i32::from(vx);
        let vy_i = i32::from(vy);
        let vz_i = i32::from(vz);
        let horiz = crate::physics::isqrt(
            vx_i.wrapping_mul(vx_i)
                .wrapping_add(vy_i.wrapping_mul(vy_i)),
        );
        crate::physics::m3_arctangent(horiz, vz_i) as i16
    } else {
        0
    };
    let cell_order = crate::setup::alloc_cell_order_opt(datum_ids.as_deref_mut(), objects);
    let object_index = crate::setup::alloc_object_slot_opt(
        objects,
        datum_ids.as_deref_mut(),
        M3Object {
            object_tag: proj.tag.object_tag,
            skmd_tag: proj.tag.skmd_tag,
            is_skeletal,
            x,
            y,
            z,
            vx,
            vy,
            vz,
            height_above_mesh: (z - ground_z) as i16,
            facing,
            pitch: initial_pitch,
            roll: 0,
            scale,
            radius,
            vitality: radius,
            max_vitality: radius,
            col_radius,
            min_z,
            max_z,
            hover_height,
            fade_counter: -1,
            owner_object: None,
            attached_object: None,
            identifier: 0,
            owner_type: 3,
            owner_index: None,
            dormant_proj_tag: None,
            dormant_visual_owner: None,
            active_proj_tag: Some(proj_tag),
            scenery_tag: None,
            scenery_impassable: false,
            animating_scenery: false,
            sway: false,
            skmd_part,
            attached_skmds,
            attached_skmd_parts,
            txst_perm,
            flags: obj_flags,
            activation_flags: 0,
            current_state,
            current_anim,
            current_frame,
            prev_anim,
            prev_frame,
            anim_speed,
            anim_accum,
            blend_weight,
            blend_duration,
            anim_just_changed: true,
            anim_finished: false,
            anim_origin: [x, y, z],
            anim_prev_facing: facing,
            cell_order,
            generation: 1,
            skelmodel_id,
            artifact_charges: -1,
        },
    );

    let guided_speed = if (def_flags & crate::data::PROJ_FLAG_GUIDED) != 0 {
        crate::physics::isqrt(
            i32::from(vx)
                .wrapping_mul(i32::from(vx))
                .wrapping_add(i32::from(vy).wrapping_mul(i32::from(vy))),
        )
    } else {
        0
    };
    let initial_rt_flags = if (def_flags & crate::data::PROJ_FLAG_SNAP_TO_TARGET) != 0 {
        0x1
    } else {
        0
    };

    let Some(proj_idx) = alloc_projectile_slot(
        projectiles,
        M3Projectile {
            def_tag: proj_tag,
            object_index,
            flags: initial_rt_flags,
            vx,
            vy,
            vz,
            contrail_ticks: 0,
            contrail_count: 0,
            contrail_fraction: proj.u16_at(0x54),
            lifespan,
            delay,
            weather_dud_fraction: data.weather_dud_fraction(x, y),
            last_stain_pos: [x, y],
            alive: true,
            owner_monster: None,
            visual_owner: None,
            owner_team: -1,
            target_monster: None,
            target_pos: None,
            guided_speed,
            min_target_dist: -1,
            lightning: None,
            orphaned_lightning: Vec::new(),
        },
    ) else {
        free_projectile_object(datum_ids, objects, object_index);
        return None;
    };
    objects[object_index].owner_index = Some(proj_idx);
    if let Some(flight_sound) = proj.tag.flight_sound
        && let Some(sink) = sound
    {
        sink.emit(flight_sound, Some([x, y, z]));
    }
    Some(proj_idx)
}
