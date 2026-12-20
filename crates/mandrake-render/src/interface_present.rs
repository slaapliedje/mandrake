use std::num::NonZeroU64;

use mandrake_view::canvas_fit::CanvasFit;
use mandrake_view::interface_picture::{
    BackdropGpuLayer, EDGE_ROWS, InterfaceFilter, InterfaceLayer, InterfacePicture, MenuCanvas,
    TEXTURE_PAD_ROWS,
};

use crate::interface_frame::InterfaceFrame;
use crate::interface_scale::{InterfaceScaler, ScrollDraw};
use crate::overlay::{OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use crate::screen_fade::ScreenFade;

const BACKDROP_UNIFORM_SLOTS: u32 = 32;

const BACKDROP_SHADER_SRC: &str = r#"
struct BackdropParams {
    uv_crop: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: BackdropParams;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    var out: VsOut;
    out.pos = vec4<f32>(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
    out.uv = mix(params.uv_crop.xy, params.uv_crop.zw, corner);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(tex, samp, in.uv);
}
"#;

struct BackdropTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

impl Drop for BackdropTexture {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

struct BackdropGpu {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    param_stride: u32,
    param_slot: u32,
    format: wgpu::TextureFormat,
    texture: Option<BackdropTexture>,
    generation: u64,
}

impl BackdropGpu {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Menu Backdrop Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<[f32; 4]>() as u64),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Menu Backdrop Pipeline Layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Menu Backdrop WGSL Shader"),
            source: wgpu::ShaderSource::Wgsl(BACKDROP_SHADER_SRC.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Menu Backdrop Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Menu Backdrop Linear Sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let param_stride = crate::interface_scale::aligned_uniform_stride(
            std::mem::size_of::<[f32; 4]>() as u32,
            device.limits().min_uniform_buffer_offset_alignment,
        );
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Menu Backdrop Params"),
            size: u64::from(BACKDROP_UNIFORM_SLOTS) * u64::from(param_stride),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            layout,
            sampler,
            params,
            param_stride,
            param_slot: 0,
            format,
            texture: None,
            generation: 0,
        }
    }

    fn upload_if_needed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        backdrop: BackdropGpuLayer<'_>,
    ) {
        if self.generation == backdrop.generation && self.texture.is_some() {
            return;
        }
        let tex_format = if self.format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let recreate = self
            .texture
            .as_ref()
            .is_none_or(|t| t.width != backdrop.width || t.height != backdrop.height);
        if recreate {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Menu Backdrop Texture"),
                size: wgpu::Extent3d {
                    width: backdrop.width,
                    height: backdrop.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: tex_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Menu Backdrop Bind Group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.params,
                            offset: 0,
                            size: NonZeroU64::new(std::mem::size_of::<[f32; 4]>() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.texture = Some(BackdropTexture {
                texture,
                bind_group,
                width: backdrop.width,
                height: backdrop.height,
            });
        }
        if let Some(tex) = &self.texture {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                backdrop.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * backdrop.width),
                    rows_per_image: Some(backdrop.height),
                },
                wgpu::Extent3d {
                    width: backdrop.width,
                    height: backdrop.height,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.generation = backdrop.generation;
    }

    fn draw(
        &mut self,
        frame: &mut InterfaceFrame<'_>,
        backdrop: BackdropGpuLayer<'_>,
        fit: CanvasFit,
    ) {
        if backdrop.width == 0
            || backdrop.height == 0
            || backdrop.rgba.len() < (backdrop.width as usize) * (backdrop.height as usize) * 4
            || frame.size.0 == 0
            || frame.size.1 == 0
        {
            return;
        }
        let x = (fit.origin.0 as f32).clamp(0.0, frame.size.0 as f32);
        let y = (fit.origin.1 as f32).clamp(0.0, frame.size.1 as f32);
        let w = (fit.size.0 as f32).min(frame.size.0 as f32 - x);
        let h = (fit.size.1 as f32).min(frame.size.1 as f32 - y);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.upload_if_needed(frame.device, frame.queue, backdrop);
        let Some(tex) = &self.texture else {
            return;
        };
        let offset = self.param_slot * self.param_stride;
        self.param_slot = (self.param_slot + 1) % BACKDROP_UNIFORM_SLOTS;
        frame.queue.write_buffer(
            &self.params,
            u64::from(offset),
            bytemuck::bytes_of(&backdrop.uv_crop),
        );
        let mut pass = frame
            .encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Menu Backdrop Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: frame.target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &tex.bind_group, &[offset]);
        pass.draw(0..4, 0..1);
    }
}

pub struct MenuCanvasGpu {
    overlay: OverlayRenderer,
    scaler: InterfaceScaler,
    backdrop: BackdropGpu,
    screen_fade: ScreenFade,
    image: Option<OverlayImage>,
    revision: u64,
    prologue_generation: u64,
}

impl MenuCanvasGpu {
    pub fn new(frame: &InterfaceFrame<'_>) -> Self {
        Self {
            overlay: OverlayRenderer::new(frame.device, frame.format),
            scaler: InterfaceScaler::new(frame.device, frame.format),
            backdrop: BackdropGpu::new(frame.device, frame.format),
            screen_fade: ScreenFade::new(frame.device, frame.format),
            image: None,
            revision: u64::MAX,
            prologue_generation: 0,
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut InterfaceFrame<'_>,
        menu: MenuCanvas<'_>,
        filter: InterfaceFilter,
    ) {
        let canvas = menu.size;
        let fit = CanvasFit::new(frame.size, canvas);
        if let Some(backdrop) = menu.backdrop {
            self.backdrop.draw(frame, backdrop, fit);
        }
        let changed = self.revision != menu.revision;
        if changed {
            let (w, h) = (menu.canvas.width as u32, menu.canvas.height as u32);
            let rgba = if menu.backdrop.is_some() {
                menu.canvas
                    .pixels
                    .iter()
                    .flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8])
                    .collect()
            } else {
                menu.canvas.to_rgba()
            };
            match &self.image {
                Some(image) if (image.width, image.height) == (w, h) => {
                    OverlayRenderer::update_image(frame.queue, image, &rgba);
                }
                _ => {
                    self.image =
                        Some(
                            self.overlay
                                .create_image(frame.device, frame.queue, w, h, &rgba),
                        );
                }
            }
            self.revision = menu.revision;
        }
        if let (true, Some(image)) = (changed, self.image.as_ref()) {
            let draw = OverlayDraw::at(OverlayLayer::Dialog, image, 0, 0, 0xff);
            let layer = self.scaler.layer_view(frame.device, canvas);
            self.overlay.encode_cleared(
                frame.device,
                frame.queue,
                frame.encoder,
                layer,
                canvas,
                &[draw],
            );
        }
        self.scaler.composite_into(
            frame.queue,
            frame.encoder,
            frame.target,
            Some([fit.origin.0, fit.origin.1, fit.size.0, fit.size.1]),
            frame.size,
            filter,
        );
        if let Some(prol) = menu.prologue
            && self.prologue_generation != prol.generation
        {
            let (w, h, rgba) = prol.to_padded_premultiplied_rgba(TEXTURE_PAD_ROWS as u32);
            self.scaler
                .set_scroll_layer(frame.device, frame.queue, w, h, &rgba);
            self.prologue_generation = prol.generation;
        }
        if let Some((rect, scroll, strength, true)) = menu.scroll {
            let scale_x = fit.size.0 as f32 / canvas.0.max(1) as f32;
            let scale_y = fit.size.1 as f32 / canvas.1.max(1) as f32;
            let draw = ScrollDraw {
                dst: [
                    fit.origin.0 as f32 + rect.left as f32 * scale_x,
                    fit.origin.1 as f32 + rect.top as f32 * scale_y,
                    rect.width() as f32 * scale_x,
                    rect.height() as f32 * scale_y,
                ],
                view_size: [rect.width() as f32, rect.height() as f32],
                uv_offset: [0.0, scroll + TEXTURE_PAD_ROWS as f32],
                fade_rows: EDGE_ROWS as f32,
                alpha: (strength as f32 / 255.0).clamp(0.0, 1.0),
            };
            self.scaler.composite_scroll(
                frame.queue,
                frame.encoder,
                frame.target,
                frame.size,
                draw,
                filter,
            );
        }
        let fade = menu.fade_to_black.clamp(0.0, 1.0);
        if fade > 0.0 {
            self.screen_fade.encode(frame.encoder, frame.target, fade);
        }
    }
}

