use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};
use mandrake_render::detail::build_rgba_mip_chain;
use mandrake_render::model::MODEL_TEXTURE_ANISOTROPY;
use mandrake_render::pipeline::RenderPipelineConfig;
use mandrake_render::vertex::VertexLayout;
use mandrake_render::{
    FOG_WGSL, GrowableGpuBuffer, PointLight, SCENE_UNIFORMS_WGSL, next_grown_capacity,
    scene_constants,
};
use mandrake_view::m3::M3GlobalLight;
use mandrake_view::model::ModelVertex;
use wgpu::util::DeviceExt;

use crate::util::{normalize_vec3, validate_rgba_texture};

pub const M3_MAX_LOCAL_LIGHTS: usize = 60;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3LocalLightsUniforms {
    pub count: [u32; 4],
    pub lights: [PointLight; M3_MAX_LOCAL_LIGHTS],
}

impl Default for M3LocalLightsUniforms {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl M3LocalLightsUniforms {
    pub fn from_slice(lights: &[PointLight]) -> Self {
        let mut out = Self::zeroed();
        let n = lights.len().min(M3_MAX_LOCAL_LIGHTS);
        out.count[0] = n as u32;
        out.lights[..n].copy_from_slice(&lights[..n]);
        out
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3LightUniforms {
    pub shadow_color: [f32; 4],
    pub ambient_color: [f32; 4],
    pub sun_dir: [f32; 4],
    pub sun_color: [f32; 4],
    pub fill_dir: [f32; 4],
    pub fill_color: [f32; 4],
}

impl From<&M3GlobalLight> for M3LightUniforms {
    fn from(light: &M3GlobalLight) -> Self {
        let sun = normalize_vec3(light.sun_dir, [0.0, 1.0, 0.0]);
        let fill = normalize_vec3(light.fill_dir, [0.0, 1.0, 0.0]);
        Self {
            shadow_color: [
                light.shadow_color[0],
                light.shadow_color[1],
                light.shadow_color[2],
                1.0,
            ],
            ambient_color: [
                light.ambient_color[0],
                light.ambient_color[1],
                light.ambient_color[2],
                1.0,
            ],
            sun_dir: [sun[0], sun[1], sun[2], 0.0],
            sun_color: [
                light.sun_color[0],
                light.sun_color[1],
                light.sun_color[2],
                1.0,
            ],
            fill_dir: [fill[0], fill[1], fill[2], 0.0],
            fill_color: [
                light.fill_color[0],
                light.fill_color[1],
                light.fill_color[2],
                1.0,
            ],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3ModelUniforms {
    pub model_matrix: [[f32; 4]; 4],
    pub tint: [f32; 4],
}

impl M3ModelUniforms {
    pub const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 5] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 4,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 16,
            shader_location: 5,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 32,
            shader_location: 6,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 48,
            shader_location: 7,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 64,
            shader_location: 8,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];

    pub fn from_matrix(model_matrix: [[f32; 4]; 4]) -> Self {
        Self {
            model_matrix,
            tint: [1.0, 1.0, 1.0, 1.0],
        }
    }

    pub fn instance_buffer_layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::INSTANCE_ATTRIBUTES,
        }
    }
}

pub struct M3InstanceBuffer {
    gpu: GrowableGpuBuffer<M3ModelUniforms>,
}

impl M3InstanceBuffer {
    pub fn new(device: &wgpu::Device, initial_capacity: usize, label: &'static str) -> Self {
        Self {
            gpu: GrowableGpuBuffer::with_capacity(
                device,
                initial_capacity.max(1),
                64,
                wgpu::BufferUsages::VERTEX,
                label,
            ),
        }
    }

    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: &[M3ModelUniforms],
    ) {
        self.gpu.upload(device, queue, instances);
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        self.gpu.buffer().expect("initial M3 instance buffer")
    }

    pub fn len(&self) -> u32 {
        self.gpu.len()
    }

    pub fn is_empty(&self) -> bool {
        self.gpu.is_empty()
    }
}

pub struct M3DynamicVertexBuffer {
    gpu: GrowableGpuBuffer<ModelVertex>,
    staging: Vec<ModelVertex>,
    upload_count: u64,
}

impl M3DynamicVertexBuffer {
    pub fn new(device: &wgpu::Device, initial_capacity_verts: usize, label: &'static str) -> Self {
        Self {
            gpu: GrowableGpuBuffer::with_capacity(
                device,
                initial_capacity_verts.max(64),
                256,
                wgpu::BufferUsages::VERTEX,
                label,
            ),
            staging: Vec::new(),
            upload_count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.staging.clear();
    }

    pub fn byte_offset_for_verts(vert_count: usize) -> u64 {
        GrowableGpuBuffer::<ModelVertex>::byte_offset_for(vert_count).unwrap_or(u64::MAX)
    }

    pub fn grown_capacity(required_verts: usize) -> usize {
        next_grown_capacity(
            0,
            required_verts,
            256,
            std::mem::size_of::<ModelVertex>(),
            u64::MAX,
        )
        .map_or(required_verts, |(cap, _)| cap)
    }

    pub fn push_vertices(&mut self, vertices: &[ModelVertex]) -> u64 {
        let byte_offset = Self::byte_offset_for_verts(self.staging.len());
        self.staging.extend_from_slice(vertices);
        byte_offset
    }

    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.staging.is_empty() {
            return false;
        }
        if !self.gpu.upload(device, queue, &self.staging) {
            return false;
        }
        self.upload_count = self.upload_count.wrapping_add(1);
        true
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        self.gpu.buffer().expect("initial M3 dynamic vertex buffer")
    }

