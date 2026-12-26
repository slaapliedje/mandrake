use bytemuck::{Pod, Zeroable};
use mandrake_render::{GrowableGpuBuffer, clamp_extent_to_limits};
use wgpu::util::DeviceExt;

use crate::util::{normalize_vec3, upload_rgba_texture_array};

const BLOOM_LEVELS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnhancedFireKind {
    TorchFlame,
    CampfireFlame,
    GroundFlame,
    FireballCore,
    ExplosionCore,
    ExplosionSmoke,
    FireEmbers,
}

pub fn classify_fire_sprite(spri_tag: [u8; 4]) -> Option<EnhancedFireKind> {
    match &spri_tag {
        b"02tf" | b"18ca" | b"23tf" | b"11fp" => Some(EnhancedFireKind::TorchFlame),
        b"camp" | b"smfe" => Some(EnhancedFireKind::CampfireFlame),
        b"grfi" | b"grfj" => Some(EnhancedFireKind::GroundFlame),
        b"waf2" => Some(EnhancedFireKind::FireballCore),
        b"waex" | b"exhd" | b"spar" | b"spas" => Some(EnhancedFireKind::ExplosionCore),
        b"waec" | b"exse" | b"smok" | b"blac" | b"wacs" | b"grfs" => {
            Some(EnhancedFireKind::ExplosionSmoke)
        }
        b"cafi" | b"exsd" | b"exsc" => Some(EnhancedFireKind::FireEmbers),
        _ => None,
    }
}

pub const VOLUME_KIND_FLAME: f32 = 0.0;
pub const VOLUME_KIND_FIREBALL: f32 = 1.0;
pub const VOLUME_KIND_EXPLOSION: f32 = 2.0;
pub const VOLUME_KIND_SMOKE: f32 = 3.0;
pub const VOLUME_KIND_RIBBON: f32 = 4.0;
pub const VOLUME_KIND_MAGIC_BLAST: f32 = 5.0;
pub const VOLUME_KIND_FLAME_CROWN: f32 = 6.0;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct FireVolumeInstance {
    pub center_kind: [f32; 4],
    pub extents_age: [f32; 4],
    pub lean_seed: [f32; 4],
    pub params: [f32; 4],
}

