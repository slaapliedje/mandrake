use super::*;

/// What every water draw binds.
pub(super) struct Draw<'a> {
    pub(super) terrain: &'a TerrainRenderer,
    pub(super) mesh: &'a TerrainMesh,
    pub(super) texture_bind_group: Option<&'a wgpu::BindGroup>,
}

pub(super) struct CachedSurfaceDraw {
    pub(super) uniform_bind_group: wgpu::BindGroup,
    pub(super) texture_bind_group: wgpu::BindGroup,
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) range: std::ops::Range<u32>,
    pub(super) has_media: bool,
}

impl WaterShading {
    /// `physical`: draw the category-4 billboards `instances` of `instance_buffer` as
    /// [`crate::billboard::BillboardRenderer::render_reflections`] does, but split: with
    /// `submerged` false the reflections only (into the reflection layer; `soft_edge` as there),
    /// with it true the underwater copies and media effects only (into the submerged layer).
    /// Returns false without the split (the caller draws them as before).
    #[allow(clippy::too_many_arguments)]
    pub fn render_category4_billboards(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        billboards: &crate::billboard::BillboardRenderer,
        uniform_bind_group: &wgpu::BindGroup,
        texture_bind_group: Option<&wgpu::BindGroup>,
        instance_buffer: &wgpu::Buffer,
        instances: std::ops::Range<u32>,
        soft_edge: Option<&wgpu::BindGroup>,
        submerged: bool,
    ) -> bool {
        let Some(c4) = &self.category4 else {
            return false;
        };
        if instances.is_empty() {
            return true;
        }
        match (submerged, soft_edge) {
            (true, _) => pass.set_pipeline(c4.submerged()),
            (false, Some(edge)) => {
                pass.set_pipeline(c4.soft_reflection());
                pass.set_bind_group(2, edge, &[]);
            }
            (false, None) => pass.set_pipeline(c4.reflection()),
        }
        pass.set_bind_group(0, uniform_bind_group, &[]);
        pass.set_bind_group(
            1,
            texture_bind_group.unwrap_or(&billboards.default_texture_bind_group),
            &[],
        );
        pass.set_vertex_buffer(0, instance_buffer.slice(..));
        pass.draw(0..6, instances);
        true
    }

