use crate::app::frame_budget::{GpuTimer, Mark};
use crate::fog::MapFog;
use crate::sprite_manager::TEAM_CACHE_FLAG;
use crate::ui_scale::{Sampling, UiFilter};
use mandrake_render::SceneUniforms;
use mandrake_render::{
    BillboardRenderer, ModelMesh, ModelRenderer, ReflectionBatch, ReflectionEdge, TerrainMesh,
    TerrainRenderer, TranslucentBatch, TrianglePassState,
};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FIRE_ANY, BillboardInstance, Category4Step, SpritePassOrder, SpritePassScratch,
    SpriteStep, category4_steps_into, merge_sprite_steps, sprite_category_steps,
};
use std::cell::RefCell;
use std::ops::Range;

thread_local! {
    static SPRITE_PASS_SCRATCH: RefCell<SpritePassScratch> = RefCell::new(SpritePassScratch::default());
}

#[derive(Clone, Copy)]
pub(crate) struct SpriteAtlases<'a> {
    pub(crate) atlas: &'a mandrake_render::TextureAtlas,
    pub(crate) team: Option<&'a mandrake_render::TextureAtlas>,
}

impl<'a> SpriteAtlases<'a> {
    pub(crate) fn for_each_run(
        self,
        instances: &[BillboardInstance],
        range: Range<u32>,
        mut f: impl FnMut(&'a wgpu::BindGroup, Range<u32>),
    ) {
        if range.is_empty() {
            return;
        }
        if self.team.is_none() && self.atlas.shard_count() <= 1 {
            f(self.atlas.shard_bind_group(0), range);
            return;
        }
        let has_team = self.team.is_some();
        let key_of = |idx: u32| -> (bool, u32) {
            instances.get(idx as usize).map_or((false, 0), |b| {
                (has_team && b.flags & TEAM_CACHE_FLAG != 0, b.atlas_shard())
            })
        };
        let bind_group_of = |(is_team, shard): (bool, u32)| -> &'a wgpu::BindGroup {
            match (is_team, self.team) {
                (true, Some(team)) => team.shard_bind_group(shard),
                _ => self.atlas.shard_bind_group(shard),
            }
        };
        let mut run_start = range.start;
        let mut run_key = key_of(run_start);
        for i in (range.start + 1)..range.end {
            let key = key_of(i);
            if key != run_key {
                f(bind_group_of(run_key), run_start..i);
                run_start = i;
                run_key = key;
            }
        }
        f(bind_group_of(run_key), run_start..range.end);
    }
}

#[cfg(test)]
fn atlas_runs(
    instances: &[BillboardInstance],
    range: Range<u32>,
    has_team: bool,
) -> Vec<((bool, u32), Range<u32>)> {
    let mut out: Vec<((bool, u32), Range<u32>)> = Vec::new();
    for i in range {
        let key = instances.get(i as usize).map_or((false, 0), |b| {
            (has_team && b.flags & TEAM_CACHE_FLAG != 0, b.atlas_shard())
        });
        match out.last_mut() {
            Some((k, r)) if *k == key && r.end == i => r.end = i + 1,
            _ => out.push((key, i..i + 1)),
        }
    }
    out
}

pub(crate) struct WorldTargets<'v> {
    pub(crate) color: &'v wgpu::TextureView,
    pub(crate) interface: &'v wgpu::TextureView,
    pub(crate) depth: &'v wgpu::TextureView,
    pub(crate) color_texture: Option<&'v wgpu::Texture>,
}

pub(crate) use mandrake_sprites::frame::finish_sprites_into;
pub(crate) use mandrake_sprites::rules::PassRule;
pub(crate) type ModelDraw<'r> = (&'r wgpu::BindGroup, &'r ModelMesh);
pub(crate) type ModelBoundSphere = ([f32; 3], f32);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PassSkips {
    pub(crate) scene: bool,
    pub(crate) category4: bool,
    pub(crate) opaque: bool,
    pub(crate) sprites: bool,
}

