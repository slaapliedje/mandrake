pub(crate) use mandrake_view::billboard::*;

use std::borrow::Cow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MULTI_ATLAS_SLOTS: usize = 8;
pub const UNUSED_ATLAS_SLOT_KEY: u32 = u32::MAX;

static NEXT_ATLAS_ID: AtomicU64 = AtomicU64::new(1);

fn next_atlas_id() -> u64 {
    NEXT_ATLAS_ID.fetch_add(1, Ordering::Relaxed)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct AtlasShardSlotsUniform {
    keys: [u32; MULTI_ATLAS_SLOTS],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MultiShardCacheKey {
    atlas_id: u64,
    team_id: Option<u64>,
    keys: [u32; MULTI_ATLAS_SLOTS],
}

const MULTI_SHARD_BG_CACHE_CAP: usize = 128;

struct MultiShardLruCache<K, V> {
    cap: usize,
    entries: Vec<(K, V)>,
}

impl<K: PartialEq, V: Clone> MultiShardLruCache<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: Vec::new(),
        }
    }

    fn get_promote(&mut self, key: &K) -> Option<V> {
        let pos = self.entries.iter().rposition(|(k, _)| k == key)?;
        if pos + 1 < self.entries.len() {
            self.entries[pos..].rotate_left(1);
        }
        self.entries.last().map(|(_, v)| v.clone())
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(pos) = self.entries.iter().rposition(|(k, _)| k == &key) {
            self.entries[pos].1 = value;
            if pos + 1 < self.entries.len() {
                self.entries[pos..].rotate_left(1);
            }
            return;
        }
        if self.entries.len() >= self.cap {
            self.entries.remove(0);
        }
        self.entries.push((key, value));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

pub fn for_each_multi_shard_chunk(
    instances: &[BillboardInstance],
    range: core::ops::Range<u32>,
    has_team: bool,
    team_flag: u32,
    include: impl Fn(&BillboardInstance) -> bool,
    mut f: impl FnMut([u32; MULTI_ATLAS_SLOTS], core::ops::Range<u32>),
) {
    let end = range.end.min(instances.len() as u32);
    let start = range.start.min(end);
    let mut slots = [UNUSED_ATLAS_SLOT_KEY; MULTI_ATLAS_SLOTS];
    let mut count = 0usize;
    let mut chunk_start = 0u32;
    let mut chunk_end = 0u32;

    let emit = |slots: &mut [u32; MULTI_ATLAS_SLOTS],
                count: usize,
                chunk: core::ops::Range<u32>,
                f: &mut dyn FnMut([u32; MULTI_ATLAS_SLOTS], core::ops::Range<u32>)| {
        slots[..count].sort_unstable();
        slots[count..].fill(UNUSED_ATLAS_SLOT_KEY);
        f(*slots, chunk);
    };

    for i in start..end {
        let inst = &instances[i as usize];
        if !include(inst) {
            continue;
        }
        let key = if has_team && (inst.flags & team_flag) != 0 {
            (1u32 << 9) | inst.atlas_shard()
        } else {
            inst.atlas_shard()
        };
        if slots[..count].contains(&key) {
            chunk_end = i + 1;
            continue;
        }
        if count == MULTI_ATLAS_SLOTS {
            emit(&mut slots, count, chunk_start..chunk_end, &mut f);
            count = 0;
        }
        if count == 0 {
            chunk_start = i;
        }
        slots[count] = key;
        count += 1;
        chunk_end = i + 1;
    }

    if count > 0 {
        emit(&mut slots, count, chunk_start..chunk_end, &mut f);
    }
}

use crate::gpu_buf::{GrowableGpuBuffer, clamp_extent_to_limits, clamp_rgba_image_to_limit};
use crate::pipeline::RenderPipelineConfig;
use crate::vertex::VertexLayout;
use mandrake_tag::collection::{BitmapFrame, CollectionTag};
use wgpu::util::DeviceExt;

pub const BILLBOARD_INSTANCE_ATTRIBS: [wgpu::VertexAttribute; 10] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Uint32,
    2 => Float32x2,
    3 => Float32x2,
    4 => Float32x2,
    5 => Float32x4,
    6 => Float32x2,
    7 => Float32x4,
    8 => Float32x4,
    9 => Float32x4,
];

impl VertexLayout for BillboardInstance {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: core::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &BILLBOARD_INSTANCE_ATTRIBS,
        }
    }
}

struct OwnedTextureGuard(wgpu::Texture);

impl Drop for OwnedTextureGuard {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

#[derive(Clone)]
pub struct AtlasShard {
    pub texture: wgpu::Texture,
    _texture_guard: std::sync::Arc<OwnedTextureGuard>,
    pub view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

impl AtlasShard {
    pub fn spec(&self) -> AtlasShardSpec {
        AtlasShardSpec {
            width: self.width,
            height: self.height,
            layers: self.layers,
        }
    }

    pub fn estimated_bytes(&self) -> u64 {
        self.spec().estimated_bytes()
    }
}

#[derive(Clone, Copy, Debug)]
struct AtlasAppendCursor {
    shard: usize,
    layer: u32,
    x: u32,
    y: u32,
    row_h: u32,
}

pub struct TextureAtlas {
    pub id: u64,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    pub bind_group: wgpu::BindGroup,
    pub shards: Vec<AtlasShard>,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub frames: Vec<AtlasFrame>,
    append_cursor: Option<AtlasAppendCursor>,
    streaming_cursor: Option<AtlasAppendCursor>,
}

#[derive(Clone, Debug)]
pub struct PreparedAtlasCell {
    pub orig_w: u32,
    pub orig_h: u32,
    pub frame_w: u32,
    pub frame_h: u32,
    pub cell_w: u32,
    pub cell_h: u32,
    pub cell_rgba: Vec<u8>,
}

impl PreparedAtlasCell {
    pub fn scale_offset(&self, offset_x: i16, offset_y: i16) -> (i16, i16) {
        (
            scale_offset_i16(offset_x, self.orig_w, self.frame_w),
            scale_offset_i16(offset_y, self.orig_h, self.frame_h),
        )
    }
}

pub fn atlas_max_cell_dim(device: &wgpu::Device) -> u32 {
    atlas_max_dim(device)
}

pub fn build_atlas_cell_rgba(img: &image::RgbaImage, max_dim: u32) -> PreparedAtlasCell {
    let orig_w = img.width().max(1);
    let orig_h = img.height().max(1);
    let limit = max_dim.max(1);
    let (frame_w, frame_h) = fit_frame_size_to_cell_limit(orig_w, orig_h, limit);
    let fitted_owned;
    let fitted = if (frame_w, frame_h) != (orig_w, orig_h) {
        fitted_owned = downsample_mip_level(img, frame_w, frame_h);
        &fitted_owned
    } else {
        img
    };
    let (cell_w, cell_h) = frame_cell_size(frame_w, frame_h);
    let mut cell_rgba = vec![0u8; (cell_w as usize) * (cell_h as usize) * 4];
    let mut col_scratch = Vec::new();
    blit_atlas_cell_into_page(&mut cell_rgba, cell_w, 0, 0, 0, fitted, &mut col_scratch);
    PreparedAtlasCell {
        orig_w,
        orig_h,
        frame_w,
        frame_h,
        cell_w,
        cell_h,
        cell_rgba,
    }
}

impl mandrake_view::billboard::SpriteAtlas for TextureAtlas {}

impl mandrake_view::billboard::SpriteFrames for TextureAtlas {
    fn frame(&self, index: usize) -> Option<&AtlasFrame> {
        self.frames.get(index)
    }
}

impl TextureAtlas {
    pub fn frame(&self, index: usize) -> Option<&AtlasFrame> {
        self.frames.get(index)
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    pub fn shard_bind_group(&self, shard: u32) -> &wgpu::BindGroup {
        self.shards
            .get(shard as usize)
            .map_or(&self.bind_group, |s| &s.bind_group)
    }

    pub fn shard_view(&self, shard: u32) -> &wgpu::TextureView {
        self.shards
            .get(shard as usize)
            .map_or(&self.view, |s| &s.view)
    }

    pub fn total_estimated_bytes(&self) -> u64 {
        self.shards.iter().map(AtlasShard::estimated_bytes).sum()
    }

    pub fn create_instance(
        &self,
        frame_index: usize,
        position: [f32; 3],
        world_scale: f32,
    ) -> Option<BillboardInstance> {
        self.create_instance_with_flip(frame_index, position, world_scale, false)
    }

    pub fn create_instance_with_world_size(
        &self,
        frame_index: usize,
        position: [f32; 3],
        size: [f32; 2],
        flip_x: bool,
    ) -> Option<BillboardInstance> {
        let frame = self.frame(frame_index)?;
        Some(BillboardInstance::from_atlas_frame(
            frame, position, size, flip_x,
        ))
    }

    pub fn create_instance_with_flip(
        &self,
        frame_index: usize,
        position: [f32; 3],
        world_scale: f32,
        flip_x: bool,
    ) -> Option<BillboardInstance> {
        let frame = self.frame(frame_index)?;
        let size = [
            (frame.width as f32 / 100.0) * world_scale,
            (frame.height as f32 / 100.0) * world_scale,
        ];
        Some(BillboardInstance::from_atlas_frame(
            frame, position, size, flip_x,
        ))
    }

    pub fn replace_frames_from_cell(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        cell: &PreparedAtlasCell,
        targets: &[(usize, (i16, i16))],
    ) -> usize {
        if targets.is_empty()
            || cell.cell_w == 0
            || cell.cell_h == 0
            || cell.cell_rgba.len() != (cell.cell_w as usize) * (cell.cell_h as usize) * 4
        {
            return 0;
        }
        let max_dim = atlas_max_dim(device);
        let max_layers = atlas_max_layers(device);
        let (cw, ch) = (cell.cell_w, cell.cell_h);
        if cw > max_dim || ch > max_dim {
            return 0;
        }

        let placed = if let Some(mut c) = self.streaming_cursor {
            let spec = self.shards[c.shard].spec();
            if c.x > 0 && c.x.saturating_add(cw) > spec.width {
                c.x = 0;
                c.y = c.y.saturating_add(c.row_h);
                c.row_h = 0;
            }
            if c.y.saturating_add(ch) > spec.height {
                c.layer = c.layer.saturating_add(1);
                c.x = 0;
                c.y = 0;
                c.row_h = 0;
            }
            if c.layer < spec.layers && cw <= spec.width && ch <= spec.height {
                let pos = (c.shard, c.layer, c.x, c.y, spec);
                c.x = c.x.saturating_add(cw);
                c.row_h = c.row_h.max(ch);
                self.streaming_cursor = Some(c);
                Some(pos)
            } else {
                None
            }
        } else {
            None
        };

        let (shard_idx, layer, px, py, spec) = match placed {
            Some(p) => p,
            None => {
                const STREAMING_SHARD_TARGET_BYTES: u64 = 64 * 1024 * 1024;
                let base_dim = 2048u32.min(max_dim);
                let shard_w = base_dim.max(cw).min(max_dim);
                let shard_h = base_dim.max(ch).min(max_dim);
                let layer_bytes = u64::from(shard_w)
                    .saturating_mul(u64::from(shard_h))
                    .saturating_mul(4);
                let layers = (STREAMING_SHARD_TARGET_BYTES / layer_bytes.max(1))
                    .clamp(1, u64::from(max_layers.min(8))) as u32;
                let spec = AtlasShardSpec {
                    width: shard_w,
                    height: shard_h,
                    layers,
                };
                let new_shard_idx = self.shards.len();
                let texture = create_atlas_texture(
                    device,
                    new_shard_idx,
                    spec.width,
                    spec.height,
                    spec.layers,
                );
                let shard = atlas_shard_from_texture(device, layout, &self.sampler, texture, spec);
                self.shards.push(shard);
                self.layers = self.layers.saturating_add(spec.layers);
                self.append_cursor = None;
                self.streaming_cursor = Some(AtlasAppendCursor {
                    shard: new_shard_idx,
                    layer: 0,
                    x: cw,
                    y: 0,
                    row_h: ch,
                });
                (new_shard_idx, 0, 0, 0, spec)
            }
        };

        let shard = &self.shards[shard_idx];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &shard.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: px,
                    y: py,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &cell.cell_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(cw * 4),
                rows_per_image: Some(ch),
            },
            wgpu::Extent3d {
                width: cw,
                height: ch,
                depth_or_array_layers: 1,
            },
        );

        let (ux, uy) = (px + 1, py + 1);
        let uv_min = [
            ux as f32 / spec.width as f32,
            uy as f32 / spec.height as f32,
        ];
        let uv_max = [
            (ux + cell.frame_w) as f32 / spec.width as f32,
            (uy + cell.frame_h) as f32 / spec.height as f32,
        ];
        for &(frame_idx, (off_x, off_y)) in targets {
            if let Some(frame) = self.frames.get_mut(frame_idx) {
                let (scaled_ox, scaled_oy) = cell.scale_offset(off_x, off_y);
                frame.uv_min = uv_min;
                frame.uv_max = uv_max;
                frame.width = cell.frame_w;
                frame.height = cell.frame_h;
                frame.offset_x = scaled_ox;
                frame.offset_y = scaled_oy;
                frame.layer = layer;
                frame.shard = shard_idx as u32;
            }
        }
        cell.cell_rgba.len()
    }
}

pub fn frame_to_rgba_image(frame: &BitmapFrame, palette: &[[u8; 4]]) -> image::RgbaImage {
    let width = frame.width.max(1) as u32;
    let height = frame.height.max(1) as u32;
    let mut img = image::RgbaImage::new(width, height);
    let zero_rgba = if (frame.flags & 0x0006) == 0 {
        image::Rgba([0, 0, 0, 255])
    } else {
        image::Rgba([0, 0, 0, 0])
    };

    let pixels = &frame.pixels;
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let palette_idx = if idx < pixels.len() { pixels[idx] } else { 0 };

            let rgba = if palette_idx == 0 {
                zero_rgba
            } else if let Some(col) = palette.get(palette_idx as usize) {
                image::Rgba([col[0], col[1], col[2], 255])
            } else {
                image::Rgba([palette_idx, palette_idx, palette_idx, 255])
            };

            img.put_pixel(x, y, rgba);
        }
    }

    img
}

#[cfg(target_arch = "wasm32")]
const WEB_UPLOAD_BYTES: usize = 16 << 20;

pub fn write_rgba8_rows(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    pixels: &[u8],
    width: u32,
    height: u32,
) {
    write_rgba8_rows_layer(queue, texture, 0, pixels, width, height);
}

pub fn write_rgba8_rows_layer(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    layer: u32,
    pixels: &[u8],
    width: u32,
    height: u32,
) {
    write_rgba8_rows_subrect(queue, texture, layer, 0, pixels, width, height);
}

fn write_rgba8_rows_subrect(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    layer: u32,
    y_offset: u32,
    pixels: &[u8],
    width: u32,
    height: u32,
) {
    if width == 0 || height == 0 {
        return;
    }
    let row = width as usize * 4;
    #[cfg(target_arch = "wasm32")]
    let strip = (WEB_UPLOAD_BYTES / row.max(1)).max(1) as u32;
    #[cfg(not(target_arch = "wasm32"))]
    let strip = height.max(1);
    let mut y = 0;
    while y < height {
        let rows = strip.min(height - y);
        let start = y as usize * row;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: y_offset + y,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels[start..start + rows as usize * row],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(rows),
            },
            wgpu::Extent3d {
                width,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        y += rows;
        #[cfg(target_arch = "wasm32")]
        queue.submit(std::iter::empty());
    }
}

pub fn create_texture_from_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    img: &image::RgbaImage,
    label: Option<&str>,
) -> (wgpu::Texture, wgpu::TextureView, wgpu::BindGroup) {
    let max_dim = device.limits().max_texture_dimension_2d.max(1);
    let fitted = clamp_rgba_image_to_limit(img, max_dim);
    if fitted.width() != img.width() || fitted.height() != img.height() {
        tracing::warn!(
            "Clamping sprite texture '{}' from {}x{} to {}x{} to fit max_texture_dimension_2d={}",
            label.unwrap_or("Sprite Texture"),
            img.width(),
            img.height(),
            fitted.width(),
            fitted.height(),
            max_dim,
        );
    }
    let width = fitted.width().max(1);
    let height = fitted.height().max(1);

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: label.or(Some("Sprite Texture")),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    if fitted.width() > 0 && fitted.height() > 0 {
        write_rgba8_rows(
            queue,
            &texture,
            fitted.as_raw(),
            fitted.width(),
            fitted.height(),
        );
    }

    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Sprite Sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Sprite Texture Bind Group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });

    (texture, view, bind_group)
}

pub fn create_atlas_from_collection(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    collection: &CollectionTag,
) -> TextureAtlas {
    let mut images = Vec::with_capacity(collection.frames.len());
    let mut offsets = Vec::with_capacity(collection.frames.len());

    for frame in &collection.frames {
        let img = frame_to_rgba_image(frame, collection.palette());
        images.push(img);
        offsets.push((frame.offset_x, frame.offset_y));
    }

    create_atlas_from_images_with_offsets(device, queue, layout, &images, &offsets)
}

pub fn create_atlas_from_images(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
) -> TextureAtlas {
    let dummy_offsets = vec![(0i16, 0i16); images.len()];
    create_atlas_from_images_with_offsets(device, queue, layout, images, &dummy_offsets)
}

pub fn build_atlas_pages(
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    max_dim: u32,
) -> (Vec<image::RgbaImage>, Vec<AtlasFrame>) {
    let layout = atlas_layout(&atlas_cell_sizes(images), max_dim);
    if layout.width > max_dim || layout.height > max_dim {
        tracing::error!(
            "Sprite atlas {}x{}x{} px exceeds the device's {} px texture limit",
            layout.width,
            layout.height,
            layout.layers,
            max_dim
        );
    }
    let (atlas_w, atlas_h) = (layout.width, layout.height);
    let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(); layout.layers as usize];
    for (idx, p) in layout.placements.iter().enumerate() {
        by_layer[p.layer as usize].push(idx);
    }
    let mut pages: Vec<image::RgbaImage> = (0..layout.layers)
        .map(|_| image::RgbaImage::new(atlas_w, atlas_h))
        .collect();
    pack_pages_into_buffers(&mut pages, atlas_w, atlas_h, images, &by_layer, |idx| {
        let p = layout.placements[idx];
        (p.x, p.y, p.width, p.height)
    });
    let frames = atlas_frames(images, offsets, &layout);
    (pages, frames)
}

fn atlas_cell_sizes(images: &[image::RgbaImage]) -> Vec<(u32, u32)> {
    images
        .iter()
        .map(|i| frame_cell_size(i.width().max(1), i.height().max(1)))
        .collect()
}

fn atlas_cell_image(img: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = (img.width().max(1), img.height().max(1));
    let (cw, ch) = frame_cell_size(w, h);
    let mut cell = image::RgbaImage::new(cw, ch);
    for (level, &(ox, oy)) in sprite_mip_chain(img)
        .iter()
        .zip(frame_level_offsets(w, h).iter())
    {
        image::imageops::replace(&mut cell, level, (ox + 1).into(), (oy + 1).into());
    }
    cell
}

fn atlas_frames(
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    layout: &AtlasLayout,
) -> Vec<AtlasFrame> {
    let (atlas_w, atlas_h) = (layout.width, layout.height);
    images
        .iter()
        .zip(layout.placements.iter())
        .enumerate()
        .map(|(idx, (img, p))| {
            let (x, y) = (p.x + 1, p.y + 1);
            let (w, h) = (img.width().max(1), img.height().max(1));
            let (off_x, off_y) = offsets.get(idx).copied().unwrap_or((0, 0));
            AtlasFrame {
                index: idx,
                uv_min: [x as f32 / atlas_w as f32, y as f32 / atlas_h as f32],
                uv_max: [
                    (x + w) as f32 / atlas_w as f32,
                    (y + h) as f32 / atlas_h as f32,
                ],
                width: w,
                height: h,
                offset_x: off_x,
                offset_y: off_y,
                layer: p.layer,
                shard: 0,
            }
        })
        .collect()
}

pub use mandrake_view::billboard::AtlasFrameRef;

fn identity_frame_refs(image_count: usize, offsets: &[(i16, i16)]) -> Vec<AtlasFrameRef> {
    (0..image_count)
        .map(|image_index| {
            let (offset_x, offset_y) = offsets.get(image_index).copied().unwrap_or((0, 0));
            AtlasFrameRef {
                image_index,
                offset_x,
                offset_y,
            }
        })
        .collect()
}

fn sharded_atlas_frames(
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    layout: &ShardedAtlasLayout,
) -> Vec<AtlasFrame> {
    let frame_refs = identity_frame_refs(images.len(), offsets);
    sharded_shared_atlas_frames(images, &frame_refs, layout)
}

fn sharded_shared_atlas_frames(
    images: &[image::RgbaImage],
    frame_refs: &[AtlasFrameRef],
    layout: &ShardedAtlasLayout,
) -> Vec<AtlasFrame> {
    frame_refs
        .iter()
        .enumerate()
        .map(|(idx, fref)| {
            let img = &images[fref.image_index];
            let p = layout.placements[fref.image_index];
            let spec = layout.shards[p.shard as usize];
            let (atlas_w, atlas_h) = (spec.width, spec.height);
            let (x, y) = (p.x + 1, p.y + 1);
            let (w, h) = (img.width().max(1), img.height().max(1));
            AtlasFrame {
                index: idx,
                uv_min: [x as f32 / atlas_w as f32, y as f32 / atlas_h as f32],
                uv_max: [
                    (x + w) as f32 / atlas_w as f32,
                    (y + h) as f32 / atlas_h as f32,
                ],
                width: w,
                height: h,
                offset_x: fref.offset_x,
                offset_y: fref.offset_y,
                layer: p.layer,
                shard: p.shard,
            }
        })
        .collect()
}

