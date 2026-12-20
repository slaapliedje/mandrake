use crate::app::frame_budget::{FrameScene, Lap, Mark, lap};
use crate::app::shell::{acquire_surface, clear_target};
use crate::app::{ClientApp, detach};
use crate::game_speed::{self, GameMode, GameSpeed};
use crate::interface_setup::world_frame;
use crate::myth2_rig::{Myth2RenderRig, RigFrame, RigLandscapeMode, RigTargets};
use crate::region_view::{minimap_outline, view_bars};
use crate::render_passes::{BarTargets, WorldTargets, encode_bars, scale_bars, scale_pixel_rect};
use crate::screenshot::{self, Readback};
use crate::ui_scale;
use crate::world_assembly::LocalOverlays;
use crate::{interface_state, media, minimap, window_surface};
use clap::ValueEnum;
use mandrake_render::{DrawInterface, InterfaceFrame};
use tracing::{info, warn};

const HOLD_FRAMES: u32 = 60;

#[derive(Default)]
pub(crate) struct SelectionInventoryCache {
    valid: bool,
    tick: u32,
    selection: Vec<u32>,
    inventory: Option<crate::command_bar::SelectionInventory>,
    control_bar_synced: bool,
}

impl SelectionInventoryCache {
    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
        self.control_bar_synced = false;
    }

    pub(crate) fn mark_control_bar_unsynced(&mut self) {
        self.control_bar_synced = false;
    }

    pub(crate) fn get_or_build(
        &mut self,
        tick: u32,
        selection: &[u32],
        build: impl FnOnce() -> Option<crate::command_bar::SelectionInventory>,
    ) -> (&Option<crate::command_bar::SelectionInventory>, bool) {
        if !self.valid || self.tick != tick || self.selection.as_slice() != selection {
            self.inventory = build();
            self.tick = tick;
            self.selection.clear();
            self.selection.extend_from_slice(selection);
            self.valid = true;
            self.control_bar_synced = false;
            (&self.inventory, true)
        } else {
            (&self.inventory, false)
        }
    }

    pub(crate) fn sync_control_bar(
        &mut self,
        tick: u32,
        selection: &[u32],
        build: impl FnOnce() -> Option<crate::command_bar::SelectionInventory>,
    ) -> Option<Option<crate::command_bar::SelectionInventory>> {
        let (_, rebuilt) = self.get_or_build(tick, selection, build);
        if rebuilt || !self.control_bar_synced {
            self.control_bar_synced = true;
            Some(self.inventory.clone())
        } else {
            None
        }
    }
}

fn budget_scene(
    sim: &mandrake_sim::Simulation,
    billboards: usize,
    models: usize,
    compute_middle: bool,
) -> FrameScene {
    let (living, living_middle) = if compute_middle {
        let (mut xs, mut ys): (Vec<i32>, Vec<i32>) = sim
            .units
            .values()
            .filter(|u| u.is_alive())
            .map(|u| sim.world_to_command_point(u.position))
            .unzip();
        xs.sort_unstable();
        ys.sort_unstable();
        let middle = |v: &[i32]| v.get(v.len() / 2).map_or(0.0, |&p| p as f32 / 512.0);
        (xs.len(), [middle(&xs), middle(&ys)])
    } else {
        (
            sim.units.values().filter(|u| u.is_alive()).count(),
            [0.0, 0.0],
        )
    };
    FrameScene {
        tick: sim.current_tick,
        billboards,
        models,
        living,
        living_middle,
    }
}

