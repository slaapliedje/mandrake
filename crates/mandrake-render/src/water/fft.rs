use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::{Pod, Zeroable};

pub const CASCADES: usize = 3;
pub const LAYERS: u32 = (CASCADES * 2) as u32;
pub const TILE_METERS: [f32; CASCADES] = [43.0, 9.7, 2.1];
pub const N: usize = 128;
const LOG_N: u32 = 7;
pub const MIPS: u32 = LOG_N + 1;
pub const SEED: u64 = 0x5eed_2b17_0b1d_a7e5;
pub const UPDATE_HZ: f64 = 60.0;
const GRAVITY: f64 = 9.81;
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const SHADER_SRC: &str = include_str!("../../shaders/water_fft.wgsl");

const ATLAS_W: u32 = (CASCADES * N) as u32;
const ATLAS_H: u32 = N as u32;
const BUTTERFLY_PASSES: usize = (LOG_N as usize) * 2;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct C {
    re: f32,
    im: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct FftUniforms {
    time: [f32; 4],
    tiles: [f32; 4],
    stage: [u32; 4],
}

pub fn spread(delta: f64, windiness: f64) -> f64 {
    let c = ((1.0 + delta.cos()) * 0.5).powi(4);
    (1.0 - windiness) + windiness * c * 128.0 / 35.0
}

pub fn log_integral(k_p: f64, a: f64, b: f64, k_lo: f64, k_hi: f64) -> f64 {
    if !(b > a && a > 0.0) {
        return 0.0;
    }
    let steps = 48;
    let d = (b / a).ln() / f64::from(steps);
    (0..steps)
        .map(|i| {
            let k = a * ((f64::from(i) + 0.5) * d).exp();
            (-(k_p / k).powi(2)).exp()
                * (-(k_lo / k).powi(4)).exp()
                * (-(k / k_hi).powi(2)).exp()
                * d
        })
        .sum()
}

pub fn developed_peak(u: f64) -> f64 {
    GRAVITY / (u * u).max(1e-6)
}

pub fn saturation(u: f64, k_lo: f64, k_hi: f64) -> f64 {
    let mss = 0.003 + 0.00512 * u;
    let all = log_integral(developed_peak(u), k_lo * 0.05, k_hi * 4.0, k_lo, k_hi);
    if all > 0.0 { mss / all } else { 0.0 }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FftSettings {
    pub min_wavelength: f32,
    pub max_wavelength: f32,
    pub choppiness: f32,
}

fn wave_vector(i: usize, j: usize, tile: f64) -> (f64, f64) {
    let n = |v: usize| {
        if v < N / 2 {
            v as f64
        } else {
            v as f64 - N as f64
        }
    };
    let d = std::f64::consts::TAU / tile;
    (n(i) * d, n(j) * d)
}

pub fn band(c: usize) -> (f64, f64) {
    let nyquist = |c: usize| std::f64::consts::PI * N as f64 / f64::from(TILE_METERS[c]);
    let lo = if c == 0 { 0.0 } else { 0.5 * nyquist(c - 1) };
    let hi = if c + 1 == CASCADES {
        nyquist(c)
    } else {
        0.5 * nyquist(c)
    };
    (lo, hi)
}

pub(crate) struct Spectrum {
    settings: FftSettings,
    xi: Vec<C>,
    amplitude: Vec<f32>,
    freq_hz: Vec<f32>,
    wind_key: Option<(i64, i64)>,
}

impl Spectrum {
    pub(crate) fn new(settings: FftSettings) -> Self {
        let mut state = SEED;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let xi = (0..CASCADES * N * N)
            .map(|_| {
                let (u, v) = (uniform(), uniform());
                let r = (-2.0 * u.ln()).sqrt() * std::f64::consts::FRAC_1_SQRT_2;
                let a = std::f64::consts::TAU * v;
                C {
                    re: (r * a.cos()) as f32,
                    im: (r * a.sin()) as f32,
                }
            })
            .collect();
        let mut freq_hz = vec![0.0; CASCADES * N * N];
        for c in 0..CASCADES {
            for j in 0..N {
                for i in 0..N {
                    let (kx, kz) = wave_vector(i, j, f64::from(TILE_METERS[c]));
                    let omega = (GRAVITY * (kx * kx + kz * kz).sqrt()).sqrt();
                    freq_hz[(c * N + j) * N + i] = (omega / std::f64::consts::TAU) as f32;
                }
            }
        }
        Self {
            settings,
            xi,
            amplitude: vec![0.0; CASCADES * N * N],
            freq_hz,
            wind_key: None,
        }
    }

    #[allow(clippy::needless_range_loop)]
    pub(crate) fn weigh(&mut self, u: f64, windiness: f64, direction: f64) {
        let peak = u * u / GRAVITY;
        let k_lo = std::f64::consts::TAU / f64::from(self.settings.max_wavelength.max(1e-3));
        let k_hi = std::f64::consts::TAU / f64::from(self.settings.min_wavelength.max(1e-3));
        let mut shape = vec![0.0f64; CASCADES * N * N];
        let mut slope_sum = 0.0;
        for c in 0..CASCADES {
            let tile = f64::from(TILE_METERS[c]);
            let dk = std::f64::consts::TAU / tile;
            let (lo, hi) = band(c);
            for j in 0..N {
                for i in 0..N {
                    let (kx, kz) = wave_vector(i, j, tile);
                    let k = (kx * kx + kz * kz).sqrt();
                    if k <= 0.0 || k < lo || k >= hi {
                        continue;
                    }
                    let phillips = if peak > 0.0 {
                        (-1.0 / (k * peak).powi(2)).exp() / k.powi(4)
                    } else {
                        0.0
                    };
                    let sp = spread(kz.atan2(kx) - direction, windiness);
                    let cuts = (-(k_lo / k).powi(4)).exp() * (-(k / k_hi).powi(2)).exp();
                    let p = phillips * sp * cuts * dk * dk;
                    shape[(c * N + j) * N + i] = p;
                    slope_sum += 2.0 * k * k * p;
                }
            }
        }
        let mss = saturation(u, k_lo, k_hi)
            * log_integral(
                developed_peak(u),
                k_lo * 0.05,
                band(CASCADES - 1).1,
                k_lo,
                k_hi,
            );
        let scale = if slope_sum > 0.0 {
            mss / slope_sum
        } else {
            0.0
        };
        for (a, p) in self.amplitude.iter_mut().zip(&shape) {
            *a = (p * scale).sqrt() as f32;
        }
    }

    pub(crate) fn pack_atlas(&self, out: &mut [[f32; 4]]) {
        debug_assert_eq!(out.len(), CASCADES * N * N);
        for j in 0..N {
            for c in 0..CASCADES {
                for i in 0..N {
                    let src = (c * N + j) * N + i;
                    let dst = j * (CASCADES * N) + c * N + i;
                    let xi = self.xi[src];
                    out[dst] = [xi.re, xi.im, self.amplitude[src], self.freq_hz[src]];
                }
            }
        }
    }

    #[allow(clippy::needless_range_loop)]
    pub fn mean_square_slope(&self) -> f64 {
        let mut sum = 0.0;
        for c in 0..CASCADES {
            let tile = f64::from(TILE_METERS[c]);
            for j in 0..N {
                for i in 0..N {
                    let (kx, kz) = wave_vector(i, j, tile);
                    let a = f64::from(self.amplitude[(c * N + j) * N + i]);
                    sum += 2.0 * (kx * kx + kz * kz) * a * a;
                }
            }
        }
        sum
    }
}

pub(super) struct SharedFftPipelines {
    pub(super) bgl: wgpu::BindGroupLayout,
    pub(super) init_pipeline: wgpu::RenderPipeline,
    pub(super) butterfly_pipeline: wgpu::RenderPipeline,
    pub(super) pack_pipeline: wgpu::RenderPipeline,
    pub(super) downsample_pipeline: wgpu::RenderPipeline,
}

impl SharedFftPipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Water FFT Bind Group Layout"),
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
                tex_entry(2),
                tex_entry(3),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Water FFT WGSL"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SRC.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Water FFT Pipeline Layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let targets = [
            Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            }),
            Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            }),
        ];
        let make_pipeline = |label: &str, fs_entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fft"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            bgl,
            init_pipeline: make_pipeline("Water FFT Init Pipeline", "fs_fft_init"),
            butterfly_pipeline: make_pipeline("Water FFT Butterfly Pipeline", "fs_fft_butterfly"),
            pack_pipeline: make_pipeline("Water FFT Pack Pipeline", "fs_fft_pack"),
            downsample_pipeline: make_pipeline(
                "Water FFT Downsample Pipeline",
                "fs_fft_downsample",
            ),
        }
    }
}

