use bytemuck::{Pod, Zeroable};
use mandrake_render::PointLight;
use mandrake_render::detail::{
    DETAIL_ARRAY_MAX_BYTES, DETAIL_TEXTURE_ANISOTROPY, MAX_MIP_TEXTURE_DIM,
    bounded_detail_array_size, build_rgba_mip_chain,
};
use mandrake_render::mesh::TerrainMesh;
use mandrake_render::pipeline::TerrainRenderer;
use mandrake_render::vertex::TerrainVertex;
use wgpu::util::DeviceExt;

use crate::model::M3LocalLightsUniforms;
use crate::util::{checked_rgba_len, validate_rgba_texture};

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3DetailUniforms {
    pub map_cells: [f32; 4],
    pub uv_basis: [[f32; 4]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
    pub uv_offset: [[f32; 4]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
}

pub type M3DetailMipChain = Vec<(u32, u32, Vec<u8>)>;

#[derive(Clone, Debug)]
pub struct PreparedM3DetailLayer {
    pub layer_index: usize,
    pub uv_basis: [f32; 4],
    pub uv_offset: [f32; 2],
    pub mips: M3DetailMipChain,
}

#[derive(Clone, Debug)]
pub struct M3DetailStagedSpec {
    pub cell_width: u32,
    pub cell_height: u32,
    pub count: usize,
    pub max_w: u32,
    pub max_h: u32,
    pub mips: u32,
    pub mask_width: u32,
    pub mask_height: u32,
    pub masks: Vec<Vec<u8>>,
    pub layer_uv: Vec<([f32; 4], [f32; 2])>,
}

pub fn detail_array_limits(device: &wgpu::Device) -> (u32, usize) {
    let limits = device.limits();
    (
        limits.max_texture_dimension_2d,
        limits.max_texture_array_layers as usize,
    )
}

pub fn compute_detail_array_layout(
    max_dim: u32,
    max_array_layers: usize,
    data: Option<&mandrake_view::m3::M3DetailMapData>,
) -> (usize, u32, u32, u32) {
    let clamped_max_dim = max_dim.clamp(1, MAX_MIP_TEXTURE_DIM);
    let count = data.map_or(0, |d| {
        d.layers
            .len()
            .min(mandrake_view::m3::MAX_M3_DETAIL_LAYERS)
            .min(max_array_layers)
    });
    let (raw_w, raw_h) = data.map_or((1u32, 1u32), |d| {
        d.layers[..count].iter().fold((1u32, 1u32), |(w, h), l| {
            let lw = l.width.clamp(1, clamped_max_dim);
            let lh = l.height.clamp(1, clamped_max_dim);
            (w.max(lw), h.max(lh))
        })
    });
    let (max_w, max_h) = bounded_detail_array_size(
        raw_w,
        raw_h,
        count.max(1) as u32,
        clamped_max_dim,
        DETAIL_ARRAY_MAX_BYTES,
    );
    let mips = 32 - max_w.max(max_h).leading_zeros();
    (count, max_w, max_h, mips)
}

pub fn prepare_detail_layer_mips(
    layer_index: usize,
    max_w: u32,
    max_h: u32,
    layer: &mandrake_view::m3::M3DetailLayer,
) -> Option<PreparedM3DetailLayer> {
    let expected_layer = checked_rgba_len(layer.width, layer.height)?;
    if layer.width == 0 || layer.height == 0 || layer.rgba.len() != expected_layer {
        return None;
    }
    let rgba = if (layer.width, layer.height) == (max_w, max_h) {
        layer.rgba.clone()
    } else {
        let img = image::RgbaImage::from_raw(layer.width, layer.height, layer.rgba.clone())?;
        image::imageops::resize(&img, max_w, max_h, image::imageops::FilterType::Triangle)
            .into_raw()
    };
    let mips = build_rgba_mip_chain(max_w, max_h, rgba)?;
    Some(PreparedM3DetailLayer {
        layer_index,
        uv_basis: layer.uv_basis,
        uv_offset: layer.uv_offset,
        mips,
    })
}

pub fn prepare_m3_detail_staging(
    max_dim: u32,
    max_array_layers: usize,
    data: &mandrake_view::m3::M3DetailMapData,
) -> (M3DetailStagedSpec, Vec<PreparedM3DetailLayer>) {
    let (candidate_count, max_w, max_h, mips) =
        compute_detail_array_layout(max_dim, max_array_layers, Some(data));
    let mut layer_uv = Vec::with_capacity(candidate_count);
    let mut masks = Vec::with_capacity(candidate_count);
    let mut prepared = Vec::with_capacity(candidate_count);
    for (idx, layer) in data.layers[..candidate_count].iter().enumerate() {
        let valid_idx = prepared.len();
        if let Some(p) = prepare_detail_layer_mips(valid_idx, max_w, max_h, layer) {
            layer_uv.push((layer.uv_basis, layer.uv_offset));
            masks.push(data.masks.get(idx).cloned().unwrap_or_default());
            prepared.push(p);
        }
    }
    let count = prepared.len();
    let spec = M3DetailStagedSpec {
        cell_width: data.cell_width,
        cell_height: data.cell_height,
        count,
        max_w,
        max_h,
        mips,
        mask_width: data.mask_width,
        mask_height: data.mask_height,
        masks,
        layer_uv,
    };
    (spec, prepared)
}

pub struct M3DetailTextures {
    pub detail_texture: wgpu::Texture,
    pub mask_texture: wgpu::Texture,
    pub lightmap_texture: wgpu::Texture,
    pub uniform_buffer: wgpu::Buffer,
    pub local_lights_buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    bind_group_layout: wgpu::BindGroupLayout,
    detail_view: wgpu::TextureView,
    detail_sampler: wgpu::Sampler,
    mask_view: wgpu::TextureView,
    mask_sampler: wgpu::Sampler,
}

fn pack_detail_mask_slices(
    masks: &[Vec<u8>],
    count: usize,
    width: u32,
    height: u32,
) -> Option<Vec<Vec<u8>>> {
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let slice_bytes = pixel_count.checked_mul(4)?;
    let slice_count = count.div_ceil(4).max(1);
    let mut slices = Vec::with_capacity(slice_count);
    for slice_idx in 0..slice_count {
        let mut packed = vec![0u8; slice_bytes];
        for ch in 0..4 {
            let layer_idx = slice_idx * 4 + ch;
            if layer_idx >= count {
                break;
            }
            if let Some(mask) = masks.get(layer_idx)
                && mask.len() >= pixel_count
            {
                for (px, &val) in mask[..pixel_count].iter().enumerate() {
                    packed[px * 4 + ch] = val;
                }
            }
        }
        slices.push(packed);
    }
    Some(slices)
}

impl M3DetailTextures {
    pub fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("M3 Detail Texture Bind Group Layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        })
    }

    fn create_detail_and_mask_textures(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        spec: &M3DetailStagedSpec,
    ) -> (
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::Texture,
        wgpu::TextureView,
        M3DetailUniforms,
    ) {
        let max_dim = device.limits().max_texture_dimension_2d;
        let detail_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Detail Texture Array"),
            size: wgpu::Extent3d {
                width: spec.max_w,
                height: spec.max_h,
                depth_or_array_layers: spec.count.max(1) as u32,
            },
            mip_level_count: spec.mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let mut uniforms = M3DetailUniforms {
            map_cells: [
                spec.cell_width as f32,
                spec.cell_height as f32,
                spec.count as f32,
                0.0,
            ],
            uv_basis: [[0.25, 0.0, 0.0, 0.25]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
            uv_offset: [[0.0; 4]; mandrake_view::m3::MAX_M3_DETAIL_LAYERS],
        };
        for (i, &(basis, offset)) in spec.layer_uv[..spec.count].iter().enumerate() {
            uniforms.uv_basis[i] = basis;
            uniforms.uv_offset[i] = [offset[0], offset[1], 0.0, 0.0];
        }

        let valid_masks = spec.mask_width > 0
            && spec.mask_height > 0
            && spec.mask_width <= max_dim
            && spec.mask_height <= max_dim;
        let (mask_w, mask_h) = if valid_masks {
            (spec.mask_width, spec.mask_height)
        } else {
            (1u32, 1u32)
        };
        let mask_slices = spec.count.div_ceil(4).max(1) as u32;
        let mask_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Detail Mask Array"),
            size: wgpu::Extent3d {
                width: mask_w,
                height: mask_h,
                depth_or_array_layers: mask_slices,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        if valid_masks
            && let Some(packed_slices) =
                pack_detail_mask_slices(&spec.masks, spec.count, mask_w, mask_h)
            && let Some(bytes_per_row) = mask_w.checked_mul(4)
        {
            for (slice_idx, packed) in packed_slices.iter().enumerate() {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &mask_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: slice_idx as u32,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    packed,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(mask_h),
                    },
                    wgpu::Extent3d {
                        width: mask_w,
                        height: mask_h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        let detail_view = detail_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let mask_view = mask_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        (
            detail_texture,
            detail_view,
            mask_texture,
            mask_view,
            uniforms,
        )
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        data: Option<&mandrake_view::m3::M3DetailMapData>,
        lightmap: (u32, u32, &[u8]),
    ) -> Self {
        let (max_dim, max_array_layers) = detail_array_limits(device);
        let (spec, prepared_layers) = match data {
            Some(d) => prepare_m3_detail_staging(max_dim, max_array_layers, d),
            None => (
                M3DetailStagedSpec {
                    cell_width: 1,
                    cell_height: 1,
                    count: 0,
                    max_w: 1,
                    max_h: 1,
                    mips: 1,
                    mask_width: 1,
                    mask_height: 1,
                    masks: Vec::new(),
                    layer_uv: Vec::new(),
                },
                Vec::new(),
            ),
        };
        let (detail_texture, detail_view, mask_texture, mask_view, uniforms) =
            Self::create_detail_and_mask_textures(device, queue, &spec);

        let fallback_lightmap = [255u8, 255, 255, 255];
        let (lm_w, lm_h, lm_rgba) =
            if validate_rgba_texture(device, lightmap.0, lightmap.1, lightmap.2) {
                lightmap
            } else {
                (1u32, 1u32, &fallback_lightmap[..])
            };
        let lightmap_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Terrain Global Lightmap"),
            size: wgpu::Extent3d {
                width: lm_w,
                height: lm_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &lightmap_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            lm_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * lm_w),
                rows_per_image: Some(lm_h),
            },
            wgpu::Extent3d {
                width: lm_w,
                height: lm_h,
                depth_or_array_layers: 1,
            },
        );
        let lightmap_view = lightmap_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let detail_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Detail Texture Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: DETAIL_TEXTURE_ANISOTROPY,
            ..Default::default()
        });
        let mask_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Detail Mask Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Detail Uniform Buffer"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let default_local_lights = M3LocalLightsUniforms::default();
        let local_lights_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("M3 Terrain Local Lights Buffer"),
            contents: bytemuck::bytes_of(&default_local_lights),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Detail Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&detail_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&detail_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&mask_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: local_lights_buffer.as_entire_binding(),
                },
            ],
        });

        let out = Self {
            detail_texture,
            mask_texture,
            lightmap_texture,
            uniform_buffer,
            local_lights_buffer,
            bind_group,
            bind_group_layout: layout.clone(),
            detail_view,
            detail_sampler,
            mask_view,
            mask_sampler,
        };
        for layer in &prepared_layers {
            out.upload_prepared_layer(queue, layer);
        }
        out
    }

    pub fn stage_detail_spec(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        spec: &M3DetailStagedSpec,
    ) -> M3DetailUniforms {
        let (detail_texture, detail_view, mask_texture, mask_view, final_uniforms) =
            Self::create_detail_and_mask_textures(device, queue, spec);
        let mut staged_uniforms = final_uniforms;
        // Keep layer count at zero until every detail layer is uploaded so terrain draws base color cleanly.
        staged_uniforms.map_cells[2] = 0.0;
        queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&staged_uniforms),
        );
        self.detail_texture = detail_texture;
        self.detail_view = detail_view;
        self.mask_texture = mask_texture;
        self.mask_view = mask_view;
        let lightmap_view = self
            .lightmap_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Detail Bind Group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.detail_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.detail_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.mask_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.local_lights_buffer.as_entire_binding(),
                },
            ],
        });
        final_uniforms
    }

    pub fn upload_prepared_layer(
        &self,
        queue: &wgpu::Queue,
        layer: &PreparedM3DetailLayer,
    ) -> usize {
        let array_layers = self.detail_texture.size().depth_or_array_layers as usize;
        let mip_count = self.detail_texture.mip_level_count() as usize;
        if layer.layer_index >= array_layers {
            return 0;
        }
        let mut bytes = 0usize;
        for (level, (lw, lh, pixels)) in layer.mips.iter().take(mip_count).enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.detail_texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer.layer_index as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * *lw),
                    rows_per_image: Some(*lh),
                },
                wgpu::Extent3d {
                    width: *lw,
                    height: *lh,
                    depth_or_array_layers: 1,
                },
            );
            bytes = bytes.saturating_add(pixels.len());
        }
        bytes
    }

    pub fn activate_detail_layers(&self, queue: &wgpu::Queue, uniforms: &M3DetailUniforms) {
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(uniforms));
    }

    pub fn update_lightmap(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        let fallback_lightmap = [255u8, 255, 255, 255];
        let (lm_w, lm_h, lm_rgba) = if validate_rgba_texture(device, width, height, rgba) {
            (width, height, rgba)
        } else {
            (1u32, 1u32, &fallback_lightmap[..])
        };
        let target_size = wgpu::Extent3d {
            width: lm_w,
            height: lm_h,
            depth_or_array_layers: 1,
        };
        let resized = self.lightmap_texture.size() != target_size;
        if resized {
            self.lightmap_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("M3 Terrain Global Lightmap"),
                size: target_size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.lightmap_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            lm_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * lm_w),
                rows_per_image: Some(lm_h),
            },
            target_size,
        );
        if resized {
            let lightmap_view = self
                .lightmap_texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("M3 Detail Bind Group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&self.detail_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.detail_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.mask_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.mask_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&lightmap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: self.local_lights_buffer.as_entire_binding(),
                    },
                ],
            });
        }
    }
}

