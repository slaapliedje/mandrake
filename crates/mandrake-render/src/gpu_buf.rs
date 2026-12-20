use std::borrow::Cow;
use std::marker::PhantomData;
use std::ops::Range;

use bytemuck::Pod;

pub fn checked_rgba_len(width: u32, height: u32) -> Option<usize> {
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

pub fn validate_rgba_texture(device: &wgpu::Device, width: u32, height: u32, rgba: &[u8]) -> bool {
    let max_dim = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return false;
    }
    checked_rgba_len(width, height).is_some_and(|expected| rgba.len() == expected)
}

pub fn clamp_extent_to_limits(
    limits: &wgpu::Limits,
    width: u32,
    height: u32,
    layers: u32,
) -> (u32, u32, u32) {
    let max_dim = limits.max_texture_dimension_2d.max(1);
    let max_layers = limits.max_texture_array_layers.max(1);
    (
        width.clamp(1, max_dim),
        height.clamp(1, max_dim),
        layers.clamp(1, max_layers),
    )
}

pub fn fit_dimensions_to_limit(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let w = width.max(1);
    let h = height.max(1);
    let limit = max_dim.max(1);
    if w <= limit && h <= limit {
        return (w, h);
    }
    let max_side = u64::from(w.max(h));
    let lim = u64::from(limit);
    let new_w = ((u64::from(w) * lim) / max_side).clamp(1, lim) as u32;
    let new_h = ((u64::from(h) * lim) / max_side).clamp(1, lim) as u32;
    (new_w, new_h)
}

pub fn clamp_rgba_image_to_limit(
    img: &image::RgbaImage,
    max_dim: u32,
) -> Cow<'_, image::RgbaImage> {
    let (w, h) = (img.width(), img.height());
    let limit = max_dim.max(1);
    if w <= limit && h <= limit {
        return Cow::Borrowed(img);
    }
    let (dw, dh) = fit_dimensions_to_limit(w, h, limit);
    Cow::Owned(image::imageops::resize(
        img,
        dw,
        dh,
        image::imageops::FilterType::Triangle,
    ))
}

pub fn next_grown_capacity(
    current_capacity: usize,
    required: usize,
    min_capacity: usize,
    elem_size: usize,
    max_buffer_size: u64,
) -> Option<(usize, u64)> {
    if elem_size == 0 || max_buffer_size == 0 {
        return None;
    }
    let elem_bytes = u64::try_from(elem_size).ok()?;
    let max_elems = usize::try_from(max_buffer_size / elem_bytes).unwrap_or(usize::MAX);
    if required > max_elems {
        return None;
    }
    let min_cap = min_capacity.max(1).min(max_elems);
    let target = required.max(current_capacity).max(min_cap);
    let grown = target
        .checked_next_power_of_two()
        .unwrap_or(max_elems)
        .min(max_elems);
    let cap = grown.max(required);
    let raw_bytes = u64::try_from(cap).ok()?.checked_mul(elem_bytes)?;
    let aligned_bytes = raw_bytes.checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)?;
    if aligned_bytes > max_buffer_size {
        return None;
    }
    Some((cap, aligned_bytes))
}

pub struct GrowableGpuBuffer<T: Pod> {
    buffer: Option<wgpu::Buffer>,
    capacity: usize,
    len: u32,
    min_capacity: usize,
    usage: wgpu::BufferUsages,
    label: &'static str,
    _marker: PhantomData<T>,
}

impl<T: Pod> Drop for GrowableGpuBuffer<T> {
    fn drop(&mut self) {
        if let Some(buf) = &self.buffer {
            buf.destroy();
        }
    }
}

impl<T: Pod> GrowableGpuBuffer<T> {
    pub fn new(usage: wgpu::BufferUsages, min_capacity: usize, label: &'static str) -> Self {
        Self {
            buffer: None,
            capacity: 0,
            len: 0,
            min_capacity: min_capacity.max(1),
            usage: usage | wgpu::BufferUsages::COPY_DST,
            label,
            _marker: PhantomData,
        }
    }

