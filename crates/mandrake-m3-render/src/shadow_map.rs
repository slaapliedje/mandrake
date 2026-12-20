use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};
use mandrake_render::mesh::TerrainMesh;
use mandrake_render::pipeline::RenderPipelineConfig;
use mandrake_render::vertex::{TerrainVertex, VertexLayout};
use mandrake_render::{FOG_WGSL, PointLight, SCENE_UNIFORMS_WGSL, scene_constants};
use mandrake_view::m3::M3GlobalLight;
use mandrake_view::model::ModelVertex;
use wgpu::util::DeviceExt;

use crate::model::{
    M3InstancedBatch, M3InstancedBundleCache, M3InstancedBundleSpec, M3ModelRenderer,
    M3ModelUniforms,
};

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3ShadowMapUniforms {
    pub light_view_proj: [[f32; 4]; 4],
    pub shadow_color: [f32; 4],
    pub shadow_params: [f32; 4],
    pub sun_dir: [f32; 4],
}

impl M3ShadowMapUniforms {
    pub const MAP_SIZE: u32 = 4096;
    pub const OCCLUDER_MAP_SIZE: u32 = 2048;
    pub const OCCLUDER_DEPTH_BIAS: f32 = 0.004;
    pub const MAX_SHADOW_SLOPE: f32 = 1.5;
    pub const SUN_SHADOW_PERTURB_WEIGHT: f32 = (64.4 * 15_000.0) / 65_535.0;

    pub fn normalized_sun_dir(light: &M3GlobalLight) -> [f32; 3] {
        let raw = light.sun_dir;
        let raw_len = (raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2]).sqrt();
        if raw_len > 1e-5 {
            [raw[0] / raw_len, raw[1] / raw_len, raw[2] / raw_len]
        } else {
            let def = [0.4f32, 0.8, 0.44];
            let dl = (def[0] * def[0] + def[1] * def[1] + def[2] * def[2]).sqrt();
            [def[0] / dl, def[1] / dl, def[2] / dl]
        }
    }

    pub fn clamped_shadow_slope(light_travel: [f32; 3]) -> [f32; 2] {
        // The original engine clamps each horizontal shadow-projection axis
        // proportionally to at most 1.5x object height so low-angle lights do not
        // cast overly elongated shadows while preserving azimuth direction.
        let dy = (-light_travel[1]).max(1e-4);
        let mut tx = light_travel[0] / dy;
        let mut tz = light_travel[2] / dy;
        let max_horiz = tx.abs().max(tz.abs());
        if max_horiz > Self::MAX_SHADOW_SLOPE {
            let scale = Self::MAX_SHADOW_SLOPE / max_horiz;
            tx *= scale;
            tz *= scale;
        }
        [tx, tz]
    }

    pub fn global_shadow_slope(light: &M3GlobalLight) -> [f32; 2] {
        let raw_sun = Self::normalized_sun_dir(light);
        Self::clamped_shadow_slope([-raw_sun[0], -raw_sun[1], -raw_sun[2]])
    }

    pub fn perturbed_shadow_slope(
        light: &M3GlobalLight,
        eval_pos: [f32; 3],
        local_lights: &[PointLight],
    ) -> [f32; 2] {
        let raw_sun = Self::normalized_sun_dir(light);
        let mut light_vec = [
            -raw_sun[0] * Self::SUN_SHADOW_PERTURB_WEIGHT,
            -raw_sun[1] * Self::SUN_SHADOW_PERTURB_WEIGHT,
            -raw_sun[2] * Self::SUN_SHADOW_PERTURB_WEIGHT,
        ];
        // Nearby local lights perturb each actor's projected shadow direction away from
        // the light in proportion to linear distance falloff and luminance per cell.
        for pl in local_lights {
            let radius = pl.pos[3];
            let intensity = pl.color[3];
            if radius <= 1e-4 || intensity <= 0.0 {
                continue;
            }
            let dx = eval_pos[0] - pl.pos[0];
            let dy = eval_pos[1] - pl.pos[1];
            let dz = eval_pos[2] - pl.pos[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq >= radius * radius {
                continue;
            }
            let dist = dist_sq.sqrt();
            let luma = 6.0 * pl.color[0] + 8.0 * pl.color[1] + 4.0 * pl.color[2];
            let weight = (radius - dist) * (luma * intensity / radius);
            if weight > 0.0 {
                light_vec[0] += dx * weight;
                light_vec[1] += dy * weight;
                light_vec[2] += dz * weight;
            }
        }
        Self::clamped_shadow_slope(light_vec)
    }

    pub fn shear_model_matrix_for_local_lights(
        model_matrix: [[f32; 4]; 4],
        eval_pos: [f32; 3],
        ground_y: f32,
        global_slope: [f32; 2],
        light: &M3GlobalLight,
        local_lights: &[PointLight],
    ) -> [[f32; 4]; 4] {
        if local_lights.is_empty() {
            return model_matrix;
        }
        let mut in_range = false;
        for pl in local_lights {
            let radius = pl.pos[3];
            if radius <= 1e-4 || pl.color[3] <= 0.0 {
                continue;
            }
            let dx = eval_pos[0] - pl.pos[0];
            let dy = eval_pos[1] - pl.pos[1];
            let dz = eval_pos[2] - pl.pos[2];
            if dx * dx + dy * dy + dz * dz < radius * radius {
                in_range = true;
                break;
            }
        }
        if !in_range {
            return model_matrix;
        }
        let target_slope = Self::perturbed_shadow_slope(light, eval_pos, local_lights);
        let shear_x = target_slope[0] - global_slope[0];
        let shear_z = target_slope[1] - global_slope[1];
        if shear_x.abs() < 1e-5 && shear_z.abs() < 1e-5 {
            return model_matrix;
        }
        // Horizontal shear around ground_y redirects an actor's projection inside the
        // single global shadow map while keeping its feet anchored and depth order positive.
        let mut out = model_matrix;
        for col in &mut out {
            let wy = col[1];
            col[0] += shear_x * wy;
            col[2] += shear_z * wy;
        }
        out[3][0] -= shear_x * ground_y;
        out[3][2] -= shear_z * ground_y;
        out
    }

    pub fn from_light_and_target(
        light: &M3GlobalLight,
        target: [f32; 3],
        half_extent: f32,
    ) -> Self {
        Self::from_light_and_target_with_size(light, target, half_extent, Self::MAP_SIZE)
    }

    pub fn from_light_and_target_with_size(
        light: &M3GlobalLight,
        target: [f32; 3],
        half_extent: f32,
        map_size: u32,
    ) -> Self {
        let raw_sun = Self::normalized_sun_dir(light);
        let [gx, gz] = Self::clamped_shadow_slope([-raw_sun[0], -raw_sun[1], -raw_sun[2]]);
        let sx = -gx;
        let sz = -gz;
        let inv_proj_len = 1.0 / (sx * sx + 1.0 + sz * sz).sqrt();
        let sun_dir = [sx * inv_proj_len, inv_proj_len, sz * inv_proj_len];
        let forward = [-sun_dir[0], -sun_dir[1], -sun_dir[2]];
        let up_ref = if sun_dir[1].abs() > 0.98 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let norm = |v: [f32; 3]| {
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if l > 1e-6 {
                [v[0] / l, v[1] / l, v[2] / l]
            } else {
                [1.0, 0.0, 0.0]
            }
        };
        let right = norm(cross(forward, up_ref));
        let up = cross(right, forward);

        let map_size = map_size.max(256) as f32;
        let extent = half_extent.clamp(6.0, 48.0);
        let texel = (2.0 * extent) / map_size;
        let rx = (dot(target, right) / texel).floor() * texel;
        let ry = (dot(target, up) / texel).floor() * texel;
        let rz = dot(target, forward);
        let center = [
            right[0] * rx + up[0] * ry + forward[0] * rz,
            right[1] * rx + up[1] * ry + forward[1] * rz,
            right[2] * rx + up[2] * ry + forward[2] * rz,
        ];

        let light_dist = 64.0f32;
        let z_near = 1.0f32;
        let z_far = 128.0f32;
        let eye = [
            center[0] + sun_dir[0] * light_dist,
            center[1] + sun_dir[1] * light_dist,
            center[2] + sun_dir[2] * light_dist,
        ];
        let view = mandrake_view::camera::Mat4::look_at_rh(eye, center, up_ref);
        let inv_ext = 1.0 / extent;
        let inv_z = 1.0 / (z_far - z_near);
        let ortho = mandrake_view::camera::Mat4 {
            cols: [
                [inv_ext, 0.0, 0.0, 0.0],
                [0.0, inv_ext, 0.0, 0.0],
                [0.0, 0.0, -inv_z, 0.0],
                [0.0, 0.0, -z_near * inv_z, 1.0],
            ],
        };
        let light_view_proj = (ortho * view).to_cols_array_2d();
        // Per-channel multiplicative keep factor derived from the original engine's
        // display-space ambient-to-lit ratio, converted to linear attenuation <= 1.0
        // so shadows darken and merge with dark ground instead of lifting any channel.
        let keep_channel = |c: usize| {
            let amb = light.shadow_color[c] + light.ambient_color[c];
            let sun_c = light.sun_color[c] * raw_sun[1].max(0.25);
            let ratio = (amb / (amb + sun_c).max(1e-4)).clamp(0.0, 1.0);
            let srgb_keep = (0.28 + 0.72 * ratio).clamp(0.52, 1.0);
            srgb_keep.powf(2.2).clamp(0.24, 1.0)
        };
        let shadow_color = [keep_channel(0), keep_channel(1), keep_channel(2), 1.0];
        Self {
            light_view_proj,
            shadow_color,
            shadow_params: [1.0 / map_size, 0.00025, 0.88, Self::OCCLUDER_DEPTH_BIAS],
            sun_dir: [sun_dir[0], sun_dir[1], sun_dir[2], 0.0],
        }
    }
}

