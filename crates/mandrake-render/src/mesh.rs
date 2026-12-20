use crate::media::MediaSurface;
use crate::vertex::{OccluderVertex, TerrainVertex};
use core::ops::Range;
use mandrake_tag::mesh::{
    LOD_CELL_DRAWN_SHIFT, LOD_EDGE_SUBDIVIDED_MASK, LOD_MEDIA_SHIFT, MeshLod,
};
use mandrake_view::landscape_mesh::{
    LOD_FAN_SIDES, block_diagonal, block_word, wound_block_triangles,
};
pub use mandrake_view::landscape_mesh::{
    LodTriangle, block_triangles, landscape_triangles, lod_block_triangles,
};
use wgpu::util::DeviceExt;

#[path = "mesh_ripple.rs"]
pub mod ripple;
pub use ripple::{
    LodCell, RippleUpload, VertexSource, make_cell_region_high_lod, recalculate_lod_for_cell_region,
};

fn cell_render_height(cell: &mandrake_tag::mesh::Myth2Cell, mesh_flags: u32) -> f32 {
    f32::from(crate::media::mesh_vertex_height(
        cell.physical_height,
        cell.media_height,
        cell.flags,
        cell.model_index,
        mesh_flags,
    )) / 512.0
}

pub fn is_media_triangle(flags: u16, triangle: usize) -> bool {
    flags & if triangle == 0 { 0x0800 } else { 0x1000 } != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailHalf {
    pub corners: [(u32, u32); 3],
    pub media: bool,
    pub cell: (u32, u32),
    pub slot: usize,
    pub side: u32,
}

const DETAIL_HALF_CELLS: [[(u32, u32); 2]; 4] = [
    [(1, 0), (0, 0)],
    [(1, 1), (1, 0)],
    [(0, 1), (1, 1)],
    [(0, 0), (0, 1)],
];

pub fn detail_block_halves(word: u16) -> Vec<DetailHalf> {
    let bit = |b: u32| u32::from(word) >> b & 1 != 0;
    let mut out = Vec::with_capacity(8);
    for (s, [c, a, mid, b]) in LOD_FAN_SIDES.iter().copied().enumerate() {
        let s = s as u32;
        let [cell_a, cell_b] = DETAIL_HALF_CELLS[s as usize];
        if bit(LOD_CELL_DRAWN_SHIFT + ((s + 1) & 3)) {
            out.push(DetailHalf {
                corners: [c, a, mid],
                media: bit(LOD_MEDIA_SHIFT + 1 + 2 * s),
                cell: cell_a,
                slot: 0,
                side: s,
            });
        }
        if bit(LOD_CELL_DRAWN_SHIFT + s) {
            out.push(DetailHalf {
                corners: [c, mid, b],
                media: bit(LOD_MEDIA_SHIFT + 2 * s),
                cell: cell_b,
                slot: 1,
                side: s,
            });
        }
    }
    out
}

pub type AveragedVertex = ((u32, u32), [(u32, u32); 2]);

pub fn detail_block_averaged(word: u16, col: u32, row: u32) -> Vec<AveragedVertex> {
    let side = |s: usize| {
        let [_, a, mid, b] = LOD_FAN_SIDES[s];
        (mid, [a, b])
    };
    if word & LOD_EDGE_SUBDIVIDED_MASK == 0 {
        let centre = if block_diagonal(col, row) == 0 {
            [(2, 2), (0, 0)]
        } else {
            [(2, 0), (0, 2)]
        };
        let mut out: Vec<_> = (0..4).map(side).collect();
        out.push(((1, 1), centre));
        return out;
    }
    (0..4)
        .filter(|&s| u32::from(word) >> s & 1 == 0)
        .map(side)
        .collect()
}

pub fn detail_depth_group(word: u16, col: u32, row: u32, side: u32, slot: usize) -> u32 {
    if word & LOD_EDGE_SUBDIVIDED_MASK == 0 {
        let first = if block_diagonal(col, row) == 0 {
            side <= 1
        } else {
            side == 3 || side == 0
        };
        return u32::from(!first);
    }
    if u32::from(word) >> side & 1 == 0 {
        side
    } else {
        4 + 2 * side + slot as u32
    }
}

pub fn detail_block_word(
    mesh: &mandrake_tag::MeshTag,
    lod: Option<&MeshLod>,
    col: u32,
    row: u32,
) -> u16 {
    block_word(mesh, lod, col, row)
}

pub fn detail_block_word_filtered(
    col: u32,
    row: u32,
    cell_filter: impl Fn(u32, u32) -> (bool, bool),
) -> u16 {
    let mut word = LOD_EDGE_SUBDIVIDED_MASK;
    for (dc, dr, drawn_bit, media_bits) in [
        (0, 0, 0x0010, 0x8100),
        (1, 0, 0x0020, 0x0600),
        (1, 1, 0x0040, 0x1800),
        (0, 1, 0x0080, 0x6000),
    ] {
        let (drawn, media) = cell_filter(col + dc, row + dr);
        if drawn {
            word |= drawn_bit;
            if media {
                word |= media_bits;
            }
        }
    }
    word
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OccluderRule {
    #[default]
    Myth2,
    TflBuckets,
}

pub const TERRAIN_SHADOW_CHUNK_CELLS: f32 = 16.0;
const MAX_SPATIAL_GRID_DIM: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainSpatialChunk {
    pub index_start: u32,
    pub index_count: u32,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
    pub min_z: f32,
    pub max_z: f32,
}

impl TerrainSpatialChunk {
    #[inline]
    pub fn intersects_xz_box(&self, min_x: f32, max_x: f32, min_z: f32, max_z: f32) -> bool {
        self.max_x >= min_x && self.min_x <= max_x && self.max_z >= min_z && self.min_z <= max_z
    }

    #[inline]
    pub fn intersects_light_xz(&self, origin: [f32; 3], radius: f32) -> bool {
        self.intersects_xz_box(
            origin[0] - radius,
            origin[0] + radius,
            origin[2] - radius,
            origin[2] + radius,
        )
    }

    #[inline]
    pub fn intersects_point_shadow_face(
        &self,
        origin: [f32; 3],
        face: usize,
        z_near: f32,
        z_far: f32,
        tan_half_x: f32,
    ) -> bool {
        let ox = origin[0];
        let oz = origin[2];
        match face {
            0 => {
                if self.max_x < ox + z_near || self.min_x > ox + z_far {
                    return false;
                }
                let max_fwd = (self.max_x - ox).min(z_far).max(0.0);
                let max_lat = max_fwd * tan_half_x;
                self.max_z >= oz - max_lat && self.min_z <= oz + max_lat
            }
            1 => {
                if self.min_x > ox - z_near || self.max_x < ox - z_far {
                    return false;
                }
                let max_fwd = (ox - self.min_x).min(z_far).max(0.0);
                let max_lat = max_fwd * tan_half_x;
                self.max_z >= oz - max_lat && self.min_z <= oz + max_lat
            }
            2 => {
                if self.max_z < oz + z_near || self.min_z > oz + z_far {
                    return false;
                }
                let max_fwd = (self.max_z - oz).min(z_far).max(0.0);
                let max_lat = max_fwd * tan_half_x;
                self.max_x >= ox - max_lat && self.min_x <= ox + max_lat
            }
            _ => {
                if self.min_z > oz - z_near || self.max_z < oz - z_far {
                    return false;
                }
                let max_fwd = (oz - self.min_z).min(z_far).max(0.0);
                let max_lat = max_fwd * tan_half_x;
                self.max_x >= ox - max_lat && self.min_x <= ox + max_lat
            }
        }
    }
}

pub fn partition_terrain_spatial_chunks(
    vertices: &[TerrainVertex],
    indices: &[u32],
    chunk_size: f32,
    pad_xz: [f32; 2],
) -> (Vec<u32>, Vec<TerrainSpatialChunk>) {
    let tri_count = indices.len() / 3;
    if tri_count == 0 || vertices.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let tris = indices.as_chunks::<3>().0;
    let mut mesh_min_x = f32::INFINITY;
    let mut mesh_max_x = f32::NEG_INFINITY;
    let mut mesh_min_y = f32::INFINITY;
    let mut mesh_max_y = f32::NEG_INFINITY;
    let mut mesh_min_z = f32::INFINITY;
    let mut mesh_max_z = f32::NEG_INFINITY;
    let vlen = vertices.len();
    for &[i0, i1, i2] in tris {
        for i in [i0 as usize, i1 as usize, i2 as usize] {
            if i < vlen {
                let p = vertices[i].position;
                mesh_min_x = mesh_min_x.min(p[0]);
                mesh_max_x = mesh_max_x.max(p[0]);
                mesh_min_y = mesh_min_y.min(p[1]);
                mesh_max_y = mesh_max_y.max(p[1]);
                mesh_min_z = mesh_min_z.min(p[2]);
                mesh_max_z = mesh_max_z.max(p[2]);
            }
        }
    }
    if !mesh_min_x.is_finite() || !mesh_min_y.is_finite() || !mesh_min_z.is_finite() {
        return (Vec::new(), Vec::new());
    }
    let base_step = chunk_size.max(1.0);
    let span_x = (mesh_max_x - mesh_min_x).max(0.0);
    let span_z = (mesh_max_z - mesh_min_z).max(0.0);
    let step_x = (span_x / MAX_SPATIAL_GRID_DIM as f32).max(base_step);
    let step_z = (span_z / MAX_SPATIAL_GRID_DIM as f32).max(base_step);
    let grid_w = (((span_x / step_x).floor() as usize) + 1).clamp(1, MAX_SPATIAL_GRID_DIM);
    let grid_h = (((span_z / step_z).floor() as usize) + 1).clamp(1, MAX_SPATIAL_GRID_DIM);
    let cell_count = grid_w * grid_h;

    if cell_count == 1 {
        let out_indices = indices[..tri_count * 3].to_vec();
        let chunk = TerrainSpatialChunk {
            index_start: 0,
            index_count: out_indices.len() as u32,
            min_x: mesh_min_x - pad_xz[0],
            max_x: mesh_max_x + pad_xz[0],
            min_y: mesh_min_y - 1.0,
            max_y: mesh_max_y + 1.0,
            min_z: mesh_min_z - pad_xz[1],
            max_z: mesh_max_z + pad_xz[1],
        };
        return (out_indices, vec![chunk]);
    }

    let inv_step_x = 1.0 / step_x;
    let inv_step_z = 1.0 / step_z;
    let mut counts = vec![0u32; cell_count];
    let mut bounds = vec![
        [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        cell_count
    ];
    let mut tri_cells = Vec::with_capacity(tri_count);

    for &[i0, i1, i2] in tris {
        let p0 = vertices
            .get(i0 as usize)
            .map_or([mesh_min_x, 0.0, mesh_min_z], |v| v.position);
        let p1 = vertices.get(i1 as usize).map_or(p0, |v| v.position);
        let p2 = vertices.get(i2 as usize).map_or(p0, |v| v.position);
        let cx = (p0[0] + p1[0] + p2[0]) * (1.0 / 3.0);
        let cz = (p0[2] + p1[2] + p2[2]) * (1.0 / 3.0);
        let gx = (((cx - mesh_min_x) * inv_step_x).floor().max(0.0) as usize).min(grid_w - 1);
        let gz = (((cz - mesh_min_z) * inv_step_z).floor().max(0.0) as usize).min(grid_h - 1);
        let cell = gz * grid_w + gx;
        tri_cells.push(cell as u16);
        counts[cell] += 1;
        let b = &mut bounds[cell];
        b[0] = b[0].min(p0[0]).min(p1[0]).min(p2[0]);
        b[1] = b[1].max(p0[0]).max(p1[0]).max(p2[0]);
        b[2] = b[2].min(p0[2]).min(p1[2]).min(p2[2]);
        b[3] = b[3].max(p0[2]).max(p1[2]).max(p2[2]);
        b[4] = b[4].min(p0[1]).min(p1[1]).min(p2[1]);
        b[5] = b[5].max(p0[1]).max(p1[1]).max(p2[1]);
    }

    let mut offsets = vec![0usize; cell_count];
    let mut chunks = Vec::new();
    let mut cursor = 0usize;
    for cell in 0..cell_count {
        let count = counts[cell];
        if count == 0 {
            continue;
        }
        offsets[cell] = cursor;
        let idx_count = count * 3;
        let b = bounds[cell];
        chunks.push(TerrainSpatialChunk {
            index_start: cursor as u32,
            index_count: idx_count,
            min_x: b[0] - pad_xz[0],
            max_x: b[1] + pad_xz[0],
            min_y: b[4] - 1.0,
            max_y: b[5] + 1.0,
            min_z: b[2] - pad_xz[1],
            max_z: b[3] + pad_xz[1],
        });
        cursor += idx_count as usize;
    }

    let mut out_indices = vec![0u32; tri_count * 3];
    for (tri, &cell) in tris.iter().zip(&tri_cells) {
        let dst = offsets[cell as usize];
        out_indices[dst] = tri[0];
        out_indices[dst + 1] = tri[1];
        out_indices[dst + 2] = tri[2];
        offsets[cell as usize] = dst + 3;
    }

    (out_indices, chunks)
}

pub struct TerrainMesh {
    pub occluder_rule: OccluderRule,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub num_indices: u32,
    shadow_index_buffer: Option<wgpu::Buffer>,
    shadow_chunks: Vec<TerrainSpatialChunk>,
    pub num_media_indices: u32,
    pub occluder_buffer: wgpu::Buffer,
    pub num_occluder_vertices: u32,
    vertices: Vec<TerrainVertex>,
    occluders: Vec<OccluderVertex>,
    occluder_indices: Vec<u32>,
    occluder_depth: Vec<OccluderDepth>,
    media: Option<MediaSurface>,
    media_vertices: Vec<MediaVertex>,
    media_occluder_triangles: Vec<u32>,
    media_vertex_runs: Vec<Range<u32>>,
    media_occluder_runs: Vec<Range<u32>>,
    media_moved_occluders: Vec<u32>,
    media_dirty_vertex_runs: Vec<Range<u32>>,
    media_dirty_occluder_runs: Vec<Range<u32>>,
    media_staging: Option<wgpu::Buffer>,
    media_schedule: Option<MediaSchedule>,
    pending_retire_media_scatter: Vec<MediaScatterGpu>,
    retired_media_scatter: Vec<MediaScatterGpu>,
    media_scatter_pipeline: Option<MediaScatterPipeline>,
    vertex_buffer_is_storage: bool,
    cell_size: f32,
    half_w: f32,
    half_d: f32,
    pub detail_buffer: Option<wgpu::Buffer>,
    media_mids: Vec<MediaMid>,
    ripple_cells: Option<ripple::RippleCells>,
    slots: Option<ripple::BlockSlots>,
    detail_vertices: Vec<crate::detail::DetailVertex>,
    vertex_sources: Option<Vec<VertexSource>>,
    cpu_drawn_indices: Option<Vec<u32>>,
    grid_positions: Option<Vec<[f32; 3]>>,
    grid_dependents: Option<Vec<Vec<u32>>>,
    moved_entries_scratch: Vec<u32>,
    media_time: Option<i32>,
}

impl Drop for TerrainMesh {
    fn drop(&mut self) {
        self.vertex_buffer.destroy();
        self.index_buffer.destroy();
        if let Some(buf) = &self.shadow_index_buffer {
            buf.destroy();
        }
        self.occluder_buffer.destroy();
        if let Some(buf) = &self.media_staging {
            buf.destroy();
        }
        if let Some(buf) = &self.detail_buffer {
            buf.destroy();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MediaMid {
    index: u32,
    corners: [Result<MediaVertex, [f32; 3]>; 2],
}

#[derive(Clone, Copy, Debug)]
struct UniqueMediaGrid {
    phase_base: i32,
    col_512: i32,
    row_512: i32,
    media_height: i32,
}

#[derive(Clone, Copy, Debug)]
enum MidCornerRef {
    Grid(u32),
    Fixed([f32; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum MidCornerKey {
    Grid(u32),
    Fixed([u32; 3]),
}

#[derive(Clone, Copy, Debug)]
struct UniqueMediaMid {
    a: MidCornerRef,
    b: MidCornerRef,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct MediaScatter {
    dst: u32,
    src: u32,
}

const GPU_SCATTER_WORKGROUP_SIZE: u32 = 64;
const GPU_SCATTER_MIN_ENTRIES: usize = 256;

fn supports_compute_scatter(device: &wgpu::Device) -> bool {
    let limits = device.limits();
    limits.max_compute_workgroups_per_dimension > 0
        && limits.max_storage_buffers_per_shader_stage >= 3
        && limits.max_compute_invocations_per_workgroup >= GPU_SCATTER_WORKGROUP_SIZE
        && limits.max_compute_workgroup_size_x >= GPU_SCATTER_WORKGROUP_SIZE
}

struct MediaScatterPipeline {
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl MediaScatterPipeline {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Terrain Media Scatter Shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/media_scatter.wgsl").into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Terrain Media Scatter Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Terrain Media Scatter Pipeline Layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Terrain Media Scatter Pipeline"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("cs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
        }
    }
}

struct MediaScatterGpu {
    positions_buffer: wgpu::Buffer,
    _scatters_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    workgroups: u32,
}

impl Drop for MediaScatterGpu {
    fn drop(&mut self) {
        self.positions_buffer.destroy();
        self._scatters_buffer.destroy();
    }
}

struct MediaSchedule {
    grids: Vec<UniqueMediaGrid>,
    mids: Vec<UniqueMediaMid>,
    scatters: Vec<MediaScatter>,
    occluder_triangles: Vec<u32>,
    positions: Vec<[f32; 3]>,
    positions_valid: bool,
    gpu: Option<MediaScatterGpu>,
}

impl MediaSchedule {
    fn build(
        media_vertices: &[MediaVertex],
        media_mids: &[MediaMid],
        media_occluder_triangles: &[u32],
        occluder_depth: &[OccluderDepth],
    ) -> Self {
        let mut grid_map: std::collections::HashMap<(i32, i32, i16), u32> =
            std::collections::HashMap::new();
        let mut grids = Vec::new();
        let mut intern_grid = |v: &MediaVertex| -> u32 {
            let key = (v.col, v.row, v.media_height);
            *grid_map.entry(key).or_insert_with(|| {
                let id = grids.len() as u32;
                grids.push(UniqueMediaGrid {
                    phase_base: v
                        .col
                        .wrapping_mul(0x179)
                        .wrapping_add(v.row.wrapping_mul(0xd3)),
                    col_512: v.col * 512,
                    row_512: v.row * 512,
                    media_height: i32::from(v.media_height),
                });
                id
            })
        };

        let mut direct = Vec::with_capacity(media_vertices.len());
        for v in media_vertices {
            if v.index == u32::MAX {
                continue;
            }
            let g = intern_grid(v);
            direct.push((v.index, g));
        }

        let mut mid_map: std::collections::HashMap<(MidCornerKey, MidCornerKey), u32> =
            std::collections::HashMap::new();
        let mut mids = Vec::new();
        let mut mid_entries = Vec::with_capacity(media_mids.len());
        for m in media_mids {
            if m.index == u32::MAX {
                continue;
            }
            let mut resolve = |c: Result<MediaVertex, [f32; 3]>| match c {
                Ok(v) => {
                    let g = intern_grid(&v);
                    (MidCornerKey::Grid(g), MidCornerRef::Grid(g))
                }
                Err(p) => (
                    MidCornerKey::Fixed([p[0].to_bits(), p[1].to_bits(), p[2].to_bits()]),
                    MidCornerRef::Fixed(p),
                ),
            };
            let (ka, ra) = resolve(m.corners[0]);
            let (kb, rb) = resolve(m.corners[1]);
            let (key, mid) = if ka <= kb {
                ((ka, kb), UniqueMediaMid { a: ra, b: rb })
            } else {
                ((kb, ka), UniqueMediaMid { a: rb, b: ra })
            };
            let mid_id = *mid_map.entry(key).or_insert_with(|| {
                let id = mids.len() as u32;
                mids.push(mid);
                id
            });
            mid_entries.push((m.index, mid_id));
        }

        let n_grids = grids.len() as u32;
        let mut scatters = Vec::with_capacity(direct.len() + mid_entries.len());
        for (dst, g) in direct {
            scatters.push(MediaScatter { dst, src: g });
        }
        for (dst, mid_id) in mid_entries {
            scatters.push(MediaScatter {
                dst,
                src: n_grids + mid_id,
            });
        }
        scatters.sort_unstable_by_key(|s| s.dst);

        let mut occluder_triangles: Vec<u32> = media_occluder_triangles
            .iter()
            .copied()
            .filter(|&t| {
                occluder_depth
                    .get(t as usize)
                    .is_some_and(|d| !d.0.is_empty())
            })
            .collect();
        occluder_triangles.sort_unstable();
        occluder_triangles.dedup();

        let positions = vec![[0.0; 3]; grids.len() + mids.len()];
        Self {
            grids,
            mids,
            scatters,
            occluder_triangles,
            positions,
            positions_valid: false,
            gpu: None,
        }
    }

    fn init_gpu(
        &mut self,
        device: &wgpu::Device,
        vertex_buffer: &wgpu::Buffer,
        pipeline: &MediaScatterPipeline,
    ) {
        if self.scatters.len() < GPU_SCATTER_MIN_ENTRIES || self.positions.is_empty() {
            return;
        }
        let limits = device.limits();
        let max_binding = limits.max_storage_buffer_binding_size;
        let max_buffer = limits.max_buffer_size;
        let pos_bytes = (self.positions.len() * core::mem::size_of::<[f32; 3]>()) as u64;
        let scat_bytes = (self.scatters.len() * core::mem::size_of::<MediaScatter>()) as u64;
        let workgroups = (self.scatters.len() as u32).div_ceil(GPU_SCATTER_WORKGROUP_SIZE);
        if pos_bytes > max_binding
            || scat_bytes > max_binding
            || vertex_buffer.size() > max_binding
            || pos_bytes > max_buffer
            || scat_bytes > max_buffer
            || vertex_buffer.size() > max_buffer
            || workgroups > limits.max_compute_workgroups_per_dimension
        {
            return;
        }
        let positions_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Terrain Media Positions Buffer"),
            size: pos_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scatters_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Terrain Media Scatters Buffer"),
            contents: bytemuck::cast_slice(&self.scatters),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Terrain Media Scatter Bind Group"),
            layout: &pipeline.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: positions_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scatters_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: vertex_buffer.as_entire_binding(),
                },
            ],
        });
        self.gpu = Some(MediaScatterGpu {
            positions_buffer,
            _scatters_buffer: scatters_buffer,
            bind_group,
            workgroups,
        });
    }

    fn compute_positions(
        &mut self,
        media: Option<MediaSurface>,
        cell_size: f32,
        half_w: f32,
        half_d: f32,
        local_time: i32,
        sine: &[i16; 1024],
    ) -> bool {
        let n_grids = self.grids.len();
        let (grid_pos, mid_pos) = self.positions.split_at_mut(n_grids);
        let wobble = media.map(|m| m.wobble).unwrap_or_default();
        let [ax, ay, az] = wobble.amplitude.map(i32::from);
        let [fx, fy, fz] = wobble.frequency.map(i32::from);
        let first = !self.positions_valid;
        if (ax | ay | az) == 0 {
            if !first {
                return false;
            }
            for (g, out) in self.grids.iter().zip(grid_pos.iter_mut()) {
                let wx = g.col_512 as f32 / 512.0;
                let wy = g.row_512 as f32 / 512.0;
                *out = [
                    half_w - wx * cell_size,
                    g.media_height as f32 / 512.0,
                    wy * cell_size - half_d,
                ];
            }
        } else {
            let mut any_changed = first;
            for (g, out) in self.grids.iter().zip(grid_pos.iter_mut()) {
                let t = local_time.wrapping_add(g.phase_base);
                let dx = if ax != 0 {
                    let idx =
                        ((t.wrapping_mul(fx).wrapping_add(0x20) as u32 & 0xffff) >> 6) as usize;
                    (ax * i32::from(sine[idx])) >> 14
                } else {
                    0
                };
                let dy = if ay != 0 {
                    let idx =
                        ((t.wrapping_mul(fy).wrapping_add(0x20) as u32 & 0xffff) >> 6) as usize;
                    (ay * i32::from(sine[idx])) >> 14
                } else {
                    0
                };
                let dz = if az != 0 {
                    let idx =
                        ((t.wrapping_mul(fz).wrapping_add(0x20) as u32 & 0xffff) >> 6) as usize;
                    (az * i32::from(sine[idx])) >> 14
                } else {
                    0
                };
                let wx = (g.col_512 + dx) as f32 / 512.0;
                let wy = (g.row_512 + dy) as f32 / 512.0;
                let next = [
                    half_w - wx * cell_size,
                    (g.media_height + dz) as f32 / 512.0,
                    wy * cell_size - half_d,
                ];
                if next != *out {
                    *out = next;
                    any_changed = true;
                }
            }
            if !any_changed {
                return false;
            }
        }
        for (m, out) in self.mids.iter().zip(mid_pos.iter_mut()) {
            let a = match m.a {
                MidCornerRef::Grid(g) => grid_pos[g as usize],
                MidCornerRef::Fixed(p) => p,
            };
            let b = match m.b {
                MidCornerRef::Grid(g) => grid_pos[g as usize],
                MidCornerRef::Fixed(p) => p,
            };
            *out = [
                (a[0] + b[0]) * 0.5,
                (a[1] + b[1]) * 0.5,
                (a[2] + b[2]) * 0.5,
            ];
        }
        self.positions_valid = true;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaVertex {
    pub index: u32,
    pub col: i32,
    pub row: i32,
    pub media_height: i16,
}

impl TerrainMesh {
    pub fn from_raw(
        device: &wgpu::Device,
        label: &str,
        vertices: &[TerrainVertex],
        indices: &[u32],
    ) -> Self {
        Self::from_raw_with_occluders(device, label, vertices, indices, indices)
    }

    pub fn from_raw_with_occluders(
        device: &wgpu::Device,
        label: &str,
        vertices: &[TerrainVertex],
        indices: &[u32],
        occluder_indices: &[u32],
    ) -> Self {
        let depth = occluder_indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| OccluderDepth::corners(*t))
            .collect();
        let mut terrain = Self::from_raw_with_occluder_depth(
            device,
            label,
            vertices,
            indices,
            occluder_indices,
            depth,
        );
        terrain.init_shadow_chunks(device, indices, indices.len());
        terrain
    }

    fn from_raw_with_occluder_depth(
        device: &wgpu::Device,
        label: &str,
        vertices: &[TerrainVertex],
        indices: &[u32],
        occluder_indices: &[u32],
        occluder_depth: Vec<OccluderDepth>,
    ) -> Self {
        let vertex_bytes = std::mem::size_of_val(vertices) as u64;
        let vertex_buffer_is_storage = supports_compute_scatter(device)
            && vertex_bytes <= device.limits().max_storage_buffer_binding_size;
        let mut vertex_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        if vertex_buffer_is_storage {
            vertex_usage |= wgpu::BufferUsages::STORAGE;
        }
        #[cfg(test)]
        {
            vertex_usage |= wgpu::BufferUsages::COPY_SRC;
        }
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} Vertex Buffer", label)),
            contents: bytemuck::cast_slice(vertices),
            usage: vertex_usage,
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} Index Buffer", label)),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });

        let mut occluders =
            vec![<OccluderVertex as bytemuck::Zeroable>::zeroed(); occluder_indices.len() / 3 * 3];
        let all: Vec<u32> = (0..occluder_depth.len() as u32).collect();
        move_occluder_triangles(
            vertices,
            occluder_indices,
            &occluder_depth,
            &all,
            &mut occluders,
        );
        let occluder_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} Occluder Buffer", label)),
            contents: bytemuck::cast_slice(if occluders.is_empty() {
                &EMPTY_OCCLUDER
            } else {
                &occluders[..]
            }),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        Self {
            occluder_rule: OccluderRule::Myth2,
            vertex_buffer,
            index_buffer,
            num_indices: indices.len() as u32,
            shadow_index_buffer: None,
            shadow_chunks: Vec::new(),
            num_media_indices: 0,
            occluder_buffer,
            num_occluder_vertices: occluders.len() as u32,
            vertices: vertices.to_vec(),
            occluders,
            occluder_indices: occluder_indices.to_vec(),
            occluder_depth,
            media: None,
            media_vertices: Vec::new(),
            media_occluder_triangles: Vec::new(),
            media_vertex_runs: Vec::new(),
            media_occluder_runs: Vec::new(),
            media_moved_occluders: Vec::new(),
            media_dirty_vertex_runs: Vec::new(),
            media_dirty_occluder_runs: Vec::new(),
            media_staging: None,
            media_schedule: None,
            pending_retire_media_scatter: Vec::new(),
            retired_media_scatter: Vec::new(),
            media_scatter_pipeline: None,
            vertex_buffer_is_storage,
            cell_size: 1.0,
            half_w: 0.0,
            half_d: 0.0,
            detail_buffer: None,
            media_mids: Vec::new(),
            ripple_cells: None,
            slots: None,
            detail_vertices: Vec::new(),
            vertex_sources: None,
            cpu_drawn_indices: None,
            grid_positions: None,
            grid_dependents: None,
            moved_entries_scratch: Vec::new(),
            media_time: None,
        }
    }

    pub fn shadow_index_buffer(&self) -> &wgpu::Buffer {
        self.shadow_index_buffer
            .as_ref()
            .unwrap_or(&self.index_buffer)
    }

    pub fn shadow_chunks(&self) -> &[TerrainSpatialChunk] {
        &self.shadow_chunks
    }

    pub fn height_range_in_xz(
        &self,
        min_x: f32,
        max_x: f32,
        min_z: f32,
        max_z: f32,
    ) -> Option<(f32, f32)> {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for chunk in &self.shadow_chunks {
            if chunk.index_count > 0 && chunk.intersects_xz_box(min_x, max_x, min_z, max_z) {
                lo = lo.min(chunk.min_y);
                hi = hi.max(chunk.max_y);
            }
        }
        (lo.is_finite() && hi.is_finite() && lo <= hi).then_some((lo, hi))
    }

    pub(crate) fn expand_shadow_chunks_for_vertices(&mut self, vertex_indices: &[u32]) {
        if self.shadow_chunks.is_empty() || vertex_indices.is_empty() {
            return;
        }
        for &vi in vertex_indices {
            let Some(v) = self.vertices.get(vi as usize) else {
                continue;
            };
            let [x, y, z] = v.position;
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                continue;
            }
            let lo = y - 1.0;
            let hi = y + 1.0;
            for chunk in &mut self.shadow_chunks {
                if x >= chunk.min_x && x <= chunk.max_x && z >= chunk.min_z && z <= chunk.max_z {
                    chunk.min_y = chunk.min_y.min(lo);
                    chunk.max_y = chunk.max_y.max(hi);
                }
            }
        }
    }

    fn shadow_chunk_size(&self) -> f32 {
        TERRAIN_SHADOW_CHUNK_CELLS * self.cell_size.max(1.0)
    }

    fn shadow_wobble_pad_xz(&self) -> [f32; 2] {
        let Some(media) = self.media else {
            return [0.0, 0.0];
        };
        let [ax, ay, _] = media.wobble.amplitude;
        let scale = self.cell_size.max(1.0) / 512.0;
        [
            f32::from(ax.unsigned_abs()) * scale,
            f32::from(ay.unsigned_abs()) * scale,
        ]
    }

    fn init_shadow_chunks(
        &mut self,
        device: &wgpu::Device,
        indices: &[u32],
        padded_capacity: usize,
    ) {
        let (mut chunked, chunks) = partition_terrain_spatial_chunks(
            &self.vertices,
            indices,
            self.shadow_chunk_size(),
            self.shadow_wobble_pad_xz(),
        );
        if chunks.len() <= 1 && padded_capacity <= indices.len() {
            self.shadow_index_buffer = None;
            self.shadow_chunks = chunks;
            return;
        }
        let cap = padded_capacity.max(chunked.len());
        if cap > chunked.len() {
            chunked.resize(cap, 0);
        }
        self.shadow_index_buffer = Some(device.create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("Terrain Shadow Index Buffer"),
                contents: bytemuck::cast_slice(&chunked),
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            },
        ));
        self.shadow_chunks = chunks;
    }

    pub(crate) fn rebuild_shadow_chunks(
        &mut self,
        device: Option<&wgpu::Device>,
        queue: &wgpu::Queue,
    ) {
        let Some(slots) = self.slots.as_ref() else {
            return;
        };
        let (chunked, chunks) = partition_terrain_spatial_chunks(
            &self.vertices,
            &slots.indices,
            self.shadow_chunk_size(),
            self.shadow_wobble_pad_xz(),
        );
        let bytes = (chunked.len() * core::mem::size_of::<u32>()) as u64;
        let needs_alloc = self
            .shadow_index_buffer
            .as_ref()
            .is_none_or(|b| bytes > b.size());
        if needs_alloc {
            let Some(dev) = device else {
                self.shadow_index_buffer = None;
                self.shadow_chunks.clear();
                return;
            };
            self.shadow_index_buffer = Some(dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain Shadow Index Buffer"),
                size: (ripple::index_capacity(chunked.len()) * core::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if !chunked.is_empty()
            && let Some(buf) = self.shadow_index_buffer.as_ref()
        {
            queue.write_buffer(buf, 0, bytemuck::cast_slice(&chunked));
        }
        self.shadow_chunks = chunks;
    }

    fn init_detail_grid_tracking(
        &mut self,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        mesh_flags: u32,
        live_entries: usize,
    ) {
        let Some(sources) = self.vertex_sources.as_ref() else {
            return;
        };
        let grid = grid_vertices(mesh, cell_size, mesh_flags);
        let positions: Vec<[f32; 3]> = grid.iter().map(|v| v.position).collect();
        let mut dependents: Vec<Vec<u32>> = vec![Vec::new(); positions.len()];
        for (e, &source) in sources.iter().take(live_entries).enumerate() {
            let e = e as u32;
            match source {
                VertexSource::Grid(g) => {
                    if let Some(list) = dependents.get_mut(g as usize) {
                        list.push(e);
                    }
                }
                VertexSource::Mean(a, b) => {
                    if let Some(list) = dependents.get_mut(a as usize) {
                        list.push(e);
                    }
                    if b != a
                        && let Some(list) = dependents.get_mut(b as usize)
                    {
                        list.push(e);
                    }
                }
            }
        }
        self.grid_positions = Some(positions);
        self.grid_dependents = Some(dependents);
    }

    fn move_detail_vertices_inner(
        &mut self,
        queue: &wgpu::Queue,
        moved: &[(u32, [f32; 3])],
        expand_shadows: bool,
    ) {
        self.moved_entries_scratch.clear();
        let (Some(sources), Some(grid_pos), Some(dependents)) = (
            self.vertex_sources.as_ref(),
            self.grid_positions.as_mut(),
            self.grid_dependents.as_ref(),
        ) else {
            return;
        };
        for &(g, p) in moved {
            let Some(slot) = grid_pos.get_mut(g as usize) else {
                continue;
            };
            *slot = p;
            if let Some(deps) = dependents.get(g as usize) {
                self.moved_entries_scratch.extend_from_slice(deps);
            }
        }
        if self.moved_entries_scratch.is_empty() {
            return;
        }
        self.moved_entries_scratch.sort_unstable();
        self.moved_entries_scratch.dedup();

        let mut run: Option<(u32, u32)> = None;
        let write =
            |vertex_buffer: &wgpu::Buffer, vertices: &[TerrainVertex], (a, b): (u32, u32)| {
                queue.write_buffer(
                    vertex_buffer,
                    u64::from(a) * std::mem::size_of::<TerrainVertex>() as u64,
                    bytemuck::cast_slice(&vertices[a as usize..b as usize]),
                );
            };
        for &e in &self.moved_entries_scratch {
            let new_pos = match sources.get(e as usize).copied() {
                Some(VertexSource::Grid(g)) => {
                    let Some(&pos) = grid_pos.get(g as usize) else {
                        continue;
                    };
                    pos
                }
                Some(VertexSource::Mean(a, b)) => {
                    let (Some(&pa), Some(&pb)) =
                        (grid_pos.get(a as usize), grid_pos.get(b as usize))
                    else {
                        continue;
                    };
                    [
                        (pa[0] + pb[0]) * 0.5,
                        (pa[1] + pb[1]) * 0.5,
                        (pa[2] + pb[2]) * 0.5,
                    ]
                }
                None => continue,
            };
            let Some(v) = self.vertices.get_mut(e as usize) else {
                continue;
            };
            if expand_shadows {
                let old = v.position;
                v.position = new_pos;
                expand_shadow_chunk_for_move(&mut self.shadow_chunks, old, new_pos);
            } else {
                v.position = new_pos;
            }
            run = match run {
                Some((a, b)) if e - b <= MEDIA_WRITE_GAP => Some((a, e + 1)),
                Some(r) => {
                    write(&self.vertex_buffer, &self.vertices, r);
                    Some((e, e + 1))
                }
                None => Some((e, e + 1)),
            };
        }
        if let Some(r) = run {
            write(&self.vertex_buffer, &self.vertices, r);
        }
    }

    pub fn move_vertices(&mut self, queue: &wgpu::Queue, moved: &[(u32, [f32; 3])]) {
        if self.vertex_sources.is_some() {
            self.move_detail_vertices_inner(queue, moved, false);
            return;
        }
        let mut run: Option<(u32, u32)> = None;
        let write = |vertices: &[TerrainVertex], (a, b): (u32, u32)| {
            queue.write_buffer(
                &self.vertex_buffer,
                u64::from(a) * std::mem::size_of::<TerrainVertex>() as u64,
                bytemuck::cast_slice(&vertices[a as usize..b as usize]),
            );
        };
        for &(i, p) in moved {
            let Some(v) = self.vertices.get_mut(i as usize) else {
                continue;
            };
            v.position = p;
            run = match run {
                Some((a, b)) if b == i => Some((a, i + 1)),
                Some(r) => {
                    write(&self.vertices, r);
                    Some((i, i + 1))
                }
                None => Some((i, i + 1)),
            };
        }
        if let Some(r) = run {
            write(&self.vertices, r);
        }
    }

    pub fn move_ground_vertices(&mut self, queue: &wgpu::Queue, moved: &[(u32, [f32; 3])]) {
        if moved.is_empty() {
            return;
        }
        if self.vertex_sources.is_some() {
            self.move_detail_vertices_inner(queue, moved, true);
        } else {
            if !self.shadow_chunks.is_empty() {
                for &(i, p) in moved {
                    let Some(old) = self.vertices.get(i as usize).map(|v| v.position) else {
                        continue;
                    };
                    expand_shadow_chunk_for_move(&mut self.shadow_chunks, old, p);
                }
            }
            self.move_vertices(queue, moved);
            self.moved_entries_scratch.clear();
            self.moved_entries_scratch
                .extend(moved.iter().map(|&(i, _)| i));
            self.moved_entries_scratch.sort_unstable();
            self.moved_entries_scratch.dedup();
        }
        if self.moved_entries_scratch.is_empty() {
            return;
        }
        let live_occ = (self.num_occluder_vertices / 3) as usize;
        let changed = &self.moved_entries_scratch;
        let triangles: Vec<u32> = self
            .occluder_indices
            .as_chunks::<3>()
            .0
            .iter()
            .take(live_occ)
            .enumerate()
            .filter(|&(k, t)| {
                self.occluder_depth
                    .get(k)
                    .is_none_or(|d| !d.0.is_empty())
                    && (t.iter().any(|i| changed.binary_search(i).is_ok())
                        || self.occluder_depth.get(k).is_some_and(|d| {
                            d.0.iter().any(
                                |p| matches!(p, DepthPoint::Vertex(i) if changed.binary_search(i).is_ok()),
                            )
                        }))
            })
            .map(|(k, _)| k as u32)
            .collect();
        move_occluder_triangles(
            &self.vertices,
            &self.occluder_indices,
            &self.occluder_depth,
            &triangles,
            &mut self.occluders,
        );
        let mut k = 0;
        while k < triangles.len() {
            let start = triangles[k];
            let mut end = start + 1;
            k += 1;
            while k < triangles.len() && triangles[k] == end {
                end += 1;
                k += 1;
            }
            queue.write_buffer(
                &self.occluder_buffer,
                u64::from(start) * 3 * std::mem::size_of::<OccluderVertex>() as u64,
                bytemuck::cast_slice(&self.occluders[start as usize * 3..end as usize * 3]),
            );
        }
    }

    pub fn media_vertices(&self) -> &[MediaVertex] {
        &self.media_vertices
    }

    pub fn media_run_counts(&self) -> (usize, usize) {
        (self.media_vertex_runs.len(), self.media_occluder_runs.len())
    }

    pub fn is_plain_grid(&self) -> bool {
        self.vertex_sources.is_none() && self.detail_buffer.is_none()
    }

    pub(crate) fn drawn_indices(&self) -> Option<&[u32]> {
        self.slots
            .as_ref()
            .map(|s| &s.indices[..(self.num_indices as usize).min(s.indices.len())])
            .or_else(|| {
                self.cpu_drawn_indices
                    .as_ref()
                    .map(|idx| &idx[..(self.num_indices as usize).min(idx.len())])
            })
    }

    pub fn lowered_vertices(&self, mesh: &mandrake_tag::MeshTag) -> Vec<TerrainVertex> {
        let vw = usize::from(mesh.cell_width) + 1;
        let vh = usize::from(mesh.cell_height) + 1;
        let grid = |g: u32| -> Option<[f32; 3]> {
            let g = g as usize;
            if g >= vw * vh {
                return None;
            }
            let (c, r) = (g % vw, g / vw);
            let cell = mesh
                .cell_at(c.min(vw - 2), r.min(vh - 2))
                .copied()
                .unwrap_or_default();
            Some([
                self.half_w - c as f32 * self.cell_size,
                f32::from(cell.physical_height) / 512.0,
                r as f32 * self.cell_size - self.half_d,
            ])
        };
        self.vertices
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let source = match &self.vertex_sources {
                    Some(sources) => sources.get(i).copied(),
                    None => Some(VertexSource::Grid(i as u32)),
                };
                let position = match source {
                    Some(VertexSource::Grid(g)) => grid(g),
                    Some(VertexSource::Mean(a, b)) => grid(a)
                        .zip(grid(b))
                        .map(|(a, b)| [0, 1, 2].map(|k| (a[k] + b[k]) * 0.5)),
                    None => None,
                };
                TerrainVertex {
                    position: position.unwrap_or(v.position),
                    ..*v
                }
            })
            .collect()
    }

    pub fn media_vertex_position(
        &self,
        v: &MediaVertex,
        local_time: i32,
        sine: &[i16; 1024],
    ) -> [f32; 3] {
        media_vertex_render_position(
            v,
            self.media,
            self.cell_size,
            self.half_w,
            self.half_d,
            local_time,
            sine,
        )
    }

    pub(crate) fn invalidate_media_schedule(&mut self) {
        if let Some(mut schedule) = self.media_schedule.take()
            && let Some(gpu) = schedule.gpu.take()
        {
            self.pending_retire_media_scatter.push(gpu);
        }
    }

    pub fn update_media(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        local_time: i32,
        sine: &[i16; 1024],
    ) {
        const {
            assert!(core::mem::size_of::<TerrainVertex>() == 24);
            assert!(core::mem::offset_of!(TerrainVertex, position) == 0);
            assert!(
                core::mem::size_of::<TerrainVertex>()
                    .is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize)
            );
            assert!(
                core::mem::size_of::<OccluderVertex>()
                    .is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize)
            );
        }
        if self.media_time == Some(local_time) {
            return;
        }
        self.media_time = Some(local_time);
        // Retire GPU scatter buffers that were invalidated on an earlier tick
        // (guaranteed post-submit, avoiding Firefox WebGPU invalid-buffer errors).
        self.retired_media_scatter.clear();
        std::mem::swap(
            &mut self.retired_media_scatter,
            &mut self.pending_retire_media_scatter,
        );
        if self.media_vertices.is_empty() && self.media_mids.is_empty() {
            return;
        }
        let mut schedule = self.media_schedule.take().unwrap_or_else(|| {
            let mut s = MediaSchedule::build(
                &self.media_vertices,
                &self.media_mids,
                &self.media_occluder_triangles,
                &self.occluder_depth,
            );
            if self.vertex_buffer_is_storage && s.scatters.len() >= GPU_SCATTER_MIN_ENTRIES {
                let pipeline = self
                    .media_scatter_pipeline
                    .get_or_insert_with(|| MediaScatterPipeline::new(device));
                s.init_gpu(device, &self.vertex_buffer, pipeline);
            }
            s
        });
        if schedule.scatters.is_empty() {
            self.media_schedule = Some(schedule);
            return;
        }

        let was_valid = schedule.positions_valid;
        if !schedule.compute_positions(
            self.media,
            self.cell_size,
            self.half_w,
            self.half_d,
            local_time,
            sine,
        ) {
            self.media_schedule = Some(schedule);
            return;
        }

        if let (Some(gpu), Some(pipeline)) = (&schedule.gpu, &self.media_scatter_pipeline) {
            let positions = schedule.positions.as_slice();
            let vertices = self.vertices.as_mut_slice();
            let static_media = self.media.is_none_or(|m| m.wobble.amplitude == [0, 0, 0]);
            let mut any_vertex_changed = !static_media || was_valid;
            if static_media && !was_valid {
                for &s in &schedule.scatters {
                    let pos = positions[s.src as usize];
                    let dst = &mut vertices[s.dst as usize].position;
                    if *dst != pos {
                        *dst = pos;
                        any_vertex_changed = true;
                    }
                }
            } else {
                for &s in &schedule.scatters {
                    vertices[s.dst as usize].position = positions[s.src as usize];
                }
            }

            if !any_vertex_changed {
                self.media_schedule = Some(schedule);
                return;
            }

            queue.write_buffer(&gpu.positions_buffer, 0, bytemuck::cast_slice(positions));
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("Terrain Media Scatter Pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&pipeline.pipeline);
                pass.set_bind_group(0, &gpu.bind_group, &[]);
                pass.dispatch_workgroups(gpu.workgroups, 1, 1);
            }

            self.media_dirty_vertex_runs.clear();
            self.update_media_occluders(&schedule.occluder_triangles);
            self.media_schedule = Some(schedule);
            self.upload_dirty_media_runs(device, queue, encoder);
            return;
        }

        self.media_dirty_vertex_runs.clear();
        let mut cur_run: Option<Range<u32>> = None;
        for &s in &schedule.scatters {
            let pos = schedule.positions[s.src as usize];
            let dst_pos = &mut self.vertices[s.dst as usize].position;
            if *dst_pos != pos {
                *dst_pos = pos;
                match &mut cur_run {
                    Some(run) if s.dst - run.end <= MEDIA_WRITE_GAP => run.end = s.dst + 1,
                    Some(run) => {
                        self.media_dirty_vertex_runs.push(run.clone());
                        *run = s.dst..s.dst + 1;
                    }
                    None => cur_run = Some(s.dst..s.dst + 1),
                }
            }
        }
        if let Some(run) = cur_run {
            self.media_dirty_vertex_runs.push(run);
        }

        if self.media_dirty_vertex_runs.is_empty() {
            self.media_schedule = Some(schedule);
            return;
        }

        self.update_media_occluders(&schedule.occluder_triangles);
        self.media_schedule = Some(schedule);
        self.upload_dirty_media_runs(device, queue, encoder);
    }

    fn update_media_occluders(&mut self, occluder_triangles: &[u32]) {
        self.media_dirty_occluder_runs.clear();
        if occluder_triangles.is_empty() {
            return;
        }
        self.media_moved_occluders.clear();
        move_occluder_triangles_tracked(
            &self.vertices,
            &self.occluder_indices,
            &self.occluder_depth,
            occluder_triangles,
            &mut self.occluders,
            &mut self.media_moved_occluders,
        );
        collect_sorted_runs(
            &self.media_moved_occluders,
            MEDIA_WRITE_GAP / 3,
            &mut self.media_dirty_occluder_runs,
        );
    }

    fn upload_dirty_media_runs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let vert_stride = core::mem::size_of::<TerrainVertex>() as u64;
        let occ_tri_stride = 3 * core::mem::size_of::<OccluderVertex>() as u64;
        let total_runs = self.media_dirty_vertex_runs.len() + self.media_dirty_occluder_runs.len();
        if total_runs == 0 {
            return;
        }

        let mut needed = 0u64;
        for run in &self.media_dirty_vertex_runs {
            needed += u64::from(run.end - run.start) * vert_stride;
        }
        for run in &self.media_dirty_occluder_runs {
            needed += u64::from(run.end - run.start) * occ_tri_stride;
        }
        let Some(needed_nz) = core::num::NonZeroU64::new(needed) else {
            return;
        };

        if total_runs == 1 {
            if let Some(run) = self.media_dirty_vertex_runs.first() {
                queue.write_buffer(
                    &self.vertex_buffer,
                    u64::from(run.start) * vert_stride,
                    bytemuck::cast_slice(&self.vertices[run.start as usize..run.end as usize]),
                );
            } else if let Some(run) = self.media_dirty_occluder_runs.first() {
                queue.write_buffer(
                    &self.occluder_buffer,
                    u64::from(run.start) * occ_tri_stride,
                    bytemuck::cast_slice(
                        &self.occluders[run.start as usize * 3..run.end as usize * 3],
                    ),
                );
            }
            return;
        }

        if self
            .media_staging
            .as_ref()
            .is_none_or(|buf| buf.size() < needed)
        {
            let next = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain Media Staging Buffer"),
                size: needed,
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if let Some(old) = self.media_staging.replace(next) {
                old.destroy();
            }
        }
        let staging = self.media_staging.as_ref().unwrap();
        if let Some(mut view) = queue.write_buffer_with(staging, 0, needed_nz) {
            let mut off = 0usize;
            for run in &self.media_dirty_vertex_runs {
                let bytes: &[u8] =
                    bytemuck::cast_slice(&self.vertices[run.start as usize..run.end as usize]);
                view.slice(off..off + bytes.len()).copy_from_slice(bytes);
                off += bytes.len();
            }
            for run in &self.media_dirty_occluder_runs {
                let bytes: &[u8] = bytemuck::cast_slice(
                    &self.occluders[run.start as usize * 3..run.end as usize * 3],
                );
                view.slice(off..off + bytes.len()).copy_from_slice(bytes);
                off += bytes.len();
            }
            debug_assert_eq!(off as u64, needed);
        }

        let mut src_off = 0u64;
        for run in &self.media_dirty_vertex_runs {
            let len = u64::from(run.end - run.start) * vert_stride;
            if len == 0 {
                continue;
            }
            let dst_off = u64::from(run.start) * vert_stride;
            encoder.copy_buffer_to_buffer(staging, src_off, &self.vertex_buffer, dst_off, len);
            src_off += len;
        }
        for run in &self.media_dirty_occluder_runs {
            let len = u64::from(run.end - run.start) * occ_tri_stride;
            if len == 0 {
                continue;
            }
            let dst_off = u64::from(run.start) * occ_tri_stride;
            encoder.copy_buffer_to_buffer(staging, src_off, &self.occluder_buffer, dst_off, len);
            src_off += len;
        }
        debug_assert_eq!(src_off, needed);
    }

    pub fn generate_grid<F>(
        cols: u32,
        rows: u32,
        cell_size: f32,
        height_fn: F,
    ) -> (Vec<TerrainVertex>, Vec<u32>)
    where
        F: Fn(u32, u32) -> f32,
    {
        let num_verts = ((cols + 1) * (rows + 1)) as usize;
        let mut vertices = Vec::with_capacity(num_verts);

        let half_w = (cols as f32 * cell_size) * 0.5;
        let half_d = (rows as f32 * cell_size) * 0.5;

        for r in 0..=rows {
            for c in 0..=cols {
                let x = c as f32 * cell_size - half_w;
                let z = r as f32 * cell_size - half_d;
                let y = height_fn(c, r);

                let u = c as f32 / cols as f32;
                let v = r as f32 / rows as f32;

                vertices.push(TerrainVertex {
                    position: [x, y, z],
                    uv: [u, v],
                    cell_flags: 0,
                });
            }
        }

        let num_indices = (cols * rows * 6) as usize;
        let mut indices = Vec::with_capacity(num_indices);
        let stride = cols + 1;

        for r in 0..rows {
            for c in 0..cols {
                let i0 = r * stride + c;
                let i1 = i0 + 1;
                let i2 = (r + 1) * stride + c;
                let i3 = i2 + 1;

                indices.push(i0);
                indices.push(i2);
                indices.push(i1);

                indices.push(i1);
                indices.push(i2);
                indices.push(i3);
            }
        }

        (vertices, indices)
    }

    pub fn create_grid<F>(
        device: &wgpu::Device,
        cols: u32,
        rows: u32,
        cell_size: f32,
        height_fn: F,
    ) -> Self
    where
        F: Fn(u32, u32) -> f32,
    {
        let (vertices, indices) = Self::generate_grid(cols, rows, cell_size, height_fn);
        Self::from_raw(device, "Terrain Grid", &vertices, &indices)
    }

    pub fn from_mesh_tag(
        device: &wgpu::Device,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        media: Option<MediaSurface>,
        lod: Option<&MeshLod>,
    ) -> Self {
        let mesh_flags = media.map_or(0, |m| m.mesh_flags);
        let (vertices, indices, num_media_indices, occluder_indices) =
            landscape_geometry(mesh, cell_size, mesh_flags, lod);
        let mut padded = indices.clone();
        padded.resize(ripple::index_capacity(indices.len()), 0);
        let mut occluders_padded = occluder_indices.clone();
        occluders_padded.resize(
            occluder_indices.len() + 3 * ripple::SPARE_TRIANGLES as usize,
            0,
        );
        let depth = occluders_padded
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| OccluderDepth::corners(*t))
            .collect();
        let mut terrain = Self::from_raw_with_occluder_depth(
            device,
            "Terrain Grid from MeshTag",
            &vertices,
            &padded,
            &occluders_padded,
            depth,
        );
        terrain.num_indices = indices.len() as u32;
        terrain.num_occluder_vertices = occluder_indices.len() as u32;
        let used = occluder_indices.len() / 3;
        terrain.occluder_depth[used..].fill(OccluderDepth::UNUSED);
        terrain.occluders[3 * used..].fill(bytemuck::Zeroable::zeroed());
        terrain.num_media_indices = num_media_indices;
        terrain.cell_size = cell_size;
        terrain.half_w = cols_half(mesh, cell_size).0;
        terrain.half_d = cols_half(mesh, cell_size).1;
        terrain.ripple_cells = Some(ripple::RippleCells::new(mesh, mesh_flags));
        if let Some(surface) = media {
            terrain.media = Some(surface);
            let plan = media_write_runs(
                mesh,
                surface.mesh_flags,
                vertices.len(),
                &indices,
                &occluder_indices,
                MEDIA_WRITE_GAP,
            );
            terrain.media_vertices = plan.vertices;
            terrain.media_occluder_triangles = plan.occluder_triangles;
            terrain.media_vertex_runs = plan.vertex_runs;
            terrain.media_occluder_runs = plan.occluder_runs;
        }
        terrain.init_shadow_chunks(device, &indices, padded.len());
        terrain.install_slots(lod, indices, None);
        terrain
    }
}