const LARGE_TEXTURE_LOG_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;

fn atlas_max_dim(device: &wgpu::Device) -> u32 {
    device
        .limits()
        .max_texture_dimension_2d
        .min(wgpu::Limits::default().max_texture_dimension_2d)
}

fn atlas_max_layers(device: &wgpu::Device) -> u32 {
    device
        .limits()
        .max_texture_array_layers
        .clamp(1, ATLAS_MAX_ARRAY_LAYERS)
}

fn scale_offset_i16(offset: i16, old_dim: u32, new_dim: u32) -> i16 {
    if old_dim == 0 || old_dim == new_dim {
        return offset;
    }
    let scaled = (f64::from(offset) * f64::from(new_dim) / f64::from(old_dim)).round();
    scaled.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

struct FittedAtlasInputs<'a> {
    images: Cow<'a, [image::RgbaImage]>,
    offsets: Cow<'a, [(i16, i16)]>,
}

struct FittedSharedAtlasInputs<'a> {
    images: Cow<'a, [image::RgbaImage]>,
    frame_refs: Cow<'a, [AtlasFrameRef]>,
}

fn fit_shared_atlas_images<'a>(
    images: &'a [image::RgbaImage],
    frame_refs: &'a [AtlasFrameRef],
    max_dim: u32,
) -> FittedSharedAtlasInputs<'a> {
    let limit = max_dim.max(1);
    let any_oversized = images.iter().any(|img| {
        let (cw, ch) = frame_cell_size(img.width().max(1), img.height().max(1));
        cw > limit || ch > limit
    });
    if !any_oversized {
        return FittedSharedAtlasInputs {
            images: Cow::Borrowed(images),
            frame_refs: Cow::Borrowed(frame_refs),
        };
    }
    let mut fitted_images = Vec::with_capacity(images.len());
    let mut dims = Vec::with_capacity(images.len());
    for (idx, img) in images.iter().enumerate() {
        let (w, h) = (img.width().max(1), img.height().max(1));
        let (dw, dh) = fit_frame_size_to_cell_limit(w, h, limit);
        dims.push(((w, h), (dw, dh)));
        if (dw, dh) != (w, h) {
            tracing::warn!(
                "Downscaling oversized atlas image {} from {}x{} to {}x{} to fit max_dim={}",
                idx,
                w,
                h,
                dw,
                dh,
                limit,
            );
            fitted_images.push(downsample_mip_level(img, dw, dh));
        } else {
            fitted_images.push(img.clone());
        }
    }
    let fitted_refs = frame_refs
        .iter()
        .map(|fref| {
            let ((w, h), (dw, dh)) = dims[fref.image_index];
            AtlasFrameRef {
                image_index: fref.image_index,
                offset_x: scale_offset_i16(fref.offset_x, w, dw),
                offset_y: scale_offset_i16(fref.offset_y, h, dh),
            }
        })
        .collect();
    FittedSharedAtlasInputs {
        images: Cow::Owned(fitted_images),
        frame_refs: Cow::Owned(fitted_refs),
    }
}

fn fit_atlas_images<'a>(
    images: &'a [image::RgbaImage],
    offsets: &'a [(i16, i16)],
    max_dim: u32,
) -> FittedAtlasInputs<'a> {
    let limit = max_dim.max(1);
    let any_oversized = images.iter().any(|img| {
        let (cw, ch) = frame_cell_size(img.width().max(1), img.height().max(1));
        cw > limit || ch > limit
    });
    if !any_oversized {
        return FittedAtlasInputs {
            images: Cow::Borrowed(images),
            offsets: Cow::Borrowed(offsets),
        };
    }
    let frame_refs = identity_frame_refs(images.len(), offsets);
    let fitted = fit_shared_atlas_images(images, &frame_refs, max_dim);
    let fitted_offsets = fitted
        .frame_refs
        .iter()
        .take(offsets.len())
        .map(|fref| (fref.offset_x, fref.offset_y))
        .collect();
    FittedAtlasInputs {
        images: Cow::Owned(fitted.images.into_owned()),
        offsets: Cow::Owned(fitted_offsets),
    }
}

pub fn grow_atlas_from_images_with_offsets(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    old: &TextureAtlas,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
) -> TextureAtlas {
    grow_atlas_from_images_with_offsets_with_budget(
        device,
        queue,
        layout,
        old,
        images,
        offsets,
        atlas_max_dim(device),
        ATLAS_SHARD_MAX_BYTES,
    )
}

pub fn grow_atlas_from_images_with_offsets_max_dim(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    old: &TextureAtlas,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    max_dim: u32,
) -> TextureAtlas {
    grow_atlas_from_images_with_offsets_with_budget(
        device,
        queue,
        layout,
        old,
        images,
        offsets,
        max_dim,
        ATLAS_SHARD_MAX_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn grow_atlas_from_images_with_offsets_with_budget(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    old: &TextureAtlas,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    max_dim: u32,
    max_shard_bytes: u64,
) -> TextureAtlas {
    let max_dim = max_dim.min(device.limits().max_texture_dimension_2d).max(1);
    let max_layers = atlas_max_layers(device);
    let fitted = fit_atlas_images(images, offsets, max_dim);
    let images = fitted.images.as_ref();
    let offsets = fitted.offsets.as_ref();

    let rebuild = || {
        create_atlas_from_images_with_offsets_with_budget(
            device,
            queue,
            layout,
            images,
            offsets,
            max_dim,
            max_shard_bytes,
        )
    };
    let kept = old.frames.len();
    let prefix = kept > 0
        && kept <= images.len()
        && !old.shards.is_empty()
        && old
            .frames
            .iter()
            .zip(images)
            .all(|(f, i)| (f.width, f.height) == (i.width().max(1), i.height().max(1)));
    if !prefix {
        return rebuild();
    }
    let sizes = atlas_cell_sizes(images);
    let old_specs: Vec<AtlasShardSpec> = old.shards.iter().map(AtlasShard::spec).collect();
    let Some(after) = grown_sharded_layout(
        &old_specs,
        &sizes,
        kept,
        max_dim,
        max_shard_bytes,
        max_layers,
    ) else {
        return rebuild();
    };

    let mut new_indices_per_shard: Vec<Vec<usize>> = vec![Vec::new(); after.shards.len()];
    for (offset, p) in after.placements[kept..].iter().enumerate() {
        new_indices_per_shard[p.shard as usize].push(kept + offset);
    }

    for (shard_idx, &spec) in after.shards.iter().enumerate() {
        if shard_idx < old.shards.len()
            && (!new_indices_per_shard[shard_idx].is_empty() || spec != old_specs[shard_idx])
            && !old.shards[shard_idx]
                .texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
        {
            return rebuild();
        }
    }

    let sampler = old.sampler.clone();
    let mut shards = Vec::with_capacity(after.shards.len());
    let mut upload_page: Option<image::RgbaImage> = None;

    for (shard_idx, &spec) in after.shards.iter().enumerate() {
        let new_indices = &new_indices_per_shard[shard_idx];
        if shard_idx < old.shards.len() {
            if new_indices.is_empty() && spec == old_specs[shard_idx] {
                shards.push(old.shards[shard_idx].clone());
                continue;
            }
            let old_shard = &old.shards[shard_idx];
            let texture =
                create_atlas_texture(device, shard_idx, spec.width, spec.height, spec.layers);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Atlas Shard Growth"),
            });
            encoder.copy_texture_to_texture(
                old_shard.texture.as_image_copy(),
                texture.as_image_copy(),
                wgpu::Extent3d {
                    width: old_shard.width,
                    height: old_shard.height,
                    depth_or_array_layers: old_shard.layers,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            let mut cell_buf = Vec::new();
            let mut col_scratch = Vec::new();
            for &img_idx in new_indices {
                let p = after.placements[img_idx];
                let img = &images[img_idx];
                let (cw, ch) = frame_cell_size(img.width().max(1), img.height().max(1));
                cell_buf.clear();
                cell_buf.resize(cw as usize * ch as usize * 4, 0);
                blit_atlas_cell_into_page(&mut cell_buf, cw, 0, 0, 0, img, &mut col_scratch);
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: p.x,
                            y: p.y,
                            z: p.layer,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &cell_buf,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cw * 4),
                        rows_per_image: Some(ch),
                    },
                    wgpu::Extent3d {
                        width: cw,
                        height: ch,
                        depth_or_array_layers: 1,
                    },
                );
            }
            if after.shards.len() > 1 || spec.estimated_bytes() > LARGE_TEXTURE_LOG_THRESHOLD_BYTES
            {
                queue.submit(std::iter::empty());
            }
            shards.push(atlas_shard_from_texture(
                device, layout, &sampler, texture, spec,
            ));
        } else {
            let shard = upload_atlas_shard(
                device,
                queue,
                layout,
                &sampler,
                shard_idx,
                spec,
                images,
                &after.placements,
                new_indices,
                after.shards.len() > 1,
                &mut upload_page,
            );
            shards.push(shard);
        }
    }

    let frames = sharded_atlas_frames(images, offsets, &after);
    let cursor = trailing_append_cursor(&after.shards, &after.placements);
    atlas_from_shards(sampler, shards, frames, cursor)
}

pub fn grow_atlas_append(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    old: Option<&TextureAtlas>,
    new_images: &[image::RgbaImage],
    new_offsets: &[(i16, i16)],
) -> TextureAtlas {
    grow_atlas_append_with_budget(
        device,
        queue,
        layout,
        old,
        new_images,
        new_offsets,
        atlas_max_dim(device),
        ATLAS_SHARD_MAX_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn grow_atlas_append_with_budget(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    old: Option<&TextureAtlas>,
    new_images: &[image::RgbaImage],
    new_offsets: &[(i16, i16)],
    max_dim: u32,
    max_shard_bytes: u64,
) -> TextureAtlas {
    let Some(old) = old.filter(|a| !a.frames.is_empty() && !a.shards.is_empty()) else {
        return create_atlas_from_images_with_offsets_with_budget(
            device,
            queue,
            layout,
            new_images,
            new_offsets,
            max_dim,
            max_shard_bytes,
        );
    };
    if new_images.is_empty() {
        return atlas_from_shards(
            old.sampler.clone(),
            old.shards.clone(),
            old.frames.clone(),
            old.append_cursor,
        );
    }

    let max_dim = max_dim.min(device.limits().max_texture_dimension_2d).max(1);
    let max_layers = atlas_max_layers(device);
    let fitted = fit_atlas_images(new_images, new_offsets, max_dim);
    let images = fitted.images.as_ref();
    let offsets = fitted.offsets.as_ref();
    let new_sizes = atlas_cell_sizes(images);

    let mut shard_specs: Vec<AtlasShardSpec> = old.shards.iter().map(AtlasShard::spec).collect();
    let old_shard_count = old.shards.len();
    let mut new_placements: Vec<ShardedAtlasPlacement> = Vec::with_capacity(new_sizes.len());

    let page_cap = ATLAS_PAGE_CAP.min(max_dim);
    let mut cursor = old.append_cursor.filter(|c| {
        c.shard < old_shard_count
            && shard_specs[c.shard].width <= page_cap
            && old.shards[c.shard]
                .texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
    });

    for (idx, &(w, h)) in new_sizes.iter().enumerate() {
        let placed_in_trailing = if let Some(c) = cursor.as_mut() {
            let shard_w = shard_specs[c.shard].width;
            let max_page_h = page_cap.max(shard_specs[c.shard].height);
            if w <= shard_w && h <= max_page_h {
                let mut x = c.x;
                let mut y = c.y;
                let mut row_h = c.row_h;
                let mut layer = c.layer;
                if x > 0 && x.saturating_add(w) > shard_w {
                    x = 0;
                    y = y.saturating_add(row_h);
                    row_h = 0;
                }
                if y > 0 && y.saturating_add(h) > max_page_h {
                    layer = layer.saturating_add(1);
                    x = 0;
                    y = 0;
                    row_h = 0;
                }
                let next_row_h = row_h.max(h);
                let next_h = shard_specs[c.shard]
                    .height
                    .max(y.saturating_add(next_row_h));
                let next_layers = shard_specs[c.shard].layers.max(layer.saturating_add(1));
                let next_spec = AtlasShardSpec {
                    width: shard_w,
                    height: next_h,
                    layers: next_layers,
                };
                if next_layers <= max_layers
                    && next_h <= max_dim
                    && next_spec.estimated_bytes() <= max_shard_bytes
                {
                    new_placements.push(ShardedAtlasPlacement {
                        shard: c.shard as u32,
                        layer,
                        x,
                        y,
                        width: w,
                        height: h,
                    });
                    c.layer = layer;
                    c.x = x.saturating_add(w);
                    c.y = y;
                    c.row_h = next_row_h;
                    shard_specs[c.shard] = next_spec;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };

        if !placed_in_trailing {
            let tail = sharded_atlas_layout_with_limits(
                &new_sizes[idx..],
                max_dim,
                max_shard_bytes,
                max_layers,
            );
            let base_shard = shard_specs.len();
            shard_specs.extend_from_slice(&tail.shards);
            for mut p in tail.placements {
                p.shard = p.shard.saturating_add(base_shard as u32);
                new_placements.push(p);
            }
            cursor = trailing_append_cursor(&shard_specs, &new_placements[idx..]);
            break;
        }
    }

    let mut new_indices_per_shard: Vec<Vec<usize>> = vec![Vec::new(); shard_specs.len()];
    for (offset, p) in new_placements.iter().enumerate() {
        new_indices_per_shard[p.shard as usize].push(offset);
    }

    let sampler = old.sampler.clone();
    let mut shards = Vec::with_capacity(shard_specs.len());
    let mut upload_page: Option<image::RgbaImage> = None;

    for (shard_idx, &spec) in shard_specs.iter().enumerate() {
        let new_indices = &new_indices_per_shard[shard_idx];
        if shard_idx < old_shard_count {
            let old_shard = &old.shards[shard_idx];
            if new_indices.is_empty() && spec == old_shard.spec() {
                shards.push(old_shard.clone());
                continue;
            }
            let texture =
                create_atlas_texture(device, shard_idx, spec.width, spec.height, spec.layers);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Atlas Shard Append Growth"),
            });
            encoder.copy_texture_to_texture(
                old_shard.texture.as_image_copy(),
                texture.as_image_copy(),
                wgpu::Extent3d {
                    width: old_shard.width,
                    height: old_shard.height,
                    depth_or_array_layers: old_shard.layers,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            let mut cell_buf = Vec::new();
            let mut col_scratch = Vec::new();
            for &img_idx in new_indices {
                let p = new_placements[img_idx];
                let img = &images[img_idx];
                let (cw, ch) = frame_cell_size(img.width().max(1), img.height().max(1));
                cell_buf.clear();
                cell_buf.resize(cw as usize * ch as usize * 4, 0);
                blit_atlas_cell_into_page(&mut cell_buf, cw, 0, 0, 0, img, &mut col_scratch);
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: p.x,
                            y: p.y,
                            z: p.layer,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &cell_buf,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cw * 4),
                        rows_per_image: Some(ch),
                    },
                    wgpu::Extent3d {
                        width: cw,
                        height: ch,
                        depth_or_array_layers: 1,
                    },
                );
            }
            if shard_specs.len() > 1 || spec.estimated_bytes() > LARGE_TEXTURE_LOG_THRESHOLD_BYTES {
                queue.submit(std::iter::empty());
            }
            shards.push(atlas_shard_from_texture(
                device, layout, &sampler, texture, spec,
            ));
        } else {
            let shard = upload_atlas_shard(
                device,
                queue,
                layout,
                &sampler,
                shard_idx,
                spec,
                images,
                &new_placements,
                new_indices,
                shard_specs.len() > 1,
                &mut upload_page,
            );
            shards.push(shard);
        }
    }

    let kept = old.frames.len();
    let mut frames = Vec::with_capacity(kept + images.len());
    for mut frame in old.frames.iter().cloned() {
        let shard_idx = frame.shard as usize;
        if shard_idx < old_shard_count {
            let old_h = old.shards[shard_idx].height;
            let new_h = shard_specs[shard_idx].height;
            if new_h != old_h {
                let y = (frame.uv_min[1] * old_h as f32).round() as u32;
                frame.uv_min[1] = y as f32 / new_h as f32;
                frame.uv_max[1] = (y + frame.height) as f32 / new_h as f32;
            }
        }
        frames.push(frame);
    }
    for (offset, (img, p)) in images.iter().zip(new_placements.iter()).enumerate() {
        let spec = shard_specs[p.shard as usize];
        let (atlas_w, atlas_h) = (spec.width, spec.height);
        let (x, y) = (p.x + 1, p.y + 1);
        let (w, h) = (img.width().max(1), img.height().max(1));
        let (off_x, off_y) = offsets.get(offset).copied().unwrap_or((0, 0));
        frames.push(AtlasFrame {
            index: kept + offset,
            uv_min: [x as f32 / atlas_w as f32, y as f32 / atlas_h as f32],
            uv_max: [
                (x + w) as f32 / atlas_w as f32,
                (y + h) as f32 / atlas_h as f32,
            ],
            width: w,
            height: h,
            offset_x: off_x,
            offset_y: off_y,
            layer: p.layer,
            shard: p.shard,
        });
    }

    atlas_from_shards(sampler, shards, frames, cursor)
}

fn trailing_append_cursor(
    shards: &[AtlasShardSpec],
    placements: &[ShardedAtlasPlacement],
) -> Option<AtlasAppendCursor> {
    let shard = shards.len().checked_sub(1)?;
    let spec = shards[shard];
    let last_layer = spec.layers.checked_sub(1)?;
    let mut max_y = 0u32;
    let mut found = false;
    for p in placements {
        if p.shard as usize == shard && p.layer == last_layer && (!found || p.y > max_y) {
            max_y = p.y;
            found = true;
        }
    }
    if !found {
        return Some(AtlasAppendCursor {
            shard,
            layer: last_layer,
            x: 0,
            y: 0,
            row_h: 0,
        });
    }
    let mut x_end = 0u32;
    let mut row_h = 0u32;
    for p in placements {
        if p.shard as usize == shard && p.layer == last_layer && p.y == max_y {
            x_end = x_end.max(p.x.saturating_add(p.width));
            row_h = row_h.max(p.height);
        }
    }
    Some(AtlasAppendCursor {
        shard,
        layer: last_layer,
        x: x_end,
        y: max_y,
        row_h,
    })
}

#[cfg(test)]
fn grown_layout(
    old_size: (u32, u32, u32),
    sizes: &[(u32, u32)],
    kept: usize,
    max_dim: u32,
) -> Option<AtlasLayout> {
    let before = atlas_layout(&sizes[..kept], max_dim);
    let after = atlas_layout(sizes, max_dim);
    let same = (before.width, before.height, before.layers) == old_size
        && after.width == before.width
        && after.height >= before.height
        && after.layers >= before.layers
        && after.width <= max_dim
        && after.height <= max_dim
        && after.placements[..kept] == before.placements[..];
    same.then_some(after)
}

fn grown_sharded_layout(
    old_shards: &[AtlasShardSpec],
    sizes: &[(u32, u32)],
    kept: usize,
    max_dim: u32,
    max_shard_bytes: u64,
    max_layers: u32,
) -> Option<ShardedAtlasLayout> {
    let before =
        sharded_atlas_layout_with_limits(&sizes[..kept], max_dim, max_shard_bytes, max_layers);
    let after = sharded_atlas_layout_with_limits(sizes, max_dim, max_shard_bytes, max_layers);
    let valid_shards = before.shards == old_shards
        && after.shards.len() >= before.shards.len()
        && after.placements[..kept] == before.placements[..kept]
        && before
            .shards
            .iter()
            .zip(&after.shards)
            .all(|(b, a)| a.width == b.width && a.height >= b.height && a.layers >= b.layers)
        && after
            .shards
            .iter()
            .all(|a| a.width <= max_dim && a.height <= max_dim && a.layers <= max_layers);
    valid_shards.then_some(after)
}

fn create_atlas_texture(
    device: &wgpu::Device,
    shard_index: usize,
    width: u32,
    height: u32,
    layers: u32,
) -> wgpu::Texture {
    let (w, h, l) = clamp_extent_to_limits(&device.limits(), width, height, layers);
    let est_bytes = u64::from(w)
        .saturating_mul(u64::from(h))
        .saturating_mul(u64::from(l))
        .saturating_mul(4);
    let label = format!("Atlas Sprite Texture (shard {shard_index})");
    if est_bytes > LARGE_TEXTURE_LOG_THRESHOLD_BYTES {
        tracing::info!(
            "Allocating large GPU texture '{}': {}x{}x{}, mips=1, format=Rgba8Unorm, est={:.1} MiB",
            label,
            w,
            h,
            l,
            est_bytes as f64 / (1024.0 * 1024.0),
        );
    }
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: l,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn create_atlas_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Atlas Sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

fn atlas_shard_from_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    texture: wgpu::Texture,
    spec: AtlasShardSpec,
) -> AtlasShard {
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Atlas Bind Group"),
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
    });
    #[allow(clippy::arc_with_non_send_sync)]
    let texture_guard = std::sync::Arc::new(OwnedTextureGuard(texture.clone()));
    AtlasShard {
        texture,
        _texture_guard: texture_guard,
        view,
        bind_group,
        width: spec.width.max(1),
        height: spec.height.max(1),
        layers: spec.layers.max(1),
    }
}

