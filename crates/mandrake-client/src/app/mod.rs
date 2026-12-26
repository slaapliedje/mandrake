pub(crate) mod bar_reservation;
pub(crate) mod camera;
pub(crate) mod cursor;
pub(crate) mod cutscene;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod cutscene_hd;
pub(crate) mod detach;
pub(crate) mod dev_console_host;
pub(crate) mod fps_cap;
pub(crate) mod frame_budget;
pub(crate) mod game_scene;
pub(crate) mod gpu;
pub(crate) mod guard;
pub(crate) mod input;
pub(crate) mod menu_sound;
pub(crate) mod myth2_scene;
pub(crate) mod orders;
pub(crate) mod recording;
pub(crate) mod render;
pub(crate) mod replay_theater;
pub(crate) mod save_game;
pub(crate) mod shell;
pub(crate) mod shell_game;
pub(crate) mod shell_menu;
pub(crate) mod shell_net;
pub(crate) mod sound;
pub(crate) mod tick;
pub(crate) mod view_settings;
pub(crate) mod window;

use crate::app::input::right_click_mode;
use crate::clock::Instant;
use crate::controls::{ControlAction, Controls, HeldKeys, NotImplementedLog, WheelState};
use crate::overlays::MoveGesture;
use crate::unit_anim::UnitAnimator;
use crate::{
    audio_out, camera_control, carnage_report, corpse, hud, interface_state, map_sound, minimap,
    move_marker, particles, projectile_local, scenery, selection_input, ui_scale, unit_anim,
    window_surface,
};
use mandrake_common::{FourCC, WorldPoint};
use mandrake_rec::Recording;
use mandrake_render::OverlayRenderer;
use mandrake_sim::Simulation;
use mandrake_tag::collection::{CollectionTag, TerrainTexture};
use mandrake_tag::{InterfaceColorTable, MeshConnectorList, MeshTag, TagArchive};
use mandrake_view::camera::ObserverController;
use mandrake_view::camera::myth_observer::ObserverPhysicsConstants;
use mandrake_view::{
    camera::{Camera, CameraState},
    selection,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use winit::window::Window;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ResolvedPassSkips {
    pub(crate) world: crate::render_passes::PassSkips,
    pub(crate) interface: bool,
    pub(crate) fade: bool,
}

impl ResolvedPassSkips {
    pub(crate) fn from_arg(arg: Option<&str>) -> Self {
        let mut skips = Self::default();
        for name in arg.into_iter().flat_map(|s| s.split(',')) {
            match name {
                "all" => {
                    skips.world = crate::render_passes::PassSkips {
                        scene: true,
                        category4: true,
                        opaque: true,
                        sprites: true,
                    };
                    skips.interface = true;
                    skips.fade = true;
                }
                "scene" => skips.world.scene = true,
                "category4" => skips.world.category4 = true,
                "opaque" => skips.world.opaque = true,
                "sprites" => skips.world.sprites = true,
                "interface" => skips.interface = true,
                "fade" => skips.fade = true,
                _ => {}
            }
        }
        skips
    }
}

pub(crate) struct MainThreadSlot<T> {
    value: Option<T>,
    #[cfg(not(target_arch = "wasm32"))]
    owner: Option<std::thread::ThreadId>,
}

impl<T> MainThreadSlot<T> {
    pub(crate) const fn none() -> Self {
        Self {
            value: None,
            #[cfg(not(target_arch = "wasm32"))]
            owner: None,
        }
    }

    fn assert_owner(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(owner) = self.owner {
            assert_eq!(
                owner,
                std::thread::current().id(),
                "MainThreadSlot accessed from non-owning thread"
            );
        }
    }

    pub(crate) fn set(&mut self, value: Option<T>) {
        self.assert_owner();
        self.value = value;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.owner = self.value.as_ref().map(|_| std::thread::current().id());
        }
    }

    pub(crate) fn clear(&mut self) {
        self.set(None);
    }

    pub(crate) fn is_some(&self) -> bool {
        self.value.is_some()
    }

    pub(crate) fn as_ref(&self) -> Option<&T> {
        self.assert_owner();
        self.value.as_ref()
    }

    pub(crate) fn as_mut(&mut self) -> Option<&mut T> {
        self.assert_owner();
        self.value.as_mut()
    }

    pub(crate) fn take(&mut self) -> Option<T> {
        self.assert_owner();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.owner = None;
        }
        self.value.take()
    }
}

impl<T> Drop for MainThreadSlot<T> {
    fn drop(&mut self) {
        self.assert_owner();
    }
}

unsafe impl<T> Send for MainThreadSlot<T> {}

