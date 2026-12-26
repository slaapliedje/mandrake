use crate::args::{self, Args};
use crate::effects::{
    build_ambient_local_projectiles, load_local_projectiles, load_particle_field,
    update_particle_field,
};
use crate::game_speed::NORMAL_SPEED;
use crate::headless::{HeadlessInterface, UnitTickRecord, record_unit_tick};
use crate::headless_render::{Offscreen, headless_device};
use crate::interface_setup::{
    load_hud_with_metaserver_and_title, load_minimap_for_m3, load_minimap_with_metaserver,
    world_frame,
};
use crate::model_instances::{follow_sim_model_animations, tick_model_animations};
use crate::myth2_rig::{
    Myth2RenderRig, RigBuildMode, RigBuildSpec, RigFrame, RigLandscapeMode, RigTargets,
};
use crate::region_view::{minimap_outline, view_bars};
use crate::render_passes::{BarTargets, PassSkips, encode_bars, scale_bars};
use crate::scenery_billboards::refresh_static_scenery;
use crate::startup::Startup;
use crate::unit_anim::{self, UnitAnimator};
use crate::video_capture::{
    AUDIO_SAMPLES_PER_TICK, CAPTURE_AUDIO_RATE, CAPTURE_AUDIO_SEED, CaptureSpec, FfmpegPipe,
    WavWriter,
};
use crate::world_assembly::LocalOverlays;
use crate::{
    camera_control, console, controls, corpse, film_report, hud, interface_state, map_sound, media,
    minimap, move_marker, object_history, ui_scale,
};
use mandrake_common::{FourCC, LocalRandom};
use mandrake_render::{BillboardRenderer, OverlayRenderer};
use mandrake_tag::{ModelAnimationTag, TagArchive};
use mandrake_view::camera::ObserverController;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tracing::info;

struct Myth2OfflineAudio {
    audio: mandrake_audio::SharedAudio,
    sound_archives: Vec<TagArchive>,
    map_sound: map_sound::MapSound,
    wav: WavWriter,
    tick_buf: Vec<f32>,
    output_path: PathBuf,
}

