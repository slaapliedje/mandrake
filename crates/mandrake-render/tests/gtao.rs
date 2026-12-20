mod support;

use bytemuck::{Pod, Zeroable};
use mandrake_render::{AoQuality, GtaoConfig, GtaoPass};
use mandrake_view::camera::Camera;
use support::{block_on, gpu};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct TestVertex {
    pos: [f32; 3],
    color: [f32; 4],
}

const TEST_SHADER_SRC: &str = r#"
override SCENE_ENCODE_SRGB: bool = false;

struct SceneUniform {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0)
var<uniform> scene: SceneUniform;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = scene.view_proj * vec4<f32>(in.pos, 1.0);
    out.color = in.color;
    return out;
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    if (c <= 0.0031308) {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (SCENE_ENCODE_SRGB) {
        return vec4<f32>(
            linear_to_srgb_ch(in.color.r),
            linear_to_srgb_ch(in.color.g),
            linear_to_srgb_ch(in.color.b),
            in.color.a,
        );
    }
    return in.color;
}
"#;

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1);
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x3ff);
    let f_bits = match exp {
        0 => {
            if mant == 0 {
                sign << 31
            } else {
                let mut m = mant;
                let mut e = 127 - 14;
                while (m & 0x400) == 0 {
                    m <<= 1;
                    e -= 1;
                }
                (sign << 31) | (e << 23) | ((m & 0x3ff) << 13)
            }
        }
        0x1f => (sign << 31) | (0xff << 23) | (mant << 13),
        _ => (sign << 31) | ((exp + 127 - 15) << 23) | (mant << 13),
    };
    f32::from_bits(f_bits)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

struct RenderedScene {
    luma_linear: Vec<f32>,
    alpha: Vec<f32>,
}

fn render_corner_scene(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    quality: AoQuality,
) -> (RenderedScene, Option<(u32, u32)>, bool) {
    render_corner_scene_with_view(device, queue, format, format, size, quality, false)
}