fn atlas_from_shards(
    sampler: wgpu::Sampler,
    shards: Vec<AtlasShard>,
    frames: Vec<AtlasFrame>,
    append_cursor: Option<AtlasAppendCursor>,
) -> TextureAtlas {
    let first = &shards[0];
    let total_layers: u32 = shards.iter().map(|s| s.layers).sum();
    TextureAtlas {
        id: next_atlas_id(),
        texture: first.texture.clone(),
        view: first.view.clone(),
        sampler,
        bind_group: first.bind_group.clone(),
        width: first.width,
        height: first.height,
        layers: total_layers.max(1),
        shards,
        frames,
        append_cursor,
        streaming_cursor: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_atlas_shard(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    shard_idx: usize,
    spec: AtlasShardSpec,
    images: &[image::RgbaImage],
    placements: &[ShardedAtlasPlacement],
    frame_indices: &[usize],
    multi_shard: bool,
    scratch_page: &mut Option<image::RgbaImage>,
) -> AtlasShard {
    let texture = create_atlas_texture(device, shard_idx, spec.width, spec.height, spec.layers);
    let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(); spec.layers as usize];
    for &idx in frame_indices {
        by_layer[placements[idx].layer as usize].push(idx);
    }

    let placement_of = |idx: usize| {
        let p = placements[idx];
        (p.x, p.y, p.width, p.height)
    };

    #[cfg(not(target_arch = "wasm32"))]
    let used_parallel = {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        if threads > 1 && should_parallel_pack(frame_indices, &placement_of) {
            let tasks = build_shard_band_tasks(&by_layer, spec.height, threads, &placement_of);
            if tasks.len() > 1 {
                let upload_lock = Mutex::new(());
                run_shard_band_tasks_parallel(
                    &tasks,
                    spec.width,
                    images,
                    threads,
                    &placement_of,
                    &|layer, y0, height, band| {
                        let _guard = upload_lock.lock().unwrap_or_else(|e| e.into_inner());
                        write_rgba8_rows_subrect(
                            queue, &texture, layer, y0, band, spec.width, height,
                        );
                    },
                );
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    #[cfg(target_arch = "wasm32")]
    let used_parallel = false;

    if !used_parallel {
        let (page, mut needs_zero) = match scratch_page {
            Some(buf) if buf.width() == spec.width && buf.height() == spec.height => (buf, true),
            slot => (
                slot.insert(image::RgbaImage::new(spec.width, spec.height)),
                false,
            ),
        };
        let mut col_scratch = Vec::new();
        for (layer, layer_indices) in by_layer.iter().enumerate() {
            if needs_zero {
                page.as_mut().fill(0);
            }
            for &idx in layer_indices {
                let (px, py, _, _) = placement_of(idx);
                blit_atlas_cell_into_page(
                    page.as_mut(),
                    spec.width,
                    0,
                    px,
                    py,
                    &images[idx],
                    &mut col_scratch,
                );
            }
            needs_zero = true;
            write_rgba8_rows_layer(
                queue,
                &texture,
                layer as u32,
                page.as_raw(),
                spec.width,
                spec.height,
            );
        }
    }
    if multi_shard || spec.estimated_bytes() > LARGE_TEXTURE_LOG_THRESHOLD_BYTES {
        queue.submit(std::iter::empty());
    }
    atlas_shard_from_texture(device, layout, sampler, texture, spec)
}

pub fn create_atlas_from_images_with_offsets(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
) -> TextureAtlas {
    create_atlas_from_images_with_offsets_with_budget(
        device,
        queue,
        layout,
        images,
        offsets,
        atlas_max_dim(device),
        ATLAS_SHARD_MAX_BYTES,
    )
}

pub fn create_atlas_from_images_with_offsets_max_dim(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    max_dim: u32,
) -> TextureAtlas {
    create_atlas_from_images_with_offsets_with_budget(
        device,
        queue,
        layout,
        images,
        offsets,
        max_dim,
        ATLAS_SHARD_MAX_BYTES,
    )
}

fn empty_texture_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
) -> TextureAtlas {
    let img = image::RgbaImage::new(1, 1);
    let (texture, view, bind_group) =
        create_texture_from_rgba(device, queue, layout, &img, Some("Empty Atlas"));
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    #[allow(clippy::arc_with_non_send_sync)]
    let texture_guard = std::sync::Arc::new(OwnedTextureGuard(texture.clone()));
    let shard = AtlasShard {
        texture: texture.clone(),
        _texture_guard: texture_guard,
        view: view.clone(),
        bind_group: bind_group.clone(),
        width: 1,
        height: 1,
        layers: 1,
    };
    TextureAtlas {
        id: next_atlas_id(),
        texture,
        view,
        sampler,
        bind_group,
        shards: vec![shard],
        width: 1,
        height: 1,
        layers: 1,
        frames: Vec::new(),
        append_cursor: None,
        streaming_cursor: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn pack_and_upload_sharded_images(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    max_dim: u32,
    max_shard_bytes: u64,
    max_layers: u32,
    on_progress: &mut dyn FnMut(usize, usize),
) -> (wgpu::Sampler, Vec<AtlasShard>, ShardedAtlasLayout) {
    let sharded = sharded_atlas_layout_with_limits(
        &atlas_cell_sizes(images),
        max_dim,
        max_shard_bytes,
        max_layers,
    );

    let mut per_shard: Vec<Vec<usize>> = vec![Vec::new(); sharded.shards.len()];
    for (idx, p) in sharded.placements.iter().enumerate() {
        per_shard[p.shard as usize].push(idx);
    }

    let sampler = create_atlas_sampler(device);
    let total_shards = sharded.shards.len();
    on_progress(0, total_shards);
    let mut shards = Vec::with_capacity(total_shards);
    let mut scratch_page: Option<image::RgbaImage> = None;
    let multi_shard = total_shards > 1;
    for (shard_idx, &spec) in sharded.shards.iter().enumerate() {
        shards.push(upload_atlas_shard(
            device,
            queue,
            layout,
            &sampler,
            shard_idx,
            spec,
            images,
            &sharded.placements,
            &per_shard[shard_idx],
            multi_shard,
            &mut scratch_page,
        ));
        on_progress(shard_idx + 1, total_shards);
    }
    (sampler, shards, sharded)
}

pub fn create_atlas_from_images_with_offsets_with_budget(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    offsets: &[(i16, i16)],
    max_dim: u32,
    max_shard_bytes: u64,
) -> TextureAtlas {
    if images.is_empty() {
        return empty_texture_atlas(device, queue, layout);
    }
    let frame_refs = identity_frame_refs(images.len(), offsets);
    create_atlas_from_shared_images_with_budget(
        device,
        queue,
        layout,
        images,
        &frame_refs,
        max_dim,
        max_shard_bytes,
    )
}

pub fn create_atlas_from_shared_images(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    frame_refs: &[AtlasFrameRef],
) -> TextureAtlas {
    create_atlas_from_shared_images_with_progress(
        device,
        queue,
        layout,
        images,
        frame_refs,
        &mut |_, _| {},
    )
}

pub fn create_atlas_from_shared_images_with_progress(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    frame_refs: &[AtlasFrameRef],
    on_progress: &mut dyn FnMut(usize, usize),
) -> TextureAtlas {
    create_atlas_from_shared_images_with_budget_and_progress(
        device,
        queue,
        layout,
        images,
        frame_refs,
        atlas_max_dim(device),
        ATLAS_SHARD_MAX_BYTES,
        on_progress,
    )
}

pub fn create_atlas_from_shared_images_with_budget(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    frame_refs: &[AtlasFrameRef],
    max_dim: u32,
    max_shard_bytes: u64,
) -> TextureAtlas {
    create_atlas_from_shared_images_with_budget_and_progress(
        device,
        queue,
        layout,
        images,
        frame_refs,
        max_dim,
        max_shard_bytes,
        &mut |_, _| {},
    )
}

#[allow(clippy::too_many_arguments)]
fn create_atlas_from_shared_images_with_budget_and_progress(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    images: &[image::RgbaImage],
    frame_refs: &[AtlasFrameRef],
    max_dim: u32,
    max_shard_bytes: u64,
    on_progress: &mut dyn FnMut(usize, usize),
) -> TextureAtlas {
    if images.is_empty() || frame_refs.is_empty() {
        return empty_texture_atlas(device, queue, layout);
    }

    let max_dim = max_dim.min(device.limits().max_texture_dimension_2d).max(1);
    let max_layers = atlas_max_layers(device);
    let fitted = fit_shared_atlas_images(images, frame_refs, max_dim);
    let images = fitted.images.as_ref();
    let frame_refs = fitted.frame_refs.as_ref();

    let (sampler, shards, sharded) = pack_and_upload_sharded_images(
        device,
        queue,
        layout,
        images,
        max_dim,
        max_shard_bytes,
        max_layers,
        on_progress,
    );

    let frames = sharded_shared_atlas_frames(images, frame_refs, &sharded);
    let cursor = trailing_append_cursor(&sharded.shards, &sharded.placements);
    let atlas = atlas_from_shards(sampler, shards, frames, cursor);
    if atlas.shards.len() > 1 {
        tracing::info!(
            "Packed sprite atlas across {} shards ({} total layers, {} unique images, {} frames, est={:.1} MiB total)",
            atlas.shards.len(),
            atlas.layers,
            images.len(),
            atlas.frames.len(),
            atlas.total_estimated_bytes() as f64 / (1024.0 * 1024.0),
        );
    }
    atlas
}

#[inline]
fn mip_axis(i: u32, dn: u32, sn: u32) -> (usize, usize, f32) {
    let s = ((i as f32 + 0.5) * sn as f32 / dn as f32 - 0.5).clamp(0.0, (sn - 1) as f32);
    let i0 = s.floor() as u32;
    (i0 as usize, (i0 + 1).min(sn - 1) as usize, s - i0 as f32)
}

#[allow(clippy::too_many_arguments)]
fn downsample_rect_into(
    src: &[u8],
    src_row_stride: usize,
    src_x_bytes: usize,
    sw: u32,
    sh: u32,
    dst: &mut [u8],
    dst_row_stride: usize,
    dst_x_bytes: usize,
    dw: u32,
    dh: u32,
    col_scratch: &mut Vec<(usize, usize, f32)>,
) {
    if sw == dw.saturating_mul(2) && sh == dh.saturating_mul(2) {
        let src_width_bytes = sw as usize * 4;
        let dst_width_bytes = dw as usize * 4;
        for y in 0..dh as usize {
            let r0 = &src[(y * 2) * src_row_stride + src_x_bytes..][..src_width_bytes];
            let r1 = &src[(y * 2 + 1) * src_row_stride + src_x_bytes..][..src_width_bytes];
            let out_row = &mut dst[y * dst_row_stride + dst_x_bytes..][..dst_width_bytes];
            for (px, (top_pair, bot_pair)) in out_row.as_chunks_mut::<4>().0.iter_mut().zip(
                r0.as_chunks::<8>()
                    .0
                    .iter()
                    .zip(r1.as_chunks::<8>().0.iter()),
            ) {
                for ch in 0..4 {
                    let sum = u16::from(top_pair[ch])
                        + u16::from(top_pair[ch + 4])
                        + u16::from(bot_pair[ch])
                        + u16::from(bot_pair[ch + 4])
                        + 2;
                    px[ch] = (sum >> 2) as u8;
                }
            }
        }
        return;
    }
    downsample_rect_general_into(
        src,
        src_row_stride,
        src_x_bytes,
        sw,
        sh,
        dst,
        dst_row_stride,
        dst_x_bytes,
        dw,
        dh,
        col_scratch,
    );
}

#[allow(clippy::too_many_arguments)]
fn downsample_rect_general_into(
    src: &[u8],
    src_row_stride: usize,
    src_x_bytes: usize,
    sw: u32,
    sh: u32,
    dst: &mut [u8],
    dst_row_stride: usize,
    dst_x_bytes: usize,
    dw: u32,
    dh: u32,
    col_scratch: &mut Vec<(usize, usize, f32)>,
) {
    col_scratch.clear();
    col_scratch.extend((0..dw).map(|x| mip_axis(x, dw, sw)));
    let src_width_bytes = sw as usize * 4;
    let dst_width_bytes = dw as usize * 4;
    for y in 0..dh {
        let (y0, y1, fy) = mip_axis(y, dh, sh);
        let r0 = &src[y0 * src_row_stride + src_x_bytes..][..src_width_bytes];
        let r1 = &src[y1 * src_row_stride + src_x_bytes..][..src_width_bytes];
        let out_row = &mut dst[y as usize * dst_row_stride + dst_x_bytes..][..dst_width_bytes];
        for (px, &(x0, x1, fx)) in out_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(col_scratch.iter())
        {
            for ch in 0..4 {
                let (a, b) = (r0[x0 * 4 + ch] as f32, r0[x1 * 4 + ch] as f32);
                let (c, d) = (r1[x0 * 4 + ch] as f32, r1[x1 * 4 + ch] as f32);
                let top = a + (b - a) * fx;
                let bottom = c + (d - c) * fx;
                px[ch] = (top + (bottom - top) * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn blit_rgba_clipped(
    page: &mut [u8],
    page_w: u32,
    page_h: u32,
    px: u32,
    rel_py: u32,
    src: &image::RgbaImage,
) {
    if px >= page_w || rel_py >= page_h {
        return;
    }
    let copy_w = src.width().min(page_w - px) as usize;
    let copy_h = src.height().min(page_h - rel_py) as usize;
    if copy_w == 0 || copy_h == 0 {
        return;
    }
    let page_row = page_w as usize * 4;
    let src_row = src.width() as usize * 4;
    let copy_bytes = copy_w * 4;
    let dst_x_bytes = px as usize * 4;
    let raw = src.as_raw();
    for y in 0..copy_h {
        let dst_start = (rel_py as usize + y) * page_row + dst_x_bytes;
        let src_start = y * src_row;
        page[dst_start..dst_start + copy_bytes]
            .copy_from_slice(&raw[src_start..src_start + copy_bytes]);
    }
}

fn blit_atlas_cell_into_page(
    page: &mut [u8],
    page_w: u32,
    page_y_offset: u32,
    px: u32,
    py: u32,
    img: &image::RgbaImage,
    col_scratch: &mut Vec<(usize, usize, f32)>,
) {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || page_w == 0 {
        return;
    }
    let page_row = page_w as usize * 4;
    let page_h = (page.len() / page_row) as u32;
    let (cw, ch) = frame_cell_size(w, h);
    let Some(rel_py) = py.checked_sub(page_y_offset) else {
        return;
    };
    if px.saturating_add(cw) > page_w || rel_py.saturating_add(ch) > page_h {
        let cell = atlas_cell_image(img);
        blit_rgba_clipped(page, page_w, page_h, px, rel_py, &cell);
        return;
    }

    let dst0_x_bytes = (px + 1) as usize * 4;
    let dst0_y = (rel_py + 1) as usize;
    let src_row = w as usize * 4;
    let raw = img.as_raw();
    for y in 0..h as usize {
        let dst_start = (dst0_y + y) * page_row + dst0_x_bytes;
        let src_start = y * src_row;
        page[dst_start..dst_start + src_row].copy_from_slice(&raw[src_start..src_start + src_row]);
    }

    if w == 1 && h == 1 {
        return;
    }

    let mip_x_bytes = (px + w + 2) as usize * 4;
    let mut prev_w = w;
    let mut prev_h = h;
    let mut prev_y_in_page = 0usize;
    let mut cur_oy = 0u32;
    let mut level_idx = 1usize;

    loop {
        let dw = (prev_w >> 1).max(1);
        let dh = (prev_h >> 1).max(1);
        let dst_y = (rel_py + cur_oy + 1) as usize;

        if level_idx == 1 {
            let dst_slice = &mut page[dst_y * page_row..];
            downsample_rect_into(
                raw,
                src_row,
                0,
                prev_w,
                prev_h,
                dst_slice,
                page_row,
                mip_x_bytes,
                dw,
                dh,
                col_scratch,
            );
        } else {
            let (upper, lower) = page.split_at_mut(dst_y * page_row);
            let src_slice = &upper[prev_y_in_page * page_row..];
            downsample_rect_into(
                src_slice,
                page_row,
                mip_x_bytes,
                prev_w,
                prev_h,
                lower,
                page_row,
                mip_x_bytes,
                dw,
                dh,
                col_scratch,
            );
        }

        prev_w = dw;
        prev_h = dh;
        prev_y_in_page = dst_y;
        cur_oy += dh + 1;
        level_idx += 1;
        if dw == 1 && dh == 1 {
            break;
        }
    }
}

#[cfg(any(not(target_arch = "wasm32"), test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct RowBandChunk {
    y_start: u32,
    y_end: u32,
    indices: Vec<usize>,
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn partition_row_bands(
    indices: &[usize],
    page_h: u32,
    max_chunks: usize,
    rect_of: impl Fn(usize) -> (u32, u32, u32),
) -> Vec<RowBandChunk> {
    if indices.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<(u32, u32, u64, usize)> = indices
        .iter()
        .map(|&idx| {
            let (y, w, h) = rect_of(idx);
            let y_start = y.min(page_h);
            let y_end = y.saturating_add(h).min(page_h).max(y_start);
            let work = u64::from(w.max(1)) * u64::from(h.max(1));
            (y_start, y_end, work, idx)
        })
        .collect();
    sorted.sort_unstable_by_key(|&(y_start, y_end, _, idx)| (y_start, y_end, idx));

    struct Band {
        y_start: u32,
        y_end: u32,
        work: u64,
        start: usize,
        end: usize,
    }

    let mut bands: Vec<Band> = Vec::new();
    for (i, &(y_start, y_end, work, _)) in sorted.iter().enumerate() {
        if let Some(last) = bands.last_mut()
            && y_start < last.y_end
        {
            last.y_end = last.y_end.max(y_end);
            last.work = last.work.saturating_add(work);
            last.end = i + 1;
        } else {
            bands.push(Band {
                y_start,
                y_end,
                work,
                start: i,
                end: i + 1,
            });
        }
    }

    let target_chunks = max_chunks.max(1).min(bands.len());
    if target_chunks <= 1 {
        let y_start = bands.first().map_or(0, |b| b.y_start);
        let y_end = bands.last().map_or(0, |b| b.y_end);
        return vec![RowBandChunk {
            y_start,
            y_end,
            indices: sorted.into_iter().map(|(_, _, _, idx)| idx).collect(),
        }];
    }

    let mut remaining_work: u64 = bands.iter().map(|b| b.work).sum();
    let mut remaining_chunks = target_chunks;
    let mut band_cursor = 0usize;
    let mut chunks = Vec::with_capacity(target_chunks);

    while band_cursor < bands.len() {
        let chunk_start = band_cursor;
        let mut chunk_end = band_cursor + 1;
        let mut chunk_work = bands[band_cursor].work;

        if remaining_chunks <= 1 {
            chunk_end = bands.len();
            chunk_work = remaining_work;
        } else {
            let target = remaining_work.div_ceil(remaining_chunks as u64);
            while chunk_end < bands.len() && chunk_work < target {
                let next_work = bands[chunk_end].work;
                if chunk_work + next_work > target
                    && (chunk_work + next_work - target) > (target - chunk_work)
                {
                    break;
                }
                chunk_work = chunk_work.saturating_add(next_work);
                chunk_end += 1;
            }
        }

        let y_start = bands[chunk_start].y_start;
        let y_end = bands[chunk_end - 1].y_end;
        let sorted_start = bands[chunk_start].start;
        let sorted_end = bands[chunk_end - 1].end;
        let chunk_indices = sorted[sorted_start..sorted_end]
            .iter()
            .map(|&(_, _, _, idx)| idx)
            .collect();
        chunks.push(RowBandChunk {
            y_start,
            y_end,
            indices: chunk_indices,
        });

        remaining_work = remaining_work.saturating_sub(chunk_work);
        remaining_chunks = remaining_chunks.saturating_sub(1);
        band_cursor = chunk_end;
    }

    chunks
}

#[cfg(test)]
fn pack_chunks_parallel(
    page: &mut [u8],
    page_w: u32,
    page_h: u32,
    needs_zero: bool,
    images: &[image::RgbaImage],
    chunks: &[RowBandChunk],
    placement_of: &(impl Fn(usize) -> (u32, u32, u32, u32) + Sync),
) {
    let row_bytes = page_w as usize * 4;
    let chunk_count = chunks.len();
    std::thread::scope(|scope| {
        let mut rest = page;
        let mut cursor_y = 0u32;
        for (i, chunk) in chunks.iter().enumerate() {
            let slice_y0 = cursor_y;
            let slice_y1 = if i + 1 == chunk_count {
                page_h
            } else {
                chunk.y_end.max(slice_y0).min(page_h)
            };
            let split_bytes = (slice_y1 - slice_y0) as usize * row_bytes;
            let (band, tail) = rest.split_at_mut(split_bytes);
            rest = tail;
            cursor_y = slice_y1;
            let indices = chunk.indices.as_slice();
            let mut work = move || {
                if needs_zero {
                    band.fill(0);
                }
                let mut col_scratch = Vec::new();
                for &idx in indices {
                    let (px, py, _, _) = placement_of(idx);
                    blit_atlas_cell_into_page(
                        band,
                        page_w,
                        slice_y0,
                        px,
                        py,
                        &images[idx],
                        &mut col_scratch,
                    );
                }
            };
            if i + 1 == chunk_count {
                work();
            } else {
                scope.spawn(work);
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_PACK_MIN_SPRITES: usize = 64;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_PACK_MIN_PIXELS: u64 = 1_048_576;

#[cfg(not(target_arch = "wasm32"))]
fn should_parallel_pack(
    indices: &[usize],
    placement_of: &(impl Fn(usize) -> (u32, u32, u32, u32) + Sync),
) -> bool {
    indices.len() >= PARALLEL_PACK_MIN_SPRITES
        || (indices.len() >= 8
            && indices
                .iter()
                .map(|&idx| {
                    let (_, _, w, h) = placement_of(idx);
                    u64::from(w) * u64::from(h)
                })
                .sum::<u64>()
                >= PARALLEL_PACK_MIN_PIXELS)
}

#[cfg(any(not(target_arch = "wasm32"), test))]
struct LayerBandTask {
    layer: u32,
    y0: u32,
    y1: u32,
    indices: Vec<usize>,
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn build_shard_band_tasks(
    by_layer: &[Vec<usize>],
    page_h: u32,
    max_chunks_per_layer: usize,
    placement_of: &(impl Fn(usize) -> (u32, u32, u32, u32) + Sync),
) -> Vec<LayerBandTask> {
    let mut tasks = Vec::new();
    for (layer, layer_indices) in by_layer.iter().enumerate() {
        if layer_indices.is_empty() {
            if page_h > 0 {
                tasks.push(LayerBandTask {
                    layer: layer as u32,
                    y0: 0,
                    y1: page_h,
                    indices: Vec::new(),
                });
            }
            continue;
        }
        let chunks = partition_row_bands(layer_indices, page_h, max_chunks_per_layer, |idx| {
            let (_, y, w, h) = placement_of(idx);
            (y, w, h)
        });
        let chunk_count = chunks.len();
        let mut cursor_y = 0u32;
        for (i, chunk) in chunks.into_iter().enumerate() {
            let y0 = cursor_y;
            let y1 = if i + 1 == chunk_count {
                page_h
            } else {
                chunk.y_end.max(y0).min(page_h)
            };
            cursor_y = y1;
            if y1 > y0 {
                tasks.push(LayerBandTask {
                    layer: layer as u32,
                    y0,
                    y1,
                    indices: chunk.indices,
                });
            }
        }
    }
    tasks
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn run_shard_band_tasks_parallel(
    tasks: &[LayerBandTask],
    page_w: u32,
    images: &[image::RgbaImage],
    threads: usize,
    placement_of: &(impl Fn(usize) -> (u32, u32, u32, u32) + Sync),
    on_band: &(impl Fn(u32, u32, u32, &[u8]) + Sync),
) {
    if tasks.is_empty() {
        return;
    }
    let row_bytes = page_w as usize * 4;
    let workers = threads.max(1).min(tasks.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let run_worker = || {
        let mut band_buf = Vec::new();
        let mut col_scratch = Vec::new();
        loop {
            let task_idx = next.fetch_add(1, Ordering::Relaxed);
            let Some(task) = tasks.get(task_idx) else {
                break;
            };
            let height = task.y1 - task.y0;
            let byte_len = height as usize * row_bytes;
            if band_buf.len() < byte_len {
                band_buf.resize(byte_len, 0);
            }
            let band = &mut band_buf[..byte_len];
            band.fill(0);
            for &idx in &task.indices {
                let (px, py, _, _) = placement_of(idx);
                blit_atlas_cell_into_page(
                    band,
                    page_w,
                    task.y0,
                    px,
                    py,
                    &images[idx],
                    &mut col_scratch,
                );
            }
            on_band(task.layer, task.y0, height, band);
        }
    };
    if workers <= 1 {
        run_worker();
        return;
    }
    std::thread::scope(|scope| {
        for _ in 1..workers {
            scope.spawn(run_worker);
        }
        run_worker();
    });
}

fn pack_pages_into_buffers(
    pages: &mut [image::RgbaImage],
    page_w: u32,
    page_h: u32,
    images: &[image::RgbaImage],
    by_layer: &[Vec<usize>],
    placement_of: impl Fn(usize) -> (u32, u32, u32, u32) + Sync,
) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let total_sprites: usize = by_layer.iter().map(Vec::len).sum();
        let should_parallel = threads > 1
            && (total_sprites >= PARALLEL_PACK_MIN_SPRITES
                || (total_sprites >= 8
                    && by_layer
                        .iter()
                        .flatten()
                        .map(|&idx| {
                            let (_, _, w, h) = placement_of(idx);
                            u64::from(w) * u64::from(h)
                        })
                        .sum::<u64>()
                        >= PARALLEL_PACK_MIN_PIXELS));
        if should_parallel {
            let row_bytes = page_w as usize * 4;
            let mut work_items: Vec<(u32, &mut [u8], Vec<usize>)> = Vec::new();
            for (page, layer_indices) in pages.iter_mut().zip(by_layer) {
                if layer_indices.is_empty() {
                    continue;
                }
                let chunks = partition_row_bands(layer_indices, page_h, threads, |idx| {
                    let (_, y, w, h) = placement_of(idx);
                    (y, w, h)
                });
                let chunk_count = chunks.len();
                let mut rest = page.as_mut();
                let mut cursor_y = 0u32;
                for (i, chunk) in chunks.into_iter().enumerate() {
                    let y0 = cursor_y;
                    let y1 = if i + 1 == chunk_count {
                        page_h
                    } else {
                        chunk.y_end.max(y0).min(page_h)
                    };
                    let split_bytes = (y1 - y0) as usize * row_bytes;
                    let (band, tail) = rest.split_at_mut(split_bytes);
                    rest = tail;
                    cursor_y = y1;
                    work_items.push((y0, band, chunk.indices));
                }
            }
            if work_items.len() > 1 {
                let workers = threads.min(work_items.len());
                let queue = Mutex::new(work_items.into_iter());
                let run_worker = || {
                    let mut col_scratch = Vec::new();
                    loop {
                        let next_item = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
                        let Some((y0, band, indices)) = next_item else {
                            break;
                        };
                        for idx in indices {
                            let (px, py, _, _) = placement_of(idx);
                            blit_atlas_cell_into_page(
                                band,
                                page_w,
                                y0,
                                px,
                                py,
                                &images[idx],
                                &mut col_scratch,
                            );
                        }
                    }
                };
                std::thread::scope(|scope| {
                    for _ in 1..workers {
                        scope.spawn(run_worker);
                    }
                    run_worker();
                });
                return;
            }
        }
    }

    let _ = page_h;
    let mut col_scratch = Vec::new();
    for (page, layer_indices) in pages.iter_mut().zip(by_layer) {
        for &idx in layer_indices {
            let (px, py, _, _) = placement_of(idx);
            blit_atlas_cell_into_page(
                page.as_mut(),
                page_w,
                0,
                px,
                py,
                &images[idx],
                &mut col_scratch,
            );
        }
    }
}

pub fn downsample_mip_level(src: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
    let (sw, sh) = (src.width().max(1), src.height().max(1));
    let (dw, dh) = (w.max(1), h.max(1));
    let mut dst = image::RgbaImage::new(dw, dh);
    let mut col_scratch = Vec::with_capacity(dw as usize);
    downsample_rect_into(
        src.as_raw(),
        sw as usize * 4,
        0,
        sw,
        sh,
        dst.as_mut(),
        dw as usize * 4,
        0,
        dw,
        dh,
        &mut col_scratch,
    );
    dst
}

pub fn sprite_mip_chain(img: &image::RgbaImage) -> Vec<image::RgbaImage> {
    let sizes = sprite_mip_sizes(img.width(), img.height());
    let mut chain = vec![img.clone()];
    for &(w, h) in &sizes[1..] {
        let next = downsample_mip_level(chain.last().unwrap(), w, h);
        chain.push(next);
    }
    chain
}

struct BillboardPipelines {
    pipeline: wgpu::RenderPipeline,
    pipeline_skip_fire: wgpu::RenderPipeline,
    multi_pipeline: wgpu::RenderPipeline,
    multi_pipeline_skip_fire: wgpu::RenderPipeline,
    reflection_pipeline: wgpu::RenderPipeline,
    soft_reflection_pipeline: wgpu::RenderPipeline,
    multi_reflection_pipeline: wgpu::RenderPipeline,
    multi_soft_reflection_pipeline: wgpu::RenderPipeline,
    interface_pipeline: wgpu::RenderPipeline,
    interface_format: wgpu::TextureFormat,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    multi_texture_bind_group_layout: wgpu::BindGroupLayout,
    default_texture_bind_group: wgpu::BindGroup,
}

pub struct BillboardRenderer {
    pub pipeline: wgpu::RenderPipeline,
    pub pipeline_skip_fire: wgpu::RenderPipeline,
    pub multi_pipeline: wgpu::RenderPipeline,
    pub multi_pipeline_skip_fire: wgpu::RenderPipeline,
    pub reflection_pipeline: wgpu::RenderPipeline,
    pub soft_reflection_pipeline: wgpu::RenderPipeline,
    pub multi_reflection_pipeline: wgpu::RenderPipeline,
    pub multi_soft_reflection_pipeline: wgpu::RenderPipeline,
    pub interface_pipeline: wgpu::RenderPipeline,
    pub interface_format: wgpu::TextureFormat,
    pub uniform_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
    pub multi_texture_bind_group_layout: wgpu::BindGroupLayout,
    pub default_texture_bind_group: wgpu::BindGroup,
    instance_buffer: GrowableGpuBuffer<BillboardInstance>,
    uploaded_instances: Vec<u8>,
    multi_bg_cache: Mutex<MultiShardLruCache<MultiShardCacheKey, wgpu::BindGroup>>,
}

impl BillboardRenderer {
    pub const BILLBOARD_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/filter_helpers.wgsl"),
        include_str!("../shaders/billboard_atlas_single.wgsl"),
        include_str!("../shaders/billboard.wgsl"),
        include_str!("../shaders/reflection_edge_fade.wgsl"),
        include_str!("../shaders/fog.wgsl")
    );

    pub const BILLBOARD_MULTI_SHADER_SRC: &'static str = concat!(
        include_str!("../shaders/scene_uniforms.wgsl"),
        include_str!("../shaders/filter_helpers.wgsl"),
        include_str!("../shaders/billboard_atlas_multi.wgsl"),
        include_str!("../shaders/billboard.wgsl"),
        include_str!("../shaders/reflection_edge_fade.wgsl"),
        include_str!("../shaders/fog.wgsl")
    );

    pub fn interface_view_format(target_format: wgpu::TextureFormat) -> wgpu::TextureFormat {
        target_format.remove_srgb_suffix()
    }

    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, config: &RenderPipelineConfig) -> Self {
        Self::with_interface_format(
            device,
            queue,
            config,
            Self::interface_view_format(config.target_format),
        )
    }

    pub(crate) fn single_texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Billboard Texture Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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
        })
    }

    pub(crate) fn multi_texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let mut multi_entries = Vec::with_capacity(MULTI_ATLAS_SLOTS + 2);
        for binding in 0..MULTI_ATLAS_SLOTS as u32 {
            multi_entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            });
        }
        multi_entries.push(wgpu::BindGroupLayoutEntry {
            binding: MULTI_ATLAS_SLOTS as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        multi_entries.push(wgpu::BindGroupLayoutEntry {
            binding: (MULTI_ATLAS_SLOTS + 1) as u32,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: core::num::NonZeroU64::new(core::mem::size_of::<
                    AtlasShardSlotsUniform,
                >() as u64),
            },
            count: None,
        });
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Billboard Multi-Shard Texture Bind Group Layout"),
            entries: &multi_entries,
        })
    }

    pub fn with_interface_format(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &RenderPipelineConfig,
        interface_format: wgpu::TextureFormat,
    ) -> Self {
        let uniform_bind_group_layout =
            crate::point_shadow::scene_uniform_bind_group_layout(device);
        let texture_bind_group_layout = Self::single_texture_bind_group_layout(device);
        let multi_texture_bind_group_layout = Self::multi_texture_bind_group_layout(device);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Billboard Pipeline Layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });
        let multi_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Billboard Multi-Shard Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&uniform_bind_group_layout),
                    Some(&multi_texture_bind_group_layout),
                ],
                immediate_size: 0,
            });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Billboard WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::BILLBOARD_SHADER_SRC.into()),
        });
        let multi_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Billboard Multi-Shard WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::BILLBOARD_MULTI_SHADER_SRC.into()),
        });

        let depth_stencil = config.depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });

        let sprite_entry = if interface_format.is_srgb() {
            "fs_main_srgb"
        } else {
            "fs_main"
        };
        let make_sprite_pipeline =
            |label, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, skip_fire: bool| {
                let constants: &[(&str, f64)] = if skip_fire {
                    &[("SKIP_FIRE_BILLBOARDS", 1.0)]
                } else {
                    &[]
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs_main"),
                        buffers: &[Some(BillboardInstance::desc())],
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants,
                            ..Default::default()
                        },
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(sprite_entry),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: interface_format,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: None,
                        unclipped_depth: false,
                        polygon_mode: wgpu::PolygonMode::Fill,
                        conservative: false,
                    },
                    depth_stencil: depth_stencil.clone(),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let pipeline = make_sprite_pipeline(
            "Billboard Render Pipeline",
            &pipeline_layout,
            &shader,
            false,
        );
        let pipeline_skip_fire = make_sprite_pipeline(
            "Billboard Render Pipeline (Skip Fire)",
            &pipeline_layout,
            &shader,
            true,
        );
        let multi_pipeline = make_sprite_pipeline(
            "Billboard Multi-Shard Render Pipeline",
            &multi_pipeline_layout,
            &multi_shader,
            false,
        );
        let multi_pipeline_skip_fire = make_sprite_pipeline(
            "Billboard Multi-Shard Render Pipeline (Skip Fire)",
            &multi_pipeline_layout,
            &multi_shader,
            true,
        );

        let category4_pipeline =
            |label, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, entry| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("vs_main"),
                        buffers: &[Some(BillboardInstance::desc())],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(entry),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: interface_format,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: None,
                        unclipped_depth: false,
                        polygon_mode: wgpu::PolygonMode::Fill,
                        conservative: false,
                    },
                    depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                        format,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let reflection_edge_bgl = crate::reflection_edge::ReflectionEdge::bind_group_layout(device);
        let soft_entry = if interface_format.is_srgb() {
            "fs_reflection_soft_srgb"
        } else {
            "fs_reflection_soft"
        };
        let reflection_pipeline = category4_pipeline(
            "Billboard Reflection Pipeline",
            &pipeline_layout,
            &shader,
            sprite_entry,
        );
        let soft_reflection_pipeline = category4_pipeline(
            "Billboard Soft Reflection Pipeline",
            &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Billboard Soft Reflection Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&uniform_bind_group_layout),
                    Some(&texture_bind_group_layout),
                    Some(&reflection_edge_bgl),
                ],
                immediate_size: 0,
            }),
            &shader,
            soft_entry,
        );
        let multi_reflection_pipeline = category4_pipeline(
            "Billboard Multi-Shard Reflection Pipeline",
            &multi_pipeline_layout,
            &multi_shader,
            sprite_entry,
        );
        let multi_soft_reflection_pipeline = category4_pipeline(
            "Billboard Multi-Shard Soft Reflection Pipeline",
            &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Billboard Multi-Shard Soft Reflection Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&uniform_bind_group_layout),
                    Some(&multi_texture_bind_group_layout),
                    Some(&reflection_edge_bgl),
                ],
                immediate_size: 0,
            }),
            &multi_shader,
            soft_entry,
        );

        let interface_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Billboard Interface Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_interface"),
                buffers: &[Some(BillboardInstance::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if interface_format.is_srgb() {
                    "fs_interface_srgb"
                } else {
                    "fs_interface"
                }),
                targets: &[Some(wgpu::ColorTargetState {
                    format: interface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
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

        let default_img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let (_tex, _view, default_texture_bind_group) = create_texture_from_rgba(
            device,
            queue,
            &texture_bind_group_layout,
            &default_img,
            Some("Default Billboard Texture"),
        );

        Self::with_pipelines(BillboardPipelines {
            pipeline,
            pipeline_skip_fire,
            multi_pipeline,
            multi_pipeline_skip_fire,
            reflection_pipeline,
            soft_reflection_pipeline,
            multi_reflection_pipeline,
            multi_soft_reflection_pipeline,
            interface_pipeline,
            interface_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            multi_texture_bind_group_layout,
            default_texture_bind_group,
        })
    }

    pub fn sharing_pipelines(&self, _device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        Self::with_pipelines(BillboardPipelines {
            pipeline: self.pipeline.clone(),
            pipeline_skip_fire: self.pipeline_skip_fire.clone(),
            multi_pipeline: self.multi_pipeline.clone(),
            multi_pipeline_skip_fire: self.multi_pipeline_skip_fire.clone(),
            reflection_pipeline: self.reflection_pipeline.clone(),
            soft_reflection_pipeline: self.soft_reflection_pipeline.clone(),
            multi_reflection_pipeline: self.multi_reflection_pipeline.clone(),
            multi_soft_reflection_pipeline: self.multi_soft_reflection_pipeline.clone(),
            interface_pipeline: self.interface_pipeline.clone(),
            interface_format: self.interface_format,
            uniform_bind_group_layout: self.uniform_bind_group_layout.clone(),
            texture_bind_group_layout: self.texture_bind_group_layout.clone(),
            multi_texture_bind_group_layout: self.multi_texture_bind_group_layout.clone(),
            default_texture_bind_group: self.default_texture_bind_group.clone(),
        })
    }

    fn with_pipelines(pipelines: BillboardPipelines) -> Self {
        let BillboardPipelines {
            pipeline,
            pipeline_skip_fire,
            multi_pipeline,
            multi_pipeline_skip_fire,
            reflection_pipeline,
            soft_reflection_pipeline,
            multi_reflection_pipeline,
            multi_soft_reflection_pipeline,
            interface_pipeline,
            interface_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            multi_texture_bind_group_layout,
            default_texture_bind_group,
        } = pipelines;

        Self {
            pipeline,
            pipeline_skip_fire,
            multi_pipeline,
            multi_pipeline_skip_fire,
            reflection_pipeline,
            soft_reflection_pipeline,
            multi_reflection_pipeline,
            multi_soft_reflection_pipeline,
            interface_pipeline,
            interface_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            multi_texture_bind_group_layout,
            default_texture_bind_group,
            instance_buffer: GrowableGpuBuffer::new(
                wgpu::BufferUsages::VERTEX,
                256,
                "Billboard Instance Buffer",
            ),
            uploaded_instances: Vec::new(),
            multi_bg_cache: Mutex::new(MultiShardLruCache::new(MULTI_SHARD_BG_CACHE_CAP)),
        }
    }

    pub fn multi_shard_bind_group(
        &self,
        device: &wgpu::Device,
        atlas: &TextureAtlas,
        team: Option<&TextureAtlas>,
        keys: [u32; MULTI_ATLAS_SLOTS],
    ) -> wgpu::BindGroup {
        let cache_key = MultiShardCacheKey {
            atlas_id: atlas.id,
            team_id: team.map(|t| t.id),
            keys,
        };
        let mut cache = self
            .multi_bg_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(bg) = cache.get_promote(&cache_key) {
            return bg;
        }
        let fallback_view = atlas.shard_view(0);
        let view_for_key = |key: u32| -> &wgpu::TextureView {
            if key == UNUSED_ATLAS_SLOT_KEY {
                return fallback_view;
            }
            let is_team = (key >> 9) != 0;
            let shard = key & 0x1ff;
            match (is_team, team) {
                (true, Some(team_atlas)) => team_atlas.shard_view(shard),
                _ => atlas.shard_view(shard),
            }
        };
        let views: [&wgpu::TextureView; MULTI_ATLAS_SLOTS] =
            core::array::from_fn(|i| view_for_key(keys[i]));
        let uniform = AtlasShardSlotsUniform { keys };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Billboard Multi-Shard Slots Uniform"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut entries = Vec::with_capacity(MULTI_ATLAS_SLOTS + 2);
        for (i, &view) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: MULTI_ATLAS_SLOTS as u32,
            resource: wgpu::BindingResource::Sampler(&atlas.sampler),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: (MULTI_ATLAS_SLOTS + 1) as u32,
            resource: uniform_buf.as_entire_binding(),
        });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Billboard Multi-Shard Texture Bind Group"),
            layout: &self.multi_texture_bind_group_layout,
            entries: &entries,
        });
        cache.insert(cache_key, bg.clone());
        bg
    }

    pub fn create_instance_buffer(
        device: &wgpu::Device,
        instances: &[BillboardInstance],
    ) -> wgpu::Buffer {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Billboard Instance Buffer"),
            contents: bytemuck::cast_slice(instances),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        })
    }

    pub fn upload_instances(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: &[BillboardInstance],
    ) -> wgpu::Buffer {
        if instances.is_empty() {
            let had_buffer = self.instance_buffer.buffer().is_some();
            if let Some(buf) = self.instance_buffer.ensure_capacity(device, 1) {
                if !had_buffer {
                    self.uploaded_instances.clear();
                }
                return buf.clone();
            }
        } else {
            let reallocating = self.instance_buffer.buffer().is_none()
                || instances.len() > self.instance_buffer.capacity();
            if reallocating {
                self.uploaded_instances.clear();
            }
            let bytes = bytemuck::cast_slice::<BillboardInstance, u8>(instances);
            let stride = core::mem::size_of::<BillboardInstance>();
            match billboard_diff_range(&self.uploaded_instances, bytes, stride) {
                None => {
                    if let Some(buf) = self.instance_buffer.buffer() {
                        return buf.clone();
                    }
                }
                Some(range) => {
                    if self
                        .instance_buffer
                        .upload_at(device, queue, range.start, &instances[range.clone()])
                        .is_some()
                        && let Some(buf) = self.instance_buffer.buffer()
                    {
                        let start_byte = range.start * stride;
                        let end_byte = range.end * stride;
                        if end_byte > self.uploaded_instances.len() {
                            self.uploaded_instances.resize(end_byte, 0);
                        }
                        self.uploaded_instances[start_byte..end_byte]
                            .copy_from_slice(&bytes[start_byte..end_byte]);
                        return buf.clone();
                    }
                    self.uploaded_instances.clear();
                }
            }
        }
        self.instance_buffer
            .ensure_capacity(device, 1)
            .expect("minimum billboard instance buffer")
            .clone()
    }

    pub fn render<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        uniform_bind_group: &'a wgpu::BindGroup,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        instance_buffer: &'a wgpu::Buffer,
        instance_count: u32,
    ) {
        if instance_count == 0 {
            return;
        }

        render_pass.set_pipeline(&self.pipeline);
        render_pass.set_bind_group(0, uniform_bind_group, &[]);
        let tex_bg = texture_bind_group.unwrap_or(&self.default_texture_bind_group);
        render_pass.set_bind_group(1, tex_bg, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, 0..instance_count);
    }

    pub fn render_range<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        uniform_bind_group: Option<&'a wgpu::BindGroup>,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        instance_buffer: &'a wgpu::Buffer,
        instances: core::ops::Range<u32>,
    ) {
        self.render_range_with_fire_skip(
            render_pass,
            uniform_bind_group,
            texture_bind_group,
            instance_buffer,
            instances,
            false,
        );
    }

    pub fn render_range_with_fire_skip<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        uniform_bind_group: Option<&'a wgpu::BindGroup>,
        texture_bind_group: Option<&'a wgpu::BindGroup>,
        instance_buffer: &'a wgpu::Buffer,
        instances: core::ops::Range<u32>,
        skip_fire: bool,
    ) {
        if instances.is_empty() {
            return;
        }
        render_pass.set_pipeline(if skip_fire {
            &self.pipeline_skip_fire
        } else {
            &self.pipeline
        });
        if let Some(scene) = uniform_bind_group {
            render_pass.set_bind_group(0, scene, &[]);
        }
        let tex_bg = texture_bind_group.unwrap_or(&self.default_texture_bind_group);
        render_pass.set_bind_group(1, tex_bg, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, instances);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_multi_range(
        &self,
        device: &wgpu::Device,
        render_pass: &mut wgpu::RenderPass<'_>,
        uniform_bind_group: Option<&wgpu::BindGroup>,
        atlas: &TextureAtlas,
        team: Option<&TextureAtlas>,
        keys: [u32; MULTI_ATLAS_SLOTS],
        instance_buffer: &wgpu::Buffer,
        instances: core::ops::Range<u32>,
        skip_fire: bool,
        bind_pipeline_and_vb: bool,
    ) {
        if instances.is_empty() {
            return;
        }
        if bind_pipeline_and_vb {
            render_pass.set_pipeline(if skip_fire {
                &self.multi_pipeline_skip_fire
            } else {
                &self.multi_pipeline
            });
            render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        }
        if let Some(scene) = uniform_bind_group {
            render_pass.set_bind_group(0, scene, &[]);
        }
        let tex_bg = self.multi_shard_bind_group(device, atlas, team, keys);
        render_pass.set_bind_group(1, &tex_bg, &[]);
        render_pass.draw(0..6, instances);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_multi_reflections(
        &self,
        device: &wgpu::Device,
        render_pass: &mut wgpu::RenderPass<'_>,
        uniform_bind_group: &wgpu::BindGroup,
        atlas: &TextureAtlas,
        team: Option<&TextureAtlas>,
        keys: [u32; MULTI_ATLAS_SLOTS],
        instance_buffer: &wgpu::Buffer,
        instances: core::ops::Range<u32>,
        soft_edge: Option<&wgpu::BindGroup>,
    ) {
        if instances.is_empty() {
            return;
        }
        match soft_edge {
            Some(edge) => {
                render_pass.set_pipeline(&self.multi_soft_reflection_pipeline);
                render_pass.set_bind_group(2, edge, &[]);
            }
            None => render_pass.set_pipeline(&self.multi_reflection_pipeline),
        }
        render_pass.set_bind_group(0, uniform_bind_group, &[]);
        let tex_bg = self.multi_shard_bind_group(device, atlas, team, keys);
        render_pass.set_bind_group(1, &tex_bg, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, instances);
    }

    pub fn render_reflections(
        &self,
        render_pass: &mut wgpu::RenderPass<'_>,
        uniform_bind_group: &wgpu::BindGroup,
        texture_bind_group: Option<&wgpu::BindGroup>,
        instance_buffer: &wgpu::Buffer,
        instances: core::ops::Range<u32>,
        soft_edge: Option<&wgpu::BindGroup>,
    ) {
        if instances.is_empty() {
            return;
        }
        match soft_edge {
            Some(edge) => {
                render_pass.set_pipeline(&self.soft_reflection_pipeline);
                render_pass.set_bind_group(2, edge, &[]);
            }
            None => render_pass.set_pipeline(&self.reflection_pipeline),
        }
        render_pass.set_bind_group(0, uniform_bind_group, &[]);
        let tex_bg = texture_bind_group.unwrap_or(&self.default_texture_bind_group);
        render_pass.set_bind_group(1, tex_bg, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, instances);
    }

    pub fn render_interface_range<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        uniform_bind_group: Option<&'a wgpu::BindGroup>,
        instance_buffer: &'a wgpu::Buffer,
        instances: core::ops::Range<u32>,
    ) {
        if instances.is_empty() {
            return;
        }
        render_pass.set_pipeline(&self.interface_pipeline);
        if let Some(scene) = uniform_bind_group {
            render_pass.set_bind_group(0, scene, &[]);
        }
        render_pass.set_bind_group(1, &self.default_texture_bind_group, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, instances);
    }

    pub fn render_interface<'a>(
        &'a self,
        render_pass: &mut wgpu::RenderPass<'a>,
        uniform_bind_group: &'a wgpu::BindGroup,
        instance_buffer: &'a wgpu::Buffer,
        instance_count: u32,
    ) {
        if instance_count == 0 {
            return;
        }

        render_pass.set_pipeline(&self.interface_pipeline);
        render_pass.set_bind_group(0, uniform_bind_group, &[]);
        render_pass.set_bind_group(1, &self.default_texture_bind_group, &[]);
        render_pass.set_vertex_buffer(0, instance_buffer.slice(..));
        render_pass.draw(0..6, 0..instance_count);
    }
}