pub(crate) struct WorldDraws<'r> {
    pub(crate) terrain_renderer: &'r TerrainRenderer,
    pub(crate) terrain_mesh: &'r TerrainMesh,
    pub(crate) landscape: Option<&'r wgpu::BindGroup>,
    pub(crate) model_renderer: &'r ModelRenderer,
    pub(crate) billboard_renderer: &'r BillboardRenderer,
    pub(crate) atlases: SpriteAtlases<'r>,
    pub(crate) billboard_buf: &'r wgpu::Buffer,
    pub(crate) billboards: &'r [BillboardInstance],
    pub(crate) sprite_order: &'r SpritePassOrder,
    pub(crate) category2: &'r TranslucentBatch,
    pub(crate) category2_draws: &'r [ModelDraw<'r>],
    pub(crate) reflections: &'r ReflectionBatch,
    pub(crate) reflection_draws: &'r [ModelDraw<'r>],
    pub(crate) soft_edge: Option<&'r ReflectionEdge>,
    pub(crate) water: Option<&'r mandrake_render::water::WaterShading>,
    pub(crate) fire: Option<&'r mandrake_render::fire::FireShading>,
    pub(crate) device: Option<&'r wgpu::Device>,
    pub(crate) queue: Option<&'r wgpu::Queue>,
    pub(crate) point_shadow_atlas: Option<&'r mandrake_render::PointLightShadowAtlas>,
    pub(crate) point_shadows: Option<&'r mandrake_render::SelectedPointShadows>,
    pub(crate) shadow_models: &'r [ModelDraw<'r>],
    pub(crate) shadow_model_bounds: Option<&'r [ModelBoundSphere]>,
    pub(crate) opaque_models: &'r [ModelDraw<'r>],
    pub(crate) translucent: &'r TranslucentBatch,
    pub(crate) translucent_draws: &'r [ModelDraw<'r>],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldPasses {
    pub(crate) rule: PassRule,
    pub(crate) clear: wgpu::Color,
    pub(crate) skip: PassSkips,
}

impl WorldPasses {
    pub(crate) fn order(&self, water: bool) -> PassRule {
        if water { PassRule::Myth2 } else { self.rule }
    }
}

pub(crate) fn finish_sprites(
    billboards: &mut Vec<BillboardInstance>,
    camera: &mandrake_view::camera::Camera,
) -> SpritePassOrder {
    let mut order = SpritePassOrder::default();
    SPRITE_PASS_SCRATCH.with(|cell| {
        if let Ok(mut scratch) = cell.try_borrow_mut() {
            finish_sprites_into(billboards, camera, &mut scratch, &mut order);
        } else {
            let mut scratch = SpritePassScratch::default();
            finish_sprites_into(billboards, camera, &mut scratch, &mut order);
        }
    });
    order
}

