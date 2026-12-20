use super::*;

pub(super) const SURFACE_DEPTH_BIAS: i32 = 64;

pub(super) const BED_DEPTH_BIAS: i32 = 16;

pub(super) struct WaterPipelines {
    pub(super) bed_media: wgpu::RenderPipeline,
    pub(super) bed_media_detail: wgpu::RenderPipeline,
    pub(super) bed_dry: wgpu::RenderPipeline,
    pub(super) keep: wgpu::RenderPipeline,
    pub(super) surface_under: wgpu::RenderPipeline,
    pub(super) surface: wgpu::RenderPipeline,
    pub(super) bed_under: wgpu::RenderPipeline,
    pub(super) bed_under_detail: wgpu::RenderPipeline,
    pub(super) surface_depth: wgpu::RenderPipeline,
    pub(super) refl_half: wgpu::RenderPipeline,
    pub(super) wet: Option<wgpu::RenderPipeline>,
    pub(super) empty_group: wgpu::BindGroup,
}

impl WaterPipelines {
    #[inline(never)]
    pub(super) fn new(
        device: &wgpu::Device,
        terrain: &TerrainRenderer,
        layout: &wgpu::BindGroupLayout,
        refl_half_bgl: &wgpu::BindGroupLayout,
        settings: &WaterSettings,
        display_format: wgpu::TextureFormat,
    ) -> Self {
        let empty = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Water Empty Group"),
            entries: &[],
        });
        let detail_layout = crate::detail::DetailTextures::bind_group_layout(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Water Pipeline Layout"),
            bind_group_layouts: &[
                Some(&terrain.uniform_bind_group_layout),
                Some(&terrain.texture_bind_group_layout),
                Some(&empty),
                Some(layout),
            ],
            immediate_size: 0,
        });
        let detail_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Water Detail Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&terrain.uniform_bind_group_layout),
                    Some(&terrain.texture_bind_group_layout),
                    Some(&detail_layout),
                    Some(layout),
                ],
                immediate_size: 0,
            });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Water WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(WaterShading::SHADER_SRC.into()),
        });
        let plain_buffers = [Some(TerrainVertex::desc())];
        let detail_buffers = [
            Some(TerrainVertex::desc()),
            Some(crate::detail::DetailVertex::desc()),
        ];
        let pipeline = |label: &str,
                        format: wgpu::TextureFormat,
                        vertex: &str,
                        fragment: Option<&str>,
                        blend: wgpu::BlendState,
                        write: bool,
                        compare: wgpu::CompareFunction,
                        detail: bool| {
            let mut constants = crate::scene_constants(format).to_vec();
            if crate::is_ten_bit(display_format) {
                constants.push(("WATER_DITHER_LEVELS", 1023.0));
            }
            let targets = [Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: if fragment.is_some() {
                    wgpu::ColorWrites::ALL
                } else {
                    wgpu::ColorWrites::empty()
                },
            })];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(if detail {
                    &detail_pipeline_layout
                } else {
                    &pipeline_layout
                }),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    buffers: if detail {
                        &detail_buffers
                    } else {
                        &plain_buffers
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment.unwrap_or("fs_depth_only")),
                    targets: &targets,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: terrain
                    .config
                    .depth_format
                    .map(|format| wgpu::DepthStencilState {
                        format,
                        depth_write_enabled: Some(write),
                        depth_compare: Some(compare),
                        stencil: wgpu::StencilState::default(),
                        bias: if vertex == "vs_surface" {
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
        };
        let under = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let under = wgpu::BlendState {
            color: under,
            alpha: under,
        };
        let scale = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::Src,
            operation: wgpu::BlendOperation::Add,
        };
        let scale = wgpu::BlendState {
            color: scale,
            alpha: scale,
        };
        use wgpu::CompareFunction::{Less, LessEqual};
        let bed_media_pipeline = pipeline(
            "Water Bed Media Pipeline",
            terrain.config.target_format,
            "vs_bed",
            Some("fs_bed_media"),
            wgpu::BlendState::REPLACE,
            true,
            Less,
            false,
        );
        let bed_media_detail_pipeline = pipeline(
            "Water Bed Media Detail Pipeline",
            terrain.config.target_format,
            "vs_bed_detail",
            Some("fs_bed_media_detail"),
            wgpu::BlendState::REPLACE,
            true,
            Less,
            true,
        );
        let bed_dry_pipeline = pipeline(
            "Water Bed Dry Pipeline",
            terrain.config.target_format,
            "vs_bed",
            Some("fs_bed_dry"),
            wgpu::BlendState::REPLACE,
            true,
            Less,
            false,
        );
        let keep_pipeline = pipeline(
            "Water Reflection Keep Pipeline",
            display_format,
            "vs_surface",
            Some("fs_reflection_keep"),
            scale,
            false,
            Less,
            false,
        );
        let surface_under_pipeline = pipeline(
            "Water Surface Under Pipeline",
            display_format,
            "vs_surface",
            Some("fs_surface_under"),
            under,
            false,
            Less,
            false,
        );
        let surface_pipeline = pipeline(
            "Water Surface Pipeline",
            display_format,
            "vs_surface",
            Some("fs_surface"),
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
            },
            false,
            Less,
            false,
        );
        let bed_under_pipeline = pipeline(
            "Water Bed Under Pipeline",
            display_format,
            "vs_bed",
            Some("fs_bed_under"),
            under,
            false,
            LessEqual,
            false,
        );
        let bed_under_detail_pipeline = pipeline(
            "Water Bed Under Detail Pipeline",
            display_format,
            "vs_bed_detail",
            Some("fs_bed_under_detail"),
            under,
            false,
            LessEqual,
            true,
        );
        let surface_depth_pipeline = pipeline(
            "Water Surface Depth Pipeline",
            terrain.config.target_format,
            "vs_surface",
            None,
            wgpu::BlendState::REPLACE,
            true,
            Less,
            false,
        );
        let wet_pipeline = (settings.wet_sand || settings.physical).then(|| {
            pipeline(
                "Water Wet Sand Pipeline",
                terrain.config.target_format,
                "vs_bed",
                Some("fs_wet"),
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
                LessEqual,
                false,
            )
        });
        let empty_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Water Empty Bind Group"),
            layout: &empty,
            entries: &[],
        });
        let refl_half_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Water Half-Res Reflection Trace Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&terrain.uniform_bind_group_layout),
                    Some(&terrain.texture_bind_group_layout),
                    Some(&empty),
                    Some(refl_half_bgl),
                ],
                immediate_size: 0,
            });
        let refl_half_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Water Half-Res Reflection Trace WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(WaterShading::REFL_HALF_SHADER_SRC.into()),
        });
        let refl_half_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Water Half-Res Reflection Trace Pipeline"),
            layout: Some(&refl_half_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &refl_half_shader,
                entry_point: Some("vs_surface"),
                buffers: &plain_buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &refl_half_shader,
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
        });
        Self {
            bed_media: bed_media_pipeline,
            bed_media_detail: bed_media_detail_pipeline,
            bed_dry: bed_dry_pipeline,
            keep: keep_pipeline,
            surface_under: surface_under_pipeline,
            surface: surface_pipeline,
            bed_under: bed_under_pipeline,
            bed_under_detail: bed_under_detail_pipeline,
            surface_depth: surface_depth_pipeline,
            refl_half: refl_half_pipeline,
            wet: wet_pipeline,
            empty_group,
        }
    }
}
