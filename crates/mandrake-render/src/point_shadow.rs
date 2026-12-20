use crate::billboard::{BillboardRenderer, TextureAtlas, for_each_multi_shard_chunk};
use crate::mesh::TerrainMesh;
use crate::model::{ModelMesh, ModelRenderer};
use crate::uniforms::PointLight;
use crate::vertex::{TerrainVertex, VertexLayout};
use bytemuck::{Pod, Zeroable};
use mandrake_view::billboard::BillboardInstance;
use mandrake_view::model::ModelVertex;
use std::sync::{Arc, Mutex, OnceLock};
use wgpu::util::DeviceExt;

pub const MAX_SHADOWED_POINT_LIGHTS: usize = 6;
pub const POINT_SHADOW_FACES: usize = 4;
pub const POINT_SHADOW_FACE_SIZE: u32 = 256;
pub const POINT_SHADOW_ATLAS_WIDTH: u32 = POINT_SHADOW_FACE_SIZE * POINT_SHADOW_FACES as u32;
pub const POINT_SHADOW_ATLAS_HEIGHT: u32 =
    POINT_SHADOW_FACE_SIZE * MAX_SHADOWED_POINT_LIGHTS as u32;
pub const POINT_SHADOW_TAN_HALF_X: f32 = 1.04;
pub const POINT_SHADOW_TAN_HALF_Y: f32 = 1.75;
const POINT_SHADOW_HYPOT_TAN_X: f32 = 1.442_775_1;
const POINT_SHADOW_HYPOT_TAN_Y: f32 = 2.015_564_4;

#[inline]
pub fn sphere_intersects_point_light(
    center: [f32; 3],
    radius: f32,
    origin: [f32; 3],
    light_radius: f32,
) -> bool {
    let dx = center[0] - origin[0];
    let dy = center[1] - origin[1];
    let dz = center[2] - origin[2];
    let limit = light_radius + radius.max(0.0);
    dx * dx + dy * dy + dz * dz <= limit * limit
}

#[inline]
pub fn sphere_intersects_point_shadow_face(
    center: [f32; 3],
    radius: f32,
    origin: [f32; 3],
    face: usize,
    z_near: f32,
    z_far: f32,
) -> bool {
    let r = radius.max(0.0);
    let dx = center[0] - origin[0];
    let dy = center[1] - origin[1];
    let dz = center[2] - origin[2];
    let (fwd, lat) = match face {
        0 => (dx, dz),
        1 => (-dx, -dz),
        2 => (dz, -dx),
        _ => (-dz, dx),
    };
    if fwd + r < z_near || fwd - r > z_far {
        return false;
    }
    if lat.abs() > fwd * POINT_SHADOW_TAN_HALF_X + r * POINT_SHADOW_HYPOT_TAN_X {
        return false;
    }
    dy.abs() <= fwd * POINT_SHADOW_TAN_HALF_Y + r * POINT_SHADOW_HYPOT_TAN_Y
}
pub const POINT_SHADOW_Z_NEAR: f32 = 0.42;
pub const POINT_SHADOW_NO_SLOT: u32 = u32::MAX;
pub const POINT_SHADOW_MAX_LIGHT_INDICES: usize = 64;
pub const POINT_SHADOW_DEFAULT_BIAS: f32 = 0.0025;
pub const POINT_SHADOW_ALPHA_CUTOFF: f32 = 0.45;
pub const POINT_SHADOW_DEDUP_RADIUS: f32 = 0.5;
pub const POINT_SHADOW_GROUND_LIFT: f32 = 0.45;

pub use mandrake_view::billboard::BILLBOARD_SHADOW_SKIP_MASK;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct PointShadowLight {
    pub origin_near: [f32; 4],
    pub far_bias_strength: [f32; 4],
}

