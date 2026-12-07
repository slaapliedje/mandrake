use mandrake_render::mesh::TerrainMesh;
use mandrake_render::vertex::{TerrainVertex, VertexLayout};
use mandrake_render::{
    MAX_SHADOWED_POINT_LIGHTS, POINT_SHADOW_FACES, PointLightShadowAtlas, SelectedPointShadows,
};
use mandrake_view::model::ModelVertex;

use crate::model::{M3InstancedBatch, M3ModelUniforms};

pub const M3_POINT_SHADOW_SELF_EMITTER_CULL_RADIUS: f32 = 0.45;
pub const M3_POINT_SHADOW_SELF_EMITTER_MAX_DY: f32 = 2.5;
pub const M3_POINT_SHADOW_CASTER_RADIUS_MARGIN: f32 = 8.0;
pub const M3_POINT_SHADOW_ALPHA_CUTOFF: f32 = 0.5;

#[derive(Clone, Copy)]
pub struct M3PointShadowSlotDraws<'a> {
    pub static_buf: Option<&'a wgpu::Buffer>,
    pub static_batches: &'a [M3InstancedBatch<'a>],
    pub dynamic_buf: Option<&'a wgpu::Buffer>,
    pub dynamic_batches: &'a [M3InstancedBatch<'a>],
}

impl<'a> M3PointShadowSlotDraws<'a> {
    pub const fn empty() -> Self {
        Self {
            static_buf: None,
            static_batches: &[],
            dynamic_buf: None,
            dynamic_batches: &[],
        }
    }

    pub const fn new(
        static_buf: &'a wgpu::Buffer,
        static_batches: &'a [M3InstancedBatch<'a>],
        dynamic_buf: &'a wgpu::Buffer,
        dynamic_batches: &'a [M3InstancedBatch<'a>],
    ) -> Self {
        Self {
            static_buf: Some(static_buf),
            static_batches,
            dynamic_buf: Some(dynamic_buf),
            dynamic_batches,
        }
    }

    pub const fn static_only(
        static_buf: &'a wgpu::Buffer,
        static_batches: &'a [M3InstancedBatch<'a>],
    ) -> Self {
        Self {
            static_buf: Some(static_buf),
            static_batches,
            dynamic_buf: None,
            dynamic_batches: &[],
        }
    }

    pub const fn dynamic_only(
        dynamic_buf: &'a wgpu::Buffer,
        dynamic_batches: &'a [M3InstancedBatch<'a>],
    ) -> Self {
        Self {
            static_buf: None,
            static_batches: &[],
            dynamic_buf: Some(dynamic_buf),
            dynamic_batches,
        }
    }

    fn has_batches(&self, alpha_tested: bool) -> bool {
        let has_static = self.static_buf.is_some()
            && self.static_batches.iter().any(|b| {
                b.part.alpha_tested == alpha_tested
                    && b.part.index_count > 0
                    && !b.instances.is_empty()
            });
        if has_static {
            return true;
        }
        self.dynamic_buf.is_some()
            && self.dynamic_batches.iter().any(|b| {
                b.part.alpha_tested == alpha_tested
                    && b.part.index_count > 0
                    && !b.instances.is_empty()
            })
    }
}

#[derive(Default)]
struct CasterDrawState<'a> {
    last_inst_buf: Option<&'a wgpu::Buffer>,
    last_tex: Option<&'a wgpu::BindGroup>,
    last_vb: Option<(&'a wgpu::Buffer, u64)>,
    last_ib: Option<&'a wgpu::Buffer>,
}