pub(crate) fn encode_world(
    encoder: &mut wgpu::CommandEncoder,
    targets: &WorldTargets<'_>,
    draws: &WorldDraws<'_>,
    passes: WorldPasses,
    timer: Option<&GpuTimer>,
) {
    let mark_pass = |pass: &mut wgpu::RenderPass<'_>, mark: Mark| {
        if let Some(timer) = timer {
            timer.mark_in_pass(pass, mark);
        }
    };
    let mark = |encoder: &mut wgpu::CommandEncoder, mark: Mark| {
        if let Some(timer) = timer {
            timer.mark(encoder, mark);
        }
    };
    let scene = &draws.terrain_renderer.uniform_bind_group;
    let rule = passes.order(draws.water.is_some());
    if let (Some(atlas), Some(queue)) = (draws.point_shadow_atlas, draws.queue) {
        if let Some(selected) = draws.point_shadows.filter(|s| !s.is_empty()) {
            atlas.render_myth2_tfl_with_bounds(
                draws.device,
                queue,
                encoder,
                selected,
                draws.terrain_mesh,
                draws.shadow_models,
                draws.shadow_model_bounds,
                draws.billboard_renderer,
                draws.atlases.atlas,
                draws.atlases.team,
                TEAM_CACHE_FLAG,
                draws.billboard_buf,
                draws.billboards,
                0..draws.billboards.len() as u32,
            );
        } else {
            atlas.upload_disabled(queue);
        }
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Scene Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view: targets.color,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(scene_clear(
                        passes.clear,
                        draws.terrain_renderer.config.target_format,
                    )),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        if !passes.skip.scene {
            draws.model_renderer.render_category2(
                &mut pass,
                scene,
                draws.category2,
                draws.category2_draws,
            );
            mark_pass(&mut pass, Mark::Category2);
            match draws.water {
                Some(water) => water.render_bed(
                    &mut pass,
                    draws.terrain_renderer,
                    draws.terrain_mesh,
                    draws.landscape,
                ),
                None => draws.terrain_renderer.render_terrain_media(
                    &mut pass,
                    draws.terrain_mesh,
                    draws.landscape,
                ),
            }
        }
        mark_pass(&mut pass, Mark::Media);
    }
    if !passes.skip.category4 {
        encode_category4(encoder, targets, draws, rule, |encoder| {
            mark(encoder, Mark::SoftEdgeMask);
        });
    }
    if let (Some(water), PassRule::Myth2, false) = (draws.water, rule, passes.skip.scene) {
        let mut pass = begin_opaque_continue(encoder, targets.interface, targets.depth);
        water.render_under(
            &mut pass,
            draws.terrain_renderer,
            draws.terrain_mesh,
            draws.landscape,
        );
    }
    mark(encoder, Mark::Category4);
    {
        let mut pass = match rule {
            PassRule::Myth2 => begin_opaque_continue(encoder, targets.color, targets.depth),
            PassRule::Tfl => begin_depth_cleared(encoder, targets.color, targets.depth),
        };
        let water = match (draws.water, rule, passes.skip.scene) {
            (Some(water), PassRule::Myth2, false) if water.lowered_buffer().is_some() => {
                Some(water)
            }
            _ => None,
        };
        if let Some(water) = water {
            if !passes.skip.opaque {
                water.render_dry(
                    &mut pass,
                    draws.terrain_renderer,
                    draws.terrain_mesh,
                    draws.landscape,
                );
                water.render_wet(
                    &mut pass,
                    draws.terrain_renderer,
                    draws.terrain_mesh,
                    draws.landscape,
                );
            }
            water.render_surface_depth(
                &mut pass,
                draws.terrain_renderer,
                draws.terrain_mesh,
                draws.landscape,
            );
        }
        if !passes.skip.opaque {
            draws.model_renderer.render_opaque_batch(
                draws.device,
                &mut pass,
                scene,
                draws.opaque_models,
            );
        }
        mark_pass(&mut pass, Mark::OpaqueModels);
        if !passes.skip.opaque && water.is_none() {
            draws.terrain_renderer.render_terrain_dry(
                &mut pass,
                draws.terrain_mesh,
                draws.landscape,
            );
        }
        mark_pass(&mut pass, Mark::DryLandscape);
    }
    if !passes.skip.sprites {
        encode_sprite_category(encoder, targets, draws, |pass| {
            mark_pass(pass, Mark::SpriteOccluders);
        });
        if let (Some(fire), Some(device)) = (draws.fire, draws.device) {
            fire.encode_batched(
                device,
                encoder,
                targets.color,
                targets.color_texture,
                targets.depth,
                scene,
                draws.billboard_renderer,
                draws.atlases.atlas,
                draws.atlases.team,
                TEAM_CACHE_FLAG,
                draws.billboard_buf,
                draws.billboards,
                draws.sprite_order,
            );
        }
    }
    mark(encoder, Mark::Sprites);
}

pub(crate) fn scene_clear(linear: wgpu::Color, format: wgpu::TextureFormat) -> wgpu::Color {
    if format.is_srgb() {
        return linear;
    }
    let encode = |c: f64| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    wgpu::Color {
        r: encode(linear.r),
        g: encode(linear.g),
        b: encode(linear.b),
        a: linear.a,
    }
}

fn begin_depth_cleared<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    depth: &'a wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Third Pass (depth cleared)"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    })
}