impl ClientApp {
    pub(crate) fn render_frame(
        &mut self,
        surface: Option<window_surface::FrameSurface<'_>>,
        front_end: Option<&mut dyn DrawInterface>,
    ) {
        if let Some(budget) = &mut self.frame_budget
            && budget.reached_seek_tick(self.sim.current_tick)
        {
            self.game_speed = GameSpeed::new(
                GameMode::Film,
                false,
                game_speed::parse_speed("1").unwrap_or_default(),
            );
        }
        let mut clock = self
            .frame_budget
            .as_mut()
            .map(|budget| budget.start_frame(self.sim.current_tick));
        self.frame_timing.record(crate::clock::Instant::now());
        self.update_physics_and_simulation();
        self.sync_replay_theater_for_render();
        lap(&mut clock, Lap::Sim);

        let (
            Some(gpu),
            Some(window_surface::FrameSurface {
                surface,
                canvas,
                config,
            }),
        ) = (&mut self.gpu_state, surface)
        else {
            return;
        };

        let Some(frame) =
            acquire_surface(surface, &gpu.rig.device, config, &mut gpu.surface_timeouts)
        else {
            return;
        };

        lap(&mut clock, Lap::Acquire);

        let target = window_surface::frame_texture(canvas, &frame);
        let formats = window_surface::SurfaceFormats::of(&gpu.surface_config);
        let view = target.create_view(&wgpu::TextureViewDescriptor {
            format: Some(formats.scene),
            ..Default::default()
        });

        if let Some(reload) = self.fog_reload.as_mut() {
            reload.poll(&mut self.fog);
        }
        if let Some(reload) = self.lighting_reload.as_mut() {
            let prev_sun = self.lighting.sun;
            reload.poll_with_projectiles(
                &mut self.lighting,
                self.fire_state.projectile_lighting_mut(),
            );
            if self.lighting.sun != prev_sun {
                crate::dev_console::host_common::sync_sun_cvars_live(
                    &mut self.dev_console.registry,
                    self.lighting.sun,
                    true,
                );
                if !self.water_explicit_light
                    && let Some(settings) = self.water.as_mut()
                {
                    settings.light_direction = None;
                    crate::water_config::align_with_sun(settings, self.lighting.sun);
                    if let Some(water) = gpu.rig.water.as_mut() {
                        water.set_light_direction(&gpu.rig.queue, settings.light_direction);
                    }
                }
            }
        }
        self.fog_seconds = self.fog.seconds_now();
        let local_time = media::local_time(self.sim.current_tick);
        let window = (gpu.surface_config.width, gpu.surface_config.height);
        let scene_size = gpu.rig.ensure_scene_scale(
            window,
            self.resolution_scale,
            formats.scene,
            formats.interface,
        );
        let stream_detail = if self.snapshot_wanted.is_some() || self.screenshot_requested {
            gpu.rig.drain_streaming_sync(
                &self.mesh_tag,
                &self.connectors,
                local_time,
                self.render_camera.eye_position(),
            )
        } else {
            gpu.rig.pump_streaming(
                &self.mesh_tag,
                &self.connectors,
                local_time,
                self.render_camera.eye_position(),
            )
        };
        if let Some(detail) = stream_detail {
            self.landscape_detail = Some(detail);
        }
        let mut encoder = gpu
            .rig
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Frame Encoder"),
            });
        gpu.rig.sync_media(&mut encoder, local_time);

        gpu.rig.update_water_frame(
            local_time,
            scene_size,
            self.machine_clock.elapsed().as_secs_f64(),
            self.sim.engine.wind.as_ref().map(|w| w.velocity),
            false,
        );
        gpu.rig.update_team_cache(&self.sim);
        let scenery = gpu.rig.scenery_billboards_for_frame(
            &self.mesh_tag,
            local_time,
            self.render_camera.eye_position(),
            self.unit_animator.fraction(),
        );
        self.interface.hovered = self
            .hover
            .hovered()
            .filter(|id| self.sim.units.get(id).is_some_and(|u| u.is_alive()));
        self.interface.caps_lock = self
            .caps_lock_key
            .is_down()
            .then(|| interface_state::caps_lock_mode(self.controls.options.caps_lock));
        let world = crate::world_view::myth2::drawn_world(
            &self.sim,
            &self.unit_animator,
            &gpu.rig.sprite_mgr,
        );
        if gpu.rig.water.as_ref().is_some_and(|w| w.has_ripples()) {
            let now = self.machine_clock.elapsed().as_millis();
            let dt = gpu
                .rig
                .ripple_clock
                .map_or(0.0, |last| now.saturating_sub(last) as f32 / 1000.0);
            gpu.rig.ripple_clock = Some(now);
            gpu.rig.step_water_ripples(&mut encoder, &world, dt);
        }

        let fire_time = self.machine_clock.elapsed().as_secs_f32();
        let skips = self.skip_passes;
        let interface_view = target.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.rig.billboard_renderer.interface_format),
            ..Default::default()
        });
        let world_output = gpu.rig.render_world_frame(
            &mut encoder,
            RigFrame {
                mesh_tag: &self.mesh_tag,
                sim: &self.sim,
                world: &world,
                camera: &self.render_camera,
                scene_size,
                bars: scale_bars(view_bars(&self.ui), window, scene_size),
                animator: &self.unit_animator,
                interface: &self.interface,
                local_time,
                band: self
                    .selection_machine
                    .band_bounds()
                    .map(|b| scale_pixel_rect(b, window, scene_size)),
                gesture: self.move_gesture.as_ref(),
                markers: &self.local_sprites,
                particles: self.particle_field.as_ref(),
                local_projectiles: self.local_projectiles.as_ref(),
                local_overlays: LocalOverlays::InRegion,
                sampling: self.sampling,
                sprite_filter: self.sprite_filter,
                fog: (&self.fog, self.fog_seconds),
                lighting: self.lighting,
                fire_time,
                fire_paused: self.sim_paused,
                fire_state: Some(&mut self.fire_state),
                scenery,
                lightning_random: &mut self.lightning_random,
                landscape: RigLandscapeMode::Incremental {
                    edits: &self.landscape_edits,
                },
                m3_lightmap: self.m3_map.as_ref().map(|m| &m.visuals.lightmap),
            },
            RigTargets {
                fallback: WorldTargets {
                    color: &view,
                    interface: &interface_view,
                    depth: &gpu.depth_texture_view,
                    color_texture: Some(target),
                },
                dst_color: &view,
            },
            Myth2RenderRig::default_world_passes(
                wgpu::Color {
                    r: 0.12,
                    g: 0.16,
                    b: 0.24,
                    a: 1.0,
                },
                skips.world,
            ),
            gpu.gpu_timer.as_ref(),
            &mut clock,
        );
        let (region_view, view_region) = (
            world_output.region_view.as_ref(),
            world_output.view_region.as_ref(),
        );
        let world_readback = self
            .snapshot_wanted
            .is_some()
            .then(|| Readback::encode(&gpu.rig.device, &mut encoder, target));

        if let (Some(hud), world) = (self.hud.as_mut(), &self.sim.engine) {
            let ids = &self.selected_unit_ids;
            if self.hud_selection.as_ref() != Some(ids) {
                hud.set_selection(world, ids);
                self.hud_selection = Some(ids.clone());
            }
        }
        if let Some(hud) = self.hud.as_mut() {
            if !self.controls.options.use_control_bar_inventory {
                self.inventory_cache.mark_control_bar_unsynced();
                if let Some(shown) = hud.exit_control_bar_inventory() {
                    crate::region_view::VIEW_BARS.set_control_bar(shown);
                }
            } else if hud.control_bar_inventory_open() {
                let tick = self.sim.current_tick;
                let selection = &self.selected_unit_ids;
                let engine = &self.sim.engine;
                let tags = hud.tags_lookup();
                if let Some(inv) = self.inventory_cache.sync_control_bar(tick, selection, || {
                    let monsters = crate::unit_info::selected_monsters(engine, selection);
                    crate::command_bar::SelectionInventory::from_selection(
                        engine, &monsters, tags, false,
                    )
                }) {
                    hud.set_control_bar_inventory_items(inv);
                }
            } else {
                self.inventory_cache.mark_control_bar_unsynced();
            }
        }
        let ingame_fade = (!skips.fade)
            .then(|| self.sim.engine.ingame_fade.overlay())
            .flatten();
        if let Some(hud) = self.hud.as_mut().filter(|_| !skips.interface) {
            hud.set_paused(self.sim_paused && self.hints_open != Some(true));
            hud.update_console(media::local_time(self.sim.current_tick));
            let keyed = self.scores.toggled
                || self
                    .controls
                    .is_held(crate::controls::ControlAction::ShowScores, &self.held_keys)
                || (self.caps_lock_key.is_down()
                    && self.controls.options.caps_lock == crate::controls::CapsLock::PlayerStats);
            hud.update_scores(&self.sim, &self.film_names, keyed);
            let keys = self.controls.is_held(
                crate::controls::ControlAction::ShowKeyBindings,
                &self.held_keys,
            );
            crate::key_bindings::set_myth2_rows(hud, keys.then_some(&self.controls));
            gpu.hud_images
                .update(&gpu.overlay, &gpu.rig.device, &gpu.rig.queue, hud);
            let now_ms = self.machine_clock.elapsed().as_millis() as i32;
            self.detach_menu
                .follow_mode(hud.console.selection_mode, now_ms);
            let menu = self.detach_menu.shown(now_ms).filter(|m| {
                matches!(
                    m.0,
                    detach::MENU_TEAMMATES
                        | detach::MENU_ALLIANCES
                        | detach::MENU_INVENTORY
                        | detach::MENU_INVENTORY_EAGER_FADE
                )
            });
            let w = &self.sim.engine;
            if let (Some((mode, _, _)), Some(tags)) = (menu, hud.prompt_tags()) {
                let rows = match mode {
                    detach::MENU_TEAMMATES => self
                        .sim
                        .statistics()
                        .map(|stats| detach::menu_rows(w, stats.statistics)),
                    detach::MENU_ALLIANCES => Some(detach::alliance_menu_rows(w, &self.film_names)),
                    detach::MENU_INVENTORY | detach::MENU_INVENTORY_EAGER_FADE => {
                        let tick = self.sim.current_tick;
                        let selection = &self.selected_unit_ids;
                        let tags = hud.tags_lookup();
                        let (inv, _) = self.inventory_cache.get_or_build(tick, selection, || {
                            let monsters = crate::unit_info::selected_monsters(w, selection);
                            crate::command_bar::SelectionInventory::from_selection(
                                w, &monsters, tags, false,
                            )
                        });
                        inv.as_ref().map(|inv| {
                            let active = (mode == detach::MENU_INVENTORY_EAGER_FADE)
                                .then(|| self.detach_menu.eager_slot());
                            detach::inventory_menu_rows(inv, active)
                        })
                    }
                    _ => None,
                };
                if let Some(rows) = rows {
                    gpu.detach_menu_images.update(
                        &gpu.overlay,
                        &gpu.rig.device,
                        &gpu.rig.queue,
                        tags,
                        rows,
                        hud.view_frame(),
                    );
                }
            }
            let ui = self.ui;
            let (size, origin) = world_frame(ui.logical.0, ui.logical.1);
            let map_draws = if let Some(mm) = self.minimap.as_mut() {
                let mm_local = media::local_time(self.sim.current_tick);
                let mm_key = minimap::MinimapFrameKey::of(
                    mm,
                    self.sim.current_tick,
                    mm_local,
                    size,
                    origin,
                    gpu.rig.view_region_version(),
                    &self.render_camera,
                );
                let cache_hit =
                    mm_key.can_reuse(mm) && gpu.minimap_images.cached_frame(mm_key).is_some();
                if !cache_hit {
                    mm.update(&world, mm_local, size);
                    let outline = minimap_outline(
                        &self.render_camera,
                        &self.mesh_tag,
                        gpu.rig.sprite_mgr.scenery_objects.media.as_deref(),
                        region_view.zip(view_region),
                    );
                    gpu.minimap_images.update(
                        &gpu.overlay,
                        &gpu.rig.device,
                        &gpu.rig.queue,
                        &mm.map,
                    );
                    let frame = mm.map.draws(&outline, origin);
                    let post_key = minimap::MinimapFrameKey::of(
                        mm,
                        self.sim.current_tick,
                        mm_local,
                        size,
                        origin,
                        gpu.rig.view_region_version(),
                        &self.render_camera,
                    );
                    gpu.minimap_images.store_frame(post_key, frame);
                }
                gpu.minimap_images
                    .cached_frame(minimap::MinimapFrameKey::of(
                        mm,
                        self.sim.current_tick,
                        mm_local,
                        size,
                        origin,
                        gpu.rig.view_region_version(),
                        &self.render_camera,
                    ))
                    .flatten()
                    .map(|frame| gpu.minimap_images.draws(frame))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut draws = Vec::with_capacity(64);
            draws.extend(gpu.hud_images.console_draws());
            if let Some((_, band, text)) = menu {
                draws.extend(gpu.detach_menu_images.draws(band, text));
            }
            draws.extend(gpu.hud_images.score_draws());
            draws.extend(gpu.hud_images.fps_draws());
            draws.extend(gpu.hud_images.key_binding_draws());
            draws.extend(gpu.hud_images.draws(hud, self.translucent_bars));
            if let Some(theater) = self.replay_theater.as_ref().filter(|t| t.state.visible) {
                let (font, locale) = hud
                    .prompt_tags()
                    .map_or((None, None), |t| (Some(&t.family), Some(&t.locale)));
                gpu.replay_hud_renderer.update(
                    &gpu.overlay,
                    &gpu.rig.device,
                    &gpu.rig.queue,
                    ui.logical.0 as i32,
                    ui.logical.1 as i32,
                    &theater.state,
                    &theater.stats,
                    &theater.kill_feed,
                    font,
                    locale,
                );
                draws.extend(gpu.replay_hud_renderer.draws(
                    ui.logical.0 as i32,
                    ui.logical.1 as i32,
                    &theater.state,
                    &theater.stats,
                ));
            }
            if self.dev_console.is_open() {
                let (font, locale) = hud
                    .prompt_tags()
                    .map_or((None, None), |t| (Some(&t.family), Some(&t.locale)));
                let top_bar_height = hud.status.rect.bottom.max(0);
                let status = crate::dev_console::ConsoleStatus::new(
                    "Myth II",
                    self.mesh_tag.mesh_id.as_str(),
                );
                gpu.dev_console_renderer.update(
                    &gpu.overlay,
                    &gpu.rig.device,
                    &gpu.rig.queue,
                    ui.logical.0 as i32,
                    ui.logical.1 as i32,
                    top_bar_height,
                    &self.dev_console,
                    status,
                    font,
                    locale,
                );
                let elapsed_ms = self.machine_clock.elapsed().as_millis() as u64;
                draws.extend(gpu.dev_console_renderer.draws(
                    &self.dev_console,
                    crate::dev_console::DevConsole::cursor_blink_visible(elapsed_ms),
                ));
            }
            encode_hud_with_ingame_fade(
                BarTargets {
                    device: &gpu.rig.device,
                    queue: &gpu.rig.queue,
                    overlay: &mut gpu.overlay,
                    scaler: &mut gpu.interface_scaler,
                    view: &interface_view,
                    window,
                },
                &mut encoder,
                Some(&gpu.screen_fade),
                (&ui, self.ui_mode.filter(self.ui_filter).into()),
                &map_draws,
                &draws,
                ingame_fade,
            );
        } else if let Some((color, alpha)) = ingame_fade {
            gpu.screen_fade.encode_color(
                &gpu.rig.queue,
                &mut encoder,
                &interface_view,
                color,
                alpha,
            );
        }

        if let Some(front_end) = front_end {
            draw_dialogs(
                DialogTargets {
                    device: &gpu.rig.device,
                    queue: &gpu.rig.queue,
                    scaler: &mut gpu.dialog_scaler,
                    view: &interface_view,
                    window,
                    format: gpu.rig.billboard_renderer.interface_format,
                },
                &mut encoder,
                (self.ui, self.ui_mode.filter(self.ui_filter).into()),
                front_end,
            );
        }

        let end_fade = self.map_end.as_ref().map_or(0.0, |end| end.alpha());
        let fade = end_fade.max(self.shell_fade);
        if fade > 0.0 && !skips.fade {
            gpu.screen_fade.encode(&mut encoder, &interface_view, fade);
        }

        window_surface::present_canvas(canvas, &mut encoder, &frame);
        if let Some(timer) = gpu.gpu_timer.as_mut() {
            timer.mark(&mut encoder, Mark::Interface);
            timer.encode_resolve(&gpu.rig.device, &mut encoder);
        }

        if let Some((tick, frames)) = &mut self.hold_at_tick
            && self.sim.current_tick >= *tick
            && *frames <= HOLD_FRAMES
        {
            *frames += 1;
            if *frames == HOLD_FRAMES {
                info!("held at tick {}", self.sim.current_tick);
                self.screenshot_requested = cfg!(not(target_arch = "wasm32"));
            }
        }
        let shot_source = window_surface::screenshot_texture(canvas, &frame, config.color_space);
        let want_shot = std::mem::take(&mut self.screenshot_requested);
        let want_bug_bundle = std::mem::take(&mut self.bug_bundle_requested);
        let readback = (want_shot || want_bug_bundle)
            .then(|| Readback::encode(&gpu.rig.device, &mut encoder, shot_source));
        let command_buffer = encoder.finish();
        lap(&mut clock, Lap::Encode);
        let submission = gpu.rig.queue.submit(std::iter::once(command_buffer));
        lap(&mut clock, Lap::Submit);
        if self.frame_budget.as_ref().is_some_and(|b| b.wait_for_gpu()) {
            let _ = gpu.rig.device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission.clone()),
                timeout: None,
            });
            lap(&mut clock, Lap::GpuWait);
        }
        gpu.rig.queue.present(frame);
        lap(&mut clock, Lap::Present);
        if let Some(end) = self.map_end.as_mut() {
            end.frame_presented(end_fade);
        }
        let film_ended = crate::app::window::replay_film_ended(self.replay.is_some(), &self.sim);
        let billboard_count = world_output.billboard_count;
        if let (Some(budget), Some(clock)) = (self.frame_budget.as_mut(), clock.take()) {
            let scene = budget_scene(
                &self.sim,
                billboard_count,
                gpu.rig
                    .model_instances
                    .iter()
                    .filter(|i| i.in_region.get())
                    .count(),
                budget.needs_scan_middle(self.sim.current_tick),
            );
            budget.end_frame(clock, scene, gpu.gpu_timer.as_mut(), &gpu.rig.device);
            if film_ended {
                budget.finish_early();
            }
        }
        if let Some(hud) = self.hud.as_mut() {
            hud.fps
                .frame_presented(self.machine_clock.elapsed().as_millis() as u32);
        }
        let world_pixels =
            world_readback.map(|copy| copy.and_then(|copy| copy.read(&gpu.rig.device).ok()));
        let pixels = readback.map(|copy| {
            copy.ok_or_else(|| anyhow::anyhow!("this window's surface can't be read"))
                .and_then(|copy| copy.read(&gpu.rig.device))
        });
        if want_shot {
            match pixels.as_ref() {
                Some(Ok((size, pixels))) => self.save_screenshot(*size, pixels),
                Some(Err(e)) => self.screenshot_failed(e),
                None => {}
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if want_bug_bundle {
            let cam = &self.render_camera;
            crate::crash_report::update_camera_atomic([
                cam.target[0],
                cam.target[1],
                cam.target[2],
                cam.distance,
                cam.yaw,
                cam.pitch,
            ]);
            let film_path = self.write_recording_now();
            match pixels {
                Some(Ok((size, ref pixels))) => {
                    match crate::crash_report::record_manual_bundle(
                        size,
                        pixels,
                        film_path.as_deref(),
                    ) {
                        Ok(path) => {
                            info!("Bug bundle saved to {}", path.display());
                            println!("{}", crate::crash_report::MANUAL_BUNDLE_SAVED_NOTICE);
                            self.print_line(crate::crash_report::MANUAL_BUNDLE_SAVED_NOTICE);
                        }
                        Err(e) => warn!("Bug bundle save failed: {e}"),
                    }
                }
                Some(Err(e)) => warn!("Bug bundle screenshot readback failed: {e:#}"),
                None => {}
            }
        }
        if let Some(read) = world_pixels {
            let rect = self.world_rect(window);
            let snapshot = read.map(|(size, pixels)| {
                super::save_game::snapshot_of_frame(size, &pixels.to_rgba8(), rect)
            });
            self.snapshot_drawn(snapshot);
        }
    }

    fn save_screenshot(&mut self, size: (u32, u32), pixels: &screenshot::Pixels) {
        let dir = screenshot::user_screenshot_dir();
        let info = self.shot_info(size);
        match screenshot::write_shot(&dir, &info, &screenshot::time_of_day(), size, pixels) {
            Ok(path) => {
                info!("Screenshot saved to {}", path.display());
                self.print_line(&screenshot::saved_line(&path));
            }
            Err(e) => self.screenshot_failed(&e),
        }
    }

    fn screenshot_failed(&mut self, error: &anyhow::Error) {
        warn!("Screenshot failed: {error:#}");
        self.print_line(&screenshot::failed_line(error));
    }

    fn shot_info(&self, size: (u32, u32)) -> screenshot::ShotInfo {
        let argv: Vec<String> = std::env::args().collect();
        let observer = self
            .camera_control
            .observer(&self.observer, self.camera_frame());
        let camera = &self.render_camera;
        let subtitle = self
            .hud
            .as_ref()
            .and_then(|hud| screenshot::newest_subtitle(hud.console_lines.lines()));
        let ui_scale = match self.ui_mode {
            ui_scale::UiScaleMode::Native => None,
            ui_scale::UiScaleMode::Lines768 => Some("768p".to_owned()),
            ui_scale::UiScaleMode::Zoom(percent) => Some(percent.to_string()),
        };
        screenshot::ShotInfo {
            film: self.replay_path.clone(),
            mesh: self.mesh_name.clone(),
            mesh_id: self.mesh_tag.mesh_id.to_string(),
            difficulty: Some(self.sim.engine.difficulty),
            tick: self.sim.current_tick,
            subtitle,
            size,
            observer: [
                observer.x,
                observer.y,
                observer.z,
                observer.facing,
                observer.pitch,
                observer.zoom,
            ],
            view_camera: [
                camera.target[0],
                camera.target[1],
                camera.target[2],
                camera.distance,
                camera.yaw,
                camera.pitch,
            ],
            game_speed: self.game_speed.speed(),
            paused: self.sim_paused,
            selection: self.selected_unit_ids.clone(),
            fraction: self.unit_animator.fraction(),
            sampling: self
                .sampling
                .to_possible_value()
                .map_or_else(String::new, |v| v.get_name().to_owned()),
            fog: self.fog.mode(),
            fog_seconds: self.fog_seconds,
            reflection_soft_edge: self.reflection_soft_edge,
            hover: self.interface.hovered.map(|_| self.current_cursor_pos),
            caps_lock: self.interface.caps_lock.is_some(),
            overhead_map: self
                .minimap
                .as_ref()
                .is_some_and(|mm| mm.map.drawn() && mm.map.state != minimap::MapState::FadingOut),
            ui_scale,
            argv,
            cwd: std::env::current_dir().ok(),
        }
    }
}

