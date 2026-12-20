use mandrake_render::{
    AO_RADIUS_MAX, AO_RADIUS_MIN, AO_STRENGTH_MAX, AO_STRENGTH_MIN, GtaoConfig, ModelMesh,
    PointLight, SceneUniforms, SunShadowConfig, TextureSampling, sun_shadow_bounds_for_camera,
};
use mandrake_tag::mesh::MeshFog;
use mandrake_view::billboard::order_for_sprite_pass_into;
use mandrake_view::water::light_from_angles;

use crate::camera::EditorCamera;
use crate::m2_studio::preset::M2PresetFogMode;
use crate::overlays::{
    GridOverlayKind, MarkerDisplayMode, ViewportDisplayOptions, build_grid_wireframe_lines,
    build_marker_overlay_lines, build_terrain_type_triangles,
};

use super::M2ViewportScene;

const NOISE_QUANTILES: [f32; 21] = [
    -0.5, 0.239, 0.29, 0.327, 0.358, 0.385, 0.41, 0.433, 0.456, 0.478, 0.5, 0.522, 0.544, 0.567,
    0.59, 0.615, 0.642, 0.673, 0.71, 0.761, 1.5,
];
const FALLBACK_FOG_COLOR: [f32; 3] = [0.6, 0.65, 0.7];

impl M2ViewportScene {
    fn ensure_marker_overlay(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mode: MarkerDisplayMode,
    ) {
        if self.cached_marker_mode == Some(mode) {
            return;
        }
        let inputs = self.marker_overlay_inputs(mode);
        let verts = build_marker_overlay_lines(&inputs, mode);
        self.marker_overlay_buf.upload(device, queue, &verts);
        self.cached_marker_mode = Some(mode);
    }

    fn ensure_grid_overlays(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: &ViewportDisplayOptions,
    ) {
        if options.show_terrain_type && self.terrain_type_dirty {
            let verts = build_terrain_type_triangles(&self.mesh);
            self.terrain_type_buf.upload(device, queue, &verts);
            self.terrain_type_dirty = false;
        }
        if options.show_render_grid && self.render_grid_dirty {
            let verts = build_grid_wireframe_lines(&self.mesh, GridOverlayKind::Render);
            self.render_grid_buf.upload(device, queue, &verts);
            self.render_grid_dirty = false;
        }
        if options.show_physics_grid && self.physics_grid_dirty {
            let verts = build_grid_wireframe_lines(&self.mesh, GridOverlayKind::Physics);
            self.physics_grid_buf.upload(device, queue, &verts);
            self.physics_grid_dirty = false;
        }
        if options.show_media_grid && self.media_grid_dirty {
            let verts = build_grid_wireframe_lines(&self.mesh, GridOverlayKind::Media);
            self.media_grid_buf.upload(device, queue, &verts);
            self.media_grid_dirty = false;
        }
    }