impl Default for PointShadowLight {
    fn default() -> Self {
        Self {
            origin_near: [0.0, 0.0, 0.0, POINT_SHADOW_Z_NEAR],
            far_bias_strength: [1.0, POINT_SHADOW_DEFAULT_BIAS, 0.0, 0.0],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct PointLightShadowUniforms {
    pub meta: [u32; 4],
    pub proj: [f32; 4],
    pub lights: [PointShadowLight; MAX_SHADOWED_POINT_LIGHTS],
    pub light_slots: [[u32; 4]; POINT_SHADOW_MAX_LIGHT_INDICES / 4],
}

impl Default for PointLightShadowUniforms {
    fn default() -> Self {
        Self::disabled()
    }
}

impl PointLightShadowUniforms {
    pub const fn disabled() -> Self {
        Self {
            meta: [
                0,
                POINT_SHADOW_ATLAS_WIDTH,
                POINT_SHADOW_ATLAS_HEIGHT,
                POINT_SHADOW_FACE_SIZE,
            ],
            proj: [
                POINT_SHADOW_TAN_HALF_X,
                POINT_SHADOW_TAN_HALF_Y,
                1.0 / POINT_SHADOW_ATLAS_WIDTH as f32,
                1.0 / POINT_SHADOW_ATLAS_HEIGHT as f32,
            ],
            lights: [PointShadowLight {
                origin_near: [0.0, 0.0, 0.0, POINT_SHADOW_Z_NEAR],
                far_bias_strength: [1.0, POINT_SHADOW_DEFAULT_BIAS, 0.0, 0.0],
            }; MAX_SHADOWED_POINT_LIGHTS],
            light_slots: [[POINT_SHADOW_NO_SLOT; 4]; POINT_SHADOW_MAX_LIGHT_INDICES / 4],
        }
    }

    pub fn set_light_slot(&mut self, light_index: usize, slot: u32) {
        if light_index < POINT_SHADOW_MAX_LIGHT_INDICES {
            self.light_slots[light_index >> 2][light_index & 3] = slot;
        }
    }

    pub fn slot_for_light(&self, light_index: usize) -> Option<usize> {
        if self.meta[0] == 0 || light_index >= POINT_SHADOW_MAX_LIGHT_INDICES {
            return None;
        }
        let slot = self.light_slots[light_index >> 2][light_index & 3];
        if slot < self.meta[0] && (slot as usize) < MAX_SHADOWED_POINT_LIGHTS {
            Some(slot as usize)
        } else {
            None
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct PointShadowFaceUniforms {
    pub light_view_proj: [[f32; 4]; 4],
    pub light_origin_radius: [f32; 4],
    pub params: [f32; 4],
}

impl Default for PointShadowFaceUniforms {
    fn default() -> Self {
        Self {
            light_view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            light_origin_radius: [0.0, 0.0, 0.0, 1.0],
            params: [
                POINT_SHADOW_Z_NEAR,
                POINT_SHADOW_ALPHA_CUTOFF,
                POINT_SHADOW_Z_NEAR,
                0.0,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectedPointShadow {
    pub slot: usize,
    pub light_index: usize,
    pub origin: [f32; 3],
    pub z_near: f32,
    pub z_far: f32,
    pub radius: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedPointShadows {
    pub count: usize,
    pub selected: Vec<SelectedPointShadow>,
    pub uniforms: PointLightShadowUniforms,
}

impl Default for SelectedPointShadows {
    fn default() -> Self {
        Self::empty()
    }
}

impl SelectedPointShadows {
    pub fn empty() -> Self {
        Self {
            count: 0,
            selected: Vec::new(),
            uniforms: PointLightShadowUniforms::disabled(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn len(&self) -> usize {
        self.count
    }
}

pub fn scene_uniform_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Scene Uniform Bind Group Layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: core::num::NonZeroU64::new(core::mem::size_of::<
                        PointLightShadowUniforms,
                    >() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: core::num::NonZeroU64::new(core::mem::size_of::<
                        crate::sun_shadow::SunShadowUniforms,
                    >() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_scene_uniform_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    scene_buffer: &wgpu::Buffer,
    shadow_uniform_buffer: &wgpu::Buffer,
    shadow_depth_view: &wgpu::TextureView,
    shadow_comparison_sampler: &wgpu::Sampler,
    sun_uniform_buffer: &wgpu::Buffer,
    sun_depth_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Scene Uniform Bind Group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: scene_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: shadow_uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(shadow_depth_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(shadow_comparison_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: sun_uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(sun_depth_view),
            },
        ],
    })
}

#[derive(Clone)]
pub(crate) struct DefaultPointShadowBindings {
    pub(crate) uniform_buffer: wgpu::Buffer,
    pub(crate) _depth_texture: wgpu::Texture,
    pub(crate) depth_view: wgpu::TextureView,
    pub(crate) comparison_sampler: wgpu::Sampler,
    pub(crate) sun_uniform_buffer: wgpu::Buffer,
}

impl DefaultPointShadowBindings {
    pub(crate) fn new(device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        let disabled = PointLightShadowUniforms::disabled();
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Default Point Shadow Uniform Buffer"),
            contents: bytemuck::bytes_of(&disabled),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let sun_disabled = crate::sun_shadow::SunShadowUniforms::disabled();
        let sun_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Default Sun Shadow Uniform Buffer"),
            contents: bytemuck::bytes_of(&sun_disabled),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Default 1x1 Point Shadow Depth Texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let comparison_sampler = create_comparison_sampler(device, "Default Point Shadow Sampler");
        Self {
            uniform_buffer,
            _depth_texture: depth_texture,
            depth_view,
            comparison_sampler,
            sun_uniform_buffer,
        }
    }
}

fn create_comparison_sampler(device: &wgpu::Device, label: &str) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

pub fn face_view_proj(origin: [f32; 3], face: usize, z_near: f32, z_far: f32) -> [[f32; 4]; 4] {
    let (r, f) = match face {
        0 => ([0.0f32, 0.0, 1.0], [1.0f32, 0.0, 0.0]),
        1 => ([0.0f32, 0.0, -1.0], [-1.0f32, 0.0, 0.0]),
        2 => ([-1.0f32, 0.0, 0.0], [0.0f32, 0.0, 1.0]),
        _ => ([1.0f32, 0.0, 0.0], [0.0f32, 0.0, -1.0]),
    };
    let near = z_near.max(0.05);
    let far = z_far.max(near + 0.25);
    let sx = 1.0 / POINT_SHADOW_TAN_HALF_X;
    let sy = 1.0 / POINT_SHADOW_TAN_HALF_Y;
    let a = far / (far - near);
    let b = -near * a;
    let r_dot_o = r[0] * origin[0] + r[2] * origin[2];
    let f_dot_o = f[0] * origin[0] + f[2] * origin[2];

    [
        [sx * r[0], 0.0, a * f[0], f[0]],
        [0.0, sy, 0.0, 0.0],
        [sx * r[2], 0.0, a * f[2], f[2]],
        [-sx * r_dot_o, -sy * origin[1], -a * f_dot_o + b, -f_dot_o],
    ]
}

pub fn select_shadowed_lights(
    lights: &[PointLight],
    camera_target: [f32; 3],
    max_slots: usize,
    ground_height_fn: impl Fn(f32, f32) -> f32,
) -> SelectedPointShadows {
    let slot_cap = max_slots.min(MAX_SHADOWED_POINT_LIGHTS);
    if slot_cap == 0 || lights.is_empty() {
        return SelectedPointShadows::empty();
    }

    let mut ranked: Vec<(usize, f32)> = lights
        .iter()
        .enumerate()
        .take(POINT_SHADOW_MAX_LIGHT_INDICES)
        .filter_map(|(idx, light)| {
            let radius = light.pos[3];
            let intensity = light.color[3];
            let max_rgb = light.color[0].max(light.color[1]).max(light.color[2]);
            if !radius.is_finite()
                || !intensity.is_finite()
                || !light.pos[0].is_finite()
                || !light.pos[1].is_finite()
                || !light.pos[2].is_finite()
                || radius <= POINT_SHADOW_Z_NEAR + 0.08
                || intensity == 0.0
                || max_rgb <= 0.0
            {
                return None;
            }
            let dx = light.pos[0] - camera_target[0];
            let dy = light.pos[1] - camera_target[1];
            let dz = light.pos[2] - camera_target[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let score = (intensity.abs() * radius) / (1.0 + 0.015 * dist_sq);
            Some((idx, score))
        })
        .collect();

    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let dedup_sq = POINT_SHADOW_DEDUP_RADIUS * POINT_SHADOW_DEDUP_RADIUS;
    let mut selected: Vec<SelectedPointShadow> = Vec::with_capacity(slot_cap);
    let mut uniforms = PointLightShadowUniforms::disabled();

    for (light_index, _score) in ranked {
        let light = &lights[light_index];
        let ground_y = ground_height_fn(light.pos[0], light.pos[2]);
        let origin_y = if ground_y.is_finite() {
            light.pos[1].max(ground_y + POINT_SHADOW_GROUND_LIFT)
        } else {
            light.pos[1]
        };
        let origin = [light.pos[0], origin_y, light.pos[2]];
        let radius = light.pos[3];
        let z_near = POINT_SHADOW_Z_NEAR;
        let z_far = radius.max(z_near + 0.5);

        let existing = selected.iter().position(|entry| {
            let dx = entry.origin[0] - origin[0];
            let dy = entry.origin[1] - origin[1];
            let dz = entry.origin[2] - origin[2];
            dx * dx + dy * dy + dz * dz <= dedup_sq
        });

        if let Some(slot) = existing {
            uniforms.set_light_slot(light_index, slot as u32);
            if z_far > selected[slot].z_far {
                selected[slot].z_far = z_far;
                selected[slot].radius = radius;
                uniforms.lights[slot].far_bias_strength[0] = z_far;
            }
            continue;
        }

        if selected.len() >= slot_cap {
            continue;
        }

        let slot = selected.len();
        selected.push(SelectedPointShadow {
            slot,
            light_index,
            origin,
            z_near,
            z_far,
            radius,
        });
        uniforms.lights[slot] = PointShadowLight {
            origin_near: [origin[0], origin[1], origin[2], z_near],
            far_bias_strength: [z_far, POINT_SHADOW_DEFAULT_BIAS, 1.0, 0.0],
        };
        uniforms.set_light_slot(light_index, slot as u32);
    }

    uniforms.meta[0] = selected.len() as u32;
    SelectedPointShadows {
        count: selected.len(),
        selected,
        uniforms,
    }
}

#[derive(Clone)]
pub struct PointShadowPipelines {
    pub(crate) face_bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) empty_bind_group: wgpu::BindGroup,
    pub(crate) terrain_pipeline: wgpu::RenderPipeline,
    pub(crate) model_pipeline: wgpu::RenderPipeline,
    pub(crate) billboard_single_pipeline: wgpu::RenderPipeline,
    pub(crate) billboard_multi_pipeline: wgpu::RenderPipeline,
}

impl PointShadowPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let raw_face_size = core::mem::size_of::<PointShadowFaceUniforms>();
        let face_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Point Shadow Face Bind Group Layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: core::num::NonZeroU64::new(raw_face_size as u64),
                    },
                    count: None,
                }],
            });

        let empty_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Point Shadow Empty Group Layout"),
            entries: &[],
        });
        let empty_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Point Shadow Empty Group"),
            layout: &empty_bgl,
            entries: &[],
        });

        let model_bgl = ModelRenderer::create_model_bind_group_layout(device);
        let single_atlas_bgl = BillboardRenderer::single_texture_bind_group_layout(device);
        let multi_atlas_bgl = BillboardRenderer::multi_texture_bind_group_layout(device);

        let single_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Point Shadow Depth Shader"),
            source: wgpu::ShaderSource::Wgsl(PointLightShadowAtlas::DEPTH_SINGLE_SHADER_SRC.into()),
        });
        let multi_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Point Shadow Depth Multi-Shard Shader"),
            source: wgpu::ShaderSource::Wgsl(PointLightShadowAtlas::DEPTH_MULTI_SHADER_SRC.into()),
        });

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Point Shadow Terrain Depth Layout"),
            bind_group_layouts: &[Some(&face_bind_group_layout)],
            immediate_size: 0,
        });
        let model_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Point Shadow Model Depth Layout"),
            bind_group_layouts: &[
                Some(&face_bind_group_layout),
                Some(&empty_bgl),
                Some(&model_bgl),
            ],
            immediate_size: 0,
        });
        let billboard_single_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Point Shadow Billboard Single Depth Layout"),
                bind_group_layouts: &[Some(&face_bind_group_layout), Some(&single_atlas_bgl)],
                immediate_size: 0,
            });
        let billboard_multi_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Point Shadow Billboard Multi Depth Layout"),
                bind_group_layouts: &[Some(&face_bind_group_layout), Some(&multi_atlas_bgl)],
                immediate_size: 0,
            });

        let surface_depth_state = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        };

        let terrain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Point Shadow Terrain Depth Pipeline"),
            layout: Some(&terrain_layout),
            vertex: wgpu::VertexState {
                module: &single_shader,
                entry_point: Some("vs_terrain"),
                buffers: &[Some(TerrainVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(surface_depth_state.clone()),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let model_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Point Shadow Model Depth Pipeline"),
            layout: Some(&model_layout),
            vertex: wgpu::VertexState {
                module: &single_shader,
                entry_point: Some("vs_model"),
                buffers: &[Some(ModelVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(surface_depth_state),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let make_billboard_pipeline =
            |label: &str, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs_billboard"),
                        buffers: &[Some(BillboardInstance::desc())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some("fs_billboard"),
                        targets: &[],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Less),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };

        let billboard_single_pipeline = make_billboard_pipeline(
            "Point Shadow Billboard Single Depth Pipeline",
            &billboard_single_layout,
            &single_shader,
        );
        let billboard_multi_pipeline = make_billboard_pipeline(
            "Point Shadow Billboard Multi Depth Pipeline",
            &billboard_multi_layout,
            &multi_shader,
        );

        Self {
            face_bind_group_layout,
            empty_bind_group,
            terrain_pipeline,
            model_pipeline,
            billboard_single_pipeline,
            billboard_multi_pipeline,
        }
    }
}

struct PointShadowAtlasStorage {
    _atlas_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    comparison_sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    face_uniform_buffer: wgpu::Buffer,
    face_stride: usize,
    face_bind_group: wgpu::BindGroup,
}

impl Drop for PointShadowAtlasStorage {
    fn drop(&mut self) {
        self._atlas_texture.destroy();
    }
}

impl PointShadowAtlasStorage {
    fn new(device: &wgpu::Device, face_bind_group_layout: &wgpu::BindGroupLayout) -> Self {
        let atlas_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Point Light Shadow Atlas"),
            size: wgpu::Extent3d {
                width: POINT_SHADOW_ATLAS_WIDTH,
                height: POINT_SHADOW_ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = atlas_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let comparison_sampler =
            create_comparison_sampler(device, "Point Light Shadow Comparison Sampler");

        let disabled = PointLightShadowUniforms::disabled();
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Point Light Shadow Uniform Buffer"),
            contents: bytemuck::bytes_of(&disabled),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let min_align = device.limits().min_uniform_buffer_offset_alignment.max(1) as usize;
        let raw_face_size = core::mem::size_of::<PointShadowFaceUniforms>();
        let face_stride = raw_face_size.div_ceil(min_align) * min_align;
        let total_face_slots = MAX_SHADOWED_POINT_LIGHTS * POINT_SHADOW_FACES;
        let face_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Point Shadow Face Uniform Buffer"),
            size: (total_face_slots * face_stride) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let face_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Point Shadow Face Bind Group"),
            layout: face_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &face_uniform_buffer,
                    offset: 0,
                    size: core::num::NonZeroU64::new(raw_face_size as u64),
                }),
            }],
        });

        Self {
            _atlas_texture: atlas_texture,
            depth_view,
            comparison_sampler,
            uniform_buffer,
            face_uniform_buffer,
            face_stride,
            face_bind_group,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UploadedLightKey {
    origin_bits: [u32; 3],
    z_near_bits: u32,
    z_far_bits: u32,
}

impl UploadedLightKey {
    fn from_selected(entry: &SelectedPointShadow) -> Self {
        Self {
            origin_bits: entry.origin.map(f32::to_bits),
            z_near_bits: entry.z_near.to_bits(),
            z_far_bits: entry.z_far.to_bits(),
        }
    }
}

#[derive(Default)]
struct FaceUniformCache {
    staging: Vec<u8>,
    last_count: usize,
    last_keys: [Option<UploadedLightKey>; MAX_SHADOWED_POINT_LIGHTS],
    uploaded_once: bool,
}

impl FaceUniformCache {
    fn matches(&self, selected: &[SelectedPointShadow], count: usize) -> bool {
        if !self.uploaded_once || self.last_count != count {
            return false;
        }
        selected
            .iter()
            .take(count)
            .enumerate()
            .all(|(slot, entry)| {
                self.last_keys[slot] == Some(UploadedLightKey::from_selected(entry))
            })
    }

    fn fill_if_dirty(
        &mut self,
        selected: &[SelectedPointShadow],
        count: usize,
        face_stride: usize,
    ) -> Option<usize> {
        if self.matches(selected, count) {
            return None;
        }
        let total_bytes = count * POINT_SHADOW_FACES * face_stride;
        if self.staging.len() < total_bytes {
            self.staging.resize(total_bytes, 0);
        }
        for (slot, entry) in selected.iter().take(count).enumerate() {
            self.last_keys[slot] = Some(UploadedLightKey::from_selected(entry));
            for face in 0..POINT_SHADOW_FACES {
                let face_u = PointShadowFaceUniforms {
                    light_view_proj: face_view_proj(entry.origin, face, entry.z_near, entry.z_far),
                    light_origin_radius: [
                        entry.origin[0],
                        entry.origin[1],
                        entry.origin[2],
                        entry.z_far,
                    ],
                    params: [entry.z_near, POINT_SHADOW_ALPHA_CUTOFF, entry.z_near, 0.0],
                };
                let dst = (slot * POINT_SHADOW_FACES + face) * face_stride;
                let src = bytemuck::bytes_of(&face_u);
                self.staging[dst..dst + src.len()].copy_from_slice(src);
            }
        }
        self.last_keys[count..].fill(None);
        self.last_count = count;
        self.uploaded_once = true;
        Some(total_bytes)
    }
}

#[derive(Default)]
struct RenderScratch {
    single_runs: Vec<((bool, u32), core::ops::Range<u32>)>,
    multi_runs: Vec<(wgpu::BindGroup, core::ops::Range<u32>)>,
    slot_models: Vec<usize>,
}

pub struct PointLightShadowAtlas {
    pipelines: Arc<OnceLock<PointShadowPipelines>>,
    storage: OnceLock<PointShadowAtlasStorage>,
    last_uniforms: Mutex<[u8; core::mem::size_of::<PointLightShadowUniforms>()]>,
    face_cache: Mutex<FaceUniformCache>,
    render_scratch: Mutex<RenderScratch>,
}

impl PointLightShadowAtlas {
    pub const DEPTH_SINGLE_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/billboard_atlas_single.wgsl"),
        include_str!("../shaders/point_shadow_depth.wgsl"),
    );

    pub const DEPTH_MULTI_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/billboard_atlas_multi.wgsl"),
        include_str!("../shaders/point_shadow_depth.wgsl"),
    );

    pub fn new(device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        let atlas = Self::new_lazy(None);
        atlas.ensure_allocated(device);
        atlas
    }

    pub fn sharing_pipelines(
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        pipelines: &PointShadowPipelines,
    ) -> Self {
        let shared = Arc::new(OnceLock::new());
        let _ = shared.set(pipelines.clone());
        let atlas = Self::new_lazy(Some(shared));
        atlas.ensure_allocated(device);
        atlas
    }

    pub fn new_lazy(shared_pipelines: Option<Arc<OnceLock<PointShadowPipelines>>>) -> Self {
        Self {
            pipelines: shared_pipelines.unwrap_or_else(|| Arc::new(OnceLock::new())),
            storage: OnceLock::new(),
            last_uniforms: Mutex::new(bytemuck::cast(PointLightShadowUniforms::disabled())),
            face_cache: Mutex::new(FaceUniformCache::default()),
            render_scratch: Mutex::new(RenderScratch::default()),
        }
    }

    pub fn is_allocated(&self) -> bool {
        self.storage.get().is_some()
    }

    pub fn shared_pipelines(&self) -> Arc<OnceLock<PointShadowPipelines>> {
        Arc::clone(&self.pipelines)
    }

    pub fn ensure_allocated(&self, device: &wgpu::Device) -> bool {
        let mut newly_allocated = false;
        self.storage.get_or_init(|| {
            newly_allocated = true;
            let pipelines = self
                .pipelines
                .get_or_init(|| PointShadowPipelines::new(device));
            PointShadowAtlasStorage::new(device, &pipelines.face_bind_group_layout)
        });
        newly_allocated
    }

    fn storage(&self) -> &PointShadowAtlasStorage {
        self.storage
            .get()
            .expect("PointLightShadowAtlas must be allocated before use")
    }

    fn pipelines(&self) -> &PointShadowPipelines {
        self.pipelines
            .get()
            .expect("PointLightShadowAtlas pipelines must be initialized before use")
    }

    pub fn uniform_buffer(&self) -> &wgpu::Buffer {
        &self.storage().uniform_buffer
    }

    pub fn depth_view(&self) -> &wgpu::TextureView {
        &self.storage().depth_view
    }

    pub fn comparison_sampler(&self) -> &wgpu::Sampler {
        &self.storage().comparison_sampler
    }

    pub fn face_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.pipelines().face_bind_group_layout
    }

    pub fn face_bind_group(&self) -> &wgpu::BindGroup {
        &self.storage().face_bind_group
    }

    pub fn face_uniform_offset(&self, slot: usize, face: usize) -> u32 {
        ((slot * POINT_SHADOW_FACES + face) * self.storage().face_stride) as u32
    }

    pub const fn face_viewport(slot: usize, face: usize) -> (u32, u32, u32, u32) {
        (
            face as u32 * POINT_SHADOW_FACE_SIZE,
            slot as u32 * POINT_SHADOW_FACE_SIZE,
            POINT_SHADOW_FACE_SIZE,
            POINT_SHADOW_FACE_SIZE,
        )
    }

    pub fn set_face_viewport(pass: &mut wgpu::RenderPass<'_>, slot: usize, face: usize) {
        let (x, y, w, h) = Self::face_viewport(slot, face);
        pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(x, y, w, h);
    }

    fn write_shadow_uniforms(&self, queue: &wgpu::Queue, uniforms: &PointLightShadowUniforms) {
        let Some(storage) = self.storage.get() else {
            return;
        };
        let bytes = bytemuck::bytes_of(uniforms);
        let mut last = self.last_uniforms.lock().unwrap_or_else(|e| e.into_inner());
        if *last == bytes {
            return;
        }
        last.copy_from_slice(bytes);
        queue.write_buffer(&storage.uniform_buffer, 0, bytes);
    }

    pub fn upload_disabled(&self, queue: &wgpu::Queue) {
        self.write_shadow_uniforms(queue, &PointLightShadowUniforms::disabled());
    }

    pub fn prepare_lights(&self, queue: &wgpu::Queue, selected: &SelectedPointShadows) {
        if selected.count == 0 {
            self.upload_disabled(queue);
            return;
        }
        let storage = self.storage();
        self.write_shadow_uniforms(queue, &selected.uniforms);

        let count = selected
            .count
            .min(MAX_SHADOWED_POINT_LIGHTS)
            .min(selected.selected.len());
        let mut cache = self.face_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(total_bytes) =
            cache.fill_if_dirty(&selected.selected, count, storage.face_stride)
        {
            queue.write_buffer(
                &storage.face_uniform_buffer,
                0,
                &cache.staging[..total_bytes],
            );
        }
    }

    pub fn draw_terrain_shadow_chunks<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
    ) {
        if terrain_mesh.num_indices == 0 {
            return;
        }
        let count = selected
            .len()
            .min(MAX_SHADOWED_POINT_LIGHTS)
            .min(selected.selected.len());
        if count == 0 {
            return;
        }
        let storage = self.storage();
        let chunks = terrain_mesh.shadow_chunks();
        if chunks.is_empty() {
            pass.set_index_buffer(
                terrain_mesh.index_buffer.slice(..),
                wgpu::IndexFormat::Uint32,
            );
            for slot in 0..count {
                for face in 0..POINT_SHADOW_FACES {
                    Self::set_face_viewport(pass, slot, face);
                    let offset = self.face_uniform_offset(slot, face);
                    pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                    pass.draw_indexed(0..terrain_mesh.num_indices, 0, 0..1);
                }
            }
            return;
        }
        pass.set_index_buffer(
            terrain_mesh.shadow_index_buffer().slice(..),
            wgpu::IndexFormat::Uint32,
        );
        for (slot, entry) in selected.selected.iter().take(count).enumerate() {
            for face in 0..POINT_SHADOW_FACES {
                let mut face_bound = false;
                let mut run: Option<core::ops::Range<u32>> = None;
                for chunk in chunks {
                    if chunk.index_count == 0
                        || !chunk.intersects_point_shadow_face(
                            entry.origin,
                            face,
                            entry.z_near,
                            entry.z_far,
                            POINT_SHADOW_TAN_HALF_X,
                        )
                    {
                        continue;
                    }
                    let start = chunk.index_start;
                    let end = start + chunk.index_count;
                    match run {
                        Some(ref mut prev) if prev.end == start => prev.end = end,
                        Some(prev) => {
                            if !face_bound {
                                Self::set_face_viewport(pass, slot, face);
                                let offset = self.face_uniform_offset(slot, face);
                                pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                                face_bound = true;
                            }
                            pass.draw_indexed(prev, 0, 0..1);
                            run = Some(start..end);
                        }
                        None => run = Some(start..end),
                    }
                }
                if let Some(prev) = run {
                    if !face_bound {
                        Self::set_face_viewport(pass, slot, face);
                        let offset = self.face_uniform_offset(slot, face);
                        pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                    }
                    pass.draw_indexed(prev, 0, 0..1);
                }
            }
        }
    }

    pub fn begin_atlas_pass<'a>(
        &'a self,
        encoder: &'a mut wgpu::CommandEncoder,
    ) -> wgpu::RenderPass<'a> {
        let storage = self.storage();
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Point Light Shadow Atlas Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &storage.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_myth2_tfl<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
        opaque_models: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        billboard_renderer: &'a BillboardRenderer,
        atlas: &'a TextureAtlas,
        team_atlas: Option<&'a TextureAtlas>,
        team_flag: u32,
        billboard_buf: &'a wgpu::Buffer,
        billboards: &[BillboardInstance],
        billboard_range: core::ops::Range<u32>,
    ) {
        self.render_myth2_tfl_with_bounds(
            device,
            queue,
            encoder,
            selected,
            terrain_mesh,
            opaque_models,
            None,
            billboard_renderer,
            atlas,
            team_atlas,
            team_flag,
            billboard_buf,
            billboards,
            billboard_range,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_myth2_tfl_with_bounds<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
        opaque_models: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_model_bounds: Option<&[([f32; 3], f32)]>,
        billboard_renderer: &'a BillboardRenderer,
        atlas: &'a TextureAtlas,
        team_atlas: Option<&'a TextureAtlas>,
        team_flag: u32,
        billboard_buf: &'a wgpu::Buffer,
        billboards: &[BillboardInstance],
        billboard_range: core::ops::Range<u32>,
    ) {
        self.render_myth2_tfl_with_terrain_vertices(
            device,
            queue,
            encoder,
            selected,
            terrain_mesh,
            None,
            opaque_models,
            opaque_model_bounds,
            billboard_renderer,
            atlas,
            team_atlas,
            team_flag,
            billboard_buf,
            billboards,
            billboard_range,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_myth2_tfl_with_terrain_vertices<'a>(
        &'a self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
        terrain_vertices: Option<&'a wgpu::Buffer>,
        opaque_models: &[(&'a wgpu::BindGroup, &'a ModelMesh)],
        opaque_model_bounds: Option<&[([f32; 3], f32)]>,
        billboard_renderer: &'a BillboardRenderer,
        atlas: &'a TextureAtlas,
        team_atlas: Option<&'a TextureAtlas>,
        team_flag: u32,
        billboard_buf: &'a wgpu::Buffer,
        billboards: &[BillboardInstance],
        billboard_range: core::ops::Range<u32>,
    ) {
        if selected.count == 0 {
            self.upload_disabled(queue);
            return;
        }
        if let Some(dev) = device {
            self.ensure_allocated(dev);
        }
        let storage = self.storage();
        let pipelines = self.pipelines();
        self.prepare_lights(queue, selected);
        let count = selected
            .count
            .min(MAX_SHADOWED_POINT_LIGHTS)
            .min(selected.selected.len());
        if count == 0 {
            return;
        }

        let is_caster =
            |b: &BillboardInstance| (b.flags & BILLBOARD_SHADOW_SKIP_MASK) == 0 && b.tint[3] >= 0.7;

        let clamped_end = billboard_range.end.min(billboards.len() as u32);
        let clamped_start = billboard_range.start.min(clamped_end);
        let clamped_range = clamped_start..clamped_end;

        let mut scratch = self
            .render_scratch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        scratch.single_runs.clear();
        scratch.multi_runs.clear();

        if !clamped_range.is_empty() {
            if team_atlas.is_none() && atlas.shard_count() <= 1 {
                if billboards[clamped_range.start as usize..clamped_range.end as usize]
                    .iter()
                    .any(is_caster)
                {
                    scratch.single_runs.push(((false, 0), clamped_range));
                }
            } else if let Some(dev) = device {
                for_each_multi_shard_chunk(
                    billboards,
                    clamped_range,
                    team_atlas.is_some(),
                    team_flag,
                    is_caster,
                    |keys, range| {
                        let bg =
                            billboard_renderer.multi_shard_bind_group(dev, atlas, team_atlas, keys);
                        scratch.multi_runs.push((bg, range));
                    },
                );
            } else {
                let has_team = team_atlas.is_some();
                let mut cur_key: Option<(bool, u32)> = None;
                let mut run_start = 0u32;
                let mut run_end = 0u32;
                for idx in clamped_range {
                    let inst = &billboards[idx as usize];
                    if !is_caster(inst) {
                        continue;
                    }
                    let key = (
                        has_team && (inst.flags & team_flag) != 0,
                        inst.atlas_shard(),
                    );
                    match cur_key {
                        Some(prev) if prev == key && idx == run_end => {
                            run_end = idx + 1;
                        }
                        Some(prev) => {
                            scratch.single_runs.push((prev, run_start..run_end));
                            cur_key = Some(key);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                        None => {
                            cur_key = Some(key);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                }
                if let Some(prev) = cur_key {
                    scratch.single_runs.push((prev, run_start..run_end));
                }
            }
        }

        let mut pass = self.begin_atlas_pass(encoder);

        if terrain_mesh.num_indices > 0 {
            let terrain_vb = terrain_vertices.unwrap_or(&terrain_mesh.vertex_buffer);
            pass.set_pipeline(&pipelines.terrain_pipeline);
            pass.set_vertex_buffer(0, terrain_vb.slice(..));
            self.draw_terrain_shadow_chunks(&mut pass, selected, terrain_mesh);
        }

        if !opaque_models.is_empty() {
            let bounds = opaque_model_bounds.filter(|b| b.len() == opaque_models.len());
            let mut pipeline_bound = false;
            for (slot, entry) in selected.selected.iter().take(count).enumerate() {
                scratch.slot_models.clear();
                for (idx, &(_, mesh)) in opaque_models.iter().enumerate() {
                    if mesh.num_indices == 0 {
                        continue;
                    }
                    if let Some(bounds) = bounds {
                        let (center, radius) = bounds[idx];
                        if !sphere_intersects_point_light(center, radius, entry.origin, entry.z_far)
                        {
                            continue;
                        }
                    }
                    scratch.slot_models.push(idx);
                }
                if scratch.slot_models.is_empty() {
                    continue;
                }
                for face in 0..POINT_SHADOW_FACES {
                    let mut face_bound = false;
                    for &idx in &scratch.slot_models {
                        if let Some(bounds) = bounds {
                            let (center, radius) = bounds[idx];
                            if !sphere_intersects_point_shadow_face(
                                center,
                                radius,
                                entry.origin,
                                face,
                                entry.z_near,
                                entry.z_far,
                            ) {
                                continue;
                            }
                        }
                        if !pipeline_bound {
                            pass.set_pipeline(&pipelines.model_pipeline);
                            pass.set_bind_group(1, &pipelines.empty_bind_group, &[]);
                            pipeline_bound = true;
                        }
                        if !face_bound {
                            Self::set_face_viewport(&mut pass, slot, face);
                            let offset = self.face_uniform_offset(slot, face);
                            pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                            face_bound = true;
                        }
                        let (model_bg, mesh) = opaque_models[idx];
                        pass.set_bind_group(2, model_bg, &[]);
                        pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                        pass.set_index_buffer(
                            mesh.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                        draw_opaque_model_ranges(&mut pass, mesh);
                    }
                }
            }
        }

        if !scratch.multi_runs.is_empty() {
            pass.set_pipeline(&pipelines.billboard_multi_pipeline);
            pass.set_vertex_buffer(0, billboard_buf.slice(..));
            for slot in 0..count {
                for face in 0..POINT_SHADOW_FACES {
                    Self::set_face_viewport(&mut pass, slot, face);
                    let offset = self.face_uniform_offset(slot, face);
                    pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                    for (tex_bg, range) in &scratch.multi_runs {
                        pass.set_bind_group(1, tex_bg, &[]);
                        pass.draw(0..6, range.clone());
                    }
                }
            }
        } else if !scratch.single_runs.is_empty() {
            let bg_for = |(is_team, shard): (bool, u32)| match (is_team, team_atlas) {
                (true, Some(t)) => t.shard_bind_group(shard),
                _ => atlas.shard_bind_group(shard),
            };
            pass.set_pipeline(&pipelines.billboard_single_pipeline);
            pass.set_vertex_buffer(0, billboard_buf.slice(..));
            for slot in 0..count {
                for face in 0..POINT_SHADOW_FACES {
                    Self::set_face_viewport(&mut pass, slot, face);
                    let offset = self.face_uniform_offset(slot, face);
                    pass.set_bind_group(0, &storage.face_bind_group, &[offset]);
                    for &(key, ref range) in &scratch.single_runs {
                        pass.set_bind_group(1, bg_for(key), &[]);
                        pass.draw(0..6, range.clone());
                    }
                }
            }
        }

        drop(pass);
        scratch.multi_runs.clear();
    }
}

pub(crate) fn draw_opaque_model_ranges(pass: &mut wgpu::RenderPass<'_>, mesh: &ModelMesh) {
    if mesh.submeshes.is_empty() {
        pass.draw_indexed(0..mesh.num_indices, 0, 0..1);
        return;
    }
    let mut run: Option<core::ops::Range<u32>> = None;
    for sub in &mesh.submeshes {
        if sub.index_count == 0
            || sub.translucent
            || sub.category2
            || (sub.bitmap_index.is_none()
                && sub.texture_bind_group.is_none()
                && mesh.texture_bind_group.is_none())
        {
            continue;
        }
        let start = sub.index_offset;
        let end = start + sub.index_count;
        match run {
            Some(ref mut prev) if prev.end == start => prev.end = end,
            Some(prev) => {
                pass.draw_indexed(prev, 0, 0..1);
                run = Some(start..end);
            }
            None => run = Some(start..end),
        }
    }
    if let Some(prev) = run {
        pass.draw_indexed(prev, 0, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mul_mat4_vec4(m: [[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
        [
            m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2] + m[3][0] * v[3],
            m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2] + m[3][1] * v[3],
            m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2] + m[3][2] * v[3],
            m[0][3] * v[0] + m[1][3] * v[1] + m[2][3] * v[2] + m[3][3] * v[3],
        ]
    }

    fn wgsl_face_project(
        origin: [f32; 3],
        world_pos: [f32; 3],
        z_near: f32,
        z_far: f32,
    ) -> (usize, f32, f32, f32) {
        let d = [
            world_pos[0] - origin[0],
            world_pos[1] - origin[1],
            world_pos[2] - origin[2],
        ];
        let (face, forward_z, local_x) = if d[0].abs() >= d[2].abs() {
            if d[0] >= 0.0 {
                (0usize, d[0], d[2])
            } else {
                (1usize, -d[0], -d[2])
            }
        } else if d[2] >= 0.0 {
            (2usize, d[2], -d[0])
        } else {
            (3usize, -d[2], d[0])
        };
        let ndc_x = local_x / (forward_z * POINT_SHADOW_TAN_HALF_X);
        let ndc_y = d[1] / (forward_z * POINT_SHADOW_TAN_HALF_Y);
        let ndc_z = (z_far / (z_far - z_near)) * (1.0 - z_near / forward_z);
        (face, ndc_x, ndc_y, ndc_z)
    }

    fn validate_wgsl(name: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name} WGSL parse failed: {}", e.emit_to_string(src)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WGSL validation failed: {e:?}"));
    }

    #[test]
    fn uniform_struct_sizes_and_alignment() {
        assert_eq!(core::mem::size_of::<PointShadowLight>(), 32);
        assert_eq!(core::mem::size_of::<PointLightShadowUniforms>(), 480);
        assert_eq!(core::mem::size_of::<PointLightShadowUniforms>() % 16, 0);
        assert_eq!(core::mem::size_of::<PointShadowFaceUniforms>(), 96);
        assert_eq!(core::mem::size_of::<PointShadowFaceUniforms>() % 16, 0);
        assert_eq!(BILLBOARD_SHADOW_SKIP_MASK, 0x002c_d4e6);

        let scene_module = naga::front::wgsl::parse_str(crate::SCENE_UNIFORMS_WGSL).unwrap();
        let find_size = |m: &naga::Module, name: &str| {
            m.types
                .iter()
                .find(|(_, t)| t.name.as_deref() == Some(name))
                .map(|(_, t)| t.inner.size(m.to_ctx()) as usize)
                .unwrap_or_else(|| panic!("missing struct {name}"))
        };
        assert_eq!(
            find_size(&scene_module, "PointShadowLight"),
            core::mem::size_of::<PointShadowLight>()
        );
        assert_eq!(
            find_size(&scene_module, "PointLightShadowUniforms"),
            core::mem::size_of::<PointLightShadowUniforms>()
        );

        let depth_module =
            naga::front::wgsl::parse_str(PointLightShadowAtlas::DEPTH_SINGLE_SHADER_SRC).unwrap();
        assert_eq!(
            find_size(&depth_module, "PointShadowFaceUniforms"),
            core::mem::size_of::<PointShadowFaceUniforms>()
        );
    }

    #[test]
    fn cpu_face_view_proj_matches_wgsl_across_all_faces_and_boundaries() {
        let origin = [12.5, 2.25, -7.75];
        let z_near = POINT_SHADOW_Z_NEAR;
        let z_far = 14.0;

        let samples: &[[f32; 3]] = &[
            [origin[0] + 3.0, origin[1], origin[2]],
            [origin[0] + 4.5, origin[1] + 2.1, origin[2] + 3.8],
            [origin[0] + 2.0, origin[1] - 1.4, origin[2] - 1.9],
            [origin[0] - 5.0, origin[1] + 0.7, origin[2] + 4.1],
            [origin[0] - 1.2, origin[1] - 0.8, origin[2] - 1.1],
            [origin[0] + 2.2, origin[1] + 1.5, origin[2] + 6.0],
            [origin[0] - 3.9, origin[1] - 0.9, origin[2] + 4.2],
            [origin[0] + 1.8, origin[1] + 0.4, origin[2] - 3.5],
            [origin[0] - 2.6, origin[1] - 1.2, origin[2] - 4.0],
            [origin[0] + 4.0, origin[1] + 0.5, origin[2] + 4.0],
            [origin[0] + 4.0, origin[1] - 0.5, origin[2] - 4.0],
            [origin[0] - 4.0, origin[1] + 0.5, origin[2] + 4.0],
            [origin[0] - 4.0, origin[1] - 0.5, origin[2] - 4.0],
            [origin[0] + z_near, origin[1], origin[2]],
            [origin[0] + z_far, origin[1], origin[2]],
        ];

        for &p in samples {
            let (face, w_x, w_y, w_z) = wgsl_face_project(origin, p, z_near, z_far);
            let m = face_view_proj(origin, face, z_near, z_far);
            let clip = mul_mat4_vec4(m, [p[0], p[1], p[2], 1.0]);
            assert!(clip[3] > 0.0, "clip.w must be positive for {p:?}");
            let cpu_x = clip[0] / clip[3];
            let cpu_y = clip[1] / clip[3];
            let cpu_z = clip[2] / clip[3];
            assert!(
                (cpu_x - w_x).abs() < 1e-5,
                "face {face} ndc_x mismatch for {p:?}: cpu={cpu_x} wgsl={w_x}"
            );
            assert!(
                (cpu_y - w_y).abs() < 1e-5,
                "face {face} ndc_y mismatch for {p:?}: cpu={cpu_y} wgsl={w_y}"
            );
            assert!(
                (cpu_z - w_z).abs() < 1e-5,
                "face {face} ndc_z mismatch for {p:?}: cpu={cpu_z} wgsl={w_z}"
            );
            assert!(
                cpu_x.abs() < 1.0,
                "guard-banded face {face} keeps 45-deg corners inside [-1, 1]: {cpu_x}"
            );
        }

        let dirs = [
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
        ];
        for (face, dir) in dirs.iter().enumerate() {
            let m = face_view_proj(origin, face, z_near, z_far);
            let p_near = [
                origin[0] + dir[0] * z_near,
                origin[1],
                origin[2] + dir[2] * z_near,
            ];
            let p_far = [
                origin[0] + dir[0] * z_far,
                origin[1],
                origin[2] + dir[2] * z_far,
            ];
            let c_near = mul_mat4_vec4(m, [p_near[0], p_near[1], p_near[2], 1.0]);
            let c_far = mul_mat4_vec4(m, [p_far[0], p_far[1], p_far[2], 1.0]);
            assert!((c_near[2] / c_near[3]).abs() < 1e-5);
            assert!((c_far[2] / c_far[3] - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn select_shadowed_lights_ranks_dedups_lifts_and_maps_64_indices() {
        let target = [10.0, 0.0, 10.0];
        let mut lights = vec![PointLight::default(); 60];
        lights[0] = PointLight {
            pos: [10.0, 0.1, 10.0, 8.0],
            color: [1.0, 0.5, 0.1, 1.5],
        };
        lights[1] = PointLight {
            pos: [10.2, 0.2, 10.15, 9.5],
            color: [1.0, 0.4, 0.1, 0.8],
        };
        lights[55] = PointLight {
            pos: [12.0, 2.0, 10.0, 10.0],
            color: [1.0, 0.7, 0.3, 3.0],
        };
        lights[5] = PointLight {
            pos: [50.0, 1.0, 50.0, 6.0],
            color: [1.0, 0.5, 0.2, 0.5],
        };
        lights[6] = PointLight {
            pos: [10.0, 1.0, 10.0, 8.0],
            color: [1.0, 0.5, 0.2, 0.0],
        };
        for i in 0..5 {
            lights[10 + i] = PointLight {
                pos: [14.0 + i as f32 * 2.0, 1.5, 10.0, 7.0],
                color: [1.0, 0.6, 0.2, 1.0],
            };
        }

        let res = select_shadowed_lights(&lights, target, MAX_SHADOWED_POINT_LIGHTS, |_, _| 0.0);
        assert_eq!(res.count, MAX_SHADOWED_POINT_LIGHTS);
        assert_eq!(res.uniforms.meta[0], MAX_SHADOWED_POINT_LIGHTS as u32);
        assert_eq!(res.selected[0].light_index, 55);
        assert_eq!(res.selected[0].origin, [12.0, 2.0, 10.0]);
        assert_eq!(res.uniforms.slot_for_light(55), Some(0));

        assert_eq!(res.selected[1].light_index, 0);
        assert!((res.selected[1].origin[1] - POINT_SHADOW_GROUND_LIFT).abs() < 1e-6);
        assert_eq!(res.uniforms.slot_for_light(0), Some(1));

        assert_eq!(res.uniforms.slot_for_light(1), Some(1));
        assert!((res.selected[1].z_far - 9.5).abs() < 1e-6);
        assert!((res.uniforms.lights[1].far_bias_strength[0] - 9.5).abs() < 1e-6);

        assert_eq!(res.uniforms.slot_for_light(6), None);
        assert_eq!(res.uniforms.slot_for_light(5), None);
    }

    #[test]
    fn all_mandrake_render_shaders_validate_with_point_shadows() {
        validate_wgsl("terrain", crate::TerrainRenderer::TERRAIN_SHADER_SRC);
        validate_wgsl("occluder", crate::TerrainRenderer::OCCLUDER_SHADER_SRC);
        validate_wgsl("model", crate::ModelRenderer::MODEL_SHADER_SRC);
        validate_wgsl(
            "billboard_single",
            crate::BillboardRenderer::BILLBOARD_SHADER_SRC,
        );
        validate_wgsl(
            "billboard_multi",
            crate::BillboardRenderer::BILLBOARD_MULTI_SHADER_SRC,
        );
        validate_wgsl("reflection_edge", crate::ReflectionEdge::SHADER_SRC);
        validate_wgsl("water", crate::water::WaterShading::SHADER_SRC);
        validate_wgsl(
            "water_billboard",
            concat!(
                include_str!("../shaders/scene_uniforms.wgsl"),
                include_str!("../shaders/filter_helpers.wgsl"),
                include_str!("../shaders/billboard_atlas_single.wgsl"),
                include_str!("../shaders/billboard.wgsl"),
                include_str!("../shaders/reflection_edge_fade.wgsl"),
                include_str!("../shaders/fog.wgsl"),
                include_str!("../shaders/water_billboard.wgsl"),
            ),
        );
        validate_wgsl(
            "fire_sprite",
            crate::fire::FireShading::FIRE_SPRITE_SHADER_SRC,
        );
        validate_wgsl(
            "fire_sprite_multi",
            crate::fire::FireShading::FIRE_SPRITE_MULTI_SHADER_SRC,
        );
        validate_wgsl(
            "fire_embers",
            crate::fire::FireShading::FIRE_EMBERS_SHADER_SRC,
        );
        validate_wgsl(
            "fire_distort",
            crate::fire::FireShading::FIRE_DISTORT_SHADER_SRC,
        );
        validate_wgsl(
            "point_shadow_depth_single",
            PointLightShadowAtlas::DEPTH_SINGLE_SHADER_SRC,
        );
        validate_wgsl(
            "point_shadow_depth_multi",
            PointLightShadowAtlas::DEPTH_MULTI_SHADER_SRC,
        );

        for (name, src) in [
            (
                "point_shadow_depth_single",
                PointLightShadowAtlas::DEPTH_SINGLE_SHADER_SRC,
            ),
            (
                "point_shadow_depth_multi",
                PointLightShadowAtlas::DEPTH_MULTI_SHADER_SRC,
            ),
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap();
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WebGL2 validation failed: {e:?}"));
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                ..Default::default()
            };
            for ep in &module.entry_points {
                let mut out = String::new();
                let pipe = naga::back::glsl::PipelineOptions {
                    shader_stage: ep.stage,
                    entry_point: ep.name.clone(),
                    multiview: None,
                };
                let mut writer = naga::back::glsl::Writer::new(
                    &mut out,
                    &module,
                    &info,
                    &options,
                    &pipe,
                    naga::proc::BoundsCheckPolicies::default(),
                )
                .unwrap_or_else(|e| panic!("{name}::{}: {e:?}", ep.name));
                writer
                    .write()
                    .unwrap_or_else(|e| panic!("{name}::{}: {e:?}", ep.name));
            }
        }
    }

    #[test]
    fn sphere_culling_checks_light_radius_and_face_frustums() {
        assert!(
            ((1.0 + POINT_SHADOW_TAN_HALF_X * POINT_SHADOW_TAN_HALF_X).sqrt()
                - POINT_SHADOW_HYPOT_TAN_X)
                .abs()
                < 1e-6
        );
        assert!(
            ((1.0 + POINT_SHADOW_TAN_HALF_Y * POINT_SHADOW_TAN_HALF_Y).sqrt()
                - POINT_SHADOW_HYPOT_TAN_Y)
                .abs()
                < 1e-6
        );

        let origin = [10.0, 2.0, -5.0];
        let z_near = POINT_SHADOW_Z_NEAR;
        let z_far = 12.0;

        assert!(sphere_intersects_point_light(
            [15.0, 2.0, -5.0],
            1.0,
            origin,
            z_far
        ));
        assert!(sphere_intersects_point_light(
            [23.5, 2.0, -5.0],
            2.0,
            origin,
            z_far
        ));
        assert!(!sphere_intersects_point_light(
            [25.0, 2.0, -5.0],
            2.0,
            origin,
            z_far
        ));

        let px_model = [16.0, 2.0, -5.0];
        assert!(sphere_intersects_point_shadow_face(
            px_model, 1.0, origin, 0, z_near, z_far
        ));
        assert!(!sphere_intersects_point_shadow_face(
            px_model, 1.0, origin, 1, z_near, z_far
        ));
        assert!(!sphere_intersects_point_shadow_face(
            px_model, 1.0, origin, 2, z_near, z_far
        ));
        assert!(!sphere_intersects_point_shadow_face(
            px_model, 1.0, origin, 3, z_near, z_far
        ));

        let corner_model = [15.0, 2.0, 0.0];
        assert!(sphere_intersects_point_shadow_face(
            corner_model,
            0.5,
            origin,
            0,
            z_near,
            z_far
        ));
        assert!(sphere_intersects_point_shadow_face(
            corner_model,
            0.5,
            origin,
            2,
            z_near,
            z_far
        ));
        assert!(!sphere_intersects_point_shadow_face(
            corner_model,
            0.5,
            origin,
            1,
            z_near,
            z_far
        ));
        assert!(!sphere_intersects_point_shadow_face(
            corner_model,
            0.5,
            origin,
            3,
            z_near,
            z_far
        ));
    }

    #[test]
    fn face_uniform_cache_skips_redundant_writes_and_reuses_staging() {
        let mut cache = FaceUniformCache::default();
        let stride = 256usize;
        let mut lights = vec![
            SelectedPointShadow {
                slot: 0,
                light_index: 0,
                origin: [1.0, 2.0, 3.0],
                z_near: POINT_SHADOW_Z_NEAR,
                z_far: 10.0,
                radius: 10.0,
            },
            SelectedPointShadow {
                slot: 1,
                light_index: 1,
                origin: [-4.0, 1.5, 6.0],
                z_near: POINT_SHADOW_Z_NEAR,
                z_far: 8.0,
                radius: 8.0,
            },
        ];

        assert_eq!(
            cache.fill_if_dirty(&lights, lights.len(), stride),
            Some(2 * POINT_SHADOW_FACES * stride)
        );
        let cap_after_first = cache.staging.capacity();
        assert_eq!(cache.fill_if_dirty(&lights, lights.len(), stride), None);

        lights[1].origin[0] = -4.25;
        assert_eq!(
            cache.fill_if_dirty(&lights, lights.len(), stride),
            Some(2 * POINT_SHADOW_FACES * stride)
        );
        assert_eq!(cache.staging.capacity(), cap_after_first);
        assert_eq!(cache.fill_if_dirty(&lights, lights.len(), stride), None);

        lights[0].z_far = 11.0;
        assert!(cache.fill_if_dirty(&lights, lights.len(), stride).is_some());
        assert_eq!(cache.fill_if_dirty(&lights, lights.len(), stride), None);

        assert_eq!(
            cache.fill_if_dirty(&lights, 1, stride),
            Some(POINT_SHADOW_FACES * stride)
        );
        assert_eq!(cache.fill_if_dirty(&lights, 1, stride), None);
    }

    #[test]
    fn gpu_chunked_terrain_and_culled_models_match_unculled_shadows() {
        fn block_on<F: core::future::Future>(f: F) -> F::Output {
            let mut f = core::pin::pin!(f);
            let waker = core::task::Waker::noop();
            let mut cx = core::task::Context::from_waker(waker);
            loop {
                match f.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(v) => return v,
                    core::task::Poll::Pending => std::thread::yield_now(),
                }
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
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
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let size = (128u32, 128u32);
        let config = crate::RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let mut terrain_renderer = crate::TerrainRenderer::new(&device, &queue, &config);
        let mut billboard_renderer = crate::BillboardRenderer::new(&device, &queue, &config);
        let model_renderer = crate::ModelRenderer::new(&device, &queue, &config);
        let atlas = PointLightShadowAtlas::new(&device, &queue);
        terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

        let terrain_mesh = TerrainMesh::create_grid(&device, 48, 48, 1.0, |c, r| {
            let x = c as f32 - 24.0;
            let z = r as f32 - 24.0;
            if (x - 3.0).abs() <= 0.75 && z.abs() <= 2.5 {
                3.5
            } else {
                0.0
            }
        });
        assert!(terrain_mesh.shadow_chunks().len() >= 9);

        let wall_verts = [
            ModelVertex::new([0.0, 0.0, -1.5], [1.0, 0.0, 0.0], [0.0, 1.0]),
            ModelVertex::new([0.0, 0.0, 1.5], [1.0, 0.0, 0.0], [1.0, 1.0]),
            ModelVertex::new([0.0, 3.0, 1.5], [1.0, 0.0, 0.0], [1.0, 0.0]),
            ModelVertex::new([0.0, 3.0, -1.5], [1.0, 0.0, 0.0], [0.0, 0.0]),
        ];
        let wall_mesh = ModelMesh::from_raw(&device, "wall", &wall_verts, &[0, 1, 2, 0, 2, 3]);
        let mut near_mat = crate::ModelUniforms::default().model_matrix;
        near_mat[3] = [-2.5, 0.0, 0.0, 1.0];
        let (_near_buf, near_bg) =
            model_renderer.create_model_bind_group(&device, &near_mat, &[1.0, 1.0, 1.0, 1.0]);
        let mut far_mat = crate::ModelUniforms::default().model_matrix;
        far_mat[3] = [-22.0, 0.0, -22.0, 1.0];
        let (_far_buf, far_bg) =
            model_renderer.create_model_bind_group(&device, &far_mat, &[1.0, 1.0, 1.0, 1.0]);

        let opaque_models = [(&near_bg, &wall_mesh), (&far_bg, &wall_mesh)];
        let model_bounds = [
            wall_mesh.world_bounding_sphere(&near_mat),
            wall_mesh.world_bounding_sphere(&far_mat),
        ];

        let solid_img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
        let sprite_atlas = crate::create_atlas_from_images(
            &device,
            &queue,
            &billboard_renderer.texture_bind_group_layout,
            &[solid_img],
        );
        let billboard_buf = billboard_renderer.upload_instances(&device, &queue, &[]);

        let view = mandrake_view::camera::Mat4::look_at_rh(
            [0.0, 22.0, 0.001],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        );
        let proj =
            mandrake_view::camera::Mat4::perspective_rh_zo(55.0f32.to_radians(), 1.0, 0.5, 100.0);
        let vp = proj.mul_mat4(&view);

        let lights = [PointLight {
            pos: [0.0, 1.2, 0.0, 10.0],
            color: [1.0, 0.9, 0.75, 4.0],
        }];
        let selected = select_shadowed_lights(
            &lights,
            [0.0, 0.0, 0.0],
            MAX_SHADOWED_POINT_LIGHTS,
            |_, _| 0.0,
        );
        assert!(!sphere_intersects_point_light(
            model_bounds[1].0,
            model_bounds[1].1,
            selected.selected[0].origin,
            selected.selected[0].z_far,
        ));

        let uniforms = crate::SceneUniforms {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: [0.0, 22.0, 0.001, 1.0],
            ..Default::default()
        }
        .with_lighting([0.08, 0.08, 0.08], true, &lights);
        terrain_renderer.update_uniforms(&queue, &uniforms);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Point Shadow Culling Parity Depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let render_with = |bounds: Option<&[([f32; 3], f32)]>| -> Vec<u8> {
            let target =
                crate::interface_scale::OffscreenTarget::new(&device, config.target_format, size);
            let mut encoder = device.create_command_encoder(&Default::default());
            atlas.render_myth2_tfl_with_bounds(
                Some(&device),
                &queue,
                &mut encoder,
                &selected,
                &terrain_mesh,
                &opaque_models,
                bounds,
                &billboard_renderer,
                &sprite_atlas,
                None,
                0,
                &billboard_buf,
                &[],
                0..0,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Terrain Parity Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        depth_slice: None,
                        view: &target.view,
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
                terrain_renderer.render_terrain(&mut pass, &terrain_mesh, None);
            }
            queue.submit(Some(encoder.finish()));
            target.read(&device, &queue)
        };

        let unculled = render_with(None);
        let culled = render_with(Some(&model_bounds));
        assert_eq!(culled, unculled);

        let sample_luma = |rgba: &[u8], pos: [f32; 3]| -> f32 {
            let ndc = vp.transform_point3(pos);
            let px = ((ndc[0] * 0.5 + 0.5) * size.0 as f32).clamp(0.0, (size.0 - 1) as f32) as u32;
            let py = ((0.5 - ndc[1] * 0.5) * size.1 as f32).clamp(0.0, (size.1 - 1) as f32) as u32;
            let idx = ((py * size.0 + px) * 4) as usize;
            (f32::from(rgba[idx]) + f32::from(rgba[idx + 1]) + f32::from(rgba[idx + 2]))
                / (3.0 * 255.0)
        };
        let lit_open = sample_luma(&culled, [0.0, 0.0, 5.0]);
        let behind_ridge = sample_luma(&culled, [6.0, 0.0, 0.0]);
        let behind_wall = sample_luma(&culled, [-5.5, 0.0, 0.0]);
        assert!(lit_open > 0.2, "open floor should be lit: {lit_open}");
        assert!(
            behind_ridge < lit_open * 0.5,
            "terrain ridge should cast shadow: ridge={behind_ridge} lit={lit_open}"
        );
        assert!(
            behind_wall < lit_open * 0.5,
            "near model should cast shadow: wall={behind_wall} lit={lit_open}"
        );
    }

    #[test]
    fn magic_and_lightning_glow_billboards_skip_point_shadow_casting() {
        use mandrake_view::billboard::{BILLBOARD_FLAG_LIGHTNING_GLOW, BILLBOARD_FLAG_MAGIC_GLOW};
        assert_ne!(BILLBOARD_FLAG_MAGIC_GLOW & BILLBOARD_SHADOW_SKIP_MASK, 0);
        assert_ne!(
            BILLBOARD_FLAG_LIGHTNING_GLOW & BILLBOARD_SHADOW_SKIP_MASK,
            0
        );
    }

    #[test]
    fn select_shadowed_lights_includes_negative_lights_ranked_by_abs_intensity() {
        let target = [0.0, 0.0, 0.0];
        let lights = [
            PointLight {
                pos: [2.0, 1.5, 0.0, 10.0],
                color: [1.0, 0.6, 0.2, 1.0],
            },
            PointLight {
                pos: [2.0, 1.5, 5.0, 12.0],
                color: [1.0, 1.0, 1.0, -5.0],
            },
            PointLight {
                pos: [1.0, 1.5, 0.0, 12.0],
                color: [1.0, 1.0, 1.0, 0.0],
            },
            PointLight {
                pos: [1.0, 1.5, 2.0, 12.0],
                color: [1.0, 1.0, 1.0, f32::NEG_INFINITY],
            },
        ];
        let res = select_shadowed_lights(&lights, target, MAX_SHADOWED_POINT_LIGHTS, |_, _| 0.0);
        assert_eq!(res.count, 2);
        assert_eq!(
            res.selected[0].light_index, 1,
            "strong negative light must outrank weaker positive light"
        );
        assert_eq!(res.selected[1].light_index, 0);
        assert_eq!(res.uniforms.slot_for_light(1), Some(0));
        assert_eq!(res.uniforms.slot_for_light(0), Some(1));
        assert_eq!(res.uniforms.slot_for_light(2), None);
        assert_eq!(res.uniforms.slot_for_light(3), None);
    }
}
