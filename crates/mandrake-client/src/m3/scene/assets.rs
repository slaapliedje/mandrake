use mandrake_common::FourCC;
use mandrake_m3_render::M3ModelUniforms;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{LoliTag, M3ProjectileTag, M3UnitTag, SkmdTag};
use mandrake_view::m3::{M3LocalLightParams, SkanPoseBlend, m3_bone_matrix_yup, m3_mat4_mul};

use super::super::effects::{
    DynamicBoneEffect, DynamicEffectOwner, mons_ambient_lpgr_tag, walk_lpgr_chain,
};
use super::super::map::{SkmdCacheKey, tag_data};
use super::super::ragdoll::M3RagdollManager;
use super::super::skmd::{
    BoneEffectTag, POSE_SUBFRAME_STEPS, SkmdPoseKey, load_skmd_gpu_cached, quantize_pose_frame,
};
use super::*;

impl M3GpuScene {
    pub(in crate::m3) fn unit_team_colors(
        &mut self,
        archive: &TagArchive,
        unit_tag: FourCC,
    ) -> (Option<[u8; 3]>, Option<[u8; 3]>) {
        *self.unit_colors.entry(unit_tag).or_insert_with(|| {
            tag_data(archive, b"unit", unit_tag)
                .and_then(|raw| M3UnitTag::from_bytes(&raw).ok())
                .map_or((None, None), |u| (u.primary_color, u.secondary_color))
        })
    }

    pub(in crate::m3) fn resolve_unit_team_colors(
        &mut self,
        archive: &TagArchive,
        unit_tag: Option<FourCC>,
        team_colors: Option<([u8; 3], [u8; 3])>,
    ) -> (Option<[u8; 3]>, Option<[u8; 3]>) {
        if let Some((primary, secondary)) = team_colors {
            return (Some(primary), Some(secondary));
        }
        unit_tag.map_or((None, None), |ut| self.unit_team_colors(archive, ut))
    }

    pub(in crate::m3) fn resolve_mons_ambient_lpgr(
        &mut self,
        archive: &TagArchive,
        mons_tag: FourCC,
    ) -> Option<FourCC> {
        *self
            .mons_ambient_lpgr
            .entry(mons_tag)
            .or_insert_with(|| mons_ambient_lpgr_tag(archive, mons_tag))
    }

