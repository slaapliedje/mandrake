//! Sprite-first HDR fire & explosion enhancement pipeline (`--fire enhanced`).
//!
//! Routes classified Myth II fire, torch, and explosion `.256` billboards into an `Rgba16Float`
//! HDR buffer with soft depth feathering against scene occluders and foreground sprites,
//! selective hot-core HDR lift, bottom-anchored UV heat ripple on persistent flames,
//! velocity-stretched embers and explosion sparks, half-res screen-space heat-haze shimmer,
//! a 4-level Dual-Kawase bloom chain, and a warm filmic composite onto the scene target.

use crate::billboard::{
    BILLBOARD_FLAG_FIRE_ANY, BillboardRenderer, TextureAtlas, for_each_multi_shard_chunk,
};
use crate::pipeline::RenderPipelineConfig;
use crate::vertex::VertexLayout;
use bytemuck::{Pod, Zeroable};
use mandrake_view::billboard::{
    BILLBOARD_FLAG_FACING_ARROW, BILLBOARD_FLAG_FIRE_SMOKE, BILLBOARD_FLAG_INTERFACE_RECT,
    BILLBOARD_FLAG_MEDIA_EFFECT, BILLBOARD_FLAG_PRERENDER_LAYER, BILLBOARD_FLAG_REFLECTION,
    BILLBOARD_FLAG_SCREEN_OVERLAY, BILLBOARD_FLAG_SUBMERGED, BillboardInstance, SpritePassOrder,
};
use std::ops::Range;
use std::sync::Mutex;

const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BLOOM_LEVELS: usize = 4;
const FIRE_HDR_EXCLUDED_FLAGS: u32 =
    BILLBOARD_FLAG_INTERFACE_RECT | BILLBOARD_FLAG_REFLECTION | BILLBOARD_FLAG_SUBMERGED;
const FIRE_NON_SOLID_MASK: u32 = BILLBOARD_FLAG_FIRE_SMOKE
    | BILLBOARD_FLAG_INTERFACE_RECT
    | BILLBOARD_FLAG_FACING_ARROW
    | BILLBOARD_FLAG_FIRE_ANY
    | BILLBOARD_FLAG_SCREEN_OVERLAY
    | BILLBOARD_FLAG_REFLECTION
    | BILLBOARD_FLAG_SUBMERGED
    | BILLBOARD_FLAG_PRERENDER_LAYER
    | BILLBOARD_FLAG_MEDIA_EFFECT;
pub const MAX_FIRE_EMBERS: usize = 384;
pub const MAX_FIRE_DISTORTIONS: usize = 128;

pub fn encodes_srgb_for_format(format: wgpu::TextureFormat) -> bool {
    !format.is_srgb()
}

fn needs_scene_copy(distort_count: u32, encode_srgb: bool) -> bool {
    distort_count > 0 || encode_srgb
}

fn is_fire_hdr_instance(instance: &BillboardInstance) -> bool {
    (instance.flags & BILLBOARD_FLAG_FIRE_ANY) != 0
        && (instance.flags & FIRE_HDR_EXCLUDED_FLAGS) == 0
}

fn is_solid_depth_stamp_instance(instance: &BillboardInstance) -> bool {
    (instance.flags & FIRE_NON_SOLID_MASK) == 0 && instance.tint[3] >= 0.85
}