pub struct InterfacePresenter {
    menu: MenuCanvasGpu,
    overlay: OverlayRenderer,
    scaler: InterfaceScaler,
    images: Vec<OverlayImage>,
    revision: u64,
}

impl InterfacePresenter {
    pub fn new(frame: &InterfaceFrame<'_>) -> Self {
        Self {
            menu: MenuCanvasGpu::new(frame),
            overlay: OverlayRenderer::new(frame.device, frame.format),
            scaler: InterfaceScaler::new(frame.device, frame.format),
            images: Vec::new(),
            revision: u64::MAX,
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut InterfaceFrame<'_>,
        picture: InterfacePicture<'_>,
        filter: InterfaceFilter,
    ) {
        match picture {
            InterfacePicture::Menu(menu) => self.menu.draw(frame, menu, filter),
            InterfacePicture::Layers { layers, revision } => {
                self.draw_layers(frame, &layers, revision, filter);
            }
        }
    }

    fn draw_layers(
        &mut self,
        frame: &mut InterfaceFrame<'_>,
        layers: &[InterfaceLayer<'_>],
        revision: u64,
        filter: InterfaceFilter,
    ) {
        if self.revision != revision {
            self.images.truncate(layers.len());
            for (i, layer) in layers.iter().enumerate() {
                let (w, h) = (layer.bitmap.width as u32, layer.bitmap.height as u32);
                let rgba = layer.bitmap.to_rgba();
                match self.images.get(i) {
                    Some(image) if (image.width, image.height) == (w, h) => {
                        OverlayRenderer::update_image(frame.queue, image, &rgba);
                    }
                    _ => {
                        let image =
                            self.overlay
                                .create_image(frame.device, frame.queue, w, h, &rgba);
                        if i < self.images.len() {
                            self.images[i] = image;
                        } else {
                            self.images.push(image);
                        }
                    }
                }
            }
            self.revision = revision;
        }
        let mut draws: Vec<OverlayDraw<'_>> = Vec::new();
        for (layer, image) in layers.iter().zip(&self.images) {
            let (w, h) = (layer.bitmap.width, layer.bitmap.height);
            if w <= 0 || h <= 0 {
                continue;
            }
            if layer.dst[2] != w || layer.dst[3] != h {
                if !draws.is_empty() {
                    self.overlay.encode(
                        frame.device,
                        frame.queue,
                        frame.encoder,
                        frame.target,
                        frame.size,
                        &draws,
                    );
                    draws.clear();
                }
                let src_size = (w as u32, h as u32);
                let draw = OverlayDraw::at(OverlayLayer::Dialog, image, 0, 0, 0xff);
                let view = self.scaler.layer_view(frame.device, src_size);
                self.overlay.encode_cleared(
                    frame.device,
                    frame.queue,
                    frame.encoder,
                    view,
                    src_size,
                    &[draw],
                );
                self.scaler.composite_into(
                    frame.queue,
                    frame.encoder,
                    frame.target,
                    Some(layer.dst),
                    frame.size,
                    filter,
                );
            } else {
                let mut draw = OverlayDraw::at(OverlayLayer::Dialog, image, 0, 0, 0xff);
                draw.dst = layer.dst;
                draws.push(draw);
            }
        }
        if !draws.is_empty() {
            self.overlay.encode(
                frame.device,
                frame.queue,
                frame.encoder,
                frame.target,
                frame.size,
                &draws,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::font::Bitmap32;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    fn headless_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter =
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn render_and_read(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        presenter: &mut InterfacePresenter,
        menu: MenuCanvas<'_>,
        size: (u32, u32),
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Test Target"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        let mut frame = InterfaceFrame {
            device,
            queue,
            encoder: &mut encoder,
            target: &target_view,
            format,
            size,
        };
        presenter.draw(
            &mut frame,
            InterfacePicture::Menu(menu),
            InterfaceFilter::Linear,
        );

        let bpr = (size.0 * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Readback"),
            size: u64::from(bpr) * u64::from(size.1),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(size.1),
                },
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let mut out = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        for row in 0..size.1 as usize {
            let start = row * bpr as usize;
            out.extend_from_slice(&data[start..start + (size.0 * 4) as usize]);
        }
        drop(data);
        readback.unmap();
        out
    }

    #[test]
    fn backdrop_wgsl_parses() {
        let module = naga::front::wgsl::parse_str(BACKDROP_SHADER_SRC);
        assert!(module.is_ok(), "{:?}", module.err());
    }

    #[test]
    fn menu_canvas_gpu_composites_backdrop_uv_crop_and_overlay() {
        let Some((device, queue)) = headless_gpu() else {
            return;
        };
        let size = (64, 64);
        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let dummy_view = dummy_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut dummy_enc =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let init_frame = InterfaceFrame {
            device: &device,
            queue: &queue,
            encoder: &mut dummy_enc,
            target: &dummy_view,
            format: wgpu::TextureFormat::Rgba8Unorm,
            size,
        };
        let mut presenter = InterfacePresenter::new(&init_frame);

        let mut backdrop_rgba = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                let o = (y * 64 + x) * 4;
                let color = match (x >= 32, y >= 32) {
                    (false, false) => [200, 20, 20, 255],
                    (true, false) => [20, 200, 20, 255],
                    (false, true) => [20, 20, 200, 255],
                    (true, true) => [200, 200, 20, 255],
                };
                backdrop_rgba[o..o + 4].copy_from_slice(&color);
            }
        }

        let mut overlay = Bitmap32::new(64, 64, 0x0000_0000);
        for y in 8..24 {
            for x in 8..24 {
                overlay.set(x, y, 0x8000_00ff);
            }
        }

        let px_at = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
            let o = (y * 64 + x) * 4;
            [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
        };

        let full = render_and_read(
            &device,
            &queue,
            &mut presenter,
            MenuCanvas {
                canvas: &overlay,
                revision: 1,
                size,
                backdrop: Some(BackdropGpuLayer {
                    generation: 1,
                    width: 64,
                    height: 64,
                    rgba: &backdrop_rgba,
                    uv_crop: [0.0, 0.0, 1.0, 1.0],
                }),
                prologue: None,
                scroll: None,
                fade_to_black: 0.0,
            },
            size,
        );
        let bg_tr = px_at(&full, 48, 16);
        assert!(
            bg_tr[1] > 180 && bg_tr[0] < 40,
            "top-right green: {bg_tr:?}"
        );
        let blended = px_at(&full, 16, 16);
        assert!(
            blended[0] > 80 && blended[0] < 120 && blended[2] > 110 && blended[2] < 150,
            "semi-transparent blue over red backdrop: {blended:?}"
        );

        let zoomed = render_and_read(
            &device,
            &queue,
            &mut presenter,
            MenuCanvas {
                canvas: &overlay,
                revision: 1,
                size,
                backdrop: Some(BackdropGpuLayer {
                    generation: 1,
                    width: 64,
                    height: 64,
                    rgba: &backdrop_rgba,
                    uv_crop: [0.55, 0.05, 0.95, 0.45],
                }),
                prologue: None,
                scroll: None,
                fade_to_black: 0.0,
            },
            size,
        );
        let z_bl = px_at(&zoomed, 16, 48);
        assert!(
            z_bl[1] > 180 && z_bl[0] < 40,
            "zoomed crop into top-right green quadrant fills bottom-left: {z_bl:?}"
        );
        let z_blended = px_at(&zoomed, 16, 16);
        assert!(
            z_blended[1] > 80 && z_blended[1] < 120 && z_blended[2] > 110 && z_blended[2] < 150,
            "same cached overlay blends over zoomed green backdrop: {z_blended:?}"
        );
    }
}
