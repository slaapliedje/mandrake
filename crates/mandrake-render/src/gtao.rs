use bytemuck::{Pod, Zeroable};
use mandrake_view::camera::{Camera, Mat4};
use wgpu::util::DeviceExt;

pub const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
pub const DEFAULT_AO_RADIUS: f32 = 2.25;
pub const DEFAULT_AO_STRENGTH: f32 = 1.25;
pub const DEFAULT_AO_FADE_START: f32 = 70.0;
pub const DEFAULT_AO_FADE_END: f32 = 150.0;
pub const AO_RADIUS_MIN: f32 = 0.25;
pub const AO_RADIUS_MAX: f32 = 6.0;
pub const AO_STRENGTH_MIN: f32 = 0.0;
pub const AO_STRENGTH_MAX: f32 = 2.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AoQuality {
    #[default]
    Off,
    Low,
    High,
}

impl AoQuality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "false" | "0" => Some(Self::Off),
            "low" => Some(Self::Low),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn directions_and_steps(self) -> (u32, u32) {
        match self {
            Self::Off => (0, 0),
            Self::Low => (2, 2),
            Self::High => (4, 3),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GtaoConfig {
    pub quality: AoQuality,
    pub radius: f32,
    pub strength: f32,
    pub fade_start: f32,
    pub fade_end: f32,
}

impl Default for GtaoConfig {
    fn default() -> Self {
        Self {
            quality: AoQuality::Off,
            radius: DEFAULT_AO_RADIUS,
            strength: DEFAULT_AO_STRENGTH,
            fade_start: DEFAULT_AO_FADE_START,
            fade_end: DEFAULT_AO_FADE_END,
        }
    }
}

impl GtaoConfig {
    pub fn with_quality(quality: AoQuality) -> Self {
        Self {
            quality,
            ..Self::default()
        }
    }

    pub fn is_enabled(self) -> bool {
        self.quality.is_enabled() && self.sanitized_strength() > 0.0
    }

    pub fn sanitized_radius(self) -> f32 {
        if self.radius.is_finite() {
            self.radius.clamp(AO_RADIUS_MIN, AO_RADIUS_MAX)
        } else {
            DEFAULT_AO_RADIUS
        }
    }

    pub fn sanitized_strength(self) -> f32 {
        if self.strength.is_finite() {
            self.strength.clamp(AO_STRENGTH_MIN, AO_STRENGTH_MAX)
        } else {
            DEFAULT_AO_STRENGTH
        }
    }

    pub fn uniforms(self, camera: &Camera, full_size: (u32, u32)) -> GtaoUniforms {
        let full_w = full_size.0.max(1);
        let full_h = full_size.1.max(1);
        let (half_w, half_h) = half_res_dimensions((full_w, full_h));
        let aspect = full_w as f32 / full_h as f32;
        let proj = camera.projection_matrix(aspect);
        let inv_proj = proj.inverse().unwrap_or(Mat4::IDENTITY);
        let fade_start = if self.fade_start.is_finite() {
            self.fade_start.max(0.0)
        } else {
            DEFAULT_AO_FADE_START
        };
        let fade_end = if self.fade_end.is_finite() {
            self.fade_end.max(fade_start + 1.0)
        } else {
            (fade_start + 80.0).max(DEFAULT_AO_FADE_END)
        };
        let (dirs, steps) = self.quality.directions_and_steps();
        GtaoUniforms {
            inv_proj: inv_proj.to_cols_array_2d(),
            proj_params: [proj.cols[0][0], proj.cols[1][1], camera.near, camera.far],
            ao_params: [
                self.sanitized_radius(),
                self.sanitized_strength(),
                fade_start,
                fade_end,
            ],
            viewport_params: [full_w as f32, full_h as f32, half_w as f32, half_h as f32],
            quality_params: [dirs, steps, 0, 0],
        }
    }
}

pub fn half_res_dimensions(full_size: (u32, u32)) -> (u32, u32) {
    ((full_size.0 / 2).max(1), (full_size.1 / 2).max(1))
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct GtaoUniforms {
    pub inv_proj: [[f32; 4]; 4],
    pub proj_params: [f32; 4],
    pub ao_params: [f32; 4],
    pub viewport_params: [f32; 4],
    pub quality_params: [u32; 4],
}

struct GtaoTargets {
    full_size: (u32, u32),
    half_size: (u32, u32),
    ao_raw_texture: wgpu::Texture,
    ao_raw_view: wgpu::TextureView,
    ao_blur_h_texture: wgpu::Texture,
    ao_blur_h_view: wgpu::TextureView,
    ao_final_texture: wgpu::Texture,
    ao_final_view: wgpu::TextureView,
    depth_view: Option<wgpu::TextureView>,
    ao_bg: Option<wgpu::BindGroup>,
    blur_h_bg: Option<wgpu::BindGroup>,
    blur_v_bg: Option<wgpu::BindGroup>,
    apply_bg: Option<wgpu::BindGroup>,
}

impl Drop for GtaoTargets {
    fn drop(&mut self) {
        self.ao_raw_texture.destroy();
        self.ao_blur_h_texture.destroy();
        self.ao_final_texture.destroy();
    }
}

impl GtaoTargets {
    fn new(device: &wgpu::Device, full_size: (u32, u32)) -> Self {
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let full_w = full_size.0.max(1).min(max_dim);
        let full_h = full_size.1.max(1).min(max_dim);
        let half_size = half_res_dimensions((full_w, full_h));
        let create_ao_tex = |label: &str| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: half_size.0,
                    height: half_size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: AO_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (ao_raw_texture, ao_raw_view) = create_ao_tex("GTAO Raw Texture");
        let (ao_blur_h_texture, ao_blur_h_view) = create_ao_tex("GTAO Blur H Texture");
        let (ao_final_texture, ao_final_view) = create_ao_tex("GTAO Final Texture");
        Self {
            full_size: (full_w, full_h),
            half_size,
            ao_raw_texture,
            ao_raw_view,
            ao_blur_h_texture,
            ao_blur_h_view,
            ao_final_texture,
            ao_final_view,
            depth_view: None,
            ao_bg: None,
            blur_h_bg: None,
            blur_v_bg: None,
            apply_bg: None,
        }
    }

    fn ensure_bind_groups(
        &mut self,
        device: &wgpu::Device,
        uniform_buffer: &wgpu::Buffer,
        ao_bgl: &wgpu::BindGroupLayout,
        tex_bgl: &wgpu::BindGroupLayout,
        depth_view: &wgpu::TextureView,
    ) {
        if self.depth_view.as_ref() == Some(depth_view)
            && self.ao_bg.is_some()
            && self.blur_h_bg.is_some()
            && self.blur_v_bg.is_some()
            && self.apply_bg.is_some()
        {
            return;
        }
        let uniform_res = uniform_buffer.as_entire_binding();
        self.ao_bg = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GTAO Raw Bind Group"),
            layout: ao_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_res.clone(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth_view),
                },
            ],
        }));
        let make_tex_bg = |label: &str, ao_view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: tex_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_res.clone(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(depth_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(ao_view),
                    },
                ],
            })
        };
        self.blur_h_bg = Some(make_tex_bg("GTAO Blur H Bind Group", &self.ao_raw_view));
        self.blur_v_bg = Some(make_tex_bg("GTAO Blur V Bind Group", &self.ao_blur_h_view));
        self.apply_bg = Some(make_tex_bg("GTAO Apply Bind Group", &self.ao_final_view));
        self.depth_view = Some(depth_view.clone());
    }
}

