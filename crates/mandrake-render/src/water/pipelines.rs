use std::sync::{Arc, Mutex, OnceLock};

use super::*;

pub(super) const SURFACE_DEPTH_BIAS: i32 = 64;
pub(super) const BED_DEPTH_BIAS: i32 = 16;

pub(super) const VS_BED_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_header_scene.wgsl"),
    include_str!("../../shaders/water_header_vertex.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water_vs_bed.wgsl"),
);

pub(super) const VS_SURFACE_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_header_scene.wgsl"),
    include_str!("../../shaders/water_header_vertex.wgsl"),
    include_str!("../../shaders/water_header_noise.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_vs_surface.wgsl"),
);

pub(super) const FS_SIMPLE_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_simple.wgsl"),
);

pub(super) const FS_BED_MEDIA_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/filter_helpers.wgsl"),
    include_str!("../../shaders/terrain.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_bed_detail.wgsl"),
    include_str!("../../shaders/water_bed_media.wgsl"),
);

pub(super) const FS_BED_UNDER_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/filter_helpers.wgsl"),
    include_str!("../../shaders/terrain.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_bed_detail.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_fetch.wgsl"),
    include_str!("../../shaders/water_shore.wgsl"),
    include_str!("../../shaders/water_light.wgsl"),
    include_str!("../../shaders/water_column.wgsl"),
    include_str!("../../shaders/water_wet_terms.wgsl"),
    include_str!("../../shaders/water_bed.wgsl"),
);

pub(super) const FS_SURFACE_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/water_header_sampler.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_fetch.wgsl"),
    include_str!("../../shaders/water_waves.wgsl"),
    include_str!("../../shaders/water_shore.wgsl"),
    include_str!("../../shaders/water_light.wgsl"),
    include_str!("../../shaders/water_surface.wgsl"),
);

pub(super) const FS_WET_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/water_header_sampler.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_fetch.wgsl"),
    include_str!("../../shaders/water_shore.wgsl"),
    include_str!("../../shaders/water_light.wgsl"),
    include_str!("../../shaders/water_column.wgsl"),
    include_str!("../../shaders/water_wet_terms.wgsl"),
    include_str!("../../shaders/water_wet.wgsl"),
);

pub(super) const FS_REFL_HALF_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_header_scene.wgsl"),
    include_str!("../../shaders/water_header_sun.wgsl"),
    include_str!("../../shaders/water_header_diffuse.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_fetch.wgsl"),
    include_str!("../../shaders/water_waves.wgsl"),
    include_str!("../../shaders/water_refl_half.wgsl"),
);

pub(super) const FS_NON_PHYSICAL_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/filter_helpers.wgsl"),
    include_str!("../../shaders/terrain.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water.wgsl"),
    include_str!("../../shaders/water_fetch.wgsl"),
    include_str!("../../shaders/water_waves.wgsl"),
    include_str!("../../shaders/water_shore.wgsl"),
    include_str!("../../shaders/water_light.wgsl"),
    include_str!("../../shaders/water_surface.wgsl"),
    include_str!("../../shaders/water_non_physical.wgsl"),
);

pub(super) const VS_LOW_SURFACE_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_header_scene.wgsl"),
    include_str!("../../shaders/water_header_vertex.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water_low_vs_surface.wgsl"),
);

pub(super) const FS_LOW_SURFACE_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/water_header_scene.wgsl"),
    include_str!("../../shaders/water_header_sun.wgsl"),
    include_str!("../../shaders/water_header_sampler.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water_low_surface.wgsl"),
);

pub(super) const FS_LOW_BED_UNDER_SHADER_SRC: &str = concat!(
    include_str!("../../shaders/scene_uniforms.wgsl"),
    include_str!("../../shaders/filter_helpers.wgsl"),
    include_str!("../../shaders/terrain.wgsl"),
    include_str!("../../shaders/fog.wgsl"),
    include_str!("../../shaders/water_types.wgsl"),
    include_str!("../../shaders/water_bed_detail.wgsl"),
    include_str!("../../shaders/water_grid.wgsl"),
    include_str!("../../shaders/water_low_bed.wgsl"),
);