const MULTIPLICATIVE_SHADOW_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::Src,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M3StaticOccluderKey {
    pub light_view_proj_bits: [[u32; 4]; 4],
    pub terrain_height_epoch: u64,
    pub terrain_index_count: u32,
    pub static_manifest_epoch: u64,
}

impl M3StaticOccluderKey {
    pub fn new(
        light_view_proj: [[f32; 4]; 4],
        terrain_height_epoch: u64,
        terrain_index_count: u32,
        static_manifest_epoch: u64,
    ) -> Self {
        let mut light_view_proj_bits = [[0u32; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                let v = light_view_proj[c][r];
                // Normalize signed zero so bit equality matches floating-point equality.
                light_view_proj_bits[c][r] = if v == 0.0 { 0 } else { v.to_bits() };
            }
        }
        Self {
            light_view_proj_bits,
            terrain_height_epoch,
            terrain_index_count,
            static_manifest_epoch,
        }
    }
}

pub struct M3ShadowMapRenderer {
    terrain_caster_pipeline: wgpu::RenderPipeline,
    opaque_caster_pipeline: wgpu::RenderPipeline,
    alpha_caster_pipeline: wgpu::RenderPipeline,
    receiver_pipeline: wgpu::RenderPipeline,
    opaque_model_receiver_pipeline: wgpu::RenderPipeline,
    alpha_model_receiver_pipeline: wgpu::RenderPipeline,
    shadow_view: wgpu::TextureView,
    occluder_view: wgpu::TextureView,
    uniform_buffer: wgpu::Buffer,
    caster_bind_group: wgpu::BindGroup,
    receiver_bind_group: wgpu::BindGroup,
    target_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    map_size: u32,
    has_casters: AtomicBool,
    occluder_cleared: AtomicBool,
    last_uniforms: Mutex<Option<M3ShadowMapUniforms>>,
    cached_occluder_key: Mutex<Option<M3StaticOccluderKey>>,
    static_receiver_bundle: M3InstancedBundleCache,
    occluder_render_count: AtomicU64,
    occluder_skip_count: AtomicU64,
}

impl M3ShadowMapRenderer {
    pub const CASTER_SHADER_SRC: &'static str = include_str!("../shaders/m3_shadow_map.wgsl");

    pub fn receiver_shader_src() -> String {
        format!(
            "{}{}{}",
            SCENE_UNIFORMS_WGSL,
            include_str!("../shaders/m3_shadow_recv.wgsl"),
            FOG_WGSL
        )
    }