impl TerrainMesh {
    pub fn from_mesh_tag_detailed(
        device: &wgpu::Device,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        media: Option<MediaSurface>,
        lod: Option<&MeshLod>,
        detail: Option<&crate::detail::LandscapeDetail>,
    ) -> Self {
        let Some(detail) = detail else {
            return Self::from_mesh_tag(device, mesh, cell_size, media, lod);
        };
        let mesh_flags = media.map_or(0, |m| m.mesh_flags);
        let geometry = crate::detail::detail_landscape_geometry(
            mesh,
            cell_size,
            mesh_flags,
            lod,
            &detail.table,
        );
        let n = geometry.vertices.len() as u32;
        let indices: Vec<u32> = (0..n).collect();
        let num_media_indices = geometry.num_media_triangles * 3;
        let mut occluder_depth = detail_occluder_depth(mesh, &geometry);
        let spare = 3 * ripple::SPARE_TRIANGLES as usize;
        let mut vertices = geometry.vertices.clone();
        vertices.resize(vertices.len() + spare, bytemuck::Zeroable::zeroed());
        let mut padded = indices.clone();
        padded.resize(ripple::index_capacity(indices.len()), 0);
        let mut occluder_indices = indices[num_media_indices as usize..].to_vec();
        let num_occluders = occluder_indices.len() as u32;
        occluder_indices.resize(occluder_indices.len() + spare, 0);
        occluder_depth.resize(occluder_indices.len() / 3, OccluderDepth::UNUSED);
        let mut terrain = Self::from_raw_with_occluder_depth(
            device,
            "Terrain Grid from MeshTag (detail)",
            &vertices,
            &padded,
            &occluder_indices,
            occluder_depth,
        );
        terrain.num_indices = n;
        terrain.num_occluder_vertices = num_occluders;
        terrain.num_media_indices = num_media_indices;
        terrain.cell_size = cell_size;
        (terrain.half_w, terrain.half_d) = cols_half(mesh, cell_size);
        terrain.ripple_cells = Some(ripple::RippleCells::new(mesh, mesh_flags));
        let vw = u32::from(mesh.cell_width) + 1;
        let mut sources: Vec<VertexSource> = geometry
            .corners
            .iter()
            .map(|c| match c.averaged {
                Some([a, b]) => VertexSource::Mean(a.1 * vw + a.0, b.1 * vw + b.0),
                None => VertexSource::Grid(c.row * vw + c.col),
            })
            .collect();
        sources.resize(vertices.len(), VertexSource::Grid(0));
        terrain.vertex_sources = Some(sources);
        terrain.init_detail_grid_tracking(mesh, cell_size, mesh_flags, n as usize);
        let mut attributes = detail.vertices(&geometry);
        attributes.resize(vertices.len(), bytemuck::Zeroable::zeroed());
        terrain.detail_buffer = Some(device.create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("Terrain Detail Buffer"),
                contents: bytemuck::cast_slice(&attributes),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            },
        ));
        terrain.detail_vertices = attributes;
        if let Some(surface) = media {
            terrain.media = Some(surface);
            let plan = detail_media_plan(mesh, surface.mesh_flags, &geometry, &terrain);
            terrain.media_vertices = plan.0.vertices;
            terrain.media_occluder_triangles = plan.0.occluder_triangles;
            terrain.media_vertex_runs = plan.0.vertex_runs;
            terrain.media_occluder_runs = plan.0.occluder_runs;
            terrain.media_mids = plan.1;
        }
        terrain.init_shadow_chunks(device, &indices, padded.len());
        let state = ripple::DetailState {
            table: detail.table.clone(),
            entry_layers: detail.entry_layers.clone(),
        };
        terrain.install_slots(lod, indices, Some(state));
        terrain
    }

    pub fn from_tfl_detailed(
        device: &wgpu::Device,
        mesh: &mandrake_tag::MeshTag,
        cell_size: f32,
        detail: &crate::detail::LandscapeDetail,
        cell_filter: impl Fn(u32, u32) -> (bool, bool),
    ) -> Self {
        let geometry = crate::detail::detail_landscape_geometry_filtered(
            mesh,
            cell_size,
            0,
            &detail.table,
            cell_filter,
        );
        let n = geometry.vertices.len() as u32;
        let indices: Vec<u32> = (0..n).collect();
        let num_media_indices = geometry.num_media_triangles * 3;
        let occluder_indices = indices[num_media_indices as usize..].to_vec();
        let occluder_depth = detail_occluder_depth(mesh, &geometry);
        let mut terrain = Self::from_raw_with_occluder_depth(
            device,
            "TFL Landscape (detail)",
            &geometry.vertices,
            &indices,
            &occluder_indices,
            occluder_depth,
        );
        terrain.num_indices = n;
        terrain.num_occluder_vertices = occluder_indices.len() as u32;
        terrain.num_media_indices = num_media_indices;
        terrain.cell_size = cell_size;
        (terrain.half_w, terrain.half_d) = cols_half(mesh, cell_size);
        let vw = u32::from(mesh.cell_width) + 1;
        let sources: Vec<VertexSource> = geometry
            .corners
            .iter()
            .map(|c| match c.averaged {
                Some([a, b]) => VertexSource::Mean(a.1 * vw + a.0, b.1 * vw + b.0),
                None => VertexSource::Grid(c.row * vw + c.col),
            })
            .collect();
        terrain.vertex_sources = Some(sources);
        terrain.init_detail_grid_tracking(mesh, cell_size, 0, n as usize);
        terrain.cpu_drawn_indices = Some(indices.clone());
        let attributes = detail.vertices(&geometry);
        let empty_detail = [<crate::detail::DetailVertex as bytemuck::Zeroable>::zeroed(); 1];
        terrain.detail_buffer = Some(device.create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("TFL Terrain Detail Buffer"),
                contents: bytemuck::cast_slice(if attributes.is_empty() {
                    &empty_detail
                } else {
                    &attributes[..]
                }),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            },
        ));
        terrain.detail_vertices = attributes;
        terrain.init_shadow_chunks(device, &indices, indices.len());
        terrain
    }
}

