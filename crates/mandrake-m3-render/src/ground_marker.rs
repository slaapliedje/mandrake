use bytemuck::{Pod, Zeroable};
use mandrake_render::pipeline::RenderPipelineConfig;
use mandrake_render::{FOG_WGSL, SCENE_UNIFORMS_WGSL, scene_constants};
use mandrake_tag::mesh::MeshTag;

use crate::util::{DynamicVertexBuffer, push_terrain_decal_quads, upload_rgba_texture_array};

pub const M3_GROUND_MARKER_HALF_EXTENT_FIXED: i32 = 102;
const M3_GROUND_MARKER_SPAN_FIXED: f32 = (M3_GROUND_MARKER_HALF_EXTENT_FIXED * 2) as f32;
const M3_GROUND_MARKER_HEIGHT_BIAS: f32 = 1.0 / 512.0;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct M3GroundMarkerVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub alpha: f32,
    pub layer: u32,
}

impl M3GroundMarkerVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 20,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Uint32,
                },
            ],
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct M3GroundMarkerDraw {
    pub layer: u32,
    pub fixed_xy: [i32; 2],
    pub alpha: f32,
}

pub fn build_ground_marker_vertices(
    mesh: &MeshTag,
    markers: &[M3GroundMarkerDraw],
    layer_count: u32,
) -> Vec<M3GroundMarkerVertex> {
    let mut vertices = Vec::with_capacity(markers.len().saturating_mul(24));
    build_ground_marker_vertices_into(mesh, markers, layer_count, &mut vertices);
    vertices
}

fn build_ground_marker_vertices_into(
    mesh: &MeshTag,
    markers: &[M3GroundMarkerDraw],
    layer_count: u32,
    vertices: &mut Vec<M3GroundMarkerVertex>,
) {
    vertices.clear();
    if markers.is_empty() || layer_count == 0 || mesh.cell_width == 0 || mesh.cell_height == 0 {
        return;
    }
    let cols = i32::from(mesh.cell_width);
    let rows = i32::from(mesh.cell_height);
    let max_x_fixed = (cols - 1).max(0) * 512;
    let max_y_fixed = (rows - 1).max(0) * 512;
    let half_w = cols as f32 * 0.5;
    let half_d = rows as f32 * 0.5;

    for marker in markers {
        if !marker.alpha.is_finite() || marker.alpha <= 1.0 / 256.0 {
            continue;
        }
        let layer = marker.layer.min(layer_count - 1);
        let cx = marker.fixed_xy[0];
        let cy = marker.fixed_xy[1];
        let min_x = cx.saturating_sub(M3_GROUND_MARKER_HALF_EXTENT_FIXED).max(0);
        let max_x = cx
            .saturating_add(M3_GROUND_MARKER_HALF_EXTENT_FIXED)
            .min(max_x_fixed);
        let min_y = cy.saturating_sub(M3_GROUND_MARKER_HALF_EXTENT_FIXED).max(0);
        let max_y = cy
            .saturating_add(M3_GROUND_MARKER_HALF_EXTENT_FIXED)
            .min(max_y_fixed);
        if min_x >= max_x || min_y >= max_y {
            continue;
        }

        let col0 = (min_x >> 9).clamp(0, cols);
        let col1 = (max_x.saturating_add(511) >> 9).clamp(0, cols);
        let row0 = (min_y >> 9).clamp(0, rows);
        let row1 = (max_y.saturating_add(511) >> 9).clamp(0, rows);

        let origin_x = cx.saturating_sub(M3_GROUND_MARKER_HALF_EXTENT_FIXED) as f32;
        let origin_y = cy.saturating_sub(M3_GROUND_MARKER_HALF_EXTENT_FIXED) as f32;

        push_terrain_decal_quads(vertices, col0, col1, row0, row1, |col, row| {
            let cell_x = (col as usize).min(mesh.cell_width as usize - 1);
            let cell_y = (row as usize).min(mesh.cell_height as usize - 1);
            let y = mesh
                .cell_at(cell_x, cell_y)
                .map_or(0.0, |c| f32::from(c.physical_height) / 512.0)
                + M3_GROUND_MARKER_HEIGHT_BIAS;
            let world_x = half_w - col as f32;
            let world_z = row as f32 - half_d;
            let u = ((col * 512) as f32 - origin_x) / M3_GROUND_MARKER_SPAN_FIXED;
            let v = ((row * 512) as f32 - origin_y) / M3_GROUND_MARKER_SPAN_FIXED;
            M3GroundMarkerVertex {
                position: [world_x, y, world_z],
                uv: [u, v],
                alpha: marker.alpha,
                layer,
            }
        });
    }
}

pub struct M3GroundMarkerRenderer {
    pub pipeline: wgpu::RenderPipeline,
    pub texture_bind_group: wgpu::BindGroup,
    layer_count: u32,
    vb: DynamicVertexBuffer<M3GroundMarkerVertex>,
}

