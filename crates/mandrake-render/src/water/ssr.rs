use std::sync::{Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};

pub const SSR_HALF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const SHADER_SRC: &str = include_str!("../../shaders/water_ssr.wgsl");

pub(super) struct SharedSsrPipelines {
    device: wgpu::Device,
    bgl: OnceLock<wgpu::BindGroupLayout>,
    pipeline: OnceLock<wgpu::RenderPipeline>,
}

impl SharedSsrPipelines {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            device: device.clone(),
            bgl: OnceLock::new(),
            pipeline: OnceLock::new(),
        }
    }

    fn bgl(&self) -> &wgpu::BindGroupLayout {
        self.bgl.get_or_init(|| {
            self.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Water SSR Pack Bind Group Layout"),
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
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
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
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                            count: None,
                        },
                    ],
                })
        })
    }

    fn pipeline(&self) -> &wgpu::RenderPipeline {
        self.pipeline.get_or_init(|| {
            let shader = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Water SSR Pack WGSL"),
                    source: wgpu::ShaderSource::Wgsl(SHADER_SRC.into()),
                });
            let pipeline_layout =
                self.device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Water SSR Pack Pipeline Layout"),
                        bind_group_layouts: &[Some(self.bgl())],
                        immediate_size: 0,
                    });
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Water SSR Pack Pipeline"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_ssr_pack"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_ssr_pack"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: SSR_HALF_FORMAT,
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
                })
        })
    }

    #[cfg(test)]
    pub(super) fn is_pipeline_compiled(&self) -> bool {
        self.pipeline.get().is_some()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
struct SsrPackUniforms {
    dims: [i32; 4],
    flags: [u32; 4],
}

enum SsrColorSource {
    Direct {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
    Copy {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
}

impl Drop for SsrColorSource {
    fn drop(&mut self) {
        if let Self::Copy { texture, .. } = self {
            texture.destroy();
        }
    }
}

struct SsrSourceCache {
    src_size: (u32, u32),
    src_format: wgpu::TextureFormat,
    color: SsrColorSource,
    depth_view: wgpu::TextureView,
    uniforms: SsrPackUniforms,
    bind_group: wgpu::BindGroup,
}

pub(super) struct WaterSsr {
    shared: Arc<SharedSsrPipelines>,
    uniform_buffer: wgpu::Buffer,
    depth_sampler: wgpu::Sampler,
    _dummy_texture: wgpu::Texture,
    dummy_view: wgpu::TextureView,
    _refl_dummy_texture: wgpu::Texture,
    refl_dummy_view: wgpu::TextureView,
    half_target: Option<(wgpu::Texture, wgpu::TextureView, (u32, u32))>,
    refl_target: Option<(wgpu::Texture, wgpu::TextureView, (u32, u32))>,
    bound_dummy: bool,
    cache: Mutex<Option<SsrSourceCache>>,
}

impl Drop for WaterSsr {
    fn drop(&mut self) {
        self._dummy_texture.destroy();
        self._refl_dummy_texture.destroy();
        if let Some((tex, _, _)) = &self.half_target {
            tex.destroy();
        }
        if let Some((tex, _, _)) = &self.refl_target {
            tex.destroy();
        }
    }
}

impl WaterSsr {
    #[cfg(test)]
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        #[allow(clippy::arc_with_non_send_sync)]
        let shared = Arc::new(SharedSsrPipelines::new(device));
        Self::new_with_shared(device, queue, shared)
    }

    pub(super) fn new_with_shared(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        shared: Arc<SharedSsrPipelines>,
    ) -> Self {
        use wgpu::util::DeviceExt;

        let dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water SSR Invalid Dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SSR_HALF_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let neg_one_alpha: [u16; 4] = [0, 0, 0, 0xbc00];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&neg_one_alpha),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let refl_dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water Reflection Half Dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SSR_HALF_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let zero_rgba16: [u16; 4] = [0, 0, 0, 0];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &refl_dummy_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&zero_rgba16),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let refl_dummy_view =
            refl_dummy_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Water SSR Pack Uniforms"),
            contents: bytemuck::bytes_of(&SsrPackUniforms::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let depth_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Water SSR Depth Nearest Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        Self {
            shared,
            uniform_buffer,
            depth_sampler,
            _dummy_texture: dummy_texture,
            dummy_view,
            _refl_dummy_texture: refl_dummy_texture,
            refl_dummy_view,
            half_target: None,
            refl_target: None,
            bound_dummy: true,
            cache: Mutex::new(None),
        }
    }

    pub(super) fn prewarm(&self) {
        let _ = self.shared.pipeline();
    }

    pub(super) fn dummy_view(&self) -> wgpu::TextureView {
        self.dummy_view.clone()
    }

    pub(super) fn refl_dummy_view(&self) -> wgpu::TextureView {
        self.refl_dummy_view.clone()
    }

    pub(super) fn refl_half_target(&self) -> Option<(&wgpu::TextureView, (u32, u32))> {
        self.refl_target
            .as_ref()
            .map(|(_, view, size)| (view, *size))
    }

    pub(super) fn ensure_targets(
        &mut self,
        device: &wgpu::Device,
        (full_w, full_h): (u32, u32),
        active: bool,
    ) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        if !active {
            if let Some((tex, _, _)) = self.half_target.take() {
                tex.destroy();
            }
            if let Some((tex, _, _)) = self.refl_target.take() {
                tex.destroy();
            }
            if let Ok(mut guard) = self.cache.lock() {
                *guard = None;
            }
            if !self.bound_dummy {
                self.bound_dummy = true;
                return Some((self.dummy_view.clone(), self.refl_dummy_view.clone()));
            }
            return None;
        }
        let half = ((full_w.max(1) / 2).max(1), (full_h.max(1) / 2).max(1));
        if let (Some((_, ssr_view, cur_ssr)), Some((_, refl_view, cur_refl))) =
            (&self.half_target, &self.refl_target)
            && *cur_ssr == half
            && *cur_refl == half
        {
            if self.bound_dummy {
                self.bound_dummy = false;
                return Some((ssr_view.clone(), refl_view.clone()));
            }
            return None;
        }
        let mut usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        if cfg!(test) {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let make_half = |label: &str| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: half.0,
                    height: half.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: SSR_HALF_FORMAT,
                usage,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (ssr_tex, ssr_view) = make_half("Water SSR Half-Res Scene");
        let (refl_tex, refl_view) = make_half("Water SSR Half-Res Reflection Trace");
        if let Some((old, _, _)) = self.half_target.replace((ssr_tex, ssr_view.clone(), half)) {
            old.destroy();
        }
        if let Some((old, _, _)) = self
            .refl_target
            .replace((refl_tex, refl_view.clone(), half))
        {
            old.destroy();
        }
        self.bound_dummy = false;
        Some((ssr_view, refl_view))
    }

    #[cfg(test)]
    pub(super) fn ensure_target(
        &mut self,
        device: &wgpu::Device,
        full_size: (u32, u32),
        active: bool,
    ) -> Option<wgpu::TextureView> {
        self.ensure_targets(device, full_size, active)
            .map(|(ssr_view, _)| ssr_view)
    }

    fn make_pack_bind_group(
        &self,
        device: &wgpu::Device,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Water SSR Pack Bind Group"),
            layout: self.shared.bgl(),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(color_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.depth_sampler),
                },
            ],
        })
    }

    pub(super) fn capture(
        &self,
        device: Option<&wgpu::Device>,
        queue: Option<&wgpu::Queue>,
        encoder: &mut wgpu::CommandEncoder,
        color_texture: Option<&wgpu::Texture>,
        depth_view: &wgpu::TextureView,
        active: bool,
    ) {
        if !active {
            return;
        }
        let Some((_, half_view, half_size)) = &self.half_target else {
            return;
        };
        let valid_src = color_texture.filter(|t| {
            let u = t.usage();
            (u.contains(wgpu::TextureUsages::TEXTURE_BINDING)
                || u.contains(wgpu::TextureUsages::COPY_SRC))
                && t.width() > 0
                && t.height() > 0
        });
        let (Some(device), Some(queue), Some(src_tex)) = (device, queue, valid_src) else {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Water SSR Invalid Clear Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: half_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: -1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            return;
        };

        let src_size = (src_tex.width(), src_tex.height());
        let src_format = src_tex.format();
        let can_bind_direct = src_tex
            .usage()
            .contains(wgpu::TextureUsages::TEXTURE_BINDING);
        let wanted_uniforms = SsrPackUniforms {
            dims: [
                src_size.0 as i32,
                src_size.1 as i32,
                half_size.0 as i32,
                half_size.1 as i32,
            ],
            flags: [u32::from(!src_format.is_srgb()), 0, 0, 0],
        };

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let need_rebuild = guard.as_ref().is_none_or(|c| {
            c.src_size != src_size
                || c.src_format != src_format
                || match (&c.color, can_bind_direct) {
                    (SsrColorSource::Direct { texture, .. }, true) => texture != src_tex,
                    (SsrColorSource::Copy { .. }, false) => false,
                    _ => true,
                }
        });
        if need_rebuild {
            let color = if can_bind_direct {
                let view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
                SsrColorSource::Direct {
                    texture: src_tex.clone(),
                    view,
                }
            } else {
                let color_copy = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Water SSR Color Copy"),
                    size: wgpu::Extent3d {
                        width: src_size.0,
                        height: src_size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: src_format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = color_copy.create_view(&wgpu::TextureViewDescriptor::default());
                SsrColorSource::Copy {
                    texture: color_copy,
                    view,
                }
            };
            let color_view = match &color {
                SsrColorSource::Direct { view, .. } | SsrColorSource::Copy { view, .. } => view,
            };
            queue.write_buffer(
                &self.uniform_buffer,
                0,
                bytemuck::bytes_of(&wanted_uniforms),
            );
            let bind_group = self.make_pack_bind_group(device, color_view, depth_view);
            *guard = Some(SsrSourceCache {
                src_size,
                src_format,
                color,
                depth_view: depth_view.clone(),
                uniforms: wanted_uniforms,
                bind_group,
            });
        } else if let Some(cached) = guard.as_mut() {
            if cached.uniforms != wanted_uniforms {
                cached.uniforms = wanted_uniforms;
                queue.write_buffer(
                    &self.uniform_buffer,
                    0,
                    bytemuck::bytes_of(&wanted_uniforms),
                );
            }
            if cached.depth_view != *depth_view {
                cached.depth_view = depth_view.clone();
                let color_view = match &cached.color {
                    SsrColorSource::Direct { view, .. } | SsrColorSource::Copy { view, .. } => view,
                };
                cached.bind_group = self.make_pack_bind_group(device, color_view, depth_view);
            }
        }

        let cached = guard.as_ref().expect("populated");
        if let SsrColorSource::Copy { texture, .. } = &cached.color {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: src_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: src_size.0,
                    height: src_size.1,
                    depth_or_array_layers: 1,
                },
            );
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Water SSR Half-Res Pack Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: half_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: -1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(self.shared.pipeline());
        pass.set_bind_group(0, &cached.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    #[cfg(test)]
    pub(super) fn half_texture(&self) -> Option<&wgpu::Texture> {
        self.half_target.as_ref().map(|(t, _, _)| t)
    }

    #[cfg(test)]
    pub(super) fn refl_half_texture(&self) -> Option<&wgpu::Texture> {
        self.refl_target.as_ref().map(|(t, _, _)| t)
    }

    #[cfg(test)]
    pub(super) fn used_direct_source(&self) -> bool {
        self.cache
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref()
                    .map(|c| matches!(c.color, SsrColorSource::Direct { .. }))
            })
            .unwrap_or(false)
    }
}