fn expand_shadow_chunk_for_move(
    shadow_chunks: &mut [TerrainSpatialChunk],
    old: [f32; 3],
    p: [f32; 3],
) {
    if shadow_chunks.is_empty() || !p.iter().all(|v| v.is_finite()) {
        return;
    }
    let lo = p[1] - 1.0;
    let hi = p[1] + 1.0;
    for chunk in shadow_chunks {
        let hit_old = old[0] >= chunk.min_x
            && old[0] <= chunk.max_x
            && old[2] >= chunk.min_z
            && old[2] <= chunk.max_z;
        let hit_new = p[0] >= chunk.min_x
            && p[0] <= chunk.max_x
            && p[2] >= chunk.min_z
            && p[2] <= chunk.max_z;
        if hit_old || hit_new {
            chunk.min_y = chunk.min_y.min(lo);
            chunk.max_y = chunk.max_y.max(hi);
            if hit_old {
                chunk.min_x = chunk.min_x.min(p[0]);
                chunk.max_x = chunk.max_x.max(p[0]);
                chunk.min_z = chunk.min_z.min(p[2]);
                chunk.max_z = chunk.max_z.max(p[2]);
            }
        }
    }
}

fn detail_occluder_depth(
    mesh: &mandrake_tag::MeshTag,
    geometry: &crate::detail::DetailGeometry,
) -> Vec<OccluderDepth> {
    let vw = u32::from(mesh.cell_width) + 1;
    let mut at_grid: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for (i, c) in geometry.corners.iter().enumerate() {
        at_grid.entry(c.row * vw + c.col).or_insert(i as u32);
    }
    geometry.depth[geometry.num_media_triangles as usize..]
        .iter()
        .map(|points| {
            OccluderDepth(
                points
                    .iter()
                    .map(|p| match at_grid.get(&p.grid) {
                        Some(&i) if geometry.vertices[i as usize].position == p.position => {
                            DepthPoint::Vertex(i)
                        }
                        _ => DepthPoint::Fixed(p.position),
                    })
                    .collect(),
            )
        })
        .collect()
}