pub struct M3DetailRenderer {
    pub pipeline: wgpu::RenderPipeline,
    pub textures: M3DetailTextures,
}

impl M3DetailRenderer {
    pub fn shader_src() -> String {
        format!(
            "{}{}",
            TerrainRenderer::TERRAIN_SHADER_SRC,
            include_str!("../shaders/m3_detail.wgsl")
        )
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain_renderer: &TerrainRenderer,
        data: Option<&mandrake_view::m3::M3DetailMapData>,
        lightmap: (u32, u32, &[u8]),
    ) -> Self {
        let texture_bind_group_layout = M3DetailTextures::bind_group_layout(device);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Terrain Detail Pipeline Layout"),
            bind_group_layouts: &[
                Some(&terrain_renderer.uniform_bind_group_layout),
                Some(&terrain_renderer.texture_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });
        let shader_src = Self::shader_src();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Terrain Detail WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(shader_src.into()),
        });
        let depth_stencil =
            terrain_renderer
                .config
                .depth_format
                .map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Terrain Detail Render Pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(TerrainVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_m3_detail"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: terrain_renderer.config.target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: mandrake_render::scene_constants(
                        terrain_renderer.config.target_format,
                    ),
                    ..Default::default()
                },
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let textures =
            M3DetailTextures::new(device, queue, &texture_bind_group_layout, data, lightmap);
        Self { pipeline, textures }
    }

    pub fn update_lightmap(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        self.textures
            .update_lightmap(device, queue, width, height, rgba);
    }

    pub fn update_local_lights(&self, queue: &wgpu::Queue, lights: &[PointLight]) {
        let u = M3LocalLightsUniforms::from_slice(lights);
        queue.write_buffer(
            &self.textures.local_lights_buffer,
            0,
            bytemuck::bytes_of(&u),
        );
    }

    pub fn render_terrain<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        terrain_renderer: &'a TerrainRenderer,
        mesh: &'a TerrainMesh,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        vertex_buffer: &'a wgpu::Buffer,
    ) {
        if mesh.num_indices == 0 {
            return;
        }
        render_pass.set_pipeline(&self.pipeline);
        render_pass.set_bind_group(0, &terrain_renderer.uniform_bind_group, &[]);
        let tex_bg = texture_bind_group.unwrap_or(&terrain_renderer.default_texture_bind_group);
        render_pass.set_bind_group(1, tex_bg, &[]);
        render_pass.set_bind_group(2, &self.textures.bind_group, &[]);
        render_pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        render_pass.draw_indexed(0..mesh.num_indices, 0, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m3_detail_wgsl_parses_cleanly() {
        let src = M3DetailRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src);
        assert!(
            module.is_ok(),
            "M3 detail WGSL parse failed: {:?}",
            module.err()
        );
    }

    #[test]
    fn pack_detail_mask_slices_packs_four_layers_per_rgba_slice() {
        let masks = vec![
            vec![10, 20],
            vec![30, 40],
            vec![50, 60],
            vec![70, 80],
            vec![90, 100],
        ];
        let slices = pack_detail_mask_slices(&masks, 5, 2, 1).expect("valid pack");
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0], vec![10, 30, 50, 70, 20, 40, 60, 80]);
        assert_eq!(slices[1], vec![90, 0, 0, 0, 100, 0, 0, 0]);
    }

    #[test]
    fn pack_detail_mask_slices_handles_short_and_missing_masks_safely() {
        let masks = vec![vec![10]];
        let slices = pack_detail_mask_slices(&masks, 5, 2, 1).expect("short masks tolerated");
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0], vec![0; 8]);
        assert_eq!(slices[1], vec![0; 8]);
    }

    #[test]
    fn prepare_m3_detail_staging_builds_mips_and_uniforms() {
        let data = mandrake_view::m3::M3DetailMapData {
            cell_width: 32,
            cell_height: 32,
            mask_width: 4,
            mask_height: 4,
            layers: vec![mandrake_view::m3::M3DetailLayer {
                width: 4,
                height: 4,
                rgba: vec![200u8; 4 * 4 * 4],
                uv_basis: [1.0, 0.0, 0.0, 1.0],
                uv_offset: [0.25, 0.5],
            }],
            masks: vec![vec![255u8; 16]],
        };
        let (spec, layers) = prepare_m3_detail_staging(256, 8, &data);
        assert_eq!(spec.count, 1);
        assert_eq!(spec.max_w, 4);
        assert_eq!(spec.max_h, 4);
        assert_eq!(spec.mips, 3);
        assert_eq!(spec.layer_uv.len(), 1);
        assert_eq!(spec.layer_uv[0].0, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(spec.layer_uv[0].1, [0.25, 0.5]);
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].layer_index, 0);
        assert_eq!(layers[0].mips.len(), 3);
    }

    #[test]
    fn compute_detail_array_layout_clamps_dim_and_byte_budget() {
        let oversized = mandrake_view::m3::M3DetailMapData {
            cell_width: 32,
            cell_height: 32,
            mask_width: 4,
            mask_height: 4,
            layers: (0..4)
                .map(|_| mandrake_view::m3::M3DetailLayer {
                    width: 16_384,
                    height: 16_384,
                    rgba: Vec::new(),
                    uv_basis: [1.0, 0.0, 0.0, 1.0],
                    uv_offset: [0.0, 0.0],
                })
                .collect(),
            masks: Vec::new(),
        };
        let (count, max_w, max_h, mips) = compute_detail_array_layout(16_384, 64, Some(&oversized));
        assert_eq!(count, 4);
        assert!(max_w <= MAX_MIP_TEXTURE_DIM && max_h <= MAX_MIP_TEXTURE_DIM);
        let (est_mips, est_bytes) =
            mandrake_render::detail::estimated_rgba8_mip_array_bytes(max_w, max_h, count as u32);
        assert_eq!(mips, est_mips);
        assert!(
            est_bytes <= DETAIL_ARRAY_MAX_BYTES,
            "estimated bytes {est_bytes} exceeded budget {DETAIL_ARRAY_MAX_BYTES}"
        );
    }

    #[test]
    fn prepare_m3_detail_staging_skips_invalid_layers_without_uninitialized_gaps() {
        let data = mandrake_view::m3::M3DetailMapData {
            cell_width: 16,
            cell_height: 16,
            mask_width: 2,
            mask_height: 2,
            layers: vec![
                mandrake_view::m3::M3DetailLayer {
                    width: 4,
                    height: 4,
                    rgba: vec![0u8; 3],
                    uv_basis: [9.0, 0.0, 0.0, 9.0],
                    uv_offset: [0.9, 0.9],
                },
                mandrake_view::m3::M3DetailLayer {
                    width: 4,
                    height: 4,
                    rgba: vec![128u8; 4 * 4 * 4],
                    uv_basis: [2.0, 0.0, 0.0, 2.0],
                    uv_offset: [0.1, 0.2],
                },
            ],
            masks: vec![vec![11u8; 4], vec![77u8; 4]],
        };
        let (spec, prepared) = prepare_m3_detail_staging(16_384, 16, &data);
        assert_eq!(spec.count, 1);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].layer_index, 0);
        assert_eq!(spec.layer_uv, vec![([2.0, 0.0, 0.0, 2.0], [0.1, 0.2])]);
        assert_eq!(spec.masks, vec![vec![77u8; 4]]);
    }
}