    pub(in crate::m3) fn resolve_proj_contrail_lpgr(
        &mut self,
        archive: &TagArchive,
        proj_tag: FourCC,
    ) -> Option<FourCC> {
        *self.proj_contrail_lpgr.entry(proj_tag).or_insert_with(|| {
            let raw = tag_data(archive, b"proj", proj_tag)?;
            let def = M3ProjectileTag::from_bytes(proj_tag, &raw).ok()?;
            let lpgr_id = def.local_proj_group?;
            archive
                .find_tag_by_id(FourCC::new(*b"lpgr"), lpgr_id)
                .map(|_| lpgr_id)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn ensure_skmd(
        &mut self,
        archive: &TagArchive,
        skmd_id: FourCC,
        preferred_state: &str,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<usize> {
        let (pcol, scol) = self.txst_bind_group_cache.canonical_colors(
            archive,
            skmd_id,
            primary_color,
            secondary_color,
        );
        let key = (skmd_id, pcol, scol);
        if let Some(&cached) = self.skmd_indices.get(&key) {
            return cached;
        }
        let loaded = load_skmd_gpu_cached(
            archive,
            skmd_id,
            preferred_state,
            pcol,
            scol,
            device,
            queue,
            &self.m3_model_renderer,
            &mut self.txst_bind_group_cache,
        )
        .map(|gpu| {
            let idx = self.skmd_cache.len();
            self.skmd_cache.push(gpu);
            idx
        });
        self.skmd_indices.insert(key, loaded);
        loaded
    }

    pub(super) fn prewarm_lpgr_chain(&mut self, archive: &TagArchive, lpgr_id: FourCC) {
        let chain = std::sync::Arc::clone(
            self.lpgr_cache
                .entry(lpgr_id)
                .or_insert_with(|| std::sync::Arc::new(walk_lpgr_chain(archive, lpgr_id))),
        );
        for desc in &chain.sprites {
            self.dynamic_effects.ensure_spri(archive, desc.sprite_tag);
        }
        for light in &chain.lights {
            self.resolve_loli_light(archive, light.loli_tag);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prewarm_skmd_recursive(
        &mut self,
        archive: &TagArchive,
        skmd_id: FourCC,
        preferred_state: &str,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
        depth: usize,
        visited: &mut std::collections::HashSet<SkmdCacheKey>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        if depth >= 4 {
            return;
        }
        let (pcol, scol) = self.txst_bind_group_cache.canonical_colors(
            archive,
            skmd_id,
            primary_color,
            secondary_color,
        );
        if !visited.insert((skmd_id, pcol, scol)) {
            return;
        }
        let Some(skmd_idx) =
            self.ensure_skmd(archive, skmd_id, preferred_state, pcol, scol, device, queue)
        else {
            return;
        };
        let mut child_skmds: Vec<FourCC> = Vec::new();
        let mut child_lpgrs: Vec<FourCC> = Vec::new();
        let mut child_lolis: Vec<FourCC> = Vec::new();
        let part_count = self
            .skmd_cache
            .get(skmd_idx)
            .map_or(0, |cached| cached.parts.len());
        if let Some(cached) = self.skmd_cache.get(skmd_idx) {
            for att in &cached.attachments {
                match att.tag {
                    BoneEffectTag::Lpgr(id) => child_lpgrs.push(id),
                    BoneEffectTag::Loli(id) => child_lolis.push(id),
                }
            }
            for part in &cached.parts {
                for &(_, child_id) in &part.skmd_attachments {
                    child_skmds.push(child_id);
                }
                for &(_, eff_tag) in &part.lpgr_attachments {
                    match eff_tag {
                        BoneEffectTag::Lpgr(id) => child_lpgrs.push(id),
                        BoneEffectTag::Loli(id) => child_lolis.push(id),
                    }
                }
            }
        }
        for part_idx in 0..part_count {
            self.ensure_part_bounds(skmd_idx, part_idx);
        }
        for lpgr_id in child_lpgrs {
            self.prewarm_lpgr_chain(archive, lpgr_id);
        }
        for loli_id in child_lolis {
            self.resolve_loli_light(archive, loli_id);
        }
        for child_id in child_skmds {
            self.prewarm_skmd_recursive(
                archive,
                child_id,
                "idle",
                pcol,
                scol,
                depth + 1,
                visited,
                device,
                queue,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prewarm_proj_assets(
        &mut self,
        archive: &TagArchive,
        sim: &mandrake_m3_sim::M3Sim,
        proj_id: FourCC,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
        depth: usize,
        visited_skmds: &mut std::collections::HashSet<SkmdCacheKey>,
        visited_projs: &mut std::collections::HashSet<SkmdCacheKey>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        if depth >= 4 || !visited_projs.insert((proj_id, primary_color, secondary_color)) {
            return;
        }
        let proj_tag = sim
            .data
            .proj_defs
            .get(&proj_id)
            .map(|p| p.tag.clone())
            .or_else(|| {
                tag_data(archive, b"proj", proj_id)
                    .and_then(|raw| M3ProjectileTag::from_bytes(proj_id, &raw).ok())
            });
        let Some(tag) = proj_tag else {
            return;
        };
        if let Some(skmd_id) = tag.skmd_tag {
            self.prewarm_skmd_recursive(
                archive,
                skmd_id,
                "",
                primary_color,
                secondary_color,
                0,
                visited_skmds,
                device,
                queue,
            );
        }
        if let Some(spri_id) = tag.contrail_or_sprite_tag {
            self.proj_sprites.ensure_spri(archive, spri_id);
        }
        if let Some(lpgr_id) = self.resolve_proj_contrail_lpgr(archive, proj_id) {
            self.prewarm_lpgr_chain(archive, lpgr_id);
        }
        if let Some(lpgr_id) = tag.local_proj_group {
            self.prewarm_lpgr_chain(archive, lpgr_id);
        }
        for prgr_id in [tag.detonation_group, tag.secondary_group]
            .into_iter()
            .flatten()
        {
            if let Some(prgr) = sim.data.prgr_defs.get(&prgr_id) {
                if let Some(lpgr_id) = prgr.local_group {
                    self.prewarm_lpgr_chain(archive, lpgr_id);
                }
                for part in &prgr.parts {
                    for child_proj in [part.projectile, part.projectile_18].into_iter().flatten() {
                        self.prewarm_proj_assets(
                            archive,
                            sim,
                            child_proj,
                            primary_color,
                            secondary_color,
                            depth + 1,
                            visited_skmds,
                            visited_projs,
                            device,
                            queue,
                        );
                    }
                }
            }
        }
        if let Some(sec_proj) = tag.secondary_projectile {
            self.prewarm_proj_assets(
                archive,
                sim,
                sec_proj,
                primary_color,
                secondary_color,
                depth + 1,
                visited_skmds,
                visited_projs,
                device,
                queue,
            );
        }
    }

    pub(in crate::m3) fn prewarm_sim_assets(
        &mut self,
        map: &M3Map,
        sim: &mandrake_m3_sim::M3Sim,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        let mut visited: std::collections::HashSet<SkmdCacheKey> = std::collections::HashSet::new();
        let mut visited_projs: std::collections::HashSet<SkmdCacheKey> =
            std::collections::HashSet::new();

        let mp_team_colors = sim.distinct_multiplayer_team_colors();
        for (&unit_id, unit) in &sim.data.unit_defs {
            let (pcol, scol) = self.unit_team_colors(&map.archive, unit_id);
            let mut color_variants =
                vec![(pcol.or(unit.primary_color), scol.or(unit.secondary_color))];
            if sim.unit_allows_team_color_override(unit_id) {
                for &(mp_p, mp_s) in &mp_team_colors {
                    let pair = (Some(mp_p), Some(mp_s));
                    if !color_variants.contains(&pair) {
                        color_variants.push(pair);
                    }
                }
            }
            if let Some(mons) = sim.data.monster_defs.get(&unit.monster_tag) {
                for &(cp, cs) in &color_variants {
                    if let Some(skmd_id) = mons.skmd_tag {
                        self.prewarm_skmd_recursive(
                            &map.archive,
                            skmd_id,
                            "idle",
                            cp,
                            cs,
                            0,
                            &mut visited,
                            device,
                            queue,
                        );
                    }
                    for proj_id in mons
                        .attacks
                        .iter()
                        .filter_map(|atk| atk.projectile)
                        .chain(mons.proj_ammo)
                    {
                        self.prewarm_proj_assets(
                            &map.archive,
                            sim,
                            proj_id,
                            cp,
                            cs,
                            0,
                            &mut visited,
                            &mut visited_projs,
                            device,
                            queue,
                        );
                    }
                }
            }
            if let Some(lpgr_id) = self.resolve_mons_ambient_lpgr(&map.archive, unit.monster_tag) {
                self.prewarm_lpgr_chain(&map.archive, lpgr_id);
            }
        }

        for (&mons_id, mons) in &sim.data.monster_defs {
            if let Some(skmd_id) = mons.skmd_tag {
                self.prewarm_skmd_recursive(
                    &map.archive,
                    skmd_id,
                    "idle",
                    None,
                    None,
                    0,
                    &mut visited,
                    device,
                    queue,
                );
            }
            for proj_id in mons
                .attacks
                .iter()
                .filter_map(|atk| atk.projectile)
                .chain(mons.proj_ammo)
            {
                self.prewarm_proj_assets(
                    &map.archive,
                    sim,
                    proj_id,
                    None,
                    None,
                    0,
                    &mut visited,
                    &mut visited_projs,
                    device,
                    queue,
                );
            }
            if let Some(lpgr_id) = self.resolve_mons_ambient_lpgr(&map.archive, mons_id) {
                self.prewarm_lpgr_chain(&map.archive, lpgr_id);
            }
        }

        for &skmd_id in sim.data.skmd_defs.keys() {
            self.prewarm_skmd_recursive(
                &map.archive,
                skmd_id,
                "",
                None,
                None,
                0,
                &mut visited,
                device,
                queue,
            );
        }

        for &proj_id in sim.data.proj_defs.keys() {
            self.prewarm_proj_assets(
                &map.archive,
                sim,
                proj_id,
                None,
                None,
                0,
                &mut visited,
                &mut visited_projs,
                device,
                queue,
            );
        }
        for prgr in sim.data.prgr_defs.values() {
            if let Some(lpgr_id) = prgr.local_group {
                self.prewarm_lpgr_chain(&map.archive, lpgr_id);
            }
        }

        self.dynamic_effects
            .flush_atlas(device, queue, &self.billboard_renderer);
        self.proj_sprites
            .flush_atlas(device, queue, &self.billboard_renderer);
    }

    pub(in crate::m3) fn prewarm_sim_assets_streaming(
        &mut self,
        map: &M3Map,
        sim: &mandrake_m3_sim::M3Sim,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        let mut skmd_part_txsts: HashMap<FourCC, Vec<FourCC>> = HashMap::new();
        let mut visited_skmds: std::collections::HashSet<SkmdCacheKey> =
            std::collections::HashSet::new();
        let mut visited_projs: std::collections::HashSet<SkmdCacheKey> =
            std::collections::HashSet::new();
        let mut queued_txsts: std::collections::HashSet<mandrake_m3_render::TxstBindGroupKey> =
            std::collections::HashSet::new();
        let mut raw_txsts: HashMap<FourCC, Option<std::sync::Arc<Vec<u8>>>> = HashMap::new();

        let mut collect_skmd = |scene: &mut Self,
                                initial_skmd: FourCC,
                                pcol: Option<[u8; 3]>,
                                scol: Option<[u8; 3]>| {
            let mut stack = vec![(initial_skmd, 0usize)];
            while let Some((skmd_id, depth)) = stack.pop() {
                if depth >= 4 {
                    continue;
                }
                let (cp, cs) =
                    scene
                        .txst_bind_group_cache
                        .canonical_colors(&map.archive, skmd_id, pcol, scol);
                if !visited_skmds.insert((skmd_id, cp, cs)) {
                    continue;
                }
                let txsts = skmd_part_txsts.entry(skmd_id).or_insert_with(|| {
                    let mut ids = Vec::new();
                    if let Some(raw) = tag_data(&map.archive, b"skmd", skmd_id)
                        && let Ok(skmd) = SkmdTag::from_bytes(&raw)
                    {
                        for part in &skmd.parts {
                            if let Some(tid) = part.texture_stack {
                                ids.push(tid);
                            }
                            for bone in &part.bones {
                                if let Some(child_skmd) = bone.skmd_tag {
                                    stack.push((child_skmd, depth + 1));
                                }
                            }
                        }
                    }
                    ids
                });
                let txst_ids = txsts.clone();
                for txst_id in txst_ids {
                    let key = scene.txst_bind_group_cache.canonical_txst_key(
                        &map.archive,
                        txst_id,
                        cp,
                        cs,
                    );
                    if scene.txst_bind_group_cache.contains_key(&key)
                        || scene.txst_bind_group_cache.is_in_flight(&key)
                        || !queued_txsts.insert(key)
                    {
                        continue;
                    }
                    let raw = raw_txsts
                        .entry(txst_id)
                        .or_insert_with(|| {
                            tag_data(&map.archive, b"txst", txst_id).map(std::sync::Arc::new)
                        })
                        .clone();
                    if let Some(txst_bytes) = raw {
                        scene.txst_bind_group_cache.mark_in_flight(key);
                        scene.streamer.submit(
                            mandrake_render::upload_budget::UploadPriority::Normal,
                            crate::asset_stream::StreamDecodeJob::M3Txst(Box::new(
                                crate::asset_stream::M3TxstDecodeJob {
                                    key,
                                    txst_bytes,
                                    priority:
                                        mandrake_render::upload_budget::UploadPriority::Normal,
                                },
                            )),
                        );
                    }
                }
            }
        };

        let mp_team_colors = sim.distinct_multiplayer_team_colors();
        for (&unit_id, unit) in &sim.data.unit_defs {
            let (pcol, scol) = self.unit_team_colors(&map.archive, unit_id);
            let mut color_variants =
                vec![(pcol.or(unit.primary_color), scol.or(unit.secondary_color))];
            if sim.unit_allows_team_color_override(unit_id) {
                for &(mp_p, mp_s) in &mp_team_colors {
                    let pair = (Some(mp_p), Some(mp_s));
                    if !color_variants.contains(&pair) {
                        color_variants.push(pair);
                    }
                }
            }
            if let Some(mons) = sim.data.monster_defs.get(&unit.monster_tag) {
                for &(cp, cs) in &color_variants {
                    if let Some(skmd_id) = mons.skmd_tag {
                        collect_skmd(self, skmd_id, cp, cs);
                    }
                    for proj_id in mons
                        .attacks
                        .iter()
                        .filter_map(|atk| atk.projectile)
                        .chain(mons.proj_ammo)
                    {
                        if visited_projs.insert((proj_id, cp, cs))
                            && let Some(proj) = sim.data.proj_defs.get(&proj_id)
                            && let Some(skmd_id) = proj.tag.skmd_tag
                        {
                            collect_skmd(self, skmd_id, cp, cs);
                        }
                    }
                }
            }
            if let Some(lpgr_id) = self.resolve_mons_ambient_lpgr(&map.archive, unit.monster_tag) {
                self.prewarm_lpgr_chain(&map.archive, lpgr_id);
            }
        }

        for (&mons_id, mons) in &sim.data.monster_defs {
            if let Some(skmd_id) = mons.skmd_tag {
                collect_skmd(self, skmd_id, None, None);
            }
            for proj_id in mons
                .attacks
                .iter()
                .filter_map(|atk| atk.projectile)
                .chain(mons.proj_ammo)
            {
                if visited_projs.insert((proj_id, None, None))
                    && let Some(proj) = sim.data.proj_defs.get(&proj_id)
                    && let Some(skmd_id) = proj.tag.skmd_tag
                {
                    collect_skmd(self, skmd_id, None, None);
                }
            }
            if let Some(lpgr_id) = self.resolve_mons_ambient_lpgr(&map.archive, mons_id) {
                self.prewarm_lpgr_chain(&map.archive, lpgr_id);
            }
        }

        for &skmd_id in sim.data.skmd_defs.keys() {
            collect_skmd(self, skmd_id, None, None);
        }
        for (&proj_id, proj) in &sim.data.proj_defs {
            if visited_projs.insert((proj_id, None, None))
                && let Some(skmd_id) = proj.tag.skmd_tag
            {
                collect_skmd(self, skmd_id, None, None);
            }
        }
        self.prewarm_sim_assets(map, sim, device, queue);
    }

    pub(in crate::m3) fn sync_shared_skmds_to_ragdolls(&self, ragdolls: &mut M3RagdollManager) {
        let start = ragdolls.synced_scene_skmds();
        if start >= self.skmd_cache.len() {
            return;
        }
        for cached in &self.skmd_cache[start..] {
            ragdolls.register_shared_skmd(cached.skmd_id, cached);
        }
        ragdolls.set_synced_scene_skmds(self.skmd_cache.len());
    }

    pub(in crate::m3) fn ensure_part_bounds(
        &mut self,
        skmd_idx: usize,
        part_idx: usize,
    ) -> LocalBounds {
        if self.skmd_part_bounds.len() <= skmd_idx {
            self.skmd_part_bounds.resize_with(skmd_idx + 1, Vec::new);
        }
        let parts_bounds = &mut self.skmd_part_bounds[skmd_idx];
        if parts_bounds.len() <= part_idx {
            parts_bounds.resize(part_idx + 1, None);
        }
        if let Some(bounds) = parts_bounds[part_idx] {
            return bounds;
        }
        let bounds = {
            let cached = &self.skmd_cache[skmd_idx];
            if let Some(part) = cached.parts.get(part_idx) {
                let mut min_p = [f32::INFINITY; 3];
                let mut max_p = [f32::NEG_INFINITY; 3];
                let mut any = false;
                let mut expand = |p: [f32; 3]| {
                    any = true;
                    for a in 0..3 {
                        min_p[a] = min_p[a].min(p[a]);
                        max_p[a] = max_p[a].max(p[a]);
                    }
                };
                part.prepared.skin_from_bones_zup_into(
                    part.prepared.bind_world(),
                    &mut self.scratch_verts,
                    &mut self.scratch_qv,
                );
                for v in &self.scratch_verts {
                    expand(v.position);
                }
                if let Some(skan) = cached.skan.as_deref() {
                    part.prepared.skin_pose_into(
                        Some(skan),
                        Some(part.skan_bone_map.as_ref()),
                        SkanPoseBlend::integer(cached.default_anim, 0, false),
                        &mut self.scratch_verts,
                        &mut self.scratch_bones,
                        &mut self.scratch_skan_world,
                        &mut self.scratch_qv,
                    );
                    for v in &self.scratch_verts {
                        expand(v.position);
                    }
                }
                let part_scale = part.prepared.part_scale();
                for b in part.prepared.bind_world() {
                    expand([
                        b[3][0] * part_scale,
                        b[3][2] * part_scale,
                        -b[3][1] * part_scale,
                    ]);
                }
                if !any {
                    LocalBounds {
                        center: [0.0; 3],
                        mesh_radius: 0.0,
                        origin_radius: 0.0,
                    }
                } else {
                    let center = [
                        (min_p[0] + max_p[0]) * 0.5,
                        (min_p[1] + max_p[1]) * 0.5,
                        (min_p[2] + max_p[2]) * 0.5,
                    ];
                    let hx = (max_p[0] - min_p[0]) * 0.5;
                    let hy = (max_p[1] - min_p[1]) * 0.5;
                    let hz = (max_p[2] - min_p[2]) * 0.5;
                    let mesh_radius = (hx * hx + hy * hy + hz * hz).sqrt();
                    let c_len =
                        (center[0] * center[0] + center[1] * center[1] + center[2] * center[2])
                            .sqrt();
                    LocalBounds {
                        center,
                        mesh_radius,
                        origin_radius: c_len + mesh_radius,
                    }
                }
            } else {
                LocalBounds {
                    center: [0.0; 3],
                    mesh_radius: 0.0,
                    origin_radius: 0.0,
                }
            }
        };
        self.skmd_part_bounds[skmd_idx][part_idx] = Some(bounds);
        bounds
    }

    pub(in crate::m3) fn resolve_loli_light(
        &mut self,
        archive: &TagArchive,
        tag_id: FourCC,
    ) -> Option<(M3LocalLightParams, bool)> {
        if let Some(&cached) = self.loli_cache.get(&tag_id) {
            return cached;
        }
        let resolved = tag_data(archive, b"loli", tag_id)
            .and_then(|raw| LoliTag::from_bytes(&raw).ok())
            .or_else(|| {
                let chain = walk_lpgr_chain(archive, tag_id);
                let first = chain.lights.first()?.loli_tag;
                let raw = tag_data(archive, b"loli", first)?;
                LoliTag::from_bytes(&raw).ok()
            })
            .map(|loli| (M3LocalLightParams::from_loli(&loli), loli_flickers(&loli)));
        self.loli_cache.insert(tag_id, resolved);
        resolved
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn ensure_cached_pose(
        &mut self,
        device: &wgpu::Device,
        skmd_idx: usize,
        part_idx: usize,
        anim_index: Option<usize>,
        frame: f32,
        clamp: bool,
        frame_id: u64,
    ) -> SkmdPoseKey {
        let (key, hit) = self.skmd_cache[skmd_idx].ensure_pose_quantized(
            device,
            &self.m3_model_renderer,
            part_idx,
            anim_index,
            frame,
            clamp,
            frame_id,
            &mut self.scratch_verts,
            &mut self.scratch_bones,
            &mut self.scratch_skan_world,
            &mut self.scratch_qv,
        );
        if hit {
            self.pose_cache_hits = self.pose_cache_hits.wrapping_add(1);
        } else {
            self.pose_cache_misses = self.pose_cache_misses.wrapping_add(1);
        }
        key
    }

    pub(in crate::m3) fn push_ragdoll_verts(&mut self) -> PoseBufferRef {
        let byte_offset = self
            .dynamic_vertex_buffer
            .push_vertices(&self.scratch_verts);
        self.next_arena_version = self.next_arena_version.wrapping_add(1);
        self.scratch_arena_manifest
            .push(DynamicArenaEntryId::Ragdoll {
                version: self.next_arena_version,
            });
        PoseBufferRef::DynamicArena(byte_offset)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn skin_or_cache_pose(
        &mut self,
        device: &wgpu::Device,
        skmd_idx: usize,
        part_idx: usize,
        pose: SkanPoseBlend,
        frame_id: u64,
    ) -> PoseBufferRef {
        if self.skmd_cache[skmd_idx].skan.is_none() {
            let key =
                self.ensure_cached_pose(device, skmd_idx, part_idx, None, 0.0, false, frame_id);
            return PoseBufferRef::Cached(key);
        }
        let q_blend =
            (pose.blend_weight.clamp(0.0, 1.0) * f32::from(POSE_BLEND_STEPS)).round() as u8;
        let valid_prev = if q_blend > 0 {
            pose.prev_anim.and_then(|(pa_idx, pf_idx)| {
                let skan = self.skmd_cache[skmd_idx].skan.as_ref()?;
                let count = skan_animation_frame_count(skan, pa_idx);
                (count > 0).then_some((pa_idx, pf_idx.min(count - 1)))
            })
        } else {
            None
        };
        let Some((pa_idx, pf_idx)) = valid_prev else {
            let key = self.ensure_cached_pose(
                device,
                skmd_idx,
                part_idx,
                Some(pose.anim_index),
                pose.frame,
                pose.clamp,
                frame_id,
            );
            return PoseBufferRef::Cached(key);
        };
        if q_blend >= POSE_BLEND_STEPS {
            let key = self.ensure_cached_pose(
                device,
                skmd_idx,
                part_idx,
                Some(pa_idx),
                pf_idx as f32,
                true,
                frame_id,
            );
            return PoseBufferRef::Cached(key);
        }

        let count = self.skmd_cache[skmd_idx]
            .skan
            .as_ref()
            .map_or(0, |s| skan_animation_frame_count(s, pose.anim_index));
        let q_frame = quantize_pose_frame(pose.frame, count, pose.clamp);
        let bkey = BlendedPoseKey {
            skmd_idx,
            part_idx,
            anim_index: pose.anim_index,
            q_frame,
            prev_anim: pa_idx,
            prev_frame: pf_idx,
            q_blend,
        };
        if let Some(&byte_offset) = self.frame_blended_slices.get(&bkey) {
            self.pose_cache_hits = self.pose_cache_hits.wrapping_add(1);
            if let Some(cached) = self.blended_pose_cache.get(&bkey) {
                self.scratch_bones.clear();
                self.scratch_bones.extend_from_slice(&cached.bones);
            }
            return PoseBufferRef::DynamicArena(byte_offset);
        }
        if let Some(entry) = self.blended_pose_cache.get_mut(&bkey) {
            self.pose_cache_hits = self.pose_cache_hits.wrapping_add(1);
            entry.last_used_frame = frame_id;
            let byte_offset = self.dynamic_vertex_buffer.push_vertices(&entry.verts);
            self.scratch_arena_manifest
                .push(DynamicArenaEntryId::BlendedPose {
                    key: bkey,
                    version: entry.version,
                });
            self.scratch_bones.clear();
            self.scratch_bones.extend_from_slice(&entry.bones);
            self.frame_blended_slices.insert(bkey, byte_offset);
            return PoseBufferRef::DynamicArena(byte_offset);
        }

        let Some(part) = self.skmd_cache[skmd_idx].parts.get(part_idx) else {
            return PoseBufferRef::Cached(SkmdPoseKey {
                part_idx,
                anim_index: None,
                q_frame: 0,
            });
        };
        self.pose_cache_misses = self.pose_cache_misses.wrapping_add(1);
        let quantized_pose = SkanPoseBlend {
            anim_index: pose.anim_index,
            frame: q_frame as f32 / POSE_SUBFRAME_STEPS as f32,
            clamp: pose.clamp,
            prev_anim: Some((pa_idx, pf_idx)),
            blend_weight: f32::from(q_blend) / f32::from(POSE_BLEND_STEPS),
        };
        part.prepared.skin_pose_into(
            self.skmd_cache[skmd_idx].skan.as_deref(),
            Some(part.skan_bone_map.as_ref()),
            quantized_pose,
            &mut self.scratch_verts,
            &mut self.scratch_bones,
            &mut self.scratch_skan_world,
            &mut self.scratch_qv,
        );
        if self.blended_pose_cache.len() >= MAX_BLENDED_POSE_CACHE {
            self.blended_pose_cache.retain(|_, v| {
                frame_id.saturating_sub(v.last_used_frame) <= BLENDED_POSE_STALE_FRAMES
            });
            if self.blended_pose_cache.len() >= MAX_BLENDED_POSE_CACHE
                && let Some(lru_key) = self
                    .blended_pose_cache
                    .iter()
                    .filter(|(_, v)| v.last_used_frame < frame_id)
                    .min_by_key(|(_, v)| v.last_used_frame)
                    .map(|(&k, _)| k)
            {
                self.blended_pose_cache.remove(&lru_key);
            }
        }
        self.next_arena_version = self.next_arena_version.wrapping_add(1);
        let version = self.next_arena_version;
        let byte_offset = self
            .dynamic_vertex_buffer
            .push_vertices(&self.scratch_verts);
        self.scratch_arena_manifest
            .push(DynamicArenaEntryId::BlendedPose { key: bkey, version });
        self.blended_pose_cache.insert(
            bkey,
            CachedBlendedPose {
                verts: self.scratch_verts.clone(),
                bones: self.scratch_bones.clone(),
                last_used_frame: frame_id,
                version,
            },
        );
        self.frame_blended_slices.insert(bkey, byte_offset);
        PoseBufferRef::DynamicArena(byte_offset)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn collect_part_lpgrs(
        &self,
        owner: DynamicEffectOwner,
        slot_base: usize,
        skmd_idx: usize,
        part_idx: usize,
        pose_ref: PoseBufferRef,
        render_world_matrix: [[f32; 4]; 4],
        sim_world_matrix: [[f32; 4]; 4],
        spawn_prev_delta: Option<[f32; 3]>,
        seed: usize,
        owner_color: Option<[u8; 3]>,
        out: &mut Vec<DynamicBoneEffect>,
    ) {
        let Some(cached) = self.skmd_cache.get(skmd_idx) else {
            return;
        };
        let Some(part) = cached.parts.get(part_idx) else {
            return;
        };
        if part.lpgr_attachments.is_empty() {
            return;
        }
        let part_scale = part.prepared.part_scale();
        match pose_ref {
            PoseBufferRef::Cached(pose_key) => {
                let Some(lpgr_mats) = cached.pose_cache.get(&pose_key).map(|p| &p.lpgr_bones)
                else {
                    return;
                };
                for (att_i, (&(_, lpgr_tag), &bone_zup)) in part
                    .lpgr_attachments
                    .iter()
                    .zip(lpgr_mats.iter())
                    .enumerate()
                {
                    let bone_yup = m3_bone_matrix_yup(bone_zup, part_scale, 1.0);
                    let render_world = m3_mat4_mul(render_world_matrix, bone_yup);
                    let render_world_pos =
                        [render_world[3][0], render_world[3][1], render_world[3][2]];
                    let sim_world = m3_mat4_mul(sim_world_matrix, bone_yup);
                    let sim_world_pos = [sim_world[3][0], sim_world[3][1], sim_world[3][2]];
                    let spawn_prev_world_pos = spawn_prev_delta.map(|d| {
                        [
                            sim_world_pos[0] - d[0],
                            sim_world_pos[1] - d[1],
                            sim_world_pos[2] - d[2],
                        ]
                    });
                    let phase = (seed as f32) * 1.73 + (att_i as f32) * 0.61;
                    out.push(DynamicBoneEffect {
                        owner,
                        slot: slot_base + att_i,
                        render_world_pos,
                        sim_world_pos,
                        spawn_prev_world_pos,
                        world_vel: None,
                        tag: lpgr_tag,
                        phase,
                        owner_color,
                    });
                }
            }
            PoseBufferRef::DynamicArena(_) => {
                for (att_i, &(bi, lpgr_tag)) in part.lpgr_attachments.iter().enumerate() {
                    let Some(&bone_zup) = self.scratch_bones.get(bi) else {
                        continue;
                    };
                    let bone_yup = m3_bone_matrix_yup(bone_zup, part_scale, 1.0);
                    let render_world = m3_mat4_mul(render_world_matrix, bone_yup);
                    let render_world_pos =
                        [render_world[3][0], render_world[3][1], render_world[3][2]];
                    let sim_world = m3_mat4_mul(sim_world_matrix, bone_yup);
                    let sim_world_pos = [sim_world[3][0], sim_world[3][1], sim_world[3][2]];
                    let spawn_prev_world_pos = spawn_prev_delta.map(|d| {
                        [
                            sim_world_pos[0] - d[0],
                            sim_world_pos[1] - d[1],
                            sim_world_pos[2] - d[2],
                        ]
                    });
                    let phase = (seed as f32) * 1.73 + (att_i as f32) * 0.61;
                    out.push(DynamicBoneEffect {
                        owner,
                        slot: slot_base + att_i,
                        render_world_pos,
                        sim_world_pos,
                        spawn_prev_world_pos,
                        world_vel: None,
                        tag: lpgr_tag,
                        phase,
                        owner_color,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn emit_attached_skmds(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        owner: DynamicEffectOwner,
        parent_skmd_idx: usize,
        parent_part_idx: usize,
        parent_pose_ref: PoseBufferRef,
        parent_world: [[f32; 4]; 4],
        parent_lpgr_world: [[f32; 4]; 4],
        parent_lpgr_sim_world: [[f32; 4]; 4],
        spawn_prev_delta: Option<[f32; 3]>,
        primary_color: Option<[u8; 3]>,
        secondary_color: Option<[u8; 3]>,
        attached_parts: &[u16],
        runtime_attached: Option<&[mandrake_m3_sim::M3AttachedSkmdSnapshot]>,
        seed: usize,
        sim_tick: u32,
        depth: usize,
        mut main_target: Option<&mut Vec<VisibleModelEntry>>,
        mut shadow_target: Option<&mut Vec<VisibleModelEntry>>,
        shadow_anchor: Option<ShadowPerturbAnchor>,
        dynamic_lpgrs: &mut Vec<DynamicBoneEffect>,
    ) -> bool {
        if depth >= 4 {
            return false;
        }
        let Some(parent_cached) = self.skmd_cache.get(parent_skmd_idx) else {
            return false;
        };
        let Some(parent_part) = parent_cached.parts.get(parent_part_idx) else {
            return false;
        };
        let parent_scale = parent_part.prepared.part_scale();
        let pending: Vec<(FourCC, i16, [[f32; 4]; 4])> = if let Some(runtime) = runtime_attached {
            if runtime.is_empty() {
                return false;
            }
            match parent_pose_ref {
                PoseBufferRef::Cached(parent_pose_key) => {
                    let Some(all_mats) = parent_cached
                        .pose_cache
                        .get(&parent_pose_key)
                        .map(|p| &p.all_bones)
                    else {
                        return false;
                    };
                    runtime
                        .iter()
                        .filter_map(|att| {
                            let m = all_mats.get(usize::from(att.bone_slot)).copied()?;
                            Some((att.skmd_tag, att.skmd_part as i16, m))
                        })
                        .collect()
                }
                PoseBufferRef::DynamicArena(_) => runtime
                    .iter()
                    .filter_map(|att| {
                        let m = self
                            .scratch_bones
                            .get(usize::from(att.bone_slot))
                            .copied()?;
                        Some((att.skmd_tag, att.skmd_part as i16, m))
                    })
                    .collect(),
            }
        } else {
            if parent_part.skmd_attachments.is_empty() {
                return false;
            }
            match parent_pose_ref {
                PoseBufferRef::Cached(parent_pose_key) => {
                    let Some(attach_mats) = parent_cached
                        .pose_cache
                        .get(&parent_pose_key)
                        .map(|p| &p.attach_bones)
                    else {
                        return false;
                    };
                    parent_part
                        .skmd_attachments
                        .iter()
                        .zip(attach_mats.iter())
                        .enumerate()
                        .map(|(att_i, (&(_, child_id), &bone_zup))| {
                            let req_part = attached_parts.get(att_i).map_or(-1, |&p| p as i16);
                            (child_id, req_part, bone_zup)
                        })
                        .collect()
                }
                PoseBufferRef::DynamicArena(_) => parent_part
                    .skmd_attachments
                    .iter()
                    .enumerate()
                    .filter_map(|(att_i, &(bi, child_id))| {
                        let req_part = attached_parts.get(att_i).map_or(-1, |&p| p as i16);
                        self.scratch_bones
                            .get(bi)
                            .copied()
                            .map(|m| (child_id, req_part, m))
                    })
                    .collect(),
            }
        };

        let mut uses_sim_tick = false;
        for (att_i, (child_id, child_req_part, bone_zup)) in pending.into_iter().enumerate() {
            let Some(child_skmd_idx) = self.ensure_skmd(
                archive,
                child_id,
                "idle",
                primary_color,
                secondary_color,
                device,
                queue,
            ) else {
                continue;
            };
            let child_seed = seed.wrapping_mul(31).wrapping_add(att_i);
            let (
                child_part_idx,
                child_scale,
                child_default_anim,
                child_frame,
                child_alpha_tested,
                child_animated,
            ) = {
                let child_cached = &self.skmd_cache[child_skmd_idx];
                let child_part_idx = child_cached.pick_part_index(child_req_part, child_seed);
                let child_scale = child_cached
                    .parts
                    .get(child_part_idx)
                    .map_or(1.0, |p| p.prepared.part_scale());
                let child_animated = child_cached.default_frame_count > 1;
                let child_frame = if child_animated { sim_tick as usize } else { 0 };
                let child_alpha_tested = child_cached
                    .parts
                    .get(child_part_idx)
                    .map(|p| p.gpu.alpha_tested);
                (
                    child_part_idx,
                    child_scale,
                    child_cached.default_anim,
                    child_frame,
                    child_alpha_tested,
                    child_animated,
                )
            };
            uses_sim_tick |= child_animated;
            let child_pose_ref = PoseBufferRef::Cached(self.ensure_cached_pose(
                device,
                child_skmd_idx,
                child_part_idx,
                Some(child_default_anim),
                child_frame as f32,
                false,
                self.render_frame_id,
            ));

            let (child_world, child_lpgr_world) = attached_child_world_matrices(
                parent_world,
                parent_lpgr_world,
                bone_zup,
                parent_scale,
                child_scale,
            );
            let (_, child_lpgr_sim_world) = attached_child_world_matrices(
                parent_world,
                parent_lpgr_sim_world,
                bone_zup,
                parent_scale,
                child_scale,
            );
            if let Some(alpha_tested) = child_alpha_tested {
                let entry = VisibleModelEntry {
                    skmd_idx: child_skmd_idx,
                    part_idx: child_part_idx,
                    pose_ref: child_pose_ref,
                    alpha_tested,
                    uniforms: M3ModelUniforms::from_matrix(child_world),
                    shadow_anchor,
                };
                if let Some(target) = main_target.as_deref_mut() {
                    target.push(entry);
                }
                if let Some(target) = shadow_target.as_deref_mut() {
                    target.push(entry);
                }
            }

            let child_slot_base = (depth + 1) * 64 + att_i * 8;
            self.collect_part_lpgrs(
                owner,
                child_slot_base,
                child_skmd_idx,
                child_part_idx,
                child_pose_ref,
                child_lpgr_world,
                child_lpgr_sim_world,
                spawn_prev_delta,
                child_seed,
                primary_color,
                dynamic_lpgrs,
            );

            uses_sim_tick |= self.emit_attached_skmds(
                device,
                queue,
                archive,
                owner,
                child_skmd_idx,
                child_part_idx,
                child_pose_ref,
                child_world,
                child_lpgr_world,
                child_lpgr_sim_world,
                spawn_prev_delta,
                primary_color,
                secondary_color,
                &[],
                None,
                child_seed,
                sim_tick,
                depth + 1,
                main_target.as_deref_mut(),
                shadow_target.as_deref_mut(),
                shadow_anchor,
                dynamic_lpgrs,
            );
        }
        uses_sim_tick
    }
}
