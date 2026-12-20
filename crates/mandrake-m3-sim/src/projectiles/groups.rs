use super::*;

#[allow(clippy::too_many_arguments)]
pub fn spawn_projectile_group(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    prgr_tag: FourCC,
    src_obj_index: usize,
) {
    let o = &objects[src_obj_index];
    let params = ProjectileGroupParams {
        flags: 0x200,
        origin: [o.x, o.y, o.z],
        speed: 0,
        vel: [0, 0, 0],
        owner_monster: None,
        owner_object: None,
        visual_owner: None,
    };
    spawn_projectile_group_with_params(
        data,
        rng,
        objects,
        projectiles,
        prgr_tag,
        src_obj_index,
        params,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_projectile_group_with_params(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    prgr_tag: FourCC,
    src_obj_index: usize,
    params: ProjectileGroupParams,
) {
    spawn_projectile_group_with_params_and_sound(
        data,
        rng,
        objects,
        projectiles,
        prgr_tag,
        src_obj_index,
        params,
        None,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_projectile_group_part(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    src_obj_index: usize,
    params: ProjectileGroupParams,
    proj_tag: FourCC,
    min_z: i16,
    z_range: i16,
    part_flags: u32,
    inherited_skmd: Option<&mut InheritedSkmd>,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
) -> Option<usize> {
    let (
        src_x,
        src_y,
        src_z,
        src_facing,
        src_pitch,
        src_roll,
        src_col_radius,
        src_min_z,
        src_max_z,
    ) = {
        let o = &objects[src_obj_index];
        (
            o.x,
            o.y,
            o.z,
            o.facing,
            o.pitch,
            o.roll,
            i32::from(o.col_radius),
            i32::from(o.min_z),
            i32::from(o.max_z),
        )
    };
    let (resolved_owner_monster, resolved_owner_object) =
        if params.owner_monster.is_some() || params.owner_object.is_some() {
            (params.owner_monster, params.owner_object)
        } else if objects[src_obj_index].owner_type == 2 {
            (objects[src_obj_index].owner_index, Some(src_obj_index))
        } else {
            (None, None)
        };
    let bottom_z = src_z + src_min_z;
    let height = src_max_z - src_min_z;

    let z_frac = i32::from(min_z)
        + if z_range > 0 {
            rng.draw_scaled(SITE_PRGR_PART_Z, i32::from(z_range))
        } else {
            0
        };
    let (px, py, mut pz) = if (params.flags & 0x2) != 0 {
        (params.origin[0], params.origin[1], params.origin[2])
    } else if part_flags & 1 != 0 {
        (src_x, src_y, src_z)
    } else {
        let diameter = src_col_radius * 2;
        let dx = if diameter > 0 {
            rng.draw_scaled(SITE_PRGR_PART_DX, diameter) - src_col_radius
        } else {
            0
        };
        let dy = if diameter > 0 {
            rng.draw_scaled(SITE_PRGR_PART_DY, diameter) - src_col_radius
        } else {
            0
        };
        let z = bottom_z + src_min_z + ((z_frac * height) >> 8);
        (src_x + dx, src_y + dy, z)
    };

    if (params.flags & 0x2) == 0 && (part_flags & 0x2) != 0 {
        pz = get_mesh_height(&data.mesh.mesh, px, py, MeshHeightMode::Surface);
    }

    let [vx, vy, vz] = if (params.flags & 0x1) != 0 {
        params.vel
    } else {
        line_segment_to_vector([px, py, pz], params.origin, params.speed)
    };

    let proj_tag = if (params.flags & 0x4) != 0
        && data
            .proj_defs
            .get(&proj_tag)
            .is_some_and(|p| (p.tag.flags & 0x2100) == 0)
    {
        FourCC(*b"indc")
    } else {
        proj_tag
    };

    let mut auto_target_monster: Option<usize> = None;
    let mut auto_target_obj: Option<usize> = None;
    let mut snap_pos = [px, py, pz];
    if let Some(pdef) = data.proj_defs.get(&proj_tag) {
        if (pdef.tag.flags & crate::data::PROJ_FLAG_AUTO_TARGET) != 0 {
            let (tmi, toi) = find_auto_target_monster(
                data,
                objects,
                datum_ids.as_deref().map(|d| &d.object_grid),
                snap_pos,
                pdef.i16_at(0x8c),
            )?;
            auto_target_monster = Some(tmi);
            auto_target_obj = Some(toi);
        }
        if (pdef.tag.flags & crate::data::PROJ_FLAG_SNAP_TO_TARGET) != 0
            && let Some(toi) = auto_target_obj
        {
            let to = &objects[toi];
            snap_pos = [
                to.x,
                to.y,
                to.z + ((i32::from(to.min_z) + i32::from(to.max_z)) >> 1),
            ];
        }
    }

    if let Some(pidx) = spawn_projectile_with_inherited_skmd(
        data,
        rng,
        objects,
        projectiles,
        proj_tag,
        ProjectileSpawn {
            x: snap_pos[0],
            y: snap_pos[1],
            z: snap_pos[2],
            facing: src_facing,
            vx,
            vy,
            vz,
        },
        inherited_skmd,
        sound,
        datum_ids.as_deref_mut(),
    ) {
        let p_obj = projectiles[pidx].object_index;
        objects[p_obj].pitch = src_pitch;
        objects[p_obj].roll = src_roll;
        projectiles[pidx].owner_monster = resolved_owner_monster;
        if params.visual_owner.is_some() {
            projectiles[pidx].visual_owner = params.visual_owner;
        }
        objects[p_obj].owner_object = resolved_owner_object;
        if (params.flags & 0x4) != 0 {
            projectiles[pidx].flags |= 0x6;
        }
        if (params.flags & 0x8) != 0 {
            projectiles[pidx].flags |= 0x8;
        }
        if (params.flags & 0x10) != 0 {
            projectiles[pidx].flags |= 0x2;
        }
        if (params.flags & 0x20) != 0
            && data
                .proj_defs
                .get(&proj_tag)
                .is_some_and(|p| matches!(p.i16_at(0x32), 8 | 9))
        {
            projectiles[pidx].flags |= 0x1;
        }
        if (params.flags & 0x400) != 0 {
            projectiles[pidx].flags |= 0x40;
            objects[p_obj].fade_counter = 0;
        }
        if let Some(tmi) = auto_target_monster {
            projectiles[pidx].target_monster = Some(tmi);
        }
        if let Some(pdef) = data.proj_defs.get(&proj_tag) {
            if (pdef.tag.flags & crate::data::PROJ_FLAG_MARK_TARGET) != 0
                && let Some(toi) = auto_target_obj
            {
                objects[toi].flags |= 0x0200_0000;
            }
            if (pdef.tag.flags & crate::data::PROJ_FLAG_LIGHTNING) != 0 {
                let dest = auto_target_obj.map_or(snap_pos, |toi| {
                    let to = &objects[toi];
                    [
                        to.x,
                        to.y,
                        to.z + ((i32::from(to.min_z) + i32::from(to.max_z)) >> 1),
                    ]
                });
                if !init_projectile_lightning(
                    data,
                    rng,
                    objects,
                    projectiles,
                    pidx,
                    resolved_owner_object,
                    auto_target_obj,
                    dest,
                ) {
                    projectiles[pidx].alive = false;
                    free_projectile_object(datum_ids, objects, p_obj);
                    return None;
                }
            }
        }
        return Some(pidx);
    }
    None
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DetonationOpts {
    pub passed_origin: Option<[i32; 3]>,
    pub keep: bool,
    pub hit_monster: Option<usize>,
    pub hit_object: Option<usize>,
}

pub(crate) fn emit_immediate_proj_lpgr(
    tick: u32,
    data: &M3Data,
    objects: &[M3Object],
    monsters: &[M3Monster],
    projectiles: &[M3Projectile],
    pidx: usize,
    visual_events: Option<&mut M3ProjectileVisualEvents>,
) {
    let Some(events) = visual_events else {
        return;
    };
    let proj = &projectiles[pidx];
    let Some(lpgr_tag) = data
        .proj_defs
        .get(&proj.def_tag)
        .and_then(|d| d.tag.local_proj_group)
    else {
        return;
    };
    let po = &objects[proj.object_index];
    let (team_index, unit_tag) = if let Some((t, ut)) = proj.visual_owner {
        (Some(t), Some(ut))
    } else {
        proj.owner_monster
            .and_then(|mi| monsters.get(mi))
            .map_or((None, None), |m| (Some(m.team), Some(m.unit_tag)))
    };
    events.emit_lpgr_spawn_with_fade_out(
        tick,
        [po.x, po.y, po.z],
        po.facing,
        lpgr_tag,
        team_index,
        unit_tag,
        true,
        Some(M3LpgrTargetBounds {
            origin: [po.x, po.y, po.z],
            radius: po.col_radius,
            min_z: po.min_z,
            max_z: po.max_z,
        }),
    );
}

pub(super) fn detonate_if_immediate_depth(ctx: &mut M3SimCtx<'_>, pidx: usize, depth: usize) {
    let p_flags = ctx
        .data
        .proj_defs
        .get(&ctx.projectiles[pidx].def_tag)
        .map_or(0, |d| d.tag.flags);
    if (p_flags & 0x8000_2000) == 0 {
        return;
    }
    emit_immediate_proj_lpgr(
        ctx.tick,
        ctx.data,
        ctx.objects,
        ctx.monsters,
        ctx.projectiles,
        pidx,
        ctx.visual_events.as_deref_mut(),
    );
    let hit_monster = ctx.projectiles[pidx].target_monster;
    let hit_object = hit_monster.and_then(|mi| ctx.monsters.get(mi).map(|m| m.object_index));
    if (p_flags & 0x8000_0000) != 0 || hit_monster.is_some() {
        detonate_projectile_depth(
            ctx,
            pidx,
            0,
            DetonationOpts {
                hit_monster,
                hit_object,
                ..DetonationOpts::default()
            },
            depth,
        );
    }
    if ctx.projectiles[pidx].alive {
        let p_obj = ctx.projectiles[pidx].object_index;
        ctx.projectiles[pidx].alive = false;
        free_projectile_object(ctx.datum_ids.as_deref_mut(), ctx.objects, p_obj);
    }
}

pub(super) fn animate_and_process_skan_events(ctx: &mut M3SimCtx<'_>, obj_idx: usize) {
    let mut skan_events = Vec::new();
    crate::monsters::animate_object_with_events_and_sound(
        ctx.data,
        ctx.rng,
        &mut ctx.objects[obj_idx],
        &mut skan_events,
        ctx.sound.as_mut(),
    );
    if !skan_events.is_empty() {
        let parent_visual_owner = (ctx.objects[obj_idx].owner_type == 3)
            .then_some(ctx.objects[obj_idx].owner_index)
            .flatten()
            .and_then(|pi| ctx.projectiles.get(pi))
            .and_then(|p| {
                p.visual_owner.or_else(|| {
                    p.owner_monster
                        .and_then(|mi| ctx.monsters.get(mi))
                        .map(|m| (m.team, m.unit_tag))
                })
            });
        let spawned = crate::monsters::spawn_skan_event_projectiles_with_id(
            ctx.data,
            ctx.rng,
            ctx.objects,
            ctx.projectiles,
            obj_idx,
            &skan_events,
            ctx.datum_ids.as_deref_mut(),
        );
        for pidx in spawned {
            if ctx.projectiles[pidx].visual_owner.is_none() {
                ctx.projectiles[pidx].visual_owner = parent_visual_owner;
            }
            detonate_if_immediate_depth(ctx, pidx, 0);
        }
    }
}

pub(crate) fn spawn_projectile_group_ctx(
    ctx: &mut M3SimCtx<'_>,
    prgr_tag: FourCC,
    src_obj_index: usize,
    params: ProjectileGroupParams,
) {
    spawn_projectile_group_depth(ctx, prgr_tag, src_obj_index, params, 0);
}

pub(super) fn spawn_projectile_group_depth(
    ctx: &mut M3SimCtx<'_>,
    prgr_tag: FourCC,
    src_obj_index: usize,
    params: ProjectileGroupParams,
    depth: usize,
) {
    if depth >= MAX_DETONATION_DEPTH {
        return;
    }
    let Some(prgr) = ctx.data.prgr_defs.get(&prgr_tag) else {
        return;
    };
    let (src_x, src_y, src_z) = {
        let o = &ctx.objects[src_obj_index];
        (o.x, o.y, o.z)
    };
    if (params.flags & 0x10) == 0 {
        if let Some(meef_tag) = prgr.mesh_effect
            && let Some(effects) = ctx.mesh_effects.as_deref_mut()
        {
            crate::physics::new_mesh_effect(ctx.data, effects, meef_tag, src_x, src_y);
        }
        if let Some(soun) = prgr.sound
            && let Some(sink) = ctx.sound.as_mut()
        {
            let pos = if (params.flags & 0x2) != 0 {
                params.origin
            } else {
                [src_x, src_y, src_z]
            };
            sink.emit(soun, Some(pos));
        }
        if let Some(lpgr_tag) = prgr.local_group
            && let Some(events) = ctx.visual_events.as_deref_mut()
        {
            let obj = &ctx.objects[src_obj_index];
            let surface_z = crate::physics::get_mesh_height(
                &ctx.data.mesh.mesh,
                obj.x,
                obj.y,
                crate::physics::MeshHeightMode::Physical,
            );
            let dz_abs = (obj.z - surface_z).abs();
            let z_adj = if dz_abs > i32::from(obj.max_z) {
                (i32::from(obj.min_z) + i32::from(obj.max_z)) / 2
            } else {
                i32::from(obj.min_z) + dz_abs + 25
            };
            let (team_index, unit_tag) = if let Some((t, ut)) = params.visual_owner {
                (Some(t), Some(ut))
            } else {
                params
                    .owner_monster
                    .or_else(|| (obj.owner_type == 2).then_some(obj.owner_index).flatten())
                    .and_then(|mi| ctx.monsters.get(mi))
                    .map_or((None, None), |m| (Some(m.team), Some(m.unit_tag)))
            };
            events.emit_lpgr_spawn(
                ctx.tick,
                [obj.x, obj.y, obj.z.wrapping_add(z_adj)],
                obj.facing,
                lpgr_tag,
                team_index,
                unit_tag,
                Some(M3LpgrTargetBounds {
                    origin: [obj.x, obj.y, obj.z],
                    radius: obj.col_radius,
                    min_z: obj.min_z,
                    max_z: obj.max_z,
                }),
            );
        }
    }

    let mut inherited_skmd = if (params.flags & 0x200) != 0 {
        InheritedSkmd::from_object(ctx.data, &ctx.objects[src_obj_index])
    } else {
        None
    };

    for part in &prgr.parts {
        let (count_min, count_range) = part.count();
        let extra = if count_range > 0 {
            ctx.rng.draw_scaled(SITE_PRGR_COUNT, i32::from(count_range))
        } else {
            0
        };
        let total = i32::from(count_min) + extra;
        if total <= 0 {
            continue;
        }
        let threshold = part.threshold();
        let (min_z, z_range) = part.height();
        let part_flags = part.flags();
        let Some(proj_tag) = part.projectile else {
            continue;
        };

        for _ in 0..total {
            if ctx.rng.draw(SITE_PRGR_APPEAR) > threshold {
                continue;
            }
            if (params.flags & 0x100) != 0
                && ctx
                    .data
                    .proj_defs
                    .get(&proj_tag)
                    .is_some_and(|p| (p.tag.flags & 0x8000) != 0)
            {
                continue;
            }
            if let Some(pidx) = spawn_projectile_group_part(
                ctx.data,
                ctx.rng,
                ctx.objects,
                ctx.projectiles,
                src_obj_index,
                params,
                proj_tag,
                min_z,
                z_range,
                part_flags,
                inherited_skmd.as_mut(),
                ctx.sound.as_mut(),
                ctx.datum_ids.as_deref_mut(),
            ) {
                detonate_if_immediate_depth(ctx, pidx, depth + 1);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_projectile_group_with_params_and_sound(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    prgr_tag: FourCC,
    src_obj_index: usize,
    params: ProjectileGroupParams,
    sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mesh_effects: Option<&mut Vec<Option<crate::physics::M3MeshEffect>>>,
) {
    spawn_projectile_group_with_params_and_sound_id(
        data,
        rng,
        objects,
        projectiles,
        prgr_tag,
        src_obj_index,
        params,
        sound,
        mesh_effects,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_projectile_group_with_params_and_sound_id(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    prgr_tag: FourCC,
    src_obj_index: usize,
    params: ProjectileGroupParams,
    mut sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mesh_effects: Option<&mut Vec<Option<crate::physics::M3MeshEffect>>>,
    mut datum_ids: Option<&mut crate::setup::DatumIds>,
) {
    let Some(prgr) = data.prgr_defs.get(&prgr_tag) else {
        return;
    };
    let (src_x, src_y, src_z) = {
        let o = &objects[src_obj_index];
        (o.x, o.y, o.z)
    };
    if (params.flags & 0x10) == 0 {
        if let Some(meef_tag) = prgr.mesh_effect
            && let Some(effects) = mesh_effects
        {
            crate::physics::new_mesh_effect(data, effects, meef_tag, src_x, src_y);
        }
        if let Some(soun) = prgr.sound
            && let Some(sink) = sound.as_deref_mut()
        {
            let pos = if (params.flags & 0x2) != 0 {
                params.origin
            } else {
                [src_x, src_y, src_z]
            };
            sink.emit(soun, Some(pos));
        }
    }

    let mut inherited_skmd = if (params.flags & 0x200) != 0 {
        InheritedSkmd::from_object(data, &objects[src_obj_index])
    } else {
        None
    };

    for part in &prgr.parts {
        let (count_min, count_range) = part.count();
        let extra = if count_range > 0 {
            rng.draw_scaled(SITE_PRGR_COUNT, i32::from(count_range))
        } else {
            0
        };
        let total = i32::from(count_min) + extra;
        if total <= 0 {
            continue;
        }
        let threshold = part.threshold();
        let (min_z, z_range) = part.height();
        let part_flags = part.flags();
        let Some(proj_tag) = part.projectile else {
            continue;
        };

        for _ in 0..total {
            if rng.draw(SITE_PRGR_APPEAR) > threshold {
                continue;
            }
            if (params.flags & 0x100) != 0
                && data
                    .proj_defs
                    .get(&proj_tag)
                    .is_some_and(|p| (p.tag.flags & 0x8000) != 0)
            {
                continue;
            }
            spawn_projectile_group_part(
                data,
                rng,
                objects,
                projectiles,
                src_obj_index,
                params,
                proj_tag,
                min_z,
                z_range,
                part_flags,
                inherited_skmd.as_mut(),
                sound.as_deref_mut(),
                datum_ids.as_deref_mut(),
            );
        }
    }
}

pub fn dud_projectile(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_idx: usize,
) {
    dud_projectile_with_sound(data, rng, objects, projectiles, proj_idx, None, None);
}

pub(super) fn dud_projectile_depth(ctx: &mut M3SimCtx<'_>, proj_idx: usize, depth: usize) {
    if depth >= MAX_DETONATION_DEPTH {
        return;
    }
    let (def_tag, obj_idx) = {
        let p = &ctx.projectiles[proj_idx];
        if !p.alive {
            return;
        }
        (p.def_tag, p.object_index)
    };
    let Some(def) = ctx.data.proj_defs.get(&def_tag) else {
        ctx.projectiles[proj_idx].alive = false;
        free_projectile_object(ctx.datum_ids.as_deref_mut(), ctx.objects, obj_idx);
        return;
    };

    let (x, y, z, facing, vx, vy, vz) = {
        let o = &ctx.objects[obj_idx];
        (o.x, o.y, o.z, o.facing, o.vx, o.vy, o.vz)
    };

    if let Some(sec_group) = def.tag.secondary_group {
        let owner_monster = ctx.projectiles[proj_idx].owner_monster;
        let owner_object =
            owner_monster.and_then(|mi| ctx.monsters.get(mi).map(|m| m.object_index));
        let visual_owner = ctx.projectiles[proj_idx].visual_owner.or_else(|| {
            owner_monster
                .and_then(|mi| ctx.monsters.get(mi))
                .map(|m| (m.team, m.unit_tag))
        });
        let params = ProjectileGroupParams {
            flags: 0x201,
            origin: [x, y, z],
            speed: 0,
            vel: [vx, vy, vz],
            owner_monster,
            owner_object,
            visual_owner,
        };
        spawn_projectile_group_depth(ctx, sec_group, obj_idx, params, depth + 1);
    }

    if let Some(sec_proj) = def.tag.secondary_projectile {
        let mut inherited_skmd = InheritedSkmd::from_object(ctx.data, &ctx.objects[obj_idx]);
        let orig_pitch = ctx.objects[obj_idx].pitch;
        let orig_roll = ctx.objects[obj_idx].roll;
        let orig_owner_monster = ctx.projectiles[proj_idx].owner_monster;
        let orig_visual_owner = ctx.projectiles[proj_idx].visual_owner;
        let orig_owner_team = ctx.projectiles[proj_idx].owner_team;
        let mut sec_target_monster = ctx.projectiles[proj_idx].target_monster;
        let orig_target_pos = ctx.projectiles[proj_idx].target_pos;
        let mut spawn_pos = [x, y, z];
        let mut can_spawn = true;
        if let Some(sdef) = ctx.data.proj_defs.get(&sec_proj) {
            if (sdef.tag.flags & crate::data::PROJ_FLAG_AUTO_TARGET) != 0 {
                if let Some((tmi, _)) = find_auto_target_monster(
                    ctx.data,
                    ctx.objects,
                    ctx.datum_ids.as_deref().map(|d| &d.object_grid),
                    spawn_pos,
                    sdef.i16_at(0x8c),
                ) {
                    sec_target_monster = Some(tmi);
                } else {
                    sec_target_monster = None;
                    can_spawn = false;
                }
            }
            if can_spawn
                && (sdef.tag.flags & crate::data::PROJ_FLAG_SNAP_TO_TARGET) != 0
                && let Some(tmi) = sec_target_monster
                && tmi < ctx.monsters.len()
            {
                let to = &ctx.objects[ctx.monsters[tmi].object_index];
                spawn_pos = [
                    to.x,
                    to.y,
                    to.z + ((i32::from(to.min_z) + i32::from(to.max_z)) >> 1),
                ];
            }
        }
        if can_spawn
            && let Some(sec_idx) = spawn_projectile_with_inherited_skmd(
                ctx.data,
                ctx.rng,
                ctx.objects,
                ctx.projectiles,
                sec_proj,
                ProjectileSpawn {
                    x: spawn_pos[0],
                    y: spawn_pos[1],
                    z: spawn_pos[2],
                    facing,
                    vx,
                    vy,
                    vz,
                },
                inherited_skmd.as_mut(),
                ctx.sound.as_mut(),
                ctx.datum_ids.as_deref_mut(),
            )
        {
            let sec_obj = ctx.projectiles[sec_idx].object_index;
            ctx.objects[sec_obj].pitch = orig_pitch;
            ctx.objects[sec_obj].roll = orig_roll;
            ctx.projectiles[sec_idx].owner_monster = orig_owner_monster;
            ctx.projectiles[sec_idx].visual_owner = orig_visual_owner;
            ctx.projectiles[sec_idx].owner_team = orig_owner_team;
            ctx.projectiles[sec_idx].target_monster = sec_target_monster;
            ctx.projectiles[sec_idx].target_pos = orig_target_pos;
            detonate_if_immediate_depth(ctx, sec_idx, 0);
        }
    }

    ctx.projectiles[proj_idx].alive = false;
    free_projectile_object(ctx.datum_ids.as_deref_mut(), ctx.objects, obj_idx);
}

pub(super) fn dud_projectile_with_sound(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_idx: usize,
    mut sound: Option<&mut crate::snapshot::M3SoundSink<'_>>,
    mesh_effects: Option<&mut Vec<Option<crate::physics::M3MeshEffect>>>,
) {
    let (def_tag, obj_idx) = {
        let p = &projectiles[proj_idx];
        if !p.alive {
            return;
        }
        (p.def_tag, p.object_index)
    };
    let Some(def) = data.proj_defs.get(&def_tag) else {
        projectiles[proj_idx].alive = false;
        free_projectile_object(None, objects, obj_idx);
        return;
    };

    let (x, y, z, facing, vx, vy, vz) = {
        let o = &objects[obj_idx];
        (o.x, o.y, o.z, o.facing, o.vx, o.vy, o.vz)
    };

    if let Some(sec_group) = def.tag.secondary_group {
        let owner_monster = projectiles[proj_idx].owner_monster;
        let visual_owner = projectiles[proj_idx].visual_owner;
        let params = ProjectileGroupParams {
            flags: 0x201,
            origin: [x, y, z],
            speed: 0,
            vel: [vx, vy, vz],
            owner_monster,
            owner_object: None,
            visual_owner,
        };
        spawn_projectile_group_with_params_and_sound(
            data,
            rng,
            objects,
            projectiles,
            sec_group,
            obj_idx,
            params,
            sound.as_deref_mut(),
            mesh_effects,
        );
    }

    if let Some(sec_proj) = def.tag.secondary_projectile {
        let mut inherited_skmd = InheritedSkmd::from_object(data, &objects[obj_idx]);
        let orig_pitch = objects[obj_idx].pitch;
        let orig_roll = objects[obj_idx].roll;
        let orig_owner_monster = projectiles[proj_idx].owner_monster;
        let orig_visual_owner = projectiles[proj_idx].visual_owner;
        let orig_owner_team = projectiles[proj_idx].owner_team;
        let orig_target_monster = projectiles[proj_idx].target_monster;
        let orig_target_pos = projectiles[proj_idx].target_pos;
        if let Some(sec_idx) = spawn_projectile_with_inherited_skmd(
            data,
            rng,
            objects,
            projectiles,
            sec_proj,
            ProjectileSpawn {
                x,
                y,
                z,
                facing,
                vx,
                vy,
                vz,
            },
            inherited_skmd.as_mut(),
            sound,
            None,
        ) {
            let sec_obj = projectiles[sec_idx].object_index;
            objects[sec_obj].pitch = orig_pitch;
            objects[sec_obj].roll = orig_roll;
            projectiles[sec_idx].owner_monster = orig_owner_monster;
            projectiles[sec_idx].visual_owner = orig_visual_owner;
            projectiles[sec_idx].owner_team = orig_owner_team;
            projectiles[sec_idx].target_monster = orig_target_monster;
            projectiles[sec_idx].target_pos = orig_target_pos;
        }
    }

    projectiles[proj_idx].alive = false;
    free_projectile_object(None, objects, obj_idx);
}

pub(crate) fn detonate_projectile_ctx(
    ctx: &mut M3SimCtx<'_>,
    proj_idx: usize,
    passed_speed: i16,
    opts: DetonationOpts,
) {
    detonate_projectile_depth(ctx, proj_idx, passed_speed, opts, 0);
}

pub(super) fn detonate_projectile_depth(
    ctx: &mut M3SimCtx<'_>,
    proj_idx: usize,
    passed_speed: i16,
    opts: DetonationOpts,
    depth: usize,
) {
    if depth >= MAX_DETONATION_DEPTH {
        return;
    }
    let (def_tag, obj_idx, rt_flags) = {
        let p = &ctx.projectiles[proj_idx];
        if !p.alive {
            return;
        }
        (p.def_tag, p.object_index, p.flags)
    };
    let Some(def) = ctx.data.proj_defs.get(&def_tag) else {
        ctx.projectiles[proj_idx].alive = false;
        free_projectile_object(ctx.datum_ids.as_deref_mut(), ctx.objects, obj_idx);
        return;
    };

    if (rt_flags & 0x2) != 0 && (def.tag.flags & 0xa000) == 0 {
        return;
    }

    if ctx.rng.draw(SITE_PROJ_DUD) <= def.u16_at(0x2a) {
        dud_projectile_depth(ctx, proj_idx, depth + 1);
        return;
    }

    ctx.projectiles[proj_idx].flags |= 0x1;

    if let Some(events) = ctx.visual_events.as_deref_mut() {
        let o = &ctx.objects[obj_idx];
        if (def.tag.flags & 0x8000) != 0 && def.raw.len() >= 0x96 && def.raw[0x95] > 0 {
            events.blood_marks.push(M3BloodMark {
                tick: ctx.tick,
                x: o.x,
                y: o.y,
                r: def.raw[0x92],
                g: def.raw[0x93],
                b: def.raw[0x94],
                intensity: def.raw[0x95],
            });
        }
    }
    if (rt_flags & 0x2) == 0
        && ctx.objects[obj_idx].height_above_mesh < 0x600
        && let Some(txst_tag) = def.tag.texture_stack
    {
        let _ = ctx.rng.draw(SITE_STAIN_MESH);
        let _ = ctx.rng.draw(SITE_STAIN_MESH);
        if let Some(events) = ctx.visual_events.as_deref_mut()
            && events.total_ground_stains < MAX_GROUND_STAINS
        {
            let o = &ctx.objects[obj_idx];
            events.ground_stains.push(M3GroundStain {
                tick: ctx.tick,
                x: o.x,
                y: o.y,
                txst_tag,
            });
            events.total_ground_stains += 1;
        }
    }

    let damage_prgr_override = if (rt_flags & 0x2) == 0 && !ctx.monsters.is_empty() {
        crate::combat::apply_projectile_detonation_damage_ctx(
            ctx,
            proj_idx,
            opts.hit_monster,
            opts.hit_object,
        )
    } else {
        None
    };

    let det_group = match damage_prgr_override {
        Some((pg, _)) => pg,
        None => def.tag.detonation_group,
    };

    if let Some(det_group) = det_group {
        let mut speed = i32::from(passed_speed);
        if (rt_flags & 0x2) == 0 {
            speed = speed.max(i32::from(def.i16_at(0x30)));
        }
        let mut prgr_flags = 0u32;
        if (rt_flags & 0x2) != 0 {
            prgr_flags |= 0x10;
        }
        if (rt_flags & 0x4) != 0 {
            prgr_flags |= 0x4;
        }
        let origin = if let Some((_, hit_obj_idx)) = damage_prgr_override {
            let ho = &ctx.objects[hit_obj_idx];
            [
                ho.x,
                ho.y,
                ho.z + ((i32::from(ho.min_z) + i32::from(ho.max_z)) >> 1),
            ]
        } else if let Some(orig) = opts.passed_origin {
            orig
        } else {
            let o = &ctx.objects[obj_idx];
            [
                o.x,
                o.y,
                o.z + ((i32::from(o.min_z) + i32::from(o.max_z)) >> 1),
            ]
        };
        let owner_monster = ctx.projectiles[proj_idx].owner_monster;
        let owner_object =
            owner_monster.and_then(|mi| ctx.monsters.get(mi).map(|m| m.object_index));
        let visual_owner = ctx.projectiles[proj_idx].visual_owner.or_else(|| {
            owner_monster
                .and_then(|mi| ctx.monsters.get(mi))
                .map(|m| (m.team, m.unit_tag))
        });
        let params = ProjectileGroupParams {
            flags: prgr_flags,
            origin,
            speed,
            vel: [0, 0, 0],
            owner_monster,
            owner_object,
            visual_owner,
        };
        spawn_projectile_group_depth(ctx, det_group, obj_idx, params, depth + 1);
    }

    if (ctx.data.mesh_flags & 0x0100_0000) != 0
        && (def.tag.flags & 0x1000_0000) != 0
        && let Some(fire) = ctx.fire.as_deref_mut()
    {
        let owner_team = ctx.projectiles[proj_idx].owner_team;
        let owner_monster = ctx.projectiles[proj_idx].owner_monster;
        let owner_id = owner_monster
            .and_then(|mi| ctx.monsters.get(mi).map(|m| m.identifier))
            .unwrap_or(-1);
        let cx = ctx.objects[obj_idx].x >> 9;
        let cy = ctx.objects[obj_idx].y >> 9;
        crate::fire::try_to_start_fire_with_grid(
            ctx.data,
            ctx.rng,
            fire,
            ctx.objects,
            ctx.monsters,
            ctx.datum_ids.as_deref().map(|d| &d.object_grid),
            crate::fire::FireOwner {
                team: owner_team,
                monster: owner_monster,
                id: owner_id,
            },
            [cx, cy],
        );
    }

    if (def.tag.flags & 0x0800_0000) != 0
        && let Some(mi) = ctx.projectiles[proj_idx].owner_monster
        && let Some(m) = ctx.monsters.get_mut(mi)
    {
        m.flags &= !(crate::monsters::MONS_FLAG_INACTIVE | 0x0200_0000);
        if let Some(o) = ctx.objects.get_mut(m.object_index) {
            o.flags &= !crate::physics::OBJ_FLAG_INACTIVE;
        }
    }

    if opts.keep {
        ctx.projectiles[proj_idx].flags &= !0x1;
    } else {
        ctx.projectiles[proj_idx].alive = false;
        free_projectile_object(ctx.datum_ids.as_deref_mut(), ctx.objects, obj_idx);
    }
}

pub fn detonate_projectile(
    data: &M3Data,
    rng: &mut M3Rng,
    objects: &mut Vec<M3Object>,
    projectiles: &mut Vec<M3Projectile>,
    proj_idx: usize,
    passed_speed: i16,
    keep: bool,
) {
    let mut dummy_stats = HashMap::new();
    let mut ctx = M3SimCtx::minimal(
        0,
        data,
        rng,
        objects,
        &mut [],
        projectiles,
        &mut dummy_stats,
    );
    detonate_projectile_ctx(
        &mut ctx,
        proj_idx,
        passed_speed,
        DetonationOpts {
            keep,
            ..DetonationOpts::default()
        },
    );
}