pub(super) struct SharedWaterShaders {
    pub(super) device: wgpu::Device,
    pub(super) water_layout: wgpu::BindGroupLayout,
    pub(super) refl_half_layout: wgpu::BindGroupLayout,
    pub(super) empty_layout: wgpu::BindGroupLayout,
    pub(super) empty_group: wgpu::BindGroup,
    detail_layout: OnceLock<wgpu::BindGroupLayout>,
    vs_bed: OnceLock<wgpu::ShaderModule>,
    vs_surface: OnceLock<wgpu::ShaderModule>,
    fs_simple: OnceLock<wgpu::ShaderModule>,
    fs_bed_media: OnceLock<wgpu::ShaderModule>,
    fs_bed_under: OnceLock<wgpu::ShaderModule>,
    fs_surface: OnceLock<wgpu::ShaderModule>,
    fs_wet: OnceLock<wgpu::ShaderModule>,
    fs_refl_half: OnceLock<wgpu::ShaderModule>,
    fs_non_physical: OnceLock<wgpu::ShaderModule>,
    vs_low_surface: OnceLock<wgpu::ShaderModule>,
    fs_low_surface: OnceLock<wgpu::ShaderModule>,
    fs_low_bed_under: OnceLock<wgpu::ShaderModule>,
    category4: OnceLock<wgpu::ShaderModule>,
}