    /// The scene pass, in place of [`TerrainRenderer::render_terrain_media`]: the lowered
    /// terrain's depth and an empty layer under the water, a media triangle's terrain above it.
    pub fn render_bed<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
    ) {
        let Some(lowered) = &self.lowered else {
            return;
        };
        if !self.low_quality {
            self.cache_surface_draw(terrain, mesh, texture_bind_group);
        }
        let draw = Draw {
            terrain,
            mesh,
            texture_bind_group,
        };
        let (media_buf, media_range) = self.media_draw(mesh);
        let detail = self.detail_bindings(&draw);
        let bed_media = if detail.is_some() {
            self.pipelines.bed_media_detail()
        } else {
            self.pipelines.bed_media()
        };
        self.draw_with_detail(
            pass,
            bed_media,
            &draw,
            lowered,
            media_buf,
            media_range,
            detail,
        );
        let (dry_buf, dry_range) = self.near_dry_draw(mesh);
        self.draw(
            pass,
            self.pipelines.bed_dry(),
            &draw,
            lowered,
            dry_buf,
            dry_range,
        );
    }

    /// After the reflections (category 4), in a pass on the display-value view of the target that
    /// the reflections were drawn in: the reflections' Fresnel share, then the surface and the
    /// fogged terrain under them.
    pub fn render_under<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
    ) {
        self.render_under_with_category4(pass, terrain, mesh, texture_bind_group, true);
    }

    pub fn render_under_with_category4<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        has_category4: bool,
    ) {
        let Some(lowered) = &self.lowered else {
            return;
        };
        if !self.low_quality {
            self.cache_surface_draw(terrain, mesh, texture_bind_group);
        }
        let draw = Draw {
            terrain,
            mesh,
            texture_bind_group,
        };
        let (near_buf, near) = self.near_all_draw(mesh);
        let (surf_verts, surf_idx, surf_range) = self.surface_draw(mesh);
        let detail = self.detail_bindings(&draw);
        if self.low_quality {
            if has_category4 {
                self.draw(
                    pass,
                    self.pipelines.low_keep(),
                    &draw,
                    surf_verts,
                    surf_idx,
                    surf_range.clone(),
                );
            }
            self.draw(
                pass,
                self.pipelines.low_surface(),
                &draw,
                surf_verts,
                surf_idx,
                surf_range,
            );
            let bed_under = if detail.is_some() {
                self.pipelines.low_bed_under_detail()
            } else {
                self.pipelines.low_bed_under()
            };
            self.draw_with_detail(pass, bed_under, &draw, lowered, near_buf, near, detail);
            return;
        }
        if self.physical {
            self.draw(
                pass,
                self.pipelines.surface(),
                &draw,
                surf_verts,
                surf_idx,
                surf_range,
            );
        } else {
            self.draw(
                pass,
                self.pipelines.keep(),
                &draw,
                surf_verts,
                surf_idx,
                surf_range.clone(),
            );
            self.draw(
                pass,
                self.pipelines.surface_under(),
                &draw,
                surf_verts,
                surf_idx,
                surf_range,
            );
        }
        let bed_under = if detail.is_some() {
            self.pipelines.bed_under_detail()
        } else {
            self.pipelines.bed_under()
        };
        self.draw_with_detail(pass, bed_under, &draw, lowered, near_buf, near, detail);
    }

    /// Wet sand, in the opaque pass right after the lowered dry triangles: the terrain just above
    /// the water level darkened, with a little sheen. Nothing with `wet_sand` off.
    pub fn render_wet<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
    ) {
        if !self.wet_enabled {
            return;
        }
        let Some(lowered) = &self.lowered else {
            return;
        };
        let draw = Draw {
            terrain,
            mesh,
            texture_bind_group,
        };
        let (near_buf, near) = self.near_all_draw(mesh);
        self.draw(pass, self.pipelines.wet(), &draw, lowered, near_buf, near);
    }

    /// First in the opaque pass: the surface's depth, which hides the lowered dry triangles under
    /// it and cuts the models as the media triangles did.
    pub fn render_surface_depth<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
    ) {
        let draw = Draw {
            terrain,
            mesh,
            texture_bind_group,
        };
        let (surf_verts, surf_idx, surf_range) = self.surface_draw(mesh);
        let pipeline = if self.low_quality {
            self.pipelines.low_surface_depth()
        } else {
            self.pipelines.surface_depth()
        };
        self.draw(pass, pipeline, &draw, surf_verts, surf_idx, surf_range);
    }

    pub(super) fn cache_surface_draw(
        &self,
        terrain: &TerrainRenderer,
        mesh: &TerrainMesh,
        texture_bind_group: Option<&wgpu::BindGroup>,
    ) {
        let (surf_verts, surf_idx, surf_range) = self.surface_draw(mesh);
        if let Ok(mut guard) = self.cached_surface_draw.lock() {
            *guard = Some(CachedSurfaceDraw {
                uniform_bind_group: terrain.uniform_bind_group.clone(),
                texture_bind_group: texture_bind_group
                    .unwrap_or(&terrain.default_texture_bind_group)
                    .clone(),
                vertices: surf_verts.clone(),
                indices: surf_idx.clone(),
                range: surf_range,
                has_media: mesh.num_media_indices > 0,
            });
        }
    }

    pub(super) fn encode_refl_half_pass(&self, encoder: &mut wgpu::CommandEncoder) {
        if !self.ssr_enabled {
            return;
        }
        let Some((refl_view, (half_w, half_h))) = self.ssr.refl_half_target() else {
            return;
        };
        let guard = self
            .cached_surface_draw
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Water SSR Half-Res Trace Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: refl_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(0.0, 0.0, half_w as f32, half_h as f32, 0.0, 1.0);
        if let Some(draw) = guard.as_ref()
            && draw.has_media
            && !draw.range.is_empty()
        {
            let state = self.ripples.as_ref().map_or(0, |r| r.current());
            pass.set_pipeline(self.pipelines.refl_half());
            pass.set_bind_group(0, &draw.uniform_bind_group, &[]);
            pass.set_bind_group(1, &draw.texture_bind_group, &[]);
            pass.set_bind_group(2, self.pipelines.empty_group(), &[]);
            pass.set_bind_group(3, &self.refl_half_bind_groups[state], &[]);
            pass.set_vertex_buffer(0, draw.vertices.slice(..));
            pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(draw.range.clone(), 0, 0..1);
        }
    }

    fn detail_bindings<'a>(
        &'a self,
        draw: &Draw<'a>,
    ) -> Option<(&'a wgpu::BindGroup, &'a wgpu::Buffer)> {
        if self.full.is_some() {
            return None;
        }
        let textures = draw.terrain.detail_textures.as_ref()?;
        let buffer = draw.mesh.detail_buffer.as_ref()?;
        Some((&textures.bind_group, buffer))
    }

    pub(super) fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        pipeline: &'a wgpu::RenderPipeline,
        draw: &Draw<'a>,
        vertices: &'a wgpu::Buffer,
        index_buffer: &'a wgpu::Buffer,
        indices: std::ops::Range<u32>,
    ) {
        self.draw_with_detail(pass, pipeline, draw, vertices, index_buffer, indices, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with_detail<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        pipeline: &'a wgpu::RenderPipeline,
        draw: &Draw<'a>,
        vertices: &'a wgpu::Buffer,
        index_buffer: &'a wgpu::Buffer,
        indices: std::ops::Range<u32>,
        detail: Option<(&'a wgpu::BindGroup, &'a wgpu::Buffer)>,
    ) {
        if draw.mesh.num_media_indices == 0 || indices.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &draw.terrain.uniform_bind_group, &[]);
        pass.set_bind_group(
            1,
            draw.texture_bind_group
                .unwrap_or(&draw.terrain.default_texture_bind_group),
            &[],
        );
        match detail {
            Some((detail_group, detail_buffer)) => {
                pass.set_bind_group(2, detail_group, &[]);
                pass.set_vertex_buffer(1, detail_buffer.slice(..));
            }
            None => {
                pass.set_bind_group(2, self.pipelines.empty_group(), &[]);
            }
        }
        let state = self.ripples.as_ref().map_or(0, |r| r.current());
        pass.set_bind_group(3, &self.bind_groups[state], &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(indices, 0, 0..1);
    }

    fn media_draw<'a>(&'a self, mesh: &'a TerrainMesh) -> (&'a wgpu::Buffer, std::ops::Range<u32>) {
        if let Some(full) = &self.full {
            (&full.indices, 0..full.media)
        } else {
            (&mesh.index_buffer, 0..mesh.num_media_indices)
        }
    }

    fn near_dry_draw<'a>(
        &'a self,
        mesh: &'a TerrainMesh,
    ) -> (&'a wgpu::Buffer, std::ops::Range<u32>) {
        if let Some(full) = &self.full {
            (&full.indices, full.media..full.near)
        } else if let Some(water) = &self.water_indices {
            (&water.indices, water.media..water.near)
        } else {
            (&mesh.index_buffer, mesh.num_media_indices..mesh.num_indices)
        }
    }

    fn surface_draw<'a>(
        &'a self,
        mesh: &'a TerrainMesh,
    ) -> (&'a wgpu::Buffer, &'a wgpu::Buffer, std::ops::Range<u32>) {
        if let Some(sm) = &self.surface_mesh {
            (&sm.vertices, &sm.indices, 0..sm.count)
        } else {
            let (buf, range) = self.near_all_draw(mesh);
            (
                self.lowered.as_ref().unwrap_or(&mesh.vertex_buffer),
                buf,
                range,
            )
        }
    }

    fn near_all_draw<'a>(
        &'a self,
        mesh: &'a TerrainMesh,
    ) -> (&'a wgpu::Buffer, std::ops::Range<u32>) {
        if let Some(full) = &self.full {
            (&full.indices, 0..full.near)
        } else if let Some(water) = &self.water_indices {
            (&water.indices, 0..water.near)
        } else {
            (&mesh.index_buffer, 0..mesh.num_indices)
        }
    }

    /// The dry pass's lowered triangles (in place of
    /// [`TerrainRenderer::render_terrain_dry_with`] on the lowered terrain): at full resolution
    /// on the plain path, else the engine's.
    pub fn render_dry<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        terrain: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
    ) {
        let Some(lowered) = &self.lowered else {
            return;
        };
        match &self.full {
            Some(full) => terrain.render_terrain_indexed(
                pass,
                texture_bind_group,
                lowered,
                &full.indices,
                full.media..full.total,
            ),
            None => terrain.render_terrain_dry_with(pass, mesh, texture_bind_group, lowered),
        }
    }
}
