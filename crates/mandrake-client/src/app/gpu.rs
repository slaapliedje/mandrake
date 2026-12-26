use crate::app::frame_budget::{self, GpuTimer};
use crate::app::shell::{ShellGpu, WindowFacts};
use crate::app::{ClientApp, GpuWindowState};
use crate::myth2_rig::{Myth2RenderRig, Myth2WorldPipelines, RigBuildMode, RigBuildSpec};
use crate::render_passes::create_depth_target;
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

pub(crate) type SharedMapRenderers = Arc<std::sync::OnceLock<MapRenderers>>;

pub(crate) fn new_shared_renderers() -> SharedMapRenderers {
    #[allow(clippy::arc_with_non_send_sync)]
    Arc::new(std::sync::OnceLock::new())
}

pub(crate) struct GpuAttachContext {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) surface_config: wgpu::SurfaceConfiguration,
    pub(crate) budget_surface: String,
    pub(crate) renderers: SharedMapRenderers,
}

impl GpuAttachContext {
    pub(crate) fn from_shell(shell: &ShellGpu) -> Self {
        Self {
            device: shell.device.clone(),
            queue: shell.queue.clone(),
            surface_config: shell.surface_config.clone(),
            budget_surface: shell.budget_surface.clone(),
            renderers: shell.renderers.clone(),
        }
    }

    pub(crate) fn get_or_init_renderers(&self) -> &MapRenderers {
        self.renderers.get_or_init(|| {
            let (width, height) = (self.surface_config.width, self.surface_config.height);
            let formats = crate::window_surface::SurfaceFormats::of(&self.surface_config);
            let render_config = RenderPipelineConfig {
                width,
                height,
                target_format: formats.scene,
                depth_format: Some(wgpu::TextureFormat::Depth32Float),
            };
            MapRenderers::new(&self.device, &self.queue, &render_config, formats.interface)
        })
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
        self.sync_freecam_cursor();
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
        if progress.is_some_and(crate::startup::LoadProgress::is_cancelled) {
            return;
        }
        let shared = ctx.get_or_init_renderers();
        if progress.is_some_and(crate::startup::LoadProgress::is_cancelled) {
            return;
        }

        let interface_collection = self.interface_collection.take();
        let detail_packs = std::mem::take(&mut self.detail_packs);
        let hd_sprite_packs = std::mem::take(&mut self.hd_sprite_packs);
        let interface_colors = self.interface_colors.take();
        let scenery_objects = std::mem::take(&mut self.scenery_objects);

        let Some(rig) = Myth2RenderRig::try_new(
            device.clone(),
            queue,
            RigBuildSpec {
                output_size: (width, height),
                scene_format: formats.scene,
                interface_format,
                resolution_scale: self.resolution_scale,
                reflection_soft_edge: self.reflection_soft_edge,
                fire_enhanced: self.fire_enhanced,
                ao_config: self.ao_config,
                sun_shadow_strength: self.lighting.sun.map(|s| s.shadow_strength),
                water: self.water.as_ref(),
                terrain_texture: self.terrain_texture.as_ref(),
                water_color_texture: self.water_color_texture.as_ref(),
                landscape_detail: self.landscape_detail.as_deref(),
                detail_textures: self.detail_textures,
                detail_packs: &detail_packs,
                hd_sprites: self.hd_sprites,
                hd_sprite_packs: &hd_sprite_packs,
                async_streaming: self.async_streaming,
                stream_budget_mb: self.stream_budget_mb,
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
                m3_map: self.m3_map.as_ref(),
            },
            Some(&shared.world),
        ) else {
            return;
        };
        if self.replay_theater.is_none() {
            self.terrain_texture = None;
            self.water_color_texture = None;
        }
        drop(interface_collection);
        drop(detail_packs);
        drop(hd_sprite_packs);

        let (depth_texture, depth_view) = if rig.scene_scale.is_none() {
            create_depth_target(&device, width, height)
        } else {
            create_depth_target(&device, 1, 1)
        };
        let overlay = shared.overlay.sharing_pipelines(&device);
        let interface_scaler = shared.scaler.sharing_pipelines(&device);
        let dialog_scaler = shared.scaler.sharing_pipelines(&device);
        let screen_fade = shared.screen_fade.clone();

        self.gpu_state = Some(GpuWindowState {
            rig,
            surface_config,
            surface_timeouts: window_surface::SurfaceTimeoutLog::default(),
            depth_texture,
            depth_texture_view: depth_view,
            overlay,
            hud_images: hud::HudImages::default(),
            detach_menu_images: super::detach::MenuImages::default(),
            minimap_images: minimap::MinimapImages::default(),
            replay_hud_renderer: crate::replay_hud::ReplayHudRenderer::new(),
            dev_console_renderer: crate::dev_console::DevConsoleRenderer::new(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_map_renderers_starts_uninitialized_until_background_attach() {
        let shared = new_shared_renderers();
        let cloned = shared.clone();
        assert!(shared.get().is_none());
        assert!(cloned.get().is_none());
        assert!(Arc::ptr_eq(&shared, &cloned));
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "slow-tests"))]
    #[test]
    fn gpu_attach_context_initializes_renderers_on_worker_thread_and_caches() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            width: 1280,
            height: 720,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![wgpu::TextureFormat::Bgra8Unorm],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let shared = new_shared_renderers();
        let ctx = GpuAttachContext {
            device,
            queue,
            surface_config,
            budget_surface: String::new(),
            renderers: shared.clone(),
        };
        assert!(shared.get().is_none());

        let first_ptr = std::thread::spawn(move || {
            let ptr = ctx.get_or_init_renderers() as *const MapRenderers as usize;
            let second_ptr = ctx.get_or_init_renderers() as *const MapRenderers as usize;
            assert_eq!(ptr, second_ptr);
            ptr
        })
        .join()
        .expect("worker thread must initialize MapRenderers cleanly");

        let cached_ptr = shared
            .get()
            .expect("shared OnceLock must hold renderers initialized on worker")
            as *const MapRenderers as usize;
        assert_eq!(first_ptr, cached_ptr);
    }
}