fn detail_media_plan(
    mesh: &mandrake_tag::MeshTag,
    mesh_flags: u32,
    geometry: &crate::detail::DetailGeometry,
    terrain: &TerrainMesh,
) -> (MediaWritePlan, Vec<MediaMid>) {
    let vw = u32::from(mesh.cell_width) + 1;
    let by_grid: std::collections::HashMap<u32, MediaVertex> = media_vertices(mesh, mesh_flags)
        .into_iter()
        .map(|v| (v.index, v))
        .collect();
    let media_at = |(c, r): (u32, u32)| by_grid.get(&(r * vw + c)).copied();
    let mut vertices = Vec::new();
    let mut mids = Vec::new();
    for (i, corner) in geometry.corners.iter().enumerate() {
        let index = i as u32;
        match corner.averaged {
            None => {
                if let Some(v) = media_at((corner.col, corner.row)) {
                    vertices.push(MediaVertex { index, ..v });
                }
            }
            Some(pair) => {
                let corners = pair.map(|(c, r)| {
                    media_at((c, r)).ok_or_else(|| {
                        let g = (r * vw + c) as usize;
                        grid_position(terrain, mesh, g)
                    })
                });
                if corners.iter().any(|c| c.is_ok()) {
                    mids.push(MediaMid { index, corners });
                }
            }
        }
    }
    let n = geometry.vertices.len();
    let mut is_media = vec![false; n];
    for i in vertices
        .iter()
        .map(|v| v.index)
        .chain(mids.iter().map(|m| m.index))
    {
        is_media[i as usize] = true;
    }
    let occluder_triangles: Vec<u32> = terrain
        .occluder_indices
        .as_chunks::<3>()
        .0
        .iter()
        .zip(&terrain.occluder_depth)
        .enumerate()
        .filter(|(_, (tri, depth))| {
            !depth.0.is_empty()
                && (tri.iter().any(|&i| is_media[i as usize])
                    || depth
                        .0
                        .iter()
                        .any(|p| matches!(*p, DepthPoint::Vertex(i) if is_media[i as usize])))
        })
        .map(|(t, _)| t as u32)
        .collect();
    let mut moved: Vec<u32> = (0..n as u32).filter(|&i| is_media[i as usize]).collect();
    moved.sort_unstable();
    let plan = MediaWritePlan {
        vertices,
        vertex_runs: write_runs(&moved, MEDIA_WRITE_GAP),
        occluder_runs: write_runs(&occluder_triangles, MEDIA_WRITE_GAP / 3),
        occluder_triangles,
    };
    (plan, mids)
}

