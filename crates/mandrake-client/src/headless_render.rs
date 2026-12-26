use crate::corpse;
use crate::headless::{
    HeadlessDrag, HeadlessInterface, HeadlessMarkers, UnitTickRecord, run_headless_drag,
    write_unit_draw_log,
};
use crate::hud;
use crate::interface_setup::world_frame;
use crate::media;
use crate::minimap;
use crate::model_instances::log_region_culled_surfaces;
use crate::myth2_rig::{
    Myth2RenderRig, RigBuildMode, RigBuildSpec, RigFrame, RigLandscapeMode, RigTargets,
    SingleFrameBuild,
};
use crate::particles;
use crate::projectile_local;
use crate::projfx_log;
use crate::region_view::{minimap_outline, view_bars};
use crate::render_passes::{
    BarTargets, PassRule, PassSkips, WorldPasses, WorldTargets, scale_bars, scale_pixel_rect,
};
use crate::scenery;
use crate::ui_scale;
use crate::unit_anim;
use crate::unit_anim::UnitAnimator;
use crate::world_assembly::LocalOverlays;
use mandrake_common::LocalRandom;
use mandrake_render::{BillboardRenderer, OverlayRenderer};
use mandrake_sim::Simulation;
use mandrake_tag::collection::TerrainTexture;
use mandrake_tag::{InterfaceColorTable, MeshConnectorList, MeshTag, TagArchive};
use mandrake_view::camera::Camera;
use std::path::Path;
use tracing::{debug, info};

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_headless_frame(
    mesh_tag: &MeshTag,
    connectors: &MeshConnectorList,
    (texture, water_color_texture, detail): (
        Option<&TerrainTexture>,
        Option<&TerrainTexture>,
        Option<&mandrake_render::detail::LandscapeDetail>,
    ),
    archive: &TagArchive,
    large_archive: Option<&TagArchive>,
    sim: &mut Simulation,
    width: u32,
    height: u32,
    camera: &Camera,
    output_path: &Path,
    ticks: u32,
    ticks_without_engine: u32,
    projfx_log: Option<projfx_log::ProjfxLog>,
    unit_states: &[UnitTickRecord],
    start_motions: unit_anim::UnitMotions,
    unit_draw_log: Option<&Path>,
    fraction: i32,
    interface_colors: Option<&InterfaceColorTable>,
    scenery_objects: &scenery::SceneryObjects,
    band_drag: Option<HeadlessDrag>,
    engine_idle: Option<unit_anim::EngineIdleModel>,
    interface: HeadlessInterface,
    hud: Option<&hud::Hud>,
    minimap: Option<&minimap::Minimap>,
    translucent_bars: bool,
    markers: HeadlessMarkers<'_>,
    (ui, ui_filter): (ui_scale::UiScale, ui_scale::UiFilter),
    (
        sampling,
        sprite_filter,
        fog,
        lighting,
        reflection_soft_edge,
        water_settings,
        fire_enhanced,
        fire_state,
    ): (
        ui_scale::Sampling,
        Option<ui_scale::UiFilter>,
        &crate::fog::MapFog,
        crate::lighting::MapLighting,
        bool,
        Option<&mandrake_view::water::WaterSettings>,
        bool,
        &mut crate::fire_fx::FireFxState,
    ),
    particle_field: Option<&particles::ParticleField>,
    local_projectiles: Option<&projectile_local::LocalProjectiles>,
    landscape_edits: &[corpse::LandscapeEdit],
    mesh_ripple: crate::mesh_ripple::MeshRipple,
    (ten_bit, resolution_scale, ao_config): (bool, f32, mandrake_render::GtaoConfig),
    (hd_sprites, hd_sprite_packs): (bool, &[std::sync::Arc<TagArchive>]),
    m3_map: Option<&crate::m3_in_m2_adapter::LoadedM3InM2>,
    (dev_console, console_prompt_tags): (
        Option<&crate::dev_console::DevConsole>,
        Option<&crate::command_bar::PromptTags>,
    ),
) -> anyhow::Result<()> {
    let camera = &crate::screenshot::frame_camera(camera);
    pollster::block_on(async {
        let (device, queue) = headless_device("Headless Device").await?;
        let scene_format = if ten_bit {
            mandrake_render::CANVAS_FORMAT
        } else {
            wgpu::TextureFormat::Rgba8UnormSrgb
        };
        let interface_format = BillboardRenderer::interface_view_format(scene_format);
        let local_time = media::local_time(ticks);

        let mut rig = Myth2RenderRig::new(
            device,
            queue,
            RigBuildSpec {
                output_size: (width, height),
                scene_format,
                interface_format,
                resolution_scale,
                reflection_soft_edge,
                fire_enhanced,
                ao_config,
                sun_shadow_strength: lighting.sun.map(|s| s.shadow_strength),
                water: water_settings,
                terrain_texture: texture,
                water_color_texture,
                landscape_detail: detail,
                detail_textures: false,
                detail_packs: &[],
                hd_sprites,
                hd_sprite_packs,
                async_streaming: false,
                stream_budget_mb: crate::args::DEFAULT_STREAM_BUDGET_MB,
                archive,
                large_archive,
                mesh_tag,
                connectors,
                interface_collection: markers.collection,
                interface_colors: interface_colors.cloned(),
                scenery_objects: scenery_objects.clone(),
                sim,
                camera_eye: camera.eye_position(),
                mode: RigBuildMode::SingleFrame(Box::new(SingleFrameBuild {
                    ticks,
                    ticks_without_engine,
                    mesh_ripple,
                    projfx_log,
                })),
                progress: None,
                m3_map,
            },
            None,
        );
        info!(
            "Media surface: {} animated vertices",
            rig.terrain_mesh.media_vertices().len()
        );
        rig.sync_media_now(local_time);
        if let Some(water) = rig.water.as_mut() {
            water.update(&rig.queue, local_time);
        }

        let scenery = rig.single_frame_scenery(
            mesh_tag,
            connectors,
            sim,
            local_time,
            camera.eye_position(),
            fraction,
        );

        let mut unit_animator = UnitAnimator::with_engine_idle(engine_idle);
        unit_animator.seed_motions(start_motions);
        let mut draw_log = unit_draw_log
            .map(|p| std::fs::File::create(p).map(std::io::BufWriter::new))
            .transpose()?;
        for (t, tick) in unit_states.iter().enumerate() {
            unit_animator.replay_tick(tick.engine.clone(), tick.motions.clone());
            unit_animator.tick(tick.states.iter().copied(), &rig.sprite_mgr.unit_visuals);
            if let Some(out) = draw_log.as_mut() {
                write_unit_draw_log(
                    out,
                    t as u32 + 1,
                    sim,
                    (camera, (width, height)),
                    &unit_animator,
                    &rig.sprite_mgr,
                )?;
            }
        }
        unit_animator.set_fraction(fraction);

        let band = band_drag.and_then(|drag| {
            let (bounds, ids) = run_headless_drag(
                drag,
                sim,
                mesh_tag,
                camera,
                (width, height),
                &rig.sprite_mgr,
                &unit_animator,
                (view_bars(&ui), local_time),
            );
            for unit in sim.units.values_mut() {
                unit.selected = ids.contains(&unit.id);
            }
            info!(
                "Band drag {:?} -> {:?}: band {bounds:?}, {} unit(s) selected",
                drag.from,
                drag.to,
                ids.len()
            );
            bounds
        });

        rig.update_team_cache(sim);
        let iface = interface.view(
            sim,
            camera,
            (width, height),
            &rig.sprite_mgr,
            &unit_animator,
        );
        let world = crate::world_view::myth2::drawn_world(sim, &unit_animator, &rig.sprite_mgr);
        let scene_size = rig.scene_size((width, height));
        let fire_time = ticks as f32 / 30.0;
        let target = Offscreen::new(
            &rig.device,
            (width, height),
            rig.billboard_renderer.interface_format,
        );
        let mut encoder = rig
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Offscreen Render Encoder"),
            });
        let mut lightning_random = LocalRandom::new(0);
        let wind = sim.engine.wind.as_ref().map(|w| w.velocity);

        let world_output = rig.prepare_and_encode_world(
            &mut encoder,
            RigFrame {
                mesh_tag,
                sim,
                world: &world,
                camera,
                scene_size,
                bars: scale_bars(view_bars(&ui), (width, height), scene_size),
                animator: &unit_animator,
                interface: &iface,
                local_time,
                band: band.map(|b| scale_pixel_rect(b, (width, height), scene_size)),
                gesture: None,
                markers: markers.sprites,
                particles: particle_field,
                local_projectiles,
                local_overlays: LocalOverlays::Whole,
                sampling,
                sprite_filter,
                fog: (fog, fog.seconds_now()),
                lighting,
                fire_time,
                fire_paused: false,
                fire_state: Some(fire_state),
                scenery,
                lightning_random: &mut lightning_random,
                landscape: RigLandscapeMode::Whole {
                    texture,
                    water_color_texture,
                    water_settings,
                    edits: landscape_edits,
                },
                m3_lightmap: m3_map.map(|m| &m.visuals.lightmap),
            },
            RigTargets {
                fallback: target.views(),
                dst_color: &target.color,
            },
            Myth2RenderRig::default_world_passes(
                wgpu::Color {
                    r: 0.1,
                    g: 0.15,
                    b: 0.22,
                    a: 1.0,
                },
                PassSkips::default(),
            ),
            None,
            &mut None,
            |myth2, scene, world_targets, landscape_bg, water, fire, scaled| {
                if let Some(r) = scene.view_region.as_ref() {
                    debug!(
                        "View region rows {}..{}: {:?}",
                        r.first_row, r.last_row, r.spans
                    );
                    log_region_culled_surfaces(
                        myth2.model_instances,
                        myth2.model_meshes,
                        camera,
                        width as f32 / height as f32,
                        mesh_tag,
                        r,
                    );
                }
                if let Some(frames) = std::env::var("M2_WATER_TIMING")
                    .or_else(|_| std::env::var("M2_FIRE_TIMING"))
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|_| myth2.device.features().contains(water_timing_features()))
                {
                    let set = myth2.device.create_query_set(&wgpu::QuerySetDescriptor {
                        label: Some("Water Timing"),
                        ty: wgpu::QueryType::Timestamp,
                        count: 3,
                    });
                    let resolve = myth2.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Water Timing Resolve"),
                        size: 24,
                        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    });
                    let read = myth2.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Water Timing Read"),
                        size: 24,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let period = f64::from(myth2.queue.get_timestamp_period()) / 1.0e6;
                    let (mut steps, mut worlds, mut cpu) = (Vec::new(), Vec::new(), Vec::new());
                    let turn = std::env::var("M2_WATER_TIMING_TURN")
                        .ok()
                        .and_then(|v| v.parse::<f64>().ok());
                    for frame_index in 0..frames {
                        let mut timing_encoder =
                            myth2.device.create_command_encoder(&Default::default());
                        timing_encoder.write_timestamp(&set, 0);
                        let started = std::time::Instant::now();
                        if let Some(water) = water.as_mut() {
                            water.ensure_reflection_layer(myth2.device, scene_size);
                            let seconds = f64::from(frame_index) / 60.0;
                            let frame_wind = match turn {
                                Some(d) => {
                                    let [x, y, z] = wind.unwrap_or([1 << 15, 0, 0]);
                                    let (s, c) =
                                        (f64::from(frame_index) * d).to_radians().sin_cos();
                                    let (x, y) = (f64::from(x), f64::from(y));
                                    Some([(x * c - y * s) as i32, (x * s + y * c) as i32, z])
                                }
                                None => wind,
                            };
                            water.set_wind(myth2.queue, seconds, frame_wind);
                            water.step_ripples(myth2.queue, &mut timing_encoder, 1.0 / 60.0, &[]);
                        }
                        if let Some(fire) = fire.as_mut() {
                            fire.ensure_targets(
                                myth2.device,
                                myth2.queue,
                                scene_size,
                                world_targets.color_texture.map(wgpu::Texture::format),
                            );
                            fire.update(
                                myth2.queue,
                                mandrake_render::fire::FireUniforms::new(
                                    fire_time + frame_index as f32 / 60.0,
                                    camera.near,
                                    camera.far,
                                ),
                                &scene.fire_embers,
                                &scene.fire_distortions,
                            );
                        }
                        cpu.push(started.elapsed().as_secs_f64() * 1000.0);
                        timing_encoder.write_timestamp(&set, 1);
                        scene.encode(
                            myth2,
                            &mut timing_encoder,
                            world_targets,
                            landscape_bg,
                            water.as_ref(),
                            fire.as_ref(),
                            WorldPasses {
                                rule: PassRule::Myth2,
                                clear: wgpu::Color::BLACK,
                                skip: PassSkips::default(),
                            },
                            None,
                        );
                        if let Some(s) = scaled {
                            s.blit(&mut timing_encoder, &target.color);
                        }
                        timing_encoder.write_timestamp(&set, 2);
                        timing_encoder.resolve_query_set(&set, 0..3, &resolve, 0);
                        timing_encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, 24);
                        myth2.queue.submit([timing_encoder.finish()]);
                        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
                        let _ = myth2.device.poll(wgpu::PollType::wait_indefinitely());
                        if let Ok(mapped) = read.slice(..).get_mapped_range() {
                            let t: Vec<u64> = mapped
                                .chunks(8)
                                .map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default()))
                                .collect();
                            drop(mapped);
                            read.unmap();
                            if frame_index >= 10 {
                                steps.push(t[1].saturating_sub(t[0]) as f64 * period);
                                worlds.push(t[2].saturating_sub(t[1]) as f64 * period);
                            }
                        }
                    }
                    let median = |v: &mut Vec<f64>| {
                        v.sort_by(f64::total_cmp);
                        v.get(v.len() / 2).copied().unwrap_or(0.0)
                    };
                    eprintln!(
                        "water timing {width}x{height}, {} frames: water steps {:.4} ms, world {:.4} ms (GPU medians), water CPU {:.4} ms (max {:.4})",
                        worlds.len(),
                        median(&mut steps),
                        median(&mut worlds),
                        median(&mut cpu),
                        cpu.last().copied().unwrap_or(0.0)
                    );
                }
                if let Some(water) = water.as_mut() {
                    water.ensure_reflection_layer(myth2.device, scene_size);
                    water.set_wind(myth2.queue, f64::from(ticks) / 30.0, wind);
                    water.flush_waves(myth2.queue);
                    water.set_wind(myth2.queue, f64::from(ticks) / 30.0, wind);
                }
            },
        );
        let (region_view, view_region) = (
            world_output.region_view.as_ref(),
            world_output.view_region.as_ref(),
        );
        let interface_view = &target.interface;

        let ingame_fade = sim.engine.ingame_fade.overlay();
        let open_console = dev_console.filter(|c| c.is_open());
        if hud.is_some() || open_console.is_some() {
            let mut overlay =
                OverlayRenderer::new(&rig.device, rig.billboard_renderer.interface_format);
            let mut scaler = mandrake_render::InterfaceScaler::new(&rig.device, overlay.format);
            let mut map_images = minimap::MinimapImages::default();
            let mut map_draws = Vec::new();
            let mut draws = Vec::new();
            let mut images = hud::HudImages::default();
            if let Some(hud) = hud {
                images.update(&overlay, &rig.device, &rig.queue, hud);
                let map_frame = minimap.and_then(|mm| {
                    let outline = minimap_outline(
                        camera,
                        mesh_tag,
                        rig.sprite_mgr.scenery_objects.media.as_deref(),
                        region_view.zip(view_region),
                    );
                    info!(
                        "Overhead map outline: from {:?} to {:?} polygon {:?}",
                        outline.from, outline.to, outline.polygon
                    );
                    if let Ok(dir) = std::env::var("MYTH2_MINIMAP_DUMP") {
                        let lines: Vec<String> = mm
                            .map
                            .outline_segments(&outline)
                            .iter()
                            .map(|(a, b)| format!("L p0 {},{} p1 {},{}", a.0, a.1, b.0, b.1))
                            .collect();
                        let _ = std::fs::write(
                            Path::new(&dir).join(format!("outline.t{ticks}.txt")),
                            lines.join("\n") + "\n",
                        );
                    }
                    map_images.update(&overlay, &rig.device, &rig.queue, &mm.map);
                    mm.map
                        .draws(&outline, world_frame(ui.logical.0, ui.logical.1).1)
                });
                map_draws = map_frame
                    .as_ref()
                    .map(|f| map_images.draws(f))
                    .unwrap_or_default();
                draws.extend(images.console_draws());
                draws.extend(images.score_draws());
                draws.extend(images.key_binding_draws());
                draws.extend(images.draws(hud, translucent_bars));
            }
            let mut dev_console_renderer = crate::dev_console::DevConsoleRenderer::new();
            if let Some(console) = open_console {
                let prompt_tags = hud.and_then(|h| h.prompt_tags()).or(console_prompt_tags);
                let (font, locale) =
                    prompt_tags.map_or((None, None), |t| (Some(&t.family), Some(&t.locale)));
                let top_bar_height = hud.map_or(0, |h| h.status.rect.bottom.max(0));
                let status =
                    crate::dev_console::ConsoleStatus::new("Myth II", mesh_tag.mesh_id.as_str());
                dev_console_renderer.update(
                    &overlay,
                    &rig.device,
                    &rig.queue,
                    ui.logical.0 as i32,
                    ui.logical.1 as i32,
                    top_bar_height,
                    console,
                    status,
                    font,
                    locale,
                );
                draws.extend(dev_console_renderer.draws(console, true));
            }
            let fade =
                ingame_fade.map(|_| mandrake_render::ScreenFade::new(&rig.device, overlay.format));
            crate::app::render::encode_hud_with_ingame_fade(
                BarTargets {
                    device: &rig.device,
                    queue: &rig.queue,
                    overlay: &mut overlay,
                    scaler: &mut scaler,
                    view: interface_view,
                    window: (width, height),
                },
                &mut encoder,
                fade.as_ref(),
                (&ui, ui_filter.into()),
                &map_draws,
                &draws,
                ingame_fade,
            );
        } else if let Some((color, alpha)) = ingame_fade {
            let fade = mandrake_render::ScreenFade::new(
                &rig.device,
                rig.billboard_renderer.interface_format,
            );
            fade.encode_color(&rig.queue, &mut encoder, interface_view, color, alpha);
        }

        let unpadded = target.read(&rig.device, &rig.queue, encoder)?;

        if ten_bit {
            let rgba = crate::screenshot::canvas_to_ten_bit_rgba16(&unpadded);
            image::ImageBuffer::<image::Rgba<u16>, _>::from_raw(width, height, rgba)
                .ok_or_else(|| anyhow::anyhow!("a {width}x{height} frame's pixels"))?
                .save(output_path)?;
        } else {
            image::save_buffer(
                output_path,
                &unpadded,
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )?;
        }

        Ok(())
    })
}