    pub fn new(
        device: &wgpu::Device,
        scene_bind_group_layout: &wgpu::BindGroupLayout,
        model_renderer: &M3ModelRenderer,
        config: &RenderPipelineConfig,
    ) -> Self {
        let map_size = M3ShadowMapUniforms::MAP_SIZE.min(device.limits().max_texture_dimension_2d);
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Directional Shadow Map"),
            size: wgpu::Extent3d {
                width: map_size,
                height: map_size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let occ_size = M3ShadowMapUniforms::OCCLUDER_MAP_SIZE.min(map_size);
        let occluder_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Static Shadow Occluder Map"),
            size: wgpu::Extent3d {
                width: occ_size,
                height: occ_size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let occluder_view = occluder_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let cmp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Shadow Comparison Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let default_u = M3ShadowMapUniforms::from_light_and_target_with_size(
            &M3GlobalLight::default(),
            [0.0; 3],
            16.0,
            map_size,
        );
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Shadow Map Uniform Buffer"),
            contents: bytemuck::bytes_of(&default_u),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let caster_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Shadow Caster Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let caster_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Shadow Caster Bind Group"),
            layout: &caster_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let receiver_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Shadow Receiver Bind Group Layout"),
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
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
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
        let receiver_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Shadow Receiver Bind Group"),
            layout: &receiver_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&cmp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&occluder_view),
                },
            ],
        });

        let caster_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Shadow Caster Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::CASTER_SHADER_SRC.into()),
        });
        let terrain_caster_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("M3 Shadow Terrain Caster Pipeline Layout"),
                bind_group_layouts: &[Some(&caster_bgl)],
                immediate_size: 0,
            });
        let opaque_caster_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Shadow Opaque Caster Pipeline Layout"),
            bind_group_layouts: &[Some(&caster_bgl)],
            immediate_size: 0,
        });
        let alpha_caster_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Shadow Alpha Caster Pipeline Layout"),
            bind_group_layouts: &[
                Some(&caster_bgl),
                Some(&model_renderer.texture_bind_group_layout),
            ],
            immediate_size: 0,
        });
        let model_vertex_buffers = [
            Some(ModelVertex::desc()),
            Some(M3ModelUniforms::instance_buffer_layout()),
        ];
        let caster_depth = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 1,
                slope_scale: 0.5,
                clamp: 0.0,
            },
        });
        let terrain_caster_depth = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.0,
                clamp: 0.0,
            },
        });
        let caster_primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        };
        let terrain_caster_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Shadow Terrain Caster Pipeline"),
                layout: Some(&terrain_caster_layout),
                vertex: wgpu::VertexState {
                    module: &caster_shader,
                    entry_point: Some("vs_terrain"),
                    buffers: &[Some(TerrainVertex::desc())],
                    compilation_options: Default::default(),
                },
                fragment: None,
                primitive: caster_primitive,
                depth_stencil: terrain_caster_depth,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let opaque_caster_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Shadow Opaque Caster Pipeline"),
                layout: Some(&opaque_caster_layout),
                vertex: wgpu::VertexState {
                    module: &caster_shader,
                    entry_point: Some("vs_opaque"),
                    buffers: &model_vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: None,
                primitive: caster_primitive,
                depth_stencil: caster_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let alpha_caster_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Shadow Alpha Caster Pipeline"),
                layout: Some(&alpha_caster_layout),
                vertex: wgpu::VertexState {
                    module: &caster_shader,
                    entry_point: Some("vs_main"),
                    buffers: &model_vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &caster_shader,
                    entry_point: Some("fs_main"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: caster_primitive,
                depth_stencil: caster_depth,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let receiver_shader_src = Self::receiver_shader_src();
        let receiver_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Shadow Receiver Shader"),
            source: wgpu::ShaderSource::Wgsl(receiver_shader_src.into()),
        });
        let receiver_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Shadow Receiver Pipeline Layout"),
            bind_group_layouts: &[Some(scene_bind_group_layout), Some(&receiver_bgl)],
            immediate_size: 0,
        });
        let opaque_model_receiver_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("M3 Shadow Opaque Model Receiver Pipeline Layout"),
                bind_group_layouts: &[Some(scene_bind_group_layout), Some(&receiver_bgl)],
                immediate_size: 0,
            });
        let alpha_model_receiver_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("M3 Shadow Alpha Model Receiver Pipeline Layout"),
                bind_group_layouts: &[
                    Some(scene_bind_group_layout),
                    Some(&receiver_bgl),
                    Some(&model_renderer.texture_bind_group_layout),
                ],
                immediate_size: 0,
            });
        let receiver_depth = config.depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: -2,
                slope_scale: -1.0,
                clamp: 0.0,
            },
        });
        let receiver_target = [Some(wgpu::ColorTargetState {
            format: config.target_format,
            blend: Some(MULTIPLICATIVE_SHADOW_BLEND),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let receiver_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Shadow Receiver Pipeline"),
            layout: Some(&receiver_layout),
            vertex: wgpu::VertexState {
                module: &receiver_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(TerrainVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &receiver_shader,
                entry_point: Some("fs_main"),
                targets: &receiver_target,
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: scene_constants(config.target_format),
                    ..Default::default()
                },
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: receiver_depth.clone(),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let model_receiver_primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        };
        let opaque_model_receiver_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Shadow Opaque Model Receiver Pipeline"),
                layout: Some(&opaque_model_receiver_layout),
                vertex: wgpu::VertexState {
                    module: &receiver_shader,
                    entry_point: Some("vs_model"),
                    buffers: &model_vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &receiver_shader,
                    entry_point: Some("fs_model_opaque"),
                    targets: &receiver_target,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: scene_constants(config.target_format),
                        ..Default::default()
                    },
                }),
                primitive: model_receiver_primitive,
                depth_stencil: receiver_depth.clone(),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let alpha_model_receiver_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Shadow Alpha Model Receiver Pipeline"),
                layout: Some(&alpha_model_receiver_layout),
                vertex: wgpu::VertexState {
                    module: &receiver_shader,
                    entry_point: Some("vs_model"),
                    buffers: &model_vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &receiver_shader,
                    entry_point: Some("fs_model_alpha"),
                    targets: &receiver_target,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: scene_constants(config.target_format),
                        ..Default::default()
                    },
                }),
                primitive: model_receiver_primitive,
                depth_stencil: receiver_depth,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        Self {
            terrain_caster_pipeline,
            opaque_caster_pipeline,
            alpha_caster_pipeline,
            receiver_pipeline,
            opaque_model_receiver_pipeline,
            alpha_model_receiver_pipeline,
            shadow_view,
            occluder_view,
            uniform_buffer,
            caster_bind_group,
            receiver_bind_group,
            target_format: config.target_format,
            depth_format: config.depth_format,
            map_size,
            has_casters: AtomicBool::new(false),
            occluder_cleared: AtomicBool::new(false),
            last_uniforms: Mutex::new(Some(default_u)),
            cached_occluder_key: Mutex::new(None),
            static_receiver_bundle: M3InstancedBundleCache::new(),
            occluder_render_count: AtomicU64::new(0),
            occluder_skip_count: AtomicU64::new(0),
        }
    }

    pub fn map_size(&self) -> u32 {
        self.map_size
    }

    pub fn compute_uniforms(
        &self,
        light: &M3GlobalLight,
        target: [f32; 3],
        half_extent: f32,
    ) -> M3ShadowMapUniforms {
        M3ShadowMapUniforms::from_light_and_target_with_size(
            light,
            target,
            half_extent,
            self.map_size,
        )
    }

    pub fn upload_uniforms(&self, queue: &wgpu::Queue, uniforms: &M3ShadowMapUniforms) {
        if let Ok(mut guard) = self.last_uniforms.lock() {
            if *guard == Some(*uniforms) {
                return;
            }
            *guard = Some(*uniforms);
        }
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
    }

    pub fn is_static_occluder_cached(&self, key: M3StaticOccluderKey) -> bool {
        self.occluder_cleared.load(Ordering::Relaxed)
            && self
                .cached_occluder_key
                .lock()
                .ok()
                .is_some_and(|g| *g == Some(key))
    }

    pub fn update(
        &self,
        queue: &wgpu::Queue,
        light: &M3GlobalLight,
        target: [f32; 3],
        half_extent: f32,
    ) {
        let u = self.compute_uniforms(light, target, half_extent);
        self.upload_uniforms(queue, &u);
    }

    pub fn occluder_render_count(&self) -> u64 {
        self.occluder_render_count.load(Ordering::Relaxed)
    }

    pub fn occluder_skip_count(&self) -> u64 {
        self.occluder_skip_count.load(Ordering::Relaxed)
    }

    pub fn invalidate_static_occluder_cache(&self) {
        if let Ok(mut guard) = self.cached_occluder_key.lock() {
            *guard = None;
        }
    }

    pub fn receiver_bundle_build_count(&self) -> u64 {
        self.static_receiver_bundle.build_count()
    }

    pub fn invalidate_receiver_bundle(&self) {
        self.static_receiver_bundle.invalidate();
    }

    pub fn has_cached_receiver_bundle(
        &self,
        scene_bind_group: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
    ) -> bool {
        self.static_receiver_bundle.has_cached(
            scene_bind_group,
            &self.receiver_bind_group,
            instance_buffer,
            batch_epoch,
        )
    }

    fn draw_caster_models<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        instance_buffer: &'a wgpu::Buffer,
        draws: &'a [M3InstancedBatch<'a>],
    ) {
        if draws.is_empty() {
            return;
        }
        pass.set_vertex_buffer(1, instance_buffer.slice(..));
        let mut current_alpha: Option<bool> = None;
        let mut last_tex: Option<&wgpu::BindGroup> = None;
        let mut last_vb: Option<(&wgpu::Buffer, u64)> = None;
        let mut last_ib: Option<&wgpu::Buffer> = None;
        for batch in draws {
            if batch.instances.is_empty() {
                continue;
            }
            if current_alpha != Some(batch.part.alpha_tested) {
                if batch.part.alpha_tested {
                    pass.set_pipeline(&self.alpha_caster_pipeline);
                } else {
                    pass.set_pipeline(&self.opaque_caster_pipeline);
                }
                current_alpha = Some(batch.part.alpha_tested);
                last_tex = None;
            }
            if batch.part.alpha_tested && last_tex != Some(&batch.part.texture_bind_group) {
                pass.set_bind_group(1, &batch.part.texture_bind_group, &[]);
                last_tex = Some(&batch.part.texture_bind_group);
            }
            if last_vb != Some((batch.vertex_buffer, batch.vertex_offset)) {
                pass.set_vertex_buffer(0, batch.vertex_buffer.slice(batch.vertex_offset..));
                last_vb = Some((batch.vertex_buffer, batch.vertex_offset));
            }
            if last_ib != Some(&batch.part.index_buffer) {
                pass.set_index_buffer(batch.part.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                last_ib = Some(&batch.part.index_buffer);
            }
            pass.draw_indexed(0..batch.part.index_count, 0, batch.instances.clone());
        }
    }

    fn encode_static_occluders<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        terrain_mesh: &'a TerrainMesh,
        terrain_vb: &'a wgpu::Buffer,
        instance_buffer: &'a wgpu::Buffer,
        static_draws: &'a [M3InstancedBatch<'a>],
    ) {
        self.occluder_cleared.store(true, Ordering::Relaxed);
        self.occluder_render_count.fetch_add(1, Ordering::Relaxed);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("M3 Static Shadow Occluder Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.occluder_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.caster_bind_group, &[]);
        if terrain_mesh.num_indices > 0 {
            pass.set_pipeline(&self.terrain_caster_pipeline);
            pass.set_vertex_buffer(0, terrain_vb.slice(..));
            pass.set_index_buffer(
                terrain_mesh.index_buffer.slice(..),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..terrain_mesh.num_indices, 0, 0..1);
        }
        self.draw_caster_models(&mut pass, instance_buffer, static_draws);
    }

    pub fn render_static_occluders<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        terrain_mesh: &'a TerrainMesh,
        terrain_vb: &'a wgpu::Buffer,
        instance_buffer: &'a wgpu::Buffer,
        static_draws: &'a [M3InstancedBatch<'a>],
    ) {
        self.invalidate_static_occluder_cache();
        self.encode_static_occluders(
            encoder,
            terrain_mesh,
            terrain_vb,
            instance_buffer,
            static_draws,
        );
    }

    pub fn render_static_occluders_cached<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        key: M3StaticOccluderKey,
        terrain_mesh: &'a TerrainMesh,
        terrain_vb: &'a wgpu::Buffer,
        instance_buffer: &'a wgpu::Buffer,
        static_draws: &'a [M3InstancedBatch<'a>],
    ) -> bool {
        if let Ok(mut guard) = self.cached_occluder_key.lock() {
            if self.occluder_cleared.load(Ordering::Relaxed) && *guard == Some(key) {
                self.occluder_skip_count.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            *guard = Some(key);
        }
        self.encode_static_occluders(
            encoder,
            terrain_mesh,
            terrain_vb,
            instance_buffer,
            static_draws,
        );
        true
    }

    pub fn render_shadow_map<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        instance_buffer: &'a wgpu::Buffer,
        draws: &'a [M3InstancedBatch<'a>],
    ) {
        if draws.iter().all(|b| b.instances.is_empty()) {
            self.has_casters.store(false, Ordering::Relaxed);
            return;
        }
        self.has_casters.store(true, Ordering::Relaxed);
        if !self.occluder_cleared.swap(true, Ordering::Relaxed) {
            let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Static Shadow Occluder Clear Pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.occluder_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("M3 Shadow Map Pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadow_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.caster_bind_group, &[]);
        self.draw_caster_models(&mut pass, instance_buffer, draws);
    }

    pub fn draw_on_terrain<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        terrain_mesh: &'a TerrainMesh,
        vertex_buffer: &'a wgpu::Buffer,
    ) {
        if !self.has_casters.load(Ordering::Relaxed) || terrain_mesh.num_indices == 0 {
            return;
        }
        pass.set_pipeline(&self.receiver_pipeline);
        pass.set_bind_group(0, scene_bind_group, &[]);
        pass.set_bind_group(1, &self.receiver_bind_group, &[]);
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        pass.set_index_buffer(
            terrain_mesh.index_buffer.slice(..),
            wgpu::IndexFormat::Uint32,
        );
        pass.draw_indexed(0..terrain_mesh.num_indices, 0, 0..1);
    }

    pub fn draw_on_models<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        instance_buffer: &'a wgpu::Buffer,
        draws: &'a [M3InstancedBatch<'a>],
    ) {
        if !self.has_casters.load(Ordering::Relaxed) || draws.is_empty() {
            return;
        }
        pass.set_bind_group(0, scene_bind_group, &[]);
        pass.set_bind_group(1, &self.receiver_bind_group, &[]);
        pass.set_vertex_buffer(1, instance_buffer.slice(..));
        let mut current_alpha: Option<bool> = None;
        let mut last_tex: Option<&wgpu::BindGroup> = None;
        let mut last_vb: Option<(&wgpu::Buffer, u64)> = None;
        let mut last_ib: Option<&wgpu::Buffer> = None;
        for batch in draws {
            if batch.instances.is_empty() {
                continue;
            }
            if current_alpha != Some(batch.part.alpha_tested) {
                if batch.part.alpha_tested {
                    pass.set_pipeline(&self.alpha_model_receiver_pipeline);
                } else {
                    pass.set_pipeline(&self.opaque_model_receiver_pipeline);
                }
                current_alpha = Some(batch.part.alpha_tested);
                last_tex = None;
            }
            if batch.part.alpha_tested && last_tex != Some(&batch.part.texture_bind_group) {
                pass.set_bind_group(2, &batch.part.texture_bind_group, &[]);
                last_tex = Some(&batch.part.texture_bind_group);
            }
            if last_vb != Some((batch.vertex_buffer, batch.vertex_offset)) {
                pass.set_vertex_buffer(0, batch.vertex_buffer.slice(batch.vertex_offset..));
                last_vb = Some((batch.vertex_buffer, batch.vertex_offset));
            }
            if last_ib != Some(&batch.part.index_buffer) {
                pass.set_index_buffer(batch.part.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                last_ib = Some(&batch.part.index_buffer);
            }
            pass.draw_indexed(0..batch.part.index_count, 0, batch.instances.clone());
        }
    }

    pub fn draw_on_models_cached_bundle(
        &self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
        draws: Option<&[M3InstancedBatch<'_>]>,
    ) {
        if !self.has_casters.load(Ordering::Relaxed) {
            return;
        }
        let spec = M3InstancedBundleSpec {
            label: "M3 Static Shadow Receiver Bundle",
            target_format: self.target_format,
            depth_format: self.depth_format,
            opaque_pipeline: &self.opaque_model_receiver_pipeline,
            alpha_pipeline: &self.alpha_model_receiver_pipeline,
            secondary_bg: &self.receiver_bind_group,
            secondary_slot: 1,
            texture_slot: 2,
            texture_for_opaque: false,
        };
        self.static_receiver_bundle.draw_or_rebuild(
            device,
            pass,
            &spec,
            scene_bind_group,
            instance_buffer,
            batch_epoch,
            draws,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_wgsl(src: &str, label: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{label} WGSL parse failed: {e:?}"));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("{label} WGSL validation failed: {e:?}"));
        module
    }

    #[test]
    fn m3_shadow_map_wgsl_parses_and_validates_all_entry_points() {
        let caster = validate_wgsl(M3ShadowMapRenderer::CASTER_SHADER_SRC, "M3 shadow caster");
        let caster_eps: Vec<&str> = caster
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in ["vs_terrain", "vs_opaque", "vs_main", "fs_main"] {
            assert!(
                caster_eps.contains(&expected),
                "missing caster entry point {expected}, found {caster_eps:?}"
            );
        }

        let recv_src = M3ShadowMapRenderer::receiver_shader_src();
        let recv = validate_wgsl(&recv_src, "M3 shadow receiver");
        let recv_eps: Vec<&str> = recv.entry_points.iter().map(|e| e.name.as_str()).collect();
        for expected in [
            "vs_main",
            "fs_main",
            "vs_model",
            "fs_model_opaque",
            "fs_model_alpha",
        ] {
            assert!(
                recv_eps.contains(&expected),
                "missing receiver entry point {expected}, found {recv_eps:?}"
            );
        }
    }

    #[test]
    fn shadow_map_uniforms_keep_factors_bounded_and_never_brighten_dusk_blue() {
        let light = M3GlobalLight::default();
        let u = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 24.0);
        for (c, &keep) in u.shadow_color[..3].iter().enumerate() {
            assert!(
                (0.24..=1.0).contains(&keep),
                "default channel {c} out of [0.24, 1.0]: {keep}"
            );
        }
        assert_eq!(u.shadow_color[3], 1.0);
        assert!((u.shadow_params[3] - M3ShadowMapUniforms::OCCLUDER_DEPTH_BIAS).abs() < 1e-7);

        let sun_len = (u.sun_dir[0] * u.sun_dir[0]
            + u.sun_dir[1] * u.sun_dir[1]
            + u.sun_dir[2] * u.sun_dir[2])
            .sqrt();
        assert!(
            (sun_len - 1.0).abs() < 1e-5,
            "sun_dir should be unit length"
        );
        assert!(u.sun_dir[1] >= 0.19, "sun_dir.y should be elevated");
        assert_eq!(u.sun_dir[3], 0.0);

        let overcast = M3GlobalLight {
            ambient_color: [0.55, 0.55, 0.55],
            sun_color: [0.45, 0.45, 0.45],
            ..light
        };
        let harsh_sun = M3GlobalLight {
            ambient_color: [0.10, 0.10, 0.10],
            sun_color: [0.95, 0.90, 0.80],
            ..light
        };
        let u_overcast = M3ShadowMapUniforms::from_light_and_target(&overcast, [0.0; 3], 24.0);
        let u_harsh = M3ShadowMapUniforms::from_light_and_target(&harsh_sun, [0.0; 3], 24.0);
        for c in 0..3 {
            assert!(
                u_overcast.shadow_color[c] > u_harsh.shadow_color[c],
                "overcast should keep more light than harsh sun on channel {c}"
            );
            assert!(u_harsh.shadow_color[c] >= 0.24 && u_harsh.shadow_color[c] <= 1.0);
        }

        let dusk_cool = M3GlobalLight {
            shadow_color: [0.10, 0.14, 0.36],
            ambient_color: [0.06, 0.08, 0.16],
            sun_color: [0.65, 0.45, 0.10],
            sun_dir: [0.5, 0.35, 0.79],
            ..light
        };
        let u_dusk = M3ShadowMapUniforms::from_light_and_target(&dusk_cool, [0.0; 3], 24.0);
        for (c, &keep) in u_dusk.shadow_color[..3].iter().enumerate() {
            assert!(
                (0.24..=1.0).contains(&keep),
                "dusk channel {c} must never brighten (> 1.0) or crush (< 0.24): {keep}"
            );
        }
        assert!(
            u_dusk.shadow_color[2] > u_dusk.shadow_color[0],
            "warm sun / cool shadow dusk should keep a higher blue ratio than red while staying <= 1.0"
        );
        let dark_brown_ground_lin = [0.004f32, 0.0024, 0.0009];
        for c in 0..3 {
            let shadowed = dark_brown_ground_lin[c] * u_dusk.shadow_color[c];
            assert!(
                shadowed <= dark_brown_ground_lin[c],
                "multiplicative shadow must never brighten ground channel {c}"
            );
        }
    }

    #[test]
    fn shadow_map_uniforms_scale_texel_size_and_clamp_tight_extent() {
        let light = M3GlobalLight::default();
        assert_eq!(M3ShadowMapUniforms::MAP_SIZE, 4096);

        let u_default = M3ShadowMapUniforms::from_light_and_target(&light, [1.0, 0.0, 2.0], 10.0);
        let u_explicit = M3ShadowMapUniforms::from_light_and_target_with_size(
            &light,
            [1.0, 0.0, 2.0],
            10.0,
            4096,
        );
        assert_eq!(u_default, u_explicit);
        assert!((u_default.shadow_params[0] - 1.0 / 4096.0).abs() < 1e-7);

        let u_half = M3ShadowMapUniforms::from_light_and_target_with_size(
            &light,
            [1.0, 0.0, 2.0],
            10.0,
            2048,
        );
        assert!((u_half.shadow_params[0] - 1.0 / 2048.0).abs() < 1e-7);

        let u_clamped_low = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 2.0);
        let u_min = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 6.0);
        assert_eq!(u_clamped_low.light_view_proj, u_min.light_view_proj);

        let u_clamped_high = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 80.0);
        let u_max = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 48.0);
        assert_eq!(u_clamped_high.light_view_proj, u_max.light_view_proj);

        let u_tight = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 8.0);
        let u_wide = M3ShadowMapUniforms::from_light_and_target(&light, [0.0; 3], 24.0);
        assert!(
            u_tight.light_view_proj[0][0].abs() > u_wide.light_view_proj[0][0].abs() * 2.5,
            "tighter frustum should increase light-space scale for finer texel density"
        );
    }

    #[test]
    fn static_occluder_key_invalidates_on_camera_extent_height_or_manifest_change() {
        let light = M3GlobalLight::default();
        let base_u = M3ShadowMapUniforms::from_light_and_target(&light, [1.0, 0.0, 2.0], 24.0);
        let base_key = M3StaticOccluderKey::new(base_u.light_view_proj, 0, 1024, 1);

        let same_key = M3StaticOccluderKey::new(base_u.light_view_proj, 0, 1024, 1);
        assert_eq!(base_key, same_key);

        let moved_u = M3ShadowMapUniforms::from_light_and_target(&light, [2.5, 0.0, 2.0], 24.0);
        assert_ne!(
            base_key,
            M3StaticOccluderKey::new(moved_u.light_view_proj, 0, 1024, 1)
        );

        let zoomed_u = M3ShadowMapUniforms::from_light_and_target(&light, [1.0, 0.0, 2.0], 16.0);
        assert_ne!(
            base_key,
            M3StaticOccluderKey::new(zoomed_u.light_view_proj, 0, 1024, 1)
        );

        assert_ne!(
            base_key,
            M3StaticOccluderKey::new(base_u.light_view_proj, 1, 1024, 1)
        );
        assert_ne!(
            base_key,
            M3StaticOccluderKey::new(base_u.light_view_proj, 0, 1024, 2)
        );
    }

    #[test]
    fn shadow_map_uniforms_clamp_low_sun_slope_proportionally_and_preserve_high_sun() {
        let base = M3GlobalLight::default();

        // High-sun map (slope_x = 0.87, slope_z = -0.43): unchanged.
        let high_sun = M3GlobalLight {
            sun_dir: [0.6231, 0.7166, -0.3116],
            ..base
        };
        let u_high = M3ShadowMapUniforms::from_light_and_target(&high_sun, [0.0; 3], 24.0);
        let h_len = (high_sun.sun_dir[0].powi(2)
            + high_sun.sun_dir[1].powi(2)
            + high_sun.sun_dir[2].powi(2))
        .sqrt();
        for c in 0..3 {
            assert!(
                (u_high.sun_dir[c] - high_sun.sun_dir[c] / h_len).abs() < 1e-5,
                "high-sun axis {c} should be preserved"
            );
        }

        // Moderate dusk map (|sx| = 1.25, |sz| = 1.25 <= 1.5): unchanged.
        let dusk_sun = M3GlobalLight {
            sun_dir: [0.6155, 0.4924, -0.6155],
            ..base
        };
        let u_dusk = M3ShadowMapUniforms::from_light_and_target(&dusk_sun, [0.0; 3], 24.0);
        assert!((u_dusk.sun_dir[0] / u_dusk.sun_dir[1] - 1.25).abs() < 1e-3);
        assert!((u_dusk.sun_dir[2] / u_dusk.sun_dir[1] + 1.25).abs() < 1e-3);

        // Low-sun map (raw slope_x = 4.0, slope_z = -2.0): clamped proportionally to (1.5, -0.75).
        let low_sun = M3GlobalLight {
            sun_dir: [0.8729, 0.2182, -0.4364],
            ..base
        };
        let u_low = M3ShadowMapUniforms::from_light_and_target(&low_sun, [0.0; 3], 24.0);
        let low_sx = u_low.sun_dir[0] / u_low.sun_dir[1];
        let low_sz = u_low.sun_dir[2] / u_low.sun_dir[1];
        assert!((low_sx - 1.5).abs() < 1e-4, "expected sx=1.5, got {low_sx}");
        assert!(
            (low_sz + 0.75).abs() < 1e-4,
            "expected sz=-0.75 preserving 2:1 azimuth, got {low_sz}"
        );

        // Diagonal low-sun map (raw slope_x = 2.5, slope_z = -2.0): clamped to (1.5, -1.2).
        let diag_low = M3GlobalLight {
            sun_dir: [0.7454, 0.2981, -0.5963],
            ..base
        };
        let u_diag = M3ShadowMapUniforms::from_light_and_target(&diag_low, [0.0; 3], 24.0);
        let diag_sx = u_diag.sun_dir[0] / u_diag.sun_dir[1];
        let diag_sz = u_diag.sun_dir[2] / u_diag.sun_dir[1];
        assert!(
            (diag_sx - 1.5).abs() < 1e-4,
            "expected sx=1.5, got {diag_sx}"
        );
        assert!(
            (diag_sz + 1.2).abs() < 1e-4,
            "expected sz=-1.2 preserving 5:4 azimuth, got {diag_sz}"
        );

        // Horizon sun (y == 0.0): clamped cleanly to (1.5, -1.5) instead of extreme elongation.
        let horizon = M3GlobalLight {
            sun_dir: [
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                -std::f32::consts::FRAC_1_SQRT_2,
            ],
            ..base
        };
        let u_hor = M3ShadowMapUniforms::from_light_and_target(&horizon, [0.0; 3], 24.0);
        let hor_sx = u_hor.sun_dir[0] / u_hor.sun_dir[1];
        let hor_sz = u_hor.sun_dir[2] / u_hor.sun_dir[1];
        assert!((hor_sx - 1.5).abs() < 1e-4, "expected sx=1.5, got {hor_sx}");
        assert!(
            (hor_sz + 1.5).abs() < 1e-4,
            "expected sz=-1.5, got {hor_sz}"
        );
        assert!(u_hor.sun_dir[1] > 0.42 && u_hor.sun_dir[1] < 0.43);

        // Zero vector fallback remains unit-length and finite.
        let zero = M3GlobalLight {
            sun_dir: [0.0, 0.0, 0.0],
            ..base
        };
        let u_zero = M3ShadowMapUniforms::from_light_and_target(&zero, [0.0; 3], 24.0);
        let z_len =
            (u_zero.sun_dir[0].powi(2) + u_zero.sun_dir[1].powi(2) + u_zero.sun_dir[2].powi(2))
                .sqrt();
        assert!((z_len - 1.0).abs() < 1e-5);
        assert!(u_zero.sun_dir[1] > 0.7);
    }

    #[test]
    fn shadow_receiver_bundle_caches_and_invalidates_on_batch_or_buffer_change() {
        use std::future::Future;
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};

        use crate::model::M3InstanceBuffer;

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
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            ..Default::default()
        })) else {
            return;
        };

        let config = RenderPipelineConfig {
            width: 32,
            height: 32,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let terrain = mandrake_render::TerrainRenderer::new(&device, &queue, &config);
        let model_renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);
        let shadow_map = M3ShadowMapRenderer::new(
            &device,
            &terrain.uniform_bind_group_layout,
            &model_renderer,
            &config,
        );
        let tex_bg = model_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255; 4]);
        let part = model_renderer.upload_static_part_with_alpha(&device, &[0, 1, 2], tex_bg, true);
        let verts = [
            ModelVertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0]),
            ModelVertex::new([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0]),
        ];
        let vb = model_renderer.upload_vertices(&device, &verts);
        let ident = M3ModelUniforms::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let mut inst_buf_a = M3InstanceBuffer::new(&device, 4, "Test Shadow Inst A");
        inst_buf_a.upload(&device, &queue, &[ident, ident]);
        let mut inst_buf_b = M3InstanceBuffer::new(&device, 4, "Test Shadow Inst B");
        inst_buf_b.upload(&device, &queue, &[ident, ident]);

        let batch_one = [M3InstancedBatch {
            part: &part,
            vertex_buffer: &vb,
            vertex_offset: 0,
            instances: 0..1,
        }];
        let mut caster_enc = device.create_command_encoder(&Default::default());
        shadow_map.render_shadow_map(&mut caster_enc, inst_buf_a.buffer(), &batch_one);
        queue.submit(Some(caster_enc.finish()));

        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Test Shadow Recv Color"),
            size: wgpu::Extent3d {
                width: 32,
                height: 32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Test Shadow Recv Depth"),
            size: wgpu::Extent3d {
                width: 32,
                height: 32,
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

        let run_recv =
            |inst_buf: &wgpu::Buffer, epoch: u64, draws: Option<&[M3InstancedBatch<'_>]>| {
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Test Shadow Recv Pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &color_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    shadow_map.draw_on_models_cached_bundle(
                        &device,
                        &mut pass,
                        &terrain.uniform_bind_group,
                        inst_buf,
                        epoch,
                        draws,
                    );
                }
                queue.submit(Some(encoder.finish()));
            };

        run_recv(inst_buf_a.buffer(), 1, Some(&batch_one));
        assert_eq!(shadow_map.receiver_bundle_build_count(), 1);
        assert!(shadow_map.has_cached_receiver_bundle(
            &terrain.uniform_bind_group,
            inst_buf_a.buffer(),
            1
        ));

        run_recv(inst_buf_a.buffer(), 1, None);
        assert_eq!(shadow_map.receiver_bundle_build_count(), 1);

        let batch_two = [M3InstancedBatch {
            part: &part,
            vertex_buffer: &vb,
            vertex_offset: 0,
            instances: 0..2,
        }];
        run_recv(inst_buf_a.buffer(), 2, Some(&batch_two));
        assert_eq!(shadow_map.receiver_bundle_build_count(), 2);

        assert!(!shadow_map.has_cached_receiver_bundle(
            &terrain.uniform_bind_group,
            inst_buf_b.buffer(),
            2
        ));
        run_recv(inst_buf_b.buffer(), 2, Some(&batch_two));
        assert_eq!(shadow_map.receiver_bundle_build_count(), 3);
    }

    #[test]
    fn local_light_shadow_perturbation_and_shear_redirect_projection_accurately() {
        let len = (2.0f32 * 2.0 + 2.0 * 2.0 + 3.0 * 3.0).sqrt();
        let dire = M3GlobalLight {
            sun_dir: [2.0 / len, 3.0 / len, -2.0 / len],
            ..M3GlobalLight::default()
        };
        let global_slope = M3ShadowMapUniforms::global_shadow_slope(&dire);
        assert!((global_slope[0] + 2.0 / 3.0).abs() < 1e-5);
        assert!((global_slope[1] - 2.0 / 3.0).abs() < 1e-5);

        // With no local lights, perturbed slope equals the global slope and matrix is unchanged.
        assert_eq!(
            M3ShadowMapUniforms::perturbed_shadow_slope(&dire, [10.0, 0.2, -5.0], &[]),
            global_slope
        );
        let base_mat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [10.0, 0.2, -5.0, 1.0],
        ];
        assert_eq!(
            M3ShadowMapUniforms::shear_model_matrix_for_local_lights(
                base_mat,
                [10.0, 0.2, -5.0],
                0.2,
                global_slope,
                &dire,
                &[],
            ),
            base_mat
        );

        // Two torches positioned in +Z client space (left of a unit looking toward -X)
        // must swing the unit's shadow from +Z toward -Z (away from the torches).
        let torches = [
            PointLight {
                pos: [95.0, 1.0, -25.7, 7.0],
                color: [1.0, 1.0, 0.25, 1.0],
            },
            PointLight {
                pos: [101.5, 1.2, -26.7, 7.0],
                color: [1.0, 1.0, 0.25, 1.0],
            },
        ];
        let unit_pos = [97.8, 0.17, -29.8];
        let slope = M3ShadowMapUniforms::perturbed_shadow_slope(&dire, unit_pos, &torches);
        assert!(
            slope[1] < -1.0,
            "torches at +Z should swing shadow toward -Z, got {slope:?}"
        );
        assert!(slope[0].abs() <= M3ShadowMapUniforms::MAX_SHADOW_SLOPE + 1e-5);
        assert!(slope[1].abs() <= M3ShadowMapUniforms::MAX_SHADOW_SLOPE + 1e-5);

        // Shearing around ground_y must keep feet anchored and project an elevated vertex
        // through the global light_view_proj to the exact perturbed ground coordinates
        // while staying strictly in front of the ground along the light ray.
        let unit_mat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [unit_pos[0], unit_pos[1], unit_pos[2], 1.0],
        ];
        let sheared = M3ShadowMapUniforms::shear_model_matrix_for_local_lights(
            unit_mat,
            unit_pos,
            unit_pos[1],
            global_slope,
            &dire,
            &torches,
        );
        let mul_pt = |m: [[f32; 4]; 4], p: [f32; 3]| -> [f32; 4] {
            [
                m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
                m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
                m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
                m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3],
            ]
        };
        let feet_world = mul_pt(sheared, [0.0, 0.0, 0.0]);
        for c in 0..3 {
            assert!(
                (feet_world[c] - unit_pos[c]).abs() < 1e-5,
                "feet axis {c} drifted"
            );
        }
        let head_h = 1.4f32;
        let head_world = mul_pt(sheared, [0.25, head_h, -0.15]);
        let expected_ground = [
            unit_pos[0] + 0.25 + slope[0] * head_h,
            unit_pos[1],
            unit_pos[2] - 0.15 + slope[1] * head_h,
        ];
        let u = M3ShadowMapUniforms::from_light_and_target(&dire, unit_pos, 24.0);
        let head_clip = mul_pt(
            u.light_view_proj,
            [head_world[0], head_world[1], head_world[2]],
        );
        let ground_clip = mul_pt(u.light_view_proj, expected_ground);
        assert!(
            (head_clip[0] / head_clip[3] - ground_clip[0] / ground_clip[3]).abs() < 1e-4,
            "sheared head NDC.x should match perturbed ground target"
        );
        assert!(
            (head_clip[1] / head_clip[3] - ground_clip[1] / ground_clip[3]).abs() < 1e-4,
            "sheared head NDC.y should match perturbed ground target"
        );
        assert!(
            head_clip[2] / head_clip[3] < ground_clip[2] / ground_clip[3],
            "sheared caster must remain strictly closer to light than ground receiver"
        );
    }
}