impl Myth2OfflineAudio {
    #[allow(clippy::too_many_arguments)]
    fn new(
        audio_path: &Path,
        args: &Args,
        archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        mesh_tag: &mandrake_tag::MeshTag,
        m3_map: Option<&crate::m3_in_m2_adapter::LoadedM3InM2>,
        ambient_tag: Option<FourCC>,
        sim: &mandrake_sim::Simulation,
        particle_field: Option<&crate::particles::ParticleField>,
        model_instances: &[crate::model_instances::ModelInstance],
        initial_distance: f32,
    ) -> anyhow::Result<Self> {
        let audio = mandrake_audio::SharedAudio::new(CAPTURE_AUDIO_RATE, 1.0);
        audio.set_hrtf(args.hrtf_enabled());
        let sound_archives = crate::app::sound::open_sound_archives(&args.archive);
        let archives: Vec<&TagArchive> = std::iter::once(archive)
            .chain(large_archive)
            .chain(sound_archives.iter())
            .collect();
        let mut map_sound = crate::app::sound::load_map_sound_for(
            mesh_tag,
            m3_map,
            ambient_tag,
            &archives,
            initial_distance,
            CAPTURE_AUDIO_SEED,
        );
        if let Some(ambient) = particle_field.and_then(|field| field.ambient_sound()) {
            map_sound.load_particle_sound(ambient, &archives);
        }
        map_sound
            .apply_sound_preferences(mandrake_audio::sound_manager::DEFAULT_SOUND_PREFERENCE_FLAGS);
        map_sound.apply_sound_config(args.sound_3d_enabled(), args.reverb_mode());
        map_sound.sync_reverb(&audio);

        let mut archetypes: Vec<FourCC> = sim.units.values().map(|u| u.archetype).collect();
        archetypes.sort_unstable_by_key(|a| a.as_u32());
        archetypes.dedup();
        for arch in archetypes {
            if let Some(unit) = archive
                .find_tag_by_id(FourCC::new(*b"unit"), arch)
                .or_else(|| archive.find_tag(FourCC::new(*b"unit"), arch.as_str()))
                .and_then(|e| mandrake_tag::UnitTag::from_archive(archive, e).ok())
            {
                let _ = map_sound.load_monster_voices(arch, &unit, &archives);
            }
        }
        let catalog = &sim.engine.catalog;
        let sim_tags = map_sound::SimSoundTags::from_catalog(catalog);
        let _ = map_sound.load_sim_sounds(sim_tags, catalog, &archives);
        if let Some(actions) = sim.engine.map_actions.as_ref() {
            let _ = map_sound.load_action_sounds(actions, &archives);
        }
        if let Some(list) = archives.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC(*b"soli"), map_sound::GAME_SOUND_LIST)
                .and_then(|e| a.get_tag_data(e).ok())
        }) {
            map_sound.load_game_sounds(&list, &archives);
        }
        let running = sim.engine_stop.is_none();
        for anim in model_instances.iter().filter_map(|i| i.animation.as_ref()) {
            for id in anim.definition.sounds.iter().flatten() {
                let _ = map_sound.load_sound(*id, &archives);
            }
            if anim.definition.flags & ModelAnimationTag::FLAG_RANDOM_START_FRAME != 0
                || (running && !anim.in_sim)
            {
                continue;
            }
            if let Some(index) = anim
                .playback
                .creation_sound(&anim.definition)
                .and_then(|id| map_sound.manager.sound_index(id))
            {
                map_sound.queue_one_shot(index, anim.location);
            }
        }
        let wav = WavWriter::create(audio_path, CAPTURE_AUDIO_RATE)?;
        Ok(Self {
            audio,
            sound_archives,
            map_sound,
            wav,
            tick_buf: vec![0.0; AUDIO_SAMPLES_PER_TICK],
            output_path: audio_path.to_path_buf(),
        })
    }

    fn listener(&self, camera: &mandrake_view::camera::Camera) -> mandrake_audio::SoundListener {
        self.map_sound.listener(camera)
    }

    fn tick_initial(
        &mut self,
        listener: &mandrake_audio::SoundListener,
        particle_volume: Option<i16>,
        record: bool,
    ) -> anyhow::Result<()> {
        if let Some(vol) = particle_volume {
            self.map_sound.manager.particle_volume = vol;
        }
        self.map_sound.update(1, listener, &self.audio);
        self.audio.fill_stereo(&mut self.tick_buf);
        if record {
            self.wav.write_f32_samples(&self.tick_buf)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn step_tick(
        &mut self,
        sim: &mut mandrake_sim::Simulation,
        combat_events: &[mandrake_sim::CombatEvent],
        mut sequences: Vec<mandrake_sim::combat::SequenceSound>,
        plays: &[mandrake_sim::map_actions::SoundActionPlay],
        local_sounds: &[mandrake_sim::combat::SequenceSound],
        anim_sounds: &[(FourCC, mandrake_audio::WorldPoint)],
        archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        minimap_visible: Option<&[u32]>,
        listener: &mandrake_audio::SoundListener,
        particle_volume: Option<i16>,
        record: bool,
    ) -> anyhow::Result<()> {
        let options = sim.game_option_flags();
        let requests = std::mem::take(&mut sim.engine.game.game_sound_requests);
        for id in requests {
            self.map_sound
                .game_sounds
                .queue(u32::from(id), options, false);
        }
        let mut game_sounds = std::mem::take(&mut self.map_sound.game_sounds);
        if let Some(id) = game_sounds.update(1, |s| self.map_sound.sound_is_playing(s))
            && let Some(index) = self
                .map_sound
                .game_sound_tags
                .get(usize::from(id))
                .copied()
                .flatten()
                .and_then(|t| self.map_sound.manager.sound_index(t))
        {
            self.map_sound.play_game_sound(index, listener, &self.audio);
            game_sounds.started(index);
        }
        self.map_sound.game_sounds = game_sounds;

        if !plays.is_empty() {
            let _ = self
                .map_sound
                .play_action_sounds(plays, &sim.engine, listener, &self.audio);
        }

        if let Some(visible) = minimap_visible {
            let (cells, opts) = (sim.engine.mesh_cells, sim.engine.game_options);
            sequences.retain(|s| {
                map_sound::sequence_sound_gate(visible, cells, opts, s.world[0], s.world[1])
            });
        }
        let archives: Vec<&TagArchive> = std::iter::once(archive)
            .chain(large_archive)
            .chain(self.sound_archives.iter())
            .collect();
        for s in &sequences {
            self.map_sound.load_sequence_sounds(s.collection, &archives);
        }
        self.map_sound
            .play_sim_sounds(combat_events, &sequences, listener, &self.audio);
        self.map_sound.follow_objects(sim, &self.audio);
        self.map_sound.read_fire(sim);

        if !local_sounds.is_empty() {
            let _ =
                self.map_sound
                    .play_sequence_sounds(local_sounds, &archives, listener, &self.audio);
        }
        for &(id, location) in anim_sounds {
            if let Some(index) = self.map_sound.manager.sound_index(id) {
                self.map_sound.play(index, location, listener, &self.audio);
            }
        }
        if let Some(vol) = particle_volume {
            self.map_sound.manager.particle_volume = vol;
        }
        self.map_sound.update(1, listener, &self.audio);
        self.audio.fill_stereo(&mut self.tick_buf);
        if record {
            self.wav.write_f32_samples(&self.tick_buf)?;
        }
        Ok(())
    }

    fn finish(self) -> anyhow::Result<(u64, PathBuf)> {
        let frames = self.wav.finish()?;
        Ok((frames, self.output_path))
    }
}

pub(crate) fn run_myth2_video_capture(
    args: Args,
    start: Startup,
    spec: CaptureSpec,
) -> anyhow::Result<()> {
    let Startup {
        interface,
        mesh_tag,
        mesh_name,
        mesh_data,
        terrain_texture,
        water_color_texture,
        water_landscape_swapped,
        landscape_detail,
        hd_sprite_packs,
        archive,
        large_archive,
        connectors,
        ambient_tag,
        film_plugin_names,
        film_active_plugins,
        film_names,
        initial_camera,
        start_state,
        interface_colors,
        interface_collection,
        scenery_objects,
        engine_idle,
        map_load_seed,
        mut sim,
        m3_map,
        ..
    } = start;

    let film_plugins: Vec<&str> = film_plugin_names.iter().map(String::as_str).collect();
    let plugins_dir = crate::conf::presets::myth2_plugins_dir(&args.archive);
    let presets = crate::conf::presets::discover_for_run(
        crate::fog_config::Game::Myth2,
        args.conf.as_deref(),
        true,
        plugins_dir.as_deref(),
        &film_active_plugins,
    );
    presets.log_diagnostics();
    let map_fog = crate::fog::MapFog::at_map_load_headless_with_presets(
        crate::fog_config::Game::Myth2,
        &args,
        &mesh_tag,
        &presets,
    );
    let lighting = crate::lighting::MapLighting::at_map_load_headless_with_presets(
        &args, &mesh_tag, &mesh_name, &presets,
    );
    let view = crate::app::view_settings::ViewSettings::of(&args);
    let fire_enhanced = view.fire == args::Fire::Enhanced;
    let mut fire_state = crate::fire_fx::FireFxState::default();
    if lighting.tracks_blast_pulses() || fire_enhanced || args.conf.is_some() {
        let (proj_lighting, _, proj_diags) =
            crate::lighting::ProjectileLightingConfig::load_native_with_presets(
                args.conf.as_deref(),
                true,
                &presets,
                &film_active_plugins,
            );
        for d in &proj_diags {
            eprintln!("projectile_lighting: {d}");
        }
        fire_state.set_projectile_lighting(std::sync::Arc::new(proj_lighting));
    }
    let mut water_settings = if m3_map.is_some() {
        None
    } else {
        crate::headless_run::headless_water_settings_with_presets(
            &view,
            args.conf.as_deref(),
            mesh_tag.mesh_id.as_str(),
            &presets.water,
            water_landscape_swapped,
        )
    };
    if let Some(settings) = water_settings.as_mut() {
        crate::water_config::align_with_sun(settings, lighting.sun);
    }

    if let Some(team) = args.select_team {
        for unit in sim.units.values_mut() {
            unit.selected = unit.team == team;
        }
    }
    if let Some(tag) = &args.select_unit {
        for unit in sim.units.values_mut() {
            unit.selected = unit.archetype.as_str() == tag.as_str();
        }
    }
    if let Some(ids) = &args.select_ids {
        for unit in sim.units.values_mut() {
            unit.selected = ids.contains(&unit.id);
        }
    }

    let ui_mode = args.ui_scale.unwrap_or_default();
    let ui = ui_scale::UiScale::new(ui_mode, args.width, args.height);
    let ui_filter = ui_mode.filter(args.ui_filter);
    let (logical_w, logical_h) = ui.logical;

    let metaserver = args.metaserver_plugin.as_deref();
    let mut headless_minimap = if args.hud {
        if let Some(m3) = m3_map.as_ref() {
            load_minimap_for_m3(m3, Some(&mesh_data), &sim, (logical_w, logical_h))
        } else {
            load_minimap_with_metaserver(
                &args.archive,
                &film_plugins,
                interface.menu_art.plugin_name(),
                metaserver,
                Some(&mesh_data),
                &mesh_tag,
                &sim,
                (logical_w, logical_h),
            )
        }
    } else {
        None
    };
    if let Some(mm) = headless_minimap.as_mut() {
        mm.update(
            &crate::world_view::myth2::units_view(&sim),
            media::local_time(0),
            world_frame(logical_w, logical_h).0,
        );
    }
    let mut headless_hud = if args.hud {
        load_hud_with_metaserver_and_title(
            &args.archive,
            &film_plugins,
            metaserver,
            Some(&mesh_data),
            &mesh_tag,
            m3_map.as_ref().map(|m| m.map.mesh_name.as_str()),
            &sim,
            map_load_seed,
            ((logical_w, logical_h), interface),
        )
    } else {
        None
    };

    let run_controls = if args.caps_lock || args.hud {
        controls::load(args.conf.as_deref(), true).0
    } else {
        controls::Controls::defaults()
    };
    let headless_interface = HeadlessInterface {
        caps_lock: args
            .caps_lock
            .then(|| interface_state::caps_lock_mode(run_controls.options.caps_lock)),
        hover: match args.hover.as_deref() {
            None => None,
            Some(&[x, y]) => Some((x, y)),
            Some(v) => anyhow::bail!("--hover takes X,Y, got {} values", v.len()),
        },
        command_targets: args.command_targets.clone().unwrap_or_default(),
        tfl_selection_boxes: args.tfl_selection_boxes,
        order_hide: interface_state::OrderFlagHide::default(),
        pick_up_target: mandrake_view::selection::state::TargetHighlight::default(),
    };

    let camera_frame =
        mandrake_view::model_surfaces::WorldFrame::new(mesh_tag.cell_width, mesh_tag.cell_height);
    let mesh_cells = (
        i32::from(mesh_tag.cell_width),
        i32::from(mesh_tag.cell_height),
    );
    let mut headless_observer = ObserverController::from_camera(&initial_camera);
    let mut camera_control = camera_control::CameraControl::new_for_map(
        sim.game_option_flags(),
        camera_control::INTERPOLATION_PREFERENCE,
    );
    if let Some(state) = start_state {
        camera_control.seed(state, &mut headless_observer, camera_frame);
    }
    let mut camera_runs = 0usize;

    let mut particle_field = load_particle_field(
        &archive,
        large_archive.as_ref(),
        &mesh_tag,
        &sim,
        camera_control
            .observer(&headless_observer, camera_frame)
            .location()
            .point,
    );
    let mut local_projectiles =
        load_local_projectiles(&archive, large_archive.as_ref(), &sim, &mesh_tag);
    let local_sprites = move_marker::LocalSprites::new();
    let mut unit_animator = UnitAnimator::with_engine_idle(engine_idle.clone());
    let mut engine_state = engine_idle;
    let start_motions = unit_anim::unit_motions(&sim, engine_state.as_ref());
    unit_animator.seed_motions(start_motions);
    unit_animator.set_glide(spec.fps > crate::video_capture::SIM_TICKS_PER_SECOND);

    let (width, height) = (args.width, args.height);
    let started = Instant::now();

    pollster::block_on(async {
        let (device, queue) = headless_device("Headless Video Device").await?;
        let scene_format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let interface_format = BillboardRenderer::interface_view_format(scene_format);
        let mut rig = Myth2RenderRig::new(
            device,
            queue,
            RigBuildSpec {
                output_size: (width, height),
                scene_format,
                interface_format,
                resolution_scale: view.resolution_scale,
                reflection_soft_edge: view.reflection_soft_edge,
                fire_enhanced,
                ao_config: view.ao_config(),
                sun_shadow_strength: lighting.sun.map(|s| s.shadow_strength),
                water: water_settings.as_ref(),
                terrain_texture: terrain_texture.as_ref(),
                water_color_texture: water_color_texture.as_ref(),
                landscape_detail: landscape_detail.as_deref(),
                detail_textures: false,
                detail_packs: &[],
                hd_sprites: view.hd_sprites,
                hd_sprite_packs: &hd_sprite_packs,
                async_streaming: false,
                stream_budget_mb: crate::args::DEFAULT_STREAM_BUDGET_MB,
                archive: &archive,
                large_archive: large_archive.as_ref(),
                mesh_tag: &mesh_tag,
                connectors: &connectors,
                interface_collection: interface_collection.as_ref(),
                interface_colors,
                scenery_objects,
                sim: &sim,
                camera_eye: initial_camera.eye_position(),
                mode: RigBuildMode::Incremental,
                progress: None,
                m3_map: m3_map.as_ref(),
            },
            None,
        );

        let scene_size = rig.scene_size((width, height));
        let mut landscape_edits: Vec<corpse::LandscapeEdit> = Vec::new();
        let mut lightning_random = LocalRandom::new(0);

        let target = Offscreen::new(
            &rig.device,
            (width, height),
            rig.billboard_renderer.interface_format,
        );
        let staging = target.create_staging_buffer(&rig.device);
        let mut frame_buf: Vec<u8> = Vec::new();

        let mut hud_gpu = if args.hud {
            let overlay =
                OverlayRenderer::new(&rig.device, rig.billboard_renderer.interface_format);
            let scaler = mandrake_render::InterfaceScaler::new(&rig.device, overlay.format);
            Some((
                overlay,
                hud::HudImages::default(),
                minimap::MinimapImages::default(),
                scaler,
            ))
        } else {
            None
        };

        let ambient_camera = |observer: &ObserverController, moved: bool| {
            let mut camera = initial_camera.clone();
            if moved {
                let (half_w, half_d) = (camera_frame.half_width, camera_frame.half_height);
                observer.apply_to(&mut camera, |x, z| {
                    mesh_tag.terrain_height_at(half_w - x, z + half_d)
                });
            }
            camera
        };
        if let Some(local) = local_projectiles.as_mut() {
            build_ambient_local_projectiles(
                local,
                &sim,
                &mesh_tag,
                rig.sprite_mgr.scenery_objects.media.as_deref(),
                &ambient_camera(&headless_observer, camera_runs > 0),
                ((width, height), view_bars(&ui)),
                0,
            );
        }

        let mut offline_audio = match spec.audio_output.as_deref() {
            Some(audio_path) => Some(Myth2OfflineAudio::new(
                audio_path,
                &args,
                &archive,
                large_archive.as_ref(),
                &mesh_tag,
                m3_map.as_ref(),
                ambient_tag,
                &sim,
                particle_field.as_ref(),
                &rig.model_instances,
                initial_camera.distance,
            )?),
            None => None,
        };
        let audio_preroll_start = spec.audio_preroll_start();

        let mut unit_scratch: Vec<UnitTickRecord> = Vec::with_capacity(1);

        macro_rules! step_tick {
            ($tick:expr) => {{
                let tick: u32 = $tick;
                if let Some(mm) = headless_minimap.as_mut() {
                    mm.before_tick(
                        sim.current_tick,
                        crate::world_view::myth2::minimap_view(&sim).as_ref(),
                    );
                }
                if let Some(local) = local_projectiles.as_mut() {
                    local.record_history();
                }
                film_report::step(&mut sim);
                let combat_events = sim.drain_combat_events();
                let sequences = if offline_audio.is_some() {
                    sim.drain_sequence_sounds()
                } else {
                    Vec::new()
                };
                for event in &combat_events {
                    landscape_edits.extend(crate::world_view::myth2::landscape_edit(event, &sim));
                    if let Some(local) = local_projectiles.as_mut() {
                        local.start_for_event(event);
                    }
                }
                if fire_enhanced || lighting.tracks_blast_pulses() {
                    fire_state.observe_tick(
                        &sim,
                        &combat_events,
                        (mesh_tag.cell_width, mesh_tag.cell_height),
                    );
                }
                if let Some(local) = local_projectiles.as_mut() {
                    let visible = engine_state.as_ref().map(|e| move |x, y| e.cell_bits(x, y));
                    local.update_from_sim(
                        1,
                        &sim,
                        (
                            i32::from(mesh_tag.cell_width),
                            i32::from(mesh_tag.cell_height),
                        ),
                        visible.as_ref().map(|v| v as &dyn Fn(i32, i32) -> u32),
                    );
                    landscape_edits.extend(
                        local
                            .take_stains()
                            .into_iter()
                            .map(corpse::LandscapeEdit::Stain),
                    );
                }
                let scenery_update = rig.sprite_mgr.scenery_objects.follow_world(&sim.engine);
                let anim_sounds = if sim.engine_stop.is_some() {
                    tick_model_animations(&mut rig.model_instances)
                } else {
                    follow_sim_model_animations(
                        &mut rig.model_instances,
                        &sim,
                        &mut rig.sprite_mgr.scenery_objects.media,
                    );
                    if offline_audio.is_some() {
                        sim.take_model_animation_sounds()
                            .into_iter()
                            .map(|s| {
                                let (x, y, z) = s.position;
                                (s.sound, mandrake_audio::WorldPoint::new(x, y, z))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    }
                };
                rig.sync_models_and_terrain_after_tick(
                    &mesh_tag,
                    &sim,
                    &archive,
                    large_archive.as_ref(),
                    landscape_detail.as_deref(),
                    scenery_update,
                    false,
                );
                rig.scenery_animator.tick(&rig.sprite_mgr.scenery_visuals);
                if scenery_update {
                    let eye = ambient_camera(&headless_observer, camera_runs > 0).eye_position();
                    refresh_static_scenery(
                        &mut rig,
                        &mesh_tag,
                        &connectors,
                        &sim,
                        media::local_time(sim.current_tick),
                        eye,
                    );
                }

                let runs = camera_control.after_tick(
                    &mut sim,
                    tick as i32 - 1,
                    &mut headless_observer,
                    camera_frame,
                    mesh_cells,
                );
                camera_runs += runs.len();
                if let Some(field) = particle_field.as_mut() {
                    let observer = camera_control
                        .observer(&headless_observer, camera_frame)
                        .location()
                        .point;
                    update_particle_field(field, &sim, &mesh_tag, 1, observer);
                }
                if let Some(local) = local_projectiles.as_mut() {
                    build_ambient_local_projectiles(
                        local,
                        &sim,
                        &mesh_tag,
                        rig.sprite_mgr.scenery_objects.media.as_deref(),
                        &ambient_camera(&headless_observer, camera_runs > 0),
                        ((width, height), view_bars(&ui)),
                        1,
                    );
                }
                let local_sounds = if offline_audio.is_some() {
                    local_projectiles
                        .as_mut()
                        .map_or_else(Vec::new, |l| l.take_sounds())
                } else {
                    Vec::new()
                };
                let mut plays = console::take_sound_plays(&mut sim);
                let audio_listener = if tick >= audio_preroll_start {
                    offline_audio.as_ref().map(|a| {
                        let cam = crate::screenshot::frame_camera(&ambient_camera(
                            &headless_observer,
                            camera_runs > 0,
                        ));
                        a.listener(&cam)
                    })
                } else {
                    None
                };
                map_sound::resolve_nearest_visible(
                    &mut plays,
                    &sim.engine,
                    headless_minimap.as_ref().map(|m| m.vis.visible.as_slice()),
                    audio_listener.as_ref(),
                );
                if let Some(audio) = offline_audio.as_mut() {
                    if tick < audio_preroll_start {
                        sim.engine.game.game_sound_requests.clear();
                    } else if let Some(listener) = audio_listener.as_ref() {
                        audio.step_tick(
                            &mut sim,
                            &combat_events,
                            sequences,
                            &plays,
                            &local_sounds,
                            &anim_sounds,
                            &archive,
                            large_archive.as_ref(),
                            headless_minimap.as_ref().map(|m| m.vis.visible.as_slice()),
                            listener,
                            particle_field.as_ref().map(|f| f.ambient_volume()),
                            tick >= spec.range.start,
                        )?;
                    }
                }
                if let Some(hud) = headless_hud.as_mut() {
                    let _ = hud.print_sound_plays(&plays);
                }
                if let Some(mm) = headless_minimap.as_mut() {
                    let local = media::local_time(sim.current_tick);
                    if args.minimap_toggle.contains(&tick) {
                        let shown = !mm.map.drawn() || mm.map.state == minimap::MapState::FadingOut;
                        mm.set_visible(shown, local);
                    }
                    mm.update(
                        &crate::world_view::myth2::units_view(&sim),
                        local,
                        world_frame(logical_w, logical_h).0,
                    );
                }
                unit_scratch.clear();
                record_unit_tick(&sim, &mut engine_state, &mut unit_scratch);
                if let Some(rec) = unit_scratch.pop() {
                    unit_animator.replay_tick(rec.engine, rec.motions);
                    unit_animator.tick(rec.states.iter().copied(), &rig.sprite_mgr.unit_visuals);
                }
            }};
        }

        if spec.range.start > 0 {
            info!(
                "Advancing Myth II simulation to tick {}...",
                spec.range.start
            );
            if audio_preroll_start == 0
                && let Some(audio) = offline_audio.as_mut()
            {
                let cam = crate::screenshot::frame_camera(&ambient_camera(
                    &headless_observer,
                    camera_runs > 0,
                ));
                let listener = audio.listener(&cam);
                audio.tick_initial(
                    &listener,
                    particle_field.as_ref().map(|f| f.ambient_volume()),
                    false,
                )?;
            }
            for tick in 1..=spec.range.start {
                step_tick!(tick);
                if camera_control.user_camera_locked() {
                    let now_ms = (u64::from(tick) * 1000 / 30) as u32;
                    camera_control.interpolate_observer(
                        now_ms,
                        NORMAL_SPEED,
                        &mut headless_observer,
                        camera_frame,
                    );
                }
            }
        } else if let Some(audio) = offline_audio.as_mut() {
            let cam = crate::screenshot::frame_camera(&ambient_camera(
                &headless_observer,
                camera_runs > 0,
            ));
            let listener = audio.listener(&cam);
            audio.tick_initial(
                &listener,
                particle_field.as_ref().map(|f| f.ambient_volume()),
                true,
            )?;
        }

        let mut ffmpeg = FfmpegPipe::spawn(width, height, spec.fps, &spec.output)?;
        info!(
            "Capturing Myth II ticks {}..={} at {} fps ({} frames, {}x{}) -> {}",
            spec.range.start,
            spec.range.end,
            spec.fps,
            spec.total_frames(),
            width,
            height,
            spec.output.display()
        );

        for sim_tick in spec.range.start..=spec.range.end {
            if sim_tick > spec.range.start {
                step_tick!(sim_tick);
            }
            rig.update_team_cache(&sim);
            if let Some(hud) = headless_hud.as_mut() {
                hud.update_console(media::local_time(sim.current_tick));
                hud.stop_line = console::stop_text(&sim);
                let keyed = args.scores
                    || (args.caps_lock
                        && run_controls.options.caps_lock == controls::CapsLock::PlayerStats);
                hud.update_scores(&sim, &film_names, keyed);
                crate::key_bindings::set_myth2_rows(
                    hud,
                    args.key_bindings.then_some(&run_controls),
                );
                let ids = args.select_ids.clone().unwrap_or_else(|| {
                    let mut ids: Vec<u32> = sim
                        .units
                        .values()
                        .filter(|u| u.selected)
                        .map(|u| u.id)
                        .collect();
                    ids.sort_unstable();
                    ids
                });
                hud.set_selection(&sim.engine, &ids);
            }

            let local_time = media::local_time(sim.current_tick);

            for sub in spec.frames_for_tick(sim_tick) {
                let fraction = object_history::frame_fraction(sub.render_fraction);
                unit_animator.set_fraction(fraction);

                if camera_control.user_camera_locked() {
                    let now_ms = (sub.wall_seconds * 1000.0).round() as u32;
                    camera_control.interpolate_observer(
                        now_ms,
                        NORMAL_SPEED,
                        &mut headless_observer,
                        camera_frame,
                    );
                }

                let mut view_camera = initial_camera.clone();
                if camera_runs > 0 {
                    let (half_w, half_d) = (camera_frame.half_width, camera_frame.half_height);
                    headless_observer.apply_to(&mut view_camera, |x, z| {
                        mesh_tag.terrain_height_at(half_w - x, z + half_d)
                    });
                }
                camera_control::shake_camera(
                    &mut camera_control,
                    &mut view_camera,
                    camera_frame,
                    sim.current_tick as i32,
                );
                let frame_camera = crate::screenshot::frame_camera(&view_camera);

                let mut encoder =
                    rig.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Headless Video Frame Encoder"),
                        });
                rig.sync_media(&mut encoder, local_time);
                rig.update_water_frame(
                    local_time,
                    scene_size,
                    sub.wall_seconds,
                    sim.engine.wind.as_ref().map(|w| w.velocity),
                    sub.frame_index == 0,
                );

                let scenery = rig.scenery_billboards_for_frame(
                    &mesh_tag,
                    local_time,
                    frame_camera.eye_position(),
                    fraction,
                );

                let iface = headless_interface.view(
                    &sim,
                    &frame_camera,
                    (width, height),
                    &rig.sprite_mgr,
                    &unit_animator,
                );
                let world =
                    crate::world_view::myth2::drawn_world(&sim, &unit_animator, &rig.sprite_mgr);
                rig.step_water_ripples(&mut encoder, &world, sub.dt_seconds);

                let fog_seconds = sub.fog_seconds(args.fog_time, spec.fps);
                let fire_time = sub.wall_seconds as f32;
                let world_output = rig.render_world_frame(
                    &mut encoder,
                    RigFrame {
                        mesh_tag: &mesh_tag,
                        sim: &sim,
                        world: &world,
                        camera: &frame_camera,
                        scene_size,
                        bars: scale_bars(view_bars(&ui), (width, height), scene_size),
                        animator: &unit_animator,
                        interface: &iface,
                        local_time,
                        band: None,
                        gesture: None,
                        markers: &local_sprites,
                        particles: particle_field.as_ref(),
                        local_projectiles: local_projectiles.as_ref(),
                        local_overlays: LocalOverlays::InRegion,
                        sampling: view.sampling,
                        sprite_filter: view.sprite_filter,
                        fog: (&map_fog, fog_seconds),
                        lighting,
                        fire_time,
                        fire_paused: false,
                        fire_state: Some(&mut fire_state),
                        scenery,
                        lightning_random: &mut lightning_random,
                        landscape: RigLandscapeMode::Incremental {
                            edits: &landscape_edits,
                        },
                        m3_lightmap: m3_map.as_ref().map(|m| &m.visuals.lightmap),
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
                );
                let (region_view, view_region) = (
                    world_output.region_view.as_ref(),
                    world_output.view_region.as_ref(),
                );

                if let (Some(hud), Some((overlay, images, map_images, scaler))) =
                    (headless_hud.as_ref(), hud_gpu.as_mut())
                {
                    images.update(overlay, &rig.device, &rig.queue, hud);
                    let map_frame = headless_minimap.as_ref().and_then(|mm| {
                        let outline = minimap_outline(
                            &frame_camera,
                            &mesh_tag,
                            rig.sprite_mgr.scenery_objects.media.as_deref(),
                            region_view.zip(view_region),
                        );
                        map_images.update(overlay, &rig.device, &rig.queue, &mm.map);
                        mm.map
                            .draws(&outline, world_frame(ui.logical.0, ui.logical.1).1)
                    });
                    let mut draws = map_frame
                        .as_ref()
                        .map(|f| map_images.draws(f))
                        .unwrap_or_default();
                    draws.extend(images.console_draws());
                    draws.extend(images.score_draws());
                    draws.extend(images.key_binding_draws());
                    draws.extend(images.draws(hud, view.translucent_bars));
                    encode_bars(
                        BarTargets {
                            device: &rig.device,
                            queue: &rig.queue,
                            overlay,
                            scaler,
                            view: &target.interface,
                            window: (width, height),
                        },
                        &mut encoder,
                        (&ui, ui_filter.into()),
                        &draws,
                        &mut None,
                    );
                }

                target.read_into(&rig.device, &rig.queue, encoder, &staging, &mut frame_buf)?;
                ffmpeg.write_frame(&frame_buf)?;
            }
        }

        let frames = ffmpeg.finish()?;
        if let Some(audio) = offline_audio {
            let (audio_frames, audio_path) = audio.finish()?;
            println!(
                "Myth II audio capture: {} frames ({:.2} s @ {} Hz stereo) -> {}",
                audio_frames,
                audio_frames as f64 / f64::from(CAPTURE_AUDIO_RATE),
                CAPTURE_AUDIO_RATE,
                audio_path.display()
            );
        }
        film_report::finish(&sim);
        println!(
            "Myth II video capture: {} frames ({}x{} @ {} fps, ticks {}..={}) in {:.2} s -> {}",
            frames,
            width,
            height,
            spec.fps,
            spec.range.start,
            spec.range.end,
            started.elapsed().as_secs_f64(),
            spec.output.display()
        );
        Ok(())
    })
}
