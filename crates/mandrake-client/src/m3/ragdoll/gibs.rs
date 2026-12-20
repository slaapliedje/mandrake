use mandrake_common::FourCC;
use mandrake_m3_sim::M3ProjectileSnapshot;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{M3MeshTag, M3ProjectileTag};
use mandrake_tag::mesh::MeshTag;
use mandrake_tag::projectile::ProjectileGroupDefinition;
use mandrake_view::m3::{
    DetachedProp, m3_model_matrix_ypr, ragdoll_visual_hash, ragdoll_visual_unit_f32,
};

use super::super::map::tag_data;
use super::super::skmd::{M3_INTERP_TELEPORT_FIXED, ProjectileTransform, m3_fixed_to_world};
use super::*;

impl M3RagdollManager {
    pub(super) fn process_pending_explosions(
        &mut self,
        archive: &TagArchive,
        mesh: &MeshTag,
        current_tick: u32,
    ) {
        if self.pending_explosions.is_empty() {
            return;
        }
        let mut ready = Vec::new();
        let mut later = Vec::new();
        for ev in self.pending_explosions.drain(..) {
            if ev.tick <= current_tick {
                ready.push(ev);
            } else {
                later.push(ev);
            }
        }
        self.pending_explosions = later;

        let mut all_woken: Vec<CorpseId> = Vec::new();
        for ev in ready {
            let origin_world = m3_fixed_to_world(mesh, ev.origin[0], ev.origin[1], ev.origin[2]);
            let max_radius_world = (ev.max_radius as f32 / 512.0).max(0.0);
            if max_radius_world <= 1e-3 {
                continue;
            }
            let kb =
                ((i32::from(ev.velocity_scale.max(256)) * ev.strength) >> 12).clamp(32, 256) as f32;
            let blast_strength = (kb / 256.0) * 14.0;
            let can_gib = ev.strength >= EXPLOSION_GIB_MIN_STRENGTH;
            let guaranteed_gib_radius = max_radius_world * EXPLOSION_GIB_GUARANTEED_RADIUS_FRACTION;
            let chance_gib_radius = max_radius_world * EXPLOSION_GIB_CHANCE_RADIUS_FRACTION;

            for vp in &mut self.visual_props {
                vp.prop.apply_blast_impulse(
                    origin_world,
                    max_radius_world,
                    blast_strength * 1.15,
                    ev.tick,
                    vp.id as u32,
                );
            }
            for (&(obj_idx, _), track) in &mut self.sim_gib_tracks {
                if let Some(tumbler) = track.tumbler.as_mut() {
                    tumbler.apply_blast_impulse(
                        origin_world,
                        max_radius_world,
                        blast_strength * 1.15,
                        ev.tick,
                        obj_idx as u32,
                    );
                }
            }

            struct BlastCandidate {
                key: RagdollKey,
                monster_tag: FourCC,
                unit_tag: Option<FourCC>,
                team_colors: Option<([u8; 3], [u8; 3])>,
                object_index: usize,
                death_tick: u32,
                root_world: [f32; 3],
                dist: f32,
            }
            let candidate_keys: Vec<BlastCandidate> = self
                .entries
                .iter()
                .filter_map(|(&key, entry)| {
                    let RagdollPhase::Simulating { instance } = &entry.phase else {
                        return None;
                    };
                    let root_world = instance.root_pos_world();
                    let dx = root_world[0] - origin_world[0];
                    let dy = root_world[1] - origin_world[1];
                    let dz = root_world[2] - origin_world[2];
                    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                    (dist < max_radius_world).then_some(BlastCandidate {
                        key,
                        monster_tag: entry.monster_tag,
                        unit_tag: entry.unit_tag,
                        team_colors: entry.team_colors,
                        object_index: entry.object_index,
                        death_tick: entry.death_tick,
                        root_world,
                        dist,
                    })
                })
                .collect();

            for candidate in candidate_keys {
                let BlastCandidate {
                    key,
                    monster_tag,
                    unit_tag,
                    team_colors,
                    object_index: obj_idx,
                    death_tick,
                    root_world,
                    dist,
                } = candidate;
                // Skip visual gibbing and double-impulsing on the same blast that just killed the unit
                // so intact DEATH_EXPLODE ragdolls stay whole and fly through the air.
                if ev.tick <= death_tick.saturating_add(EXPLOSION_SAME_DEATH_GRACE_TICKS) {
                    continue;
                }
                let should_gib = can_gib
                    && (dist < guaranteed_gib_radius
                        || (dist < chance_gib_radius
                            && ragdoll_visual_unit_f32(
                                obj_idx as u64,
                                u64::from(ev.tick),
                                0x61b0_c0de,
                            ) < EXPLOSION_GIB_MID_RING_CHANCE));
                let mut gibbed = false;
                if should_gib {
                    self.ensure_gib_profile(archive, monster_tag);
                    if let Some(profile) = self
                        .gib_profile_cache
                        .get(&monster_tag)
                        .and_then(Option::as_ref)
                        .cloned()
                    {
                        if let Some(entry) = self.entries.get_mut(&key) {
                            let woken = self.corpse_grid.remove(entry.corpse_id);
                            all_woken.extend(woken);
                            entry.phase = RagdollPhase::VisuallyGibbed;
                        }
                        self.spawn_visual_gib_burst(
                            mesh,
                            origin_world,
                            root_world,
                            max_radius_world,
                            blast_strength,
                            obj_idx,
                            ev.tick,
                            unit_tag,
                            team_colors,
                            &profile,
                        );
                        gibbed = true;
                    }
                }
                if !gibbed
                    && let Some(entry) = self.entries.get_mut(&key)
                    && let RagdollPhase::Simulating { instance } = &mut entry.phase
                    && let Some(woken) = instance.apply_blast_impulse(
                        origin_world,
                        max_radius_world,
                        blast_strength,
                        ev.tick,
                        obj_idx as u32,
                        &mut self.corpse_grid,
                        entry.corpse_id,
                    )
                {
                    all_woken.extend(woken);
                }
            }
        }
        if !all_woken.is_empty() {
            self.wake_corpse_ids(all_woken);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_visual_gib_burst(
        &mut self,
        mesh: &MeshTag,
        origin_world: [f32; 3],
        corpse_world: [f32; 3],
        max_radius_world: f32,
        blast_strength: f32,
        object_index: usize,
        explosion_tick: u32,
        unit_tag: Option<FourCC>,
        team_colors: Option<([u8; 3], [u8; 3])>,
        profile: &CachedGibProfile,
    ) {
        let obj_u64 = object_index as u64;
        let tick_u64 = u64::from(explosion_tick);

        let radial = [
            corpse_world[0] - origin_world[0],
            (corpse_world[1] - origin_world[1]).max(0.0),
            corpse_world[2] - origin_world[2],
        ];
        let radial_len =
            (radial[0] * radial[0] + radial[1] * radial[1] + radial[2] * radial[2]).sqrt();
        let radial_dir = if radial_len > 1e-4 {
            [
                radial[0] / radial_len,
                radial[1] / radial_len,
                radial[2] / radial_len,
            ]
        } else {
            [0.0, 1.0, 0.0]
        };
        let falloff = (1.0 - radial_len / max_radius_world.max(0.1)).clamp(0.35, 1.0);

        let mut spawned_gibs = 0usize;
        let mut salt = 1u64;
        for part in &profile.parts {
            if spawned_gibs >= MAX_GIBS_PER_CORPSE {
                break;
            }
            let extra = if part.count_delta > 0 {
                (ragdoll_visual_hash(obj_u64, tick_u64, salt) % (u64::from(part.count_delta) + 1))
                    as usize
            } else {
                0
            };
            salt += 1;
            let count =
                (usize::from(part.count_min) + extra).min(MAX_GIBS_PER_CORPSE - spawned_gibs);
            for _ in 0..count {
                let u_ang = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt);
                let u_spd = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt + 1);
                let u_up = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt + 2);
                let u_off = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt + 3);
                salt += 4;

                let theta = u_ang * std::f32::consts::TAU;
                let spread = 0.50 + 0.50 * u_off;
                let dir_x = radial_dir[0] * 0.60 + theta.cos() * spread;
                let dir_z = radial_dir[2] * 0.60 + theta.sin() * spread;
                let horiz_len = (dir_x * dir_x + dir_z * dir_z).sqrt().max(1e-4);
                let base_speed = (part.speed_min * 0.70 + part.speed_delta * 0.60 * u_spd)
                    .max(blast_strength * 0.42 * falloff)
                    .max(2.6);
                let speed = base_speed.clamp(2.6, 7.6);
                let pos = [
                    corpse_world[0] + theta.cos() * 0.20 * u_off,
                    corpse_world[1] + 0.25 + 0.35 * u_up,
                    corpse_world[2] + theta.sin() * 0.20 * u_off,
                ];
                let vel = [
                    (dir_x / horiz_len) * speed,
                    (0.50 + 0.45 * u_up) * speed.min(6.2),
                    (dir_z / horiz_len) * speed,
                ];
                let spin =
                    |s: u64| (ragdoll_visual_unit_f32(obj_u64, tick_u64, s) * 2.0 - 1.0) * 14.0;
                let rot_yaw = theta;
                let rot = [0.0, (rot_yaw * 0.5).sin(), 0.0, (rot_yaw * 0.5).cos()];
                let ang_vel = [spin(salt), spin(salt + 1), spin(salt + 2)];
                salt += 3;

                let prop = DetachedProp::spawn(pos, vel, rot, ang_vel, 0.08, 1.0);
                self.push_visual_prop(VisualPropSpawn {
                    skmd_id: part.skmd_tag,
                    req_part: -1,
                    unit_tag,
                    team_colors,
                    prop,
                    contrail_lpgr: part.contrail_lpgr,
                    blood_mark: part.blood_mark,
                    stain_txst: part.stain_txst,
                });
                spawned_gibs += 1;
            }
        }

        for (li, &lpgr_tag) in profile.burst_lpgrs.iter().enumerate() {
            let h = ragdoll_visual_hash(obj_u64, tick_u64, 0x1000 + li as u64);
            self.pending_lpgrs.push(PendingVisualLpgr {
                world_pos: [corpse_world[0], corpse_world[1] + 0.25, corpse_world[2]],
                facing: (h & 0xffff) as u16,
                lpgr_tag,
                unit_tag,
                team_colors,
                seed: (h >> 32) as u32,
            });
        }

        let center_fixed = lpgr_world_to_fixed(mesh, corpse_world);
        if !profile.blood_marks.is_empty() {
            for i in 0..3usize {
                let mark = profile.blood_marks[i % profile.blood_marks.len()];
                let ox = ((ragdoll_visual_unit_f32(obj_u64, tick_u64, 0x2000 + i as u64 * 2) * 2.0
                    - 1.0)
                    * 280.0) as i32;
                let oy = ((ragdoll_visual_unit_f32(obj_u64, tick_u64, 0x2001 + i as u64 * 2) * 2.0
                    - 1.0)
                    * 280.0) as i32;
                self.pending_blood_marks.push(M3BloodMark {
                    tick: explosion_tick,
                    x: center_fixed[0].saturating_add(ox),
                    y: center_fixed[1].saturating_add(oy),
                    r: mark[0],
                    g: mark[1],
                    b: mark[2],
                    intensity: mark[3],
                });
            }
        }
        for (si, &txst_tag) in profile.stain_txsts.iter().take(2).enumerate() {
            let ox = ((ragdoll_visual_unit_f32(obj_u64, tick_u64, 0x3000 + si as u64 * 2) * 2.0
                - 1.0)
                * 220.0) as i32;
            let oy = ((ragdoll_visual_unit_f32(obj_u64, tick_u64, 0x3001 + si as u64 * 2) * 2.0
                - 1.0)
                * 220.0) as i32;
            self.pending_ground_stains.push(M3GroundStain {
                tick: explosion_tick,
                x: center_fixed[0].saturating_add(ox),
                y: center_fixed[1].saturating_add(oy),
                txst_tag,
            });
        }
    }

    pub(super) fn launch_sim_gib_tumblers(
        &mut self,
        archive: &TagArchive,
        mesh: &MeshTag,
        source: RagdollSimSource<'_>,
        frame: u64,
    ) {
        if self.recent_gib_deaths.is_empty() {
            return;
        }
        let tick = source.tick();
        for gd in &mut self.recent_gib_deaths {
            if gd.unit_pos_world.is_none() {
                let pos_facing = match source {
                    RagdollSimSource::Snapshot {
                        snapshot,
                        prev_snapshot,
                        ..
                    } => snapshot
                        .monsters
                        .get(gd.monster_index)
                        .filter(|m| m.object_index == gd.object_index || !m.alive)
                        .or_else(|| prev_snapshot.and_then(|ps| ps.monsters.get(gd.monster_index)))
                        .map(|m| (m.x, m.y, m.z, m.facing)),
                    RagdollSimSource::LiveSim(sim) => sim
                        .monsters
                        .get(gd.monster_index)
                        .filter(|m| m.object_index == gd.object_index || !m.alive)
                        .map(|m| {
                            let o = &sim.objects[m.object_index];
                            (o.x, o.y, o.z, o.facing)
                        }),
                };
                if let Some((x, y, z, facing)) = pos_facing {
                    let yaw = (f32::from(facing) / 65536.0) * std::f32::consts::TAU;
                    gd.unit_pos_world = Some(m3_fixed_to_world(mesh, x, y, z));
                    gd.unit_facing_dir_world = [-yaw.cos(), 0.0, yaw.sin()];
                }
            }
        }

        let mut monster_tags = std::mem::take(&mut self.scratch_gib_monster_tags);
        monster_tags.clear();
        monster_tags.extend(self.recent_gib_deaths.iter().map(|g| g.monster_tag));
        for &mt in &monster_tags {
            self.ensure_gib_profile(archive, mt);
        }
        monster_tags.clear();
        self.scratch_gib_monster_tags = monster_tags;

        let terrain = M3TerrainQuery::new(mesh);
        let mut try_launch = |key: RagdollKey,
                              proj_tag: FourCC,
                              x: i32,
                              y: i32,
                              z: i32,
                              vx: i16,
                              vy: i16,
                              vz: i16,
                              facing: u16,
                              scale_raw: i16| {
            if self.entries.contains_key(&key)
                || self.seen_sim_projectiles.contains(&key)
                || self.sim_gib_tracks.contains_key(&key)
            {
                return;
            }
            let pos = m3_fixed_to_world(mesh, x, y, z);
            let matched = self.recent_gib_deaths.iter().find(|gd| {
                if tick.saturating_sub(gd.tick) > 2 {
                    return false;
                }
                let is_monster_gib = self
                    .gib_profile_cache
                    .get(&gd.monster_tag)
                    .and_then(Option::as_ref)
                    .is_some_and(|prof| prof.proj_tags.contains(&proj_tag));
                if !is_monster_gib {
                    return false;
                }
                let center = gd.unit_pos_world.unwrap_or_else(|| {
                    m3_fixed_to_world(
                        mesh,
                        gd.impact_origin[0],
                        gd.impact_origin[1],
                        gd.impact_origin[2],
                    )
                });
                let dx = pos[0] - center[0];
                let dz = pos[2] - center[2];
                dx * dx + dz * dz <= 2.56
            });
            let Some(&gd) = matched else {
                return;
            };

            let impact_world = m3_fixed_to_world(
                mesh,
                gd.impact_origin[0],
                gd.impact_origin[1],
                gd.impact_origin[2],
            );
            let center_world = gd.unit_pos_world.unwrap_or(pos);
            let knock_raw = [
                center_world[0] - impact_world[0],
                0.0,
                center_world[2] - impact_world[2],
            ];
            let knock_len = (knock_raw[0] * knock_raw[0] + knock_raw[2] * knock_raw[2]).sqrt();
            let knock_dir = if knock_len > 1e-4 {
                [knock_raw[0] / knock_len, 0.0, knock_raw[2] / knock_len]
            } else if gd.from_behind {
                gd.unit_facing_dir_world
            } else {
                [
                    -gd.unit_facing_dir_world[0],
                    0.0,
                    -gd.unit_facing_dir_world[2],
                ]
            };

            let obj_u64 = gd.object_index as u64;
            let tick_u64 = u64::from(gd.tick);
            let salt = (key.0 as u64).wrapping_mul(17) ^ u64::from(key.1);
            let u_ang = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt ^ 0x101);
            let u_spd = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt ^ 0x202);
            let u_up = ragdoll_visual_unit_f32(obj_u64, tick_u64, salt ^ 0x303);
            let theta = u_ang * std::f32::consts::TAU;

            let raw_imp = (gd.impact_speed.clamp(0, 256) as f32) / 256.0;
            let dir_speed = if gd.is_explode {
                (raw_imp * 6.5).max(2.8)
            } else {
                (raw_imp * 5.2).max(2.2)
            };
            let radial_speed = if gd.is_explode {
                1.8 + 2.2 * u_spd
            } else {
                1.4 + 1.8 * u_spd
            };

            let sim_vx = -f32::from(vx) / 512.0 / SIM_TICK_SECONDS;
            let sim_vy = f32::from(vz) / 512.0 / SIM_TICK_SECONDS;
            let sim_vz = f32::from(vy) / 512.0 / SIM_TICK_SECONDS;

            let vel = [
                sim_vx * 0.35 + knock_dir[0] * dir_speed + theta.cos() * radial_speed,
                sim_vy.clamp(0.0, 4.5) * 0.4
                    + (2.0 + 2.0 * u_up + if gd.is_explode { 0.8 } else { 0.0 }),
                sim_vz * 0.35 + knock_dir[2] * dir_speed + theta.sin() * radial_speed,
            ];
            let spin =
                |s: u64| (ragdoll_visual_unit_f32(obj_u64, tick_u64, salt ^ s) * 2.0 - 1.0) * 14.0;
            let ang_vel = [spin(0x404), spin(0x505), spin(0x606)];
            let yaw = (f32::from(facing) / 65536.0) * std::f32::consts::TAU;
            let rot = [0.0, (yaw * 0.5).sin(), 0.0, (yaw * 0.5).cos()];
            let scale = if scale_raw > 0 {
                f32::from(scale_raw) / 256.0
            } else {
                1.0
            };
            let sample = terrain.sample(pos[0], pos[2]);
            let spawn_pos = [pos[0], pos[1].max(sample.ground_y + 0.14), pos[2]];
            let tumbler = DetachedProp::spawn(spawn_pos, vel, rot, ang_vel, 0.08, scale);
            self.sim_gib_tracks.insert(
                key,
                SimGibTrack {
                    prev_world_y: spawn_pos[1],
                    was_submerged: sample
                        .water_y
                        .is_some_and(|wy| wy > sample.ground_y && spawn_pos[1] <= wy),
                    smoothed_yaw: yaw,
                    smoothed_pitch: 0.0,
                    smoothed_roll: 0.0,
                    resting_time: 0.0,
                    tumbler: Some(tumbler),
                    settled: None,
                    last_seen_frame: frame,
                },
            );
        };

        match source {
            RagdollSimSource::Snapshot { snapshot, .. } => {
                for p in &snapshot.projectiles {
                    if p.skmd_tag.is_none() {
                        continue;
                    }
                    try_launch(
                        (p.object_index, p.object_generation),
                        p.proj_tag,
                        p.x,
                        p.y,
                        p.z,
                        p.vx,
                        p.vy,
                        p.vz,
                        p.facing,
                        p.scale,
                    );
                }
            }
            RagdollSimSource::LiveSim(sim) => {
                for_each_live_sim_projectile(sim, |_, object_index, proj_tag, _, _, vx, vy, vz| {
                    let obj = &sim.objects[object_index];
                    if obj.skmd_tag.is_none() {
                        return;
                    }
                    try_launch(
                        (object_index, obj.generation),
                        proj_tag,
                        obj.x,
                        obj.y,
                        obj.z,
                        vx,
                        vy,
                        vz,
                        obj.facing,
                        obj.scale,
                    );
                });
            }
        }
    }

    pub(in crate::m3) fn sim_gib_tumbler_pos(&self, key: RagdollKey) -> Option<[f32; 3]> {
        if self.sim_gib_tracks.is_empty() {
            return None;
        }
        self.sim_gib_tracks
            .get(&key)
            .and_then(|t| t.tumbler.as_ref())
            .map(|p| p.pos)
    }

    #[cfg(test)]
    pub(in crate::m3) fn resolve_sim_projectile_matrix(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        prev_p: Option<&M3ProjectileSnapshot>,
        cur_p: &M3ProjectileSnapshot,
        alpha: f32,
        scale: f32,
    ) -> ([f32; 3], Mat4Cols) {
        let base = interpolate_projectile_transform(&m3_mesh.mesh, prev_p, cur_p, alpha);
        if let Some(resolved) = self
            .resolve_sim_projectile_matrix_opt(archive, m3_mesh, prev_p, cur_p, &base, alpha, scale)
        {
            return resolved;
        }
        (
            base.pos,
            m3_model_matrix_ypr(base.pos, base.yaw, base.pitch, base.roll, scale),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn resolve_sim_projectile_matrix_opt(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        prev_p: Option<&M3ProjectileSnapshot>,
        cur_p: &M3ProjectileSnapshot,
        base: &ProjectileTransform,
        alpha: f32,
        scale: f32,
    ) -> Option<([f32; 3], Mat4Cols)> {
        let stationary = is_stationary_projectile(prev_p, cur_p);
        if stationary && self.sim_gib_tracks.is_empty() {
            return None;
        }

        let key: RagdollKey = (cur_p.object_index, cur_p.object_generation);
        if stationary {
            let track = self.sim_gib_tracks.get_mut(&key)?;
            if let Some(tumbler) = track.tumbler.as_ref() {
                return Some((tumbler.pos, scaled_tumbler_matrix(tumbler, scale)));
            }
            let scale_bits = scale.to_bits();
            if let Some(settled) = track.settled
                && settled.matches(cur_p, scale_bits)
            {
                track.last_seen_frame = self.frame_counter;
                return Some((settled.pos, settled.matrix));
            }
        } else if let Some(track) = self.sim_gib_tracks.get(&key)
            && let Some(tumbler) = track.tumbler.as_ref()
        {
            return Some((tumbler.pos, scaled_tumbler_matrix(tumbler, scale)));
        }

        let (xform, settled_clean) = self.smooth_sim_projectile_transform_with_base(
            archive, m3_mesh, prev_p, cur_p, base, alpha, stationary,
        );
        let matches_base = xform.pos == base.pos
            && xform.yaw == base.yaw
            && xform.pitch == base.pitch
            && xform.roll == base.roll;
        if settled_clean {
            if matches_base {
                self.sim_gib_tracks.remove(&key);
                return None;
            }
            let mat = m3_model_matrix_ypr(xform.pos, xform.yaw, xform.pitch, xform.roll, scale);
            if let Some(track) = self.sim_gib_tracks.get_mut(&key) {
                track.settled = Some(SettledSimGib {
                    x: cur_p.x,
                    y: cur_p.y,
                    z: cur_p.z,
                    facing: cur_p.facing,
                    scale_bits: scale.to_bits(),
                    pos: xform.pos,
                    matrix: mat,
                });
            }
            return Some((xform.pos, mat));
        }
        if matches_base {
            return None;
        }
        Some((
            xform.pos,
            m3_model_matrix_ypr(xform.pos, xform.yaw, xform.pitch, xform.roll, scale),
        ))
    }

    #[cfg(test)]
    pub(in crate::m3) fn smooth_sim_projectile_transform(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        prev_p: Option<&M3ProjectileSnapshot>,
        cur_p: &M3ProjectileSnapshot,
        alpha: f32,
    ) -> ProjectileTransform {
        let base = interpolate_projectile_transform(&m3_mesh.mesh, prev_p, cur_p, alpha);
        let stationary = is_stationary_projectile(prev_p, cur_p);
        self.smooth_sim_projectile_transform_with_base(
            archive, m3_mesh, prev_p, cur_p, &base, alpha, stationary,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn smooth_sim_projectile_transform_with_base(
        &mut self,
        archive: &TagArchive,
        m3_mesh: &M3MeshTag,
        prev_p: Option<&M3ProjectileSnapshot>,
        cur_p: &M3ProjectileSnapshot,
        base: &ProjectileTransform,
        alpha: f32,
        stationary: bool,
    ) -> (ProjectileTransform, bool) {
        let mesh = &m3_mesh.mesh;
        let a = alpha.clamp(0.0, 1.0);
        let mut pos = base.pos;

        if !stationary
            && a < 0.9999
            && let Some(pp) = prev_p
        {
            let dx = cur_p.x.saturating_sub(pp.x);
            let dy = cur_p.y.saturating_sub(pp.y);
            let dz = cur_p.z.saturating_sub(pp.z);
            if dx.abs() <= M3_INTERP_TELEPORT_FIXED
                && dy.abs() <= M3_INTERP_TELEPORT_FIXED
                && dz.abs() <= M3_INTERP_TELEPORT_FIXED
            {
                let p0 = m3_fixed_to_world(mesh, pp.x, pp.y, pp.z);
                let p1 = m3_fixed_to_world(mesh, cur_p.x, cur_p.y, cur_p.z);
                let v0 = [
                    -f32::from(pp.vx) / 512.0,
                    f32::from(pp.vz) / 512.0,
                    f32::from(pp.vy) / 512.0,
                ];
                let v1 = [
                    -f32::from(cur_p.vx) / 512.0,
                    f32::from(cur_p.vz) / 512.0,
                    f32::from(cur_p.vy) / 512.0,
                ];
                let t2 = a * a;
                let t3 = t2 * a;
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + a;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                for axis in 0..3 {
                    pos[axis] = h00 * p0[axis] + h10 * v0[axis] + h01 * p1[axis] + h11 * v1[axis];
                }
            }
        }

        let terrain = M3TerrainQuery::new(mesh);
        let (ground_y, water_y_opt) = terrain.sample_height_and_water(pos[0], pos[2]);
        if pos[1] < ground_y {
            pos[1] = ground_y;
        }

        let vel_sum =
            i32::from(cur_p.vx).abs() + i32::from(cur_p.vy).abs() + i32::from(cur_p.vz).abs();
        let is_resting =
            vel_sum <= SIM_GIB_REST_VEL_SUM && pos[1] <= ground_y + SIM_GIB_REST_HEIGHT_MARGIN;
        let is_submerged =
            water_y_opt.is_some_and(|water_y| water_y > ground_y && pos[1] <= water_y);

        let key: RagdollKey = (cur_p.object_index, cur_p.object_generation);
        let dt = self.last_frame_dt.max(0.0);
        let mut splash_ev: Option<WaterEntryEvent> = None;
        let mut settled_clean = false;

        let (yaw, pitch, roll) = if let Some(track) = self.sim_gib_tracks.get_mut(&key) {
            track.settled = None;
            if !track.was_submerged
                && is_submerged
                && let Some(water_y) = water_y_opt
            {
                let sim_down = -f32::from(cur_p.vz) / 512.0 / SIM_TICK_SECONDS;
                let frame_down = if dt > 1e-4 {
                    (track.prev_world_y - pos[1]) / dt
                } else {
                    0.0
                };
                let down_speed = sim_down.max(frame_down);
                if down_speed >= WATER_SPLASH_MIN_SPEED {
                    splash_ev = Some(WaterEntryEvent {
                        pos_world: [pos[0], water_y, pos[2]],
                        downward_speed: down_speed,
                    });
                }
            }
            track.was_submerged = is_submerged;
            track.prev_world_y = pos[1];
            track.last_seen_frame = self.frame_counter;

            if is_resting {
                track.resting_time += dt;
                let blend = 1.0 - (-SIM_GIB_ANGULAR_DAMP_RATE * dt).exp();
                track.smoothed_yaw =
                    lerp_angle_shortest(track.smoothed_yaw, base.yaw, blend * 0.25);
                track.smoothed_pitch = lerp_angle_shortest(track.smoothed_pitch, 0.0, blend);
                track.smoothed_roll = lerp_angle_shortest(track.smoothed_roll, 0.0, blend);
                if stationary
                    && track.smoothed_pitch.abs() < 1e-4
                    && track.smoothed_roll.abs() < 1e-4
                    && shortest_angle_diff(track.smoothed_yaw, base.yaw).abs() < 1e-4
                {
                    track.smoothed_yaw = base.yaw;
                    track.smoothed_pitch = 0.0;
                    track.smoothed_roll = 0.0;
                    settled_clean = true;
                }
            } else {
                track.resting_time = 0.0;
                track.smoothed_yaw = base.yaw;
                track.smoothed_pitch = base.pitch;
                track.smoothed_roll = base.roll;
            }
            (
                track.smoothed_yaw,
                track.smoothed_pitch,
                track.smoothed_roll,
            )
        } else {
            self.sim_gib_tracks.insert(
                key,
                SimGibTrack {
                    prev_world_y: pos[1],
                    was_submerged: is_submerged,
                    smoothed_yaw: base.yaw,
                    smoothed_pitch: base.pitch,
                    smoothed_roll: base.roll,
                    resting_time: 0.0,
                    tumbler: None,
                    settled: None,
                    last_seen_frame: self.frame_counter,
                },
            );
            (base.yaw, base.pitch, base.roll)
        };

        if let Some(w_ev) = splash_ev {
            self.emit_water_splash(archive, m3_mesh, w_ev);
        }

        (
            ProjectileTransform {
                pos,
                yaw,
                pitch,
                roll,
            },
            settled_clean,
        )
    }
}

pub(super) fn optional_fourcc_at(data: &[u8], off: usize) -> Option<FourCC> {
    let bytes: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    let raw = u32::from_be_bytes(bytes);
    if raw == 0 || raw == u32::MAX {
        None
    } else {
        Some(FourCC(bytes))
    }
}

pub(super) fn collect_prgr_gib_profile(
    archive: &TagArchive,
    prgr_id: FourCC,
    depth: usize,
    visited_prgrs: &mut HashSet<FourCC>,
    profile: &mut CachedGibProfile,
) {
    if depth > 2 || !visited_prgrs.insert(prgr_id) {
        return;
    }
    let Some(prgr_raw) = tag_data(archive, b"prgr", prgr_id) else {
        return;
    };
    let Ok(prgr) = ProjectileGroupDefinition::from_bytes(prgr_id, &prgr_raw) else {
        return;
    };

    if let Some(lg) = prgr.local_group
        && archive.find_tag_by_id(FourCC::new(*b"lpgr"), lg).is_some()
        && !profile.burst_lpgrs.contains(&lg)
    {
        profile.burst_lpgrs.push(lg);
    }

    for part in &prgr.parts {
        for pid in [part.projectile, part.projectile_18].into_iter().flatten() {
            if !profile.proj_tags.contains(&pid) {
                profile.proj_tags.push(pid);
            }
        }
        let Some(proj_id) = part.projectile else {
            continue;
        };
        let Some(proj_raw) = tag_data(archive, b"proj", proj_id) else {
            continue;
        };
        let Ok(proj) = M3ProjectileTag::from_bytes(proj_id, &proj_raw) else {
            continue;
        };
        let blood_mark =
            if (proj.flags & 0x8000) != 0 && proj_raw.len() >= 0x96 && proj_raw[0x95] > 0 {
                Some([
                    proj_raw[0x92],
                    proj_raw[0x93],
                    proj_raw[0x94],
                    proj_raw[0x95],
                ])
            } else {
                None
            };
        if let Some(mark) = blood_mark
            && !profile.blood_marks.contains(&mark)
        {
            profile.blood_marks.push(mark);
        }
        let stain_txst = proj
            .texture_stack
            .filter(|&id| archive.find_tag_by_id(FourCC::new(*b"txst"), id).is_some());
        if let Some(tx) = stain_txst
            && !profile.stain_txsts.contains(&tx)
        {
            profile.stain_txsts.push(tx);
        }
        let contrail_lpgr = proj
            .local_proj_group
            .filter(|&id| archive.find_tag_by_id(FourCC::new(*b"lpgr"), id).is_some());
        if let Some(skmd_tag) = proj.skmd_tag {
            if archive
                .find_tag_by_id(FourCC::new(*b"skmd"), skmd_tag)
                .is_some()
            {
                let (c_min, c_delta) = part.count();
                let raw_spd = i16::from_be_bytes([proj_raw[0x20], proj_raw[0x21]]).max(0) as f32;
                let raw_spd_d = i16::from_be_bytes([proj_raw[0x22], proj_raw[0x23]]).max(0) as f32;
                profile.parts.push(CachedGibPart {
                    skmd_tag,
                    count_min: c_min.clamp(1, 6) as u8,
                    count_delta: c_delta.clamp(0, 4) as u8,
                    speed_min: (raw_spd / 512.0 * 30.0).clamp(2.5, 9.0),
                    speed_delta: (raw_spd_d / 512.0 * 30.0).clamp(0.5, 4.0),
                    contrail_lpgr,
                    blood_mark,
                    stain_txst,
                });
            }
        } else {
            if let Some(lg) = contrail_lpgr
                && !profile.burst_lpgrs.contains(&lg)
            {
                profile.burst_lpgrs.push(lg);
            }
            if let Some(det_pg) = proj.detonation_group {
                collect_prgr_gib_profile(archive, det_pg, depth + 1, visited_prgrs, profile);
            }
            if let Some(sec_pg) = proj.secondary_group {
                collect_prgr_gib_profile(archive, sec_pg, depth + 1, visited_prgrs, profile);
            }
            if let Some(sec_p) = proj.secondary_projectile
                && !profile.proj_tags.contains(&sec_p)
            {
                profile.proj_tags.push(sec_p);
            }
        }
    }
}

pub(super) fn parse_monster_gib_profile(
    archive: &TagArchive,
    monster_tag: FourCC,
) -> Option<CachedGibProfile> {
    let mons_raw = tag_data(archive, b"mons", monster_tag)?;
    let prgr_id = optional_fourcc_at(&mons_raw, 0x194)?;
    let mut visited = HashSet::new();
    let mut profile = CachedGibProfile {
        proj_tags: Vec::new(),
        burst_lpgrs: Vec::new(),
        blood_marks: Vec::new(),
        stain_txsts: Vec::new(),
        parts: Vec::new(),
    };
    collect_prgr_gib_profile(archive, prgr_id, 0, &mut visited, &mut profile);
    if profile.parts.is_empty() && profile.burst_lpgrs.is_empty() && profile.blood_marks.is_empty()
    {
        return None;
    }
    Some(profile)
}

pub(super) fn resolve_prgr_splash_lpgr(archive: &TagArchive, prgr_id: FourCC) -> Option<FourCC> {
    let raw = tag_data(archive, b"prgr", prgr_id)?;
    let prgr = ProjectileGroupDefinition::from_bytes(prgr_id, &raw).ok()?;
    if let Some(lg) = prgr.local_group
        && archive.find_tag_by_id(FourCC::new(*b"lpgr"), lg).is_some()
    {
        return Some(lg);
    }
    for part in &prgr.parts {
        let Some(proj_id) = part.projectile else {
            continue;
        };
        let Some(proj_raw) = tag_data(archive, b"proj", proj_id) else {
            continue;
        };
        let Ok(proj) = M3ProjectileTag::from_bytes(proj_id, &proj_raw) else {
            continue;
        };
        if let Some(lg) = proj.local_proj_group
            && archive.find_tag_by_id(FourCC::new(*b"lpgr"), lg).is_some()
        {
            return Some(lg);
        }
        if let Some(det_pg) = proj.detonation_group
            && let Some(det_raw) = tag_data(archive, b"prgr", det_pg)
            && let Ok(det) = ProjectileGroupDefinition::from_bytes(det_pg, &det_raw)
            && let Some(lg) = det.local_group
            && archive.find_tag_by_id(FourCC::new(*b"lpgr"), lg).is_some()
        {
            return Some(lg);
        }
    }
    None
}

#[inline]
pub(super) fn is_stationary_projectile(
    prev_p: Option<&M3ProjectileSnapshot>,
    cur_p: &M3ProjectileSnapshot,
) -> bool {
    cur_p.vx == 0
        && cur_p.vy == 0
        && cur_p.vz == 0
        && prev_p.is_none_or(|pp| {
            pp.x == cur_p.x
                && pp.y == cur_p.y
                && pp.z == cur_p.z
                && pp.vx == 0
                && pp.vy == 0
                && pp.vz == 0
                && pp.facing == cur_p.facing
                && pp.pitch == cur_p.pitch
                && pp.roll == cur_p.roll
        })
}

pub(super) fn scaled_tumbler_matrix(tumbler: &DetachedProp, scale: f32) -> Mat4Cols {
    let mut m = tumbler.world_matrix();
    if tumbler.scale > 1e-4 && (scale - tumbler.scale).abs() > 1e-4 {
        let factor = scale / tumbler.scale;
        for col in m.iter_mut().take(3) {
            for entry in col.iter_mut().take(3) {
                *entry *= factor;
            }
        }
    }
    m
}

pub(super) fn shortest_angle_diff(from: f32, to: f32) -> f32 {
    let mut delta = (to - from).rem_euclid(std::f32::consts::TAU);
    if delta > std::f32::consts::PI {
        delta -= std::f32::consts::TAU;
    }
    delta
}

pub(super) fn lerp_angle_shortest(from: f32, to: f32, t: f32) -> f32 {
    from + shortest_angle_diff(from, to) * t.clamp(0.0, 1.0)
}

pub(super) fn rebase_ragdoll_bones_to_matrix(
    instance: &RagdollInstance,
    rig: &RagdollRig,
    target_matrix: Mat4Cols,
) -> Vec<Mat4Cols> {
    let translation = [
        target_matrix[3][0],
        target_matrix[3][1],
        target_matrix[3][2],
    ];
    let c0 = [
        target_matrix[0][0],
        target_matrix[0][1],
        target_matrix[0][2],
    ];
    let c1 = [
        target_matrix[1][0],
        target_matrix[1][1],
        target_matrix[1][2],
    ];
    let c2 = [
        target_matrix[2][0],
        target_matrix[2][1],
        target_matrix[2][2],
    ];
    let scale_raw = (c0[0] * c0[0] + c0[1] * c0[1] + c0[2] * c0[2]).sqrt();
    let inv_scale = if scale_raw.is_finite() && scale_raw > 1e-6 {
        1.0 / scale_raw
    } else {
        1.0
    };
    let u0 = [c0[0] * inv_scale, c0[1] * inv_scale, c0[2] * inv_scale];
    let u1 = [c1[0] * inv_scale, c1[1] * inv_scale, c1[2] * inv_scale];
    let u2 = [c2[0] * inv_scale, c2[1] * inv_scale, c2[2] * inv_scale];
    let q_target = quat_from_basis(u0, u1, u2);
    let q_inv = [-q_target[0], -q_target[1], -q_target[2], q_target[3]];

    let mut out = Vec::with_capacity(rig.bone_count);
    for b in 0..rig.bone_count {
        let Some((world_pos, world_rot)) = instance.bone_world_transform(rig, b) else {
            out.push([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ]);
            continue;
        };
        let d = [
            world_pos[0] - translation[0],
            world_pos[1] - translation[1],
            world_pos[2] - translation[2],
        ];
        let local_pos = [
            (u0[0] * d[0] + u0[1] * d[1] + u0[2] * d[2]) * inv_scale,
            (u1[0] * d[0] + u1[1] * d[1] + u1[2] * d[2]) * inv_scale,
            (u2[0] * d[0] + u2[1] * d[1] + u2[2] * d[2]) * inv_scale,
        ];
        let local_rot = quat_normalize(quat_mul(q_inv, world_rot));
        out.push(bone_yup_to_zup(local_pos, local_rot, rig.part_scale));
    }
    out
}

pub(super) fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

pub(super) fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len_sq > 1e-12 {
        let inv = 1.0 / len_sq.sqrt();
        [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

pub(super) fn quat_from_basis(c0: [f32; 3], c1: [f32; 3], c2: [f32; 3]) -> [f32; 4] {
    let m00 = c0[0];
    let m10 = c0[1];
    let m20 = c0[2];
    let m01 = c1[0];
    let m11 = c1[1];
    let m21 = c1[2];
    let m02 = c2[0];
    let m12 = c2[1];
    let m22 = c2[2];
    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    };
    quat_normalize(q)
}