pub struct FftWaves {
    device: wgpu::Device,
    texture: wgpu::Texture,
    spectrum: Spectrum,
    spectrum_tex: wgpu::Texture,
    atlas_staging: Vec<[f32; 4]>,
    work_a: [wgpu::Texture; 2],
    work_b: [wgpu::Texture; 2],
    work_a_views: [wgpu::TextureView; 2],
    work_b_views: [wgpu::TextureView; 2],
    init_uniform: wgpu::Buffer,
    bg_read: [wgpu::BindGroup; 2],
    stage_bgs: [wgpu::BindGroup; BUTTERFLY_PASSES],
    init_pipeline: wgpu::RenderPipeline,
    butterfly_pipeline: wgpu::RenderPipeline,
    pack_pipeline: wgpu::RenderPipeline,
    downsample_pipeline: wgpu::RenderPipeline,
    choppiness: f32,
    last_update: Option<f64>,
    pending_encode: AtomicBool,
}

impl Drop for FftWaves {
    fn drop(&mut self) {
        self.texture.destroy();
        self.spectrum_tex.destroy();
        for tex in &self.work_a {
            tex.destroy();
        }
        for tex in &self.work_b {
            tex.destroy();
        }
    }
}

impl FftWaves {
    pub fn new(device: &wgpu::Device, settings: FftSettings) -> Self {
        let shared = SharedFftPipelines::new(device);
        Self::with_shared_pipelines(device, settings, &shared)
    }