impl<'a> CasterDrawState<'a> {
    fn draw_batches(
        &mut self,
        pass: &mut wgpu::RenderPass<'a>,
        inst_buf: Option<&'a wgpu::Buffer>,
        batches: &[M3InstancedBatch<'a>],
        alpha_tested: bool,
    ) {
        let Some(buf) = inst_buf else {
            return;
        };
        for batch in batches {
            if batch.instances.is_empty()
                || batch.part.index_count == 0
                || batch.part.alpha_tested != alpha_tested
            {
                continue;
            }
            if self.last_inst_buf != Some(buf) {
                pass.set_vertex_buffer(1, buf.slice(..));
                self.last_inst_buf = Some(buf);
            }
            if alpha_tested && self.last_tex != Some(&batch.part.texture_bind_group) {
                pass.set_bind_group(1, &batch.part.texture_bind_group, &[]);
                self.last_tex = Some(&batch.part.texture_bind_group);
            }
            if self.last_vb != Some((batch.vertex_buffer, batch.vertex_offset)) {
                pass.set_vertex_buffer(0, batch.vertex_buffer.slice(batch.vertex_offset..));
                self.last_vb = Some((batch.vertex_buffer, batch.vertex_offset));
            }
            if self.last_ib != Some(&batch.part.index_buffer) {
                pass.set_index_buffer(batch.part.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                self.last_ib = Some(&batch.part.index_buffer);
            }
            pass.draw_indexed(0..batch.part.index_count, 0, batch.instances.clone());
        }
    }
}

pub struct M3PointShadowRenderer {
    terrain_pipeline: wgpu::RenderPipeline,
    model_opaque_pipeline: wgpu::RenderPipeline,
    model_alpha_pipeline: wgpu::RenderPipeline,
}

impl M3PointShadowRenderer {
    pub const DEPTH_SHADER_SRC: &'static str =
        include_str!("../shaders/m3_point_shadow_depth.wgsl");

    pub fn new(
        device: &wgpu::Device,
        atlas_face_bgl: &wgpu::BindGroupLayout,
        model_texture_bgl: &wgpu::BindGroupLayout,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Point Shadow Depth Shader"),
            source: wgpu::ShaderSource::Wgsl(Self::DEPTH_SHADER_SRC.into()),
        });

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Point Shadow Terrain Layout"),
            bind_group_layouts: &[Some(atlas_face_bgl)],
            immediate_size: 0,
        });
        let model_opaque_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Point Shadow Model Opaque Layout"),
            bind_group_layouts: &[Some(atlas_face_bgl)],
            immediate_size: 0,
        });
        let model_alpha_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Point Shadow Model Alpha Layout"),
            bind_group_layouts: &[Some(atlas_face_bgl), Some(model_texture_bgl)],
            immediate_size: 0,
        });

        let depth_state = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        };

        let primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        };

        let model_vertex_buffers = [
            Some(ModelVertex::desc()),
            Some(M3ModelUniforms::instance_buffer_layout()),
        ];

        let terrain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Point Shadow Terrain Pipeline"),
            layout: Some(&terrain_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain"),
                buffers: &[Some(TerrainVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive,
            depth_stencil: Some(depth_state.clone()),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let model_opaque_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("M3 Point Shadow Model Opaque Pipeline"),
                layout: Some(&model_opaque_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_opaque"),
                    buffers: &model_vertex_buffers,
                    compilation_options: Default::default(),
                },
                fragment: None,
                primitive,
                depth_stencil: Some(depth_state.clone()),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let model_alpha_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Point Shadow Model Alpha Pipeline"),
            layout: Some(&model_alpha_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_alpha"),
                buffers: &model_vertex_buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_alpha"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive,
            depth_stencil: Some(depth_state),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            terrain_pipeline,
            model_opaque_pipeline,
            model_alpha_pipeline,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_lights<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        atlas: &'a PointLightShadowAtlas,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
        terrain_vb: &'a wgpu::Buffer,
        static_buf: &'a wgpu::Buffer,
        static_batches: &'a [M3InstancedBatch<'a>],
        dynamic_buf: &'a wgpu::Buffer,
        dynamic_batches: &'a [M3InstancedBatch<'a>],
    ) {
        let count = selected.len().min(MAX_SHADOWED_POINT_LIGHTS);
        if count == 0 {
            return;
        }
        let shared =
            M3PointShadowSlotDraws::new(static_buf, static_batches, dynamic_buf, dynamic_batches);
        let slots = [shared; MAX_SHADOWED_POINT_LIGHTS];
        self.render_lights_per_slot(
            encoder,
            atlas,
            selected,
            terrain_mesh,
            terrain_vb,
            &slots[..count],
        );
    }

    pub fn render_lights_per_slot<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        atlas: &'a PointLightShadowAtlas,
        selected: &SelectedPointShadows,
        terrain_mesh: &'a TerrainMesh,
        terrain_vb: &'a wgpu::Buffer,
        slot_draws: &[M3PointShadowSlotDraws<'a>],
    ) {
        let count = selected.len().min(MAX_SHADOWED_POINT_LIGHTS);
        if count == 0 {
            return;
        }

        let mut pass = atlas.begin_atlas_pass(encoder);

        if terrain_mesh.num_indices > 0 {
            pass.set_pipeline(&self.terrain_pipeline);
            pass.set_vertex_buffer(0, terrain_vb.slice(..));
            atlas.draw_terrain_shadow_chunks(&mut pass, selected, terrain_mesh);
        }

        let active_slots = &slot_draws[..slot_draws.len().min(count)];
        if active_slots.iter().any(|s| s.has_batches(false)) {
            pass.set_pipeline(&self.model_opaque_pipeline);
            let mut state = CasterDrawState::default();
            for (slot, draws) in active_slots.iter().enumerate() {
                if !draws.has_batches(false) {
                    continue;
                }
                for face in 0..POINT_SHADOW_FACES {
                    PointLightShadowAtlas::set_face_viewport(&mut pass, slot, face);
                    let offset = atlas.face_uniform_offset(slot, face);
                    pass.set_bind_group(0, atlas.face_bind_group(), &[offset]);
                    state.draw_batches(&mut pass, draws.static_buf, draws.static_batches, false);
                    state.draw_batches(&mut pass, draws.dynamic_buf, draws.dynamic_batches, false);
                }
            }
        }

        if active_slots.iter().any(|s| s.has_batches(true)) {
            pass.set_pipeline(&self.model_alpha_pipeline);
            let mut state = CasterDrawState::default();
            for (slot, draws) in active_slots.iter().enumerate() {
                if !draws.has_batches(true) {
                    continue;
                }
                for face in 0..POINT_SHADOW_FACES {
                    PointLightShadowAtlas::set_face_viewport(&mut pass, slot, face);
                    let offset = atlas.face_uniform_offset(slot, face);
                    pass.set_bind_group(0, atlas.face_bind_group(), &[offset]);
                    state.draw_batches(&mut pass, draws.static_buf, draws.static_batches, true);
                    state.draw_batches(&mut pass, draws.dynamic_buf, draws.dynamic_batches, true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detail::M3DetailRenderer;
    use crate::model::{M3InstanceBuffer, M3ModelRenderer};
    use mandrake_render::pipeline::{RenderPipelineConfig, TerrainRenderer};
    use mandrake_render::{
        PointLight, PointShadowFaceUniforms, SceneUniforms, select_shadowed_lights,
    };
    use mandrake_view::camera::Mat4;
    use mandrake_view::m3::M3GlobalLight;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn validate_wgsl(name: &str, src: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name} WGSL parse failed: {}", e.emit_to_string(src)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} WGSL validation failed: {e:?}"));
        module
    }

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

    fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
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
        })?;
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn translation_matrix(x: f32, y: f32, z: f32) -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [x, y, z, 1.0],
        ]
    }

    fn build_box_mesh(hx: f32, y0: f32, y1: f32, hz: f32) -> (Vec<ModelVertex>, Vec<u32>) {
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [1.0, 0.0, 0.0],
                [[hx, y0, -hz], [hx, y0, hz], [hx, y1, hz], [hx, y1, -hz]],
            ),
            (
                [-1.0, 0.0, 0.0],
                [[-hx, y0, hz], [-hx, y0, -hz], [-hx, y1, -hz], [-hx, y1, hz]],
            ),
            (
                [0.0, 0.0, 1.0],
                [[-hx, y0, hz], [hx, y0, hz], [hx, y1, hz], [-hx, y1, hz]],
            ),
            (
                [0.0, 0.0, -1.0],
                [[hx, y0, -hz], [-hx, y0, -hz], [-hx, y1, -hz], [hx, y1, -hz]],
            ),
            (
                [0.0, 1.0, 0.0],
                [[-hx, y1, -hz], [-hx, y1, hz], [hx, y1, hz], [hx, y1, -hz]],
            ),
            (
                [0.0, -1.0, 0.0],
                [[-hx, y0, hz], [-hx, y0, -hz], [hx, y0, -hz], [hx, y0, hz]],
            ),
        ];
        let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mut verts = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (normal, corners) in faces {
            let base = verts.len() as u32;
            for (c, uv) in corners.iter().zip(uvs.iter()) {
                verts.push(ModelVertex::new(*c, normal, *uv));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        (verts, indices)
    }

    fn readback_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let bytes_per_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("M3 Point Shadow Readback"),
            size: (bytes_per_row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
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
        queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height as usize {
            let start = row * bytes_per_row as usize;
            out.extend_from_slice(&mapped[start..start + (width as usize * 4)]);
        }
        drop(mapped);
        buf.unmap();
        out
    }

    fn pixel_luma(pixels: &[u8], width: u32, x: u32, y: u32) -> f32 {
        let idx = ((y * width + x) * 4) as usize;
        (f32::from(pixels[idx]) + f32::from(pixels[idx + 1]) + f32::from(pixels[idx + 2])) / 3.0
    }

    fn world_to_pixel(view_proj: &Mat4, pos: [f32; 3], width: u32, height: u32) -> (u32, u32) {
        let m = view_proj.to_cols_array_2d();
        let cx = m[0][0] * pos[0] + m[1][0] * pos[1] + m[2][0] * pos[2] + m[3][0];
        let cy = m[0][1] * pos[0] + m[1][1] * pos[1] + m[2][1] * pos[2] + m[3][1];
        let cw = m[0][3] * pos[0] + m[1][3] * pos[1] + m[2][3] * pos[2] + m[3][3];
        let ndc_x = cx / cw;
        let ndc_y = cy / cw;
        let px = ((ndc_x * 0.5 + 0.5) * width as f32).clamp(0.0, (width - 1) as f32) as u32;
        let py = ((0.5 - ndc_y * 0.5) * height as f32).clamp(0.0, (height - 1) as f32) as u32;
        (px, py)
    }

    #[test]
    fn m3_point_shadow_wgsl_validates_all_shaders_and_webgl2() {
        let depth_mod = validate_wgsl(
            "m3_point_shadow_depth",
            M3PointShadowRenderer::DEPTH_SHADER_SRC,
        );
        let depth_eps: Vec<&str> = depth_mod
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in ["vs_terrain", "vs_opaque", "vs_alpha", "fs_alpha"] {
            assert!(
                depth_eps.contains(&expected),
                "missing entry point {expected}, found {depth_eps:?}"
            );
        }
        let face_size = depth_mod
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("PointShadowFaceUniforms"))
            .map(|(_, t)| t.inner.size(depth_mod.to_ctx()) as usize)
            .expect("PointShadowFaceUniforms struct in depth shader");
        assert_eq!(face_size, core::mem::size_of::<PointShadowFaceUniforms>());

        let detail_src = M3DetailRenderer::shader_src();
        let detail_mod = validate_wgsl("m3_detail", &detail_src);
        assert!(
            detail_mod
                .entry_points
                .iter()
                .any(|e| e.name == "fs_m3_detail")
        );

        let model_src = M3ModelRenderer::shader_src();
        let model_mod = validate_wgsl("m3_model", &model_src);
        let model_eps: Vec<&str> = model_mod
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in [
            "vs_main",
            "fs_main_opaque",
            "fs_main",
            "fs_main_translucent",
        ] {
            assert!(
                model_eps.contains(&expected),
                "missing model entry point {expected}, found {model_eps:?}"
            );
        }

        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&depth_mod)
        .expect("m3_point_shadow_depth WebGL2 validation");
        let options = naga::back::glsl::Options {
            version: naga::back::glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            ..Default::default()
        };
        for ep in &depth_mod.entry_points {
            let mut out = String::new();
            let pipe = naga::back::glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut out,
                &depth_mod,
                &info,
                &options,
                &pipe,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .unwrap_or_else(|e| panic!("m3_point_shadow_depth::{}: {e:?}", ep.name));
            writer
                .write()
                .unwrap_or_else(|e| panic!("m3_point_shadow_depth::{}: {e:?}", ep.name));
        }
    }

    #[test]
    fn m3_point_shadow_gpu_occludes_terrain_and_receiver_model_and_restores_when_disabled() {
        let Some((device, queue)) = headless_device() else {
            return;
        };

        let width = 128u32;
        let height = 128u32;
        let config = RenderPipelineConfig {
            width,
            height,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };

        let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
        let atlas = PointLightShadowAtlas::new(&device, &queue);
        terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

        let dark_lightmap = [0u8, 0, 0, 255];
        let detail_renderer = M3DetailRenderer::new(
            &device,
            &queue,
            &terrain_renderer,
            None,
            (1, 1, &dark_lightmap),
        );
        let model_renderer = M3ModelRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &config,
        );
        model_renderer.update_light(
            &queue,
            &M3GlobalLight {
                shadow_color: [0.0, 0.0, 0.0],
                ambient_color: [0.0, 0.0, 0.0],
                sun_dir: [0.0, 1.0, 0.0],
                sun_color: [0.0, 0.0, 0.0],
                fill_dir: [0.0, 1.0, 0.0],
                fill_color: [0.0, 0.0, 0.0],
            },
        );

        let point_shadow_renderer = M3PointShadowRenderer::new(
            &device,
            atlas.face_bind_group_layout(),
            &model_renderer.texture_bind_group_layout,
        );

        let terrain_verts = [
            TerrainVertex {
                position: [-10.0, 0.0, -10.0],
                uv: [0.0, 0.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [-10.0, 0.0, 10.0],
                uv: [0.0, 1.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [10.0, 0.0, 10.0],
                uv: [1.0, 1.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [10.0, 0.0, -10.0],
                uv: [1.0, 0.0],
                cell_flags: 0,
            },
        ];
        let terrain_indices = [0u32, 1, 2, 0, 2, 3];
        let terrain_mesh = TerrainMesh::from_raw(
            &device,
            "M3 Point Shadow Floor",
            &terrain_verts,
            &terrain_indices,
        );

        let (blocker_verts, blocker_indices) = build_box_mesh(0.35, 0.0, 2.5, 1.2);
        let blocker_vb = model_renderer.upload_vertices(&device, &blocker_verts);
        let white_tex_bg =
            model_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let clear_tex_bg =
            model_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255, 255, 255, 0]);
        let opaque_blocker_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &blocker_indices,
            white_tex_bg.clone(),
            false,
        );
        let alpha_solid_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &blocker_indices,
            white_tex_bg.clone(),
            true,
        );
        let alpha_clear_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &blocker_indices,
            clear_tex_bg,
            true,
        );

        let (emitter_verts, emitter_indices) = build_box_mesh(0.45, 0.0, 3.0, 0.45);
        let emitter_vb = model_renderer.upload_vertices(&device, &emitter_verts);
        let emitter_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &emitter_indices,
            white_tex_bg.clone(),
            false,
        );

        let (recv_verts, recv_indices) = build_box_mesh(0.6, 0.0, 0.25, 0.6);
        let recv_vb = model_renderer.upload_vertices(&device, &recv_verts);
        let recv_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &recv_indices,
            white_tex_bg,
            false,
        );

        let mut caster_inst_buf = M3InstanceBuffer::new(&device, 8, "M3 Point Shadow Casters");
        caster_inst_buf.upload(
            &device,
            &queue,
            &[
                M3ModelUniforms::from_matrix(translation_matrix(2.5, 0.0, 0.0)),
                M3ModelUniforms::from_matrix(translation_matrix(-0.2, 0.0, 0.0)),
                M3ModelUniforms::from_matrix(translation_matrix(0.0, 0.0, 2.5)),
                M3ModelUniforms::from_matrix(translation_matrix(0.0, 0.0, -2.5)),
            ],
        );
        let mut empty_inst_buf = M3InstanceBuffer::new(&device, 1, "M3 Point Shadow Empty Dyn");
        empty_inst_buf.upload(
            &device,
            &queue,
            &[M3ModelUniforms::from_matrix(translation_matrix(
                0.0, 0.0, 0.0,
            ))],
        );

        let mut recv_inst_buf = M3InstanceBuffer::new(&device, 4, "M3 Point Shadow Receivers");
        recv_inst_buf.upload(
            &device,
            &queue,
            &[
                M3ModelUniforms::from_matrix(translation_matrix(5.5, 0.0, 0.0)),
                M3ModelUniforms::from_matrix(translation_matrix(-5.5, 0.0, 0.0)),
            ],
        );

        let light = PointLight {
            pos: [0.0, 1.5, 0.0, 12.0],
            color: [1.0, 0.9, 0.7, 2.5],
        };
        let selected = select_shadowed_lights(
            &[light],
            [0.0, 0.0, 0.0],
            MAX_SHADOWED_POINT_LIGHTS,
            |_, _| 0.0,
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected.uniforms.slot_for_light(0), Some(0));

        detail_renderer.update_local_lights(&queue, &[light]);
        model_renderer.update_local_lights(&queue, &[light]);

        let view = Mat4::look_at_rh([0.0, 18.0, 0.01], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let proj = Mat4::perspective_rh_zo(std::f32::consts::FRAC_PI_3, 1.0, 0.5, 64.0);
        let view_proj = proj * view;
        let scene_uniforms = SceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [0.0, 18.0, 0.01, 1.0],
            ..SceneUniforms::default()
        };
        terrain_renderer.update_uniforms(&queue, &scene_uniforms);

        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Point Shadow Test Color"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Point Shadow Test Depth"),
            size: wgpu::Extent3d {
                width,
                height,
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

        let caster_batches = [
            M3InstancedBatch {
                part: &opaque_blocker_part,
                vertex_buffer: &blocker_vb,
                vertex_offset: 0,
                instances: 0..1,
            },
            M3InstancedBatch {
                part: &emitter_part,
                vertex_buffer: &emitter_vb,
                vertex_offset: 0,
                instances: 1..2,
            },
            M3InstancedBatch {
                part: &alpha_solid_part,
                vertex_buffer: &blocker_vb,
                vertex_offset: 0,
                instances: 2..3,
            },
            M3InstancedBatch {
                part: &alpha_clear_part,
                vertex_buffer: &blocker_vb,
                vertex_offset: 0,
                instances: 3..4,
            },
        ];
        let recv_batches = [M3InstancedBatch {
            part: &recv_part,
            vertex_buffer: &recv_vb,
            vertex_offset: 0,
            instances: 0..2,
        }];

        let render_scene = |draw_models: bool| {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M3 Point Shadow Test Scene Pass"),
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
                if draw_models {
                    model_renderer.draw_instanced(
                        &mut pass,
                        &terrain_renderer.uniform_bind_group,
                        recv_inst_buf.buffer(),
                        &recv_batches,
                    );
                } else {
                    detail_renderer.render_terrain(
                        &mut pass,
                        &terrain_renderer,
                        &terrain_mesh,
                        None,
                        &terrain_mesh.vertex_buffer,
                    );
                }
            }
            queue.submit(Some(enc.finish()));
            readback_rgba(&device, &queue, &color_tex, width, height)
        };

        atlas.prepare_lights(&queue, &selected);
        {
            let mut enc = device.create_command_encoder(&Default::default());
            point_shadow_renderer.render_lights(
                &mut enc,
                &atlas,
                &selected,
                &terrain_mesh,
                &terrain_mesh.vertex_buffer,
                caster_inst_buf.buffer(),
                &caster_batches,
                empty_inst_buf.buffer(),
                &[],
            );
            queue.submit(Some(enc.finish()));
        }

        let terrain_shadowed_img = render_scene(false);
        let (px_pos_x, py_pos_x) = world_to_pixel(&view_proj, [5.0, 0.0, 0.0], width, height);
        let (px_neg_x, py_neg_x) = world_to_pixel(&view_proj, [-5.0, 0.0, 0.0], width, height);
        let (px_pos_z, py_pos_z) = world_to_pixel(&view_proj, [0.0, 0.0, 5.0], width, height);
        let (px_neg_z, py_neg_z) = world_to_pixel(&view_proj, [0.0, 0.0, -5.0], width, height);

        let terrain_blocked = pixel_luma(&terrain_shadowed_img, width, px_pos_x, py_pos_x);
        let terrain_lit = pixel_luma(&terrain_shadowed_img, width, px_neg_x, py_neg_x);
        let terrain_alpha_blocked = pixel_luma(&terrain_shadowed_img, width, px_pos_z, py_pos_z);
        let terrain_alpha_clear = pixel_luma(&terrain_shadowed_img, width, px_neg_z, py_neg_z);

        assert!(
            terrain_lit > 100.0,
            "unblocked terrain (with self-emitter culled) should be brightly lit, got {terrain_lit}"
        );
        assert!(
            terrain_blocked < terrain_lit * 0.2,
            "opaque blocker should shadow terrain: blocked={terrain_blocked}, lit={terrain_lit}"
        );
        assert!(
            terrain_alpha_clear > 100.0,
            "transparent alpha-tested caster should not shadow terrain, got {terrain_alpha_clear}"
        );
        assert!(
            terrain_alpha_blocked < terrain_alpha_clear * 0.2,
            "opaque alpha-tested caster should shadow terrain: blocked={terrain_alpha_blocked}, lit={terrain_alpha_clear}"
        );

        let model_shadowed_img = render_scene(true);
        let (mx_pos, my_pos) = world_to_pixel(&view_proj, [5.5, 0.25, 0.0], width, height);
        let (mx_neg, my_neg) = world_to_pixel(&view_proj, [-5.5, 0.25, 0.0], width, height);
        let model_blocked = pixel_luma(&model_shadowed_img, width, mx_pos, my_pos);
        let model_lit = pixel_luma(&model_shadowed_img, width, mx_neg, my_neg);
        assert!(
            model_lit > 40.0,
            "unblocked receiver model should be lit, got {model_lit}"
        );
        assert!(
            model_blocked < model_lit * 0.2,
            "opaque blocker should shadow receiver model: blocked={model_blocked}, lit={model_lit}"
        );

        atlas.upload_disabled(&queue);
        let terrain_disabled_img = render_scene(false);
        let terrain_restored = pixel_luma(&terrain_disabled_img, width, px_pos_x, py_pos_x);
        assert!(
            (terrain_restored - terrain_lit).abs() < 6.0,
            "upload_disabled should restore terrain lighting: restored={terrain_restored}, lit={terrain_lit}"
        );

        let model_disabled_img = render_scene(true);
        let model_restored = pixel_luma(&model_disabled_img, width, mx_pos, my_pos);
        assert!(
            (model_restored - model_lit).abs() < 6.0,
            "upload_disabled should restore model lighting: restored={model_restored}, lit={model_lit}"
        );
    }

    #[test]
    fn m3_point_shadow_per_slot_terrain_ridge_and_scene_lights_fallback() {
        let Some((device, queue)) = headless_device() else {
            return;
        };

        let width = 128u32;
        let height = 128u32;
        let config = RenderPipelineConfig {
            width,
            height,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };

        let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
        let atlas = PointLightShadowAtlas::new(&device, &queue);
        terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

        let dark_lightmap = [0u8, 0, 0, 255];
        let detail_renderer = M3DetailRenderer::new(
            &device,
            &queue,
            &terrain_renderer,
            None,
            (1, 1, &dark_lightmap),
        );
        let model_renderer = M3ModelRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &config,
        );
        model_renderer.update_light(
            &queue,
            &M3GlobalLight {
                shadow_color: [0.0, 0.0, 0.0],
                ambient_color: [0.0, 0.0, 0.0],
                sun_dir: [0.0, 1.0, 0.0],
                sun_color: [0.0, 0.0, 0.0],
                fill_dir: [0.0, 1.0, 0.0],
                fill_color: [0.0, 0.0, 0.0],
            },
        );
        detail_renderer.update_local_lights(&queue, &[]);
        model_renderer.update_local_lights(&queue, &[]);

        let point_shadow_renderer = M3PointShadowRenderer::new(
            &device,
            atlas.face_bind_group_layout(),
            &model_renderer.texture_bind_group_layout,
        );

        let xs = [-10.0f32, 2.0, 2.5, 3.0, 10.0];
        let ys = [0.0f32, 0.0, 2.8, 0.0, 0.0];
        let mut terrain_verts = Vec::new();
        for (&x, &y) in xs.iter().zip(ys.iter()) {
            let u = (x + 10.0) / 20.0;
            terrain_verts.push(TerrainVertex {
                position: [x, y, -10.0],
                uv: [u, 0.0],
                cell_flags: 0,
            });
            terrain_verts.push(TerrainVertex {
                position: [x, y, 10.0],
                uv: [u, 1.0],
                cell_flags: 0,
            });
        }
        let mut terrain_indices = Vec::new();
        for i in 0..(xs.len() as u32 - 1) {
            let a = i * 2;
            let b = a + 1;
            let c = a + 2;
            let d = a + 3;
            terrain_indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
        let terrain_mesh = TerrainMesh::from_raw(
            &device,
            "M3 Point Shadow Ridge Terrain",
            &terrain_verts,
            &terrain_indices,
        );

        let (recv_verts, recv_indices) = build_box_mesh(0.6, 0.0, 0.25, 0.6);
        let recv_vb = model_renderer.upload_vertices(&device, &recv_verts);
        let white_tex_bg =
            model_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let recv_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &recv_indices,
            white_tex_bg,
            false,
        );
        let mut recv_inst_buf = M3InstanceBuffer::new(&device, 4, "M3 Ridge Receivers");
        recv_inst_buf.upload(
            &device,
            &queue,
            &[
                M3ModelUniforms::from_matrix(translation_matrix(5.5, 0.0, 0.0)),
                M3ModelUniforms::from_matrix(translation_matrix(-5.5, 0.0, 0.0)),
            ],
        );
        let recv_batches = [M3InstancedBatch {
            part: &recv_part,
            vertex_buffer: &recv_vb,
            vertex_offset: 0,
            instances: 0..2,
        }];

        let light = PointLight {
            pos: [0.0, 1.5, 0.0, 12.0],
            color: [1.0, 0.9, 0.7, 2.5],
        };
        let selected = select_shadowed_lights(
            &[light],
            [0.0, 0.0, 0.0],
            MAX_SHADOWED_POINT_LIGHTS,
            |_, _| 0.0,
        );
        assert_eq!(selected.len(), 1);

        let view = Mat4::look_at_rh([0.0, 18.0, 0.01], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let proj = Mat4::perspective_rh_zo(std::f32::consts::FRAC_PI_3, 1.0, 0.5, 64.0);
        let view_proj = proj * view;
        let mut scene_uniforms = SceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [0.0, 18.0, 0.01, 1.0],
            light_params: [1, 0, 0, 0],
            ..SceneUniforms::default()
        };
        scene_uniforms.lights[0] = light;
        terrain_renderer.update_uniforms(&queue, &scene_uniforms);

        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Ridge Shadow Color"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Ridge Shadow Depth"),
            size: wgpu::Extent3d {
                width,
                height,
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

        atlas.prepare_lights(&queue, &selected);
        {
            let mut enc = device.create_command_encoder(&Default::default());
            point_shadow_renderer.render_lights_per_slot(
                &mut enc,
                &atlas,
                &selected,
                &terrain_mesh,
                &terrain_mesh.vertex_buffer,
                &[M3PointShadowSlotDraws::empty()],
            );
            queue.submit(Some(enc.finish()));
        }

        let render_scene = |draw_models: bool| {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("M3 Ridge Scene Pass"),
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
                if draw_models {
                    model_renderer.draw_instanced(
                        &mut pass,
                        &terrain_renderer.uniform_bind_group,
                        recv_inst_buf.buffer(),
                        &recv_batches,
                    );
                } else {
                    detail_renderer.render_terrain(
                        &mut pass,
                        &terrain_renderer,
                        &terrain_mesh,
                        None,
                        &terrain_mesh.vertex_buffer,
                    );
                }
            }
            queue.submit(Some(enc.finish()));
            readback_rgba(&device, &queue, &color_tex, width, height)
        };

        let terrain_img = render_scene(false);
        let (tx_pos, ty_pos) = world_to_pixel(&view_proj, [5.5, 0.0, 0.0], width, height);
        let (tx_neg, ty_neg) = world_to_pixel(&view_proj, [-5.5, 0.0, 0.0], width, height);
        let ridge_shadowed = pixel_luma(&terrain_img, width, tx_pos, ty_pos);
        let flat_lit = pixel_luma(&terrain_img, width, tx_neg, ty_neg);
        assert!(
            flat_lit > 100.0,
            "unblocked terrain via scene.lights fallback should be lit, got {flat_lit}"
        );
        assert!(
            ridge_shadowed < flat_lit * 0.2,
            "terrain ridge should shadow terrain behind it: shadowed={ridge_shadowed}, lit={flat_lit}"
        );

        let model_img = render_scene(true);
        let (mx_pos, my_pos) = world_to_pixel(&view_proj, [5.5, 0.25, 0.0], width, height);
        let (mx_neg, my_neg) = world_to_pixel(&view_proj, [-5.5, 0.25, 0.0], width, height);
        let model_shadowed = pixel_luma(&model_img, width, mx_pos, my_pos);
        let model_lit = pixel_luma(&model_img, width, mx_neg, my_neg);
        assert!(
            model_lit > 40.0,
            "unblocked model via scene.lights fallback should be lit, got {model_lit}"
        );
        assert!(
            model_shadowed < model_lit * 0.2,
            "terrain ridge should shadow receiver model: shadowed={model_shadowed}, lit={model_lit}"
        );

        atlas.upload_disabled(&queue);
        let restored_img = render_scene(false);
        let restored = pixel_luma(&restored_img, width, tx_pos, ty_pos);
        assert!(
            (restored - flat_lit).abs() < 6.0,
            "upload_disabled should restore ridge-shadowed terrain: restored={restored}, lit={flat_lit}"
        );
    }

    #[test]
    fn m3_point_shadow_large_offset_structure_beyond_legacy_margin_occludes() {
        let Some((device, queue)) = headless_device() else {
            return;
        };

        let width = 128u32;
        let height = 128u32;
        let config = RenderPipelineConfig {
            width,
            height,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };

        let mut terrain_renderer = TerrainRenderer::new(&device, &queue, &config);
        let atlas = PointLightShadowAtlas::new(&device, &queue);
        terrain_renderer.attach_point_shadow_atlas(&device, &atlas);

        let dark_lightmap = [0u8, 0, 0, 255];
        let detail_renderer = M3DetailRenderer::new(
            &device,
            &queue,
            &terrain_renderer,
            None,
            (1, 1, &dark_lightmap),
        );
        let model_renderer = M3ModelRenderer::new(
            &device,
            &queue,
            &terrain_renderer.uniform_bind_group_layout,
            &config,
        );
        let point_shadow_renderer = M3PointShadowRenderer::new(
            &device,
            atlas.face_bind_group_layout(),
            &model_renderer.texture_bind_group_layout,
        );

        let terrain_verts = [
            TerrainVertex {
                position: [-10.0, 0.0, -10.0],
                uv: [0.0, 0.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [-10.0, 0.0, 10.0],
                uv: [0.0, 1.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [10.0, 0.0, 10.0],
                uv: [1.0, 1.0],
                cell_flags: 0,
            },
            TerrainVertex {
                position: [10.0, 0.0, -10.0],
                uv: [1.0, 0.0],
                cell_flags: 0,
            },
        ];
        let terrain_mesh = TerrainMesh::from_raw(
            &device,
            "M3 Offset Wall Floor",
            &terrain_verts,
            &[0, 1, 2, 0, 2, 3],
        );

        let light_radius = 10.0f32;
        let wall_origin_x = light_radius + 10.0;
        let wall_local_shift_x = -(wall_origin_x - 3.0);
        let (mut wall_verts, wall_indices) = build_box_mesh(0.5, 0.0, 3.0, 2.0);
        for v in &mut wall_verts {
            v.position[0] += wall_local_shift_x;
        }
        let wall_vb = model_renderer.upload_vertices(&device, &wall_verts);
        let white_tex_bg =
            model_renderer.create_texture_bind_group(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let wall_part = model_renderer.upload_static_part_with_alpha(
            &device,
            &wall_indices,
            white_tex_bg,
            false,
        );
        let mut wall_inst_buf = M3InstanceBuffer::new(&device, 1, "M3 Offset Wall Instance");
        wall_inst_buf.upload(
            &device,
            &queue,
            &[M3ModelUniforms::from_matrix(translation_matrix(
                wall_origin_x,
                0.0,
                0.0,
            ))],
        );
        let wall_batches = [M3InstancedBatch {
            part: &wall_part,
            vertex_buffer: &wall_vb,
            vertex_offset: 0,
            instances: 0..1,
        }];

        let light = PointLight {
            pos: [0.0, 1.5, 0.0, light_radius],
            color: [1.0, 0.9, 0.7, 2.5],
        };
        let selected = select_shadowed_lights(
            &[light],
            [0.0, 0.0, 0.0],
            MAX_SHADOWED_POINT_LIGHTS,
            |_, _| 0.0,
        );
        detail_renderer.update_local_lights(&queue, &[light]);

        let view = Mat4::look_at_rh([0.0, 18.0, 0.01], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let proj = Mat4::perspective_rh_zo(std::f32::consts::FRAC_PI_3, 1.0, 0.5, 64.0);
        let view_proj = proj * view;
        let scene_uniforms = SceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: [0.0, 18.0, 0.01, 1.0],
            ..SceneUniforms::default()
        };
        terrain_renderer.update_uniforms(&queue, &scene_uniforms);

        atlas.prepare_lights(&queue, &selected);
        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Offset Wall Color"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Offset Wall Depth"),
            size: wgpu::Extent3d {
                width,
                height,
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

        let mut enc = device.create_command_encoder(&Default::default());
        point_shadow_renderer.render_lights_per_slot(
            &mut enc,
            &atlas,
            &selected,
            &terrain_mesh,
            &terrain_mesh.vertex_buffer,
            &[M3PointShadowSlotDraws::static_only(
                wall_inst_buf.buffer(),
                &wall_batches,
            )],
        );
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("M3 Offset Wall Scene Pass"),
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
            detail_renderer.render_terrain(
                &mut pass,
                &terrain_renderer,
                &terrain_mesh,
                None,
                &terrain_mesh.vertex_buffer,
            );
        }
        queue.submit(Some(enc.finish()));
        let pixels = readback_rgba(&device, &queue, &color_tex, width, height);

        let (px_blocked, py_blocked) = world_to_pixel(&view_proj, [6.0, 0.0, 0.0], width, height);
        let (px_lit, py_lit) = world_to_pixel(&view_proj, [-6.0, 0.0, 0.0], width, height);
        let blocked = pixel_luma(&pixels, width, px_blocked, py_blocked);
        let lit = pixel_luma(&pixels, width, px_lit, py_lit);
        assert!(
            lit > 100.0,
            "unblocked terrain opposite large offset wall should be lit, got {lit}"
        );
        assert!(
            blocked < lit * 0.2,
            "large offset wall (origin at radius+10, geometry at x=3) must occlude terrain: blocked={blocked}, lit={lit}"
        );
    }
}