pub(crate) struct DialogTargets<'a> {
    pub(crate) device: &'a wgpu::Device,
    pub(crate) queue: &'a wgpu::Queue,
    pub(crate) scaler: &'a mut mandrake_render::InterfaceScaler,
    pub(crate) view: &'a wgpu::TextureView,
    pub(crate) window: (u32, u32),
    pub(crate) format: wgpu::TextureFormat,
}

pub(crate) fn draw_dialogs(
    to: DialogTargets<'_>,
    encoder: &mut wgpu::CommandEncoder,
    (dialogs, filter): (
        ui_scale::UiScale,
        mandrake_view::interface_picture::InterfaceFilter,
    ),
    front_end: &mut dyn DrawInterface,
) {
    let DialogTargets {
        device,
        queue,
        scaler,
        view,
        window,
        format,
    } = to;
    if !(dialogs.is_scaled() && dialogs.window == window) {
        front_end.draw(&mut InterfaceFrame {
            device,
            queue,
            encoder,
            target: view,
            format,
            size: window,
        });
        return;
    }
    let layer = scaler.layer_view(device, dialogs.logical);
    clear_target(
        encoder,
        layer,
        wgpu::Color::TRANSPARENT,
        "Dialog Layer Clear",
    );
    front_end.draw(&mut InterfaceFrame {
        device,
        queue,
        encoder,
        target: layer,
        format,
        size: dialogs.logical,
    });
    scaler.composite(queue, encoder, view, window, filter);
}