    pub(super) fn new_with_shared(
        device: &wgpu::Device,
        settings: FftSettings,
        shared: &super::SharedWaterPipelines,
    ) -> Self {
        Self::with_shared_pipelines(device, settings, shared.fft())
    }

    fn with_shared_pipelines(
        device: &wgpu::Device,
        settings: FftSettings,
        shared: &SharedFftPipelines,
    ) -> Self {
        use wgpu::util::DeviceExt;

        let mut tex_usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if cfg!(test) {
            tex_usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water FFT Waves"),
            size: wgpu::Extent3d {
                width: N as u32,
                height: N as u32,
                depth_or_array_layers: LAYERS,
            },
            mip_level_count: MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: tex_usage,
            view_formats: &[],
        });

        let spectrum_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water FFT Spectrum Atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_W,
                height: ATLAS_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let spectrum_view = spectrum_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let make_work = |label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: ATLAS_W,
                    height: ATLAS_H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let work_a = [
            make_work("Water FFT Work A0"),
            make_work("Water FFT Work A1"),
        ];
        let work_b = [
            make_work("Water FFT Work B0"),
            make_work("Water FFT Work B1"),
        ];
        let work_a_views = [
            work_a[0].create_view(&wgpu::TextureViewDescriptor::default()),
            work_a[1].create_view(&wgpu::TextureViewDescriptor::default()),
        ];
        let work_b_views = [
            work_b[0].create_view(&wgpu::TextureViewDescriptor::default()),
            work_b[1].create_view(&wgpu::TextureViewDescriptor::default()),
        ];