fn encode_sprite_category(
    encoder: &mut wgpu::CommandEncoder,
    targets: &WorldTargets<'_>,
    draws: &WorldDraws<'_>,
    after_occluders: impl FnOnce(&mut wgpu::RenderPass<'_>),
) {
    let (instances, translucent_batch) = (draws.billboards, draws.translucent);
    let scene_bind_group = &draws.terrain_renderer.uniform_bind_group;
    let models = draws.model_renderer;
    let steps = sprite_category_steps(instances, draws.sprite_order, translucent_batch.keys());
    let steps = match translucent_batch.view_proj() {
        Some(view_proj) => merge_sprite_steps(steps, instances, view_proj, |range| {
            translucent_batch.screen_bounds(range)
        }),
        None => steps,
    };
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Sprite Occluder Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view: targets.color,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        models.render_depth_only_batch(
            draws.device,
            &mut pass,
            scene_bind_group,
            draws.opaque_models,
        );
        draws
            .terrain_renderer
            .render_terrain_occluders(&mut pass, draws.terrain_mesh);
        after_occluders(&mut pass);
    }
    if steps.is_empty() {
        return;
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Sprite Display Pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view: targets.interface,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: targets.depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });
    let mut triangle_state = TrianglePassState::default();
    let skip_fire = draws.fire.is_some();
    let multi_shard_device = draws
        .device
        .filter(|_| draws.atlases.team.is_some() || draws.atlases.atlas.shard_count() > 1);
    let mut billboard_pipeline_bound = false;
    for step in &steps {
        match step {
            SpriteStep::Triangles(range) => {
                billboard_pipeline_bound = false;
                models.render_sprite_triangles(
                    &mut pass,
                    scene_bind_group,
                    translucent_batch,
                    draws.translucent_draws,
                    range.clone(),
                    &mut triangle_state,
                );
            }
            SpriteStep::Billboards(range) if !range.is_empty() => {
                if let Some(device) = multi_shard_device {
                    mandrake_render::billboard::for_each_multi_shard_chunk(
                        instances,
                        range.clone(),
                        draws.atlases.team.is_some(),
                        TEAM_CACHE_FLAG,
                        |b| !skip_fire || (b.flags & BILLBOARD_FLAG_FIRE_ANY) == 0,
                        |keys, run| {
                            draws.billboard_renderer.render_multi_range(
                                device,
                                &mut pass,
                                triangle_state.scene_to_bind(scene_bind_group),
                                draws.atlases.atlas,
                                draws.atlases.team,
                                keys,
                                draws.billboard_buf,
                                run,
                                skip_fire,
                                !billboard_pipeline_bound,
                            );
                            billboard_pipeline_bound = true;
                        },
                    );
                } else {
                    draws
                        .atlases
                        .for_each_run(instances, range.clone(), |atlas, run| {
                            draws.billboard_renderer.render_range_with_fire_skip(
                                &mut pass,
                                triangle_state.scene_to_bind(scene_bind_group),
                                Some(atlas),
                                draws.billboard_buf,
                                run,
                                skip_fire,
                            );
                        });
                    billboard_pipeline_bound = false;
                }
            }
            SpriteStep::Interface(range) if !range.is_empty() => {
                billboard_pipeline_bound = false;
                draws.billboard_renderer.render_interface_range(
                    &mut pass,
                    triangle_state.scene_to_bind(scene_bind_group),
                    draws.billboard_buf,
                    range.clone(),
                )
            }
            SpriteStep::Billboards(_) | SpriteStep::Interface(_) => {}
        }
    }
}