fn render_corner_scene_with_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture_format: wgpu::TextureFormat,
    view_format: wgpu::TextureFormat,
    size: (u32, u32),
    quality: AoQuality,
    use_slot: bool,
) -> (RenderedScene, Option<(u32, u32)>, bool) {
    let (w, h) = size;
    let view_formats_storage = [view_format];
    let view_formats: &[wgpu::TextureFormat] = if view_format != texture_format {
        &view_formats_storage
    } else {
        &[]
    };
    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("GTAO Test Color"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: texture_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats,
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor {
        format: Some(view_format),
        ..Default::default()
    });

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("GTAO Test Depth"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let mut camera = Camera::new([0.0, 0.0, 0.0], 14.0, 0.0, 35.0_f32.to_radians());
    camera.fov_y = Camera::myth_fov_y();
    let vp = camera
        .view_proj_matrix(w as f32 / h as f32)
        .to_cols_array_2d();

    let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("GTAO Test Scene Uniform"),
        contents: bytemuck::bytes_of(&vp),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("GTAO Test Scene BGL"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(64),
            },
            count: None,
        }],
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("GTAO Test Scene BG"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: ubuf.as_entire_binding(),
        }],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("GTAO Test Scene PL"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("GTAO Test Scene Shader"),
        source: wgpu::ShaderSource::Wgsl(TEST_SHADER_SRC.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("GTAO Test Scene Pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: core::mem::size_of::<TestVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x4,
                        offset: 12,
                        shader_location: 1,
                    },
                ],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: view_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: mandrake_render::scene_constants(view_format),
                ..Default::default()
            },
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    // Horizontal ground quad (y=0, z in [0, 8]) meeting a vertical wall (z=0, y in [0, 3.2]).
    // Leaves upper pixels open sky (depth = 1.0).
    let surf_color = [0.6, 0.6, 0.6, 1.0];
    let verts = [
        TestVertex {
            pos: [-8.0, 0.0, 8.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 0.0, 8.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [-8.0, 0.0, 8.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [-8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [-8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 3.2, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [-8.0, 0.0, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [8.0, 3.2, 0.0],
            color: surf_color,
        },
        TestVertex {
            pos: [-8.0, 3.2, 0.0],
            color: surf_color,
        },
    ];
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("GTAO Test Scene VB"),
        contents: bytemuck::cast_slice(&verts),
        usage: wgpu::BufferUsages::VERTEX,
    });

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let config = GtaoConfig::with_quality(quality);
    let mut gtao_slot: Option<GtaoPass> = None;
    if use_slot {
        GtaoPass::prepare_slot(
            &mut gtao_slot,
            device,
            queue,
            &depth_view,
            size,
            view_format,
            &camera,
            config,
        );
    } else {
        let mut gtao = GtaoPass::new(device, view_format);
        gtao.prepare(
            device,
            queue,
            &depth_view,
            size,
            view_format,
            &camera,
            config,
        );
        gtao_slot = Some(gtao);
    }
    let half_res = gtao_slot.as_ref().and_then(GtaoPass::half_res_size);
    let active = gtao_slot.as_ref().is_some_and(GtaoPass::is_active);

    let bpp = match texture_format {
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    let bytes_per_row = (w * bpp).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("GTAO Test Readback"),
        size: u64::from(bytes_per_row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("GTAO Test Opaque Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.25,
                        g: 0.35,
                        b: 0.65,
                        a: 1.0,
                    }),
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
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.draw(0..verts.len() as u32, 0..1);
    }
    if let Some(gtao) = gtao_slot.as_ref() {
        gtao.encode(&mut encoder, &color_view);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &read_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let validation_err = block_on(scope.pop());
    assert!(
        validation_err.is_none(),
        "unexpected wgpu validation error for tex={texture_format:?} view={view_format:?}: {validation_err:?}"
    );

    let slice = read_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let raw = slice.get_mapped_range().unwrap().to_vec();
    read_buf.unmap();

    let is_bgra = matches!(
        texture_format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut luma_linear = Vec::with_capacity((w * h) as usize);
    let mut alpha = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let row = &raw[(y * bytes_per_row) as usize..];
        for x in 0..w {
            let off = (x * bpp) as usize;
            let (r, g, b, a) = if bpp == 8 {
                let f = |i: usize| f16_to_f32(u16::from_le_bytes([row[off + i], row[off + i + 1]]));
                (
                    srgb_to_linear(f(0)),
                    srgb_to_linear(f(2)),
                    srgb_to_linear(f(4)),
                    f(6),
                )
            } else if is_bgra {
                (
                    srgb_to_linear(f32::from(row[off + 2]) / 255.0),
                    srgb_to_linear(f32::from(row[off + 1]) / 255.0),
                    srgb_to_linear(f32::from(row[off]) / 255.0),
                    f32::from(row[off + 3]) / 255.0,
                )
            } else {
                (
                    srgb_to_linear(f32::from(row[off]) / 255.0),
                    srgb_to_linear(f32::from(row[off + 1]) / 255.0),
                    srgb_to_linear(f32::from(row[off + 2]) / 255.0),
                    f32::from(row[off + 3]) / 255.0,
                )
            };
            luma_linear.push((r + g + b) / 3.0);
            alpha.push(a);
        }
    }
    (RenderedScene { luma_linear, alpha }, half_res, active)
}

#[test]
fn gtao_gpu_darkens_concave_corners_preserves_sky_and_handles_off_zero_cost() {
    let Some((device, queue)) = gpu("gtao integration test", wgpu::Features::empty()) else {
        eprintln!("Notice: no GPU adapter, skipping");
        return;
    };
    let size = (128, 128);
    let idx = |x: u32, y: u32| (y * size.0 + x) as usize;

    for format in [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Rgba16Float,
    ] {
        let (off, off_half, off_active) =
            render_corner_scene(&device, &queue, format, size, AoQuality::Off);
        assert!(!off_active);
        assert_eq!(off_half, None);

        for quality in [AoQuality::Low, AoQuality::High] {
            let (scene, half, active) = render_corner_scene(&device, &queue, format, size, quality);
            assert!(active);
            assert_eq!(half, Some((64, 64)));

            // Sky pixels at the top center remain untouched.
            for x in 56..72 {
                let sky_diff = (scene.luma_linear[idx(x, 2)] - off.luma_linear[idx(x, 2)]).abs();
                assert!(
                    sky_diff < 1e-3,
                    "sky modified on {format:?}/{quality:?}: {sky_diff}"
                );
            }

            // Concave floor-wall crease (around middle row y=66..74) must be darkened
            // more than open flat ground near bottom (y=118), while alpha stays opaque.
            let corner_min = (64..76)
                .map(|y| scene.luma_linear[idx(64, y)])
                .fold(f32::INFINITY, f32::min);
            let baseline_corner = off.luma_linear[idx(64, 70)];
            let flat_ground = scene.luma_linear[idx(64, 118)];
            assert!(
                corner_min < baseline_corner - 0.04,
                "expected clear corner darkening on {format:?}/{quality:?}: corner_min={corner_min:.4}, baseline={baseline_corner:.4}"
            );
            assert!(
                corner_min < flat_ground - 0.03,
                "expected corner darker than flat floor on {format:?}/{quality:?}: corner_min={corner_min:.4}, flat={flat_ground:.4}"
            );
            assert!(
                (scene.alpha[idx(64, 70)] - 1.0).abs() < 1e-2,
                "alpha modified on {format:?}/{quality:?}"
            );
        }
    }
}

#[test]
fn gtao_apply_accepts_srgb_view_on_linear_bgra_texture() {
    let Some((device, queue)) = gpu("gtao bgra srgb view test", wgpu::Features::empty()) else {
        eprintln!("Notice: no GPU adapter, skipping");
        return;
    };
    let size = (128, 128);
    let idx = |x: u32, y: u32| (y * size.0 + x) as usize;

    let (off, off_half, off_active) = render_corner_scene_with_view(
        &device,
        &queue,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        size,
        AoQuality::Off,
        true,
    );
    assert!(!off_active);
    assert_eq!(off_half, None);

    let (scene, half, active) = render_corner_scene_with_view(
        &device,
        &queue,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        size,
        AoQuality::High,
        true,
    );
    assert!(active);
    assert_eq!(half, Some((64, 64)));

    for x in 56..72 {
        let sky_diff = (scene.luma_linear[idx(x, 2)] - off.luma_linear[idx(x, 2)]).abs();
        assert!(
            sky_diff < 1e-3,
            "sky modified on Bgra8UnormSrgb view: {sky_diff}"
        );
    }

    let corner_min = (64..76)
        .map(|y| scene.luma_linear[idx(64, y)])
        .fold(f32::INFINITY, f32::min);
    let baseline_corner = off.luma_linear[idx(64, 70)];
    let flat_ground = scene.luma_linear[idx(64, 118)];
    assert!(
        corner_min < baseline_corner - 0.04,
        "expected clear corner darkening on Bgra8UnormSrgb view: corner_min={corner_min:.4}, baseline={baseline_corner:.4}"
    );
    assert!(
        corner_min < flat_ground - 0.03,
        "expected corner darker than flat floor on Bgra8UnormSrgb view: corner_min={corner_min:.4}, flat={flat_ground:.4}"
    );
    assert!(
        (scene.alpha[idx(64, 70)] - 1.0).abs() < 1e-2,
        "alpha modified on Bgra8UnormSrgb view"
    );
}