impl FireVolumeInstance {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
            1 => Float32x4,
            2 => Float32x4,
            3 => Float32x4,
            4 => Float32x4,
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRS,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct FireSparkInstance {
    pub pos_size: [f32; 4],
    pub vel_temp: [f32; 4],
    pub alpha_stretch: [f32; 4],
}

impl FireSparkInstance {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRS,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct GroundFireCardInstance {
    pub base_width: [f32; 4],
    pub height_lean_seed: [f32; 4],
    pub layer_flip_int_fade: [f32; 4],
}

impl GroundFireCardInstance {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRS,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FireFrameParams {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 3],
    pub time_sec: f32,
    pub viewport_size: (u32, u32),
    pub sun_dir: [f32; 3],
    pub sun_color: [f32; 3],
    pub wind_vel: [f32; 3],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct FireFrameUniforms {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    camera_pos_time: [f32; 4],
    viewport_near_far: [f32; 4],
    sun_dir_strength: [f32; 4],
    sun_color_ambient: [f32; 4],
    wind_vel_pad: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PostUniforms {
    texel_size: [f32; 2],
    param0: f32,
    param1: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct CubeVertex {
    pos: [f32; 3],
}

impl CubeVertex {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ATTRS,
        }
    }
}

const CUBE_VERTS: [CubeVertex; 8] = [
    CubeVertex {
        pos: [-1.0, -1.0, -1.0],
    },
    CubeVertex {
        pos: [1.0, -1.0, -1.0],
    },
    CubeVertex {
        pos: [1.0, 1.0, -1.0],
    },
    CubeVertex {
        pos: [-1.0, 1.0, -1.0],
    },
    CubeVertex {
        pos: [-1.0, -1.0, 1.0],
    },
    CubeVertex {
        pos: [1.0, -1.0, 1.0],
    },
    CubeVertex {
        pos: [1.0, 1.0, 1.0],
    },
    CubeVertex {
        pos: [-1.0, 1.0, 1.0],
    },
];

// Outward-facing CCW winding so Face::Front culling renders only the back faces of each proxy box.
const CUBE_INDICES: [u16; 36] = [
    0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5, 0, 1, 5, 0, 5, 4, 3, 7,
    6, 3, 6, 2,
];

struct BloomLevel {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    src_bind_group: wgpu::BindGroup,
    bloom_bind_group: wgpu::BindGroup,
    down_uniform_bg: wgpu::BindGroup,
    up_uniform_bg: wgpu::BindGroup,
}

struct FireTargets {
    size: (u32, u32),
    _hdr_texture: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    hdr_src_bg: wgpu::BindGroup,
    bloom: [BloomLevel; BLOOM_LEVELS],
    composite_uniform_bg: wgpu::BindGroup,
    depth_bg: std::sync::Mutex<Option<(wgpu::TextureView, wgpu::BindGroup)>>,
}

pub struct M3EnhancedFireRenderer {
    target_format: wgpu::TextureFormat,
    encode_srgb_on_composite: bool,
    frame_uniform_buf: wgpu::Buffer,
    frame_uniform_bg: wgpu::BindGroup,
    depth_bgl: wgpu::BindGroupLayout,
    post_uniform_bgl: wgpu::BindGroupLayout,
    src_tex_bgl: wgpu::BindGroupLayout,
    bloom_tex_bgl: wgpu::BindGroupLayout,
    ground_tex_bgl: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    cube_vb: wgpu::Buffer,
    cube_ib: wgpu::Buffer,
    ground_card_pipeline: wgpu::RenderPipeline,
    volume_pipeline: wgpu::RenderPipeline,
    spark_pipeline: wgpu::RenderPipeline,
    bloom_prefilter_pipeline: wgpu::RenderPipeline,
    bloom_down_pipeline: wgpu::RenderPipeline,
    bloom_up_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    targets: FireTargets,
    _ground_tex: wgpu::Texture,
    ground_tex_bg: wgpu::BindGroup,
    ground_tex_layers: u32,
    ground_card_buf: GrowableGpuBuffer<GroundFireCardInstance>,
    volume_buf: GrowableGpuBuffer<FireVolumeInstance>,
    spark_buf: GrowableGpuBuffer<FireSparkInstance>,
    #[cfg(test)]
    depth_bg_builds: std::sync::atomic::AtomicU64,
}

impl M3EnhancedFireRenderer {
    pub fn ground_card_shader_src() -> &'static str {
        include_str!("../shaders/m3_fire_ground.wgsl")
    }

    pub fn volume_shader_src() -> &'static str {
        include_str!("../shaders/m3_fire_volume.wgsl")
    }

    pub fn spark_shader_src() -> &'static str {
        include_str!("../shaders/m3_fire_sparks.wgsl")
    }