    pub fn len_verts(&self) -> usize {
        self.staging.len()
    }

    pub fn len_bytes(&self) -> usize {
        self.staging.len() * std::mem::size_of::<ModelVertex>()
    }

    pub fn capacity_verts(&self) -> usize {
        self.gpu.capacity()
    }

    pub fn upload_count(&self) -> u64 {
        self.upload_count
    }

    pub fn is_empty(&self) -> bool {
        self.staging.is_empty()
    }

    pub fn staged_vertices(&self) -> &[ModelVertex] {
        &self.staging
    }
}

#[derive(Clone)]
pub struct M3InstancedBatch<'a> {
    pub part: &'a M3GpuStaticPart,
    pub vertex_buffer: &'a wgpu::Buffer,
    pub vertex_offset: u64,
    pub instances: std::ops::Range<u32>,
}

pub struct M3GpuStaticPart {
    pub index_buffer: wgpu::Buffer,
    pub index_count: u32,
    pub texture_bind_group: wgpu::BindGroup,
    pub alpha_tested: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum M3DrawPipelineKind {
    Opaque,
    AlphaTested,
    Translucent,
    DepthOnlyOpaque,
    DepthOnlyAlphaTested,
}

fn select_draw_pipeline(
    alpha_tested: bool,
    translucent: bool,
    depth_only: bool,
) -> M3DrawPipelineKind {
    if depth_only {
        if alpha_tested {
            M3DrawPipelineKind::DepthOnlyAlphaTested
        } else {
            M3DrawPipelineKind::DepthOnlyOpaque
        }
    } else if translucent {
        M3DrawPipelineKind::Translucent
    } else if alpha_tested {
        M3DrawPipelineKind::AlphaTested
    } else {
        M3DrawPipelineKind::Opaque
    }
}

struct CachedM3BatchEntry {
    alpha_tested: bool,
    texture_bg: Option<wgpu::BindGroup>,
    vertex_buffer: wgpu::Buffer,
    vertex_offset: u64,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    instances: std::ops::Range<u32>,
}

struct CachedM3InstancedBundle {
    scene_bg: wgpu::BindGroup,
    secondary_bg: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    batch_epoch: Option<u64>,
    entries: Vec<CachedM3BatchEntry>,
    bundle: wgpu::RenderBundle,
}

impl CachedM3InstancedBundle {
    fn matches_batches(&self, batches: &[M3InstancedBatch<'_>], texture_for_opaque: bool) -> bool {
        let mut iter = batches.iter().filter(|b| !b.instances.is_empty());
        for entry in &self.entries {
            let Some(batch) = iter.next() else {
                return false;
            };
            let tex_matches = if texture_for_opaque || batch.part.alpha_tested {
                entry.texture_bg.as_ref() == Some(&batch.part.texture_bind_group)
            } else {
                entry.texture_bg.is_none()
            };
            if entry.alpha_tested != batch.part.alpha_tested
                || !tex_matches
                || entry.vertex_buffer != *batch.vertex_buffer
                || entry.vertex_offset != batch.vertex_offset
                || entry.index_buffer != batch.part.index_buffer
                || entry.index_count != batch.part.index_count
                || entry.instances != batch.instances
            {
                return false;
            }
        }
        iter.next().is_none()
    }
}

pub(crate) struct M3InstancedBundleSpec<'a> {
    pub label: &'static str,
    pub target_format: wgpu::TextureFormat,
    pub depth_format: Option<wgpu::TextureFormat>,
    pub opaque_pipeline: &'a wgpu::RenderPipeline,
    pub alpha_pipeline: &'a wgpu::RenderPipeline,
    pub secondary_bg: &'a wgpu::BindGroup,
    pub secondary_slot: u32,
    pub texture_slot: u32,
    pub texture_for_opaque: bool,
}

pub(crate) struct M3InstancedBundleCache {
    cached: Mutex<Option<CachedM3InstancedBundle>>,
    builds: AtomicU64,
}

impl M3InstancedBundleCache {
    pub(crate) fn new() -> Self {
        Self {
            cached: Mutex::new(None),
            builds: AtomicU64::new(0),
        }
    }

    pub(crate) fn build_count(&self) -> u64 {
        self.builds.load(Ordering::Relaxed)
    }