fn water_timing_features() -> wgpu::Features {
    wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
}

pub(crate) async fn headless_device(label: &str) -> anyhow::Result<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .map_err(|e| anyhow::anyhow!("Failed to find suitable GPU adapter: {e}"))?;
    Ok(adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some(label),
            required_features: if std::env::var_os("M2_WATER_TIMING").is_some()
                || std::env::var_os("M2_FIRE_TIMING").is_some()
            {
                adapter.features() & water_timing_features()
            } else {
                wgpu::Features::empty()
            },
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        })
        .await?)
}

pub(crate) struct Offscreen {
    inner: mandrake_render::OffscreenTarget,
    pub(crate) color: wgpu::TextureView,
    pub(crate) interface: wgpu::TextureView,
    pub(crate) depth: wgpu::TextureView,
}

impl Offscreen {
    pub(crate) fn new(
        device: &wgpu::Device,
        (width, height): (u32, u32),
        interface_format: wgpu::TextureFormat,
    ) -> Self {
        let color_format = if interface_format == mandrake_render::CANVAS_FORMAT {
            interface_format
        } else {
            wgpu::TextureFormat::Rgba8UnormSrgb
        };
        let inner = mandrake_render::OffscreenTarget::new(
            device,
            (width, height),
            color_format,
            interface_format,
            wgpu::TextureUsages::empty(),
            wgpu::TextureUsages::TEXTURE_BINDING,
            "Offscreen",
        );
        let color = inner.color.clone();
        let interface = inner.interface.clone();
        let depth = inner.depth.clone();
        Self {
            inner,
            color,
            interface,
            depth,
        }
    }

    pub(crate) fn views(&self) -> WorldTargets<'_> {
        WorldTargets {
            color: &self.color,
            interface: &self.interface,
            depth: &self.depth,
            color_texture: Some(&self.inner.texture),
        }
    }

    pub(crate) fn create_staging_buffer(&self, device: &wgpu::Device) -> wgpu::Buffer {
        self.inner.create_staging_buffer(device, "Staging Buffer")
    }

    pub(crate) fn read_into(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: wgpu::CommandEncoder,
        staging: &wgpu::Buffer,
        out: &mut Vec<u8>,
    ) -> anyhow::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.read_into(device, queue, encoder, staging, out)?;
            Ok(())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (device, queue, encoder, staging, out);
            anyhow::bail!("blocking GPU readback is unsupported on wasm32")
        }
    }

    pub(crate) fn read(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: wgpu::CommandEncoder,
    ) -> anyhow::Result<Vec<u8>> {
        let staging = self.create_staging_buffer(device);
        let mut pixels = Vec::new();
        self.read_into(device, queue, encoder, &staging, &mut pixels)?;
        Ok(pixels)
    }
}