fn for_each_fire_range(
    billboards: &[BillboardInstance],
    range: Range<u32>,
    mut f: impl FnMut(Range<u32>),
) {
    let end = range.end.min(billboards.len() as u32);
    let mut cursor = range.start.min(end);
    while cursor < end {
        while cursor < end && !is_fire_hdr_instance(&billboards[cursor as usize]) {
            cursor += 1;
        }
        let seg_start = cursor;
        while cursor < end && is_fire_hdr_instance(&billboards[cursor as usize]) {
            cursor += 1;
        }
        if seg_start < cursor {
            f(seg_start..cursor);
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct FireUniforms {
    /// `(time_seconds, proj_a, proj_b, bloom_strength)`
    pub params: [f32; 4],
    /// `(flame_feather_cells, explosion_feather_cells, flame_hdr_boost, explosion_hdr_boost)`
    pub tuning: [f32; 4],
}

impl FireUniforms {
    pub fn new(time_seconds: f32, near: f32, far: f32) -> Self {
        let denom = (far - near).max(1.0e-3);
        let proj_a = far / denom;
        let proj_b = (near * far) / denom;
        Self {
            params: [time_seconds, proj_a, proj_b, 0.40],
            tuning: [0.32, 0.54, 1.00, 2.25],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct FireEmber {
    /// `(world_x, world_y, world_z, radius_cells)`
    pub pos_size: [f32; 4],
    /// `(linear_r, linear_g, linear_b, alpha)`
    pub color_alpha: [f32; 4],
    /// `(vel_x, vel_y, vel_z, streak_scale)`
    pub velocity: [f32; 4],
}

const EMBER_ATTRIBS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x4,
    2 => Float32x4,
];

impl FireEmber {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: core::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &EMBER_ATTRIBS,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct FireDistortion {
    /// `(world_x, world_y, world_z, half_width_cells)` or `max_radius_cells` when `params[3] > 0.0`.
    pub pos_radius: [f32; 4],
    /// `(height_cells, strength_px, seed, shockwave_progress)`.
    /// `params[3] == 0.0` draws a rising heat-haze plume; `params[3] > 0.0` draws an expanding
    /// radial shockwave ripple at normalized progress `(0, 1]`.
    pub params: [f32; 4],
}

const DISTORT_ATTRIBS: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x4,
];

impl FireDistortion {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: core::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &DISTORT_ATTRIBS,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct BloomPassParams {
    texel: [f32; 4],
    extra: [f32; 4],
}

struct FireTargets {
    size: (u32, u32),
    scene_copy_format: wgpu::TextureFormat,
    _hdr_texture: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    _empty_hdr_texture: wgpu::Texture,
    _distort_texture: wgpu::Texture,
    distort_view: wgpu::TextureView,
    scene_copy_texture: wgpu::Texture,
    _bloom_textures: [wgpu::Texture; BLOOM_LEVELS],
    bloom_views: [wgpu::TextureView; BLOOM_LEVELS],
    prefilter_bg: wgpu::BindGroup,
    down_bgs: [wgpu::BindGroup; BLOOM_LEVELS - 1],
    up_bgs: [wgpu::BindGroup; BLOOM_LEVELS - 1],
    composite_bg_with_distort: wgpu::BindGroup,
    composite_bg_distort_only: wgpu::BindGroup,
    composite_bg_with_copy: wgpu::BindGroup,
    composite_bg_no_copy: wgpu::BindGroup,
    fire_depth_bg: Mutex<Option<(wgpu::TextureView, wgpu::BindGroup)>>,
}

impl Drop for FireTargets {
    fn drop(&mut self) {
        self._hdr_texture.destroy();
        self._empty_hdr_texture.destroy();
        self._distort_texture.destroy();
        self.scene_copy_texture.destroy();
        for tex in &self._bloom_textures {
            tex.destroy();
        }
    }
}

enum FireDrawMode<'b, 'a> {
    SingleAtlas(&'a wgpu::BindGroup),
    MultiAtlas {
        renderer: &'b BillboardRenderer,
        atlas: &'a TextureAtlas,
        team: Option<&'a TextureAtlas>,
        team_flag: u32,
    },
    #[allow(clippy::type_complexity)]
    Callback(&'b mut dyn FnMut(Range<u32>, &mut dyn FnMut(&'a wgpu::BindGroup, Range<u32>))),
}

pub struct FireShading {
    target_format: wgpu::TextureFormat,
    encode_srgb: bool,
    uniform_buffer: wgpu::Buffer,
    ember_buffer: wgpu::Buffer,
    ember_count: u32,
    distort_buffer: wgpu::Buffer,
    distort_count: u32,
    empty_bg: wgpu::BindGroup,
    fire_depth_bgl: wgpu::BindGroupLayout,
    post_bgl: wgpu::BindGroupLayout,
    composite_bgl: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    depth_stamp_pipeline: wgpu::RenderPipeline,
    multi_depth_stamp_pipeline: wgpu::RenderPipeline,
    fire_hdr_pipeline: wgpu::RenderPipeline,
    multi_fire_hdr_pipeline: wgpu::RenderPipeline,
    ember_pipeline: wgpu::RenderPipeline,
    distort_pipeline: wgpu::RenderPipeline,
    prefilter_pipeline: wgpu::RenderPipeline,
    down_pipeline: wgpu::RenderPipeline,
    up_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    targets: Option<FireTargets>,
}

impl FireShading {
    pub const FIRE_SPRITE_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/filter_helpers.wgsl"),
        include_str!("../shaders/billboard_atlas_single.wgsl"),
        include_str!("../shaders/billboard.wgsl"),
        include_str!("../shaders/reflection_edge_fade.wgsl"),
        include_str!("../shaders/fog.wgsl"),
        include_str!("../shaders/fire_sprite.wgsl"),
    );

    pub const FIRE_SPRITE_MULTI_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/filter_helpers.wgsl"),
        include_str!("../shaders/billboard_atlas_multi.wgsl"),
        include_str!("../shaders/billboard.wgsl"),
        include_str!("../shaders/reflection_edge_fade.wgsl"),
        include_str!("../shaders/fog.wgsl"),
        include_str!("../shaders/fire_sprite.wgsl"),
    );

    pub const FIRE_EMBERS_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/fog.wgsl"),
        include_str!("../shaders/fire_embers.wgsl"),
    );

    pub const FIRE_DISTORT_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/fog.wgsl"),
        include_str!("../shaders/fire_distort.wgsl"),
    );

    pub const FIRE_POST_SHADER_SRC: &'static str = include_str!("../shaders/fire_post.wgsl");

    pub fn new(
        device: &wgpu::Device,
        config: &RenderPipelineConfig,
        billboard_renderer: &BillboardRenderer,
    ) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Fire Uniform Buffer"),
            size: core::mem::size_of::<FireUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ember_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Fire Ember Instance Buffer"),
            size: (core::mem::size_of::<FireEmber>() * MAX_FIRE_EMBERS) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let distort_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Fire Distortion Instance Buffer"),
            size: (core::mem::size_of::<FireDistortion>() * MAX_FIRE_DISTORTIONS) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let empty_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Fire Empty Group 2 Layout"),
            entries: &[],
        });
        let empty_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Fire Empty Group 2"),
            layout: &empty_bgl,
            entries: &[],
        });

        let fire_depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Fire Uniform & Depth Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Fire Post Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(3),
            ],
        });

        let composite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Fire Composite Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(3),
                tex_entry(4),
                tex_entry(5),
            ],
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Fire Linear Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let sprite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fire Sprite Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::FIRE_SPRITE_SHADER_SRC.into()),
        });
        let multi_sprite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fire Multi-Shard Sprite Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::FIRE_SPRITE_MULTI_SHADER_SRC.into()),
        });
        let ember_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fire Embers Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::FIRE_EMBERS_SHADER_SRC.into()),
        });
        let distort_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fire Distort Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::FIRE_DISTORT_SHADER_SRC.into()),
        });
        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fire Post Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::FIRE_POST_SHADER_SRC.into()),
        });

        let make_depth_stamp_pipeline =
            |label, tex_bgl: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule| {
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: &[
                        Some(&billboard_renderer.uniform_bind_group_layout),
                        Some(tex_bgl),
                    ],
                    immediate_size: 0,
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs_sprite_depth_stamp"),
                        buffers: &[Some(BillboardInstance::desc())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some("fs_sprite_depth_stamp"),
                        targets: &[],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: config
                            .depth_format
                            .unwrap_or(wgpu::TextureFormat::Depth32Float),
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::LessEqual),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let depth_stamp_pipeline = make_depth_stamp_pipeline(
            "Fire Sprite Depth Stamp Pipeline",
            &billboard_renderer.texture_bind_group_layout,
            &sprite_shader,
        );
        let multi_depth_stamp_pipeline = make_depth_stamp_pipeline(
            "Fire Multi-Shard Sprite Depth Stamp Pipeline",
            &billboard_renderer.multi_texture_bind_group_layout,
            &multi_sprite_shader,
        );

        let make_fire_hdr_pipeline =
            |label, tex_bgl: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule| {
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: &[
                        Some(&billboard_renderer.uniform_bind_group_layout),
                        Some(tex_bgl),
                        Some(&empty_bgl),
                        Some(&fire_depth_bgl),
                    ],
                    immediate_size: 0,
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs_fire_hdr"),
                        buffers: &[Some(BillboardInstance::desc())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some("fs_fire_hdr"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: HDR_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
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
        let fire_hdr_pipeline = make_fire_hdr_pipeline(
            "Fire HDR Sprite Pipeline",
            &billboard_renderer.texture_bind_group_layout,
            &sprite_shader,
        );
        let multi_fire_hdr_pipeline = make_fire_hdr_pipeline(
            "Fire Multi-Shard HDR Sprite Pipeline",
            &billboard_renderer.multi_texture_bind_group_layout,
            &multi_sprite_shader,
        );

        let ember_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fire Ember Pipeline Layout"),
            bind_group_layouts: &[
                Some(&billboard_renderer.uniform_bind_group_layout),
                Some(&fire_depth_bgl),
            ],
            immediate_size: 0,
        });
        let ember_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Fire Ember Pipeline"),
            layout: Some(&ember_layout),
            vertex: wgpu::VertexState {
                module: &ember_shader,
                entry_point: Some("vs_ember"),
                buffers: &[Some(FireEmber::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &ember_shader,
                entry_point: Some("fs_ember"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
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

        let additive_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let distort_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Fire Distortion Pipeline"),
            layout: Some(&ember_layout),
            vertex: wgpu::VertexState {
                module: &distort_shader,
                entry_point: Some("vs_distort"),
                buffers: &[Some(FireDistortion::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &distort_shader,
                entry_point: Some("fs_distort"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(additive_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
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

        let post_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fire Post Pipeline Layout"),
            bind_group_layouts: &[Some(&post_bgl)],
            immediate_size: 0,
        });
        let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fire Composite Pipeline Layout"),
            bind_group_layouts: &[Some(&composite_bgl)],
            immediate_size: 0,
        });

        let make_post = |label: &str,
                         layout: &wgpu::PipelineLayout,
                         entry: &str,
                         format: wgpu::TextureFormat,
                         blend: Option<wgpu::BlendState>,
                         constants: &[(&str, f64)]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &post_shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &post_shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let prefilter_pipeline = make_post(
            "Fire Bloom Prefilter",
            &post_layout,
            "fs_prefilter",
            HDR_FORMAT,
            None,
            &[],
        );
        let down_pipeline = make_post(
            "Fire Bloom Downsample",
            &post_layout,
            "fs_kawase_down",
            HDR_FORMAT,
            None,
            &[],
        );
        let up_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::Zero,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let up_pipeline = make_post(
            "Fire Bloom Upsample",
            &post_layout,
            "fs_kawase_up",
            HDR_FORMAT,
            Some(up_blend),
            &[],
        );
        let encode_srgb = encodes_srgb_for_format(config.target_format);
        let composite_constants: &[(&str, f64)] = if encode_srgb {
            &[("FIRE_ENCODE_SRGB", 1.0)]
        } else {
            &[]
        };
        let composite_pipeline = make_post(
            "Fire HDR Composite",
            &composite_layout,
            "fs_composite",
            config.target_format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            composite_constants,
        );

        Self {
            target_format: config.target_format,
            encode_srgb,
            uniform_buffer,
            ember_buffer,
            ember_count: 0,
            distort_buffer,
            distort_count: 0,
            empty_bg,
            fire_depth_bgl,
            post_bgl,
            composite_bgl,
            linear_sampler,
            depth_stamp_pipeline,
            multi_depth_stamp_pipeline,
            fire_hdr_pipeline,
            multi_fire_hdr_pipeline,
            ember_pipeline,
            distort_pipeline,
            prefilter_pipeline,
            down_pipeline,
            up_pipeline,
            composite_pipeline,
            targets: None,
        }
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

    pub fn encodes_srgb(&self) -> bool {
        self.encode_srgb
    }

    fn fire_depth_bind_group(
        &self,
        device: &wgpu::Device,
        targets: &FireTargets,
        depth_target: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let mut cache = targets
            .fire_depth_bg
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_view, cached_bg)) = cache.as_ref()
            && cached_view == depth_target
        {
            return cached_bg.clone();
        }
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Fire Depth Bind Group"),
            layout: &self.fire_depth_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth_target),
                },
            ],
        });
        *cache = Some((depth_target.clone(), bg.clone()));
        bg
    }

    pub fn ensure_targets(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        copy_format: Option<wgpu::TextureFormat>,
    ) {
        let (w, h, _) = crate::gpu_buf::clamp_extent_to_limits(&device.limits(), size.0, size.1, 1);
        let size = (w, h);
        let scene_copy_format = copy_format.unwrap_or(self.target_format);
        if self
            .targets
            .as_ref()
            .is_some_and(|t| t.size == size && t.scene_copy_format == scene_copy_format)
        {
            return;
        }
        let make_tex = |label: &str, (w, h): (u32, u32)| {
            #[cfg(test)]
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC;
            #[cfg(not(test))]
            let usage =
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };

        let (hdr_texture, hdr_view) = make_tex("Fire HDR Color", size);
        let empty_hdr_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Fire Empty HDR 1x1"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &empty_hdr_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0u8; 8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let empty_hdr_view = empty_hdr_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let half_size = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        let (distort_texture, distort_view) = make_tex("Fire Distortion Half-Res", half_size);

        let view_formats_storage = [self.target_format];
        let view_formats: &[wgpu::TextureFormat] = if scene_copy_format != self.target_format {
            &view_formats_storage
        } else {
            &[]
        };
        let scene_copy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Fire Scene Copy"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: scene_copy_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats,
        });
        let scene_copy_view = scene_copy_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.target_format),
            ..Default::default()
        });

        let mut mip_sizes = [(1u32, 1u32); BLOOM_LEVELS];
        let mut mw = size.0;
        let mut mh = size.1;
        for slot in &mut mip_sizes {
            mw = (mw / 2).max(1);
            mh = (mh / 2).max(1);
            *slot = (mw, mh);
        }
        let m0 = make_tex("Fire Bloom Mip 0", mip_sizes[0]);
        let m1 = make_tex("Fire Bloom Mip 1", mip_sizes[1]);
        let m2 = make_tex("Fire Bloom Mip 2", mip_sizes[2]);
        let m3 = make_tex("Fire Bloom Mip 3", mip_sizes[3]);
        let bloom_textures = [m0.0, m1.0, m2.0, m3.0];
        let bloom_views = [m0.1, m1.1, m2.1, m3.1];

        let make_post_bg = |label: &str,
                            params: BloomPassParams,
                            src: &wgpu::TextureView,
                            extra_tex: &wgpu::TextureView| {
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: core::mem::size_of::<BloomPassParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buf, 0, bytemuck::bytes_of(&params));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.post_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(extra_tex),
                    },
                ],
            })
        };

        let make_composite_bg = |label: &str,
                                 has_scene_copy: f32,
                                 bloom_strength: f32,
                                 has_distort: f32,
                                 src_view: &wgpu::TextureView,
                                 bloom_view: &wgpu::TextureView| {
            let params = BloomPassParams {
                texel: [1.0 / size.0 as f32, 1.0 / size.1 as f32, 1.0, 1.0],
                extra: [has_scene_copy, bloom_strength, has_distort, 0.0],
            };
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: core::mem::size_of::<BloomPassParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buf, 0, bytemuck::bytes_of(&params));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.composite_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(bloom_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&distort_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&scene_copy_view),
                    },
                ],
            })
        };

        let prefilter_bg = make_post_bg(
            "Fire Prefilter BG",
            BloomPassParams {
                texel: [1.0 / size.0 as f32, 1.0 / size.1 as f32, 1.0, 0.72],
                extra: [0.28, 0.0, 0.0, 0.0],
            },
            &hdr_view,
            &hdr_view,
        );

        let down_bgs = [
            make_post_bg(
                "Fire Down 0->1",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[0].0 as f32,
                        1.0 / mip_sizes[0].1 as f32,
                        1.0,
                        1.0,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[0],
                &bloom_views[0],
            ),
            make_post_bg(
                "Fire Down 1->2",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[1].0 as f32,
                        1.0 / mip_sizes[1].1 as f32,
                        1.0,
                        1.0,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[1],
                &bloom_views[1],
            ),
            make_post_bg(
                "Fire Down 2->3",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[2].0 as f32,
                        1.0 / mip_sizes[2].1 as f32,
                        1.0,
                        1.0,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[2],
                &bloom_views[2],
            ),
        ];

        let up_bgs = [
            make_post_bg(
                "Fire Up 3->2",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[3].0 as f32,
                        1.0 / mip_sizes[3].1 as f32,
                        0.92,
                        0.70,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[3],
                &bloom_views[3],
            ),
            make_post_bg(
                "Fire Up 2->1",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[2].0 as f32,
                        1.0 / mip_sizes[2].1 as f32,
                        0.92,
                        0.76,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[2],
                &bloom_views[2],
            ),
            make_post_bg(
                "Fire Up 1->0",
                BloomPassParams {
                    texel: [
                        1.0 / mip_sizes[1].0 as f32,
                        1.0 / mip_sizes[1].1 as f32,
                        0.92,
                        0.80,
                    ],
                    extra: [0.0; 4],
                },
                &bloom_views[1],
                &bloom_views[1],
            ),
        ];

        let composite_bg_with_distort = make_composite_bg(
            "Fire Composite BG (Distort)",
            1.0,
            0.40,
            1.0,
            &hdr_view,
            &bloom_views[0],
        );
        let composite_bg_distort_only = make_composite_bg(
            "Fire Composite BG (Distort Only)",
            1.0,
            0.0,
            1.0,
            &empty_hdr_view,
            &empty_hdr_view,
        );
        let composite_bg_with_copy = make_composite_bg(
            "Fire Composite BG (Copy)",
            1.0,
            0.40,
            0.0,
            &hdr_view,
            &bloom_views[0],
        );
        let composite_bg_no_copy = make_composite_bg(
            "Fire Composite BG",
            0.0,
            0.40,
            0.0,
            &hdr_view,
            &bloom_views[0],
        );

        self.targets = Some(FireTargets {
            size,
            scene_copy_format,
            _hdr_texture: hdr_texture,
            hdr_view,
            _empty_hdr_texture: empty_hdr_texture,
            _distort_texture: distort_texture,
            distort_view,
            scene_copy_texture,
            _bloom_textures: bloom_textures,
            bloom_views,
            prefilter_bg,
            down_bgs,
            up_bgs,
            composite_bg_with_distort,
            composite_bg_distort_only,
            composite_bg_with_copy,
            composite_bg_no_copy,
            fire_depth_bg: Mutex::new(None),
        });
    }

    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        uniforms: FireUniforms,
        embers: &[FireEmber],
        distortions: &[FireDistortion],
    ) {
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        let e_count = embers.len().min(MAX_FIRE_EMBERS);
        self.ember_count = e_count as u32;
        if e_count > 0 {
            queue.write_buffer(
                &self.ember_buffer,
                0,
                bytemuck::cast_slice(&embers[..e_count]),
            );
        }
        let d_count = distortions.len().min(MAX_FIRE_DISTORTIONS);
        self.distort_count = d_count as u32;
        if d_count > 0 {
            queue.write_buffer(
                &self.distort_buffer,
                0,
                bytemuck::cast_slice(&distortions[..d_count]),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode_batched(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        color_target: &wgpu::TextureView,
        color_texture: Option<&wgpu::Texture>,
        depth_target: &wgpu::TextureView,
        scene_bind_group: &wgpu::BindGroup,
        billboard_renderer: &BillboardRenderer,
        atlas: &TextureAtlas,
        team: Option<&TextureAtlas>,
        team_flag: u32,
        billboard_buf: &wgpu::Buffer,
        billboards: &[BillboardInstance],
        sprite_order: &SpritePassOrder,
    ) {
        let use_multi = team.is_some() || atlas.shard_count() > 1;
        if !use_multi {
            let bg = atlas.shard_bind_group(0);
            self.encode_inner(
                device,
                encoder,
                color_target,
                color_texture,
                depth_target,
                scene_bind_group,
                billboard_buf,
                billboards,
                sprite_order,
                FireDrawMode::SingleAtlas(bg),
            );
        } else {
            self.encode_inner(
                device,
                encoder,
                color_target,
                color_texture,
                depth_target,
                scene_bind_group,
                billboard_buf,
                billboards,
                sprite_order,
                FireDrawMode::MultiAtlas {
                    renderer: billboard_renderer,
                    atlas,
                    team,
                    team_flag,
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode<'a>(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        color_target: &wgpu::TextureView,
        color_texture: Option<&wgpu::Texture>,
        depth_target: &wgpu::TextureView,
        scene_bind_group: &wgpu::BindGroup,
        billboard_buf: &wgpu::Buffer,
        billboards: &[BillboardInstance],
        sprite_order: &SpritePassOrder,
        mut for_each_atlas_run: impl FnMut(Range<u32>, &mut dyn FnMut(&'a wgpu::BindGroup, Range<u32>)),
    ) {
        self.encode_inner(
            device,
            encoder,
            color_target,
            color_texture,
            depth_target,
            scene_bind_group,
            billboard_buf,
            billboards,
            sprite_order,
            FireDrawMode::Callback(&mut for_each_atlas_run),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_inner<'a>(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        color_target: &wgpu::TextureView,
        color_texture: Option<&wgpu::Texture>,
        depth_target: &wgpu::TextureView,
        scene_bind_group: &wgpu::BindGroup,
        billboard_buf: &wgpu::Buffer,
        billboards: &[BillboardInstance],
        sprite_order: &SpritePassOrder,
        mut draw_mode: FireDrawMode<'_, 'a>,
    ) {
        let Some(targets) = self.targets.as_ref() else {
            return;
        };
        let sorted_end = sprite_order.sorted.end.min(billboards.len() as u32);
        let sorted_start = sprite_order.sorted.start.min(sorted_end);
        let sorted = sorted_start..sorted_end;
        let mut fire_first = u32::MAX;
        let mut fire_last = 0u32;
        for (offset, b) in billboards[sorted_start as usize..sorted_end as usize]
            .iter()
            .enumerate()
        {
            if is_fire_hdr_instance(b) {
                let idx = sorted_start + offset as u32;
                fire_first = fire_first.min(idx);
                fire_last = idx + 1;
            }
        }
        let has_fire_sprites = fire_first < fire_last;
        let has_hdr_energy = has_fire_sprites || self.ember_count > 0;
        let need_copy = needs_scene_copy(self.distort_count, self.encode_srgb);
        let copy_src = color_texture.filter(|tex| {
            need_copy
                && tex.usage().contains(wgpu::TextureUsages::COPY_SRC)
                && tex.format() == targets.scene_copy_format
                && tex.width() == targets.size.0
                && tex.height() == targets.size.1
        });
        let has_scene_copy = copy_src.is_some();
        let use_distortion = has_scene_copy && self.distort_count > 0;
        if !has_hdr_energy && !use_distortion {
            return;
        }

        if !sorted.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Fire Foreground Depth Stamp Pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_target,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, scene_bind_group, &[]);
            pass.set_vertex_buffer(0, billboard_buf.slice(..));
            match &mut draw_mode {
                FireDrawMode::SingleAtlas(bg) => {
                    pass.set_pipeline(&self.depth_stamp_pipeline);
                    pass.set_bind_group(1, *bg, &[]);
                    pass.draw(0..6, sorted.clone());
                }
                FireDrawMode::MultiAtlas {
                    renderer,
                    atlas,
                    team,
                    team_flag,
                } => {
                    pass.set_pipeline(&self.multi_depth_stamp_pipeline);
                    for_each_multi_shard_chunk(
                        billboards,
                        sorted.clone(),
                        team.is_some(),
                        *team_flag,
                        is_solid_depth_stamp_instance,
                        |keys, run| {
                            let bg = renderer.multi_shard_bind_group(device, atlas, *team, keys);
                            pass.set_bind_group(1, &bg, &[]);
                            pass.draw(0..6, run);
                        },
                    );
                }
                FireDrawMode::Callback(for_each_atlas_run) => {
                    pass.set_pipeline(&self.depth_stamp_pipeline);
                    for_each_atlas_run(sorted.clone(), &mut |atlas, run| {
                        if !run.is_empty() {
                            pass.set_bind_group(1, atlas, &[]);
                            pass.draw(0..6, run);
                        }
                    });
                }
            }
        }

        let fire_depth_bg = self.fire_depth_bind_group(device, targets, depth_target);

        if has_hdr_energy {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Fire HDR Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &targets.hdr_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            if has_fire_sprites {
                pass.set_bind_group(0, scene_bind_group, &[]);
                pass.set_bind_group(2, &self.empty_bg, &[]);
                pass.set_bind_group(3, &fire_depth_bg, &[]);
                pass.set_vertex_buffer(0, billboard_buf.slice(..));
                let fire_span = fire_first..fire_last;
                match &mut draw_mode {
                    FireDrawMode::SingleAtlas(bg) => {
                        pass.set_pipeline(&self.fire_hdr_pipeline);
                        pass.set_bind_group(1, *bg, &[]);
                        pass.draw(0..6, fire_span);
                    }
                    FireDrawMode::MultiAtlas {
                        renderer,
                        atlas,
                        team,
                        team_flag,
                    } => {
                        pass.set_pipeline(&self.multi_fire_hdr_pipeline);
                        for_each_multi_shard_chunk(
                            billboards,
                            fire_span,
                            team.is_some(),
                            *team_flag,
                            is_fire_hdr_instance,
                            |keys, run| {
                                let bg =
                                    renderer.multi_shard_bind_group(device, atlas, *team, keys);
                                pass.set_bind_group(1, &bg, &[]);
                                pass.draw(0..6, run);
                            },
                        );
                    }
                    FireDrawMode::Callback(for_each_atlas_run) => {
                        pass.set_pipeline(&self.fire_hdr_pipeline);
                        let mut last_atlas: Option<*const wgpu::BindGroup> = None;
                        for_each_fire_range(billboards, sorted, |seg| {
                            for_each_atlas_run(seg, &mut |atlas, run| {
                                if !run.is_empty() {
                                    let ptr = core::ptr::from_ref(atlas);
                                    if last_atlas != Some(ptr) {
                                        pass.set_bind_group(1, atlas, &[]);
                                        last_atlas = Some(ptr);
                                    }
                                    pass.draw(0..6, run);
                                }
                            });
                        });
                    }
                }
            }
            if self.ember_count > 0 {
                pass.set_pipeline(&self.ember_pipeline);
                pass.set_bind_group(0, scene_bind_group, &[]);
                pass.set_bind_group(1, &fire_depth_bg, &[]);
                pass.set_vertex_buffer(0, self.ember_buffer.slice(..));
                pass.draw(0..6, 0..self.ember_count);
            }
        }

        if let Some(src_tex) = copy_src {
            encoder.copy_texture_to_texture(
                src_tex.as_image_copy(),
                targets.scene_copy_texture.as_image_copy(),
                wgpu::Extent3d {
                    width: targets.size.0,
                    height: targets.size.1,
                    depth_or_array_layers: 1,
                },
            );
        }
        if use_distortion {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Fire Distortion Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &targets.distort_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.distort_pipeline);
            pass.set_bind_group(0, scene_bind_group, &[]);
            pass.set_bind_group(1, &fire_depth_bg, &[]);
            pass.set_vertex_buffer(0, self.distort_buffer.slice(..));
            pass.draw(0..6, 0..self.distort_count);
        }

        let run_post = |encoder: &mut wgpu::CommandEncoder,
                        label: &str,
                        pipeline: &wgpu::RenderPipeline,
                        bg: &wgpu::BindGroup,
                        dst: &wgpu::TextureView,
                        load: wgpu::LoadOp<wgpu::Color>| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: dst,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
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

        if has_hdr_energy {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            run_post(
                encoder,
                "Fire Bloom Prefilter",
                &self.prefilter_pipeline,
                &targets.prefilter_bg,
                &targets.bloom_views[0],
                clear,
            );
            for level in 0..(BLOOM_LEVELS - 1) {
                run_post(
                    encoder,
                    "Fire Bloom Downsample",
                    &self.down_pipeline,
                    &targets.down_bgs[level],
                    &targets.bloom_views[level + 1],
                    clear,
                );
            }
            for level in (0..(BLOOM_LEVELS - 1)).rev() {
                run_post(
                    encoder,
                    "Fire Bloom Upsample",
                    &self.up_pipeline,
                    &targets.up_bgs[BLOOM_LEVELS - 2 - level],
                    &targets.bloom_views[level],
                    wgpu::LoadOp::Load,
                );
            }
        }

        let composite_bg = match (has_hdr_energy, has_scene_copy, use_distortion) {
            (false, _, true) => &targets.composite_bg_distort_only,
            (true, true, true) => &targets.composite_bg_with_distort,
            (true, true, false) => &targets.composite_bg_with_copy,
            _ => &targets.composite_bg_no_copy,
        };
        run_post(
            encoder,
            "Fire HDR Composite",
            &self.composite_pipeline,
            composite_bg,
            color_target,
            wgpu::LoadOp::Load,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fire_wgsl_shaders_parse_cleanly() {
        for (name, src) in [
            ("fire_sprite", FireShading::FIRE_SPRITE_SHADER_SRC),
            (
                "fire_sprite_multi",
                FireShading::FIRE_SPRITE_MULTI_SHADER_SRC,
            ),
            ("fire_embers", FireShading::FIRE_EMBERS_SHADER_SRC),
            ("fire_distort", FireShading::FIRE_DISTORT_SHADER_SRC),
            ("fire_post", FireShading::FIRE_POST_SHADER_SRC),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} WGSL parse failed: {}", e.emit_to_string(src)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WGSL validation failed: {e:?}"));
        }
    }

    #[test]
    fn fire_uniforms_alignment_and_proj_math() {
        assert_eq!(core::mem::size_of::<FireUniforms>(), 32);
        assert_eq!(core::mem::size_of::<FireEmber>(), 48);
        assert_eq!(core::mem::size_of::<FireDistortion>(), 32);
        let u = FireUniforms::new(1.5, 0.5, 360.0);
        let a = u.params[1];
        let b = u.params[2];
        let d_near = b / (a - 0.0);
        assert!((d_near - 0.5).abs() < 1e-4, "d_near={d_near}");
        let d_far = b / (a - 1.0);
        assert!((d_far - 360.0).abs() < 1e-2, "d_far={d_far}");
    }

    #[test]
    fn fire_color_space_contract_matches_scene_constants() {
        let formats = [
            (wgpu::TextureFormat::Rgba8UnormSrgb, false),
            (wgpu::TextureFormat::Bgra8UnormSrgb, false),
            (wgpu::TextureFormat::Rgba8Unorm, true),
            (wgpu::TextureFormat::Bgra8Unorm, true),
            (wgpu::TextureFormat::Rgb10a2Unorm, true),
            (crate::CANVAS_FORMAT, true),
        ];
        for (format, expected_encode) in formats {
            assert_eq!(
                encodes_srgb_for_format(format),
                expected_encode,
                "format={format:?}"
            );
            assert_eq!(
                encodes_srgb_for_format(format),
                !crate::scene_constants(format).is_empty(),
                "FireShading encode_srgb must match scene_constants for {format:?}"
            );
        }
        assert!(!needs_scene_copy(0, false));
        assert!(needs_scene_copy(1, false));
        assert!(needs_scene_copy(0, true));
        assert!(needs_scene_copy(2, true));
    }

    #[test]
    fn fire_hdr_ranges_emit_compact_fire_only_segments() {
        use mandrake_view::billboard::{
            BILLBOARD_FLAG_FIRE_CONTRAIL, BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_FIRE_FLAME,
            BILLBOARD_FLAG_FIRE_SMOKE, BILLBOARD_FLAG_LIGHTNING_GLOW, BILLBOARD_FLAG_MAGIC_GLOW,
        };

        let make = |flags: u32| BillboardInstance {
            flags,
            ..Default::default()
        };
        assert_ne!(BILLBOARD_FLAG_MAGIC_GLOW & BILLBOARD_FLAG_FIRE_ANY, 0);
        assert_ne!(BILLBOARD_FLAG_LIGHTNING_GLOW & BILLBOARD_FLAG_FIRE_ANY, 0);
        assert!(!is_solid_depth_stamp_instance(&make(
            BILLBOARD_FLAG_MAGIC_GLOW
        )));
        assert!(!is_solid_depth_stamp_instance(&make(
            BILLBOARD_FLAG_LIGHTNING_GLOW
        )));

        let billboards = vec![
            make(0),
            make(BILLBOARD_FLAG_FIRE_FLAME),
            make(BILLBOARD_FLAG_FIRE_CONTRAIL),
            make(BILLBOARD_FLAG_FIRE_EXPLOSION),
            make(BILLBOARD_FLAG_FIRE_SMOKE),
            make(BILLBOARD_FLAG_FIRE_FLAME | BILLBOARD_FLAG_REFLECTION),
            make(BILLBOARD_FLAG_MAGIC_GLOW | BILLBOARD_FLAG_REFLECTION),
            make(BILLBOARD_FLAG_LIGHTNING_GLOW | BILLBOARD_FLAG_SUBMERGED),
            make(BILLBOARD_FLAG_FIRE_FLAME | BILLBOARD_FLAG_INTERFACE_RECT),
            make(BILLBOARD_FLAG_MAGIC_GLOW),
            make(BILLBOARD_FLAG_LIGHTNING_GLOW),
            make(0),
            make(BILLBOARD_FLAG_FIRE_CONTRAIL),
        ];
        let mut ranges = Vec::new();
        for_each_fire_range(&billboards, 0..20, |r| ranges.push(r));
        assert_eq!(ranges, vec![1..4, 9..11, 12..13]);

        ranges.clear();
        for_each_fire_range(&billboards, 4..9, |r| ranges.push(r));
        assert!(ranges.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        loop {
            match future.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(v) => return v,
                std::task::Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .ok()?;
        block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Fire Test Device"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .ok()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn f16_to_f32(bits: u16) -> f32 {
        let sign = u32::from((bits >> 15) & 1);
        let exp = u32::from((bits >> 10) & 0x1f);
        let mant = u32::from(bits & 0x3ff);
        let out = if exp == 0 {
            if mant == 0 {
                sign << 31
            } else {
                let mut m = mant;
                let mut e: i32 = -14;
                while (m & 0x400) == 0 {
                    m <<= 1;
                    e -= 1;
                }
                m &= 0x3ff;
                (sign << 31) | (((e + 127) as u32) << 23) | (m << 13)
            }
        } else if exp == 31 {
            (sign << 31) | (0xff << 23) | (mant << 13)
        } else {
            (sign << 31) | ((exp + 112) << 23) | (mant << 13)
        };
        f32::from_bits(out)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_texture_bytes(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
    ) -> Vec<u8> {
        let (width, height) = (texture.width(), texture.height());
        let pixel = texture.format().block_copy_size(None).unwrap_or(4);
        let row_bytes = (width * pixel) as usize;
        let bytes_per_row = (width * pixel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Fire Test Readback"),
            size: u64::from(bytes_per_row) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        let mut out = Vec::with_capacity(row_bytes * height as usize);
        for row in mapped.chunks_exact(bytes_per_row as usize) {
            out.extend_from_slice(&row[..row_bytes]);
        }
        drop(mapped);
        staging.unmap();
        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fire_gpu_srgb_and_canvas_match_and_depth_bg_caches() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let srgb_bg = [0.24f32, 0.28, 0.34];
        let srgb_to_lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };

        let render_case =
            |target_format: wgpu::TextureFormat, with_distort: bool| -> Vec<[f32; 3]> {
                let config = RenderPipelineConfig {
                    width: size.0,
                    height: size.1,
                    target_format,
                    depth_format: Some(wgpu::TextureFormat::Depth32Float),
                };
                let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
                let camera = mandrake_view::camera::Camera::default();
                let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
                let center = camera.target;
                terrain.update_uniforms(&queue, &scene);
                let billboards = BillboardRenderer::new(&device, &queue, &config);
                let mut fire = FireShading::new(&device, &config, &billboards);
                assert_eq!(fire.encodes_srgb(), !target_format.is_srgb());
                fire.ensure_targets(&device, &queue, size, Some(target_format));

                let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Fire Test Depth"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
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
                let depth_view = depth_tex.create_view(&Default::default());
                let depth_view_2 = depth_tex.create_view(&Default::default());
                let targets = fire.targets.as_ref().unwrap();
                let bg1 = fire.fire_depth_bind_group(&device, targets, &depth_view);
                let bg1_cached = fire.fire_depth_bind_group(&device, targets, &depth_view);
                assert_eq!(bg1, bg1_cached);
                let bg2 = fire.fire_depth_bind_group(&device, targets, &depth_view_2);
                assert_ne!(bg1, bg2);

                let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Fire Test Color"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: target_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let color_view = color_tex.create_view(&Default::default());

                let embers = [FireEmber {
                    pos_size: [center[0], center[1], center[2], 1.8],
                    color_alpha: [2.8, 0.95, 0.14, 0.9],
                    velocity: [0.0, 0.0, 0.0, 1.0],
                }];
                let distortions = if with_distort {
                    vec![FireDistortion {
                        pos_radius: [center[0], center[1] - 2.0, center[2], 3.5],
                        params: [5.0, 4.0, 1.7, 0.0],
                    }]
                } else {
                    Vec::new()
                };
                fire.update(
                    &queue,
                    FireUniforms::new(2.25, camera.near, camera.far),
                    &embers,
                    &distortions,
                );

                let clear = if target_format.is_srgb() {
                    wgpu::Color {
                        r: f64::from(srgb_to_lin(srgb_bg[0])),
                        g: f64::from(srgb_to_lin(srgb_bg[1])),
                        b: f64::from(srgb_to_lin(srgb_bg[2])),
                        a: 1.0,
                    }
                } else {
                    wgpu::Color {
                        r: f64::from(srgb_bg[0]),
                        g: f64::from(srgb_bg[1]),
                        b: f64::from(srgb_bg[2]),
                        a: 1.0,
                    }
                };
                let dummy_buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Fire Test Empty Billboards"),
                    size: core::mem::size_of::<BillboardInstance>() as u64,
                    usage: wgpu::BufferUsages::VERTEX,
                    mapped_at_creation: false,
                });
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Fire Test Clear"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            depth_slice: None,
                            view: &color_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                }
                let order = SpritePassOrder {
                    reflections: 0..0,
                    sorted: 0..0,
                    overlay: 0..0,
                    interface: Vec::new(),
                    keys: Vec::new(),
                    reflection_keys: Vec::new(),
                };
                fire.encode(
                    &device,
                    &mut encoder,
                    &color_view,
                    Some(&color_tex),
                    &depth_view,
                    &terrain.uniform_bind_group,
                    &dummy_buf,
                    &[],
                    &order,
                    |_range, _f| {},
                );
                queue.submit(std::iter::once(encoder.finish()));

                let raw = read_texture_bytes(&device, &queue, &color_tex);
                if target_format == wgpu::TextureFormat::Rgba16Float {
                    raw.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|px| {
                            [
                                f16_to_f32(u16::from_le_bytes([px[0], px[1]])),
                                f16_to_f32(u16::from_le_bytes([px[2], px[3]])),
                                f16_to_f32(u16::from_le_bytes([px[4], px[5]])),
                            ]
                        })
                        .collect()
                } else {
                    raw.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|px| {
                            [
                                f32::from(px[0]) / 255.0,
                                f32::from(px[1]) / 255.0,
                                f32::from(px[2]) / 255.0,
                            ]
                        })
                        .collect()
                }
            };

        for with_distort in [false, true] {
            let srgb_pixels = render_case(wgpu::TextureFormat::Rgba8UnormSrgb, with_distort);
            let canvas_pixels = render_case(crate::CANVAS_FORMAT, with_distort);
            let mut max_diff = 0.0f32;
            let mut lit_pixels = 0usize;
            for (a, b) in srgb_pixels.iter().zip(canvas_pixels.iter()) {
                if a[0] > srgb_bg[0] + 0.02 {
                    lit_pixels += 1;
                }
                for c in 0..3 {
                    max_diff = max_diff.max((a[c] - b[c]).abs());
                }
            }
            assert!(
                lit_pixels > 50,
                "expected visible ember + bloom pixels (with_distort={with_distort}, lit={lit_pixels})"
            );
            assert!(
                max_diff < 0.012,
                "8-bit sRGB and Rgba16Float FrameCanvas diverged by {max_diff} (with_distort={with_distort})"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn contrail_flag_emits_softer_hdr_radiance_than_full_flame() {
        use mandrake_view::billboard::{
            BILLBOARD_FLAG_FIRE_CONTRAIL, BILLBOARD_FLAG_FIRE_FLAME, BILLBOARD_FLAG_SCREEN_ALIGNED,
        };

        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba16Float,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);
        let hot_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 225, 110, 255]));
        let atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboards.texture_bind_group_layout,
            &[hot_img],
        );

        let measure_energy = |flag: u32| -> f32 {
            let mut fire = FireShading::new(&device, &config, &billboards);
            fire.ensure_targets(&device, &queue, size, Some(config.target_format));
            fire.update(
                &queue,
                FireUniforms::new(1.0, camera.near, camera.far),
                &[],
                &[],
            );
            let mut sprite = atlas
                .create_instance_with_world_size(0, center, [1.6, 1.6], false)
                .expect("frame 0");
            sprite.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED | flag;
            sprite.anchor = [0.5, 0.5];
            let instances = [sprite];
            let inst_buf = BillboardRenderer::create_instance_buffer(&device, &instances);

            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Contrail Test Depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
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
            let depth_view = depth_tex.create_view(&Default::default());
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Contrail Test Color"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Contrail Test Clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
            let order = SpritePassOrder {
                reflections: 0..0,
                sorted: 0..1,
                overlay: 0..0,
                interface: Vec::new(),
                keys: vec![0.0],
                reflection_keys: Vec::new(),
            };
            fire.encode(
                &device,
                &mut encoder,
                &color_view,
                Some(&color_tex),
                &depth_view,
                &terrain.uniform_bind_group,
                &inst_buf,
                &instances,
                &order,
                |range, draw| draw(&atlas.bind_group, range),
            );
            queue.submit(std::iter::once(encoder.finish()));

            let raw = read_texture_bytes(&device, &queue, &color_tex);
            raw.as_chunks::<8>()
                .0
                .iter()
                .map(|px| {
                    f16_to_f32(u16::from_le_bytes([px[0], px[1]]))
                        + f16_to_f32(u16::from_le_bytes([px[2], px[3]]))
                        + f16_to_f32(u16::from_le_bytes([px[4], px[5]]))
                })
                .sum()
        };

        let flame_energy = measure_energy(BILLBOARD_FLAG_FIRE_FLAME);
        let contrail_energy = measure_energy(BILLBOARD_FLAG_FIRE_CONTRAIL);
        assert!(
            contrail_energy > 20.0,
            "contrail should remain clearly visible: {contrail_energy}"
        );
        assert!(
            contrail_energy < flame_energy * 0.92,
            "contrail HDR + bloom energy ({contrail_energy}) should be softer than full flame ({flame_energy})"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn magic_and_lightning_glow_preserve_cool_hue_without_orange_shift() {
        use mandrake_view::billboard::{
            BILLBOARD_FLAG_FIRE_EXPLOSION, BILLBOARD_FLAG_FIRE_FLAME,
            BILLBOARD_FLAG_LIGHTNING_GLOW, BILLBOARD_FLAG_MAGIC_GLOW,
            BILLBOARD_FLAG_SCREEN_ALIGNED,
        };

        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba16Float,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);

        let measure_rgb = |rgba: [u8; 4], flag: u32| -> [f32; 3] {
            let img = image::RgbaImage::from_pixel(16, 16, image::Rgba(rgba));
            let atlas = crate::create_atlas_from_images(
                &device,
                &queue,
                &billboards.texture_bind_group_layout,
                &[img],
            );
            let mut fire = FireShading::new(&device, &config, &billboards);
            fire.ensure_targets(&device, &queue, size, Some(config.target_format));
            fire.update(
                &queue,
                FireUniforms::new(1.0, camera.near, camera.far),
                &[],
                &[],
            );
            let mut sprite = atlas
                .create_instance_with_world_size(0, center, [1.6, 1.6], false)
                .expect("frame 0");
            sprite.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED | flag;
            sprite.anchor = [0.5, 0.5];
            let instances = [sprite];
            let inst_buf = BillboardRenderer::create_instance_buffer(&device, &instances);

            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Magic Glow Test Depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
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
            let depth_view = depth_tex.create_view(&Default::default());
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Magic Glow Test Color"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Magic Glow Test Clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
            let order = SpritePassOrder {
                reflections: 0..0,
                sorted: 0..1,
                overlay: 0..0,
                interface: Vec::new(),
                keys: vec![0.0],
                reflection_keys: Vec::new(),
            };
            fire.encode(
                &device,
                &mut encoder,
                &color_view,
                Some(&color_tex),
                &depth_view,
                &terrain.uniform_bind_group,
                &inst_buf,
                &instances,
                &order,
                |range, draw| draw(&atlas.bind_group, range),
            );
            queue.submit(std::iter::once(encoder.finish()));

            let raw = read_texture_bytes(&device, &queue, &color_tex);
            let mut sum = [0.0f32; 3];
            for px in raw.as_chunks::<8>().0 {
                sum[0] += f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                sum[1] += f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
                sum[2] += f16_to_f32(u16::from_le_bytes([px[4], px[5]]));
            }
            sum
        };

        let blue_magic = measure_rgb([70, 185, 255, 255], BILLBOARD_FLAG_MAGIC_GLOW);
        let blue_as_flame = measure_rgb([70, 185, 255, 255], BILLBOARD_FLAG_FIRE_FLAME);
        assert!(
            blue_magic[2] > blue_magic[0] * 1.4,
            "blue MagicGlow must stay strongly blue-dominant, got {blue_magic:?}"
        );
        assert!(
            blue_magic[2] > blue_as_flame[2] * 1.15,
            "blue MagicGlow ({blue_magic:?}) should emit stronger blue HDR bloom than Flame ({blue_as_flame:?})"
        );

        let violet_magic = measure_rgb([175, 95, 255, 255], BILLBOARD_FLAG_MAGIC_GLOW);
        assert!(
            violet_magic[2] > violet_magic[0] && violet_magic[2] > violet_magic[1] * 1.2,
            "violet MagicGlow must preserve violet hue, got {violet_magic:?}"
        );

        let blue_lightning = measure_rgb([100, 200, 255, 255], BILLBOARD_FLAG_LIGHTNING_GLOW);
        assert!(
            blue_lightning[2] > blue_lightning[0] * 1.25,
            "electric-blue LightningGlow must stay blue-dominant, got {blue_lightning:?}"
        );
        assert!(
            blue_lightning[2] > 20.0,
            "LightningGlow must produce visible HDR energy, got {blue_lightning:?}"
        );

        let warm_explosion = measure_rgb([255, 160, 50, 255], BILLBOARD_FLAG_FIRE_EXPLOSION);
        assert!(
            warm_explosion[0] > warm_explosion[2] * 1.5,
            "warm FireExplosion must retain its warm red-orange energy, got {warm_explosion:?}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fire_embers_preserve_cool_hue_and_keep_warm_embers_warm() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba16Float,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);

        let render_ember = |color: [f32; 3]| -> ([f32; 3], [f32; 3]) {
            let mut fire = FireShading::new(&device, &config, &billboards);
            fire.ensure_targets(&device, &queue, size, Some(config.target_format));
            let embers = [FireEmber {
                pos_size: [center[0], center[1], center[2], 1.8],
                color_alpha: [color[0], color[1], color[2], 0.95],
                velocity: [0.0, 0.0, 0.0, 1.0],
            }];
            fire.update(
                &queue,
                FireUniforms::new(1.0, camera.near, camera.far),
                &embers,
                &[],
            );
            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Ember Hue Test Depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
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
            let depth_view = depth_tex.create_view(&Default::default());
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Ember Hue Test Color"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&Default::default());
            let dummy_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Ember Hue Empty Billboards"),
                size: core::mem::size_of::<BillboardInstance>() as u64,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Ember Hue Clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
            let order = SpritePassOrder {
                reflections: 0..0,
                sorted: 0..0,
                overlay: 0..0,
                interface: Vec::new(),
                keys: Vec::new(),
                reflection_keys: Vec::new(),
            };
            fire.encode(
                &device,
                &mut encoder,
                &color_view,
                Some(&color_tex),
                &depth_view,
                &terrain.uniform_bind_group,
                &dummy_buf,
                &[],
                &order,
                |_range, _draw| {},
            );
            queue.submit(std::iter::once(encoder.finish()));

            let raw = read_texture_bytes(&device, &queue, &color_tex);
            let mut sum = [0.0f32; 3];
            let center_idx = ((size.1 / 2) * size.0 + (size.0 / 2)) as usize;
            let mut center_rgb = [0.0f32; 3];
            for (idx, px) in raw.as_chunks::<8>().0.iter().enumerate() {
                let rgb = [
                    f16_to_f32(u16::from_le_bytes([px[0], px[1]])),
                    f16_to_f32(u16::from_le_bytes([px[2], px[3]])),
                    f16_to_f32(u16::from_le_bytes([px[4], px[5]])),
                ];
                sum[0] += rgb[0];
                sum[1] += rgb[1];
                sum[2] += rgb[2];
                if idx == center_idx {
                    center_rgb = rgb;
                }
            }
            (sum, center_rgb)
        };

        let (cyan_sum, cyan_center) = render_ember([0.45, 1.55, 3.20]);
        assert!(
            cyan_sum[2] > 20.0 && cyan_sum[2] > cyan_sum[0] * 1.4,
            "electric cyan ember must stay blue-dominant, got sum={cyan_sum:?}"
        );
        assert!(
            cyan_center[2] > cyan_center[0],
            "electric cyan ember hot core must not shift orange, got center={cyan_center:?}"
        );

        let (violet_sum, _) = render_ember([1.65, 0.75, 3.10]);
        assert!(
            violet_sum[2] > violet_sum[0] && violet_sum[2] > violet_sum[1] * 1.2,
            "violet ember must preserve violet hue, got sum={violet_sum:?}"
        );

        let (warm_sum, warm_center) = render_ember([3.20, 1.05, 0.12]);
        assert!(
            warm_sum[0] > warm_sum[2] * 1.8 && warm_center[0] > warm_center[2],
            "warm fire ember must remain warm orange-yellow, got sum={warm_sum:?}, center={warm_center:?}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fire_distortion_shockwave_emits_radial_ring_while_heat_haze_stays_vertical_plume() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (128u32, 128u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba16Float,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);

        let sample_distort_field = |distort: FireDistortion| -> (u32, u32, Vec<[f32; 2]>) {
            let mut fire = FireShading::new(&device, &config, &billboards);
            fire.ensure_targets(&device, &queue, size, Some(config.target_format));
            fire.update(
                &queue,
                FireUniforms::new(2.25, camera.near, camera.far),
                &[],
                &[distort],
            );
            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Distort Test Depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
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
            let depth_view = depth_tex.create_view(&Default::default());
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Distort Test Color"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&Default::default());
            let dummy_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Distort Empty Billboards"),
                size: core::mem::size_of::<BillboardInstance>() as u64,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Distort Clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
            let order = SpritePassOrder {
                reflections: 0..0,
                sorted: 0..0,
                overlay: 0..0,
                interface: Vec::new(),
                keys: Vec::new(),
                reflection_keys: Vec::new(),
            };
            fire.encode(
                &device,
                &mut encoder,
                &color_view,
                Some(&color_tex),
                &depth_view,
                &terrain.uniform_bind_group,
                &dummy_buf,
                &[],
                &order,
                |_range, _draw| {},
            );
            queue.submit(std::iter::once(encoder.finish()));

            let distort_tex = &fire.targets.as_ref().unwrap()._distort_texture;
            let raw = read_texture_bytes(&device, &queue, distort_tex);
            let pixels = raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|px| {
                    [
                        f16_to_f32(u16::from_le_bytes([px[0], px[1]])),
                        f16_to_f32(u16::from_le_bytes([px[2], px[3]])),
                    ]
                })
                .collect();
            (distort_tex.width(), distort_tex.height(), pixels)
        };

        let (dw, dh, early) = sample_distort_field(FireDistortion {
            pos_radius: [center[0], center[1], center[2], 6.0],
            params: [6.0, 4.5, 1.0, 0.30],
        });
        let (_, _, mid) = sample_distort_field(FireDistortion {
            pos_radius: [center[0], center[1], center[2], 6.0],
            params: [6.0, 4.5, 1.0, 0.60],
        });

        let cx = dw / 2;
        let cy = dh / 2;
        let at = |buf: &[[f32; 2]], x: u32, y: u32| buf[(y * dw + x) as usize];

        let center_v = at(&mid, cx, cy);
        assert!(
            center_v[0].abs() < 0.05 && center_v[1].abs() < 0.05,
            "shockwave center must have near-zero offset, got {center_v:?}"
        );
        assert_eq!(at(&mid, 0, 0), [0.0, 0.0], "corners must be clipped");

        let right_peak = (cx + 1..dw)
            .map(|x| (x - cx, at(&mid, x, cy)))
            .max_by(|a, b| a.1[0].partial_cmp(&b.1[0]).unwrap())
            .unwrap();
        let left_peak = (0..cx)
            .map(|x| (cx - x, at(&mid, x, cy)))
            .min_by(|a, b| a.1[0].partial_cmp(&b.1[0]).unwrap())
            .unwrap();
        let top_peak = (0..cy)
            .map(|y| (cy - y, at(&mid, cx, y)))
            .min_by(|a, b| a.1[1].partial_cmp(&b.1[1]).unwrap())
            .unwrap();
        let bottom_peak = (cy + 1..dh)
            .map(|y| (y - cy, at(&mid, cx, y)))
            .max_by(|a, b| a.1[1].partial_cmp(&b.1[1]).unwrap())
            .unwrap();

        assert!(
            right_peak.1[0] > 0.5 && right_peak.1[1].abs() < right_peak.1[0] * 0.35,
            "right ring crest must point +X, got {right_peak:?}"
        );
        assert!(
            left_peak.1[0] < -0.5 && left_peak.1[1].abs() < left_peak.1[0].abs() * 0.35,
            "left ring crest must point -X, got {left_peak:?}"
        );
        assert!(
            top_peak.1[1] < -0.5 && top_peak.1[0].abs() < top_peak.1[1].abs() * 0.35,
            "top ring crest must point -Y (screen up), got {top_peak:?}"
        );
        assert!(
            bottom_peak.1[1] > 0.5 && bottom_peak.1[0].abs() < bottom_peak.1[1] * 0.35,
            "bottom ring crest must point +Y (screen down), got {bottom_peak:?}"
        );

        let early_right_r = (cx + 1..dw)
            .map(|x| (x - cx, at(&early, x, cy)[0]))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .unwrap()
            .0;
        assert!(
            right_peak.0 > early_right_r,
            "shockwave ring radius must expand as progress increases ({early_right_r} -> {})",
            right_peak.0
        );

        let (_, _, plume) = sample_distort_field(FireDistortion {
            pos_radius: [center[0], center[1], center[2], 3.5],
            params: [5.0, 4.0, 1.7, 0.0],
        });
        let upper_energy: f32 = (0..cy)
            .flat_map(|y| (0..dw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let v = at(&plume, x, y);
                v[0].abs() + v[1].abs()
            })
            .sum();
        let lower_energy: f32 = (cy + 2..dh)
            .flat_map(|y| (0..dw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let v = at(&plume, x, y);
                v[0].abs() + v[1].abs()
            })
            .sum();
        assert!(
            upper_energy > 5.0 && lower_energy < 1.0e-3,
            "params.w == 0.0 must preserve rising heat-haze plume above anchor (upper={upper_energy}, lower={lower_energy})"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ember_over_faint_fire_sprite_fringe_does_not_crush_to_dark_halo() {
        use mandrake_view::billboard::{BILLBOARD_FLAG_FIRE_FLAME, BILLBOARD_FLAG_SCREEN_ALIGNED};

        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba16Float,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);
        let faint_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 160, 40, 255]));
        let atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboards.texture_bind_group_layout,
            &[faint_img],
        );

        let render_center = |with_faint_sprite: bool| -> [f32; 3] {
            let mut fire = FireShading::new(&device, &config, &billboards);
            fire.ensure_targets(&device, &queue, size, Some(config.target_format));
            let embers = [FireEmber {
                pos_size: [center[0], center[1], center[2], 1.8],
                color_alpha: [2.6, 0.95, 0.16, 0.95],
                velocity: [0.0, 0.0, 0.0, 1.0],
            }];
            fire.update(
                &queue,
                FireUniforms::new(1.0, camera.near, camera.far),
                &embers,
                &[],
            );
            let mut instances = Vec::new();
            if with_faint_sprite {
                let mut sprite = atlas
                    .create_instance_with_world_size(0, center, [3.0, 3.0], false)
                    .expect("frame 0");
                sprite.flags |= BILLBOARD_FLAG_SCREEN_ALIGNED | BILLBOARD_FLAG_FIRE_FLAME;
                sprite.anchor = [0.5, 0.5];
                sprite.tint = [1.0, 1.0, 1.0, 0.03];
                instances.push(sprite);
            }
            let inst_buf = if instances.is_empty() {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Empty Billboards"),
                    size: core::mem::size_of::<BillboardInstance>() as u64,
                    usage: wgpu::BufferUsages::VERTEX,
                    mapped_at_creation: false,
                })
            } else {
                BillboardRenderer::create_instance_buffer(&device, &instances)
            };
            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Fringe Test Depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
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
            let depth_view = depth_tex.create_view(&Default::default());
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Fringe Test Color"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Fringe Test Clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
            let order = SpritePassOrder {
                reflections: 0..0,
                sorted: 0..instances.len() as u32,
                overlay: 0..0,
                interface: Vec::new(),
                keys: vec![0.0; instances.len()],
                reflection_keys: Vec::new(),
            };
            fire.encode(
                &device,
                &mut encoder,
                &color_view,
                Some(&color_tex),
                &depth_view,
                &terrain.uniform_bind_group,
                &inst_buf,
                &instances,
                &order,
                |range, draw| draw(&atlas.bind_group, range),
            );
            queue.submit(std::iter::once(encoder.finish()));

            let raw = read_texture_bytes(&device, &queue, &color_tex);
            let idx = (((size.1 / 2) * size.0 + (size.0 / 2)) * 8) as usize;
            [
                f16_to_f32(u16::from_le_bytes([raw[idx], raw[idx + 1]])),
                f16_to_f32(u16::from_le_bytes([raw[idx + 2], raw[idx + 3]])),
                f16_to_f32(u16::from_le_bytes([raw[idx + 4], raw[idx + 5]])),
            ]
        };

        let ember_only = render_center(false);
        let ember_over_fringe = render_center(true);
        assert!(
            ember_over_fringe[0] > ember_only[0] * 0.85,
            "ember over faint sprite fringe must stay bright (no dark cutout): fringe={ember_over_fringe:?} alone={ember_only:?}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn distortion_only_frame_skips_bloom_and_avoids_stale_fire_leak() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (64u32, 64u32);
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = crate::TerrainRenderer::new(&device, &queue, &config);
        let camera = mandrake_view::camera::Camera::default();
        let scene = crate::SceneUniforms::from_camera(&camera, 1.0);
        let center = camera.target;
        terrain.update_uniforms(&queue, &scene);
        let billboards = BillboardRenderer::new(&device, &queue, &config);
        let mut fire = FireShading::new(&device, &config, &billboards);
        fire.ensure_targets(&device, &queue, size, Some(config.target_format));

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Distort Skip Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());
        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Distort Skip Color"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&Default::default());
        let dummy_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Distort Skip Empty Billboards"),
            size: core::mem::size_of::<BillboardInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let order = SpritePassOrder {
            reflections: 0..0,
            sorted: 0..0,
            overlay: 0..0,
            interface: Vec::new(),
            keys: Vec::new(),
            reflection_keys: Vec::new(),
        };

        let embers = [FireEmber {
            pos_size: [center[0], center[1], center[2], 2.0],
            color_alpha: [3.2, 1.2, 0.2, 0.95],
            velocity: [0.0, 0.0, 0.0, 1.0],
        }];
        fire.update(
            &queue,
            FireUniforms::new(1.0, camera.near, camera.far),
            &embers,
            &[],
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Frame 1 Clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &color_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        fire.encode(
            &device,
            &mut encoder,
            &color_view,
            Some(&color_tex),
            &depth_view,
            &terrain.uniform_bind_group,
            &dummy_buf,
            &[],
            &order,
            |_range, _draw| {},
        );
        queue.submit(std::iter::once(encoder.finish()));

        let bloom_after_frame1 = read_texture_bytes(
            &device,
            &queue,
            &fire.targets.as_ref().unwrap()._bloom_textures[0],
        );
        assert!(
            bloom_after_frame1.iter().any(|&b| b != 0),
            "frame 1 ember must populate bloom mip 0"
        );

        let shockwave = [FireDistortion {
            pos_radius: [center[0], center[1], center[2], 6.0],
            params: [6.0, 5.0, 1.0, 0.45],
        }];
        fire.update(
            &queue,
            FireUniforms::new(1.2, camera.near, camera.far),
            &[],
            &shockwave,
        );

        let mut stripes = vec![0u8; (size.0 * size.1 * 4) as usize];
        for y in 0..size.1 {
            for x in 0..size.0 {
                let idx = ((y * size.0 + x) * 4) as usize;
                let v = if ((x / 4) + (y / 4)) % 2 == 0 {
                    40u8
                } else {
                    140u8
                };
                stripes[idx] = v;
                stripes[idx + 1] = v;
                stripes[idx + 2] = v;
                stripes[idx + 3] = 255;
            }
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &stripes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.0 * 4),
                rows_per_image: Some(size.1),
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        fire.encode(
            &device,
            &mut encoder,
            &color_view,
            Some(&color_tex),
            &depth_view,
            &terrain.uniform_bind_group,
            &dummy_buf,
            &[],
            &order,
            |_range, _draw| {},
        );
        queue.submit(std::iter::once(encoder.finish()));

        let bloom_after_frame2 = read_texture_bytes(
            &device,
            &queue,
            &fire.targets.as_ref().unwrap()._bloom_textures[0],
        );
        assert_eq!(
            bloom_after_frame1, bloom_after_frame2,
            "distortion-only frame must skip Dual-Kawase bloom passes"
        );

        let warped = read_texture_bytes(&device, &queue, &color_tex);
        let changed_pixels = warped
            .as_chunks::<4>()
            .0
            .iter()
            .zip(stripes.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 10)
            .count();
        assert!(
            changed_pixels > 20,
            "distortion-only frame must still warp background pixels (changed={changed_pixels})"
        );
        let max_channel = warped
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[0].max(px[1]).max(px[2]))
            .max()
            .unwrap_or(0);
        assert!(
            max_channel <= 145,
            "stale fire/bloom from frame 1 leaked into distortion-only frame 2 (max_channel={max_channel})"
        );
    }
}