impl M3GroundMarkerRenderer {
    pub fn shader_src() -> String {
        format!(
            "{}{}{}",
            SCENE_UNIFORMS_WGSL,
            include_str!("../shaders/m3_ground_marker.wgsl"),
            FOG_WGSL
        )
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene_bind_group_layout: &wgpu::BindGroupLayout,
        config: &RenderPipelineConfig,
        layers: &[(u32, u32, Vec<u8>)],
    ) -> Option<Self> {
        let (texture, layer_count) =
            upload_rgba_texture_array(device, queue, "M3 Ground Marker Texture Array", layers)?;

        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("M3 Ground Marker Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("M3 Ground Marker Texture Bind Group Layout"),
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
                ],
            });

        let texture_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("M3 Ground Marker Texture Bind Group"),
            layout: &texture_bind_group_layout,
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

        let shader_src = Self::shader_src();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("M3 Ground Marker Shader"),
            source: wgpu::ShaderSource::Wgsl(shader_src.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("M3 Ground Marker Pipeline Layout"),
            bind_group_layouts: &[
                Some(scene_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let constants = scene_constants(config.target_format);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("M3 Ground Marker Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(M3GroundMarkerVertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: config.depth_format.map(|format| wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: -2,
                    slope_scale: -1.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Some(Self {
            pipeline,
            texture_bind_group,
            layer_count,
            vb: DynamicVertexBuffer::new(),
        })
    }

    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &MeshTag,
        markers: &[M3GroundMarkerDraw],
    ) {
        build_ground_marker_vertices_into(mesh, markers, self.layer_count, &mut self.vb.scratch);
        self.vb
            .upload_scratch(device, queue, "M3 Ground Marker Vertex Buffer", 64);
    }

    pub fn has_vertices(&self) -> bool {
        self.vb.count > 0 && self.vb.buffer.is_some()
    }

    pub fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        scene_bind_group: &'a wgpu::BindGroup,
    ) {
        let Some(vb) = &self.vb.buffer else {
            return;
        };
        if self.vb.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, scene_bind_group, &[]);
        pass.set_bind_group(1, &self.texture_bind_group, &[]);
        pass.set_vertex_buffer(0, vb.slice(..));
        pass.draw(0..self.vb.count, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_tag::m3::M3MeshTag;
    use mandrake_tag::mesh::Myth2Cell;

    fn test_mesh(w: u16, h: u16, height: i16) -> MeshTag {
        let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + 1024 * 32];
        raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
        raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&((1024 * 32) as u32).to_be_bytes());
        let mut mesh = M3MeshTag::from_bytes(&raw)
            .expect("valid minimal M3 mesh")
            .mesh;
        mesh.cell_width = w;
        mesh.cell_height = h;
        mesh.cells = vec![
            Myth2Cell {
                physical_height: height,
                ..Myth2Cell::default()
            };
            usize::from(w) * usize::from(h)
        ];
        mesh
    }

    #[test]
    fn ground_marker_wgsl_parses_cleanly() {
        let src = M3GroundMarkerRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 ground marker WGSL parse failed: {e:?}"));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("M3 ground marker WGSL validation failed: {e:?}"));
        let eps: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in ["vs_main", "fs_main"] {
            assert!(eps.contains(&expected), "missing entry point {expected}");
        }
        let body = include_str!("../shaders/m3_ground_marker.wgsl");
        assert!(
            !body.contains("scene_out("),
            "m3_ground_marker.wgsl must output display sRGB directly instead of scene_out()"
        );
    }

    #[test]
    fn ground_marker_wgsl_uniform_texture_sampling() {
        let src = M3GroundMarkerRenderer::shader_src();
        let module = naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("M3 ground marker WGSL parse failed: {e:?}"));
        crate::shader_uniformity_tests::assert_fragment_entry_uniform_sampling(
            &module,
            "m3_ground_marker.wgsl",
            "fs_main",
        );
    }

    #[test]
    fn ground_marker_vertices_conform_to_terrain_cells_with_exact_uv_span() {
        let mesh = test_mesh(8, 8, 512);
        let center_x = 4 * 512 + 256;
        let center_y = 3 * 512 + 256;
        let verts = build_ground_marker_vertices(
            &mesh,
            &[M3GroundMarkerDraw {
                layer: 0,
                fixed_xy: [center_x, center_y],
                alpha: 1.0,
            }],
            4,
        );
        // Marker centered inside cell (4, 3) with half-extent 102 fits strictly within 1 cell (6 verts).
        assert_eq!(verts.len(), 6);
        let expected_y = 1.0 + M3_GROUND_MARKER_HEIGHT_BIAS;
        for v in &verts {
            assert!((v.position[1] - expected_y).abs() < 1e-6);
            assert_eq!(v.layer, 0);
            assert!((v.alpha - 1.0).abs() < 1e-6);
        }
        // Cell corners around center (256, 256) with extent +/-102 map to u/v = (0 - 154)/204 and (512 - 154)/204.
        let min_u = verts.iter().map(|v| v.uv[0]).fold(f32::INFINITY, f32::min);
        let max_u = verts
            .iter()
            .map(|v| v.uv[0])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!((min_u - (-154.0 / 204.0)).abs() < 1e-5);
        assert!((max_u - (358.0 / 204.0)).abs() < 1e-5);
    }

    #[test]
    fn ground_marker_straddling_cell_edge_spans_multiple_cells() {
        let mesh = test_mesh(8, 8, 0);
        let verts = build_ground_marker_vertices(
            &mesh,
            &[M3GroundMarkerDraw {
                layer: 2,
                fixed_xy: [4 * 512, 4 * 512],
                alpha: 0.75,
            }],
            4,
        );
        // Centered on vertex (4, 4) spans 2x2 cells = 4 cells * 6 vertices = 24 vertices.
        assert_eq!(verts.len(), 24);
        assert!(verts.iter().all(|v| v.layer == 2));
    }
}