        let bgl = &shared.bgl;
        let tiles = [TILE_METERS[0], TILE_METERS[1], TILE_METERS[2], 0.0];
        let choppiness = settings.choppiness.max(0.0);
        let base_uniforms = FftUniforms {
            time: [0.0, 0.0, choppiness, 0.0],
            tiles,
            stage: [0; 4],
        };
        let init_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Water FFT Init Uniforms"),
            contents: bytemuck::bytes_of(&base_uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let make_bg = |label: &str, ubuf: &wgpu::Buffer, src: usize| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: ubuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&spectrum_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&work_a_views[src]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&work_b_views[src]),
                    },
                ],
            })
        };

        let bg_read = [
            make_bg("Water FFT Read 0", &init_uniform, 0),
            make_bg("Water FFT Read 1", &init_uniform, 1),
        ];

        let stage_bgs: [wgpu::BindGroup; BUTTERFLY_PASSES] = std::array::from_fn(|p| {
            let axis = (p / LOG_N as usize) as u32;
            let s = (p % LOG_N as usize) as u32;
            let u = FftUniforms {
                time: [0.0, 0.0, choppiness, 0.0],
                tiles,
                stage: [axis, s, 0, 0],
            };
            let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Water FFT Stage Uniform"),
                contents: bytemuck::bytes_of(&u),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            make_bg("Water FFT Stage BG", &ubuf, p & 1)
        });

        Self {
            device: device.clone(),
            texture,
            spectrum: Spectrum::new(settings),
            spectrum_tex,
            atlas_staging: vec![[0.0; 4]; CASCADES * N * N],
            work_a,
            work_b,
            work_a_views,
            work_b_views,
            init_uniform,
            bg_read,
            stage_bgs,
            init_pipeline: shared.init_pipeline.clone(),
            butterfly_pipeline: shared.butterfly_pipeline.clone(),
            pack_pipeline: shared.pack_pipeline.clone(),
            downsample_pipeline: shared.downsample_pipeline.clone(),
            choppiness,
            last_update: None,
            pending_encode: AtomicBool::new(false),
        }
    }

    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub fn set_choppiness(&mut self, choppiness: f32) {
        let clamped = choppiness.max(0.0);
        if (self.choppiness - clamped).abs() > 1e-4 {
            self.choppiness = clamped;
            self.last_update = None;
        }
    }

    fn prepare_update(
        &mut self,
        queue: &wgpu::Queue,
        seconds: f64,
        u: f64,
        windiness: f64,
        direction: f64,
    ) -> bool {
        let key = (
            (u * 1000.0) as i64,
            ((windiness * 100.0) as i64) << 16 | (direction.to_degrees() as i64 & 0xffff),
        );
        let wind_changed = self.spectrum.wind_key != Some(key);
        if !wind_changed
            && self
                .last_update
                .is_some_and(|t| (seconds - t).abs() < 1.0 / UPDATE_HZ)
        {
            return false;
        }

        if wind_changed {
            let first = self.spectrum.wind_key.is_none();
            self.spectrum.weigh(u, windiness, direction);
            self.spectrum.wind_key = Some(key);
            self.spectrum.pack_atlas(&mut self.atlas_staging);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.spectrum_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&self.atlas_staging),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ATLAS_W * 16),
                    rows_per_image: Some(ATLAS_H),
                },
                wgpu::Extent3d {
                    width: ATLAS_W,
                    height: ATLAS_H,
                    depth_or_array_layers: 1,
                },
            );
            if first {
                tracing::info!(
                    "--water enhanced fft cascades: mean-square slope {:.4} (of Cox & Munk's {:.4} at {u:.2} m/s; the rest is shorter than the finest cascade)",
                    self.spectrum.mean_square_slope(),
                    0.003 + 0.00512 * u
                );
            }
        }

        self.last_update = Some(seconds);
        let wrapped = seconds.rem_euclid(16384.0);
        let uniforms = FftUniforms {
            time: [
                wrapped.floor() as f32,
                wrapped.fract() as f32,
                self.choppiness,
                0.0,
            ],
            tiles: [TILE_METERS[0], TILE_METERS[1], TILE_METERS[2], 0.0],
            stage: [0; 4],
        };
        queue.write_buffer(&self.init_uniform, 0, bytemuck::bytes_of(&uniforms));
        true
    }

    fn encode_passes(&self, encoder: &mut wgpu::CommandEncoder) {
        self.run_pass(
            encoder,
            "Water FFT Init",
            &self.init_pipeline,
            &self.bg_read[1],
            0,
            (ATLAS_W, ATLAS_H),
        );

        for p in 0..BUTTERFLY_PASSES {
            let dst = (p + 1) & 1;
            self.run_pass(
                encoder,
                "Water FFT Butterfly",
                &self.butterfly_pipeline,
                &self.stage_bgs[p],
                dst,
                (ATLAS_W, ATLAS_H),
            );
        }

        self.run_pass(
            encoder,
            "Water FFT Pack",
            &self.pack_pipeline,
            &self.bg_read[0],
            1,
            (ATLAS_W, ATLAS_H),
        );
        self.copy_mip_layers(encoder, 1, 0, N as u32);

        let mut side = (N as u32) / 2;
        for mip in 1..MIPS {
            let src = (mip as usize) & 1;
            let dst = 1 - src;
            self.run_pass(
                encoder,
                "Water FFT Mip Downsample",
                &self.downsample_pipeline,
                &self.bg_read[src],
                dst,
                (side * CASCADES as u32, side),
            );
            self.copy_mip_layers(encoder, dst, mip, side);
            side = (side / 2).max(1);
        }
    }

    pub fn encode_update(
        &mut self,
        encoder: Option<&mut wgpu::CommandEncoder>,
        queue: &wgpu::Queue,
        seconds: f64,
        u: f64,
        windiness: f64,
        direction: f64,
    ) {
        if !self.prepare_update(queue, seconds, u, windiness, direction) {
            return;
        }
        self.pending_encode.store(false, Ordering::Release);
        match encoder {
            Some(enc) => self.encode_passes(enc),
            None => {
                let mut enc = self
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Water FFT Encoder"),
                    });
                self.encode_passes(&mut enc);
                queue.submit(std::iter::once(enc.finish()));
            }
        }
    }

    pub(super) fn schedule_update(
        &mut self,
        queue: &wgpu::Queue,
        seconds: f64,
        u: f64,
        windiness: f64,
        direction: f64,
    ) {
        if self.last_update.is_none() {
            self.encode_update(None, queue, seconds, u, windiness, direction);
            return;
        }
        if self.prepare_update(queue, seconds, u, windiness, direction) {
            self.pending_encode.store(true, Ordering::Release);
        }
    }

    pub(super) fn encode_pending(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.pending_encode.swap(false, Ordering::AcqRel) {
            self.encode_passes(encoder);
        }
    }

    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        seconds: f64,
        u: f64,
        windiness: f64,
        direction: f64,
    ) {
        self.encode_update(None, queue, seconds, u, windiness, direction);
    }

    pub fn flush(&mut self, queue: &wgpu::Queue) {
        if self.pending_encode.swap(false, Ordering::AcqRel) {
            let mut enc = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Water FFT Flush Encoder"),
                });
            self.encode_passes(&mut enc);
            queue.submit(std::iter::once(enc.finish()));
        }
    }

    fn run_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        label: &str,
        pipeline: &wgpu::RenderPipeline,
        bind_group: &wgpu::BindGroup,
        dst: usize,
        (vp_w, vp_h): (u32, u32),
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[
                Some(wgpu::RenderPassColorAttachment {
                    view: &self.work_a_views[dst],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                }),
                Some(wgpu::RenderPassColorAttachment {
                    view: &self.work_b_views[dst],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                }),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(0.0, 0.0, vp_w as f32, vp_h as f32, 0.0, 1.0);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn copy_mip_layers(&self, encoder: &mut wgpu::CommandEncoder, src: usize, mip: u32, side: u32) {
        let extent = wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        };
        for c in 0..CASCADES as u32 {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.work_a[src],
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: c * side,
                        y: 0,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: c },
                    aspect: wgpu::TextureAspect::All,
                },
                extent,
            );
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.work_b[src],
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: c * side,
                        y: 0,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: c + CASCADES as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                extent,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stockham_ifft_1d(input: &[C; N]) -> [C; N] {
        let mut src = *input;
        let mut dst = [C::default(); N];
        for stage in 0..LOG_N {
            let half_m = 1usize << stage;
            let m = half_m << 1;
            for (idx, out) in dst.iter_mut().enumerate() {
                let q = idx / m;
                let r = idx & (m - 1);
                let k = r & (half_m - 1);
                let i0 = q * half_m + k;
                let i1 = i0 + N / 2;
                let angle = std::f64::consts::TAU * (k as f64) / (m as f64);
                let (sn, cs) = angle.sin_cos();
                let a = src[i0];
                let b = src[i1];
                let wb = C {
                    re: b.re * (cs as f32) - b.im * (sn as f32),
                    im: b.re * (sn as f32) + b.im * (cs as f32),
                };
                let sign = if r >= half_m { -1.0 } else { 1.0 };
                *out = C {
                    re: a.re + sign * wb.re,
                    im: a.im + sign * wb.im,
                };
            }
            src = dst;
        }
        src
    }

    #[test]
    fn stockham_128_ifft_matches_the_dft_sum() {
        let input: [C; N] = std::array::from_fn(|i| C {
            re: ((i * 7) % 5) as f32 - 2.0,
            im: ((i * 3) % 4) as f32 - 1.5,
        });
        let data = stockham_ifft_1d(&input);
        for x in [0usize, 1, 17, 63, 64, 99, 127] {
            let mut want = (0.0f64, 0.0f64);
            for (k, v) in input.iter().enumerate() {
                let a = std::f64::consts::TAU * (k * x) as f64 / N as f64;
                want.0 += f64::from(v.re) * a.cos() - f64::from(v.im) * a.sin();
                want.1 += f64::from(v.re) * a.sin() + f64::from(v.im) * a.cos();
            }
            assert!((f64::from(data[x].re) - want.0).abs() < 2e-3);
            assert!((f64::from(data[x].im) - want.1).abs() < 2e-3);
        }
    }

    #[test]
    fn the_bands_tile_the_wavenumbers() {
        for c in 1..CASCADES {
            assert_eq!(band(c - 1).1, band(c).0);
        }
    }
}