fn encode_category4(
    encoder: &mut wgpu::CommandEncoder,
    targets: &WorldTargets<'_>,
    draws: &WorldDraws<'_>,
    rule: PassRule,
    after_mask: impl FnOnce(&mut wgpu::CommandEncoder),
) {
    let uniform_bind_group = &draws.terrain_renderer.uniform_bind_group;
    let mut steps = SPRITE_PASS_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.category4_steps))
            .unwrap_or_default()
    });
    category4_steps_into(draws.sprite_order, draws.reflections.keys(), &mut steps);
    if !steps.is_empty()
        && let Some(edge) = draws.soft_edge
    {
        let mask = match rule {
            PassRule::Myth2 => ReflectionEdge::encode_mask,
            PassRule::Tfl => ReflectionEdge::encode_mask_depth_cleared,
        };
        mask(
            edge,
            encoder,
            uniform_bind_group,
            draws.terrain_mesh,
            targets.depth,
        );
    }
    after_mask(encoder);
    let layer = draws.water.and_then(|w| w.reflection_layer());
    if !steps.is_empty() || layer.is_some() {
        let edge = draws.soft_edge.map(ReflectionEdge::bind_group);
        let mut pass = match layer {
            Some(view) => begin_cleared_layer(encoder, view, targets.depth),
            None => begin_opaque_continue(encoder, targets.interface, targets.depth),
        };
        for step in steps.iter().cloned() {
            match step {
                Category4Step::Billboards(range) => {
                    let water_handles = draws.water.is_some_and(|w| w.reflection_layer().is_some());
                    let multi_device = draws.device.filter(|_| {
                        !water_handles
                            && (draws.atlases.team.is_some()
                                || draws.atlases.atlas.shard_count() > 1)
                    });
                    if let Some(device) = multi_device {
                        mandrake_render::billboard::for_each_multi_shard_chunk(
                            draws.billboards,
                            range,
                            draws.atlases.team.is_some(),
                            TEAM_CACHE_FLAG,
                            |_| true,
                            |keys, run| {
                                draws.billboard_renderer.render_multi_reflections(
                                    device,
                                    &mut pass,
                                    uniform_bind_group,
                                    draws.atlases.atlas,
                                    draws.atlases.team,
                                    keys,
                                    draws.billboard_buf,
                                    run,
                                    edge,
                                );
                            },
                        );
                    } else {
                        draws
                            .atlases
                            .for_each_run(draws.billboards, range, |atlas, run| {
                                let split = draws.water.is_some_and(|w| {
                                    w.render_category4_billboards(
                                        &mut pass,
                                        draws.billboard_renderer,
                                        uniform_bind_group,
                                        Some(atlas),
                                        draws.billboard_buf,
                                        run.clone(),
                                        edge,
                                        false,
                                    )
                                });
                                if !split {
                                    draws.billboard_renderer.render_reflections(
                                        &mut pass,
                                        uniform_bind_group,
                                        Some(atlas),
                                        draws.billboard_buf,
                                        run,
                                        edge,
                                    );
                                }
                            });
                    }
                }
                Category4Step::Triangles(range) => {
                    draws.model_renderer.render_reflection_triangles(
                        &mut pass,
                        uniform_bind_group,
                        draws.reflections,
                        draws.reflection_draws,
                        range,
                        edge,
                    )
                }
            }
        }
        drop(pass);
        if let Some((water, (color, height))) = draws
            .water
            .and_then(|w| w.submerged_layer().map(|views| (w, views)))
        {
            let mut pass = begin_submerged_layer(encoder, color, height, targets.depth);
            for step in steps.iter().cloned() {
                if let Category4Step::Billboards(range) = step {
                    draws
                        .atlases
                        .for_each_run(draws.billboards, range, |atlas, run| {
                            water.render_category4_billboards(
                                &mut pass,
                                draws.billboard_renderer,
                                uniform_bind_group,
                                Some(atlas),
                                draws.billboard_buf,
                                run,
                                None,
                                true,
                            );
                        });
                }
            }
        }
    }
    steps.clear();
    SPRITE_PASS_SCRATCH.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut()
            && steps.capacity() > s.category4_steps.capacity()
        {
            s.category4_steps = steps;
        }
    });
}

fn begin_submerged_layer<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    color: &'a wgpu::TextureView,
    height: &'a wgpu::TextureView,
    depth_view: &'a wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    let attachment = |view| {
        Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })
    };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Water Submerged Layer Pass"),
        color_attachments: &[attachment(color), attachment(height)],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    })
}