fn grid_position(terrain: &TerrainMesh, mesh: &mandrake_tag::MeshTag, g: usize) -> [f32; 3] {
    let vw = usize::from(mesh.cell_width) + 1;
    let (c, r) = ((g % vw) as u32, (g / vw) as u32);
    let cx = (c as usize).min(mesh.cell_width as usize - 1);
    let cy = (r as usize).min(mesh.cell_height as usize - 1);
    let cell = mesh.cell_at(cx, cy).copied().unwrap_or_default();
    let mesh_flags = terrain.media.map_or(0, |m| m.mesh_flags);
    [
        terrain.half_w - c as f32 * terrain.cell_size,
        cell_render_height(&cell, mesh_flags),
        r as f32 * terrain.cell_size - terrain.half_d,
    ]
}

fn media_vertex_render_position(
    v: &MediaVertex,
    media: Option<MediaSurface>,
    cell_size: f32,
    half_w: f32,
    half_d: f32,
    local_time: i32,
    sine: &[i16; 1024],
) -> [f32; 3] {
    let [dx, dy, dz] = media.map_or([0; 3], |m| m.wobble.offset(v.col, v.row, local_time, sine));
    let wx = (v.col * 512 + dx) as f32 / 512.0;
    let wy = (v.row * 512 + dy) as f32 / 512.0;
    [
        half_w - wx * cell_size,
        (i32::from(v.media_height) + dz) as f32 / 512.0,
        wy * cell_size - half_d,
    ]
}

#[cfg(test)]
fn move_media_mids_tracked(
    vertices: &mut [TerrainVertex],
    mids: &[MediaMid],
    position_of: impl Fn(&MediaVertex) -> [f32; 3],
    moved_indices: &mut Vec<u32>,
) -> bool {
    let before = moved_indices.len();
    for mid in mids.iter().filter(|m| m.index != u32::MAX) {
        let [a, b] = mid
            .corners
            .map(|c| c.map_or_else(|p| p, |v| position_of(&v)));
        let p = core::array::from_fn(|i| (a[i] + b[i]) * 0.5);
        let at = &mut vertices[mid.index as usize].position;
        if *at != p {
            *at = p;
            moved_indices.push(mid.index);
        }
    }
    moved_indices.len() != before
}

#[cfg(test)]
fn move_media_mids(
    vertices: &mut [TerrainVertex],
    mids: &[MediaMid],
    position_of: impl Fn(&MediaVertex) -> [f32; 3],
) -> bool {
    let mut moved = Vec::new();
    move_media_mids_tracked(vertices, mids, position_of, &mut moved)
}

#[cfg(test)]
fn move_media_vertices_tracked(
    vertices: &mut [TerrainVertex],
    media_vertices: &[MediaVertex],
    mut position_of: impl FnMut(&MediaVertex) -> [f32; 3],
    moved_indices: &mut Vec<u32>,
) -> bool {
    let before = moved_indices.len();
    for v in media_vertices.iter().filter(|v| v.index != u32::MAX) {
        let pos = position_of(v);
        if vertices[v.index as usize].position != pos {
            vertices[v.index as usize].position = pos;
            moved_indices.push(v.index);
        }
    }
    moved_indices.len() != before
}

struct MediaWritePlan {
    vertices: Vec<MediaVertex>,
    occluder_triangles: Vec<u32>,
    vertex_runs: Vec<Range<u32>>,
    occluder_runs: Vec<Range<u32>>,
}

fn media_write_runs(
    mesh: &mandrake_tag::MeshTag,
    mesh_flags: u32,
    num_vertices: usize,
    indices: &[u32],
    occluder_indices: &[u32],
    gap: u32,
) -> MediaWritePlan {
    let mut used = vec![false; num_vertices];
    for &i in indices {
        used[i as usize] = true;
    }
    let vertices: Vec<MediaVertex> = media_vertices(mesh, mesh_flags)
        .into_iter()
        .filter(|v| used[v.index as usize])
        .collect();
    let mut is_media = vec![false; num_vertices];
    for v in &vertices {
        is_media[v.index as usize] = true;
    }
    let occluder_triangles: Vec<u32> = occluder_indices
        .as_chunks::<3>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, tri)| tri.iter().any(|&i| is_media[i as usize]))
        .map(|(t, _)| t as u32)
        .collect();
    let mut vert_indices: Vec<u32> = vertices.iter().map(|v| v.index).collect();
    vert_indices.sort_unstable();
    let vertex_runs = write_runs(&vert_indices, gap);
    let occluder_runs = write_runs(&occluder_triangles, gap / 3);
    MediaWritePlan {
        vertices,
        occluder_triangles,
        vertex_runs,
        occluder_runs,
    }
}