pub(crate) struct ClientApp {
    mesh_tag: MeshTag,
    connectors: MeshConnectorList,
    mesh_name: String,
    terrain_texture: Option<TerrainTexture>,
    water_color_texture: Option<TerrainTexture>,
    landscape_detail: Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>>,
    detail_textures: bool,
    detail_packs: Vec<std::sync::Arc<TagArchive>>,
    hd_sprites: bool,
    hd_sprite_packs: Vec<std::sync::Arc<TagArchive>>,
    pub(crate) async_streaming: bool,
    pub(crate) stream_budget_mb: f32,
    archive: TagArchive,
    large_archive: Option<TagArchive>,
    pub(crate) m3_map: Option<crate::m3_in_m2_adapter::LoadedM3InM2>,
    sim: Simulation,
    replay: Option<Recording>,
    replay_path: Option<PathBuf>,
    replay_theater: Option<crate::replay_hud::ReplayTheater<mandrake_sim::SimulationCheckpoint>>,
    replay_tracker: replay_theater::ReplayTracker,
    restore: Option<crate::startup::SavedGameStart>,
    restore_queued: bool,
    recording: Option<recording::LiveRecording>,
    stop_report: Option<String>,
    test_stop_at: Option<u32>,
    pub(crate) net: Option<crate::net_game::NetPlay>,
    pub(crate) net_strings: Vec<Vec<u8>>,
    snapshot_wanted: Option<save_game::SnapshotUse>,
    snapshot: Option<mandrake_rec::saved_game::Snapshot>,
    snapshot_taken: Option<save_game::SnapshotTaken>,
    pub(crate) film_names: Vec<(mandrake_session::Text, mandrake_session::Text)>,
    title_tick: Option<u32>,
    title_updated: Instant,
    sim_paused: bool,
    hold_at_tick: Option<(u32, u32)>,
    pub(crate) skip_passes: ResolvedPassSkips,
    stop_line_key: Option<(bool, bool, u32, bool)>,
    last_tick_time: Instant,
    physics_accumulator: f32,
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    gpu_state: Option<GpuWindowState>,
    occluded: bool,
    audio: Option<audio_out::AudioLink>,
    volume_adjust: audio_out::VolumeAdjuster,
    dialog_volume_keys: (bool, bool, bool),
    map_sound: Option<map_sound::MapSound>,
    sound_archives: Vec<TagArchive>,
    pending_animation_sounds: Vec<(FourCC, WorldPoint)>,
    camera: Camera,
    prev_camera_state: CameraState,
    render_camera: Camera,
    current_cursor_pos: (f32, f32),
    mouse_left_down: bool,
    mouse_right_down: bool,
    selected_unit_ids: Vec<u32>,
    move_gesture: Option<MoveGesture>,
    walking_orders: BTreeSet<u32>,
    unit_animator: UnitAnimator,
    controls: Controls,
    held_keys: HeldKeys,
    wheel: WheelState,
    wheel_notches: input::WheelNotches,
    not_implemented: NotImplementedLog,
    observer: ObserverController,
    freecam: camera::FreecamState,
    camera_control: camera_control::CameraControl,
    game_speed: crate::game_speed::GameSpeed,
    particle_field: Option<particles::ParticleField>,
    local_projectiles: Option<projectile_local::LocalProjectiles>,
    lightning_random: mandrake_common::LocalRandom,
    landscape_edits: Vec<corpse::LandscapeEdit>,
    cursor_in_window: bool,
    selection_machine: selection_input::SelectionMachine,
    selection_actions: selection_input::ActionBuilder,
    pressed_since_poll: (bool, bool),
    pending_presses: Vec<(ControlAction, bool)>,
    interface: interface_state::InterfaceView,
    hover: selection::state::HoverTracker,
    caps_lock_key: interface_state::CapsLockKey,
    scores: crate::scores::ScoreDisplay,
    detach_menu: detach::ConsoleMenu,
    focused: bool,
    machine_clock: Instant,
    interface_colors: Option<InterfaceColorTable>,
    scenery_objects: scenery::SceneryObjects,
    hud: Option<hud::Hud>,
    hud_selection: Option<Vec<u32>>,
    inventory_cache: render::SelectionInventoryCache,
    minimap: Option<minimap::Minimap>,
    pub(super) minimap_click_location: Option<(i32, i32)>,
    translucent_bars: bool,
    ui_mode: ui_scale::UiScaleMode,
    ui_filter: Option<ui_scale::UiFilter>,
    sampling: ui_scale::Sampling,
    fog: crate::fog::MapFog,
    fog_seconds: f32,
    lighting: crate::lighting::MapLighting,
    pub(crate) night_brightness_override: Option<i16>,
    fog_reload: Option<crate::fog::FogReload>,
    lighting_reload: Option<crate::lighting::LightingReload>,
    reflection_soft_edge: bool,
    water: Option<mandrake_view::water::WaterSettings>,
    water_explicit_light: bool,
    fire_enhanced: bool,
    pub(crate) ao_config: mandrake_render::GtaoConfig,
    fire_state: crate::fire_fx::FireFxState,
    sprite_filter: Option<ui_scale::UiFilter>,
    resolution_scale: f32,
    ui: ui_scale::UiScale,
    settings_path: Option<PathBuf>,
    min_window: Option<(u32, u32)>,
    interface_collection: Option<CollectionTag>,
    local_sprites: move_marker::LocalSprites,
    screenshot_requested: bool,
    bug_bundle_requested: bool,
    frame_budget: Option<frame_budget::FrameBudget>,
    map_end: Option<carnage_report::MapEnd>,
    quit_requested: bool,
    granted_window_size: Option<winit::dpi::PhysicalSize<u32>>,
    map_over: Option<mandrake_session::PostgameReport>,
    held_for_begin_play: bool,
    session_map: bool,
    dialog_ask: Option<input::DialogAsk>,
    own_pause: MainThreadSlot<shell_menu::OwnPauseDialog>,
    hints_open: Option<bool>,
    shell_fade: f32,
    force_end: Option<crate::args::ForceEnd>,
    sound_load: std::time::Duration,
    pub(crate) dev_console: crate::dev_console::DevConsole,
    pub(crate) active_plugins: Vec<crate::conf::presets::ActivePlugin>,
    pub(crate) fps_cap_override: Option<crate::app::fps_cap::FpsCap>,
    pub(crate) saved_sun: Option<crate::lighting::DirectionalSun>,
    pub(crate) lighting_base_enabled: bool,
    pub(crate) frame_timing: crate::dev_console::FrameTimingTracker,
    pub(crate) console_view_water: Option<crate::args::Water>,
    pub(crate) console_view_water_maps: Vec<String>,
    pub(crate) water_preset_has_map: bool,
    pub(crate) active_game_dir: Option<PathBuf>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache,
    pub(crate) winit_modifiers: winit::keyboard::ModifiersState,
}