fn begin_cleared_layer<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    depth_view: &'a wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Water Reflection Layer Pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    })
}

pub(crate) fn begin_opaque_continue<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    depth_view: &'a wgpu::TextureView,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Opaque Scene Pass (continued)"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    })
}

pub(crate) struct BarTargets<'a> {
    pub(crate) device: &'a wgpu::Device,
    pub(crate) queue: &'a wgpu::Queue,
    pub(crate) overlay: &'a mut mandrake_render::OverlayRenderer,
    pub(crate) scaler: &'a mut mandrake_render::InterfaceScaler,
    pub(crate) view: &'a wgpu::TextureView,
    pub(crate) window: (u32, u32),
}

pub(crate) fn encode_bars(
    to: BarTargets<'_>,
    encoder: &mut wgpu::CommandEncoder,
    (ui, filter): (
        &crate::ui_scale::UiScale,
        mandrake_view::interface_picture::InterfaceFilter,
    ),
    draws: &[mandrake_render::OverlayDraw<'_>],
    dialog: &mut Option<&mut dyn mandrake_render::DrawInterface>,
) {
    let BarTargets {
        device,
        queue,
        overlay,
        scaler,
        view,
        window,
    } = to;
    if !(ui.is_scaled() && ui.window == window) {
        overlay.encode(device, queue, encoder, view, window, draws);
        return;
    }
    let dialog = dialog.take();
    let had_dialog = dialog.is_some();
    if !had_dialog && let Some(cached_content) = scaler.cached_layer_content(ui.logical, draws) {
        scaler.composite_content(queue, encoder, view, window, filter, cached_content);
        return;
    }
    let layer = scaler.layer_view(device, ui.logical);
    overlay.encode_cleared(device, queue, encoder, layer, ui.logical, draws);
    if let Some(dialog) = dialog {
        dialog.draw(&mut mandrake_render::InterfaceFrame {
            device,
            queue,
            encoder,
            target: layer,
            format: overlay.format,
            size: ui.logical,
        });
    }
    if had_dialog {
        scaler.invalidate_layer_cache();
        scaler.composite(queue, encoder, view, window, filter);
    } else {
        scaler.set_layer_cache(draws);
        let content = scaler
            .cached_layer_content(ui.logical, draws)
            .unwrap_or(&[]);
        scaler.composite_content(queue, encoder, view, window, filter, content);
    }
}

#[cfg(test)]
pub(crate) fn encode_interface_pass(
    encoder: &mut wgpu::CommandEncoder,
    interface_view: &wgpu::TextureView,
    depth_view: &wgpu::TextureView,
    billboard_renderer: &BillboardRenderer,
    uniform_bind_group: &wgpu::BindGroup,
    billboard_buf: &wgpu::Buffer,
    ranges: &[core::ops::Range<u32>],
) {
    if ranges.iter().all(|r| r.is_empty()) {
        return;
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Interface Pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            depth_slice: None,
            view: interface_view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });
    for (i, range) in ranges.iter().filter(|r| !r.is_empty()).enumerate() {
        billboard_renderer.render_interface_range(
            &mut pass,
            (i == 0).then_some(uniform_bind_group),
            billboard_buf,
            range.clone(),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WorldFiltering {
    Myth2 {
        sampling: Sampling,
        sprite_filter: Option<UiFilter>,
    },
}

impl WorldFiltering {
    pub(crate) fn tfl(sampling: Sampling, sprite_filter: Option<UiFilter>) -> Self {
        Self::Myth2 {
            sampling,
            sprite_filter,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SceneLighting<'a> {
    pub(crate) ambient_tint: [f32; 3],
    pub(crate) enabled: bool,
    pub(crate) lights: &'a [mandrake_render::PointLight],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldLook<'a> {
    pub(crate) filtering: WorldFiltering,
    pub(crate) fog: Option<(&'a MapFog, f32)>,
    pub(crate) lighting: Option<SceneLighting<'a>>,
    pub(crate) fire_lights: &'a [mandrake_render::PointLight],
    pub(crate) point_shadows_enabled: bool,
}

pub(crate) fn select_world_point_shadows(
    uniforms: &SceneUniforms,
    camera_target: [f32; 3],
    enabled: bool,
    ground_height_fn: impl Fn(f32, f32) -> f32,
) -> mandrake_render::SelectedPointShadows {
    if !enabled {
        return mandrake_render::SelectedPointShadows::empty();
    }
    let active = (uniforms.light_params[0] as usize).min(mandrake_render::MAX_LIGHTS);
    if active == 0 {
        return mandrake_render::SelectedPointShadows::empty();
    }
    mandrake_render::select_shadowed_lights(
        &uniforms.lights[..active],
        camera_target,
        mandrake_render::MAX_SHADOWED_POINT_LIGHTS,
        ground_height_fn,
    )
}

pub(crate) fn world_uniforms(
    camera: &mandrake_view::camera::Camera,
    (width, height): (u32, u32),
    look: &WorldLook<'_>,
) -> SceneUniforms {
    let uniforms = SceneUniforms::from_camera(camera, width as f32 / height as f32)
        .with_viewport(width, height);
    let WorldFiltering::Myth2 {
        sampling,
        sprite_filter,
    } = look.filtering;
    let uniforms = crate::ui_scale::with_world_sampling(uniforms, sampling, sprite_filter);
    let uniforms = match look.fog {
        Some((fog, seconds)) => fog.apply(uniforms, seconds),
        None => uniforms,
    };
    let uniforms = match look.lighting {
        Some(l) => uniforms.with_lighting(l.ambient_tint, l.enabled, l.lights),
        None => uniforms,
    };
    uniforms.with_fire_bounce_lights(look.fire_lights)
}

pub(crate) fn scale_bars(bars: (i32, i32), native: (u32, u32), scaled: (u32, u32)) -> (i32, i32) {
    if native == scaled || native.1 == 0 {
        return bars;
    }
    let sy = scaled.1 as f32 / native.1 as f32;
    (
        (bars.0 as f32 * sy).round() as i32,
        (bars.1 as f32 * sy).round() as i32,
    )
}

pub(crate) fn scale_pixel_rect(
    rect: mandrake_view::selection::PixelRect,
    native: (u32, u32),
    scaled: (u32, u32),
) -> mandrake_view::selection::PixelRect {
    if native == scaled || native.0 == 0 || native.1 == 0 {
        return rect;
    }
    let sx = scaled.0 as f32 / native.0 as f32;
    let sy = scaled.1 as f32 / native.1 as f32;
    mandrake_view::selection::PixelRect::new(
        (rect.left as f32 * sx).round() as i32,
        (rect.top as f32 * sy).round() as i32,
        (rect.right as f32 * sx).round() as i32,
        (rect.bottom as f32 * sy).round() as i32,
    )
}

pub(crate) fn create_depth_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> wgpu::TextureView {
    let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Depth Texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    depth_texture.create_view(&wgpu::TextureViewDescriptor::default())
}

#[cfg(test)]
mod team_cache_tests {
    use super::*;

    #[test]
    fn a_range_splits_by_texture_in_order() {
        let mut instances = vec![BillboardInstance::default(); 6];
        instances[2].flags |= TEAM_CACHE_FLAG;
        instances[3].flags |= TEAM_CACHE_FLAG;
        instances[5].flags |= TEAM_CACHE_FLAG;
        assert_eq!(
            atlas_runs(&instances, 1..6, true),
            vec![
                ((false, 0), 1..2),
                ((true, 0), 2..4),
                ((false, 0), 4..5),
                ((true, 0), 5..6),
            ]
        );
        assert_eq!(atlas_runs(&instances, 0..2, true), vec![((false, 0), 0..2)]);
    }

    #[test]
    fn a_range_splits_by_atlas_shard_and_team_in_order() {
        let mut instances = vec![BillboardInstance::default(); 7];
        instances[1] = instances[1].with_atlas_shard(2);
        instances[2] = instances[2].with_atlas_shard(2);
        instances[3] = instances[3].with_atlas_shard(1);
        instances[4].flags |= TEAM_CACHE_FLAG;
        instances[5] = instances[5].with_atlas_shard(1);
        instances[5].flags |= TEAM_CACHE_FLAG;
        assert_eq!(
            atlas_runs(&instances, 0..7, true),
            vec![
                ((false, 0), 0..1),
                ((false, 2), 1..3),
                ((false, 1), 3..4),
                ((true, 0), 4..5),
                ((true, 1), 5..6),
                ((false, 0), 6..7),
            ]
        );
    }

    #[test]
    fn point_shadows_toggle_and_light_index_alignment() {
        let camera = mandrake_view::camera::Camera::new([10.0, 0.0, 10.0], 15.0, 0.0, 0.7);
        let torch = mandrake_render::PointLight {
            pos: [11.0, 0.1, 10.0, 10.0],
            color: [1.0, 0.65, 0.2, 1.35],
        };
        let fire_bounce = mandrake_render::PointLight {
            pos: [15.0, 0.2, 10.0, 8.0],
            color: [1.0, 0.5, 0.15, 1.8],
        };

        let look_off = WorldLook {
            filtering: WorldFiltering::Myth2 {
                sampling: Sampling::Software,
                sprite_filter: None,
            },
            fog: None,
            lighting: Some(SceneLighting {
                ambient_tint: [0.3, 0.35, 0.45],
                enabled: true,
                lights: &[torch],
            }),
            fire_lights: &[fire_bounce],
            point_shadows_enabled: false,
        };
        let u_off = world_uniforms(&camera, (1024, 768), &look_off);
        let sel_off = select_world_point_shadows(&u_off, camera.target, false, |_, _| 0.0);
        assert!(sel_off.is_empty());
        assert_eq!(sel_off.uniforms.meta[0], 0);

        let look_merged = WorldLook {
            point_shadows_enabled: true,
            ..look_off
        };
        let u_merged = world_uniforms(&camera, (1024, 768), &look_merged);
        assert_eq!(u_merged.light_params[0], 2);
        let sel_merged = select_world_point_shadows(&u_merged, camera.target, true, |_, _| 0.0);
        assert_eq!(sel_merged.count, 2);
        assert_eq!(sel_merged.uniforms.meta[0], 2);
        let slot0 = sel_merged.uniforms.slot_for_light(0).unwrap();
        let slot1 = sel_merged.uniforms.slot_for_light(1).unwrap();
        assert_ne!(slot0, slot1);
        assert!((sel_merged.selected[slot0].origin[0] - torch.pos[0]).abs() < 1e-5);
        assert!((sel_merged.selected[slot1].origin[0] - fire_bounce.pos[0]).abs() < 1e-5);
        assert!(
            (sel_merged.selected[slot0].origin[1]
                - mandrake_render::point_shadow::POINT_SHADOW_GROUND_LIFT)
                .abs()
                < 1e-5
        );

        let look_day_fire = WorldLook {
            filtering: WorldFiltering::Myth2 {
                sampling: Sampling::Software,
                sprite_filter: None,
            },
            fog: None,
            lighting: Some(SceneLighting {
                ambient_tint: [1.0, 1.0, 1.0],
                enabled: false,
                lights: &[],
            }),
            fire_lights: &[fire_bounce],
            point_shadows_enabled: true,
        };
        let u_day_fire = world_uniforms(&camera, (1024, 768), &look_day_fire);
        assert_eq!(u_day_fire.ambient_tint[3], 0.0);
        assert_eq!(u_day_fire.light_params[0], 1);
        assert_eq!(u_day_fire.light_params[1], 1);
        let sel_day = select_world_point_shadows(&u_day_fire, camera.target, true, |_, _| 1.0);
        assert_eq!(sel_day.count, 1);
        assert_eq!(sel_day.uniforms.slot_for_light(0), Some(0));
        assert!(
            (sel_day.selected[0].origin[1]
                - (1.0 + mandrake_render::point_shadow::POINT_SHADOW_GROUND_LIFT))
                .abs()
                < 1e-5
        );
    }
}