    fn resolved_point_lights(&self, cam_target: [f32; 3]) -> Vec<PointLight> {
        if !self.preset.dynamic_point_lights || self.sample_lights.is_empty() {
            return Vec::new();
        }
        let day_scale = if self.preset.lighting_enabled {
            self.preset.light_intensity
        } else {
            (self.preset.light_intensity * 0.55).max(0.1)
        };
        let mut ranked: Vec<(f32, PointLight)> = self
            .sample_lights
            .iter()
            .map(|(pl, is_fire)| {
                let dx = pl.pos[0] - cam_target[0];
                let dz = pl.pos[2] - cam_target[2];
                let score = (dx * dx + dz * dz).sqrt() - pl.pos[3];
                let mut scaled = *pl;
                let base_i = if *is_fire && !self.preset.lighting_enabled {
                    pl.color[3] * day_scale
                } else {
                    pl.color[3] * self.preset.light_intensity
                };
                scaled.color[3] = base_i;
                (score, scaled)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
            .into_iter()
            .take(mandrake_render::MAX_LIGHTS)
            .map(|(_, pl)| pl)
            .collect()
    }

    fn build_scene_uniforms(
        &self,
        camera: &mandrake_view::camera::Camera,
        aspect: f32,
        width: u32,
        height: u32,
        time_sec: f32,
    ) -> SceneUniforms {
        let mut uniforms = SceneUniforms::from_camera(camera, aspect)
            .with_viewport(width, height)
            .with_sampling(TextureSampling::Linear);

        match self.preset.fog_mode {
            M2PresetFogMode::Off => {
                uniforms = uniforms.with_fog(&MeshFog::default());
            }
            M2PresetFogMode::Engine => {
                uniforms = uniforms.with_fog(&self.mesh.landscape_shading.fog);
            }
            M2PresetFogMode::HeightFog => {
                let mesh_fog = self.mesh.landscape_shading.fog;
                let color = if self.preset.fog_use_custom_color {
                    self.preset.fog_color
                } else {
                    let tc = mesh_fog.color.map(|v| f32::from(v) / 65535.0);
                    if mesh_fog.density() == 0.0 && tc == [0.0, 0.0, 0.0] {
                        FALLBACK_FOG_COLOR
                    } else {
                        tc
                    }
                };
                let falloff =
                    ((self.ground_high - self.ground_low) * self.preset.fog_falloff).max(0.01);
                let tau = -(1.0 - self.preset.fog_opacity.clamp(0.0, 0.999)).ln();
                let shape = [
                    tau / falloff,
                    self.ground_low + self.preset.fog_base,
                    1.0 / falloff,
                ];
                let motion = [
                    self.preset.fog_patch_size.max(0.1),
                    self.preset.fog_patchiness.clamp(0.0, 1.0),
                    self.preset.fog_speed * 0.93,
                    self.preset.fog_speed * 0.37,
                ];
                let edges = fog_patch_edges(self.preset.fog_coverage, self.preset.fog_softness);
                uniforms = uniforms.with_fog(&mesh_fog).with_height_fog(
                    color,
                    [shape[0], shape[1], shape[2], time_sec],
                    motion,
                    edges,
                );
            }
        }

        let lights = self.resolved_point_lights(camera.target);
        let effective_tint = self.preset.apply_night_brightness_tint();
        if self.preset.lighting_enabled {
            uniforms = uniforms.with_blended_lighting(effective_tint, 1.0, &lights);
        } else {
            let _ = effective_tint;
            uniforms = uniforms.with_blended_lighting([1.0, 1.0, 1.0], 0.0, &[]);
            if !lights.is_empty() {
                uniforms = uniforms.with_fire_bounce_lights(&lights);
            }
        }
        uniforms
    }

    fn sun_shadow_config(
        &self,
        camera: &mandrake_view::camera::Camera,
        aspect: f32,
    ) -> Option<SunShadowConfig> {
        if !self.preset.sun_enabled {
            return None;
        }
        if self.preset.sun_intensity <= 0.0 && self.preset.sun_shadow_strength <= 0.0 {
            return None;
        }
        let dir = light_from_angles(self.preset.sun_elevation, self.preset.sun_azimuth);
        let bounds = sun_shadow_bounds_for_camera(camera, aspect, dir);
        Some(SunShadowConfig {
            sun_dir: dir,
            sun_color: self.preset.sun_color,
            sun_intensity: self.preset.sun_intensity,
            sun_shadow_strength: self.preset.sun_shadow_strength,
            sun_softness: mandrake_render::DEFAULT_SUN_SOFTNESS,
            focus: bounds.focus,
            half_x: bounds.half_x,
            half_y: bounds.half_y,
            cam_right_xz: bounds.cam_right_xz,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color_srgb: &wgpu::TextureView,
        color_unorm: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        size: (u32, u32),
        editor_camera: &EditorCamera,
        options: &ViewportDisplayOptions,
        time_sec: f32,
    ) {
        let (width, height) = (size.0.max(1), size.1.max(1));
        let aspect = width as f32 / height as f32;
        let camera = editor_camera.to_camera();

        let uniforms = self.build_scene_uniforms(&camera, aspect, width, height, time_sec);
        self.terrain_renderer.update_uniforms(queue, &uniforms);

        if self.preset.water_enabled
            && let Some(water) = self.water.as_mut()
        {
            water.ensure_reflection_layer(device, (width, height));
            let tick = (time_sec * 30.0).round() as i32;
            if tick != self.last_water_tick {
                water.update(queue, tick);
                self.last_water_tick = tick;
            }
            water.set_wind(queue, f64::from(time_sec), None);
            water.flush_waves(queue);
            self.water_waves_pending = self.water_waves_pending.saturating_sub(1);
        }

        self.ensure_marker_overlay(device, queue, options.marker_mode);
        self.ensure_grid_overlays(device, queue, options);

        let show_models = options.marker_mode.shows_models();
        let mut opaque_draws: Vec<(&wgpu::BindGroup, &ModelMesh)> = Vec::new();
        let mut opaque_bounds: Vec<([f32; 3], f32)> = Vec::new();
        if show_models {
            for draw in &self.placed_models {
                if !draw.invisible
                    && let Some(mesh) = self.model_meshes.get(draw.model_mesh_idx)
                {
                    opaque_draws.push((&draw.bind_group, mesh));
                    opaque_bounds.push(draw.bound_sphere);
                }
            }
        }

        if let Some(sun_cfg) = self.sun_shadow_config(&camera, aspect) {
            self.sun_shadow_map.render_myth2_tfl_with_terrain_vertices(
                Some(device),
                queue,
                encoder,
                &sun_cfg,
                &self.terrain_mesh,
                self.water
                    .as_ref()
                    .and_then(mandrake_render::water::WaterShading::lowered_vertex_buffer),
                &opaque_draws,
                Some(&opaque_bounds),
                &self.billboard_renderer,
                &self.empty_billboard_atlas,
                None,
                0,
                &self.empty_billboard_buf,
                &[],
                0..0,
            );
        } else {
            self.sun_shadow_map.upload_disabled(queue);
        }

        let landscape_bg = if options.show_colormap {
            self.landscape_tex
                .as_ref()
                .map(|t| &t.bind_group)
                .or(Some(&self.untextured_tex.bind_group))
        } else {
            Some(&self.untextured_tex.bind_group)
        };

        let use_enhanced_water = options.show_water
            && self.preset.water_enabled
            && self
                .water
                .as_ref()
                .is_some_and(|w| w.lowered_buffer().is_some())
            && self.terrain_mesh.num_media_indices > 0;

        if use_enhanced_water {
            let water = self.water.as_ref().expect("checked");
            let pre_water_dry = water.is_physical();
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M2 Water Bed Scene Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_srgb,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(self.clear_color),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                water.render_bed(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    landscape_bg,
                );
                if pre_water_dry {
                    water.render_dry(
                        &mut pass,
                        &self.terrain_renderer,
                        &self.terrain_mesh,
                        landscape_bg,
                    );
                    water.render_wet(
                        &mut pass,
                        &self.terrain_renderer,
                        &self.terrain_mesh,
                        landscape_bg,
                    );
                }
            }
            water.capture_ssr_scene(
                Some(device),
                Some(queue),
                encoder,
                Some(color_srgb.texture()),
                depth,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M2 Water Under Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_unorm,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                water.render_under(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    landscape_bg,
                );
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M2 Opaque Water/Models Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_srgb,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if !pre_water_dry {
                    water.render_dry(
                        &mut pass,
                        &self.terrain_renderer,
                        &self.terrain_mesh,
                        landscape_bg,
                    );
                    water.render_wet(
                        &mut pass,
                        &self.terrain_renderer,
                        &self.terrain_mesh,
                        landscape_bg,
                    );
                }
                water.render_surface_depth(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    landscape_bg,
                );
                if !opaque_draws.is_empty() {
                    self.model_renderer.render_opaque_batch(
                        Some(device),
                        &mut pass,
                        &self.terrain_renderer.uniform_bind_group,
                        &opaque_draws,
                    );
                }
            }
        } else {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M2 Plain Terrain/Models Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_srgb,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.terrain_renderer
                .render_terrain_media(&mut pass, &self.terrain_mesh, landscape_bg);
            self.terrain_renderer
                .render_terrain_dry(&mut pass, &self.terrain_mesh, landscape_bg);
            if !opaque_draws.is_empty() {
                self.model_renderer.render_opaque_batch(
                    Some(device),
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &opaque_draws,
                );
            }
        }

        if self.preset.ao_quality.is_enabled() {
            let ao_cfg = GtaoConfig {
                quality: self.preset.ao_quality,
                radius: self.preset.ao_radius.clamp(AO_RADIUS_MIN, AO_RADIUS_MAX),
                strength: self
                    .preset
                    .ao_strength
                    .clamp(AO_STRENGTH_MIN, AO_STRENGTH_MAX),
                ..Default::default()
            };
            self.gtao.prepare(
                device,
                queue,
                depth,
                (width, height),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                &camera,
                ao_cfg,
            );
            if self.gtao.is_active() {
                self.gtao.encode(encoder, color_srgb);
            }
        } else {
            self.gtao.release_targets();
        }

        let prepared_sprites = if show_models
            && let Some(sprites) = self.sprites.as_mut()
            && !sprites.base_instances.is_empty()
        {
            let eye = camera.eye_position();
            let forward = camera.view_axes().2;
            if sprites.last_sort_view != Some((eye, forward)) || sprites.instance_buffer.is_none() {
                sprites.sorted_instances.clear();
                sprites
                    .sorted_instances
                    .extend_from_slice(&sprites.base_instances);
                order_for_sprite_pass_into(
                    &mut sprites.sorted_instances,
                    eye,
                    forward,
                    &mut sprites.sort_scratch,
                    &mut sprites.sort_order,
                );
                let buf = self.billboard_renderer.upload_instances(
                    device,
                    queue,
                    &sprites.sorted_instances,
                );
                sprites.instance_buffer = Some(buf);
                sprites.last_sort_view = Some((eye, forward));
            }
            sprites
                .instance_buffer
                .clone()
                .map(|buf| (buf, sprites.sort_order.sorted.clone()))
        } else {
            None
        };
        let has_sprites = prepared_sprites
            .as_ref()
            .is_some_and(|(_, range)| !range.is_empty());
        let has_overlays = has_sprites
            || options.show_terrain_type
            || options.show_render_grid
            || options.show_physics_grid
            || options.show_media_grid
            || !self.marker_overlay_buf.is_empty()
            || !self.selected_overlay_buf.is_empty();

        if has_overlays {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M2 Billboard & Overlay Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_unorm,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if let (Some(sprites), Some((sprite_buf, sprite_range))) =
                (self.sprites.as_ref(), prepared_sprites.as_ref())
                && !sprite_range.is_empty()
            {
                if sprites.atlas.shard_count() <= 1 {
                    self.billboard_renderer.render_range(
                        &mut pass,
                        Some(&self.terrain_renderer.uniform_bind_group),
                        Some(sprites.atlas.shard_bind_group(0)),
                        sprite_buf,
                        sprite_range.clone(),
                    );
                } else {
                    let mut bound = false;
                    mandrake_render::billboard::for_each_multi_shard_chunk(
                        &sprites.sorted_instances,
                        sprite_range.clone(),
                        false,
                        0,
                        |_| true,
                        |keys, range| {
                            self.billboard_renderer.render_multi_range(
                                device,
                                &mut pass,
                                (!bound).then_some(&self.terrain_renderer.uniform_bind_group),
                                &sprites.atlas,
                                None,
                                keys,
                                sprite_buf,
                                range,
                                false,
                                !bound,
                            );
                            bound = true;
                        },
                    );
                }
            }
            if options.show_terrain_type {
                self.overlay_renderer.draw_triangles(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.terrain_type_buf,
                );
            }
            if options.show_render_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.render_grid_buf,
                );
            }
            if options.show_physics_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.physics_grid_buf,
                );
            }
            if options.show_media_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.media_grid_buf,
                );
            }
            if !self.marker_overlay_buf.is_empty() {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.marker_overlay_buf,
                );
            }
            if !self.selected_overlay_buf.is_empty() {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.selected_overlay_buf,
                );
            }
        }
        let _ = &self.empty_translucent;
    }
}

fn fog_patch_edges(coverage: f32, softness: f32) -> [f32; 4] {
    let at = (1.0 - coverage.clamp(0.0, 1.0)) * 20.0;
    let i = (at.floor() as usize).min(19);
    let t = at - i as f32;
    let middle = NOISE_QUANTILES[i] + (NOISE_QUANTILES[i + 1] - NOISE_QUANTILES[i]) * t;
    let half = softness.clamp(0.01, 1.0) * 0.5;
    [middle - half, 1.0 / (2.0 * half), 0.0, 0.0]
}