pub(crate) struct GpuWindowState {
    pub(crate) rig: crate::myth2_rig::Myth2RenderRig,
    surface_config: wgpu::SurfaceConfiguration,
    surface_timeouts: window_surface::SurfaceTimeoutLog,
    depth_texture: wgpu::Texture,
    depth_texture_view: wgpu::TextureView,
    overlay: OverlayRenderer,
    hud_images: hud::HudImages,
    detach_menu_images: detach::MenuImages,
    minimap_images: minimap::MinimapImages,
    replay_hud_renderer: crate::replay_hud::ReplayHudRenderer,
    dev_console_renderer: crate::dev_console::DevConsoleRenderer,
    interface_scaler: mandrake_render::InterfaceScaler,
    dialog_scaler: mandrake_render::InterfaceScaler,
    gpu_timer: Option<frame_budget::GpuTimer>,
    screen_fade: mandrake_render::ScreenFade,
}

impl Drop for GpuWindowState {
    fn drop(&mut self) {
        self.depth_texture.destroy();
    }
}

impl ClientApp {
    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn sim_mut(&mut self) -> &mut Simulation {
        &mut self.sim
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        mesh_tag: MeshTag,
        connectors: MeshConnectorList,
        mesh_name: String,
        terrain_texture: Option<TerrainTexture>,
        archive: TagArchive,
        large_archive: Option<TagArchive>,
        sim: Simulation,
        replay: Option<Recording>,
        width: u32,
        height: u32,
        camera: Camera,
        interface_colors: Option<InterfaceColorTable>,
        scenery_objects: scenery::SceneryObjects,
        controls: Controls,
        observer_constants: ObserverPhysicsConstants,
        engine_idle: Option<unit_anim::EngineIdleModel>,
    ) -> Self {
        let prev_camera_state = camera.current_state();
        let render_camera = camera.clone();
        let camera_control = camera_control::CameraControl::new_for_map(
            sim.game_option_flags(),
            camera_control::INTERPOLATION_PREFERENCE,
        );
        let mut observer = ObserverController::from_camera(&camera);
        observer.constants = observer_constants;
        let right_click = right_click_mode(controls.options.right_click);
        let mut selection_machine = selection_input::SelectionMachine::new(right_click);
        selection_machine.modern_mouse_controls = controls.options.modern_mouse_controls;
        let mut unit_animator = UnitAnimator::with_engine_idle(engine_idle);
        unit_animator.seed_motions(unit_anim::unit_motions(&sim, None));
        let replay_theater = replay
            .as_ref()
            .map(|rec| replay_theater::new_replay_theater(rec, &sim));
        let mut app = Self {
            mesh_tag,
            connectors,
            mesh_name,
            terrain_texture,
            water_color_texture: None,
            archive,
            large_archive,
            m3_map: None,
            sim,
            replay,
            replay_path: None,
            replay_theater,
            replay_tracker: replay_theater::ReplayTracker::default(),
            restore: None,
            restore_queued: false,
            recording: None,
            stop_report: None,
            test_stop_at: std::env::var("M2_TEST_STOP_AT_TICK")
                .ok()
                .and_then(|t| t.parse().ok()),
            net: None,
            net_strings: Vec::new(),
            snapshot_wanted: None,
            snapshot: None,
            snapshot_taken: None,
            film_names: Vec::new(),
            landscape_detail: None,
            detail_textures: false,
            detail_packs: Vec::new(),
            hd_sprites: false,
            hd_sprite_packs: Vec::new(),
            async_streaming: true,
            stream_budget_mb: crate::args::DEFAULT_STREAM_BUDGET_MB,
            title_tick: None,
            title_updated: Instant::now(),
            sim_paused: false,
            hold_at_tick: None,
            skip_passes: ResolvedPassSkips::default(),
            stop_line_key: None,
            last_tick_time: Instant::now(),
            physics_accumulator: 0.0,
            width,
            height,
            window: None,
            gpu_state: None,
            occluded: false,
            camera,
            prev_camera_state,
            render_camera,
            current_cursor_pos: (0.0, 0.0),
            mouse_left_down: false,
            mouse_right_down: false,
            selected_unit_ids: Vec::new(),
            move_gesture: None,
            walking_orders: Default::default(),
            unit_animator,
            controls,
            held_keys: HeldKeys::default(),
            wheel: WheelState::default(),
            wheel_notches: input::WheelNotches::default(),
            not_implemented: NotImplementedLog::default(),
            camera_control,
            game_speed: crate::game_speed::GameSpeed::default(),
            particle_field: None,
            local_projectiles: None,
            lightning_random: mandrake_common::LocalRandom::new(0),
            landscape_edits: Vec::new(),
            observer,
            freecam: camera::FreecamState::default(),
            cursor_in_window: false,
            selection_machine,
            selection_actions: selection_input::ActionBuilder::default(),
            pressed_since_poll: (false, false),
            pending_presses: Vec::new(),
            interface: interface_state::InterfaceView::default(),
            hover: selection::state::HoverTracker::default(),
            caps_lock_key: interface_state::CapsLockKey::default(),
            scores: crate::scores::ScoreDisplay::default(),
            detach_menu: detach::ConsoleMenu::default(),
            focused: true,
            machine_clock: Instant::now(),
            interface_colors,
            scenery_objects,
            audio: None,
            volume_adjust: audio_out::VolumeAdjuster::default(),
            dialog_volume_keys: (false, false, false),
            map_sound: None,
            sound_archives: Vec::new(),
            pending_animation_sounds: Vec::new(),
            hud: None,
            hud_selection: None,
            inventory_cache: render::SelectionInventoryCache::default(),
            minimap: None,
            minimap_click_location: None,
            translucent_bars: false,
            ui_mode: ui_scale::UiScaleMode::Native,
            ui_filter: None,
            sampling: ui_scale::Sampling::default(),
            fog: crate::fog::MapFog::default(),
            fog_seconds: 0.0,
            lighting: crate::lighting::MapLighting::default(),
            night_brightness_override: None,
            fog_reload: None,
            lighting_reload: None,
            reflection_soft_edge: false,
            water: None,
            water_explicit_light: false,
            fire_enhanced: false,
            ao_config: mandrake_render::GtaoConfig::default(),
            fire_state: crate::fire_fx::FireFxState::default(),
            sprite_filter: None,
            resolution_scale: 1.0,
            ui: ui_scale::UiScale::new(ui_scale::UiScaleMode::Native, width, height),
            settings_path: None,
            min_window: None,
            interface_collection: None,
            local_sprites: move_marker::LocalSprites::new(),
            screenshot_requested: false,
            bug_bundle_requested: false,
            frame_budget: None,
            map_end: None,
            quit_requested: false,
            granted_window_size: None,
            map_over: None,
            held_for_begin_play: false,
            session_map: false,
            dialog_ask: None,
            own_pause: MainThreadSlot::none(),
            hints_open: None,
            shell_fade: 0.0,
            force_end: None,
            sound_load: std::time::Duration::ZERO,
            dev_console: crate::dev_console::DevConsole::new(),
            active_plugins: Vec::new(),
            fps_cap_override: None,
            saved_sun: None,
            lighting_base_enabled: false,
            frame_timing: crate::dev_console::FrameTimingTracker::default(),
            console_view_water: None,
            console_view_water_maps: Vec::new(),
            water_preset_has_map: false,
            active_game_dir: None,
            #[cfg(not(target_arch = "wasm32"))]
            peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache::default(),
            winit_modifiers: winit::keyboard::ModifiersState::empty(),
        };
        app.reseed_replay_alive_monsters();
        app
    }
}