    pub fn with_capacity(
        device: &wgpu::Device,
        initial_capacity: usize,
        min_capacity: usize,
        usage: wgpu::BufferUsages,
        label: &'static str,
    ) -> Self {
        let mut buf = Self::new(usage, min_capacity, label);
        let initial = initial_capacity.max(1);
        let _ = buf.allocate_exact_or_clamped(device, initial, label);
        buf
    }

    pub fn from_slice(
        device: &wgpu::Device,
        data: &[T],
        min_capacity: usize,
        usage: wgpu::BufferUsages,
        label: &'static str,
    ) -> Self {
        use wgpu::util::DeviceExt;
        if data.is_empty() {
            return Self::with_capacity(device, 1, min_capacity, usage, label);
        }
        let bytes = bytemuck::cast_slice(data);
        let max_bytes = device.limits().max_buffer_size;
        if (bytes.len() as u64) <= max_bytes
            && (bytes.len() as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
        {
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytes,
                usage: usage | wgpu::BufferUsages::COPY_DST,
            });
            return Self {
                buffer: Some(buffer),
                capacity: data.len(),
                len: u32::try_from(data.len()).unwrap_or(u32::MAX),
                min_capacity: min_capacity.max(1),
                usage: usage | wgpu::BufferUsages::COPY_DST,
                label,
                _marker: PhantomData,
            };
        }
        Self::with_capacity(device, 1, min_capacity, usage, label)
    }

    fn allocate_exact_or_clamped(
        &mut self,
        device: &wgpu::Device,
        count: usize,
        label: &str,
    ) -> bool {
        let elem_size = std::mem::size_of::<T>();
        if elem_size == 0 {
            return false;
        }
        let max_bytes = device.limits().max_buffer_size;
        let Some(raw_bytes) = u64::try_from(count)
            .ok()
            .and_then(|c| c.checked_mul(elem_size as u64))
        else {
            return false;
        };
        let Some(aligned) = raw_bytes.checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT) else {
            return false;
        };
        if aligned > max_bytes {
            return false;
        }
        let next = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: aligned,
            usage: self.usage,
            mapped_at_creation: false,
        });
        if let Some(old) = self.buffer.replace(next) {
            old.destroy();
        }
        self.capacity = count;
        true
    }

    pub fn byte_offset_for(count: usize) -> Option<u64> {
        u64::try_from(count)
            .ok()?
            .checked_mul(u64::try_from(std::mem::size_of::<T>()).ok()?)
    }

    pub fn ensure_capacity(
        &mut self,
        device: &wgpu::Device,
        required: usize,
    ) -> Option<&wgpu::Buffer> {
        self.ensure_capacity_with_config(device, required, self.label, self.min_capacity)
    }

    pub fn ensure_capacity_with_config(
        &mut self,
        device: &wgpu::Device,
        required: usize,
        label: &str,
        min_capacity: usize,
    ) -> Option<&wgpu::Buffer> {
        let needed = required.max(1);
        if self.buffer.is_none() || needed > self.capacity {
            let (new_cap, byte_size) = next_grown_capacity(
                self.capacity,
                needed,
                min_capacity,
                std::mem::size_of::<T>(),
                device.limits().max_buffer_size,
            )?;
            let next = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: byte_size,
                usage: self.usage,
                mapped_at_creation: false,
            });
            if let Some(old) = self.buffer.replace(next) {
                old.destroy();
            }
            self.capacity = new_cap;
        }
        self.buffer.as_ref()
    }

    fn write_bytes_aligned(
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        offset: u64,
        bytes: &[u8],
    ) -> bool {
        let align = wgpu::COPY_BUFFER_ALIGNMENT as usize;
        let padded_len =
            match (bytes.len() as u64).checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT) {
                Some(v) => v,
                None => return false,
            };
        if offset
            .checked_add(padded_len)
            .is_none_or(|end| end > buffer.size())
        {
            return false;
        }
        let rem = bytes.len() % align;
        let main_len = bytes.len() - rem;
        if main_len > 0 {
            queue.write_buffer(buffer, offset, &bytes[..main_len]);
        }
        if rem > 0 {
            let mut tail = [0u8; 4];
            tail[..rem].copy_from_slice(&bytes[main_len..]);
            queue.write_buffer(buffer, offset + main_len as u64, &tail);
        }
        true
    }

    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[T]) -> bool {
        self.upload_with_config(device, queue, data, self.label, self.min_capacity)
    }

    pub fn upload_with_config(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &[T],
        label: &str,
        min_capacity: usize,
    ) -> bool {
        self.len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        if data.is_empty() {
            return true;
        }
        let Some(buf) = self.ensure_capacity_with_config(device, data.len(), label, min_capacity)
        else {
            self.len = 0;
            tracing::error!(
                "GPU buffer '{}' failed to grow for {} elements ({} B each)",
                label,
                data.len(),
                std::mem::size_of::<T>(),
            );
            return false;
        };
        let bytes = bytemuck::cast_slice(data);
        if !Self::write_bytes_aligned(queue, buf, 0, bytes) {
            self.len = 0;
            return false;
        }
        true
    }

    pub fn upload_at(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        elem_offset: usize,
        data: &[T],
    ) -> Option<Range<u64>> {
        if data.is_empty() {
            return None;
        }
        let end_elems = elem_offset.checked_add(data.len())?;
        let start_bytes = Self::byte_offset_for(elem_offset)?;
        let len_bytes = Self::byte_offset_for(data.len())?;
        let end_bytes = start_bytes.checked_add(len_bytes)?;
        let buf = self.ensure_capacity(device, end_elems)?;
        let bytes = bytemuck::cast_slice(data);
        if !Self::write_bytes_aligned(queue, buf, start_bytes, bytes) {
            return None;
        }
        Some(start_bytes..end_bytes)
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub enum OffscreenReadbackError {
    ChannelClosed,
    MapFailed(wgpu::BufferAsyncError),
    MappedRangeFailed(String),
    SizeOverflow,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for OffscreenReadbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ChannelClosed => write!(f, "GPU readback channel closed"),
            Self::MapFailed(e) => write!(f, "GPU readback map failed: {e}"),
            Self::MappedRangeFailed(e) => write!(f, "GPU readback range failed: {e}"),
            Self::SizeOverflow => write!(f, "GPU readback buffer size overflow"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for OffscreenReadbackError {}

pub struct OffscreenTarget {
    pub texture: wgpu::Texture,
    depth_texture: wgpu::Texture,
    pub color: wgpu::TextureView,
    pub interface: wgpu::TextureView,
    pub depth: wgpu::TextureView,
    pub size: (u32, u32),
}

impl Drop for OffscreenTarget {
    fn drop(&mut self) {
        self.texture.destroy();
        self.depth_texture.destroy();
    }
}

impl OffscreenTarget {
    pub fn new(
        device: &wgpu::Device,
        size: (u32, u32),
        color_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
        extra_color_usage: wgpu::TextureUsages,
        depth_usage: wgpu::TextureUsages,
        label_prefix: &str,
    ) -> Self {
        let (width, height, _) = clamp_extent_to_limits(&device.limits(), size.0, size.1, 1);
        let view_formats_storage = [interface_format];
        let view_formats: &[wgpu::TextureFormat] = if interface_format != color_format {
            &view_formats_storage
        } else {
            &[]
        };
        let color_label = format!("{label_prefix} Color Texture");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(&color_label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | extra_color_usage,
            view_formats,
        });
        let color = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let interface = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(interface_format),
            ..Default::default()
        });
        let depth_label = format!("{label_prefix} Depth Texture");
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(&depth_label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | depth_usage,
            view_formats: &[],
        });
        let depth = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            depth_texture: depth_tex,
            color,
            interface,
            depth,
            size: (width, height),
        }
    }

    pub fn row_layout(&self) -> Option<(u32, u32)> {
        let width = self.texture.width();
        let pixel = self.texture.format().block_copy_size(None).unwrap_or(4);
        let row_bytes = width.checked_mul(pixel)?;
        let padded_bytes =
            row_bytes.checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)?;
        Some((row_bytes, padded_bytes))
    }

    pub fn create_staging_buffer(&self, device: &wgpu::Device, label: &str) -> wgpu::Buffer {
        let (_, bytes_per_row) = self.row_layout().expect("offscreen row layout fits in u32");
        let height = self.texture.height();
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(bytes_per_row) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_into(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut encoder: wgpu::CommandEncoder,
        staging: &wgpu::Buffer,
        out: &mut Vec<u8>,
    ) -> Result<(), OffscreenReadbackError> {
        let (width, height) = (self.texture.width(), self.texture.height());
        let (row_bytes_u32, bytes_per_row) = self
            .row_layout()
            .ok_or(OffscreenReadbackError::SizeOverflow)?;
        let row_bytes = row_bytes_u32 as usize;
        let total = row_bytes
            .checked_mul(height as usize)
            .ok_or(OffscreenReadbackError::SizeOverflow)?;
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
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
        rx.recv()
            .map_err(|_| OffscreenReadbackError::ChannelClosed)?
            .map_err(OffscreenReadbackError::MapFailed)?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| OffscreenReadbackError::MappedRangeFailed(e.to_string()))?;
        out.clear();
        out.reserve(total);
        if bytes_per_row as usize == row_bytes {
            out.extend_from_slice(&data[..total]);
        } else {
            for row in data
                .chunks_exact(bytes_per_row as usize)
                .take(height as usize)
            {
                out.extend_from_slice(&row[..row_bytes]);
            }
        }
        drop(data);
        staging.unmap();
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn read(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: wgpu::CommandEncoder,
    ) -> Result<Vec<u8>, OffscreenReadbackError> {
        let staging = self.create_staging_buffer(device, "Offscreen Readback Staging");
        let mut pixels = Vec::new();
        self.read_into(device, queue, encoder, &staging, &mut pixels)?;
        Ok(pixels)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn readback(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Vec<u8>, OffscreenReadbackError> {
        let encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Offscreen Readback Encoder"),
        });
        self.read(device, queue, encoder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growable_capacity_doubles_and_respects_min() {
        let max_bytes = 256 * 1024 * 1024;
        assert_eq!(
            next_grown_capacity(0, 1, 64, 16, max_bytes),
            Some((64, 1024))
        );
        assert_eq!(
            next_grown_capacity(64, 65, 64, 16, max_bytes),
            Some((128, 2048))
        );
        assert_eq!(
            next_grown_capacity(128, 256, 64, 16, max_bytes),
            Some((256, 4096))
        );
        assert_eq!(
            next_grown_capacity(256, 257, 64, 16, max_bytes),
            Some((512, 8192))
        );
    }

    #[test]
    fn growable_capacity_rejects_overflow_and_limit_exceedance() {
        assert_eq!(next_grown_capacity(0, usize::MAX, 64, 16, u64::MAX), None);
        assert_eq!(next_grown_capacity(0, 1, 64, 0, 1024), None);
        assert_eq!(next_grown_capacity(0, 100, 16, 16, 1024), None);
        assert_eq!(next_grown_capacity(0, 64, 16, 16, 1024), Some((64, 1024)));
        assert_eq!(next_grown_capacity(0, 50, 16, 16, 1024), Some((64, 1024)));
        assert_eq!(next_grown_capacity(0, 60, 16, 16, 1000), Some((62, 992)));
    }

    #[test]
    fn growable_capacity_aligns_byte_buffers_to_copy_alignment() {
        assert_eq!(next_grown_capacity(0, 5, 1, 1, 1024), Some((8, 8)));
        assert_eq!(next_grown_capacity(0, 5, 1, 1, 7), None);
    }

    #[test]
    fn clamp_extent_and_fit_dimensions_enforce_limits() {
        let mut limits = wgpu::Limits::downlevel_webgl2_defaults();
        limits.max_texture_dimension_2d = 2048;
        limits.max_texture_array_layers = 256;
        assert_eq!(clamp_extent_to_limits(&limits, 0, 0, 0), (1, 1, 1));
        assert_eq!(
            clamp_extent_to_limits(&limits, 4096, 8192, 512),
            (2048, 2048, 256)
        );
        assert_eq!(fit_dimensions_to_limit(4096, 2048, 2048), (2048, 1024));
        assert_eq!(fit_dimensions_to_limit(100, 4000, 2000), (50, 2000));
        assert_eq!(fit_dimensions_to_limit(100, 200, 2048), (100, 200));
    }
}