pub(crate) fn encode_hud_with_ingame_fade(
    to: BarTargets<'_>,
    encoder: &mut wgpu::CommandEncoder,
    screen_fade: Option<&mandrake_render::ScreenFade>,
    ui_filter: (
        &ui_scale::UiScale,
        mandrake_view::interface_picture::InterfaceFilter,
    ),
    map_draws: &[mandrake_render::OverlayDraw<'_>],
    hud_draws: &[mandrake_render::OverlayDraw<'_>],
    ingame_fade: Option<([f32; 3], f32)>,
) {
    let BarTargets {
        device,
        queue,
        overlay,
        scaler,
        view,
        window,
    } = to;
    if let (Some(screen_fade), Some((color, alpha))) = (screen_fade, ingame_fade) {
        if !map_draws.is_empty() {
            encode_bars(
                BarTargets {
                    device,
                    queue,
                    overlay,
                    scaler,
                    view,
                    window,
                },
                encoder,
                ui_filter,
                map_draws,
                &mut None,
            );
        }
        screen_fade.encode_color(queue, encoder, view, color, alpha);
        encode_bars(
            BarTargets {
                device,
                queue,
                overlay,
                scaler,
                view,
                window,
            },
            encoder,
            ui_filter,
            hud_draws,
            &mut None,
        );
    } else if map_draws.is_empty() {
        encode_bars(
            BarTargets {
                device,
                queue,
                overlay,
                scaler,
                view,
                window,
            },
            encoder,
            ui_filter,
            hud_draws,
            &mut None,
        );
    } else {
        let mut combined = Vec::with_capacity(map_draws.len() + hud_draws.len());
        combined.extend_from_slice(map_draws);
        combined.extend_from_slice(hud_draws);
        encode_bars(
            BarTargets {
                device,
                queue,
                overlay,
                scaler,
                view,
                window,
            },
            encoder,
            ui_filter,
            &combined,
            &mut None,
        );
    }
}

#[cfg(test)]
mod inventory_cache_tests {
    use super::SelectionInventoryCache;
    use crate::command_bar::SelectionInventory;

    fn sample_inventory(active_unique: i32) -> SelectionInventory {
        SelectionInventory {
            none_label: b"None".to_vec(),
            items: Vec::new(),
            active_unique,
        }
    }

    #[test]
    fn selection_inventory_cache_reuses_same_tick_and_selection_and_rebuilds_on_change() {
        let mut cache = SelectionInventoryCache::default();
        let mut builds = 0usize;

        let (inv1, rebuilt1) = cache.get_or_build(10, &[1, 2], || {
            builds += 1;
            Some(sample_inventory(1))
        });
        assert!(rebuilt1);
        assert_eq!(builds, 1);
        assert_eq!(inv1.as_ref().map(|i| i.active_unique), Some(1));

        for _ in 0..8 {
            let (inv_hit, rebuilt_hit) = cache.get_or_build(10, &[1, 2], || {
                builds += 1;
                Some(sample_inventory(99))
            });
            assert!(!rebuilt_hit);
            assert_eq!(builds, 1);
            assert_eq!(inv_hit.as_ref().map(|i| i.active_unique), Some(1));
        }

        let (inv2, rebuilt2) = cache.get_or_build(11, &[1, 2], || {
            builds += 1;
            Some(sample_inventory(2))
        });
        assert!(rebuilt2);
        assert_eq!(builds, 2);
        assert_eq!(inv2.as_ref().map(|i| i.active_unique), Some(2));

        let (inv3, rebuilt3) = cache.get_or_build(11, &[1, 3], || {
            builds += 1;
            Some(sample_inventory(3))
        });
        assert!(rebuilt3);
        assert_eq!(builds, 3);
        assert_eq!(inv3.as_ref().map(|i| i.active_unique), Some(3));

        cache.invalidate();
        let (inv4, rebuilt4) = cache.get_or_build(11, &[1, 3], || {
            builds += 1;
            Some(sample_inventory(4))
        });
        assert!(rebuilt4);
        assert_eq!(builds, 4);
        assert_eq!(inv4.as_ref().map(|i| i.active_unique), Some(4));

        assert!(
            cache
                .sync_control_bar(11, &[1, 3], || {
                    builds += 1;
                    Some(sample_inventory(99))
                })
                .is_some()
        );
        assert_eq!(builds, 4);
        assert!(
            cache
                .sync_control_bar(11, &[1, 3], || {
                    builds += 1;
                    Some(sample_inventory(99))
                })
                .is_none()
        );
        assert_eq!(builds, 4);
        cache.mark_control_bar_unsynced();
        assert!(
            cache
                .sync_control_bar(11, &[1, 3], || {
                    builds += 1;
                    Some(sample_inventory(99))
                })
                .is_some()
        );
        assert_eq!(builds, 4);
    }
}

#[cfg(all(test, feature = "slow-tests"))]
mod tests {
    use super::*;
    use mandrake_render::{OverlayDraw, OverlayLayer, OverlayRenderer, ScreenFade};

    struct SolidDialog {
        rect: [i32; 4],
        rgba: [u8; 4],
    }

    impl DrawInterface for SolidDialog {
        fn draw(&mut self, frame: &mut InterfaceFrame<'_>) {
            let mut overlay = OverlayRenderer::new(frame.device, frame.format);
            let img = overlay.create_image(frame.device, frame.queue, 1, 1, &self.rgba);
            overlay.encode(
                frame.device,
                frame.queue,
                frame.encoder,
                frame.target,
                frame.size,
                &[OverlayDraw::fill(
                    OverlayLayer::Dialog,
                    &img,
                    self.rect,
                    [255, 255, 255],
                    255,
                )],
            );
        }
    }

    #[test]
    fn ingame_fade_covers_world_and_minimap_but_keeps_hud_and_dialogs_visible() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let size = (8u32, 8u32);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Ingame Fade Layering Test"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Ingame Fade Layering Readback"),
            size: 256 * u64::from(size.1),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut overlay = OverlayRenderer::new(&device, format);
        let mut interface_scaler = mandrake_render::InterfaceScaler::new(&device, format);
        let mut dialog_scaler = mandrake_render::InterfaceScaler::new(&device, format);
        let screen_fade = ScreenFade::new(&device, format);
        let map_img = overlay.create_image(&device, &queue, 1, 1, &[40, 200, 80, 255]);
        let hud_img = overlay.create_image(&device, &queue, 1, 1, &[200, 160, 40, 255]);
        let map_draws = [OverlayDraw::fill(
            OverlayLayer::PostRasterization(3),
            &map_img,
            [2, 0, 2, 2],
            [255, 255, 255],
            255,
        )];
        let hud_draws = [OverlayDraw::fill(
            OverlayLayer::PostRasterization(1),
            &hud_img,
            [4, 0, 2, 2],
            [255, 255, 255],
            255,
        )];
        let ui = ui_scale::UiScale::new(ui_scale::UiScaleMode::Native, size.0, size.1);
        let filter = mandrake_view::interface_picture::InterfaceFilter::Nearest;
        let mut dialog = SolidDialog {
            rect: [6, 0, 2, 2],
            rgba: [240, 220, 180, 255],
        };

        let mut encoder = device.create_command_encoder(&Default::default());
        clear_target(
            &mut encoder,
            &view,
            wgpu::Color {
                r: 0.2,
                g: 0.6,
                b: 0.9,
                a: 1.0,
            },
            "World Base",
        );
        encode_hud_with_ingame_fade(
            BarTargets {
                device: &device,
                queue: &queue,
                overlay: &mut overlay,
                scaler: &mut interface_scaler,
                view: &view,
                window: size,
            },
            &mut encoder,
            Some(&screen_fade),
            (&ui, filter),
            &map_draws,
            &hud_draws,
            Some(([0.0, 0.0, 0.0], 1.0)),
        );
        draw_dialogs(
            DialogTargets {
                device: &device,
                queue: &queue,
                scaler: &mut dialog_scaler,
                view: &view,
                window: size,
                format,
            },
            &mut encoder,
            (ui, filter),
            &mut dialog,
        );
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(size.1),
                },
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let px = |x: usize| &data[x * 4..x * 4 + 4];
        assert_eq!(px(0), &[0, 0, 0, 255]);
        assert_eq!(px(2), &[0, 0, 0, 255]);
        assert_eq!(px(4), &[200, 160, 40, 255]);
        assert_eq!(px(6), &[240, 220, 180, 255]);
    }
}