    pub(crate) fn invalidate(&self) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = None;
        }
    }

    pub(crate) fn has_cached(
        &self,
        scene_bind_group: &wgpu::BindGroup,
        secondary_bg: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
    ) -> bool {
        if batch_epoch == 0 {
            return false;
        }
        let guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_some_and(|cached| {
            cached.batch_epoch == Some(batch_epoch)
                && cached.scene_bg == *scene_bind_group
                && cached.secondary_bg == *secondary_bg
                && cached.instance_buffer == *instance_buffer
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_or_rebuild(
        &self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
        spec: &M3InstancedBundleSpec<'_>,
        scene_bind_group: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
        batches: Option<&[M3InstancedBatch<'_>]>,
    ) {
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if batch_epoch != 0
            && let Some(cached) = guard.as_ref()
            && cached.batch_epoch == Some(batch_epoch)
            && cached.scene_bg == *scene_bind_group
            && cached.secondary_bg == *spec.secondary_bg
            && cached.instance_buffer == *instance_buffer
        {
            pass.execute_bundles(std::iter::once(&cached.bundle));
            return;
        }
        let Some(batches) = batches else {
            return;
        };
        if batches.iter().all(|b| b.instances.is_empty()) {
            return;
        }
        let reuse = guard.as_mut().is_some_and(|cached| {
            if cached.scene_bg == *scene_bind_group
                && cached.secondary_bg == *spec.secondary_bg
                && cached.instance_buffer == *instance_buffer
                && cached.matches_batches(batches, spec.texture_for_opaque)
            {
                cached.batch_epoch = (batch_epoch != 0).then_some(batch_epoch);
                true
            } else {
                false
            }
        });
        if !reuse {
            let mut bundle_encoder =
                device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    label: Some(spec.label),
                    color_formats: &[Some(spec.target_format)],
                    depth_stencil: spec
                        .depth_format
                        .map(|format| wgpu::RenderBundleDepthStencil {
                            format,
                            depth_read_only: false,
                            stencil_read_only: true,
                        }),
                    sample_count: 1,
                    multiview: None,
                });
            bundle_encoder.set_bind_group(0, scene_bind_group, &[]);
            bundle_encoder.set_bind_group(spec.secondary_slot, spec.secondary_bg, &[]);
            bundle_encoder.set_vertex_buffer(1, instance_buffer.slice(..));
            let mut current_alpha: Option<bool> = None;
            let mut last_tex: Option<&wgpu::BindGroup> = None;
            let mut last_vb: Option<(&wgpu::Buffer, u64)> = None;
            let mut last_ib: Option<&wgpu::Buffer> = None;
            let mut entries = Vec::with_capacity(batches.len());
            for batch in batches {
                if batch.instances.is_empty() {
                    continue;
                }
                if current_alpha != Some(batch.part.alpha_tested) {
                    let pipeline = if batch.part.alpha_tested {
                        spec.alpha_pipeline
                    } else {
                        spec.opaque_pipeline
                    };
                    bundle_encoder.set_pipeline(pipeline);
                    current_alpha = Some(batch.part.alpha_tested);
                    if !spec.texture_for_opaque {
                        last_tex = None;
                    }
                }
                let bind_tex = spec.texture_for_opaque || batch.part.alpha_tested;
                if bind_tex && last_tex != Some(&batch.part.texture_bind_group) {
                    bundle_encoder.set_bind_group(
                        spec.texture_slot,
                        &batch.part.texture_bind_group,
                        &[],
                    );
                    last_tex = Some(&batch.part.texture_bind_group);
                }
                if last_vb != Some((batch.vertex_buffer, batch.vertex_offset)) {
                    bundle_encoder
                        .set_vertex_buffer(0, batch.vertex_buffer.slice(batch.vertex_offset..));
                    last_vb = Some((batch.vertex_buffer, batch.vertex_offset));
                }
                if last_ib != Some(&batch.part.index_buffer) {
                    bundle_encoder.set_index_buffer(
                        batch.part.index_buffer.slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    last_ib = Some(&batch.part.index_buffer);
                }
                bundle_encoder.draw_indexed(0..batch.part.index_count, 0, batch.instances.clone());
                entries.push(CachedM3BatchEntry {
                    alpha_tested: batch.part.alpha_tested,
                    texture_bg: bind_tex.then(|| batch.part.texture_bind_group.clone()),
                    vertex_buffer: batch.vertex_buffer.clone(),
                    vertex_offset: batch.vertex_offset,
                    index_buffer: batch.part.index_buffer.clone(),
                    index_count: batch.part.index_count,
                    instances: batch.instances.clone(),
                });
            }
            let bundle = bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
                label: Some(spec.label),
            });
            self.builds.fetch_add(1, Ordering::Relaxed);
            *guard = Some(CachedM3InstancedBundle {
                scene_bg: scene_bind_group.clone(),
                secondary_bg: spec.secondary_bg.clone(),
                instance_buffer: instance_buffer.clone(),
                batch_epoch: (batch_epoch != 0).then_some(batch_epoch),
                entries,
                bundle,
            });
        }
        if let Some(cached) = guard.as_ref() {
            pass.execute_bundles(std::iter::once(&cached.bundle));
        }
    }
}

pub struct M3ModelRenderer {
    pub opaque_pipeline: wgpu::RenderPipeline,
    pub pipeline: wgpu::RenderPipeline,
    pub alpha_pipeline: wgpu::RenderPipeline,
    pub depth_only_opaque_pipeline: wgpu::RenderPipeline,
    pub depth_only_pipeline: wgpu::RenderPipeline,
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
    pub light_bind_group_layout: wgpu::BindGroupLayout,
    pub light_buffer: wgpu::Buffer,
    pub local_lights_buffer: wgpu::Buffer,
    pub light_bind_group: wgpu::BindGroup,
    pub default_texture_bind_group: wgpu::BindGroup,
    default_mask_view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    target_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    pending_texture_alpha: Mutex<Vec<(wgpu::BindGroup, bool)>>,
    static_bundle: M3InstancedBundleCache,
}