const EMPTY_OCCLUDER: [OccluderVertex; 1] = [OccluderVertex {
    position: [0.0; 3],
    depth: [[0.0; 3]; crate::vertex::OCCLUDER_DEPTH_POINTS],
}];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DepthPoint {
    Vertex(u32),
    Fixed([f32; 3]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct OccluderDepth(pub Vec<DepthPoint>);

impl OccluderDepth {
    pub fn corners(tri: [u32; 3]) -> Self {
        Self(tri.map(DepthPoint::Vertex).to_vec())
    }

    pub const UNUSED: Self = Self(Vec::new());
}

fn move_occluder_triangles(
    vertices: &[TerrainVertex],
    indices: &[u32],
    depth: &[OccluderDepth],
    triangles: &[u32],
    occluders: &mut [OccluderVertex],
) {
    move_occluder_triangles_inner(vertices, indices, depth, triangles, occluders, None);
}

fn move_occluder_triangles_tracked(
    vertices: &[TerrainVertex],
    indices: &[u32],
    depth: &[OccluderDepth],
    triangles: &[u32],
    occluders: &mut [OccluderVertex],
    changed: &mut Vec<u32>,
) {
    move_occluder_triangles_inner(
        vertices,
        indices,
        depth,
        triangles,
        occluders,
        Some(changed),
    );
}

fn move_occluder_triangles_inner(
    vertices: &[TerrainVertex],
    indices: &[u32],
    depth: &[OccluderDepth],
    triangles: &[u32],
    occluders: &mut [OccluderVertex],
    mut changed: Option<&mut Vec<u32>>,
) {
    let position = |i: u32| vertices.get(i as usize).map_or([0.0; 3], |v| v.position);
    let mut points = Vec::with_capacity(crate::vertex::OCCLUDER_DEPTH_POINTS);
    let zeroed: [OccluderVertex; 3] = [bytemuck::Zeroable::zeroed(); 3];
    for &t in triangles {
        let t_usize = t as usize;
        let corners = if depth[t_usize].0.is_empty() {
            zeroed
        } else {
            let tri = &indices[t_usize * 3..t_usize * 3 + 3];
            points.clear();
            points.extend(depth[t_usize].0.iter().map(|p| match *p {
                DepthPoint::Vertex(i) => position(i),
                DepthPoint::Fixed(p) => p,
            }));
            OccluderVertex::with_depth(
                [position(tri[0]), position(tri[1]), position(tri[2])],
                &points,
            )
        };
        let slot = &mut occluders[t_usize * 3..t_usize * 3 + 3];
        if bytemuck::cast_slice::<_, u8>(slot) != bytemuck::cast_slice::<_, u8>(&corners) {
            slot.copy_from_slice(&corners);
            if let Some(out) = changed.as_deref_mut() {
                out.push(t);
            }
        }
    }
}

fn collect_sorted_runs(items: &[u32], gap: u32, out: &mut Vec<Range<u32>>) {
    out.clear();
    let mut cur: Option<Range<u32>> = None;
    for &i in items {
        match &mut cur {
            Some(run) if i - run.end <= gap => run.end = i + 1,
            Some(run) => {
                out.push(run.clone());
                *run = i..i + 1;
            }
            None => cur = Some(i..i + 1),
        }
    }
    if let Some(run) = cur {
        out.push(run);
    }
}

#[cfg(test)]
fn collect_dirty_media_runs(moved: &mut Vec<u32>, gap: u32, out: &mut Vec<Range<u32>>) {
    out.clear();
    if moved.is_empty() {
        return;
    }
    if !moved.is_sorted() {
        moved.sort_unstable();
    }
    moved.dedup();
    for &i in moved.iter() {
        match out.last_mut() {
            Some(run) if i - run.end <= gap => run.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
}

const MEDIA_WRITE_GAP: u32 = 6;

fn write_runs(items: &[u32], gap: u32) -> Vec<Range<u32>> {
    let mut runs: Vec<Range<u32>> = Vec::new();
    for &i in items {
        match runs.last_mut() {
            Some(run) if i - run.end <= gap => run.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

fn cols_half(mesh: &mandrake_tag::MeshTag, cell_size: f32) -> (f32, f32) {
    (
        f32::from(mesh.cell_width) * cell_size * 0.5,
        f32::from(mesh.cell_height) * cell_size * 0.5,
    )
}

pub fn landscape_geometry(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
    lod: Option<&MeshLod>,
) -> (Vec<TerrainVertex>, Vec<u32>, u32, Vec<u32>) {
    let vertices = grid_vertices(mesh, cell_size, mesh_flags);
    let tris = landscape_triangles(mesh, lod);
    let mut indices = Vec::with_capacity(tris.len() * 3);
    let mut occluder_indices = Vec::new();
    for (tri, media) in &tris {
        if *media {
            indices.extend_from_slice(tri);
        }
    }
    let num_media_indices = indices.len() as u32;
    for (tri, media) in &tris {
        if !*media {
            indices.extend_from_slice(tri);
            occluder_indices.extend_from_slice(tri);
        }
    }
    (vertices, indices, num_media_indices, occluder_indices)
}

pub fn grid_vertices(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
) -> Vec<TerrainVertex> {
    mandrake_view::landscape_mesh::grid_points(mesh, cell_size, mesh_flags)
        .into_iter()
        .map(|p| TerrainVertex {
            position: p.position,
            uv: p.uv,
            cell_flags: u32::from(p.cell_flags),
        })
        .collect()
}

pub fn media_vertices(mesh: &mandrake_tag::MeshTag, mesh_flags: u32) -> Vec<MediaVertex> {
    let vw = u32::from(mesh.cell_width) + 1;
    let mut out = Vec::new();
    for row in 0..mesh.cell_height as usize {
        for col in 0..mesh.cell_width as usize {
            let Some(cell) = mesh.cell_at(col, row) else {
                continue;
            };
            if crate::media::is_media_vertex(cell.flags, cell.model_index, mesh_flags) {
                out.push(MediaVertex {
                    index: row as u32 * vw + col as u32,
                    col: col as i32,
                    row: row as i32,
                    media_height: cell.media_height,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn moved_occluder_triangles_equal_building_them_again() {
        let vertex = |x: f32| TerrainVertex {
            position: [x, 2.0 * x, 3.0 * x],
            uv: [0.0; 2],
            cell_flags: 0,
        };
        let mut vertices: Vec<TerrainVertex> = (0..5).map(|i| vertex(i as f32)).collect();
        let indices = [0, 1, 2, 2, 3, 4, 4, 0, 1];
        let positions = |v: &[TerrainVertex]| v.iter().map(|v| v.position).collect::<Vec<_>>();
        let mut occluders = OccluderVertex::from_triangles(&positions(&vertices), &indices);
        vertices[3] = vertex(9.0);
        let depth: Vec<OccluderDepth> = indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| OccluderDepth::corners(*t))
            .collect();
        move_occluder_triangles(&vertices, &indices, &depth, &[1], &mut occluders);
        let want = OccluderVertex::from_triangles(&positions(&vertices), &indices);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&occluders),
            bytemuck::cast_slice::<_, u8>(&want),
        );
    }

    #[test]
    fn write_runs_cover_every_item_and_join_near_neighbours() {
        let runs = |items: &[u32], gap| -> Vec<(u32, u32)> {
            write_runs(items, gap)
                .into_iter()
                .map(|r| (r.start, r.end))
                .collect()
        };
        assert!(runs(&[], 4).is_empty());
        assert_eq!(runs(&[7], 4), [(7, 8)]);
        assert_eq!(runs(&[1, 2, 7, 13], 4), [(1, 8), (13, 14)]);
        assert_eq!(runs(&[1, 2, 3], 0), [(1, 4)]);
        assert_eq!(runs(&[1, 3], 0), [(1, 2), (3, 4)]);
    }

    #[test]
    fn media_triangles_do_not_occlude() {
        assert!(!is_media_triangle(0x0000, 0));
        assert!(!is_media_triangle(0x0000, 1));
        assert!(is_media_triangle(0x0800, 0));
        assert!(!is_media_triangle(0x0800, 1));
        assert!(!is_media_triangle(0x1000, 0));
        assert!(is_media_triangle(0x1000, 1));
        assert!(is_media_triangle(0x3922, 0) && is_media_triangle(0x3922, 1));
    }

    use super::*;

    #[test]
    fn test_terrain_grid_generation() {
        let (vertices, indices) =
            TerrainMesh::generate_grid(4, 4, 2.0, |c, r| (c as f32) + (r as f32));

        assert_eq!(vertices.len(), 25);
        assert_eq!(indices.len(), 96);
    }

    #[test]
    fn test_cell_render_height_elevation_and_bank_calibration() {
        let water_cell = mandrake_tag::mesh::Myth2Cell {
            physical_height: -700,
            normal: 0,
            flags: 0x3d00,
            first_object_index: -1,
            media_height: -512,
            model_index: -1,
        };
        assert_eq!(cell_render_height(&water_cell, 0), -512.0 / 512.0);

        let bank_cell = mandrake_tag::mesh::Myth2Cell {
            physical_height: -408,
            normal: 0,
            flags: 0x2100,
            first_object_index: -1,
            media_height: -512,
            model_index: -1,
        };
        assert_eq!(cell_render_height(&bank_cell, 0), -512.0 / 512.0);

        let windmill_cell = mandrake_tag::mesh::Myth2Cell {
            physical_height: -384,
            normal: 0,
            flags: 0,
            first_object_index: -1,
            media_height: 0,
            model_index: 768,
        };
        assert_eq!(cell_render_height(&windmill_cell, 0), -384.0 / 512.0);
    }

    #[test]
    fn test_water_shoreline_triangle_calibration_synthetic() {
        let mesh = mandrake_tag::MeshTag {
            mesh_id: mandrake_common::FourCC::new(*b"test"),
            landscape_tag: mandrake_common::FourCC::new(*b"land"),
            media_tag: mandrake_common::FourCC::new(*b"wate"),
            submesh_w: 1,
            submesh_h: 1,
            cell_width: 2,
            cell_height: 2,
            total_cells: 4,
            mesh_offset: 0,
            mesh_size: 48,
            cells: vec![
                mandrake_tag::mesh::Myth2Cell {
                    physical_height: 50,
                    normal: 0,
                    flags: 0x1800,
                    first_object_index: -1,
                    media_height: 0,
                    model_index: -1,
                },
                mandrake_tag::mesh::Myth2Cell {
                    physical_height: 50,
                    normal: 0,
                    flags: 0x0800,
                    first_object_index: -1,
                    media_height: 0,
                    model_index: -1,
                },
                mandrake_tag::mesh::Myth2Cell {
                    physical_height: -50,
                    normal: 0,
                    flags: 0x1000,
                    first_object_index: -1,
                    media_height: 0,
                    model_index: -1,
                },
                mandrake_tag::mesh::Myth2Cell {
                    physical_height: 50,
                    normal: 0,
                    flags: 0x2100,
                    first_object_index: -1,
                    media_height: 0,
                    model_index: -1,
                },
            ],
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: Default::default(),
            reverb: None,
        };

        assert!(media_vertices(&mesh, 0).is_empty());
        let mut wet = mesh.clone();
        wet.cells[3].flags = 0x1d00;
        wet.cells[3].media_height = -512;
        assert_eq!(
            media_vertices(&wet, 0),
            [MediaVertex {
                index: 4,
                col: 1,
                row: 1,
                media_height: -512
            }]
        );
        wet.cells[3].model_index = 2;
        assert_eq!(media_vertices(&wet, 0).len(), 1);
        assert!(media_vertices(&wet, crate::media::MESH_FLAG_MODEL_CELLS_NOT_MEDIA).is_empty());

        let c00 = mesh.cell_at(0, 0).unwrap();
        assert!((c00.flags & 0x0800) != 0);
        assert!((c00.flags & 0x1000) != 0);

        let c10 = mesh.cell_at(1, 0).unwrap();
        assert!((c10.flags & 0x0800) != 0);
        assert!((c10.flags & 0x1000) == 0);

        let c01 = mesh.cell_at(0, 1).unwrap();
        assert!((c01.flags & 0x0800) == 0);
        assert!((c01.flags & 0x1000) != 0);

        let c11 = mesh.cell_at(1, 1).unwrap();
        assert!((c11.flags & 0x1800) == 0);
        assert_eq!(cell_render_height(c11, 0), 0.0);
        assert_eq!(cell_render_height(c00, 0), 50.0 / 512.0);
    }

    #[test]
    fn detail_block_is_always_the_fan() {
        let word = 0x00f0 | 0b1011 << LOD_MEDIA_SHIFT;
        assert_eq!(lod_block_triangles(word, 0, 0).len(), 2);
        let halves = detail_block_halves(word);
        assert_eq!(halves.len(), 8);
        let media: Vec<bool> = halves.iter().map(|h| h.media).collect();
        assert_eq!(media, [true, true, true, false, false, false, false, false]);
        assert_eq!(
            halves.iter().map(|h| (h.cell, h.slot)).collect::<Vec<_>>(),
            [
                ((1, 0), 0),
                ((0, 0), 1),
                ((1, 1), 0),
                ((1, 0), 1),
                ((0, 1), 0),
                ((1, 1), 1),
                ((0, 0), 0),
                ((0, 1), 1),
            ]
        );
        assert_eq!(halves[0].corners, [(1, 1), (2, 0), (1, 0)]);
        assert_eq!(halves[1].corners, [(1, 1), (1, 0), (0, 0)]);
        let halves = detail_block_halves(0x00e0);
        assert_eq!(halves.len(), 6);
        assert!(!halves.iter().any(|h| h.cell == (0, 0)));
    }

    #[test]
    fn media_mid_follows_its_corners() {
        let mut vertices = vec![TerrainVertex::new([0.0; 3], [0.0; 2], 0); 2];
        let water = MediaVertex {
            index: 9,
            col: 4,
            row: 2,
            media_height: -512,
        };
        let mids = [MediaMid {
            index: 1,
            corners: [Ok(water), Err([2.0, 0.0, 4.0])],
        }];
        let at = |h: f32| move |_: &MediaVertex| [0.0, h, 0.0];
        assert!(move_media_mids(&mut vertices, &mids, at(-1.0)));
        assert_eq!(vertices[1].position, [1.0, -0.5, 2.0]);
        assert!(!move_media_mids(&mut vertices, &mids, at(-1.0)));
        assert!(move_media_mids(&mut vertices, &mids, at(1.0)));
        assert_eq!(vertices[1].position, [1.0, 0.5, 2.0]);
        assert_eq!(vertices[0].position, [0.0; 3]);
    }

    #[test]
    fn detail_block_averages_unsubdivided_midpoints() {
        for (col, row, centre) in [
            (0, 0, [(2, 2), (0, 0)]),
            (2, 0, [(2, 0), (0, 2)]),
            (0, 2, [(2, 0), (0, 2)]),
            (2, 2, [(2, 2), (0, 0)]),
        ] {
            let moved = detail_block_averaged(0x00f0, col, row);
            assert_eq!(moved.len(), 5);
            assert_eq!(moved[4], ((1, 1), centre));
            let plain = lod_block_triangles(0x00f0, col, row);
            assert!(plain[0].corners.contains(&centre[0]) && plain[0].corners.contains(&centre[1]));
        }
        assert_eq!(
            detail_block_averaged(0x00f9, 0, 0),
            [((2, 1), [(2, 2), (2, 0)]), ((1, 2), [(0, 2), (2, 2)])]
        );
        assert!(detail_block_averaged(0x00ff, 0, 0).is_empty());
    }

    #[test]
    fn detail_halves_share_the_plain_triangles_depth() {
        for (col, row) in [(0, 0), (2, 0)] {
            let plain = lod_block_triangles(0x00f0, col, row);
            for h in detail_block_halves(0x00f0) {
                let g = detail_depth_group(0x00f0, col, row, h.side, h.slot) as usize;
                assert!(g < 2);
                let tri = plain[g].corners;
                let inside = |(c, r): (u32, u32)| {
                    tri.contains(&(c, r))
                        || [(0, 1), (1, 2), (2, 0)].iter().any(|&(i, j)| {
                            let (a, b) = (tri[i], tri[j]);
                            (a.0 + b.0, a.1 + b.1) == (2 * c, 2 * r)
                        })
                };
                assert!(h.corners.iter().all(|&p| inside(p)), "{col},{row} {h:?}");
            }
        }
        let groups: Vec<u32> = detail_block_halves(0x00f9)
            .iter()
            .map(|h| detail_depth_group(0x00f9, 0, 0, h.side, h.slot))
            .collect();
        assert_eq!(groups, [4, 5, 1, 1, 2, 2, 10, 11]);
    }

    #[test]
    fn coarse_block_is_two_triangles() {
        let t = lod_block_triangles(0x00f0, 0, 0);
        assert_eq!(
            t.iter().map(|t| t.corners).collect::<Vec<_>>(),
            [[(2, 2), (2, 0), (0, 0)], [(0, 0), (0, 2), (2, 2)]]
        );
        assert!(t.iter().all(|t| !t.media));
        let t = lod_block_triangles(0x01f0, 2, 0);
        assert_eq!(
            t.iter().map(|t| t.corners).collect::<Vec<_>>(),
            [[(2, 0), (0, 0), (0, 2)], [(0, 2), (2, 2), (2, 0)]]
        );
        assert!(t.iter().all(|t| t.media));
        assert_eq!(lod_block_triangles(0x00f0, 2, 2)[0].corners[0], (2, 2));
        assert_eq!(lod_block_triangles(0x00f0, 0, 2)[0].corners[0], (2, 0));
    }

    #[test]
    fn fan_block_skips_unsubdivided_midpoint() {
        let word = 0x0001 | 0x0010 | 0x0020 | 0x0080 | (1 << 9) | (1 << 12);
        let t = lod_block_triangles(word, 0, 0);
        let corners: Vec<_> = t.iter().map(|t| (t.corners, t.media)).collect();
        assert_eq!(
            corners,
            [
                ([(1, 1), (2, 0), (1, 0)], true),
                ([(1, 1), (1, 0), (0, 0)], false),
                ([(1, 1), (2, 2), (2, 0)], false),
                ([(1, 1), (0, 2), (2, 2)], true),
                ([(1, 1), (0, 0), (0, 2)], false),
            ]
        );
        let t = lod_block_triangles(0x00bf, 0, 0);
        assert_eq!(t.len(), 6);
        assert!(!t.iter().any(|t| t.corners == [(1, 1), (2, 2), (2, 1)]));
        assert!(!t.iter().any(|t| t.corners == [(1, 1), (1, 2), (2, 2)]));
        assert_eq!(lod_block_triangles(0x00ff, 0, 0).len(), 8);
    }

    #[test]
    fn dirty_media_runs_skip_unchanged_vertices_and_occluders() {
        let mut vertices: Vec<TerrainVertex> = (0..30)
            .map(|i| TerrainVertex::new([i as f32, 0.0, 0.0], [0.0; 2], 0))
            .collect();
        let media = vec![
            MediaVertex {
                index: 1,
                col: 0,
                row: 0,
                media_height: 0,
            },
            MediaVertex {
                index: 20,
                col: 1,
                row: 0,
                media_height: 0,
            },
            MediaVertex {
                index: u32::MAX,
                col: 2,
                row: 0,
                media_height: 0,
            },
        ];
        let mut moved = Vec::new();
        assert!(move_media_vertices_tracked(
            &mut vertices,
            &media,
            |v| {
                if v.index == 20 {
                    [20.0, 1.0, 0.0]
                } else {
                    [v.index as f32, 0.0, 0.0]
                }
            },
            &mut moved,
        ));
        assert_eq!(moved, vec![20]);
        let mut runs = Vec::new();
        collect_dirty_media_runs(&mut moved, MEDIA_WRITE_GAP, &mut runs);
        assert_eq!(runs, vec![20..21]);

        moved.clear();
        assert!(!move_media_vertices_tracked(
            &mut vertices,
            &media,
            |v| {
                if v.index == 20 {
                    [20.0, 1.0, 0.0]
                } else {
                    [v.index as f32, 0.0, 0.0]
                }
            },
            &mut moved,
        ));
        collect_dirty_media_runs(&mut moved, MEDIA_WRITE_GAP, &mut runs);
        assert!(runs.is_empty());

        let indices = [0, 1, 2, 19, 20, 21];
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let mut occluders = OccluderVertex::from_triangles(&positions, &indices);
        let depth: Vec<OccluderDepth> = indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| OccluderDepth::corners(*t))
            .collect();
        let mut changed_occ = Vec::new();
        move_occluder_triangles_tracked(
            &vertices,
            &indices,
            &depth,
            &[0, 1],
            &mut occluders,
            &mut changed_occ,
        );
        assert!(changed_occ.is_empty());

        vertices[20].position = [20.0, 2.5, 0.0];
        move_occluder_triangles_tracked(
            &vertices,
            &indices,
            &depth,
            &[0, 1],
            &mut occluders,
            &mut changed_occ,
        );
        assert_eq!(changed_occ, vec![1]);
    }

    fn test_block_on<F: std::future::Future>(future: F) -> F::Output {
        let mut f = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::yield_now();
        }
    }

    fn test_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter =
            test_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        test_block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .ok()
    }

    fn test_sine_table() -> [i16; 1024] {
        core::array::from_fn(|i| {
            ((i as f32 / 1024.0 * core::f32::consts::TAU).sin() * 16384.0) as i16
        })
    }

    fn synthetic_water_mesh(cols: u16, rows: u16) -> (mandrake_tag::MeshTag, MeshLod) {
        let w = usize::from(cols);
        let h = usize::from(rows);
        let mut cells = vec![mandrake_tag::mesh::Myth2Cell::default(); w * h];
        for r in 0..h {
            for c in 0..w {
                let wet = c < w - 2 && r < h - 2;
                let partial = c == w - 2 && r < h - 2;
                let shore = !wet && !partial && c < w - 1 && r < h - 1;
                cells[r * w + c] = mandrake_tag::mesh::Myth2Cell {
                    physical_height: if wet || partial { -700 } else { 128 },
                    flags: if wet {
                        0x3d00
                    } else if partial {
                        0x0d00
                    } else if shore {
                        0x2100
                    } else {
                        0
                    },
                    first_object_index: -1,
                    media_height: -512,
                    model_index: -1,
                    ..Default::default()
                };
            }
        }
        let bw = w / 2;
        let bh = h / 2;
        let mut words = Vec::with_capacity(bw * bh);
        for by in 0..bh {
            for bx in 0..bw {
                let f = |dc: usize, dr: usize| cells[(2 * by + dr) * w + (2 * bx + dc)].flags;
                let media_bits = mandrake_tag::mesh::lod_media_bits_from_cells(
                    f(0, 0),
                    f(1, 0),
                    f(1, 1),
                    f(0, 1),
                );
                let edges = if (bx + by) % 2 == 0 { 0x0000 } else { 0x000f };
                words.push(edges | 0x00f0 | media_bits);
            }
        }
        let mesh = mandrake_tag::MeshTag {
            mesh_id: mandrake_common::FourCC::new(*b"test"),
            landscape_tag: mandrake_common::FourCC::new(*b"land"),
            media_tag: mandrake_common::FourCC::new(*b"wate"),
            submesh_w: 1,
            submesh_h: 1,
            cell_width: cols,
            cell_height: rows,
            total_cells: (w * h) as u32,
            mesh_offset: 0,
            mesh_size: 0,
            cells,
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: Default::default(),
            reverb: None,
        };
        let lod = MeshLod {
            block_width: bw,
            block_height: bh,
            words,
        };
        (mesh, lod)
    }

    fn empty_landscape_detail(cols: u16, rows: u16) -> crate::detail::LandscapeDetail {
        let w = u32::from(cols);
        let h = u32::from(rows);
        crate::detail::LandscapeDetail {
            table: crate::detail::DetailLayerTable {
                width: w,
                height: h,
                entries: Vec::new(),
                cell_entries: vec![0; (w * h) as usize],
                triangle_entries: vec![0; (w * h * 2) as usize],
                words: vec![[crate::detail::DETAIL_WORD_MIXED; 2]; (w * h) as usize],
            },
            textures: Vec::new(),
            entry_layers: Vec::new(),
        }
    }

    #[test]
    fn media_scatter_shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("../shaders/media_scatter.wgsl"))
            .expect("media_scatter.wgsl should parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("media_scatter.wgsl should validate");
    }

    #[test]
    fn detail_media_schedule_matches_reference_across_ticks() {
        let (mesh, lod) = synthetic_water_mesh(8, 8);
        let detail = empty_landscape_detail(8, 8);
        let sine = test_sine_table();
        let wavy = MediaSurface {
            mesh_flags: 0,
            wobble: crate::media::MediaWobble {
                amplitude: [0x33, 0x22, 0x66],
                frequency: [0x100, 0x180, 0x200],
            },
        };
        let geometry = crate::detail::detail_landscape_geometry(
            &mesh,
            1.0,
            wavy.mesh_flags,
            Some(&lod),
            &detail.table,
        );
        let n = geometry.vertices.len();
        let num_media_indices = geometry.num_media_triangles * 3;
        let (half_w, half_d) = cols_half(&mesh, 1.0);
        let vw = u32::from(mesh.cell_width) + 1;

        let by_grid: std::collections::HashMap<u32, MediaVertex> =
            media_vertices(&mesh, wavy.mesh_flags)
                .into_iter()
                .map(|v| (v.index, v))
                .collect();
        let mut ref_media_verts = Vec::new();
        let mut ref_media_mids = Vec::new();
        for (i, corner) in geometry.corners.iter().enumerate() {
            let index = i as u32;
            match corner.averaged {
                None => {
                    if let Some(v) = by_grid.get(&(corner.row * vw + corner.col)).copied() {
                        ref_media_verts.push(MediaVertex { index, ..v });
                    }
                }
                Some(pair) => {
                    let corners = pair.map(|(c, r)| {
                        by_grid.get(&(r * vw + c)).copied().ok_or_else(|| {
                            let cx = (c as usize).min(mesh.cell_width as usize - 1);
                            let cy = (r as usize).min(mesh.cell_height as usize - 1);
                            let cell = mesh.cell_at(cx, cy).copied().unwrap_or_default();
                            [
                                half_w - c as f32,
                                cell_render_height(&cell, wavy.mesh_flags),
                                r as f32 - half_d,
                            ]
                        })
                    });
                    if corners.iter().any(|c| c.is_ok()) {
                        ref_media_mids.push(MediaMid { index, corners });
                    }
                }
            }
        }
        assert!(!ref_media_verts.is_empty());
        assert!(!ref_media_mids.is_empty());

        let occluder_indices: Vec<u32> = (num_media_indices..n as u32).collect();
        let occluder_depth = detail_occluder_depth(&mesh, &geometry);
        let mut is_media = vec![false; n];
        for i in ref_media_verts
            .iter()
            .map(|v| v.index)
            .chain(ref_media_mids.iter().map(|m| m.index))
        {
            is_media[i as usize] = true;
        }
        let media_occ_tris: Vec<u32> = occluder_indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(&occluder_depth)
            .enumerate()
            .filter(|(_, (tri, depth))| {
                !depth.0.is_empty()
                    && (tri.iter().any(|&i| is_media[i as usize])
                        || depth
                            .0
                            .iter()
                            .any(|p| matches!(*p, DepthPoint::Vertex(i) if is_media[i as usize])))
            })
            .map(|(t, _)| t as u32)
            .collect();
        assert!(!media_occ_tris.is_empty());

        let mut ref_verts = geometry.vertices.clone();
        let mut opt_verts = geometry.vertices.clone();
        let mut ref_occs =
            vec![<OccluderVertex as bytemuck::Zeroable>::zeroed(); occluder_indices.len() / 3 * 3];
        let all_occ: Vec<u32> = (0..occluder_depth.len() as u32).collect();
        move_occluder_triangles(
            &ref_verts,
            &occluder_indices,
            &occluder_depth,
            &all_occ,
            &mut ref_occs,
        );
        let mut opt_occs = ref_occs.clone();

        let mut schedule = MediaSchedule::build(
            &ref_media_verts,
            &ref_media_mids,
            &media_occ_tris,
            &occluder_depth,
        );
        assert!(schedule.grids.len() < ref_media_verts.len());
        assert!(schedule.mids.len() < ref_media_mids.len());

        for tick in [0, 1, 2, 17, 100] {
            let mut ref_moved_v = Vec::new();
            let mut ref_moved_o = Vec::new();
            let pos_fn = |v: &MediaVertex| {
                media_vertex_render_position(v, Some(wavy), 1.0, half_w, half_d, tick, &sine)
            };
            let moved_m =
                move_media_mids_tracked(&mut ref_verts, &ref_media_mids, pos_fn, &mut ref_moved_v);
            let moved_v = move_media_vertices_tracked(
                &mut ref_verts,
                &ref_media_verts,
                pos_fn,
                &mut ref_moved_v,
            );
            if moved_m || moved_v {
                move_occluder_triangles_tracked(
                    &ref_verts,
                    &occluder_indices,
                    &occluder_depth,
                    &media_occ_tris,
                    &mut ref_occs,
                    &mut ref_moved_o,
                );
            }
            let mut ref_vruns = Vec::new();
            let mut ref_oruns = Vec::new();
            collect_dirty_media_runs(&mut ref_moved_v, MEDIA_WRITE_GAP, &mut ref_vruns);
            collect_dirty_media_runs(&mut ref_moved_o, MEDIA_WRITE_GAP / 3, &mut ref_oruns);

            let changed = schedule.compute_positions(Some(wavy), 1.0, half_w, half_d, tick, &sine);
            assert!(changed);
            let mut opt_vruns = Vec::new();
            let mut cur: Option<Range<u32>> = None;
            for &s in &schedule.scatters {
                let pos = schedule.positions[s.src as usize];
                let dst = &mut opt_verts[s.dst as usize].position;
                if *dst != pos {
                    *dst = pos;
                    match &mut cur {
                        Some(run) if s.dst - run.end <= MEDIA_WRITE_GAP => run.end = s.dst + 1,
                        Some(run) => {
                            opt_vruns.push(run.clone());
                            *run = s.dst..s.dst + 1;
                        }
                        None => cur = Some(s.dst..s.dst + 1),
                    }
                }
            }
            if let Some(run) = cur {
                opt_vruns.push(run);
            }
            let mut opt_moved_o = Vec::new();
            move_occluder_triangles_tracked(
                &opt_verts,
                &occluder_indices,
                &occluder_depth,
                &schedule.occluder_triangles,
                &mut opt_occs,
                &mut opt_moved_o,
            );
            let mut opt_oruns = Vec::new();
            collect_sorted_runs(&opt_moved_o, MEDIA_WRITE_GAP / 3, &mut opt_oruns);

            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&opt_verts),
                bytemuck::cast_slice::<_, u8>(&ref_verts),
                "tick {tick}: vertex bytes differ"
            );
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&opt_occs),
                bytemuck::cast_slice::<_, u8>(&ref_occs),
                "tick {tick}: occluder bytes differ"
            );
            assert_eq!(opt_vruns, ref_vruns, "tick {tick}: vertex runs differ");
            assert_eq!(opt_oruns, ref_oruns, "tick {tick}: occluder runs differ");
        }

        let still = MediaSurface::default();
        let mut still_schedule = MediaSchedule::build(
            &ref_media_verts,
            &ref_media_mids,
            &media_occ_tris,
            &occluder_depth,
        );
        assert!(still_schedule.compute_positions(Some(still), 1.0, half_w, half_d, 0, &sine));
        assert!(!still_schedule.compute_positions(Some(still), 1.0, half_w, half_d, 1, &sine));
    }

    #[test]
    fn detail_media_plan_excludes_unused_spare_occluders() {
        let Some((device, _)) = test_gpu() else {
            return;
        };
        let (mesh, lod) = synthetic_water_mesh(6, 6);
        let detail = empty_landscape_detail(6, 6);
        let wavy = MediaSurface {
            mesh_flags: 0,
            wobble: crate::media::MediaWobble {
                amplitude: [0x20, 0x20, 0x40],
                frequency: [0x100, 0x100, 0x200],
            },
        };
        let terrain = TerrainMesh::from_mesh_tag_detailed(
            &device,
            &mesh,
            1.0,
            Some(wavy),
            Some(&lod),
            Some(&detail),
        );
        let live_occluders = terrain.num_occluder_vertices / 3;
        assert!(
            terrain
                .media_occluder_triangles
                .iter()
                .all(|&t| t < live_occluders && !terrain.occluder_depth[t as usize].0.is_empty()),
            "unused spare occluder slots must not enter media_occluder_triangles"
        );
    }

    fn readback_vertex_buffer(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &TerrainMesh,
    ) -> Vec<u8> {
        let size = mesh.vertex_buffer.size();
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Vertex Readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(&mesh.vertex_buffer, 0, &readback, 0, size);
        queue.submit(std::iter::once(encoder.finish()));
        let slice = readback.slice(..);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_cb = done.clone();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            res.expect("readback map");
            done_cb.store(true, std::sync::atomic::Ordering::Release);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(done.load(std::sync::atomic::Ordering::Acquire));
        let out = slice.get_mapped_range().expect("mapped range").to_vec();
        readback.unmap();
        out
    }

    #[test]
    fn gpu_compute_scatter_matches_cpu_and_survives_ripples() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let (mesh, lod) = synthetic_water_mesh(24, 24);
        let detail = empty_landscape_detail(24, 24);
        let sine = test_sine_table();
        let wavy = MediaSurface {
            mesh_flags: 0,
            wobble: crate::media::MediaWobble {
                amplitude: [0x33, 0x22, 0x66],
                frequency: [0x100, 0x180, 0x200],
            },
        };

        for with_detail in [None, Some(&detail)] {
            let mut terrain = TerrainMesh::from_mesh_tag_detailed(
                &device,
                &mesh,
                1.0,
                Some(wavy),
                Some(&lod),
                with_detail,
            );
            for tick in [1, 5, 19] {
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                terrain.update_media(&device, &queue, &mut encoder, tick, &sine);
                queue.submit(std::iter::once(encoder.finish()));
                if supports_compute_scatter(&device) {
                    assert!(
                        terrain
                            .media_schedule
                            .as_ref()
                            .is_some_and(|s| s.gpu.is_some()),
                        "expected GPU scatter path on 24x24 water mesh"
                    );
                }
                let gpu_bytes = readback_vertex_buffer(&device, &queue, &terrain);
                let cpu_bytes: &[u8] = bytemuck::cast_slice(terrain.cpu_buffers().0);
                assert_eq!(
                    gpu_bytes,
                    cpu_bytes,
                    "detail={} tick={tick}: GPU vertex buffer differs from CPU",
                    with_detail.is_some()
                );
            }

            let mut moved_mesh = mesh.clone();
            let mut changes = Vec::new();
            for r in 4..10usize {
                for c in 4..10usize {
                    let i = r * usize::from(mesh.cell_width) + c;
                    moved_mesh.cells[i].physical_height += 64;
                    moved_mesh.cells[i].media_height += 32;
                    changes.push((
                        i,
                        moved_mesh.cells[i].physical_height,
                        moved_mesh.cells[i].media_height,
                    ));
                }
            }
            terrain.apply_cell_heights(&queue, &changes, &sine);
            let mut next_lod = lod.clone();
            make_cell_region_high_lod(&mut next_lod, 4, 4, 9, 9);
            terrain
                .apply_lod_words(&device, &queue, Some(&next_lod), &sine)
                .expect("spare slots");

            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            terrain.update_media(&device, &queue, &mut encoder, 25, &sine);
            queue.submit(std::iter::once(encoder.finish()));

            let gpu_bytes = readback_vertex_buffer(&device, &queue, &terrain);
            let cpu_bytes: &[u8] = bytemuck::cast_slice(terrain.cpu_buffers().0);
            assert_eq!(
                gpu_bytes,
                cpu_bytes,
                "detail={}: GPU vertex buffer differs after ripple + LOD change",
                with_detail.is_some()
            );
        }
    }

    #[test]
    fn spatial_chunks_cover_all_triangles_and_contain_every_vertex() {
        let (vertices, indices) = TerrainMesh::generate_grid(48, 36, 1.0, |c, r| {
            ((c as f32 * 0.2).sin() + (r as f32 * 0.15).cos()) * 2.0
        });
        let (chunked, chunks) = partition_terrain_spatial_chunks(
            &vertices,
            &indices,
            TERRAIN_SHADOW_CHUNK_CELLS,
            [0.0, 0.0],
        );
        assert_eq!(chunked.len(), indices.len());
        assert!(
            chunks.len() >= 6,
            "expected multiple 16x16 chunks, got {}",
            chunks.len()
        );

        let mut cursor = 0u32;
        for chunk in &chunks {
            assert_eq!(chunk.index_start, cursor);
            assert!(chunk.index_count > 0 && chunk.index_count % 3 == 0);
            cursor += chunk.index_count;
            let start = chunk.index_start as usize;
            let end = start + chunk.index_count as usize;
            for tri in chunked[start..end].as_chunks::<3>().0 {
                for &idx in tri {
                    let p = vertices[idx as usize].position;
                    assert!(p[0] >= chunk.min_x && p[0] <= chunk.max_x);
                    assert!(p[2] >= chunk.min_z && p[2] <= chunk.max_z);
                }
            }
        }
        assert_eq!(cursor as usize, chunked.len());

        let mut orig_tris: Vec<[u32; 3]> = indices.as_chunks::<3>().0.to_vec();
        let mut chunked_tris: Vec<[u32; 3]> = chunked.as_chunks::<3>().0.to_vec();
        orig_tris.sort_unstable();
        chunked_tris.sort_unstable();
        assert_eq!(chunked_tris, orig_tris);
    }

    #[test]
    fn spatial_chunk_culling_matches_light_aabb_and_face_frustums() {
        let (vertices, indices) = TerrainMesh::generate_grid(64, 64, 1.0, |_, _| 0.0);
        let (chunked, chunks) = partition_terrain_spatial_chunks(
            &vertices,
            &indices,
            TERRAIN_SHADOW_CHUNK_CELLS,
            [0.0, 0.0],
        );
        assert_eq!(chunks.len(), 16);

        let origin = [4.0f32, 1.5, -5.0];
        let z_near = 0.42f32;
        let z_far = 8.0f32;
        let tan_half_x = 1.04f32;

        let light_hits: Vec<&TerrainSpatialChunk> = chunks
            .iter()
            .filter(|c| c.intersects_light_xz(origin, z_far))
            .collect();
        assert!(
            !light_hits.is_empty() && light_hits.len() < chunks.len(),
            "light should hit a strict subset of chunks: {}/{}",
            light_hits.len(),
            chunks.len()
        );

        for chunk in &chunks {
            let start = chunk.index_start as usize;
            let end = start + chunk.index_count as usize;
            let tri_hits_box = chunked[start..end].as_chunks::<3>().0.iter().any(|tri| {
                let mut tmin_x = f32::INFINITY;
                let mut tmax_x = f32::NEG_INFINITY;
                let mut tmin_z = f32::INFINITY;
                let mut tmax_z = f32::NEG_INFINITY;
                for &idx in tri {
                    let p = vertices[idx as usize].position;
                    tmin_x = tmin_x.min(p[0]);
                    tmax_x = tmax_x.max(p[0]);
                    tmin_z = tmin_z.min(p[2]);
                    tmax_z = tmax_z.max(p[2]);
                }
                tmax_x >= origin[0] - z_far
                    && tmin_x <= origin[0] + z_far
                    && tmax_z >= origin[2] - z_far
                    && tmin_z <= origin[2] + z_far
            });
            if tri_hits_box {
                assert!(chunk.intersects_light_xz(origin, z_far));
            }
        }

        let mut total_face_hits = 0usize;
        for face in 0..4usize {
            let mut face_hits = 0usize;
            for chunk in &chunks {
                let hit =
                    chunk.intersects_point_shadow_face(origin, face, z_near, z_far, tan_half_x);
                if hit {
                    face_hits += 1;
                }
                let start = chunk.index_start as usize;
                let end = start + chunk.index_count as usize;
                for tri in chunked[start..end].as_chunks::<3>().0 {
                    let any_vertex_in_face = tri.iter().any(|&idx| {
                        let p = vertices[idx as usize].position;
                        let dx = p[0] - origin[0];
                        let dz = p[2] - origin[2];
                        let (fwd, lat) = match face {
                            0 => (dx, dz),
                            1 => (-dx, -dz),
                            2 => (dz, -dx),
                            _ => (-dz, dx),
                        };
                        fwd >= z_near && fwd <= z_far && lat.abs() <= fwd * tan_half_x
                    });
                    if any_vertex_in_face {
                        assert!(hit, "face {face} falsely culled chunk {chunk:?}");
                    }
                }
            }
            assert!(face_hits > 0 && face_hits < chunks.len());
            total_face_hits += face_hits;
        }
        assert!(total_face_hits < chunks.len() * 4);
    }

    #[test]
    fn shadow_chunks_update_y_bounds_on_move_ground_vertices_and_apply_cell_heights() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let mut grid = TerrainMesh::create_grid(&device, 48, 48, 1.0, |_, _| 0.0);
        assert!(grid.shadow_chunks().len() >= 9);
        let initial_chunks = grid.shadow_chunks().to_vec();

        let target_idx = 5u32 * 49 + 5;
        let orig_pos = grid.vertices[target_idx as usize].position;
        grid.move_ground_vertices(&queue, &[(target_idx, [orig_pos[0], 22.0, orig_pos[2]])]);
        let raised_chunk = grid
            .shadow_chunks()
            .iter()
            .find(|c| {
                orig_pos[0] >= c.min_x
                    && orig_pos[0] <= c.max_x
                    && orig_pos[2] >= c.min_z
                    && orig_pos[2] <= c.max_z
            })
            .expect("chunk containing moved vertex");
        assert!(raised_chunk.max_y >= 22.0, "max_y={}", raised_chunk.max_y);

        grid.move_ground_vertices(&queue, &[(target_idx, [orig_pos[0], -14.0, orig_pos[2]])]);
        let lowered_chunk = grid
            .shadow_chunks()
            .iter()
            .find(|c| {
                orig_pos[0] >= c.min_x
                    && orig_pos[0] <= c.max_x
                    && orig_pos[2] >= c.min_z
                    && orig_pos[2] <= c.max_z
            })
            .expect("chunk containing lowered vertex");
        assert!(
            lowered_chunk.min_y <= -14.0,
            "min_y={}",
            lowered_chunk.min_y
        );
        assert_eq!(
            grid.shadow_chunks().last().unwrap().max_y,
            initial_chunks.last().unwrap().max_y
        );

        let w = 48usize;
        let mesh = mandrake_view::water::synthetic_mesh(w as u16, w as u16, |_, _| 0);
        let mut terrain = TerrainMesh::from_mesh_tag(&device, &mesh, 1.0, None, None);
        assert!(terrain.shadow_chunks().len() >= 9);
        let sine = [0i16; 1024];
        let raise_cell = 6 * w + 6;
        let drop_cell = 40 * w + 40;
        let upload = terrain.apply_cell_heights(
            &queue,
            &[(raise_cell, 18 * 512, 0), (drop_cell, -12 * 512, 0)],
            &sine,
        );
        assert_eq!(upload.indices, 0, "indices_changed must be false");
        let raised_v = terrain.vertices[6 * (w + 1) + 6].position;
        let dropped_v = terrain.vertices[40 * (w + 1) + 40].position;
        let (r_lo, r_hi) = terrain
            .height_range_in_xz(raised_v[0], raised_v[0], raised_v[2], raised_v[2])
            .expect("raised range");
        assert!(r_hi >= 18.0 && r_lo <= 0.0, "r_lo={r_lo} r_hi={r_hi}");
        let (d_lo, _) = terrain
            .height_range_in_xz(dropped_v[0], dropped_v[0], dropped_v[2], dropped_v[2])
            .expect("dropped range");
        assert!(d_lo <= -12.0, "d_lo={d_lo}");
    }

    #[test]
    fn detailed_terrain_move_vertices_updates_grid_and_mean_corners_and_occluders() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let (mesh, lod) = synthetic_water_mesh(8, 8);
        let detail = empty_landscape_detail(8, 8);
        let mut terrain = TerrainMesh::from_mesh_tag_detailed(
            &device,
            &mesh,
            1.0,
            None,
            Some(&lod),
            Some(&detail),
        );
        let sources = terrain
            .vertex_sources
            .as_ref()
            .expect("detailed vertex sources")
            .clone();
        let live_n = terrain.num_indices as usize;

        let mean_entry = (0..live_n)
            .find_map(|e| match sources[e] {
                VertexSource::Mean(a, b) => Some((e, a, b)),
                VertexSource::Grid(_) => None,
            })
            .expect("LOD mesh with unsubdivided blocks should contain Mean corners");
        let (_, target_grid, partner_grid) = mean_entry;
        assert!(
            sources[..live_n].contains(&VertexSource::Grid(target_grid)),
            "target grid vertex must also have direct Grid corners"
        );

        let partner_pos = terrain.grid_positions.as_ref().unwrap()[partner_grid as usize];
        let orig_pos = terrain.grid_positions.as_ref().unwrap()[target_grid as usize];
        let moved_pos = [orig_pos[0] - 0.25, 19.5, orig_pos[2] + 0.25];
        terrain.move_ground_vertices(&queue, &[(target_grid, moved_pos)]);

        for (e, &src) in sources[..live_n].iter().enumerate() {
            match src {
                VertexSource::Grid(g) if g == target_grid => {
                    assert_eq!(terrain.vertices[e].position, moved_pos);
                }
                VertexSource::Mean(a, b) if a == target_grid && b == partner_grid => {
                    let expected = [
                        (moved_pos[0] + partner_pos[0]) * 0.5,
                        (moved_pos[1] + partner_pos[1]) * 0.5,
                        (moved_pos[2] + partner_pos[2]) * 0.5,
                    ];
                    assert_eq!(terrain.vertices[e].position, expected);
                }
                VertexSource::Mean(a, b) if b == target_grid && a == partner_grid => {
                    let expected = [
                        (partner_pos[0] + moved_pos[0]) * 0.5,
                        (partner_pos[1] + moved_pos[1]) * 0.5,
                        (partner_pos[2] + moved_pos[2]) * 0.5,
                    ];
                    assert_eq!(terrain.vertices[e].position, expected);
                }
                _ => {}
            }
        }

        let gpu_bytes = readback_vertex_buffer(&device, &queue, &terrain);
        let cpu_bytes: &[u8] = bytemuck::cast_slice(terrain.cpu_buffers().0);
        assert_eq!(gpu_bytes, cpu_bytes);

        let (lo, hi) = terrain
            .height_range_in_xz(moved_pos[0], moved_pos[0], moved_pos[2], moved_pos[2])
            .expect("shadow chunk range after move_ground_vertices");
        assert!(hi >= 19.5 && lo <= 0.0, "lo={lo} hi={hi}");

        let mut tfl_mesh = mesh.clone();
        tfl_mesh.submesh_w = 1;
        tfl_mesh.submesh_h = 1;
        tfl_mesh.cell_width = 16;
        tfl_mesh.cell_height = 16;
        tfl_mesh.total_cells = 16 * 16;
        tfl_mesh.cells = vec![mandrake_tag::mesh::Myth2Cell::default(); 16 * 16];
        let tfl_detail = empty_landscape_detail(16, 16);
        let mut tfl_terrain =
            TerrainMesh::from_tfl_detailed(&device, &tfl_mesh, 2.0, &tfl_detail, |c, r| {
                (!(c == 0 && r == 0), c == 1 && r == 0)
            });
        assert!(tfl_terrain.detail_buffer.is_some());
        assert!(!tfl_terrain.is_plain_grid());
        assert_eq!(tfl_terrain.num_media_indices, 6);
        assert_eq!(tfl_terrain.num_indices, (16 * 16 - 1) * 6);
        assert_eq!(
            tfl_terrain.num_occluder_vertices,
            tfl_terrain.num_indices - tfl_terrain.num_media_indices
        );
        assert_eq!(
            tfl_terrain.drawn_indices().map(<[u32]>::len),
            Some(tfl_terrain.num_indices as usize)
        );

        let wave_grid = 2u32 * 17 + 2;
        let wave_pos = [11.75, 0.5, -12.25];
        tfl_terrain.move_vertices(&queue, &[(wave_grid, wave_pos)]);
        let tfl_sources = tfl_terrain.vertex_sources.as_ref().unwrap();
        let mut hit_count = 0usize;
        for (e, &src) in tfl_sources.iter().enumerate() {
            if src == VertexSource::Grid(wave_grid) {
                assert_eq!(tfl_terrain.vertices[e].position, wave_pos);
                hit_count += 1;
            }
        }
        assert!(hit_count > 0);
        let tfl_gpu = readback_vertex_buffer(&device, &queue, &tfl_terrain);
        let tfl_cpu: &[u8] = bytemuck::cast_slice(tfl_terrain.cpu_buffers().0);
        assert_eq!(tfl_gpu, tfl_cpu);
    }
}