fn billboard_diff_range(
    uploaded: &[u8],
    next: &[u8],
    stride: usize,
) -> Option<core::ops::Range<usize>> {
    if stride == 0 || next.is_empty() {
        return None;
    }
    let next_count = next.len() / stride;
    if next_count == 0 {
        return None;
    }
    if next.len() <= uploaded.len() && next == &uploaded[..next.len()] {
        return None;
    }
    let uploaded_count = uploaded.len() / stride;
    let common = next_count.min(uploaded_count);
    let first = (0..common)
        .find(|&i| {
            let s = i * stride;
            next[s..s + stride] != uploaded[s..s + stride]
        })
        .unwrap_or(common);
    if first >= next_count {
        return None;
    }
    let end = if next_count > uploaded_count {
        next_count
    } else {
        (first..next_count)
            .rev()
            .find(|&i| {
                let s = i * stride;
                next[s..s + stride] != uploaded[s..s + stride]
            })
            .map_or(first, |i| i + 1)
    };
    (first < end).then_some(first..end)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mip_level_by_rows_is_the_per_texel_sample() {
        fn per_texel(src: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
            let (sw, sh) = (src.width().max(1), src.height().max(1));
            let mut dst = image::RgbaImage::new(w.max(1), h.max(1));
            let axis = |i: u32, dn: u32, sn: u32| -> (u32, u32, f32) {
                let s =
                    ((i as f32 + 0.5) * sn as f32 / dn as f32 - 0.5).clamp(0.0, (sn - 1) as f32);
                let i0 = s.floor() as u32;
                (i0, (i0 + 1).min(sn - 1), s - i0 as f32)
            };
            for y in 0..dst.height() {
                let (y0, y1, fy) = axis(y, dst.height(), sh);
                for x in 0..dst.width() {
                    let (x0, x1, fx) = axis(x, dst.width(), sw);
                    let (a, b) = (src.get_pixel(x0, y0).0, src.get_pixel(x1, y0).0);
                    let (c, d) = (src.get_pixel(x0, y1).0, src.get_pixel(x1, y1).0);
                    let mut out = [0u8; 4];
                    for ch in 0..4 {
                        let top = a[ch] as f32 + (b[ch] as f32 - a[ch] as f32) * fx;
                        let bottom = c[ch] as f32 + (d[ch] as f32 - c[ch] as f32) * fx;
                        out[ch] = (top + (bottom - top) * fy).round().clamp(0.0, 255.0) as u8;
                    }
                    dst.put_pixel(x, y, image::Rgba(out));
                }
            }
            dst
        }
        for (w, h) in [
            (1, 1),
            (2, 1),
            (5, 3),
            (37, 64),
            (64, 37),
            (90, 71),
            (128, 128),
        ] {
            let img = image::RgbaImage::from_fn(w, h, |x, y| {
                let v = (x * 97 + y * 61 + w * 13) as u8;
                image::Rgba([
                    v,
                    v ^ 0x5a,
                    (x * y) as u8,
                    if (x + y) % 3 == 0 { 0 } else { 200 },
                ])
            });
            for &(lw, lh) in &super::sprite_mip_sizes(w, h)[1..] {
                assert_eq!(
                    super::downsample_mip_level(&img, lw, lh),
                    per_texel(&img, lw, lh),
                    "{w}x{h} to {lw}x{lh}"
                );
            }
        }
    }

    #[test]
    fn an_atlas_grows_in_place_until_it_widens() {
        let sizes: Vec<(u32, u32)> = (0..300u32)
            .map(|i| (20 + i % 37 * 7, 30 + i % 11 * 9))
            .collect();
        let old = super::atlas_layout(&sizes[..120], 8192);
        let grown = super::grown_layout(
            (old.width, old.height, old.layers),
            &sizes[..200],
            120,
            8192,
        )
        .unwrap();
        assert_eq!(grown.placements[..120], old.placements[..]);
        assert_eq!(grown, super::atlas_layout(&sizes[..200], 8192));
        assert!(
            super::grown_layout(
                (old.width, old.height + 1, old.layers),
                &sizes[..200],
                120,
                8192
            )
            .is_none()
        );
        let tall = vec![(1000u32, 300u32); 40];
        let narrow = super::atlas_layout(&tall[..3], 1024);
        let spilled = super::grown_layout(
            (narrow.width, narrow.height, narrow.layers),
            &tall[..5],
            3,
            1024,
        )
        .unwrap();
        assert_eq!(spilled.layers, 2);
        assert_eq!(spilled.placements[..3], narrow.placements[..]);
    }

    #[test]
    fn atlas_layout_widens_past_the_texture_limit() {
        let sizes = vec![(256u32, 300u32); 140];
        assert_eq!(super::pack_shelves(&sizes, 1024).height, 35 * 300);
        let l = super::atlas_layout(&sizes, 8192);
        assert_eq!((l.width, l.height, l.layers), (2048, 18 * 300, 1));
        assert!(
            l.placements
                .iter()
                .all(|p| p.x + p.width <= 2048 && p.y + p.height <= l.height && p.layer == 0)
        );
        let small = super::atlas_layout(&sizes[..8], 8192);
        assert_eq!((small.width, small.height, small.layers), (1024, 600, 1));
        let wide = super::atlas_layout(&[(1500, 10)], 8192);
        assert_eq!((wide.width, wide.layers), (1500, 1));
    }

    #[test]
    fn atlas_layout_packs_densely_past_the_texture_limit() {
        let sizes: Vec<(u32, u32)> = (0..64)
            .map(|i| if i % 2 == 0 { (2000, 1000) } else { (2000, 10) })
            .collect();
        assert_eq!(super::pack_shelves(&sizes, 8192).height, 16 * 1000);
        let l = super::atlas_layout(&sizes, 8192);
        assert_eq!((l.width, l.height, l.layers), (8000, 8 * 1000 + 8 * 10, 1));
        assert_eq!(l.placements.len(), sizes.len());
        for (i, p) in l.placements.iter().enumerate() {
            assert_eq!((p.width, p.height), sizes[i]);
            assert!(p.x + p.width <= l.width && p.y + p.height <= l.height && p.layer == 0);
            for p2 in &l.placements[..i] {
                assert!(
                    p.x + p.width <= p2.x
                        || p2.x + p2.width <= p.x
                        || p.y + p.height <= p2.y
                        || p2.y + p2.height <= p.y
                );
            }
        }
        let filled = super::pack_shelves_ffdh(&[(600, 500), (500, 400), (400, 20)], 1024);
        assert_eq!(
            filled.placements,
            vec![
                AtlasPlacement {
                    x: 0,
                    y: 0,
                    width: 600,
                    height: 500,
                    layer: 0,
                },
                AtlasPlacement {
                    x: 0,
                    y: 500,
                    width: 500,
                    height: 400,
                    layer: 0,
                },
                AtlasPlacement {
                    x: 600,
                    y: 0,
                    width: 400,
                    height: 20,
                    layer: 0,
                },
            ]
        );
        assert_eq!(filled.height, 900);
    }

    #[test]
    fn atlas_layout_spills_into_multiple_pages_within_max_dim() {
        let sizes = vec![(64u32, 64u32); 37];
        let l = super::atlas_layout(&sizes, 256);
        assert_eq!(l.width, 256);
        assert_eq!(l.height, 256);
        assert_eq!(l.layers, 3);
        assert_eq!(l.placements.len(), 37);
        for (i, p) in l.placements.iter().enumerate() {
            assert_eq!((p.width, p.height), (64, 64));
            assert!(p.x + p.width <= 256 && p.y + p.height <= 256);
            assert!(p.layer < l.layers);
            for p2 in &l.placements[..i] {
                if p.layer == p2.layer {
                    assert!(
                        p.x + p.width <= p2.x
                            || p2.x + p2.width <= p.x
                            || p.y + p.height <= p2.y
                            || p2.y + p2.height <= p.y
                    );
                }
            }
        }
        assert_eq!(l.placements[0].layer, 0);
        assert_eq!(l.placements[15].layer, 0);
        assert_eq!(l.placements[16].layer, 1);
        assert_eq!(l.placements[32].layer, 2);

        let opaque = |w, h, c: u8| image::RgbaImage::from_pixel(w, h, image::Rgba([c, c, c, 255]));
        let images: Vec<_> = (0..25u8).map(|i| opaque(40, 40, 50 + i * 5)).collect();
        let (pages, frames) = build_atlas_pages(&images, &[], 256);
        assert!(pages.len() >= 2);
        assert!(pages.iter().all(|p| p.width() <= 256 && p.height() <= 256));
        assert!(frames.iter().any(|f| f.layer == 0));
        assert!(frames.iter().any(|f| f.layer >= 1));
        for (f, img) in frames.iter().zip(&images) {
            let page = &pages[f.layer as usize];
            let x0 = (f.uv_min[0] * page.width() as f32).round() as u32;
            let y0 = (f.uv_min[1] * page.height() as f32).round() as u32;
            assert_eq!(page.get_pixel(x0, y0), img.get_pixel(0, 0));
            assert_eq!(page.get_pixel(x0 - 1, y0 - 1).0, [0, 0, 0, 0]);
        }
    }

    #[test]
    fn grown_layout_and_gpu_atlas_grow_across_page_boundaries() {
        let sizes = vec![(64u32, 64u32); 37];
        let p1 = super::atlas_layout(&sizes[..12], 256);
        assert_eq!((p1.width, p1.height, p1.layers), (256, 192, 1));
        let p2 =
            super::grown_layout((p1.width, p1.height, p1.layers), &sizes[..20], 12, 256).unwrap();
        assert_eq!((p2.width, p2.height, p2.layers), (256, 256, 2));
        assert_eq!(p2.placements[..12], p1.placements[..]);
        assert_eq!(p2, super::atlas_layout(&sizes[..20], 256));

        let p3 =
            super::grown_layout((p2.width, p2.height, p2.layers), &sizes[..37], 20, 256).unwrap();
        assert_eq!((p3.width, p3.height, p3.layers), (256, 256, 3));
        assert_eq!(p3.placements[..20], p2.placements[..]);
        assert_eq!(p3, super::atlas_layout(&sizes[..37], 256));
    }

    #[test]
    fn billboard_instance_layer_survives_shade_reflection_and_submerged() {
        let frame = AtlasFrame {
            index: 7,
            uv_min: [0.1, 0.2],
            uv_max: [0.3, 0.4],
            width: 32,
            height: 32,
            offset_x: 16,
            offset_y: 32,
            layer: 3,
            shard: 5,
        };
        let base = BillboardInstance::from_atlas_frame(&frame, [1.0, 0.5, 2.0], [1.0, 1.0], false);
        assert_eq!(base.layer(), 3);
        assert_eq!(base.atlas_shard(), 5);
        let shaded = base.with_shade([63, 10, 20, 30, 40, 50, 60, 70]);
        assert_eq!(shaded.layer(), 3);
        assert_eq!(shaded.atlas_shard(), 5);
        let refl = base.reflection(0.0, 0.0, true, [63, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(refl.layer(), 3);
        assert_eq!(refl.atlas_shard(), 5);
        let sub = base.with_media_clip(0.0).submerged_copy(0xe000);
        assert_eq!(sub.layer(), 3);
        assert_eq!(sub.atlas_shard(), 5);
    }

    use super::*;
    use mandrake_view::selection::PixelRect;

    #[test]
    fn sprite_quad_growth_truncates_and_clips() {
        assert_eq!(sprite_quad_growth(266, 10), 13);
        assert_eq!(sprite_quad_growth(-170, 17), -5);
        assert_eq!(sprite_quad_growth(291, 27), 5);
        assert!((sprite_growth_cells(266.0 / 512.0, 10) * 512.0 - 13.0).abs() < 1e-3);
        let q = engine_sprite_quad([0, 170, 200, 0], [120, -32768], (20, 17), 0);
        assert_eq!((q[0].x, q[0].y, q[1].y, q[2].x), (-5, 120, -5, 205));
        let (v0, dv) = sprite_border_uv(17);
        assert!((q[0].v - (v0 + dv * 50.0 / 170.0)).abs() < 1e-6);
        assert!((q[1].v - (v0 + dv)).abs() < 1e-6);
        let q = engine_sprite_quad([0, 170, 200, 0], [172, -32768], (20, 17), 0);
        assert_eq!(q[0].y, 172);
        assert!((q[0].v - v0).abs() < 1e-6);
    }

    #[test]
    fn atlas_frames_have_transparent_rings_and_mip_columns() {
        assert_eq!(
            sprite_mip_sizes(20, 17),
            vec![(20, 17), (10, 8), (5, 4), (2, 2), (1, 1)]
        );
        assert_eq!(sprite_mip_sizes(96, 3).len(), 7);
        assert_eq!(sprite_mip_sizes(1, 1), vec![(1, 1)]);
        assert_eq!(
            frame_level_offsets(20, 17),
            vec![(0, 0), (21, 0), (21, 9), (21, 14), (21, 17)]
        );
        assert_eq!(frame_cell_size(20, 17), (20 + 10 + 3, 17 + 1 + 2));
        let opaque = |w, h, c: u8| image::RgbaImage::from_pixel(w, h, image::Rgba([c, c, c, 255]));
        let images = vec![
            opaque(20, 17, 200),
            opaque(7, 30, 100),
            opaque(1, 1, 50),
            opaque(64, 2, 10),
        ];
        let (pages, frames) = build_atlas_pages(&images, &[], 8192);
        assert_eq!(pages.len(), 1);
        let atlas = &pages[0];
        let mut owner = vec![usize::MAX; (atlas.width() * atlas.height()) as usize];
        for (f, img) in frames.iter().zip(images.iter()) {
            let x0 = (f.uv_min[0] * atlas.width() as f32).round() as u32;
            let y0 = (f.uv_min[1] * atlas.height() as f32).round() as u32;
            assert_eq!((f.width, f.height), img.dimensions());
            for (&(lw, lh), &(ox, oy)) in sprite_mip_sizes(f.width, f.height)
                .iter()
                .zip(frame_level_offsets(f.width, f.height).iter())
            {
                let (lx, ly) = (x0 + ox, y0 + oy);
                for y in ly - 1..ly + lh + 1 {
                    for x in lx - 1..lx + lw + 1 {
                        let inside = x >= lx && x < lx + lw && y >= ly && y < ly + lh;
                        let p = atlas.get_pixel(x, y).0;
                        if inside {
                            assert_eq!(p[3], 255, "frame {} level texel {x},{y}", f.index);
                            let o = &mut owner[(y * atlas.width() + x) as usize];
                            assert_eq!(*o, usize::MAX, "overlap at {x},{y}");
                            *o = f.index;
                        } else {
                            assert_eq!(p, [0, 0, 0, 0], "ring texel {x},{y} of frame {}", f.index);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn mip_levels_follow_the_linear_blit() {
        let mut img = image::RgbaImage::new(4, 2);
        img.put_pixel(0, 0, image::Rgba([200, 100, 0, 255]));
        let l1 = downsample_mip_level(&img, 2, 1);
        assert_eq!(l1.get_pixel(0, 0).0, [50, 25, 0, 64]);
        assert_eq!(l1.get_pixel(1, 0).0, [0, 0, 0, 0]);
        let mut row = image::RgbaImage::new(3, 1);
        row.put_pixel(1, 0, image::Rgba([90, 90, 90, 255]));
        assert_eq!(
            downsample_mip_level(&row, 1, 1).get_pixel(0, 0).0,
            [90, 90, 90, 255]
        );
        let mut five = image::RgbaImage::new(5, 1);
        five.put_pixel(1, 0, image::Rgba([100, 100, 100, 255]));
        assert_eq!(
            downsample_mip_level(&five, 2, 1).get_pixel(0, 0).0,
            [75, 75, 75, 191]
        );
        assert_eq!(sprite_mip_chain(&five).len(), 3);
    }

    #[test]
    fn test_order_for_sprite_pass_groups_and_sorts_back_to_front() {
        let sprite = |z: f32| {
            BillboardInstance::new([0.0, 0.0, z], [1.0, 1.0], [0.0; 2], [1.0; 2])
                .with_screen_aligned(true)
        };
        let band = BillboardInstance::screen_overlay_rect(
            PixelRect::new(0, 0, 1, 1),
            [1.0, 1.0, 0.0, 1.0],
        );
        let mut list = vec![band, sprite(-2.0), sprite(-9.0), sprite(-5.0)];
        let order = order_for_sprite_pass(&mut list, [0.0; 3], [0.0, 0.0, -1.0]);
        assert_eq!(order.sorted, 0..3);
        assert_eq!(order.overlay, 3..4);
        assert_eq!(order.keys, [9.0, 5.0, 2.0]);
        assert_eq!(order.interface, [false; 3]);
        let zs: Vec<f32> = list[0..3].iter().map(|i| i.position[2]).collect();
        assert_eq!(zs, [-9.0, -5.0, -2.0]);
        assert_eq!(
            list[3].flags,
            BILLBOARD_FLAG_INTERFACE_RECT | BILLBOARD_FLAG_SCREEN_OVERLAY
        );
    }

    #[test]
    fn test_order_for_sprite_pass_interleaves_object_overlays() {
        let sprite = |z: f32| {
            BillboardInstance::new([0.0, 0.0, z], [1.0, 1.0], [0.0; 2], [1.0; 2])
                .with_screen_aligned(true)
        };
        let rect = |z: f32, x: i32| {
            BillboardInstance::interface_rect(
                [0.0, 0.0, z],
                PixelRect::new(x, 0, x + 1, 1),
                [1.0, 1.0, 0.0, 1.0],
            )
        };
        let band = BillboardInstance::screen_overlay_rect(
            PixelRect::new(5, 5, 50, 50),
            [1.0, 1.0, 0.0, 0.5],
        );
        let mut list = vec![
            sprite(-2.0),
            rect(-2.0, 1),
            rect(-2.0, 2),
            sprite(-5.0),
            sprite(-8.0),
            rect(-8.0, 3),
            band,
        ];
        let order = order_for_sprite_pass(&mut list, [0.0; 3], [0.0, 0.0, -1.0]);
        assert_eq!(order.sorted, 0..6);
        assert_eq!(order.overlay, 6..7);
        assert_eq!(order.interface, [false, true, false, false, true, true]);
        let seq: Vec<(f32, bool)> = list[..6]
            .iter()
            .map(|i| (i.position[2], i.is_interface_rect()))
            .collect();
        assert_eq!(
            seq,
            [
                (-8.0, false),
                (-8.0, true),
                (-5.0, false),
                (-2.0, false),
                (-2.0, true),
                (-2.0, true)
            ]
        );
        assert_eq!((list[4].uv_min[0], list[5].uv_min[0]), (1.0, 2.0));

        let steps = sprite_category_steps(&list, &order, &[]);
        assert_eq!(
            steps,
            [
                SpriteStep::Billboards(0..1),
                SpriteStep::Interface(1..2),
                SpriteStep::Billboards(2..4),
                SpriteStep::Interface(4..6),
                SpriteStep::Interface(6..7),
            ]
        );
    }

    #[test]
    fn test_sprite_category_steps_keep_overlays_with_their_sprite() {
        let sprite = |z: f32| {
            BillboardInstance::new([0.0, 0.0, z], [1.0, 1.0], [0.0; 2], [1.0; 2])
                .with_screen_aligned(true)
        };
        let rect = |z: f32| {
            BillboardInstance::interface_rect([0.0, 0.0, z], PixelRect::new(0, 0, 1, 1), [1.0; 4])
        };
        let arrow = BillboardInstance::facing_arrow([0.0; 3], 0.0, [1.0; 4]);
        let mut list = vec![sprite(-6.0), rect(-6.0), sprite(-3.0), rect(-3.0), arrow];
        let order = order_for_sprite_pass(&mut list, [0.0; 3], [0.0, 0.0, -1.0]);
        let steps = sprite_category_steps(&list, &order, &[7.0, 6.0, 4.0, 1.0]);
        assert_eq!(
            steps,
            [
                SpriteStep::Triangles(0..2),
                SpriteStep::Billboards(0..1),
                SpriteStep::Interface(1..2),
                SpriteStep::Triangles(2..3),
                SpriteStep::Billboards(2..3),
                SpriteStep::Interface(3..4),
                SpriteStep::Triangles(3..4),
                SpriteStep::Billboards(4..5),
            ]
        );
    }

    #[test]
    fn test_merge_sprite_steps_only_moves_triangles_over_disjoint_billboards() {
        let vp = crate::camera::Mat4::perspective_rh_zo(1.0, 1.0, 0.1, 100.0);
        let sprite = |x: f32, z: f32| {
            BillboardInstance::new([x, 0.0, z], [0.2, 0.2], [0.0; 2], [1.0; 2])
                .with_screen_aligned(true)
        };
        let list = [sprite(-2.0, -6.0), sprite(2.0, -5.0), sprite(-2.0, -4.0)];
        let steps = || {
            vec![
                SpriteStep::Triangles(0..1),
                SpriteStep::Billboards(0..1),
                SpriteStep::Triangles(1..2),
                SpriteStep::Billboards(1..2),
                SpriteStep::Triangles(2..3),
                SpriteStep::Billboards(2..3),
            ]
        };
        let right = [0.5, -0.1, 0.6, 0.1];
        let left = [-0.6, -0.1, -0.5, 0.1];
        let bounds = |r: core::ops::Range<u32>| Some(if r.start == 2 { left } else { right });
        assert!(list[0].screen_bounds(&vp).unwrap()[2] < 0.0);
        assert!(list[1].screen_bounds(&vp).unwrap()[0] > 0.0);
        assert_eq!(
            merge_sprite_steps(steps(), &list, &vp, bounds),
            [
                SpriteStep::Triangles(0..2),
                SpriteStep::Billboards(0..2),
                SpriteStep::Triangles(2..3),
                SpriteStep::Billboards(2..3),
            ]
        );
        let all_right = |_: core::ops::Range<u32>| Some(right);
        assert_eq!(
            merge_sprite_steps(steps(), &list, &vp, all_right),
            [
                SpriteStep::Triangles(0..2),
                SpriteStep::Billboards(0..2),
                SpriteStep::Triangles(2..3),
                SpriteStep::Billboards(2..3),
            ]
        );
        assert_eq!(merge_sprite_steps(steps(), &list, &vp, |_| None), steps());
        let with_interface = vec![
            SpriteStep::Triangles(0..1),
            SpriteStep::Interface(0..1),
            SpriteStep::Triangles(1..2),
        ];
        assert_eq!(
            merge_sprite_steps(with_interface.clone(), &list, &vp, bounds),
            with_interface
        );
    }

    #[test]
    fn test_screen_bounds_hold_the_sprite_quad() {
        let (cam, mut sprite) = reference_sprite();
        let vp = cam.view_proj_matrix(16.0 / 9.0);
        let (right, up, _) = cam.view_axes();
        for flags in [
            BILLBOARD_FLAG_SCREEN_ALIGNED,
            BILLBOARD_FLAG_SCREEN_ALIGNED | BILLBOARD_FLAG_FLIP_X,
            0,
        ] {
            sprite.flags = flags;
            let (r, u) = if flags & BILLBOARD_FLAG_SCREEN_ALIGNED != 0 {
                (right, up)
            } else {
                sprite.sprite_basis(cam.eye_position())
            };
            let b = sprite.screen_bounds(&vp).expect("in front of the eye");
            let ([x0, x1], [y0, y1]) = sprite.effective_quad_bounds();
            let p = sprite.position;
            let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
                .map(|(ox, oy)| core::array::from_fn(|k| p[k] + r[k] * ox + u[k] * oy));
            let q = ndc_rect(&vp, corners).unwrap();
            assert!(
                b[0] <= q[0] && b[1] <= q[1] && b[2] >= q[2] && b[3] >= q[3],
                "{b:?} {q:?}"
            );
        }
        sprite.flags = BILLBOARD_FLAG_INTERFACE_RECT;
        assert_eq!(sprite.screen_bounds(&vp), None);
    }

    #[test]
    fn test_band_is_drawn_before_facing_arrows() {
        let sprite = BillboardInstance::new([0.0, 0.0, -4.0], [1.0, 1.0], [0.0; 2], [1.0; 2])
            .with_screen_aligned(true);
        let band = |x: i32| {
            BillboardInstance::screen_overlay_rect(
                PixelRect::new(x, 0, x + 10, 10),
                [1.0, 1.0, 0.0, 0.5],
            )
        };
        let arrow = BillboardInstance::facing_arrow([0.0; 3], 0.0, [1.0; 4]);
        let mut list = vec![band(0), band(20), arrow, sprite];
        let order = order_for_sprite_pass(&mut list, [0.0; 3], [0.0, 0.0, -1.0]);
        assert_eq!(order.sorted, 0..1);
        assert_eq!(order.overlay, 1..4);
        assert!(list[1].flags & BILLBOARD_FLAG_SCREEN_OVERLAY != 0);
        assert!(list[2].flags & BILLBOARD_FLAG_SCREEN_OVERLAY != 0);
        assert!(list[3].flags & BILLBOARD_FLAG_FACING_ARROW != 0);
        let steps = sprite_category_steps(&list, &order, &[]);
        assert_eq!(
            steps,
            [
                SpriteStep::Billboards(0..1),
                SpriteStep::Interface(1..3),
                SpriteStep::Billboards(3..4),
            ]
        );
    }

    fn reference_sprite() -> (crate::camera::Camera, BillboardInstance) {
        use crate::camera::Camera;
        let eye = [64.0 - 11547.0 / 512.0, 8.0, 45198.0 / 512.0 - 64.0];
        let cam = Camera::from_myth_observer(eye, 5.326173, 5.81187 - std::f32::consts::TAU, 0.0);
        let world = [64.0 - 14828.0 / 512.0, 50.0 / 512.0, 42149.0 / 512.0 - 64.0];
        let mut sprite =
            BillboardInstance::new(world, [310.0 / 512.0, 610.0 / 512.0], [0.0; 2], [1.0; 2])
                .with_screen_aligned(true);
        sprite.anchor = [170.0 / 310.0, 570.0 / 610.0];
        (cam, sprite)
    }

    fn view_corners(cam: &crate::camera::Camera, sprite: &BillboardInstance) -> [[f32; 2]; 2] {
        let (r, u, f) = cam.view_axes();
        let eye = cam.eye_position();
        let v = cam.view_matrix();
        [[0.0, 0.0], [1.0, 1.0]].map(|corner| {
            let (q, _) = sprite.screen_aligned_corner(eye, r, u, f, corner);
            let [x, y, _] = v.transform_point3(q);
            [x * 512.0, y * 512.0]
        })
    }

    fn assert_near(a: [[f32; 2]; 2], b: [[f32; 2]; 2]) {
        for (a, b) in a.iter().flatten().zip(b.iter().flatten()) {
            assert!((a - b).abs() < 0.05, "{a} {b}");
        }
    }

    #[test]
    fn test_in_engine_view_gives_the_reference_vertices() {
        let (cam, sprite) = reference_sprite();
        let placed = sprite.in_engine_view(&EngineSpriteView::of(&cam));
        assert_near(
            view_corners(&cam, &placed),
            [[-1097.0, -1656.0], [-787.0, -1046.0]],
        );
    }

    #[test]
    fn test_in_engine_view_rounds_the_scaled_words_down() {
        let (cam, mut sprite) = reference_sprite();
        sprite.size = [311.0 / 512.0, 610.0 / 512.0];
        sprite.anchor = [170.5 / 311.0, 570.0 / 610.0];
        let placed = sprite.in_engine_view(&EngineSpriteView::of(&cam));
        assert_near(
            view_corners(&cam, &placed),
            [[-927.0 - 171.0, -1656.0], [-927.0 + 140.0, -1046.0]],
        );
        let flipped = sprite
            .with_flip_x(true)
            .in_engine_view(&EngineSpriteView::of(&cam));
        assert_near(
            view_corners(&cam, &flipped),
            [[-927.0 - 141.0, -1656.0], [-927.0 + 170.0, -1046.0]],
        );
    }

    #[test]
    fn test_in_engine_view_leaves_other_instances_alone() {
        let (cam, sprite) = reference_sprite();
        let view = EngineSpriteView::of(&cam);
        let centered = sprite.with_flags(sprite.flags | BILLBOARD_FLAG_CENTERED);
        assert_eq!(centered.in_engine_view(&view).position, centered.position);
        let plain = sprite.with_flags(0);
        assert_eq!(plain.in_engine_view(&view).size, plain.size);
    }

    #[test]
    fn test_in_engine_view_clip_height_is_whole_units() {
        let (cam, sprite) = reference_sprite();
        let surface = 100.0 / 512.0;
        let view = EngineSpriteView::of(&cam);
        let placed = sprite.with_media_clip(surface).in_engine_view(&view);
        let (_, up, _) = cam.view_axes();
        let along = (placed.media[0] - placed.position[1]) * up[1] * 512.0;
        let engine = cam.engine_view();
        let expected = engine.view_coords([sprite.position[0], surface, sprite.position[2]])[1]
            - engine.view_coords(sprite.position)[1];
        assert!((along - expected as f32).abs() < 0.05, "{along} {expected}");
    }

    #[test]
    fn sprite_plane_depth_follows_the_sprite_proc() {
        assert_eq!(sprite_plane_depth_units(-321.0, -321.0, 234.0), 234.0);
        assert_eq!(sprite_plane_depth_units(-321.0, -642.0, 235.0), 117.0);
        assert_eq!(sprite_plane_depth_units(-321.0, 311.0, 234.0), 0.0);
        assert_eq!(sprite_plane_depth_units(1.0, 1000.0, 234.0), 0.0);
        assert_eq!(sprite_plane_depth_units(-321.0, 0.0, 234.0), 0.0);
        assert!(sprite_plane_depth_units(321.0, 0.0, 234.0) > 360.0 * 512.0);
    }

    #[test]
    fn test_screen_aligned_corner_view_plane_and_vertical_depth_plane() {
        let mut cam = mandrake_view::camera::Camera::new([3.0, 0.0, -2.0], 10.0, 0.4, 0.6);
        cam.fov_y = mandrake_view::camera::Camera::myth_fov_y();
        let (r, u, f) = cam.view_axes();
        let eye = cam.eye_position();
        let sprite = BillboardInstance::new([4.5, 0.3, -1.0], [0.6, 1.3], [0.0; 2], [1.0; 2])
            .with_anchor([0.5, 0.9])
            .with_screen_aligned(true);
        let p = sprite.position;
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let n = {
            let l = (f[0] * f[0] + f[2] * f[2]).sqrt();
            [f[0] / l, 0.0, f[2] / l]
        };
        for corner in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
            let (q, z) = sprite.screen_aligned_corner(eye, r, u, f, corner);
            assert!((dot(sub(q, eye), f) - dot(sub(p, eye), f)).abs() < 1e-4);
            let z = z.expect("plane hit");
            assert!(dot(sub(z, p), n).abs() < 1e-4);
            let a = sub(q, eye);
            let b = sub(z, eye);
            let c = [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ];
            assert!(dot(c, c).sqrt() < 1e-3);
        }
        let (_, bottom) = sprite.screen_aligned_corner(eye, r, u, f, [0.5, 0.0]);
        let (_, top) = sprite.screen_aligned_corner(eye, r, u, f, [0.5, 1.0]);
        let d0 = dot(sub(p, eye), f);
        assert!(dot(sub(bottom.unwrap(), eye), f) > d0);
        assert!(dot(sub(top.unwrap(), eye), f) < d0);
    }

    #[test]
    fn test_billboard_instance_layout_stride_and_offsets() {
        assert_eq!(core::mem::size_of::<BillboardInstance>(), 112);
        let desc = BillboardInstance::desc();
        assert_eq!(desc.array_stride, 112);
        assert_eq!(desc.step_mode, wgpu::VertexStepMode::Instance);
        assert_eq!(desc.attributes.len(), 10);
        assert_eq!(desc.attributes[0].offset, 0);
        assert_eq!(desc.attributes[1].offset, 12);
        assert_eq!(desc.attributes[2].offset, 16);
        assert_eq!(desc.attributes[3].offset, 24);
        assert_eq!(desc.attributes[4].offset, 32);
        assert_eq!(desc.attributes[5].offset, 40);
        assert_eq!(desc.attributes[6].offset, 56);
        assert_eq!(desc.attributes[7].offset, 64);
        assert_eq!(desc.attributes[8].offset, 80);
        assert_eq!(desc.attributes[9].offset, 96);
    }

    #[test]
    fn submerged_copy_keeps_the_rows_below_the_surface() {
        let base = BillboardInstance::new([0.0, -0.25, 0.0], [0.5, 1.0], [0.0, 0.0], [1.0, 1.0])
            .with_anchor([0.5, 1.0])
            .with_screen_aligned(true);
        let (s, c) = (30f32.to_radians().sin(), 30f32.to_radians().cos());
        let up = [0.0, c, s];
        let own = base.with_media_clip(0.0);
        let copy = own.submerged_copy(crate::media::SUBMERGED_COPY_TRANSPARENCY);
        assert_eq!(
            copy.flags & (BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SUBMERGED),
            BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SUBMERGED
        );
        assert_eq!(copy.tint[3], 31.0 / 255.0);
        let t0 = own.media_span(up).3.unwrap()[0];
        assert_eq!(copy.media_span(up).3, Some([0.0, t0]));
        let deep = BillboardInstance {
            position: [0.0, -2.0, 0.0],
            ..base
        }
        .with_media_clip(0.0);
        assert_eq!(deep.submerged_copy(0xe000).media_span(up).3, None);
        let dry = BillboardInstance {
            position: [0.0, 0.5, 0.0],
            ..base
        }
        .with_media_clip(0.0);
        assert_eq!(dry.submerged_copy(0xe000).media_span(up).3, None);
        let refl = base.reflection(0.0, 0.0, true, [63, 0, 0, 0, 0, 0, 0, 0]);
        let mut v = vec![copy, own, refl];
        let order = order_for_sprite_pass(&mut v, [0.0, 5.0, 5.0], [0.0, -0.5, -0.8]);
        assert_eq!(order.sorted, 0..1);
        assert_eq!(order.reflections, 1..3);
        assert_eq!(v[1], copy);
        assert_eq!(v[2], refl);
        assert_eq!(crate::media::surface_opacity(0), 255.0 / 255.0);
    }

    #[test]
    fn media_clip_keeps_the_rows_above_the_surface() {
        let base = BillboardInstance::new([0.0, -0.25, 0.0], [0.5, 1.0], [0.0, 0.0], [1.0, 1.0])
            .with_anchor([0.5, 1.0])
            .with_screen_aligned(true);
        let (s, c) = (30f32.to_radians().sin(), 30f32.to_radians().cos());
        let up = [0.0, c, s];
        assert_eq!(base.media_span(up).3, Some([0.0, 1.0]));
        let clipped = base.with_media_clip(0.0);
        assert_eq!(
            clipped.flags & BILLBOARD_FLAG_MEDIA_CLIP,
            BILLBOARD_FLAG_MEDIA_CLIP
        );
        let (origin, lo, hi, kept) = clipped.media_span(up);
        assert_eq!(origin, base.position);
        assert_eq!((lo, hi), (0.0, 1.0));
        let t0 = kept.unwrap()[0];
        assert!((t0 - 0.25 * c).abs() < 1e-6, "t0 {t0}");
        let deep = BillboardInstance {
            position: [0.0, -2.0, 0.0],
            ..base
        }
        .with_media_clip(0.0);
        assert_eq!(deep.media_span(up).3, None);

        let r = base.reflection(0.0, 0.0, true, [63, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            r.flags
                & (BILLBOARD_FLAG_REFLECTION | BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SHADE),
            BILLBOARD_FLAG_REFLECTION | BILLBOARD_FLAG_MEDIA_CLIP | BILLBOARD_FLAG_SHADE
        );
        assert_eq!(
            r.position, base.position,
            "depth from the real origin (z < m)"
        );
        assert!((r.shade_kpqr[0] - 63.0 / 255.0).abs() < 1e-6);
        let (origin, lo, hi, kept) = r.media_span(up);
        let d = 0.5 * c;
        assert!((origin[1] - (-0.25 + up[1] * d)).abs() < 1e-6);
        assert!((origin[2] - up[2] * d).abs() < 1e-6);
        assert_eq!((lo, hi), (-0.0, -1.0));
        assert!((kept.unwrap()[0] - 0.25 * c).abs() < 1e-5);

        let dry = BillboardInstance {
            position: [0.0, 0.5, 0.0],
            ..base
        };
        let r = dry.reflection(0.0, 0.125, false, [63, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(r.position[1], -0.5);
        assert_eq!(r.flags & BILLBOARD_FLAG_MEDIA_CLIP, 0);
        let (origin, lo, hi, kept) = r.media_span(up);
        assert_eq!(origin, [0.0, -0.5, 0.0]);
        assert_eq!((lo, hi), (-0.0, -1.125));
        assert_eq!(kept, Some([0.0, 1.0]));
    }

    #[test]
    fn test_billboard_wgsl_syntax_validation() {
        let src = BillboardRenderer::BILLBOARD_SHADER_SRC;
        let module = naga::front::wgsl::parse_str(src);
        assert!(
            module.is_ok(),
            "Billboard WGSL syntax validation failed: {:?}",
            module.err()
        );
    }

    #[test]
    fn shaders_translate_to_glsl_es_300() {
        use naga::back::glsl;
        for (name, src) in [
            ("billboard", BillboardRenderer::BILLBOARD_SHADER_SRC),
            (
                "billboard_multi",
                BillboardRenderer::BILLBOARD_MULTI_SHADER_SRC,
            ),
            ("model", crate::model::ModelRenderer::MODEL_SHADER_SRC),
            (
                "terrain",
                crate::pipeline::TerrainRenderer::TERRAIN_SHADER_SRC,
            ),
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap();
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let (module, info) = naga::back::pipeline_constants::process_overrides(
                &module,
                &info,
                None,
                &naga::back::PipelineConstants::default(),
            )
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let options = glsl::Options {
                version: glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                ..Default::default()
            };
            for ep in &module.entry_points {
                let pipeline = glsl::PipelineOptions {
                    shader_stage: ep.stage,
                    entry_point: ep.name.clone(),
                    multiview: None,
                };
                let mut out = String::new();
                glsl::Writer::new(
                    &mut out,
                    &module,
                    &info,
                    &options,
                    &pipeline,
                    naga::proc::BoundsCheckPolicies::default(),
                )
                .and_then(|mut w| w.write().map(|_| ()))
                .unwrap_or_else(|e| panic!("{name} {}: {e:?}", ep.name));
                assert!(out.starts_with("#version 300 es"), "{name} {}", ep.name);
            }
        }
    }

    #[test]
    fn test_sprite_view_selector_8_views() {
        let two_pi = core::f32::consts::PI * 2.0;

        let (view, flip) = select_sprite_view(0.0, 0.0, 8);
        assert_eq!(view, 0);
        assert!(!flip);

        let (view, flip) = select_sprite_view(core::f32::consts::FRAC_PI_2, 0.0, 8);
        assert_eq!(view, 2);
        assert!(!flip);

        let (view, flip) = select_sprite_view(core::f32::consts::PI, 0.0, 8);
        assert_eq!(view, 4);
        assert!(!flip);

        let (view, flip) = select_sprite_view(3.0 * core::f32::consts::FRAC_PI_2, 0.0, 8);
        assert_eq!(view, 6);
        assert!(!flip);

        let (view, flip) = select_sprite_view(0.0, two_pi, 8);
        assert_eq!(view, 0);
        assert!(!flip);
    }

    #[test]
    fn test_sprite_view_selector_symmetrical_5_views() {
        let (view, flip) = select_sprite_view(0.0, 0.0, 5);
        assert_eq!(view, 0);
        assert!(!flip);

        let (view, flip) = select_sprite_view(core::f32::consts::FRAC_PI_4, 0.0, 5);
        assert_eq!(view, 1);
        assert!(!flip);

        let (view, flip) = select_sprite_view(core::f32::consts::FRAC_PI_2, 0.0, 5);
        assert_eq!(view, 2);
        assert!(!flip);

        let (view, flip) = select_sprite_view(core::f32::consts::PI, 0.0, 5);
        assert_eq!(view, 4);
        assert!(!flip);

        let (view, flip) = select_sprite_view(5.0 * core::f32::consts::FRAC_PI_4, 0.0, 5);
        assert_eq!(view, 3);
        assert!(flip);

        let (view, flip) = select_sprite_view(3.0 * core::f32::consts::FRAC_PI_2, 0.0, 5);
        assert_eq!(view, 2);
        assert!(flip);

        let (view, flip) = select_sprite_view(7.0 * core::f32::consts::FRAC_PI_4, 0.0, 5);
        assert_eq!(view, 1);
        assert!(flip);
    }

    #[test]
    fn test_sprite_view_selector_symmetrical_helper() {
        let (view, flip) =
            select_sprite_view_symmetrical(3.0 * core::f32::consts::FRAC_PI_2, 0.0, 8);
        assert_eq!(view, 2);
        assert!(flip);

        let (view, flip) = select_sprite_view(0.0, 0.0, 9);
        assert_eq!(view, 0);
        assert!(!flip);

        let (view, flip) = select_sprite_view(3.0 * core::f32::consts::FRAC_PI_2, 0.0, 9);
        assert_eq!(view, 4);
        assert!(flip);
    }

    #[test]
    fn test_interface_rect_encoding() {
        let rect = PixelRect::new(1747, 950, 1843, 951);
        let inst = BillboardInstance::interface_rect([1.0, 2.0, 3.0], rect, [1.0, 1.0, 0.0, 0.5]);
        assert_eq!(inst.flags, BILLBOARD_FLAG_INTERFACE_RECT);
        assert_eq!(inst.position, [1.0, 2.0, 3.0]);
        assert_eq!(inst.uv_min, [1747.0, 950.0]);
        assert_eq!(inst.uv_max, [1843.0, 951.0]);
        assert_eq!(inst.tint, [1.0, 1.0, 0.0, 0.5]);
    }

    #[test]
    fn test_facing_arrow_builder() {
        let arrow = BillboardInstance::facing_arrow([10.0, 0.5, 20.0], 1.57, [1.0, 0.9, 0.2, 1.0]);
        assert_eq!(arrow.position, [10.0, 0.5, 20.0]);
        assert_eq!(
            arrow.flags & BILLBOARD_FLAG_FACING_ARROW,
            BILLBOARD_FLAG_FACING_ARROW
        );
        assert_eq!(arrow.tint, [1.0, 0.9, 0.2, 1.0]);
        assert_eq!(arrow.anchor, [1.57, 0.0]);
        assert!((arrow.size[0] - 0.382_683).abs() < 1e-4);
        assert!((arrow.size[1] - 1.75).abs() < 1e-6);
    }

    #[test]
    fn test_facing_arrow_decoded_polygons() {
        let arrow = BillboardInstance::facing_arrow([0.0; 3], 0.0, [1.0; 4]);
        assert!(arrow.facing_arrow_contains(0.0, 0.0));
        assert!(arrow.facing_arrow_contains(0.06, 1.0));
        assert!(!arrow.facing_arrow_contains(0.07, 1.0));
        assert!(!arrow.facing_arrow_contains(0.0, -0.01));
        assert!(arrow.facing_arrow_contains(0.0, 1.74));
        assert!(arrow.facing_arrow_contains(0.18, 1.30));
        assert!(!arrow.facing_arrow_contains(0.18, 1.25));
        assert!(!arrow.facing_arrow_contains(0.0, 1.76));
        assert!(!arrow.facing_arrow_contains(0.2, 1.4));
    }

    #[test]
    fn test_frame_to_rgba_palette_transparency() {
        let palette = vec![[0, 0, 255, 0], [255, 0, 255, 255], [0, 255, 0, 255]];
        let make = |flags: u16, pixels: Vec<u8>| BitmapFrame {
            index: 0,
            name: "test".into(),
            width: 2,
            height: 2,
            offset_x: 0,
            offset_y: 0,
            flags,
            pixel_data_offset: 0,
            pixel_data_size: 4,
            pixels: pixels.into(),
            wide_pixels: Default::default(),
        };

        for flags in [0x0002u16, 0x0004u16] {
            let img = frame_to_rgba_image(&make(flags, vec![0, 1, 2, 0]), &palette);
            assert_eq!(img.width(), 2);
            assert_eq!(img.height(), 2);
            assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0, 0]);
            assert_eq!(img.get_pixel(1, 0).0, [255, 0, 255, 255]);
            assert_eq!(img.get_pixel(0, 1).0, [0, 255, 0, 255]);
            assert_eq!(img.get_pixel(1, 1).0, [0, 0, 0, 0]);
        }

        let opaque = frame_to_rgba_image(&make(0x0040, vec![0, 2, 0, 2]), &palette);
        assert_eq!(opaque.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(opaque.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(opaque.get_pixel(0, 1).0, [0, 0, 0, 255]);
        assert_eq!(opaque.get_pixel(1, 1).0, [0, 255, 0, 255]);
        assert!(opaque.pixels().all(|p| p.0 != [255, 0, 255, 255]));
    }

    #[test]
    fn test_negative_and_wrapping_yaw_angles() {
        let two_pi = core::f32::consts::PI * 2.0;

        let (view, flip) = select_sprite_view(-core::f32::consts::FRAC_PI_2, 0.0, 8);
        assert_eq!(view, 6);
        assert!(!flip);

        let (view, flip) = select_sprite_view(-core::f32::consts::FRAC_PI_2, 0.0, 5);
        assert_eq!(view, 2);
        assert!(flip);

        let (view, flip) = select_sprite_view(two_pi * 5.0, 0.0, 8);
        assert_eq!(view, 0);
        assert!(!flip);
    }

    #[test]
    fn test_billboard_instance_builders() {
        let inst = BillboardInstance::new([1.0, 2.0, 3.0], [2.0, 4.0], [0.0, 0.0], [1.0, 1.0])
            .with_flip_x(true)
            .with_cylindrical(true)
            .with_centered(true)
            .with_tint([1.0, 0.5, 0.25, 0.8]);

        assert_eq!(inst.position, [1.0, 2.0, 3.0]);
        assert_eq!(inst.size, [2.0, 4.0]);
        assert_eq!(
            inst.flags,
            BILLBOARD_FLAG_FLIP_X | BILLBOARD_FLAG_CYLINDRICAL | BILLBOARD_FLAG_CENTERED
        );
        assert_eq!(inst.tint, [1.0, 0.5, 0.25, 0.8]);
    }

    #[test]
    fn test_billboard_anchor_registration_point_and_horizontal_flip() {
        let frame = AtlasFrame {
            index: 0,
            uv_min: [0.1, 0.2],
            uv_max: [0.6, 0.8],
            width: 100,
            height: 80,
            offset_x: 25,
            offset_y: 60,
            layer: 0,
            shard: 0,
        };

        let unflipped =
            BillboardInstance::from_atlas_frame(&frame, [10.0, 0.0, 20.0], [4.0, 3.2], false);
        assert!((unflipped.anchor[0] - 0.25).abs() < 1e-5);
        assert!((unflipped.anchor[1] - 0.75).abs() < 1e-5);
        assert_eq!(unflipped.flags & BILLBOARD_FLAG_FLIP_X, 0);

        let (x_bounds, y_bounds) = unflipped.effective_quad_bounds();
        assert!((x_bounds[0] - (-1.0)).abs() < 1e-5);
        assert!((x_bounds[1] - 3.0).abs() < 1e-5);
        assert!((y_bounds[0] - (-0.8)).abs() < 1e-5);
        assert!((y_bounds[1] - 2.4).abs() < 1e-5);

        let flipped =
            BillboardInstance::from_atlas_frame(&frame, [10.0, 0.0, 20.0], [4.0, 3.2], true);
        assert_eq!(flipped.flags & BILLBOARD_FLAG_FLIP_X, BILLBOARD_FLAG_FLIP_X);
        let (fx_bounds, fy_bounds) = flipped.effective_quad_bounds();
        assert!((fx_bounds[0] - (-3.0)).abs() < 1e-5);
        assert!((fx_bounds[1] - 1.0).abs() < 1e-5);
        assert!((fy_bounds[0] - (-0.8)).abs() < 1e-5);
        assert!((fy_bounds[1] - 2.4).abs() < 1e-5);
    }

    #[test]
    fn test_billboard_anchor_uses_signed_key_point() {
        let frame = AtlasFrame {
            index: 0,
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width: 10,
            height: 20,
            offset_x: 5,
            offset_y: 21,
            layer: 0,
            shard: 0,
        };
        let inst = BillboardInstance::from_atlas_frame(&frame, [0.0; 3], [1.0, 2.0], false);
        let (_, y) = inst.effective_quad_bounds();
        assert!((y[0] - 0.1).abs() < 1e-5, "bottom {}", y[0]);
        assert!((y[1] - 2.1).abs() < 1e-5, "top {}", y[1]);

        let frame = AtlasFrame {
            offset_x: -2,
            offset_y: 0,
            ..frame
        };
        let inst = BillboardInstance::from_atlas_frame(&frame, [0.0; 3], [1.0, 2.0], false);
        let (x, y) = inst.effective_quad_bounds();
        assert!(
            (x[0] - 0.2).abs() < 1e-5 && (x[1] - 1.2).abs() < 1e-5,
            "{x:?}"
        );
        assert!((y[0] - (-2.0)).abs() < 1e-5 && y[1].abs() < 1e-5, "{y:?}");
    }

    #[test]
    fn billboard_shader_guards_degenerate_edges() {
        let src = BillboardRenderer::BILLBOARD_SHADER_SRC;
        assert!(src.contains("xz_len > 1.0e-4"));
        assert!(src.contains("max(clip.w, 1.0e-4)"));
    }

    #[test]
    fn sharded_atlas_layout_bounds_shard_bytes_and_preserves_native_resolution() {
        let page_bytes = 256u64 * 256 * 4;
        let max_shard_bytes = page_bytes * 2;
        let sizes = vec![(64u32, 64u32); 80];
        let layout = super::sharded_atlas_layout(&sizes, 256, max_shard_bytes);
        assert_eq!(layout.shards.len(), 3);
        assert_eq!(layout.placements.len(), 80);
        for spec in &layout.shards {
            assert!(spec.width <= 256 && spec.height <= 256);
            assert!(spec.layers <= 2);
            assert!(spec.estimated_bytes() <= max_shard_bytes);
        }
        assert_eq!(layout.shards[0].layers, 2);
        assert_eq!(layout.shards[1].layers, 2);
        assert_eq!(layout.shards[2].layers, 1);

        for (i, p) in layout.placements.iter().enumerate() {
            let spec = layout.shards[p.shard as usize];
            assert_eq!((p.width, p.height), sizes[i]);
            assert!(p.layer < spec.layers);
            assert!(p.x + p.width <= spec.width && p.y + p.height <= spec.height);
            for p2 in &layout.placements[..i] {
                if p.shard == p2.shard && p.layer == p2.layer {
                    assert!(
                        p.x + p.width <= p2.x
                            || p2.x + p2.width <= p.x
                            || p.y + p.height <= p2.y
                            || p2.y + p2.height <= p.y
                    );
                }
            }
        }
    }

    #[test]
    fn sharded_atlas_layout_isolates_oversized_sprites_on_dedicated_shards() {
        let mut sizes = vec![(1024u32, 1024u32); 80];
        sizes[10] = (5000, 3000);
        let layout = super::sharded_atlas_layout(&sizes, 8192, ATLAS_SHARD_MAX_BYTES);
        assert!(layout.shards.len() >= 3);
        let big = layout.placements[10];
        let big_spec = layout.shards[big.shard as usize];
        assert_eq!((big.x, big.y, big.layer), (0, 0, 0));
        assert_eq!(
            (big_spec.width, big_spec.height, big_spec.layers),
            (5000, 3000, 1)
        );
        for (idx, spec) in layout.shards.iter().enumerate() {
            if idx != big.shard as usize {
                assert!(spec.width <= ATLAS_PAGE_CAP && spec.height <= ATLAS_PAGE_CAP);
                assert!(spec.estimated_bytes() <= ATLAS_SHARD_MAX_BYTES);
            }
        }
    }

    #[test]
    fn grown_sharded_layout_keeps_completed_shards_unchanged() {
        let page_bytes = 256u64 * 256 * 4;
        let max_shard_bytes = page_bytes * 2;
        let sizes = vec![(64u32, 64u32); 80];
        let first = super::sharded_atlas_layout(&sizes[..40], 256, max_shard_bytes);
        assert_eq!(first.shards.len(), 2);
        let grown = super::grown_sharded_layout(
            &first.shards,
            &sizes,
            40,
            256,
            max_shard_bytes,
            ATLAS_MAX_ARRAY_LAYERS,
        )
        .unwrap();
        assert_eq!(grown.shards.len(), 3);
        assert_eq!(grown.shards[0], first.shards[0]);
        assert_eq!(grown.placements[..40], first.placements[..]);
        assert!(grown.placements[40..].iter().all(|p| p.shard >= 1));
        assert_eq!(
            grown,
            super::sharded_atlas_layout(&sizes, 256, max_shard_bytes)
        );
    }

    #[test]
    fn sharded_atlas_frames_compute_per_shard_uvs() {
        let images = vec![
            image::RgbaImage::from_pixel(40, 40, image::Rgba([255, 0, 0, 255])),
            image::RgbaImage::from_pixel(40, 40, image::Rgba([0, 255, 0, 255])),
            image::RgbaImage::from_pixel(300, 120, image::Rgba([0, 0, 255, 255])),
        ];
        let sizes = super::atlas_cell_sizes(&images);
        let layout = super::pack_shelves_sharded(&sizes, 128, 128, 128 * 128 * 4);
        assert_eq!(layout.shards.len(), 2);
        let frames = super::sharded_atlas_frames(&images, &[(10, 20), (5, 5), (150, 60)], &layout);
        assert_eq!(frames[0].shard, 0);
        assert_eq!(frames[1].shard, 0);
        assert_eq!(frames[2].shard, 1);
        let spec2 = layout.shards[1];
        let expected_u0 = 1.0 / spec2.width as f32;
        let expected_u1 = 301.0 / spec2.width as f32;
        assert!((frames[2].uv_min[0] - expected_u0).abs() < 1e-6);
        assert!((frames[2].uv_max[0] - expected_u1).abs() < 1e-6);
    }

    #[test]
    fn fit_atlas_images_downscales_oversized_single_frame_within_limit() {
        let images = vec![
            image::RgbaImage::from_pixel(64, 32, image::Rgba([10, 20, 30, 255])),
            image::RgbaImage::from_pixel(400, 200, image::Rgba([200, 100, 50, 255])),
        ];
        let offsets = vec![(10i16, 5i16), (200i16, 100i16)];
        let max_dim = 256;
        let fitted = super::fit_atlas_images(&images, &offsets, max_dim);
        let fitted_offsets = fitted.offsets.as_ref();
        let fitted = fitted.images.as_ref();
        assert_eq!(fitted.len(), 2);
        assert_eq!((fitted[0].width(), fitted[0].height()), (64, 32));
        assert_eq!(fitted_offsets[0], (10, 5));

        let (cw1, ch1) = super::frame_cell_size(fitted[1].width(), fitted[1].height());
        assert!(cw1 <= max_dim && ch1 <= max_dim);
        assert!(fitted[1].width() < 400 && fitted[1].height() < 200);
        assert!(fitted_offsets[1].0 > 0 && fitted_offsets[1].0 < 200);

        let layout = super::sharded_atlas_layout_with_limits(
            &super::atlas_cell_sizes(fitted),
            max_dim,
            ATLAS_SHARD_MAX_BYTES,
            ATLAS_MAX_ARRAY_LAYERS,
        );
        for spec in &layout.shards {
            assert!(spec.width <= max_dim && spec.height <= max_dim);
            assert!(spec.layers <= ATLAS_MAX_ARRAY_LAYERS);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn grow_atlas_append_matches_source_pixels_across_growth_and_sharding() {
        fn block_on<F: std::future::Future>(f: F) -> F::Output {
            let mut f = std::pin::pin!(f);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            loop {
                if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                std::thread::yield_now();
            }
        }

        let instance = wgpu::Instance::default();
        let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })) else {
            return;
        };
        let Ok((device, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("grow_atlas_append test"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        })) else {
            return;
        };

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Test Atlas Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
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

        let make_img = |seed: u8, w: u32, h: u32| {
            image::RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([
                    seed.wrapping_mul(37).wrapping_add((x * 7) as u8),
                    seed.wrapping_mul(53).wrapping_add((y * 11) as u8),
                    seed.wrapping_mul(97).wrapping_add(((x ^ y) * 13) as u8),
                    255,
                ])
            })
        };

        let batch1 = vec![
            make_img(1, 24, 24),
            make_img(2, 32, 16),
            make_img(3, 28, 28),
        ];
        let off1 = vec![(12i16, 12i16), (16, 8), (14, 14)];
        let batch2 = vec![
            make_img(4, 40, 48),
            make_img(5, 36, 36),
            make_img(6, 48, 32),
        ];
        let off2 = vec![(20i16, 24i16), (18, 18), (24, 16)];
        let batch3: Vec<image::RgbaImage> = (0..8u8).map(|i| make_img(7 + i, 44, 44)).collect();
        let off3 = vec![(22i16, 22i16); batch3.len()];

        let expected_cells: Vec<image::RgbaImage> = batch1
            .iter()
            .chain(&batch2)
            .chain(&batch3)
            .map(super::atlas_cell_image)
            .collect();
        let expected_offsets: Vec<(i16, i16)> =
            off1.iter().chain(&off2).chain(&off3).copied().collect();

        let max_dim = 256u32;
        let max_shard_bytes = 256u64 * 128 * 4;

        let atlas1 = super::grow_atlas_append_with_budget(
            &device,
            &queue,
            &layout,
            None,
            &batch1,
            &off1,
            max_dim,
            max_shard_bytes,
        );
        assert_eq!(atlas1.shards.len(), 1);
        let h1 = atlas1.shards[0].height;
        drop(batch1);
        let atlas2 = super::grow_atlas_append_with_budget(
            &device,
            &queue,
            &layout,
            Some(&atlas1),
            &batch2,
            &off2,
            max_dim,
            max_shard_bytes,
        );
        assert_eq!(atlas2.shards.len(), 1);
        assert!(
            atlas2.shards[0].height > h1,
            "second append must grow trailing shard height ({} -> {})",
            h1,
            atlas2.shards[0].height
        );
        drop(batch2);
        let atlas3 = super::grow_atlas_append_with_budget(
            &device,
            &queue,
            &layout,
            Some(&atlas2),
            &batch3,
            &off3,
            max_dim,
            max_shard_bytes,
        );
        drop(batch3);

        assert_eq!(atlas3.frames.len(), expected_cells.len());
        assert!(
            atlas3.shards.len() >= 2,
            "tight shard byte budget should exercise multi-shard append spill, got {} shards",
            atlas3.shards.len()
        );

        let read_layer = |shard: &AtlasShard, layer: u32| -> Vec<u8> {
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let unpadded = shard.width * 4;
            let padded = unpadded.div_ceil(align) * align;
            let buf_size = u64::from(padded) * u64::from(shard.height);
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Atlas Readback"),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Atlas Readback Encoder"),
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &shard.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(shard.height),
                    },
                },
                wgpu::Extent3d {
                    width: shard.width,
                    height: shard.height,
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
            let mut rgba = Vec::with_capacity((unpadded * shard.height) as usize);
            for row in 0..shard.height as usize {
                let start = row * padded as usize;
                rgba.extend_from_slice(&mapped[start..start + unpadded as usize]);
            }
            drop(mapped);
            staging.unmap();
            rgba
        };

        let mut cached_layers: std::collections::HashMap<(u32, u32), Vec<u8>> =
            std::collections::HashMap::new();
        for (idx, (frame, expected_cell)) in atlas3.frames.iter().zip(&expected_cells).enumerate() {
            assert_eq!(frame.index, idx);
            assert_eq!((frame.offset_x, frame.offset_y), expected_offsets[idx]);
            let shard = &atlas3.shards[frame.shard as usize];
            let layer_rgba = cached_layers
                .entry((frame.shard, frame.layer))
                .or_insert_with(|| read_layer(shard, frame.layer));
            let cell_x = ((frame.uv_min[0] * shard.width as f32).round() as u32)
                .checked_sub(1)
                .expect("1px gutter x");
            let cell_y = ((frame.uv_min[1] * shard.height as f32).round() as u32)
                .checked_sub(1)
                .expect("1px gutter y");
            let cw = expected_cell.width();
            let ch = expected_cell.height();
            for y in 0..ch {
                let dst_start = (((cell_y + y) * shard.width + cell_x) * 4) as usize;
                let src_start = ((y * cw) * 4) as usize;
                let row_len = (cw * 4) as usize;
                assert_eq!(
                    &layer_rgba[dst_start..dst_start + row_len],
                    &expected_cell.as_raw()[src_start..src_start + row_len],
                    "frame {idx} row {y} mismatch on shard {} layer {}",
                    frame.shard,
                    frame.layer
                );
            }
        }
    }

    #[test]
    fn billboard_diff_range_skips_identical_and_uploads_only_changed_span() {
        let stride = core::mem::size_of::<BillboardInstance>();
        let make = |x: f32| BillboardInstance {
            position: [x, 0.0, 0.0],
            flags: 0,
            size: [1.0, 1.0],
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            tint: [1.0; 4],
            anchor: [0.5, 0.5],
            media: [0.0; 4],
            shade_kpqr: [1.0, 0.0, 0.0, 0.0],
            shade_xyz: [0.0; 4],
        };
        let mut uploaded = Vec::new();
        let sync = |uploaded: &mut Vec<u8>, next: &[BillboardInstance]| {
            let bytes = bytemuck::cast_slice::<BillboardInstance, u8>(next);
            let range = super::billboard_diff_range(uploaded, bytes, stride);
            if let Some(ref r) = range {
                let s = r.start * stride;
                let e = r.end * stride;
                if e > uploaded.len() {
                    uploaded.resize(e, 0);
                }
                uploaded[s..e].copy_from_slice(&bytes[s..e]);
            }
            range
        };

        assert_eq!(sync(&mut uploaded, &[]), None);

        let initial = [make(1.0), make(2.0), make(3.0), make(4.0)];
        assert_eq!(sync(&mut uploaded, &initial), Some(0..4));
        assert_eq!(sync(&mut uploaded, &initial), None);

        assert_eq!(sync(&mut uploaded, &initial[..2]), None);
        assert_eq!(sync(&mut uploaded, &initial), None);

        let mut mid = initial;
        mid[2] = make(30.0);
        assert_eq!(sync(&mut uploaded, &mid), Some(2..3));
        assert_eq!(sync(&mut uploaded, &mid), None);

        let grown = [mid[0], mid[1], mid[2], mid[3], make(5.0), make(6.0)];
        assert_eq!(sync(&mut uploaded, &grown), Some(4..6));
        assert_eq!(sync(&mut uploaded, &grown), None);

        uploaded.clear();
        assert_eq!(sync(&mut uploaded, &grown), Some(0..6));
    }

    #[test]
    fn for_each_multi_shard_chunk_batches_sorts_filters_and_splits_on_ninth() {
        const TEAM_FLAG: u32 = 1 << 31;
        let make = |shard: u32, team: bool, fire: bool| {
            let mut b = BillboardInstance::default().with_atlas_shard(shard);
            if team {
                b.flags |= TEAM_FLAG;
            }
            if fire {
                b.flags |= BILLBOARD_FLAG_FIRE_FLAME;
            }
            b
        };
        let instances = [
            make(10, false, false),
            make(6, false, true),
            make(0, false, false),
            make(4, false, false),
            make(27, false, false),
            make(26, false, false),
            make(6, false, false),
            make(1, true, false),
            make(2, false, false),
            make(3, false, false),
            make(5, false, false),
        ];

        let mut all_chunks = Vec::new();
        super::for_each_multi_shard_chunk(
            &instances,
            0..instances.len() as u32,
            true,
            TEAM_FLAG,
            |_| true,
            |keys, range| all_chunks.push((keys, range)),
        );
        assert_eq!(all_chunks.len(), 2);
        assert_eq!(all_chunks[0].1, 0..9);
        assert_eq!(all_chunks[0].0, [0, 2, 4, 6, 10, 26, 27, (1 << 9) | 1]);
        assert_eq!(all_chunks[1].1, 9..11);
        assert_eq!(all_chunks[1].0[0..2], [3, 5]);
        assert!(
            all_chunks[1].0[2..]
                .iter()
                .all(|&k| k == super::UNUSED_ATLAS_SLOT_KEY)
        );

        let mut fire_only = Vec::new();
        super::for_each_multi_shard_chunk(
            &instances,
            0..instances.len() as u32,
            true,
            TEAM_FLAG,
            |b| (b.flags & BILLBOARD_FLAG_FIRE_ANY) != 0,
            |keys, range| fire_only.push((keys, range)),
        );
        assert_eq!(fire_only.len(), 1);
        assert_eq!(fire_only[0].1, 1..2);
        assert_eq!(fire_only[0].0[0], 6);
    }

    #[test]
    fn shared_atlas_frames_alias_packed_rect_with_distinct_offsets() {
        let images = vec![
            image::RgbaImage::from_pixel(32, 48, image::Rgba([255, 0, 0, 255])),
            image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 255, 0, 255])),
        ];
        let frame_refs = vec![
            super::AtlasFrameRef {
                image_index: 0,
                offset_x: 10,
                offset_y: 40,
            },
            super::AtlasFrameRef {
                image_index: 0,
                offset_x: 22,
                offset_y: 12,
            },
            super::AtlasFrameRef {
                image_index: 1,
                offset_x: 8,
                offset_y: 8,
            },
        ];
        let layout = sharded_atlas_layout_with_limits(
            &super::atlas_cell_sizes(&images),
            256,
            ATLAS_SHARD_MAX_BYTES,
            ATLAS_MAX_ARRAY_LAYERS,
        );
        assert_eq!(layout.placements.len(), 2);
        let frames = super::sharded_shared_atlas_frames(&images, &frame_refs, &layout);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].index, 0);
        assert_eq!(frames[1].index, 1);
        assert_eq!(frames[0].uv_min, frames[1].uv_min);
        assert_eq!(frames[0].uv_max, frames[1].uv_max);
        assert_eq!(frames[0].width, frames[1].width);
        assert_eq!(frames[0].height, frames[1].height);
        assert_eq!(frames[0].layer, frames[1].layer);
        assert_eq!(frames[0].shard, frames[1].shard);
        assert_eq!((frames[0].offset_x, frames[0].offset_y), (10, 40));
        assert_eq!((frames[1].offset_x, frames[1].offset_y), (22, 12));
        assert_ne!(frames[0].uv_min, frames[2].uv_min);
        assert_eq!((frames[2].offset_x, frames[2].offset_y), (8, 8));
    }

    #[test]
    fn fit_shared_atlas_images_scales_all_aliased_frame_offsets() {
        let images = vec![image::RgbaImage::new(100, 100)];
        let frame_refs = vec![
            super::AtlasFrameRef {
                image_index: 0,
                offset_x: 20,
                offset_y: 80,
            },
            super::AtlasFrameRef {
                image_index: 0,
                offset_x: 60,
                offset_y: 40,
            },
        ];
        let fitted = super::fit_shared_atlas_images(&images, &frame_refs, 64);
        let img = &fitted.images[0];
        assert!(img.width() < 100 && img.height() < 100);
        let expected_x0 = super::scale_offset_i16(20, 100, img.width());
        let expected_y0 = super::scale_offset_i16(80, 100, img.height());
        let expected_x1 = super::scale_offset_i16(60, 100, img.width());
        let expected_y1 = super::scale_offset_i16(40, 100, img.height());
        assert_eq!(
            (fitted.frame_refs[0].offset_x, fitted.frame_refs[0].offset_y),
            (expected_x0, expected_y0)
        );
        assert_eq!(
            (fitted.frame_refs[1].offset_x, fitted.frame_refs[1].offset_y),
            (expected_x1, expected_y1)
        );
    }

    #[test]
    fn blit_atlas_cell_into_page_matches_reference_sequential_and_parallel() {
        let dims: &[(u32, u32)] = &[
            (1, 1),
            (1, 2),
            (2, 1),
            (1, 17),
            (19, 1),
            (2, 2),
            (3, 5),
            (5, 3),
            (7, 7),
            (8, 8),
            (13, 19),
            (16, 16),
            (3, 41),
            (45, 5),
            (32, 24),
            (27, 31),
            (11, 6),
            (9, 14),
            (18, 9),
            (25, 13),
        ];
        let images: Vec<image::RgbaImage> = dims
            .iter()
            .enumerate()
            .map(|(idx, &(w, h))| {
                image::RgbaImage::from_fn(w, h, |x, y| {
                    let seed = (idx as u32 * 37 + x * 13 + y * 29) & 0xff;
                    let a = if (x + y + idx as u32).is_multiple_of(5) {
                        0
                    } else {
                        ((seed * 3 + 55) & 0xff) as u8
                    };
                    let premul = |c: u8| ((u32::from(c) * u32::from(a)) / 255) as u8;
                    image::Rgba([
                        premul((seed.wrapping_mul(5).wrapping_add(17)) as u8),
                        premul((seed.wrapping_mul(11).wrapping_add(73)) as u8),
                        premul((seed.wrapping_mul(19).wrapping_add(131)) as u8),
                        a,
                    ])
                })
            })
            .collect();

        let sizes = super::atlas_cell_sizes(&images);
        let layout = atlas_layout(&sizes, 256);
        assert_eq!(layout.layers, 1);

        let mut reference = image::RgbaImage::new(layout.width, layout.height);
        for (img, p) in images.iter().zip(&layout.placements) {
            let cell = super::atlas_cell_image(img);
            image::imageops::replace(&mut reference, &cell, p.x.into(), p.y.into());
        }

        let mut direct_seq = image::RgbaImage::new(layout.width, layout.height);
        let mut col_scratch = Vec::new();
        for (img, p) in images.iter().zip(&layout.placements) {
            super::blit_atlas_cell_into_page(
                direct_seq.as_mut(),
                layout.width,
                0,
                p.x,
                p.y,
                img,
                &mut col_scratch,
            );
        }
        assert_eq!(
            direct_seq.as_raw(),
            reference.as_raw(),
            "single-threaded direct blit must be byte-for-byte identical to atlas_cell_image + replace"
        );

        let indices: Vec<usize> = (0..images.len()).collect();
        let chunks = super::partition_row_bands(&indices, layout.height, 4, |idx| {
            let p = layout.placements[idx];
            (p.y, p.width, p.height)
        });
        assert!(
            chunks.len() >= 2,
            "multi-row layout should produce multiple disjoint row-band chunks, got {}",
            chunks.len()
        );
        let mut direct_par = image::RgbaImage::from_pixel(
            layout.width,
            layout.height,
            image::Rgba([99, 88, 77, 66]),
        );
        super::pack_chunks_parallel(
            direct_par.as_mut(),
            layout.width,
            layout.height,
            true,
            &images,
            &chunks,
            &|idx| {
                let p = layout.placements[idx];
                (p.x, p.y, p.width, p.height)
            },
        );
        assert_eq!(
            direct_par.as_raw(),
            reference.as_raw(),
            "parallel row-band blit (with dirty-page zeroing) must be byte-for-byte identical to reference"
        );
    }

    #[test]
    fn partition_row_bands_merges_overlapping_intervals_and_preserves_disjoint_shelves() {
        let rects: &[(u32, u32, u32)] = &[
            (80, 40, 20),
            (20, 40, 25),
            (50, 40, 20),
            (10, 40, 20),
            (110, 40, 20),
            (40, 40, 10),
            (50, 40, 15),
        ];
        let indices: Vec<usize> = (0..rects.len()).collect();
        let chunks = super::partition_row_bands(&indices, 200, 8, |i| rects[i]);

        assert_eq!(chunks.len(), 4);
        assert_eq!((chunks[0].y_start, chunks[0].y_end), (10, 50));
        assert_eq!((chunks[1].y_start, chunks[1].y_end), (50, 70));
        assert_eq!((chunks[2].y_start, chunks[2].y_end), (80, 100));
        assert_eq!((chunks[3].y_start, chunks[3].y_end), (110, 130));

        for pair in chunks.windows(2) {
            assert!(
                pair[0].y_end <= pair[1].y_start,
                "chunks must be disjoint in y: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }

        let mut seen: Vec<usize> = chunks
            .iter()
            .flat_map(|c| c.indices.iter().copied())
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, indices);

        for chunk in &chunks {
            for &idx in &chunk.indices {
                let (y, _, h) = rects[idx];
                assert!(y >= chunk.y_start && y + h <= chunk.y_end);
            }
        }

        let balanced = super::partition_row_bands(&indices, 200, 2, |i| rects[i]);
        assert_eq!(balanced.len(), 2);
        assert!(balanced[0].y_end <= balanced[1].y_start);
        let mut seen_balanced: Vec<usize> = balanced
            .iter()
            .flat_map(|c| c.indices.iter().copied())
            .collect();
        seen_balanced.sort_unstable();
        assert_eq!(seen_balanced, indices);
    }

    #[test]
    fn downsample_2x2_integer_fast_path_matches_general_f32_bit_for_bit() {
        for (sw, sh) in [(2u32, 2u32), (4, 6), (16, 16), (64, 32), (128, 96)] {
            let dw = sw / 2;
            let dh = sh / 2;
            let mut src = vec![0u8; sw as usize * sh as usize * 4];
            for y in 0..sh as usize {
                for x in 0..sw as usize {
                    let off = (y * sw as usize + x) * 4;
                    src[off] = ((x * 53 + y * 97) & 0xff) as u8;
                    src[off + 1] = ((x * 131 + y * 17 + 3) & 0xff) as u8;
                    src[off + 2] = ((x ^ y).wrapping_mul(29) & 0xff) as u8;
                    src[off + 3] = if (x + y) % 5 == 0 { 0 } else { 255 };
                }
            }
            let mut fast = vec![0xaa; dw as usize * dh as usize * 4];
            let mut general = vec![0x55; dw as usize * dh as usize * 4];
            let mut scratch = Vec::new();
            super::downsample_rect_into(
                &src,
                sw as usize * 4,
                0,
                sw,
                sh,
                &mut fast,
                dw as usize * 4,
                0,
                dw,
                dh,
                &mut scratch,
            );
            super::downsample_rect_general_into(
                &src,
                sw as usize * 4,
                0,
                sw,
                sh,
                &mut general,
                dw as usize * 4,
                0,
                dw,
                dh,
                &mut scratch,
            );
            assert_eq!(fast, general, "2x2 fast path diverged for {sw}x{sh}");
        }

        let vals = [0u8, 1, 2, 3, 126, 127, 128, 129, 253, 254, 255];
        let mut scratch = Vec::new();
        for &a in &vals {
            for &b in &vals {
                for &c in &vals {
                    for &d in &vals {
                        let src = [a, b, c, d, b, c, d, a, c, d, a, b, d, a, b, c];
                        let mut fast = [0u8; 4];
                        let mut general = [0u8; 4];
                        super::downsample_rect_into(
                            &src,
                            8,
                            0,
                            2,
                            2,
                            &mut fast,
                            4,
                            0,
                            1,
                            1,
                            &mut scratch,
                        );
                        super::downsample_rect_general_into(
                            &src,
                            8,
                            0,
                            2,
                            2,
                            &mut general,
                            4,
                            0,
                            1,
                            1,
                            &mut scratch,
                        );
                        assert_eq!(fast, general, "rounding mismatch on ({a},{b},{c},{d})");
                    }
                }
            }
        }
    }

    #[test]
    fn shard_band_tasks_pack_multiple_layers_identically_to_sequential() {
        let images: Vec<image::RgbaImage> = (0..18u32)
            .map(|i| {
                let w = 12 + (i % 5) * 6;
                let h = 10 + (i % 4) * 5;
                image::RgbaImage::from_fn(w, h, |x, y| {
                    image::Rgba([
                        (x * 19 + i * 31) as u8,
                        (y * 23 + i * 11) as u8,
                        ((x + y + i) * 7) as u8,
                        if (x + y) % 4 == 0 { 0 } else { 220 },
                    ])
                })
            })
            .collect();
        let page_w = 128u32;
        let page_h = 128u32;
        let mut placements = Vec::new();
        let mut by_layer: Vec<Vec<usize>> = vec![Vec::new(), Vec::new(), Vec::new()];
        let mut x = [0u32; 3];
        let mut y = [0u32; 3];
        let mut row_h = [0u32; 3];
        for (idx, img) in images.iter().enumerate() {
            let layer = if idx < 9 { 0 } else { 2 };
            let (cw, ch) = super::frame_cell_size(img.width(), img.height());
            if x[layer] + cw > page_w {
                x[layer] = 0;
                y[layer] += row_h[layer];
                row_h[layer] = 0;
            }
            placements.push((x[layer], y[layer], cw, ch));
            by_layer[layer].push(idx);
            x[layer] += cw;
            row_h[layer] = row_h[layer].max(ch);
        }

        let mut expected: Vec<Vec<u8>> = (0..3)
            .map(|_| vec![0u8; page_w as usize * page_h as usize * 4])
            .collect();
        let mut col_scratch = Vec::new();
        for (layer, indices) in by_layer.iter().enumerate() {
            for &idx in indices {
                let (px, py, _, _) = placements[idx];
                super::blit_atlas_cell_into_page(
                    &mut expected[layer],
                    page_w,
                    0,
                    px,
                    py,
                    &images[idx],
                    &mut col_scratch,
                );
            }
        }

        let placement_of = |idx: usize| placements[idx];
        let tasks = super::build_shard_band_tasks(&by_layer, page_h, 4, &placement_of);
        assert!(tasks.len() >= 3);

        let actual = std::sync::Mutex::new(
            (0..3)
                .map(|_| vec![0xfe; page_w as usize * page_h as usize * 4])
                .collect::<Vec<_>>(),
        );
        let row_bytes = page_w as usize * 4;
        super::run_shard_band_tasks_parallel(
            &tasks,
            page_w,
            &images,
            4,
            &placement_of,
            &|layer, y0, height, band| {
                let mut pages = actual.lock().unwrap();
                let start = y0 as usize * row_bytes;
                let end = start + height as usize * row_bytes;
                pages[layer as usize][start..end].copy_from_slice(band);
            },
        );
        assert_eq!(actual.into_inner().unwrap(), expected);
    }

    #[test]
    fn multi_shard_bg_cache_lru_promotes_hot_entries_past_cap() {
        assert_eq!(super::MULTI_SHARD_BG_CACHE_CAP, 128);
        let mut cache = super::MultiShardLruCache::new(super::MULTI_SHARD_BG_CACHE_CAP);
        for k in 0..super::MULTI_SHARD_BG_CACHE_CAP {
            cache.insert(k, k * 10);
        }
        assert_eq!(cache.len(), 128);

        assert_eq!(cache.get_promote(&0), Some(0));
        assert_eq!(cache.get_promote(&1), Some(10));

        for k in 128..250 {
            if k % 16 == 0 {
                assert_eq!(cache.get_promote(&0), Some(0));
                assert_eq!(cache.get_promote(&1), Some(10));
            }
            cache.insert(k, k * 10);
        }

        assert_eq!(cache.len(), 128);
        assert_eq!(cache.get_promote(&0), Some(0));
        assert_eq!(cache.get_promote(&1), Some(10));
        assert_eq!(cache.get_promote(&2), None);
        assert_eq!(cache.get_promote(&50), None);
        assert_eq!(cache.get_promote(&249), Some(2490));
    }
}