    pub fn post_shader_src() -> &'static str {
        include_str!("../shaders/m3_fire_post.wgsl")
    }

    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> Self {
        let (w, h, _) = clamp_extent_to_limits(&device.limits(), size.0, size.1, 1);
        let size = (w, h);
        let encode_srgb_on_composite = !target_format.is_srgb();

        let frame_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("M3 Enhanced Fire Frame Uniforms"),
            size: std::mem::size_of::<FireFrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Fire Frame BGL"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let frame_uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Fire Frame BG"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniform_buf.as_entire_binding(),
            }],
        });

        let depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Fire Depth BGL"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });

        let post_uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Fire Post Uniform BGL"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let src_tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Fire Source Texture BGL"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bloom_tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Fire Bloom Texture BGL"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });

        let ground_tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Ground Fire Texture Array BGL"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Fire Linear Clamp Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let cube_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Fire Proxy Cube VB"),
            contents: bytemuck::cast_slice(&CUBE_VERTS),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let cube_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Fire Proxy Cube IB"),
            contents: bytemuck::cast_slice(&CUBE_INDICES),
            usage: wgpu::BufferUsages::INDEX,
        });

        let hdr_format = wgpu::TextureFormat::Rgba16Float;

        let volume_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Fire Volume Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::volume_shader_src().into()),
        });
        let vol_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Fire Volume Pipeline Layout"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&depth_bgl)],
            immediate_size: 0,
        });
        let premult_blend = wgpu::BlendState {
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
        };
        let volume_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Fire Volume Pipeline"),
            layout: Some(&vol_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &volume_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(CubeVertex::desc()), Some(FireVolumeInstance::desc())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &volume_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: hdr_format,
                    blend: Some(premult_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                // Render back faces so the raymarcher works even when the camera is inside a volume.
                cull_mode: Some(wgpu::Face::Front),
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ground_card_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Ground Fire Card Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::ground_card_shader_src().into()),
        });
        let ground_card_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Ground Fire Card Pipeline Layout"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&depth_bgl), Some(&ground_tex_bgl)],
            immediate_size: 0,
        });
        let ground_card_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Ground Fire Card Pipeline"),
            layout: Some(&ground_card_layout),
            vertex: wgpu::VertexState {
                module: &ground_card_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(GroundFireCardInstance::desc())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &ground_card_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: hdr_format,
                    blend: Some(premult_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let spark_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Fire Sparks Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::spark_shader_src().into()),
        });
        let additive_rgb_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let spark_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Fire Sparks Pipeline"),
            layout: Some(&vol_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &spark_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(FireSparkInstance::desc())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &spark_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: hdr_format,
                    blend: Some(additive_rgb_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Fire Post Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::post_shader_src().into()),
        });
        let bloom_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Fire Bloom Pipeline Layout"),
            bind_group_layouts: &[Some(&post_uniform_bgl), Some(&src_tex_bgl)],
            immediate_size: 0,
        });
        let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Fire Composite Pipeline Layout"),
            bind_group_layouts: &[
                Some(&post_uniform_bgl),
                Some(&src_tex_bgl),
                Some(&bloom_tex_bgl),
            ],
            immediate_size: 0,
        });

        let make_post_pipeline =
            |label: &str,
             layout: &wgpu::PipelineLayout,
             fs_entry: &str,
             format: wgpu::TextureFormat,
             blend: Option<wgpu::BlendState>| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: &post_shader,
                        entry_point: Some("vs_fullscreen"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &post_shader,
                        entry_point: Some(fs_entry),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };

        let bloom_prefilter_pipeline = make_post_pipeline(
            "M3 Fire Bloom Prefilter Pipeline",
            &bloom_layout,
            "fs_bloom_down_prefilter",
            hdr_format,
            None,
        );
        let bloom_down_pipeline = make_post_pipeline(
            "M3 Fire Bloom Downsample Pipeline",
            &bloom_layout,
            "fs_bloom_down",
            hdr_format,
            None,
        );
        let bloom_up_pipeline = make_post_pipeline(
            "M3 Fire Bloom Upsample Pipeline",
            &bloom_layout,
            "fs_bloom_up",
            hdr_format,
            Some(additive_rgb_blend),
        );
        let composite_pipeline = make_post_pipeline(
            "M3 Fire Composite Pipeline",
            &composite_layout,
            "fs_composite",
            target_format,
            Some(premult_blend),
        );

        let targets = Self::allocate_targets(
            device,
            size,
            encode_srgb_on_composite,
            &post_uniform_bgl,
            &src_tex_bgl,
            &bloom_tex_bgl,
            &linear_sampler,
        );

        let (_ground_tex, ground_tex_bg) =
            Self::create_blank_ground_tex(device, &ground_tex_bgl, &linear_sampler);

        Self {
            target_format,
            encode_srgb_on_composite,
            frame_uniform_buf,
            frame_uniform_bg,
            depth_bgl,
            post_uniform_bgl,
            src_tex_bgl,
            bloom_tex_bgl,
            ground_tex_bgl,
            linear_sampler,
            cube_vb,
            cube_ib,
            ground_card_pipeline,
            volume_pipeline,
            spark_pipeline,
            bloom_prefilter_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            composite_pipeline,
            targets,
            _ground_tex,
            ground_tex_bg,
            ground_tex_layers: 0,
            ground_card_buf: GrowableGpuBuffer::new(
                wgpu::BufferUsages::VERTEX,
                64,
                "M3 Ground Fire Card Instances",
            ),
            volume_buf: GrowableGpuBuffer::new(
                wgpu::BufferUsages::VERTEX,
                32,
                "M3 Fire Volume Instances",
            ),
            spark_buf: GrowableGpuBuffer::new(
                wgpu::BufferUsages::VERTEX,
                64,
                "M3 Fire Spark Instances",
            ),
            #[cfg(test)]
            depth_bg_builds: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn create_blank_ground_tex(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Ground Fire Fallback Texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let bg = Self::create_ground_tex_bg(device, layout, &tex, 1, sampler);
        (tex, bg)
    }

    fn create_ground_tex_bg(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        texture: &wgpu::Texture,
        layer_count: u32,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            array_layer_count: Some(layer_count.max(1)),
            ..Default::default()
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Ground Fire Texture Array BG"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    pub fn set_ground_fire_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layers: &[(u32, u32, Vec<u8>)],
    ) {
        if let Some((tex, count)) =
            upload_rgba_texture_array(device, queue, "M3 Ground Fire Texture Array", layers)
        {
            self.ground_tex_bg = Self::create_ground_tex_bg(
                device,
                &self.ground_tex_bgl,
                &tex,
                count,
                &self.linear_sampler,
            );
            self._ground_tex = tex;
            self.ground_tex_layers = count;
        } else {
            let (tex, bg) =
                Self::create_blank_ground_tex(device, &self.ground_tex_bgl, &self.linear_sampler);
            self._ground_tex = tex;
            self.ground_tex_bg = bg;
            self.ground_tex_layers = 0;
        }
    }

    pub fn ground_texture_layer_count(&self) -> u32 {
        self.ground_tex_layers
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    fn create_post_uniform_bg(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        label: &str,
        u: PostUniforms,
    ) -> wgpu::BindGroup {
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::bytes_of(&u),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buf.as_entire_binding(),
            }],
        })
    }

    fn allocate_targets(
        device: &wgpu::Device,
        size: (u32, u32),
        encode_srgb: bool,
        post_uniform_bgl: &wgpu::BindGroupLayout,
        src_tex_bgl: &wgpu::BindGroupLayout,
        bloom_tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> FireTargets {
        let (w, h) = (size.0.max(1), size.1.max(1));
        let hdr_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Fire HDR Buffer"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let hdr_view = hdr_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let hdr_src_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Fire HDR Src BG"),
            layout: src_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });

        let mut prev_w = w;
        let mut prev_h = h;
        let mut levels: Vec<BloomLevel> = Vec::with_capacity(BLOOM_LEVELS);
        for level in 0..BLOOM_LEVELS {
            let lw = (prev_w / 2).max(1);
            let lh = (prev_h / 2).max(1);
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("M3 Fire Bloom Level"),
                size: wgpu::Extent3d {
                    width: lw,
                    height: lh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let src_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("M3 Fire Bloom Src BG"),
                layout: src_tex_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            });
            let bloom_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("M3 Fire Bloom Tex BG"),
                layout: bloom_tex_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            // Soft-knee threshold on level 0 restricts bloom to emissive HDR fire.
            let down_uniform_bg = Self::create_post_uniform_bg(
                device,
                post_uniform_bgl,
                "M3 Fire Bloom Down Uniform",
                PostUniforms {
                    texel_size: [1.0 / prev_w as f32, 1.0 / prev_h as f32],
                    param0: if level == 0 { 1.15 } else { 0.0 },
                    param1: if level == 0 { 0.65 } else { 0.0 },
                },
            );
            let up_uniform_bg = Self::create_post_uniform_bg(
                device,
                post_uniform_bgl,
                "M3 Fire Bloom Up Uniform",
                PostUniforms {
                    texel_size: [1.0 / lw as f32, 1.0 / lh as f32],
                    param0: 1.15,
                    param1: 0.0,
                },
            );
            levels.push(BloomLevel {
                _texture: tex,
                view,
                src_bind_group,
                bloom_bind_group,
                down_uniform_bg,
                up_uniform_bg,
            });
            prev_w = lw;
            prev_h = lh;
        }
        let bloom: [BloomLevel; BLOOM_LEVELS] = levels
            .try_into()
            .ok()
            .expect("fixed BLOOM_LEVELS array size");

        let composite_uniform_bg = Self::create_post_uniform_bg(
            device,
            post_uniform_bgl,
            "M3 Fire Composite Uniform",
            PostUniforms {
                texel_size: [1.0 / w as f32, 1.0 / h as f32],
                param0: 0.28,
                param1: if encode_srgb { 1.0 } else { 0.0 },
            },
        );

        FireTargets {
            size: (w, h),
            _hdr_texture: hdr_tex,
            hdr_view,
            hdr_src_bg,
            bloom,
            composite_uniform_bg,
            depth_bg: std::sync::Mutex::new(None),
        }
    }

    pub fn ensure_size(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        let (w, h, _) = clamp_extent_to_limits(&device.limits(), size.0, size.1, 1);
        let size = (w, h);
        if self.targets.size != size {
            self.targets = Self::allocate_targets(
                device,
                size,
                self.encode_srgb_on_composite,
                &self.post_uniform_bgl,
                &self.src_tex_bgl,
                &self.bloom_tex_bgl,
                &self.linear_sampler,
            );
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        params: &FireFrameParams,
        ground_cards: &[GroundFireCardInstance],
        volumes: &[FireVolumeInstance],
        sparks: &[FireSparkInstance],
    ) {
        self.ensure_size(device, params.viewport_size);
        let active_ground_cards = if self.ground_tex_layers > 0 {
            ground_cards
        } else {
            &[]
        };
        if active_ground_cards.is_empty() && volumes.is_empty() && sparks.is_empty() {
            self.ground_card_buf.clear();
            self.volume_buf.clear();
            self.spark_buf.clear();
            return;
        }

        let sun_dir = normalize_vec3(params.sun_dir, [0.35, 0.85, 0.38]);
        let u = FireFrameUniforms {
            view_proj: params.view_proj,
            inv_view_proj: params.inv_view_proj,
            camera_pos_time: [
                params.camera_pos[0],
                params.camera_pos[1],
                params.camera_pos[2],
                params.time_sec,
            ],
            viewport_near_far: [
                self.targets.size.0 as f32,
                self.targets.size.1 as f32,
                1.0,
                500.0,
            ],
            sun_dir_strength: [sun_dir[0], sun_dir[1], sun_dir[2], 1.0],
            sun_color_ambient: [
                params.sun_color[0],
                params.sun_color[1],
                params.sun_color[2],
                0.25,
            ],
            wind_vel_pad: [
                params.wind_vel[0],
                params.wind_vel[1],
                params.wind_vel[2],
                0.0,
            ],
        };
        queue.write_buffer(&self.frame_uniform_buf, 0, bytemuck::bytes_of(&u));

        self.ground_card_buf
            .upload(device, queue, active_ground_cards);
        self.volume_buf.upload(device, queue, volumes);
        self.spark_buf.upload(device, queue, sparks);
    }

    pub fn has_content(&self) -> bool {
        !self.ground_card_buf.is_empty()
            || !self.volume_buf.is_empty()
            || !self.spark_buf.is_empty()
    }

    pub fn ground_card_count(&self) -> u32 {
        self.ground_card_buf.len()
    }

    pub fn volume_count(&self) -> u32 {
        self.volume_buf.len()
    }

    pub fn spark_count(&self) -> u32 {
        self.spark_buf.len()
    }

    fn depth_bind_group(
        &self,
        device: &wgpu::Device,
        scene_depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let mut cache = self
            .targets
            .depth_bg
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_view, cached_bg)) = cache.as_ref()
            && cached_view == scene_depth
        {
            return cached_bg.clone();
        }
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Fire Scene Depth BG"),
            layout: &self.depth_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(scene_depth),
            }],
        });
        *cache = Some((scene_depth.clone(), bg.clone()));
        #[cfg(test)]
        self.depth_bg_builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        bg
    }

    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target_color: &wgpu::TextureView,
        scene_depth: &wgpu::TextureView,
    ) {
        if !self.has_content() {
            return;
        }

        let depth_bg = self.depth_bind_group(device, scene_depth);

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Enhanced Fire HDR Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if !self.ground_card_buf.is_empty()
                && self.ground_tex_layers > 0
                && let Some(gbuf) = self.ground_card_buf.buffer()
            {
                pass.set_pipeline(&self.ground_card_pipeline);
                pass.set_bind_group(0, &self.frame_uniform_bg, &[]);
                pass.set_bind_group(1, &depth_bg, &[]);
                pass.set_bind_group(2, &self.ground_tex_bg, &[]);
                pass.set_vertex_buffer(0, gbuf.slice(..));
                pass.draw(0..6, 0..self.ground_card_buf.len());
            }
            if !self.volume_buf.is_empty()
                && let Some(vbuf) = self.volume_buf.buffer()
            {
                pass.set_pipeline(&self.volume_pipeline);
                pass.set_bind_group(0, &self.frame_uniform_bg, &[]);
                pass.set_bind_group(1, &depth_bg, &[]);
                pass.set_vertex_buffer(0, self.cube_vb.slice(..));
                pass.set_vertex_buffer(1, vbuf.slice(..));
                pass.set_index_buffer(self.cube_ib.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(0..CUBE_INDICES.len() as u32, 0, 0..self.volume_buf.len());
            }
            if !self.spark_buf.is_empty()
                && let Some(sbuf) = self.spark_buf.buffer()
            {
                pass.set_pipeline(&self.spark_pipeline);
                pass.set_bind_group(0, &self.frame_uniform_bg, &[]);
                pass.set_bind_group(1, &depth_bg, &[]);
                pass.set_vertex_buffer(0, sbuf.slice(..));
                pass.draw(0..6, 0..self.spark_buf.len());
            }
        }

        for level in 0..BLOOM_LEVELS {
            let src_bg = if level == 0 {
                &self.targets.hdr_src_bg
            } else {
                &self.targets.bloom[level - 1].src_bind_group
            };
            let pipeline = if level == 0 {
                &self.bloom_prefilter_pipeline
            } else {
                &self.bloom_down_pipeline
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Fire Bloom Down"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.bloom[level].view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.targets.bloom[level].down_uniform_bg, &[]);
            pass.set_bind_group(1, src_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        for level in (1..BLOOM_LEVELS).rev() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Fire Bloom Up"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.bloom[level - 1].view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.bloom_up_pipeline);
            pass.set_bind_group(0, &self.targets.bloom[level].up_uniform_bg, &[]);
            pass.set_bind_group(1, &self.targets.bloom[level].src_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Fire Composite Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_color,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &self.targets.composite_uniform_bg, &[]);
            pass.set_bind_group(1, &self.targets.hdr_src_bg, &[]);
            pass.set_bind_group(2, &self.targets.bloom[0].bloom_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_wgsl(src: &str, name: &str) {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("failed to parse {name}: {}", e.emit_to_string(src)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("failed to validate {name}: {e:?}"));
    }

    #[test]
    fn fire_shaders_validate_with_naga() {
        validate_wgsl(
            M3EnhancedFireRenderer::ground_card_shader_src(),
            "m3_fire_ground.wgsl",
        );
        validate_wgsl(
            M3EnhancedFireRenderer::volume_shader_src(),
            "m3_fire_volume.wgsl",
        );
        validate_wgsl(
            M3EnhancedFireRenderer::spark_shader_src(),
            "m3_fire_sparks.wgsl",
        );
        validate_wgsl(
            M3EnhancedFireRenderer::post_shader_src(),
            "m3_fire_post.wgsl",
        );
    }

    // Older Metal compilers reject file-scope composite constants emitted with global constructors.
    #[test]
    fn fire_shaders_have_no_named_composite_module_constants() {
        for (name, src) in [
            (
                "m3_fire_ground.wgsl",
                M3EnhancedFireRenderer::ground_card_shader_src(),
            ),
            (
                "m3_fire_volume.wgsl",
                M3EnhancedFireRenderer::volume_shader_src(),
            ),
            (
                "m3_fire_sparks.wgsl",
                M3EnhancedFireRenderer::spark_shader_src(),
            ),
            (
                "m3_fire_post.wgsl",
                M3EnhancedFireRenderer::post_shader_src(),
            ),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("failed to parse {name}: {}", e.emit_to_string(src)));
            for (_, constant) in module.constants.iter() {
                if let Some(const_name) = constant.name.as_deref() {
                    assert!(
                        matches!(module.types[constant.ty].inner, naga::TypeInner::Scalar(_)),
                        "{name} declares non-scalar module constant `{const_name}`"
                    );
                }
            }
        }
    }

    #[test]
    fn instance_struct_sizes_are_aligned() {
        assert_eq!(std::mem::size_of::<GroundFireCardInstance>(), 48);
        assert_eq!(std::mem::size_of::<FireVolumeInstance>(), 64);
        assert_eq!(std::mem::size_of::<FireSparkInstance>(), 48);
        assert_eq!(std::mem::size_of::<FireFrameUniforms>(), 208);
        assert_eq!(std::mem::size_of::<PostUniforms>(), 16);
    }

    #[test]
    fn classifier_separates_fire_explosions_from_non_fire_effects() {
        assert_eq!(
            classify_fire_sprite(*b"02tf"),
            Some(EnhancedFireKind::TorchFlame)
        );
        assert_eq!(
            classify_fire_sprite(*b"camp"),
            Some(EnhancedFireKind::CampfireFlame)
        );
        assert_eq!(
            classify_fire_sprite(*b"grfi"),
            Some(EnhancedFireKind::GroundFlame)
        );
        assert_eq!(
            classify_fire_sprite(*b"waf2"),
            Some(EnhancedFireKind::FireballCore)
        );
        assert_eq!(
            classify_fire_sprite(*b"waex"),
            Some(EnhancedFireKind::ExplosionCore)
        );
        assert_eq!(
            classify_fire_sprite(*b"waec"),
            Some(EnhancedFireKind::ExplosionSmoke)
        );
        assert_eq!(
            classify_fire_sprite(*b"cafi"),
            Some(EnhancedFireKind::FireEmbers)
        );

        for non_fire in [
            *b"bloo", *b"grbl", *b"wars", *b"waru", *b"ducl", *b"stea", *b"pocl", *b"lyhl",
            *b"wigo", *b"soga", *b"tele", *b"hepa", *b"vocl",
        ] {
            assert_eq!(
                classify_fire_sprite(non_fire),
                None,
                "non-fire sprite {:?} must not be classified as fire",
                std::str::from_utf8(&non_fire)
            );
        }
    }

    #[test]
    fn depth_bind_group_caches_by_view_identity_and_invalidates_on_resize() {
        use std::future::Future;
        use std::pin::pin;
        use std::sync::atomic::Ordering;
        use std::task::{Context, Poll, Waker};

        fn block_on<F: Future>(f: F) -> F::Output {
            let mut f = pin!(f);
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    Poll::Ready(v) => return v,
                    Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .ok()
        }) else {
            return;
        };
        let Ok((device, _queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            ..Default::default()
        })) else {
            return;
        };

        let make_depth_view = |w: u32, h: u32| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Test Depth"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            tex.create_view(&wgpu::TextureViewDescriptor::default())
        };

        let mut renderer =
            M3EnhancedFireRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm, (64, 64));
        let depth_a = make_depth_view(64, 64);
        let depth_b = make_depth_view(64, 64);

        let _ = renderer.depth_bind_group(&device, &depth_a);
        assert_eq!(renderer.depth_bg_builds.load(Ordering::Relaxed), 1);

        let _ = renderer.depth_bind_group(&device, &depth_a);
        assert_eq!(renderer.depth_bg_builds.load(Ordering::Relaxed), 1);

        let _ = renderer.depth_bind_group(&device, &depth_b);
        assert_eq!(renderer.depth_bg_builds.load(Ordering::Relaxed), 2);

        let _ = renderer.depth_bind_group(&device, &depth_b);
        assert_eq!(renderer.depth_bg_builds.load(Ordering::Relaxed), 2);

        renderer.ensure_size(&device, (128, 128));
        let _ = renderer.depth_bind_group(&device, &depth_b);
        assert_eq!(renderer.depth_bg_builds.load(Ordering::Relaxed), 3);
    }
}