impl SharedWaterShaders {
    fn new(device: &wgpu::Device) -> Self {
        let water_layout = layout(device);
        let refl_half_layout = refl_half_layout(device);
        let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Water Empty Group"),
            entries: &[],
        });
        let empty_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Water Empty Bind Group"),
            layout: &empty_layout,
            entries: &[],
        });
        Self {
            device: device.clone(),
            water_layout,
            refl_half_layout,
            empty_layout,
            empty_group,
            detail_layout: OnceLock::new(),
            vs_bed: OnceLock::new(),
            vs_surface: OnceLock::new(),
            fs_simple: OnceLock::new(),
            fs_bed_media: OnceLock::new(),
            fs_bed_under: OnceLock::new(),
            fs_surface: OnceLock::new(),
            fs_wet: OnceLock::new(),
            fs_refl_half: OnceLock::new(),
            fs_non_physical: OnceLock::new(),
            vs_low_surface: OnceLock::new(),
            fs_low_surface: OnceLock::new(),
            fs_low_bed_under: OnceLock::new(),
            category4: OnceLock::new(),
        }
    }

    fn compile(&self, label: &str, src: &str) -> wgpu::ShaderModule {
        self.device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            })
    }

    pub(super) fn detail_layout(&self) -> &wgpu::BindGroupLayout {
        self.detail_layout
            .get_or_init(|| crate::detail::DetailTextures::bind_group_layout(&self.device))
    }

    pub(super) fn vs_bed(&self) -> &wgpu::ShaderModule {
        self.vs_bed
            .get_or_init(|| self.compile("Water Bed Vertex WGSL", VS_BED_SHADER_SRC))
    }

    pub(super) fn vs_surface(&self) -> &wgpu::ShaderModule {
        self.vs_surface
            .get_or_init(|| self.compile("Water Surface Vertex WGSL", VS_SURFACE_SHADER_SRC))
    }

    pub(super) fn fs_simple(&self) -> &wgpu::ShaderModule {
        self.fs_simple
            .get_or_init(|| self.compile("Water Simple Fragment WGSL", FS_SIMPLE_SHADER_SRC))
    }

    pub(super) fn fs_bed_media(&self) -> &wgpu::ShaderModule {
        self.fs_bed_media
            .get_or_init(|| self.compile("Water Bed Media Fragment WGSL", FS_BED_MEDIA_SHADER_SRC))
    }

    pub(super) fn fs_bed_under(&self) -> &wgpu::ShaderModule {
        self.fs_bed_under
            .get_or_init(|| self.compile("Water Bed Under Fragment WGSL", FS_BED_UNDER_SHADER_SRC))
    }

    pub(super) fn fs_surface(&self) -> &wgpu::ShaderModule {
        self.fs_surface
            .get_or_init(|| self.compile("Water Surface Fragment WGSL", FS_SURFACE_SHADER_SRC))
    }

    pub(super) fn fs_wet(&self) -> &wgpu::ShaderModule {
        self.fs_wet
            .get_or_init(|| self.compile("Water Wet Sand Fragment WGSL", FS_WET_SHADER_SRC))
    }

    pub(super) fn fs_refl_half(&self) -> &wgpu::ShaderModule {
        self.fs_refl_half.get_or_init(|| {
            self.compile(
                "Water Half-Res Reflection Trace Fragment WGSL",
                FS_REFL_HALF_SHADER_SRC,
            )
        })
    }

    pub(super) fn fs_non_physical(&self) -> &wgpu::ShaderModule {
        self.fs_non_physical.get_or_init(|| {
            self.compile(
                "Water Non-Physical Surface Fragment WGSL",
                FS_NON_PHYSICAL_SHADER_SRC,
            )
        })
    }

    pub(super) fn vs_low_surface(&self) -> &wgpu::ShaderModule {
        self.vs_low_surface.get_or_init(|| {
            self.compile("Water Low Surface Vertex WGSL", VS_LOW_SURFACE_SHADER_SRC)
        })
    }

    pub(super) fn fs_low_surface(&self) -> &wgpu::ShaderModule {
        self.fs_low_surface.get_or_init(|| {
            self.compile("Water Low Surface Fragment WGSL", FS_LOW_SURFACE_SHADER_SRC)
        })
    }

    pub(super) fn fs_low_bed_under(&self) -> &wgpu::ShaderModule {
        self.fs_low_bed_under.get_or_init(|| {
            self.compile(
                "Water Low Bed Under Fragment WGSL",
                FS_LOW_BED_UNDER_SHADER_SRC,
            )
        })
    }

    pub(super) fn category4(&self) -> &wgpu::ShaderModule {
        self.category4
            .get_or_init(|| self.compile("Water Category 4 WGSL", WaterCategory4::SHADER_SRC))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WaterPipelineFormatKey {
    pub(super) target_format: wgpu::TextureFormat,
    pub(super) depth_format: Option<wgpu::TextureFormat>,
    pub(super) display_format: wgpu::TextureFormat,
}

pub(super) struct CachedWaterPipelines {
    shaders: Arc<SharedWaterShaders>,
    uniform_bgl: wgpu::BindGroupLayout,
    texture_bgl: wgpu::BindGroupLayout,
    key: WaterPipelineFormatKey,
    pipeline_layout: OnceLock<wgpu::PipelineLayout>,
    detail_pipeline_layout: OnceLock<wgpu::PipelineLayout>,
    refl_half_pipeline_layout: OnceLock<wgpu::PipelineLayout>,
    bed_media: OnceLock<wgpu::RenderPipeline>,
    bed_media_detail: OnceLock<wgpu::RenderPipeline>,
    bed_dry: OnceLock<wgpu::RenderPipeline>,
    keep: OnceLock<wgpu::RenderPipeline>,
    surface_under: OnceLock<wgpu::RenderPipeline>,
    surface: OnceLock<wgpu::RenderPipeline>,
    bed_under: OnceLock<wgpu::RenderPipeline>,
    bed_under_detail: OnceLock<wgpu::RenderPipeline>,
    surface_depth: OnceLock<wgpu::RenderPipeline>,
    low_keep: OnceLock<wgpu::RenderPipeline>,
    low_surface: OnceLock<wgpu::RenderPipeline>,
    low_bed_under: OnceLock<wgpu::RenderPipeline>,
    low_bed_under_detail: OnceLock<wgpu::RenderPipeline>,
    low_surface_depth: OnceLock<wgpu::RenderPipeline>,
    refl_half: OnceLock<wgpu::RenderPipeline>,
    wet: OnceLock<wgpu::RenderPipeline>,
}

impl CachedWaterPipelines {
    fn new(
        shaders: Arc<SharedWaterShaders>,
        terrain: &TerrainRenderer,
        key: WaterPipelineFormatKey,
    ) -> Self {
        Self {
            shaders,
            uniform_bgl: terrain.uniform_bind_group_layout.clone(),
            texture_bgl: terrain.texture_bind_group_layout.clone(),
            key,
            pipeline_layout: OnceLock::new(),
            detail_pipeline_layout: OnceLock::new(),
            refl_half_pipeline_layout: OnceLock::new(),
            bed_media: OnceLock::new(),
            bed_media_detail: OnceLock::new(),
            bed_dry: OnceLock::new(),
            keep: OnceLock::new(),
            surface_under: OnceLock::new(),
            surface: OnceLock::new(),
            bed_under: OnceLock::new(),
            bed_under_detail: OnceLock::new(),
            surface_depth: OnceLock::new(),
            low_keep: OnceLock::new(),
            low_surface: OnceLock::new(),
            low_bed_under: OnceLock::new(),
            low_bed_under_detail: OnceLock::new(),
            low_surface_depth: OnceLock::new(),
            refl_half: OnceLock::new(),
            wet: OnceLock::new(),
        }
    }

    pub(super) fn empty_group(&self) -> &wgpu::BindGroup {
        &self.shaders.empty_group
    }

    fn plain_layout(&self) -> &wgpu::PipelineLayout {
        self.pipeline_layout.get_or_init(|| {
            self.shaders
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Water Pipeline Layout"),
                    bind_group_layouts: &[
                        Some(&self.uniform_bgl),
                        Some(&self.texture_bgl),
                        Some(&self.shaders.empty_layout),
                        Some(&self.shaders.water_layout),
                    ],
                    immediate_size: 0,
                })
        })
    }

    fn detail_layout(&self) -> &wgpu::PipelineLayout {
        self.detail_pipeline_layout.get_or_init(|| {
            let detail_bgl = self.shaders.detail_layout();
            self.shaders
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Water Detail Pipeline Layout"),
                    bind_group_layouts: &[
                        Some(&self.uniform_bgl),
                        Some(&self.texture_bgl),
                        Some(detail_bgl),
                        Some(&self.shaders.water_layout),
                    ],
                    immediate_size: 0,
                })
        })
    }

    fn refl_half_layout(&self) -> &wgpu::PipelineLayout {
        self.refl_half_pipeline_layout.get_or_init(|| {
            self.shaders
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Water Half-Res Reflection Trace Pipeline Layout"),
                    bind_group_layouts: &[
                        Some(&self.uniform_bgl),
                        Some(&self.texture_bgl),
                        Some(&self.shaders.empty_layout),
                        Some(&self.shaders.refl_half_layout),
                    ],
                    immediate_size: 0,
                })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_pipeline(
        &self,
        label: &str,
        format: wgpu::TextureFormat,
        vs_module: &wgpu::ShaderModule,
        vertex: &str,
        fs_module: &wgpu::ShaderModule,
        fragment: &str,
        color_writes: wgpu::ColorWrites,
        constants: &[(&str, f64)],
        blend: wgpu::BlendState,
        write: bool,
        compare: wgpu::CompareFunction,
        detail: bool,
    ) -> wgpu::RenderPipeline {
        let plain_buffers = [Some(TerrainVertex::desc())];
        let detail_buffers = [
            Some(TerrainVertex::desc()),
            Some(crate::detail::DetailVertex::desc()),
        ];
        let targets = [Some(wgpu::ColorTargetState {
            format,
            blend: Some(blend),
            write_mask: color_writes,
        })];
        self.shaders
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(if detail {
                    self.detail_layout()
                } else {
                    self.plain_layout()
                }),
                vertex: wgpu::VertexState {
                    module: vs_module,
                    entry_point: Some(vertex),
                    buffers: if detail {
                        &detail_buffers
                    } else {
                        &plain_buffers
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: fs_module,
                    entry_point: Some(fragment),
                    targets: &targets,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: self.key.depth_format.map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: wgpu::StencilState::default(),
                    bias: if matches!(vertex, "vs_surface" | "vs_low_surface") {
                        wgpu::DepthBiasState {
                            constant: SURFACE_DEPTH_BIAS,
                            slope_scale: 2.0,
                            clamp: 0.0,
                        }
                    } else {
                        wgpu::DepthBiasState {
                            constant: -BED_DEPTH_BIAS,
                            slope_scale: 0.0,
                            clamp: 0.0,
                        }
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }

    fn under_blend() -> wgpu::BlendState {
        let under = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        wgpu::BlendState {
            color: under,
            alpha: under,
        }
    }

    fn scale_blend() -> wgpu::BlendState {
        let scale = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::Src,
            operation: wgpu::BlendOperation::Add,
        };
        wgpu::BlendState {
            color: scale,
            alpha: scale,
        }
    }

    pub(super) fn bed_media(&self) -> &wgpu::RenderPipeline {
        self.bed_media.get_or_init(|| {
            self.build_pipeline(
                "Water Bed Media Pipeline",
                self.key.target_format,
                self.shaders.vs_bed(),
                "vs_bed",
                self.shaders.fs_bed_media(),
                "fs_bed_media",
                wgpu::ColorWrites::ALL,
                crate::scene_constants(self.key.target_format),
                wgpu::BlendState::REPLACE,
                true,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn bed_media_detail(&self) -> &wgpu::RenderPipeline {
        self.bed_media_detail.get_or_init(|| {
            self.build_pipeline(
                "Water Bed Media Detail Pipeline",
                self.key.target_format,
                self.shaders.vs_bed(),
                "vs_bed_detail",
                self.shaders.fs_bed_media(),
                "fs_bed_media_detail",
                wgpu::ColorWrites::ALL,
                crate::scene_constants(self.key.target_format),
                wgpu::BlendState::REPLACE,
                true,
                wgpu::CompareFunction::Less,
                true,
            )
        })
    }

    pub(super) fn bed_dry(&self) -> &wgpu::RenderPipeline {
        self.bed_dry.get_or_init(|| {
            self.build_pipeline(
                "Water Bed Dry Pipeline",
                self.key.target_format,
                self.shaders.vs_bed(),
                "vs_bed",
                self.shaders.fs_simple(),
                "fs_bed_dry",
                wgpu::ColorWrites::ALL,
                &[],
                wgpu::BlendState::REPLACE,
                true,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn keep(&self) -> &wgpu::RenderPipeline {
        self.keep.get_or_init(|| {
            self.build_pipeline(
                "Water Reflection Keep Pipeline",
                self.key.display_format,
                self.shaders.vs_surface(),
                "vs_surface",
                self.shaders.fs_non_physical(),
                "fs_reflection_keep",
                wgpu::ColorWrites::ALL,
                &[],
                Self::scale_blend(),
                false,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn surface_under(&self) -> &wgpu::RenderPipeline {
        self.surface_under.get_or_init(|| {
            self.build_pipeline(
                "Water Surface Under Pipeline",
                self.key.display_format,
                self.shaders.vs_surface(),
                "vs_surface",
                self.shaders.fs_non_physical(),
                "fs_surface_under",
                wgpu::ColorWrites::ALL,
                &[],
                Self::under_blend(),
                false,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn surface(&self) -> &wgpu::RenderPipeline {
        self.surface.get_or_init(|| {
            let over_premul = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            };
            self.build_pipeline(
                "Water Surface Pipeline",
                self.key.display_format,
                self.shaders.vs_surface(),
                "vs_surface",
                self.shaders.fs_surface(),
                "fs_surface",
                wgpu::ColorWrites::ALL,
                &[],
                wgpu::BlendState {
                    color: over_premul,
                    alpha: over_premul,
                },
                false,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn bed_under(&self) -> &wgpu::RenderPipeline {
        self.bed_under.get_or_init(|| {
            let dither_consts: &[(&str, f64)] = if crate::is_ten_bit(self.key.display_format) {
                &[("WATER_DITHER_LEVELS", 1023.0)]
            } else {
                &[]
            };
            self.build_pipeline(
                "Water Bed Under Pipeline",
                self.key.display_format,
                self.shaders.vs_bed(),
                "vs_bed",
                self.shaders.fs_bed_under(),
                "fs_bed_under",
                wgpu::ColorWrites::ALL,
                dither_consts,
                Self::under_blend(),
                false,
                wgpu::CompareFunction::LessEqual,
                false,
            )
        })
    }

    pub(super) fn bed_under_detail(&self) -> &wgpu::RenderPipeline {
        self.bed_under_detail.get_or_init(|| {
            let dither_consts: &[(&str, f64)] = if crate::is_ten_bit(self.key.display_format) {
                &[("WATER_DITHER_LEVELS", 1023.0)]
            } else {
                &[]
            };
            self.build_pipeline(
                "Water Bed Under Detail Pipeline",
                self.key.display_format,
                self.shaders.vs_bed(),
                "vs_bed_detail",
                self.shaders.fs_bed_under(),
                "fs_bed_under_detail",
                wgpu::ColorWrites::ALL,
                dither_consts,
                Self::under_blend(),
                false,
                wgpu::CompareFunction::LessEqual,
                true,
            )
        })
    }

    pub(super) fn surface_depth(&self) -> &wgpu::RenderPipeline {
        self.surface_depth.get_or_init(|| {
            self.build_pipeline(
                "Water Surface Depth Pipeline",
                self.key.target_format,
                self.shaders.vs_surface(),
                "vs_surface",
                self.shaders.fs_simple(),
                "fs_depth_only",
                wgpu::ColorWrites::empty(),
                &[],
                wgpu::BlendState::REPLACE,
                true,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn low_keep(&self) -> &wgpu::RenderPipeline {
        self.low_keep.get_or_init(|| {
            self.build_pipeline(
                "Water Low Reflection Keep Pipeline",
                self.key.display_format,
                self.shaders.vs_low_surface(),
                "vs_low_surface",
                self.shaders.fs_low_surface(),
                "fs_low_keep",
                wgpu::ColorWrites::ALL,
                &[],
                Self::scale_blend(),
                false,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn low_surface(&self) -> &wgpu::RenderPipeline {
        self.low_surface.get_or_init(|| {
            self.build_pipeline(
                "Water Low Surface Pipeline",
                self.key.display_format,
                self.shaders.vs_low_surface(),
                "vs_low_surface",
                self.shaders.fs_low_surface(),
                "fs_low_surface",
                wgpu::ColorWrites::ALL,
                &[],
                Self::under_blend(),
                false,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn low_bed_under(&self) -> &wgpu::RenderPipeline {
        self.low_bed_under.get_or_init(|| {
            let dither_consts: &[(&str, f64)] = if crate::is_ten_bit(self.key.display_format) {
                &[("WATER_DITHER_LEVELS", 1023.0)]
            } else {
                &[]
            };
            self.build_pipeline(
                "Water Low Bed Under Pipeline",
                self.key.display_format,
                self.shaders.vs_bed(),
                "vs_bed",
                self.shaders.fs_low_bed_under(),
                "fs_low_bed_under",
                wgpu::ColorWrites::ALL,
                dither_consts,
                Self::under_blend(),
                false,
                wgpu::CompareFunction::LessEqual,
                false,
            )
        })
    }

    pub(super) fn low_bed_under_detail(&self) -> &wgpu::RenderPipeline {
        self.low_bed_under_detail.get_or_init(|| {
            let dither_consts: &[(&str, f64)] = if crate::is_ten_bit(self.key.display_format) {
                &[("WATER_DITHER_LEVELS", 1023.0)]
            } else {
                &[]
            };
            self.build_pipeline(
                "Water Low Bed Under Detail Pipeline",
                self.key.display_format,
                self.shaders.vs_bed(),
                "vs_bed_detail",
                self.shaders.fs_low_bed_under(),
                "fs_low_bed_under_detail",
                wgpu::ColorWrites::ALL,
                dither_consts,
                Self::under_blend(),
                false,
                wgpu::CompareFunction::LessEqual,
                true,
            )
        })
    }

    pub(super) fn low_surface_depth(&self) -> &wgpu::RenderPipeline {
        self.low_surface_depth.get_or_init(|| {
            self.build_pipeline(
                "Water Low Surface Depth Pipeline",
                self.key.target_format,
                self.shaders.vs_low_surface(),
                "vs_low_surface",
                self.shaders.fs_simple(),
                "fs_depth_only",
                wgpu::ColorWrites::empty(),
                &[],
                wgpu::BlendState::REPLACE,
                true,
                wgpu::CompareFunction::Less,
                false,
            )
        })
    }

    pub(super) fn wet(&self) -> &wgpu::RenderPipeline {
        self.wet.get_or_init(|| {
            self.build_pipeline(
                "Water Wet Sand Pipeline",
                self.key.target_format,
                self.shaders.vs_bed(),
                "vs_bed",
                self.shaders.fs_wet(),
                "fs_wet",
                wgpu::ColorWrites::ALL,
                crate::scene_constants(self.key.target_format),
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::SrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
                false,
                wgpu::CompareFunction::LessEqual,
                false,
            )
        })
    }

    pub(super) fn refl_half(&self) -> &wgpu::RenderPipeline {
        self.refl_half.get_or_init(|| {
            let plain_buffers = [Some(TerrainVertex::desc())];
            self.shaders
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Water Half-Res Reflection Trace Pipeline"),
                    layout: Some(self.refl_half_layout()),
                    vertex: wgpu::VertexState {
                        module: self.shaders.vs_surface(),
                        entry_point: Some("vs_surface"),
                        buffers: &plain_buffers,
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: self.shaders.fs_refl_half(),
                        entry_point: Some("fs_surface_refl_half"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: SSR_HALF_FORMAT,
                            blend: Some(wgpu::BlendState::REPLACE),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: Some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
        })
    }

    #[cfg(test)]
    pub(super) fn is_non_physical_compiled(&self) -> bool {
        self.keep.get().is_some()
            || self.surface_under.get().is_some()
            || self.shaders.fs_non_physical.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_detail_compiled(&self) -> bool {
        self.bed_media_detail.get().is_some()
            || self.bed_under_detail.get().is_some()
            || self.low_bed_under_detail.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_high_surface_compiled(&self) -> bool {
        self.surface.get().is_some()
            || self.surface_depth.get().is_some()
            || self.shaders.fs_surface.get().is_some()
            || self.shaders.vs_surface.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_high_bed_under_compiled(&self) -> bool {
        self.bed_under.get().is_some()
            || self.bed_under_detail.get().is_some()
            || self.shaders.fs_bed_under.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_low_compiled(&self) -> bool {
        self.low_keep.get().is_some()
            && self.low_surface.get().is_some()
            && self.low_bed_under.get().is_some()
            && self.low_surface_depth.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_wet_compiled(&self) -> bool {
        self.wet.get().is_some() || self.shaders.fs_wet.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_refl_half_compiled(&self) -> bool {
        self.refl_half.get().is_some() || self.shaders.fs_refl_half.get().is_some()
    }
}

struct SharedWaterPipelinesInner {
    shaders: Arc<SharedWaterShaders>,
    fft: OnceLock<crate::water::fft::SharedFftPipelines>,
    ssr: Arc<crate::water::ssr::SharedSsrPipelines>,
    ripple: OnceLock<crate::water::ripples::SharedRipplePipelines>,
    water_sets: Mutex<Vec<(WaterPipelineFormatKey, Arc<CachedWaterPipelines>)>>,
    category4_sets: Mutex<Vec<(Category4PipelineKey, Arc<CachedWaterCategory4>)>>,
}

#[derive(Clone)]
pub struct SharedWaterPipelines {
    inner: Arc<SharedWaterPipelinesInner>,
}

impl SharedWaterPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        #[allow(clippy::arc_with_non_send_sync)]
        let shaders = Arc::new(SharedWaterShaders::new(device));
        #[allow(clippy::arc_with_non_send_sync)]
        let ssr = Arc::new(crate::water::ssr::SharedSsrPipelines::new(device));
        #[allow(clippy::arc_with_non_send_sync)]
        let inner = Arc::new(SharedWaterPipelinesInner {
            shaders,
            fft: OnceLock::new(),
            ssr,
            ripple: OnceLock::new(),
            water_sets: Mutex::new(Vec::new()),
            category4_sets: Mutex::new(Vec::new()),
        });
        Self { inner }
    }

    pub(super) fn water_layout(&self) -> &wgpu::BindGroupLayout {
        &self.inner.shaders.water_layout
    }

    pub(super) fn refl_half_layout(&self) -> &wgpu::BindGroupLayout {
        &self.inner.shaders.refl_half_layout
    }

    pub(super) fn fft(&self) -> &crate::water::fft::SharedFftPipelines {
        self.inner
            .fft
            .get_or_init(|| crate::water::fft::SharedFftPipelines::new(&self.inner.shaders.device))
    }

    pub(super) fn ssr(&self) -> Arc<crate::water::ssr::SharedSsrPipelines> {
        Arc::clone(&self.inner.ssr)
    }

    pub(super) fn ripple(&self) -> &crate::water::ripples::SharedRipplePipelines {
        self.inner.ripple.get_or_init(|| {
            crate::water::ripples::SharedRipplePipelines::new(&self.inner.shaders.device)
        })
    }

    pub(super) fn water_pipelines(
        &self,
        terrain: &TerrainRenderer,
        display_format: wgpu::TextureFormat,
    ) -> Arc<CachedWaterPipelines> {
        let key = WaterPipelineFormatKey {
            target_format: terrain.config.target_format,
            depth_format: terrain.config.depth_format,
            display_format,
        };
        let mut guard = self
            .inner
            .water_sets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key) {
            return Arc::clone(cached);
        }
        #[allow(clippy::arc_with_non_send_sync)]
        let created = Arc::new(CachedWaterPipelines::new(
            Arc::clone(&self.inner.shaders),
            terrain,
            key,
        ));
        guard.push((key, Arc::clone(&created)));
        created
    }

    pub(super) fn category4_pipelines(
        &self,
        billboards: &crate::billboard::BillboardRenderer,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> Arc<CachedWaterCategory4> {
        let key = Category4PipelineKey {
            format: billboards.interface_format,
            depth_format,
        };
        let mut guard = self
            .inner
            .category4_sets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key) {
            return Arc::clone(cached);
        }
        #[allow(clippy::arc_with_non_send_sync)]
        let created = Arc::new(CachedWaterCategory4::new(
            Arc::clone(&self.inner.shaders),
            billboards,
            key,
        ));
        guard.push((key, Arc::clone(&created)));
        created
    }

    #[cfg(test)]
    pub(super) fn is_fft_compiled(&self) -> bool {
        self.inner.fft.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_ssr_compiled(&self) -> bool {
        self.inner.ssr.is_pipeline_compiled()
    }

    #[cfg(test)]
    pub(super) fn is_ripple_compiled(&self) -> bool {
        self.inner.ripple.get().is_some()
    }

    #[cfg(test)]
    pub(super) fn is_category4_compiled(&self) -> bool {
        self.inner.shaders.category4.get().is_some()
            || !self
                .inner
                .category4_sets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
    }
}