impl M3ModelRenderer {
    pub fn shader_src() -> String {
        format!(
            "{}{}{}",
            SCENE_UNIFORMS_WGSL,
            include_str!("../shaders/m3_model.wgsl"),
            FOG_WGSL
        )
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene_bind_group_layout: &wgpu::BindGroupLayout,
        config: &RenderPipelineConfig,
    ) -> Self {
        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("M3 Model Texture Bind Group Layout"),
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
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });

        let light_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("M3 Light Uniform Bind Group Layout"),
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
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Model Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: MODEL_TEXTURE_ANISOTROPY,
            ..Default::default()
        });

        let default_light = M3LightUniforms::from(&M3GlobalLight::default());
        let light_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Global Light Buffer"),
            contents: bytemuck::bytes_of(&default_light),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let default_local_lights = M3LocalLightsUniforms::default();
        let local_lights_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Model Local Lights Buffer"),
            contents: bytemuck::bytes_of(&default_local_lights),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let default_env_view = Self::upload_rgba_texture_view(
            device,
            queue,
            1,
            1,
            &[0, 0, 0, 255],
            "M3 Default Envmap",
        );
        let light_bind_group = Self::create_light_bind_group(
            device,
            &light_bind_group_layout,
            &light_buffer,
            &default_env_view,
            &sampler,
            &local_lights_buffer,
        );

        let default_mask_view = Self::upload_rgba_texture_view(
            device,
            queue,
            1,
            1,
            &[0, 0, 0, 255],
            "M3 Default Material Mask",
        );

        let default_texture_bind_group = Self::create_texture_bind_group_with(
            device,
            queue,
            &texture_bind_group_layout,
            &sampler,
            1,
            1,
            &[255, 255, 255, 255],
            &default_mask_view,
        );

        let shader_src = Self::shader_src();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Model Shader"),
            source: wgpu::ShaderSource::Wgsl(shader_src.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Model Pipeline Layout"),
            bind_group_layouts: &[
                Some(scene_bind_group_layout),
                Some(&texture_bind_group_layout),
                Some(&light_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let vertex_buffers = [
            Some(ModelVertex::desc()),
            Some(M3ModelUniforms::instance_buffer_layout()),
        ];

        let constants = scene_constants(config.target_format);
        let make_opaque_or_cutout_pipeline = |label: &str, fs_entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: config.target_format,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                    format,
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
        let opaque_pipeline =
            make_opaque_or_cutout_pipeline("M3 Model Opaque Pipeline", "fs_main_opaque");
        let pipeline = make_opaque_or_cutout_pipeline("M3 Model Pipeline", "fs_main");

        let make_depth_only_pipeline = |label: &str, fs_entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: config.target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                    format,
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
        let depth_only_opaque_pipeline =
            make_depth_only_pipeline("M3 Model Depth-Only Opaque Pipeline", "fs_depth_opaque");
        let depth_only_pipeline =
            make_depth_only_pipeline("M3 Model Depth-Only Cutout Pipeline", "fs_depth_cutout");

        let alpha_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Model Translucent Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &vertex_buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main_translucent"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: scene_constants(config.target_format),
                    ..Default::default()
                },
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            opaque_pipeline,
            pipeline,
            alpha_pipeline,
            depth_only_opaque_pipeline,
            depth_only_pipeline,
            texture_bind_group_layout,
            light_bind_group_layout,
            light_buffer,
            local_lights_buffer,
            light_bind_group,
            default_texture_bind_group,
            default_mask_view,
            sampler,
            target_format: config.target_format,
            depth_format: config.depth_format,
            pending_texture_alpha: Mutex::new(Vec::new()),
            static_bundle: M3InstancedBundleCache::new(),
        }
    }

    pub fn update_light(&self, queue: &wgpu::Queue, light: &M3GlobalLight) {
        let u = M3LightUniforms::from(light);
        queue.write_buffer(&self.light_buffer, 0, bytemuck::bytes_of(&u));
    }

    pub fn update_local_lights(&self, queue: &wgpu::Queue, lights: &[PointLight]) {
        let u = M3LocalLightsUniforms::from_slice(lights);
        queue.write_buffer(&self.local_lights_buffer, 0, bytemuck::bytes_of(&u));
    }

    pub fn set_envmap(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        let env_view =
            Self::upload_rgba_texture_view(device, queue, width, height, rgba, "M3 Envmap");
        self.light_bind_group = Self::create_light_bind_group(
            device,
            &self.light_bind_group_layout,
            &self.light_buffer,
            &env_view,
            &self.sampler,
            &self.local_lights_buffer,
        );
        self.invalidate_static_bundle();
    }

    pub fn static_bundle_build_count(&self) -> u64 {
        self.static_bundle.build_count()
    }

    pub fn invalidate_static_bundle(&self) {
        self.static_bundle.invalidate();
    }

    pub fn has_cached_static_bundle(
        &self,
        scene_bind_group: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
    ) -> bool {
        self.static_bundle.has_cached(
            scene_bind_group,
            &self.light_bind_group,
            instance_buffer,
            batch_epoch,
        )
    }

    fn create_light_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        light_buffer: &wgpu::Buffer,
        env_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        local_lights_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Global Light Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: light_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(env_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: local_lights_buffer.as_entire_binding(),
                },
            ],
        })
    }

    fn upload_rgba_texture_view(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: &str,
    ) -> wgpu::TextureView {
        let fallback = [255u8, 255, 255, 255];
        let (w, h, pixels) = if validate_rgba_texture(device, width, height, rgba) {
            (width, height, rgba)
        } else {
            (1u32, 1u32, &fallback[..])
        };
        let mip_levels = build_rgba_mip_chain(w, h, pixels.to_vec())
            .unwrap_or_else(|| vec![(1, 1, fallback.to_vec())]);
        let (base_w, base_h) = (mip_levels[0].0, mip_levels[0].1);
        let size = wgpu::Extent3d {
            width: base_w,
            height: base_h,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: mip_levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Model textures are modulated with display-space vertex lighting like OpenGL GL_MODULATE.
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, (lw, lh, level_pixels)) in mip_levels.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                level_pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(*lw * 4),
                    rows_per_image: Some(*lh),
                },
                wgpu::Extent3d {
                    width: *lw,
                    height: *lh,
                    depth_or_array_layers: 1,
                },
            );
        }
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn create_texture_bind_group_with(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
        rgba: &[u8],
        mask_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let view =
            Self::upload_rgba_texture_view(device, queue, width, height, rgba, "M3 Model Texture");
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Model Texture Bind Group"),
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
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(mask_view),
                },
            ],
        })
    }

    pub fn create_texture_bind_group(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> wgpu::BindGroup {
        self.create_texture_bind_group_with_mask(device, queue, width, height, rgba, None)
    }

    pub fn create_texture_bind_group_with_mask_and_alpha(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
        mask: Option<(u32, u32, &[u8])>,
    ) -> (wgpu::BindGroup, bool) {
        let valid = validate_rgba_texture(device, width, height, rgba);
        let alpha_tested = valid && rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 128);
        let uploaded_mask = mask.map(|(mw, mh, mrgba)| {
            Self::upload_rgba_texture_view(device, queue, mw, mh, mrgba, "M3 Model Material Mask")
        });
        let mask_view = uploaded_mask.as_ref().unwrap_or(&self.default_mask_view);
        let bg = Self::create_texture_bind_group_with(
            device,
            queue,
            &self.texture_bind_group_layout,
            &self.sampler,
            width,
            height,
            rgba,
            mask_view,
        );
        (bg, alpha_tested)
    }

    pub fn create_texture_bind_group_with_mask(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
        mask: Option<(u32, u32, &[u8])>,
    ) -> wgpu::BindGroup {
        let (bg, alpha_tested) = self.create_texture_bind_group_with_mask_and_alpha(
            device, queue, width, height, rgba, mask,
        );
        if let Ok(mut pending) = self.pending_texture_alpha.lock() {
            if pending.len() >= 64 {
                pending.clear();
            }
            pending.push((bg.clone(), alpha_tested));
        }
        bg
    }

    pub fn upload_static_part(
        &self,
        device: &wgpu::Device,
        indices: &[u32],
        texture_bind_group: wgpu::BindGroup,
    ) -> M3GpuStaticPart {
        let alpha_tested = self
            .pending_texture_alpha
            .lock()
            .ok()
            .and_then(|mut pending| {
                let pos = pending
                    .iter()
                    .rposition(|(bg, _)| bg == &texture_bind_group)?;
                Some(pending.swap_remove(pos).1)
            })
            .unwrap_or(true);
        self.upload_static_part_with_alpha(device, indices, texture_bind_group, alpha_tested)
    }

    pub fn upload_static_part_with_alpha(
        &self,
        device: &wgpu::Device,
        indices: &[u32],
        texture_bind_group: wgpu::BindGroup,
        alpha_tested: bool,
    ) -> M3GpuStaticPart {
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Model Static Index Buffer"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        M3GpuStaticPart {
            index_buffer,
            index_count: indices.len() as u32,
            texture_bind_group,
            alpha_tested,
        }
    }

    pub fn upload_vertices(&self, device: &wgpu::Device, vertices: &[ModelVertex]) -> wgpu::Buffer {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Model Pose Vertex Buffer"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        })
    }

    pub fn create_dynamic_vertex_buffer(
        &self,
        device: &wgpu::Device,
        capacity_bytes: usize,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("M3 Dynamic Pose Vertex Buffer"),
            size: capacity_bytes.max(std::mem::size_of::<ModelVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn update_dynamic_vertices(
        &self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        vertices: &[ModelVertex],
    ) {
        if vertices.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(vertices);
        if bytes.len() as u64 <= buffer.size() {
            queue.write_buffer(buffer, 0, bytes);
        }
    }

    pub fn draw_instanced<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        instance_buffer: &'a wgpu::Buffer,
        batches: &'a [M3InstancedBatch<'a>],
    ) {
        self.draw_instanced_groups(pass, scene_bind_group, &[(instance_buffer, batches)]);
    }

    pub fn draw_instanced_cached_bundle(
        &self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
        scene_bind_group: &wgpu::BindGroup,
        instance_buffer: &wgpu::Buffer,
        batch_epoch: u64,
        batches: Option<&[M3InstancedBatch<'_>]>,
    ) {
        let spec = M3InstancedBundleSpec {
            label: "M3 Static Scenery Bundle",
            target_format: self.target_format,
            depth_format: self.depth_format,
            opaque_pipeline: &self.opaque_pipeline,
            alpha_pipeline: &self.pipeline,
            secondary_bg: &self.light_bind_group,
            secondary_slot: 2,
            texture_slot: 1,
            texture_for_opaque: true,
        };
        self.static_bundle.draw_or_rebuild(
            device,
            pass,
            &spec,
            scene_bind_group,
            instance_buffer,
            batch_epoch,
            batches,
        );
    }

    pub fn draw_instanced_groups<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        groups: &[(&'a wgpu::Buffer, &'a [M3InstancedBatch<'a>])],
    ) {
        self.draw_instanced_groups_internal(false, false, pass, scene_bind_group, groups);
    }

    pub fn draw_instanced_depth_only<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        instance_buffer: &'a wgpu::Buffer,
        batches: &'a [M3InstancedBatch<'a>],
    ) {
        self.draw_instanced_groups_internal(
            false,
            true,
            pass,
            scene_bind_group,
            &[(instance_buffer, batches)],
        );
    }

    pub fn draw_instanced_translucent<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        instance_buffer: &'a wgpu::Buffer,
        batches: &'a [M3InstancedBatch<'a>],
    ) {
        self.draw_instanced_groups_internal(
            true,
            false,
            pass,
            scene_bind_group,
            &[(instance_buffer, batches)],
        );
    }

    fn pipeline_for(&self, kind: M3DrawPipelineKind) -> &wgpu::RenderPipeline {
        match kind {
            M3DrawPipelineKind::Opaque => &self.opaque_pipeline,
            M3DrawPipelineKind::AlphaTested => &self.pipeline,
            M3DrawPipelineKind::Translucent => &self.alpha_pipeline,
            M3DrawPipelineKind::DepthOnlyOpaque => &self.depth_only_opaque_pipeline,
            M3DrawPipelineKind::DepthOnlyAlphaTested => &self.depth_only_pipeline,
        }
    }

    fn draw_instanced_groups_internal<'a>(
        &'a self,
        translucent: bool,
        depth_only: bool,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
        groups: &[(&'a wgpu::Buffer, &'a [M3InstancedBatch<'a>])],
    ) {
        if groups
            .iter()
            .all(|(_, batches)| batches.iter().all(|b| b.instances.is_empty()))
        {
            return;
        }
        pass.set_bind_group(0, scene_bind_group, &[]);
        pass.set_bind_group(2, &self.light_bind_group, &[]);
        let mut active_pipeline: Option<M3DrawPipelineKind> = None;
        let mut last_tex: Option<&wgpu::BindGroup> = None;
        let mut last_vb: Option<(&wgpu::Buffer, u64)> = None;
        let mut last_ib: Option<&wgpu::Buffer> = None;
        let mut last_inst_buf: Option<&wgpu::Buffer> = None;
        for &(instance_buffer, batches) in groups {
            if batches.is_empty() {
                continue;
            }
            if last_inst_buf != Some(instance_buffer) {
                pass.set_vertex_buffer(1, instance_buffer.slice(..));
                last_inst_buf = Some(instance_buffer);
            }
            for batch in batches {
                if batch.instances.is_empty() {
                    continue;
                }
                let kind = select_draw_pipeline(batch.part.alpha_tested, translucent, depth_only);
                if active_pipeline != Some(kind) {
                    pass.set_pipeline(self.pipeline_for(kind));
                    active_pipeline = Some(kind);
                }
                if last_tex != Some(&batch.part.texture_bind_group) {
                    pass.set_bind_group(1, &batch.part.texture_bind_group, &[]);
                    last_tex = Some(&batch.part.texture_bind_group);
                }
                if last_vb != Some((batch.vertex_buffer, batch.vertex_offset)) {
                    pass.set_vertex_buffer(0, batch.vertex_buffer.slice(batch.vertex_offset..));
                    last_vb = Some((batch.vertex_buffer, batch.vertex_offset));
                }
                if last_ib != Some(&batch.part.index_buffer) {
                    pass.set_index_buffer(
                        batch.part.index_buffer.slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    last_ib = Some(&batch.part.index_buffer);
                }
                pass.draw_indexed(0..batch.part.index_count, 0, batch.instances.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_contains_kill(block: &naga::Block) -> bool {
        block.iter().any(|stmt| match stmt {
            naga::Statement::Kill => true,
            naga::Statement::Block(b) => block_contains_kill(b),
            naga::Statement::If { accept, reject, .. } => {
                block_contains_kill(accept) || block_contains_kill(reject)
            }
            naga::Statement::Switch { cases, .. } => {
                cases.iter().any(|c| block_contains_kill(&c.body))
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => block_contains_kill(body) || block_contains_kill(continuing),
            _ => false,
        })
    }

    #[test]
    fn m3_model_wgsl_parses_and_validates_all_entry_points() {
        let src = M3ModelRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 model WGSL parse failed: {e:?}"));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("M3 model WGSL validation failed: {e:?}"));
        let eps: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in [
            "vs_main",
            "fs_main_opaque",
            "fs_main",
            "fs_main_translucent",
            "fs_depth_opaque",
            "fs_depth_cutout",
        ] {
            assert!(
                eps.contains(&expected),
                "missing entry point {expected}, found {eps:?}"
            );
        }
        let depth_opaque_ep = module
            .entry_points
            .iter()
            .find(|e| e.name == "fs_depth_opaque")
            .expect("fs_depth_opaque");
        assert!(
            !block_contains_kill(&depth_opaque_ep.function.body),
            "fs_depth_opaque must not contain discard"
        );
        let depth_cutout_ep = module
            .entry_points
            .iter()
            .find(|e| e.name == "fs_depth_cutout")
            .expect("fs_depth_cutout");
        assert!(
            block_contains_kill(&depth_cutout_ep.function.body),
            "fs_depth_cutout must retain discard for alpha-tested cutouts"
        );
        let opaque_ep = module
            .entry_points
            .iter()
            .find(|e| e.name == "fs_main_opaque")
            .expect("fs_main_opaque");
        assert!(
            !block_contains_kill(&opaque_ep.function.body),
            "fs_main_opaque must not contain discard so Early-Z remains enabled"
        );
        let cutout_ep = module
            .entry_points
            .iter()
            .find(|e| e.name == "fs_main")
            .expect("fs_main");
        assert!(
            block_contains_kill(&cutout_ep.function.body),
            "fs_main must retain discard for alpha-tested cutouts"
        );
    }

    #[test]
    fn m3_model_wgsl_uniform_texture_sampling() {
        let src = M3ModelRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 model WGSL parse failed: {e:?}"));
        crate::shader_uniformity_tests::assert_function_no_implicit_derivatives(
            &module,
            "shade_model",
        );
        for entry in [
            "fs_main_opaque",
            "fs_main",
            "fs_main_translucent",
            "fs_depth_opaque",
            "fs_depth_cutout",
        ] {
            crate::shader_uniformity_tests::assert_fragment_entry_uniform_sampling(
                &module,
                "m3_model.wgsl",
                entry,
            );
        }
        let body = include_str!("../shaders/m3_model.wgsl");
        let shade_start = body.find("fn shade_model(").expect("shade_model");
        let shade_end = body[shade_start..]
            .find("\n@fragment")
            .map(|i| shade_start + i)
            .expect("fragment entry after shade_model");
        let shade_body = &body[shade_start..shade_end];
        assert!(
            !shade_body.contains("textureSample("),
            "shade_model must not call textureSample inside non-uniform or post-discard control flow"
        );
    }

    #[test]
    fn draw_pipeline_selection_keys_opaque_vs_cutout_and_translucent() {
        assert_eq!(
            select_draw_pipeline(false, false, false),
            M3DrawPipelineKind::Opaque
        );
        assert_eq!(
            select_draw_pipeline(true, false, false),
            M3DrawPipelineKind::AlphaTested
        );
        assert_eq!(
            select_draw_pipeline(false, true, false),
            M3DrawPipelineKind::Translucent
        );
        assert_eq!(
            select_draw_pipeline(true, true, false),
            M3DrawPipelineKind::Translucent
        );
        assert_eq!(
            select_draw_pipeline(false, false, true),
            M3DrawPipelineKind::DepthOnlyOpaque
        );
        assert_eq!(
            select_draw_pipeline(true, false, true),
            M3DrawPipelineKind::DepthOnlyAlphaTested
        );

        let sorted_flags = [false, false, false, true, true];
        let mut active: Option<M3DrawPipelineKind> = None;
        let mut binds = 0usize;
        for alpha_tested in sorted_flags {
            let kind = select_draw_pipeline(alpha_tested, false, false);
            if active != Some(kind) {
                active = Some(kind);
                binds += 1;
            }
        }
        assert_eq!(
            binds, 2,
            "sorted opaque then cutout batches bind at most twice"
        );
    }

    #[test]
    fn model_uniforms_instance_layout_matches_struct_stride_and_locations() {
        let layout = M3ModelUniforms::instance_buffer_layout();
        assert_eq!(layout.array_stride, 80);
        assert_eq!(layout.step_mode, wgpu::VertexStepMode::Instance);
        assert_eq!(layout.attributes.len(), 5);
        for (i, attr) in layout.attributes.iter().enumerate() {
            assert_eq!(attr.offset, (i * 16) as u64);
            assert_eq!(attr.shader_location, 4 + i as u32);
            assert_eq!(attr.format, wgpu::VertexFormat::Float32x4);
        }
    }

    #[test]
    fn light_uniforms_pre_normalize_directions() {
        let light = M3GlobalLight {
            sun_dir: [3.0, 4.0, 0.0],
            fill_dir: [0.0, 0.0, 0.0],
            ..M3GlobalLight::default()
        };
        let u = M3LightUniforms::from(&light);
        assert!((u.sun_dir[0] - 0.6).abs() < 1e-6);
        assert!((u.sun_dir[1] - 0.8).abs() < 1e-6);
        assert!((u.fill_dir[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn dynamic_vertex_buffer_byte_offset_is_vertex_aligned_and_grows_power_of_two() {
        let stride = std::mem::size_of::<ModelVertex>() as u64;
        assert_eq!(stride % wgpu::VERTEX_ALIGNMENT, 0);
        for verts in [0usize, 1, 3, 17, 128, 1025] {
            let off = M3DynamicVertexBuffer::byte_offset_for_verts(verts);
            assert_eq!(off, verts as u64 * stride);
            assert_eq!(off % wgpu::VERTEX_ALIGNMENT, 0);
        }
        assert_eq!(M3DynamicVertexBuffer::grown_capacity(1), 256);
        assert_eq!(M3DynamicVertexBuffer::grown_capacity(256), 256);
        assert_eq!(M3DynamicVertexBuffer::grown_capacity(257), 512);
        assert_eq!(M3DynamicVertexBuffer::grown_capacity(1000), 1024);
    }

    #[test]
    fn local_lights_uniforms_packs_up_to_sixty_lights_and_clamps_overflow() {
        let lights: Vec<PointLight> = (0..75)
            .map(|i| PointLight {
                pos: [i as f32, 2.0, -3.0, 8.0],
                color: [1.0, 0.9, 0.8, 1.0],
            })
            .collect();
        let u = M3LocalLightsUniforms::from_slice(&lights);
        assert_eq!(u.count[0], M3_MAX_LOCAL_LIGHTS as u32);
        assert_eq!(u.lights[0].pos[0], 0.0);
        assert_eq!(
            u.lights[M3_MAX_LOCAL_LIGHTS - 1].pos[0],
            (M3_MAX_LOCAL_LIGHTS - 1) as f32
        );

        let few = M3LocalLightsUniforms::from_slice(&lights[..3]);
        assert_eq!(few.count[0], 3);
        assert_eq!(few.lights[2].pos[0], 2.0);
        assert_eq!(few.lights[3].pos[3], 0.0);
    }

    #[test]
    fn static_render_bundle_caches_and_invalidates_on_batch_buffer_or_envmap_change() {
        use std::future::Future;
        use std::pin::pin;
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
        let mut renderer =
            M3ModelRenderer::new(&device, &queue, &terrain.uniform_bind_group_layout, &config);
        let tex_bg = renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255; 4]);
        let part = renderer.upload_static_part_with_alpha(&device, &[0, 1, 2], tex_bg, false);
        let verts = [
            ModelVertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            ModelVertex::new([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0]),
            ModelVertex::new([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0]),
        ];
        let vb = renderer.upload_vertices(&device, &verts);
        let mut inst_buf_a = M3InstanceBuffer::new(&device, 4, "Test Inst A");
        let ident = M3ModelUniforms::from_matrix([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        inst_buf_a.upload(&device, &queue, &[ident, ident]);
        let mut inst_buf_b = M3InstanceBuffer::new(&device, 4, "Test Inst B");
        inst_buf_b.upload(&device, &queue, &[ident, ident]);

        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Test Color"),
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
            label: Some("Test Depth"),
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

        let run_draw = |renderer: &M3ModelRenderer,
                        inst_buf: &wgpu::Buffer,
                        epoch: u64,
                        batches: Option<&[M3InstancedBatch<'_>]>| {
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Test Bundle Pass"),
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
                renderer.draw_instanced_cached_bundle(
                    &device,
                    &mut pass,
                    &terrain.uniform_bind_group,
                    inst_buf,
                    epoch,
                    batches,
                );
            }
            queue.submit(Some(encoder.finish()));
        };

        let batch_one = [M3InstancedBatch {
            part: &part,
            vertex_buffer: &vb,
            vertex_offset: 0,
            instances: 0..1,
        }];
        run_draw(&renderer, inst_buf_a.buffer(), 1, Some(&batch_one));
        assert_eq!(renderer.static_bundle_build_count(), 1);
        assert!(renderer.has_cached_static_bundle(
            &terrain.uniform_bind_group,
            inst_buf_a.buffer(),
            1
        ));

        run_draw(&renderer, inst_buf_a.buffer(), 1, None);
        assert_eq!(renderer.static_bundle_build_count(), 1);

        run_draw(&renderer, inst_buf_a.buffer(), 2, Some(&batch_one));
        assert_eq!(renderer.static_bundle_build_count(), 1);
        assert!(renderer.has_cached_static_bundle(
            &terrain.uniform_bind_group,
            inst_buf_a.buffer(),
            2
        ));

        let batch_two = [M3InstancedBatch {
            part: &part,
            vertex_buffer: &vb,
            vertex_offset: 0,
            instances: 0..2,
        }];
        run_draw(&renderer, inst_buf_a.buffer(), 3, Some(&batch_two));
        assert_eq!(renderer.static_bundle_build_count(), 2);

        assert!(!renderer.has_cached_static_bundle(
            &terrain.uniform_bind_group,
            inst_buf_b.buffer(),
            3
        ));
        run_draw(&renderer, inst_buf_b.buffer(), 3, Some(&batch_two));
        assert_eq!(renderer.static_bundle_build_count(), 3);

        renderer.set_envmap(&device, &queue, 1, 1, &[128, 128, 128, 255]);
        assert!(!renderer.has_cached_static_bundle(
            &terrain.uniform_bind_group,
            inst_buf_b.buffer(),
            3
        ));
        run_draw(&renderer, inst_buf_b.buffer(), 4, Some(&batch_two));
        assert_eq!(renderer.static_bundle_build_count(), 4);
    }
}