pub struct GtaoPass {
    target_format: wgpu::TextureFormat,
    uniform_buffer: wgpu::Buffer,
    ao_bgl: wgpu::BindGroupLayout,
    tex_bgl: wgpu::BindGroupLayout,
    ao_pipeline: wgpu::RenderPipeline,
    blur_h_pipeline: wgpu::RenderPipeline,
    blur_v_pipeline: wgpu::RenderPipeline,
    apply_pipeline: wgpu::RenderPipeline,
    apply_shader: wgpu::ShaderModule,
    apply_pipeline_layout: wgpu::PipelineLayout,
    targets: Option<GtaoTargets>,
    active: bool,
}

impl GtaoPass {
    pub const GTAO_SHADER_SRC: &'static str = include_str!("../shaders/gtao.wgsl");
    pub const GTAO_BLUR_SHADER_SRC: &'static str = include_str!("../shaders/gtao_blur.wgsl");
    pub const GTAO_APPLY_SHADER_SRC: &'static str = include_str!("../shaders/gtao_apply.wgsl");

    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let initial = GtaoUniforms::zeroed();
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("GTAO Uniform Buffer"),
            contents: bytemuck::bytes_of(&initial),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let uniform_size = wgpu::BufferSize::new(core::mem::size_of::<GtaoUniforms>() as u64);
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: uniform_size,
            },
            count: None,
        };
        let depth_entry = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let ao_entry = wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let ao_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GTAO Raw Bind Group Layout"),
            entries: &[uniform_entry, depth_entry],
        });
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GTAO Blur/Apply Bind Group Layout"),
            entries: &[uniform_entry, depth_entry, ao_entry],
        });

        let ao_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GTAO Raw Pipeline Layout"),
            bind_group_layouts: &[Some(&ao_bgl)],
            immediate_size: 0,
        });
        let tex_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GTAO Blur/Apply Pipeline Layout"),
            bind_group_layouts: &[Some(&tex_bgl)],
            immediate_size: 0,
        });

        let ao_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GTAO Raw Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::GTAO_SHADER_SRC.into()),
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GTAO Blur Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::GTAO_BLUR_SHADER_SRC.into()),
        });
        let apply_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GTAO Apply Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::GTAO_APPLY_SHADER_SRC.into()),
        });

        let make_scalar_pipeline = |label: &str,
                                    layout: &wgpu::PipelineLayout,
                                    shader: &wgpu::ShaderModule,
                                    fs_entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: AO_FORMAT,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::RED,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let ao_pipeline = make_scalar_pipeline(
            "GTAO Raw Pipeline",
            &ao_pipeline_layout,
            &ao_shader,
            "fs_main",
        );
        let blur_h_pipeline = make_scalar_pipeline(
            "GTAO Blur H Pipeline",
            &tex_pipeline_layout,
            &blur_shader,
            "fs_blur_h",
        );
        let blur_v_pipeline = make_scalar_pipeline(
            "GTAO Blur V Pipeline",
            &tex_pipeline_layout,
            &blur_shader,
            "fs_blur_v",
        );
        let apply_pipeline =
            Self::create_apply_pipeline(device, &tex_pipeline_layout, &apply_shader, target_format);

        Self {
            target_format,
            uniform_buffer,
            ao_bgl,
            tex_bgl,
            ao_pipeline,
            blur_h_pipeline,
            blur_v_pipeline,
            apply_pipeline,
            apply_shader,
            apply_pipeline_layout: tex_pipeline_layout,
            targets: None,
            active: false,
        }
    }

    fn create_apply_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        target_format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("GTAO Apply Pipeline"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: crate::scene_constants(target_format),
                    ..Default::default()
                },
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    pub fn release_targets(&mut self) {
        self.targets = None;
        self.active = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        depth_view: &wgpu::TextureView,
        full_size: (u32, u32),
        target_format: wgpu::TextureFormat,
        camera: &Camera,
        config: GtaoConfig,
    ) {
        if !config.is_enabled() {
            self.release_targets();
            return;
        }
        if target_format != self.target_format {
            self.apply_pipeline = Self::create_apply_pipeline(
                device,
                &self.apply_pipeline_layout,
                &self.apply_shader,
                target_format,
            );
            self.target_format = target_format;
        }
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let clamped_size = (
            full_size.0.max(1).min(max_dim),
            full_size.1.max(1).min(max_dim),
        );
        let needs_alloc = self
            .targets
            .as_ref()
            .is_none_or(|t| t.full_size != clamped_size);
        if needs_alloc {
            self.targets = Some(GtaoTargets::new(device, clamped_size));
        }
        let targets = self.targets.as_mut().expect("GTAO targets allocated");
        targets.ensure_bind_groups(
            device,
            &self.uniform_buffer,
            &self.ao_bgl,
            &self.tex_bgl,
            depth_view,
        );
        let uniforms = config.uniforms(camera, clamped_size);
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        self.active = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_slot(
        slot: &mut Option<Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        depth_view: &wgpu::TextureView,
        full_size: (u32, u32),
        target_format: wgpu::TextureFormat,
        camera: &Camera,
        config: GtaoConfig,
    ) {
        if config.is_enabled() {
            slot.get_or_insert_with(|| Self::new(device, target_format))
                .prepare(
                    device,
                    queue,
                    depth_view,
                    full_size,
                    target_format,
                    camera,
                    config,
                );
        } else if let Some(gtao) = slot.as_mut() {
            gtao.release_targets();
        }
    }

    pub fn is_active(&self) -> bool {
        self.active && self.targets.is_some()
    }

    pub fn half_res_size(&self) -> Option<(u32, u32)> {
        self.targets.as_ref().map(|t| t.half_size)
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, color_view: &wgpu::TextureView) {
        if !self.active {
            return;
        }
        let Some(targets) = self.targets.as_ref() else {
            return;
        };
        let (Some(ao_bg), Some(blur_h_bg), Some(blur_v_bg), Some(apply_bg)) = (
            targets.ao_bg.as_ref(),
            targets.blur_h_bg.as_ref(),
            targets.blur_v_bg.as_ref(),
            targets.apply_bg.as_ref(),
        ) else {
            return;
        };

        let run_half_pass = |encoder: &mut wgpu::CommandEncoder,
                             label: &str,
                             view: &wgpu::TextureView,
                             pipeline: &wgpu::RenderPipeline,
                             bg: &wgpu::BindGroup| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        };

        run_half_pass(
            encoder,
            "GTAO Raw Pass",
            &targets.ao_raw_view,
            &self.ao_pipeline,
            ao_bg,
        );
        run_half_pass(
            encoder,
            "GTAO Blur H Pass",
            &targets.ao_blur_h_view,
            &self.blur_h_pipeline,
            blur_h_bg,
        );
        run_half_pass(
            encoder,
            "GTAO Blur V Pass",
            &targets.ao_final_view,
            &self.blur_v_pipeline,
            blur_v_bg,
        );

        let mut apply = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("GTAO Apply Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view: color_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        apply.set_pipeline(&self.apply_pipeline);
        apply.set_bind_group(0, apply_bg, &[]);
        apply.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ao_quality_parses_and_maps_sample_counts() {
        assert_eq!(AoQuality::parse("off"), Some(AoQuality::Off));
        assert_eq!(AoQuality::parse("OFF"), Some(AoQuality::Off));
        assert_eq!(AoQuality::parse("low"), Some(AoQuality::Low));
        assert_eq!(AoQuality::parse("Low"), Some(AoQuality::Low));
        assert_eq!(AoQuality::parse("high"), Some(AoQuality::High));
        assert_eq!(AoQuality::parse("ultra"), None);

        assert!(!AoQuality::Off.is_enabled());
        assert!(AoQuality::Low.is_enabled());
        assert!(AoQuality::High.is_enabled());
        assert_eq!(AoQuality::Off.directions_and_steps(), (0, 0));
        assert_eq!(AoQuality::Low.directions_and_steps(), (2, 2));
        assert_eq!(AoQuality::High.directions_and_steps(), (4, 3));
    }

    #[test]
    fn half_res_dimensions_handles_even_odd_and_minimum() {
        assert_eq!(half_res_dimensions((1920, 1080)), (960, 540));
        assert_eq!(half_res_dimensions((1281, 721)), (640, 360));
        assert_eq!(half_res_dimensions((1, 1)), (1, 1));
        assert_eq!(half_res_dimensions((0, 0)), (1, 1));
    }

    #[test]
    fn gtao_uniforms_alignment_clamping_and_inv_proj() {
        assert_eq!(core::mem::size_of::<GtaoUniforms>() % 16, 0);
        assert_eq!(core::mem::size_of::<GtaoUniforms>(), 128);

        let camera = Camera::default();
        let cfg = GtaoConfig {
            quality: AoQuality::High,
            radius: 12.0,
            strength: 5.0,
            fade_start: 60.0,
            fade_end: 40.0,
        };
        assert!(cfg.is_enabled());
        let u = cfg.uniforms(&camera, (1280, 720));
        assert_eq!(u.ao_params, [AO_RADIUS_MAX, AO_STRENGTH_MAX, 60.0, 61.0]);
        assert_eq!(u.viewport_params, [1280.0, 720.0, 640.0, 360.0]);
        assert_eq!(u.quality_params, [4, 3, 0, 0]);

        let proj = camera.projection_matrix(1280.0 / 720.0);
        let inv = Mat4 { cols: u.inv_proj };
        let prod = proj * inv;
        for (c, col) in prod.cols.iter().enumerate() {
            for (r, &actual) in col.iter().enumerate() {
                let expected = if c == r { 1.0 } else { 0.0 };
                assert!(
                    (actual - expected).abs() < 1e-4,
                    "proj * inv_proj mismatch at ({c},{r}): {actual}"
                );
            }
        }

        let zero_strength = GtaoConfig {
            quality: AoQuality::Low,
            strength: 0.0,
            ..GtaoConfig::default()
        };
        assert!(!zero_strength.is_enabled());
    }

    #[test]
    fn gtao_wgsl_modules_parse_cleanly() {
        for (name, src) in [
            ("gtao.wgsl", GtaoPass::GTAO_SHADER_SRC),
            ("gtao_blur.wgsl", GtaoPass::GTAO_BLUR_SHADER_SRC),
            ("gtao_apply.wgsl", GtaoPass::GTAO_APPLY_SHADER_SRC),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} WGSL parse failed: {e:?}"));
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WGSL validation failed: {e:?}"));
            let (resolved, _) = naga::back::pipeline_constants::process_overrides(
                &module,
                &info,
                None,
                &naga::back::PipelineConstants::default(),
            )
            .unwrap_or_else(|e| panic!("{name} WGSL override processing failed: {e:?}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&resolved)
            .unwrap_or_else(|e| panic!("{name} WGSL post-override validation failed: {e:?}"));

            if name == "gtao_apply.wgsl" {
                let mut srgb_overrides = naga::back::PipelineConstants::default();
                srgb_overrides.insert("SCENE_ENCODE_SRGB".to_owned(), 1.0);
                let (resolved_srgb, _) = naga::back::pipeline_constants::process_overrides(
                    &module,
                    &info,
                    None,
                    &srgb_overrides,
                )
                .unwrap_or_else(|e| panic!("{name} SRGB override processing failed: {e:?}"));
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::empty(),
                )
                .validate(&resolved_srgb)
                .unwrap_or_else(|e| panic!("{name} SRGB post-override validation failed: {e:?}"));
            }
        }
    }

    #[test]
    fn gtao_prepare_slot_allocates_when_enabled_and_releases_when_disabled() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            loop {
                if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                std::thread::yield_now();
            }
        }
        let instance = wgpu::Instance::default();
        let Ok(adapter) =
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })) else {
            return;
        };
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Test GTAO Depth"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let camera = Camera::default();
        let mut slot: Option<GtaoPass> = None;

        GtaoPass::prepare_slot(
            &mut slot,
            &device,
            &queue,
            &depth_view,
            (64, 64),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &camera,
            GtaoConfig::default(),
        );
        assert!(slot.is_none());

        GtaoPass::prepare_slot(
            &mut slot,
            &device,
            &queue,
            &depth_view,
            (64, 64),
            wgpu::TextureFormat::Rgba8Unorm,
            &camera,
            GtaoConfig {
                quality: AoQuality::High,
                ..GtaoConfig::default()
            },
        );
        assert!(slot.as_ref().is_some_and(GtaoPass::is_active));
        assert_eq!(
            slot.as_ref().map(|g| g.target_format),
            Some(wgpu::TextureFormat::Rgba8Unorm)
        );
        assert_eq!(
            slot.as_ref().and_then(GtaoPass::half_res_size),
            Some((32, 32))
        );

        GtaoPass::prepare_slot(
            &mut slot,
            &device,
            &queue,
            &depth_view,
            (64, 64),
            wgpu::TextureFormat::Bgra8UnormSrgb,
            &camera,
            GtaoConfig {
                quality: AoQuality::High,
                ..GtaoConfig::default()
            },
        );
        assert!(slot.as_ref().is_some_and(GtaoPass::is_active));
        assert_eq!(
            slot.as_ref().map(|g| g.target_format),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );

        GtaoPass::prepare_slot(
            &mut slot,
            &device,
            &queue,
            &depth_view,
            (64, 64),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &camera,
            GtaoConfig::default(),
        );
        assert!(slot.as_ref().is_some_and(|g| !g.is_active()));
    }
}
