use crate::app::frame_budget::{self, GpuTimer};
use crate::app::shell::{ShellGpu, WindowFacts};
use crate::app::{ClientApp, GpuWindowState};
use crate::myth2_rig::{Myth2RenderRig, Myth2WorldPipelines, RigBuildMode, RigBuildSpec};
use crate::render_passes::create_depth_view;
use crate::{hud, minimap, window_surface};
use mandrake_render::{OverlayRenderer, RenderPipelineConfig};
use std::sync::Arc;
use winit::window::Window;

pub(crate) struct MapRenderers {
    world: Myth2WorldPipelines,
    overlay: OverlayRenderer,
    scaler: mandrake_render::InterfaceScaler,
    screen_fade: mandrake_render::ScreenFade,
}

impl MapRenderers {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &RenderPipelineConfig,
        interface_format: wgpu::TextureFormat,
    ) -> Self {
        let overlay = OverlayRenderer::new(device, interface_format);
        Self {
            world: Myth2WorldPipelines::new(device, queue, config, interface_format),
            scaler: mandrake_render::InterfaceScaler::new(device, overlay.format),
            screen_fade: mandrake_render::ScreenFade::new(device, interface_format),
            overlay,
        }
    }
}

pub(crate) struct GpuAttachContext {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) surface_config: wgpu::SurfaceConfiguration,
    pub(crate) budget_surface: String,
    pub(crate) renderers: Arc<MapRenderers>,
}

impl GpuAttachContext {
    pub(crate) fn from_shell(shell: &ShellGpu) -> Self {
        let device = shell.device.clone();
        let queue = shell.queue.clone();
        let surface_config = shell.surface_config.clone();
        let (width, height) = (surface_config.width, surface_config.height);
        let formats = crate::window_surface::SurfaceFormats::of(&surface_config);
        let render_config = RenderPipelineConfig {
            width,
            height,
            target_format: formats.scene,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        #[allow(clippy::arc_with_non_send_sync)]
        let renderers = shell
            .renderers
            .get_or_init(|| {
                Arc::new(MapRenderers::new(
                    &device,
                    &queue,
                    &render_config,
                    formats.interface,
                ))
            })
            .clone();
        Self {
            device,
            queue,
            surface_config,
            budget_surface: shell.budget_surface.clone(),
            renderers,
        }
    }
}

impl ClientApp {
    pub(crate) fn attach_window(&mut self, window: Arc<Window>, facts: WindowFacts) {
        let size = window.inner_size();
        self.window = Some(window);
        self.occluded = facts.occluded;
        self.focused = facts.focused;
        self.cursor_in_window = facts.cursor_in_window;
        self.current_cursor_pos = facts.cursor;
        self.sync_min_window();
        let width = size.width.max(1);
        let height = size.height.max(1);
        if (width, height) != (self.width, self.height) {
            self.set_screen_size(width, height);
        }
    }

    pub(crate) fn has_gpu_state(&self) -> bool {
        self.gpu_state.is_some()
    }

    pub(crate) fn attach_gpu(&mut self, shell: &ShellGpu) {
        let ctx = GpuAttachContext::from_shell(shell);
        self.attach_gpu_with_context(&ctx, None);
    }

    pub(crate) fn attach_gpu_with_context(
        &mut self,
        ctx: &GpuAttachContext,
        progress: Option<&crate::startup::LoadProgress>,
    ) {
        let device = ctx.device.clone();
        let queue = ctx.queue.clone();
        let surface_config = ctx.surface_config.clone();
        let (width, height) = (surface_config.width, surface_config.height);

        let gpu_timer = (self.frame_budget.is_some()
            && device.features().contains(frame_budget::timer_features()))
        .then(|| GpuTimer::new(&device, &queue));
        if let Some(budget) = &mut self.frame_budget {
            budget.surface = format!(
                "{}, soft edge {}, sampling {:?}",
                ctx.budget_surface, self.reflection_soft_edge, self.sampling,
            );
            budget.gpu_resized(width, height);
        }

        let formats = crate::window_surface::SurfaceFormats::of(&surface_config);
        let interface_format = formats.interface;
        let shared = ctx.renderers.as_ref();

        let interface_collection = self.interface_collection.take();
        let hd_sprite_packs = std::mem::take(&mut self.hd_sprite_packs);
        let interface_colors = self.interface_colors.take();
        let scenery_objects = std::mem::take(&mut self.scenery_objects);

        let rig = Myth2RenderRig::new(
            device.clone(),
            queue,
            RigBuildSpec {
                output_size: (width, height),
                scene_format: formats.scene,
                interface_format,
                resolution_scale: self.resolution_scale,
                reflection_soft_edge: self.reflection_soft_edge,
                fire_enhanced: self.fire_enhanced,
                water: self.water.as_ref(),
                terrain_texture: self.terrain_texture.as_ref(),
                landscape_detail: self.landscape_detail.as_deref(),
                hd_sprites: self.hd_sprites,
                hd_sprite_packs: &hd_sprite_packs,
                archive: &self.archive,
                large_archive: self.large_archive.as_ref(),
                mesh_tag: &self.mesh_tag,
                connectors: &self.connectors,
                interface_collection: interface_collection.as_ref(),
                interface_colors,
                scenery_objects,
                sim: &self.sim,
                camera_eye: self.render_camera.eye_position(),
                mode: RigBuildMode::Incremental,
                progress,
            },
            Some(&shared.world),
        );
        if self.replay_theater.is_none() {
            self.terrain_texture = None;
        }
        drop(interface_collection);
        drop(hd_sprite_packs);

        let depth_view = if rig.scene_scale.is_none() {
            create_depth_view(&device, width, height)
        } else {
            create_depth_view(&device, 1, 1)
        };
        let overlay = shared.overlay.sharing_pipelines(&device);
        let interface_scaler = shared.scaler.sharing_pipelines(&device);
        let dialog_scaler = shared.scaler.sharing_pipelines(&device);
        let screen_fade = shared.screen_fade.clone();

        self.gpu_state = Some(GpuWindowState {
            rig,
            surface_config,
            surface_timeouts: window_surface::SurfaceTimeoutLog::default(),
            depth_texture_view: depth_view,
            overlay,
            hud_images: hud::HudImages::default(),
            detach_menu_images: super::detach::MenuImages::default(),
            minimap_images: minimap::MinimapImages::default(),
            replay_hud_renderer: crate::replay_hud::ReplayHudRenderer::new(),
            interface_scaler,
            dialog_scaler,
            gpu_timer,
            screen_fade,
        });
        self.load_model_animation_sounds();
        if let Some(progress) = progress {
            progress.set_fraction(256);
        }
    }
}
