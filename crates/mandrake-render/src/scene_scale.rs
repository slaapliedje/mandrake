const BLIT_SHADER: &str = r#"
@group(0) @binding(0) var t_scene: texture_2d<f32>;
@group(0) @binding(1) var s_scene: sampler;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.position = vec4<f32>(p * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
    out.uv = vec2<f32>(p.x, 1.0 - p.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(t_scene, s_scene, in.uv);
}
"#;

pub fn is_native_scale(scale: f32) -> bool {
    (scale - 1.0).abs() < 1e-3
}

pub fn scaled_dimensions(surface: (u32, u32), scale: f32, max_dim: u32) -> (u32, u32) {
    if is_native_scale(scale) {
        return surface;
    }
    let limit = max_dim.max(1);
    let mut w = (surface.0 as f32) * scale;
    let mut h = (surface.1 as f32) * scale;
    let max_f = limit as f32;
    let peak = w.max(h);
    if peak > max_f {
        let fit = max_f / peak;
        w *= fit;
        h *= fit;
    }
    (
        (w.round().max(1.0) as u32).min(limit),
        (h.round().max(1.0) as u32).min(limit),
    )
}

pub struct SceneScaleTarget {
    color_texture: wgpu::Texture,
    color_view: wgpu::TextureView,
    interface_view: wgpu::TextureView,
    depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    size: (u32, u32),
    scene_format: wgpu::TextureFormat,
    interface_format: wgpu::TextureFormat,
    sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
}

impl Drop for SceneScaleTarget {
    fn drop(&mut self) {
        self.color_texture.destroy();
        self.depth_texture.destroy();
    }
}

impl SceneScaleTarget {
    pub fn new(
        device: &wgpu::Device,
        size: (u32, u32),
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
    ) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Scene Scale Layout"),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Scene Scale Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Scene Scale Shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Scene Scale Pipeline Layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        // Sampling the scene view (*Srgb on 8-bit sRGB surfaces, Rgba16Float on FrameCanvas)
        // and targeting the same format lets hardware handle sRGB decode/encode symmetrically
        // without gamma shift.
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Scene Scale Pipeline"),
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
                    format: scene_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let size = (size.0.max(1), size.1.max(1));
        let (color_texture, color_view, interface_view, depth_texture, depth_view, bind_group) =
            Self::allocate(
                device,
                size,
                scene_format,
                interface_format,
                &bind_group_layout,
                &sampler,
            );
        Self {
            color_texture,
            color_view,
            interface_view,
            depth_texture,
            depth_view,
            size,
            scene_format,
            interface_format,
            sampler,
            bind_group_layout,
            bind_group,
            pipeline,
        }
    }

    fn allocate(
        device: &wgpu::Device,
        (width, height): (u32, u32),
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> (
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::BindGroup,
    ) {
        let view_formats: &[wgpu::TextureFormat] = if interface_format != scene_format {
            &[interface_format]
        } else {
            &[]
        };
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let color_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Scene Scale Color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: scene_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats,
        });
        let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(scene_format),
            ..Default::default()
        });
        let interface_view = color_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(interface_format),
            ..Default::default()
        });
        let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Scene Scale Depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Scene Scale Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&color_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        (
            color_texture,
            color_view,
            interface_view,
            depth_texture,
            depth_view,
            bind_group,
        )
    }

    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        let size = (size.0.max(1), size.1.max(1));
        if self.size != size {
            self.color_texture.destroy();
            self.depth_texture.destroy();
            let (color_texture, color_view, interface_view, depth_texture, depth_view, bind_group) =
                Self::allocate(
                    device,
                    size,
                    self.scene_format,
                    self.interface_format,
                    &self.bind_group_layout,
                    &self.sampler,
                );
            self.color_texture = color_texture;
            self.color_view = color_view;
            self.interface_view = interface_view;
            self.depth_texture = depth_texture;
            self.depth_view = depth_view;
            self.bind_group = bind_group;
            self.size = size;
        }
    }

    pub fn ensure<'a>(
        slot: &'a mut Option<Self>,
        device: &wgpu::Device,
        native_size: (u32, u32),
        scale: f32,
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
    ) -> Option<&'a Self> {
        let scaled =
            scaled_dimensions(native_size, scale, device.limits().max_texture_dimension_2d);
        if is_native_scale(scale) || scaled == native_size {
            *slot = None;
            return None;
        }
        let matches = slot.as_ref().is_some_and(|t| {
            t.scene_format == scene_format && t.interface_format == interface_format
        });
        if matches {
            if let Some(target) = slot.as_mut() {
                target.resize(device, scaled);
            }
        } else {
            *slot = Some(Self::new(device, scaled, scene_format, interface_format));
        }
        slot.as_ref()
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn color_texture(&self) -> &wgpu::Texture {
        &self.color_texture
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        &self.color_view
    }

    pub fn interface_view(&self) -> &wgpu::TextureView {
        &self.interface_view
    }

    pub fn depth_view(&self) -> &wgpu::TextureView {
        &self.depth_view
    }

    pub fn blit(&self, encoder: &mut wgpu::CommandEncoder, dst_color: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Scene Scale Blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view: dst_color,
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_wgsl_parses_cleanly() {
        let parsed = naga::front::wgsl::parse_str(BLIT_SHADER);
        assert!(parsed.is_ok(), "WGSL parse failed: {:?}", parsed.err());
    }

    #[test]
    fn scaled_dimensions_handles_native_downscale_supersample_and_max_dim() {
        assert_eq!(scaled_dimensions((1920, 1080), 1.0, 8192), (1920, 1080));
        assert_eq!(scaled_dimensions((1920, 1080), 0.9995, 8192), (1920, 1080));
        assert_eq!(scaled_dimensions((1920, 1080), 1.0005, 8192), (1920, 1080));
        assert_eq!(scaled_dimensions((1920, 1080), 0.5, 8192), (960, 540));
        assert_eq!(scaled_dimensions((1920, 1080), 0.75, 8192), (1440, 810));
        assert_eq!(scaled_dimensions((1280, 720), 0.67, 8192), (858, 482));
        assert_eq!(scaled_dimensions((1920, 1080), 1.5, 8192), (2880, 1620));
        assert_eq!(scaled_dimensions((1920, 1080), 2.0, 8192), (3840, 2160));
        assert_eq!(scaled_dimensions((5120, 2880), 2.0, 8192), (8192, 4608));
        assert_eq!(scaled_dimensions((2880, 5120), 2.0, 8192), (4608, 8192));
        assert_eq!(scaled_dimensions((5120, 2880), 2.0, 16384), (10240, 5760));
        assert_eq!(scaled_dimensions((2, 2), 0.25, 8192), (1, 1));
    }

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
            label: Some("SceneScale Test Device"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .ok()
    }

    fn read_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
    ) -> Vec<u8> {
        let (width, height) = (texture.width(), texture.height());
        let pixel = texture.format().block_copy_size(None).unwrap_or(4);
        let row_bytes = (width * pixel) as usize;
        let bytes_per_row = (width * pixel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SceneScale Readback"),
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

    fn clear_color(
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        color: wgpu::Color,
    ) {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("SceneScale Test Clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                depth_slice: None,
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
    }

    #[test]
    fn ensure_returns_none_at_native_scale() {
        let Some((device, _queue)) = test_device() else {
            return;
        };
        let mut slot = None;
        assert!(
            SceneScaleTarget::ensure(
                &mut slot,
                &device,
                (1280, 720),
                1.0,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Rgba8Unorm,
            )
            .is_none()
        );
        assert!(slot.is_none());
    }

    #[test]
    fn zero_gamma_shift_on_srgb8_and_rgba16float() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let size = (16, 16);
        let test_colors = [
            wgpu::Color {
                r: 0.05,
                g: 0.18,
                b: 0.52,
                a: 1.0,
            },
            wgpu::Color {
                r: 0.214,
                g: 0.5,
                b: 0.78,
                a: 1.0,
            },
        ];

        for color in test_colors {
            // 8-bit sRGB surface
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let direct = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Direct Srgb8"),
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
            let blitted = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Blitted Srgb8"),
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
            let scaled =
                SceneScaleTarget::new(&device, size, format, wgpu::TextureFormat::Rgba8Unorm);
            let direct_view = direct.create_view(&Default::default());
            let blitted_view = blitted.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            clear_color(&mut encoder, &direct_view, color);
            clear_color(&mut encoder, scaled.color_view(), color);
            scaled.blit(&mut encoder, &blitted_view);
            queue.submit(std::iter::once(encoder.finish()));

            let direct_px = read_texture(&device, &queue, &direct);
            let blitted_px = read_texture(&device, &queue, &blitted);
            let max_diff = direct_px
                .iter()
                .zip(blitted_px.iter())
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 1,
                "sRGB8 blit gamma/brightness drift {max_diff} (direct {:?}, blitted {:?})",
                &direct_px[..4],
                &blitted_px[..4]
            );

            // Rgba16Float FrameCanvas format
            let canvas_fmt = crate::CANVAS_FORMAT;
            let direct_f = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Direct F16"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: canvas_fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let blitted_f = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Blitted F16"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: canvas_fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let scaled_f = SceneScaleTarget::new(&device, size, canvas_fmt, canvas_fmt);
            let direct_fv = direct_f.create_view(&Default::default());
            let blitted_fv = blitted_f.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            clear_color(&mut encoder, &direct_fv, color);
            clear_color(&mut encoder, scaled_f.color_view(), color);
            scaled_f.blit(&mut encoder, &blitted_fv);
            queue.submit(std::iter::once(encoder.finish()));

            let direct_raw = read_texture(&device, &queue, &direct_f);
            let blitted_raw = read_texture(&device, &queue, &blitted_f);
            assert_eq!(
                direct_raw, blitted_raw,
                "Rgba16Float blit should match direct render bit-for-bit at 1.0"
            );
        }
    }
}
