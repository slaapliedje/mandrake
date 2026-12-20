use mandrake_tag::detail_map::{DETAIL_MAP_ENTRY_COUNT, DetailMap, DetailMapEntry};

pub const DETAIL_WORD_MIXED: u32 = 0x4000_0000;

pub fn layer_word(a: u8, b: u8, c: u8) -> u32 {
    let mut layers = [a, b, c];
    layers.sort_unstable();
    let mut word = 0;
    let mut n = 0;
    for (i, &t) in layers.iter().enumerate() {
        if t == 0 || (i > 0 && layers[i - 1] == t) {
            continue;
        }
        let at = 3 * n;
        word |= u32::from(t) << (9 + 7 * n)
            | u32::from(a == t) << at
            | u32::from(b == t) << (at + 1)
            | u32::from(c == t) << (at + 2);
        n += 1;
    }
    if n == 0 {
        return DETAIL_WORD_MIXED;
    }
    if !(a == b && b == c) {
        word |= DETAIL_WORD_MIXED;
    }
    word
}

pub fn forced_word(entry: u8) -> u32 {
    u32::from(entry) << 9 | 7
}

pub fn layer_count(word: u32) -> usize {
    (0..3).filter(|l| word >> (3 * l) & 7 != 0).count()
}

pub fn layer_entry(word: u32, l: usize) -> u8 {
    (word >> (9 + 7 * l) & 0x7f) as u8
}

pub fn layer_weight(word: u32, l: usize, v: usize) -> bool {
    word >> (3 * l + v) & 1 != 0
}

#[derive(Clone, Debug, PartialEq)]
pub struct DetailLayerTable {
    pub width: u32,
    pub height: u32,
    pub entries: Vec<DetailMapEntry>,
    pub cell_entries: Vec<u8>,
    pub triangle_entries: Vec<u8>,
    pub words: Vec<[u32; 2]>,
}

pub fn merge_entries(map: &DetailMap) -> (Vec<DetailMapEntry>, Vec<u8>, Vec<u8>) {
    let n = DETAIL_MAP_ENTRY_COUNT;
    let mut first = [0u8; 256];
    for (i, e) in map.entries.iter().enumerate().take(n).skip(1) {
        if e.raw[..4] == [0xff; 4] {
            continue;
        }
        let j = (0..=i)
            .find(|&j| map.entries[j].raw[..4] == e.raw[..4] && map.entries[j].raw[4] == e.raw[4])
            .unwrap_or(i);
        first[i] = j as u8;
    }
    let mut cells: Vec<u8> = map
        .cell_entries
        .iter()
        .map(|&b| first[b as usize])
        .collect();
    let mut tris: Vec<u8> = map
        .triangle_entries
        .iter()
        .map(|&b| first[b as usize])
        .collect();
    let mut used = [false; DETAIL_MAP_ENTRY_COUNT];
    for &b in cells.iter().chain(&tris) {
        used[b as usize] = true;
    }
    used[0] = true;
    let mut renumber = [0u8; 256];
    let mut entries: Vec<DetailMapEntry> = Vec::with_capacity(n);
    for i in 0..n {
        if used[i] {
            renumber[i] = entries.len() as u8;
            entries.push(map.entries[i].clone());
        }
    }
    let mut cleared = [0u8; 64];
    cleared[..4].copy_from_slice(&[0xff; 4]);
    entries.resize(n, DetailMapEntry::from_bytes(&cleared));
    for b in cells.iter_mut().chain(tris.iter_mut()) {
        *b = renumber[*b as usize];
    }
    (entries, cells, tris)
}

type BlockTriangle = ((u32, u32), usize, usize, [(u32, u32); 2]);

const BLOCK_TRIANGLES: [BlockTriangle; 8] = [
    ((1, 0), 0, 0, [(2, 0), (1, 0)]),
    ((0, 0), 1, 1, [(1, 0), (0, 0)]),
    ((1, 1), 0, 1, [(2, 2), (2, 1)]),
    ((1, 0), 1, 1, [(2, 1), (2, 0)]),
    ((0, 1), 0, 1, [(0, 2), (1, 2)]),
    ((1, 1), 1, 0, [(1, 2), (2, 2)]),
    ((0, 0), 0, 0, [(0, 0), (0, 1)]),
    ((0, 1), 1, 0, [(0, 1), (0, 2)]),
];

impl DetailLayerTable {
    pub fn new(map: &DetailMap) -> Self {
        let (entries, cell_entries, triangle_entries) = merge_entries(map);
        let (w, h) = (map.width, map.height);
        let cell = |x: u32, y: u32| -> u8 {
            if x < w && y < h {
                cell_entries[(y * w + x) as usize]
            } else {
                0
            }
        };
        let mut words = vec![[0u32; 2]; (w * h) as usize];
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let centre = cell(x + 1, y + 1);
                for &((dx, dy), slot, forced, [b, c]) in &BLOCK_TRIANGLES {
                    let (cx, cy) = (x + dx, y + dy);
                    if cx >= w || cy >= h {
                        continue;
                    }
                    let at = (cy * w + cx) as usize;
                    let force = triangle_entries[2 * at + forced];
                    words[at][slot] = if force != 0 {
                        forced_word(force)
                    } else {
                        layer_word(centre, cell(x + b.0, y + b.1), cell(x + c.0, y + c.1))
                    };
                }
            }
        }
        Self {
            width: w,
            height: h,
            entries,
            cell_entries,
            triangle_entries,
            words,
        }
    }

    pub fn word(&self, col: u32, row: u32, slot: usize) -> u32 {
        if col < self.width && row < self.height {
            self.words[(row * self.width + col) as usize][slot]
        } else {
            DETAIL_WORD_MIXED
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.words
            .iter()
            .flat_map(|w| w.iter().flat_map(|v| v.to_le_bytes()))
            .collect()
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct DetailVertex {
    pub coords: [[f32; 2]; 3],
    pub layers: u32,
    pub weights: [u8; 4],
}

impl DetailVertex {
    pub const ATTRIBS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        3 => Float32x2,
        4 => Float32x2,
        5 => Float32x2,
        6 => Uint32,
        7 => Unorm8x4,
    ];

    pub const fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: core::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBS,
        }
    }

    pub fn new(
        word: u32,
        v: usize,
        (col, row): (u32, u32),
        entry_layer: impl Fn(u8) -> Option<(u32, [f32; 2])>,
    ) -> Self {
        Self::new_scaled(word, v, [col as f32, row as f32], entry_layer)
    }

    pub fn new_scaled(
        word: u32,
        v: usize,
        [col, row]: [f32; 2],
        entry_layer: impl Fn(u8) -> Option<(u32, [f32; 2])>,
    ) -> Self {
        let mut out = Self::zeroed_vertex();
        for l in 0..layer_count(word) {
            let Some((layer, [sx, sy])) = entry_layer(layer_entry(word, l)) else {
                continue;
            };
            out.coords[l] = [-col * sx, row * sy];
            out.layers |= (layer & 0xff) << (8 * l);
            out.weights[l] = if layer_weight(word, l, v) { 255 } else { 0 };
        }
        out
    }

    fn zeroed_vertex() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

#[derive(Clone, Debug)]
pub struct DetailGeometry {
    pub vertices: Vec<crate::vertex::TerrainVertex>,
    pub corners: Vec<DetailCorner>,
    pub words: Vec<u32>,
    pub num_media_triangles: u32,
    pub depth: Vec<Vec<DepthPoint>>,
    pub coord_scale: [f32; 2],
}

impl Default for DetailGeometry {
    fn default() -> Self {
        Self {
            vertices: Vec::new(),
            corners: Vec::new(),
            words: Vec::new(),
            num_media_triangles: 0,
            depth: Vec::new(),
            coord_scale: [1.0, 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthPoint {
    pub grid: u32,
    pub position: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailCorner {
    pub col: u32,
    pub row: u32,
    pub v: usize,
    pub averaged: Option<[(u32, u32); 2]>,
}

pub fn detail_landscape_geometry(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
    lod: Option<&mandrake_tag::mesh::MeshLod>,
    table: &DetailLayerTable,
) -> DetailGeometry {
    detail_landscape_geometry_with_words(mesh, cell_size, mesh_flags, table, |col, row| {
        crate::mesh::detail_block_word(mesh, lod, col, row)
    })
}

pub fn detail_landscape_geometry_filtered(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
    table: &DetailLayerTable,
    cell_filter: impl Fn(u32, u32) -> (bool, bool),
) -> DetailGeometry {
    detail_landscape_geometry_with_words(mesh, cell_size, mesh_flags, table, |col, row| {
        crate::mesh::detail_block_word_filtered(col, row, &cell_filter)
    })
}

fn detail_landscape_geometry_with_words(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
    table: &DetailLayerTable,
    block_word: impl Fn(u32, u32) -> u16,
) -> DetailGeometry {
    let (cols, rows) = (u32::from(mesh.cell_width), u32::from(mesh.cell_height));
    let sx = if cols > 0 && mesh.submesh_w > 0 {
        (f32::from(mesh.submesh_w) * 32.0) / cols as f32
    } else {
        1.0
    };
    let sy = if rows > 0 && mesh.submesh_h > 0 {
        (f32::from(mesh.submesh_h) * 32.0) / rows as f32
    } else {
        1.0
    };
    let vw = cols + 1;
    let mut grid = crate::mesh::grid_vertices(mesh, cell_size, mesh_flags);
    let mut averaged: Vec<Option<[(u32, u32); 2]>> = vec![None; grid.len()];
    let index = |(c, r): (u32, u32)| (r * vw + c) as usize;
    let mut media: Vec<HalfOut> = Vec::new();
    let mut dry: Vec<HalfOut> = Vec::new();
    for by in 0..rows / 2 {
        for bx in 0..cols / 2 {
            let (col, row) = (2 * bx, 2 * by);
            let word = block_word(col, row);
            let halves = crate::mesh::detail_block_halves(word);
            let read: Vec<[DepthPoint; 3]> = halves
                .iter()
                .map(|h| {
                    h.corners.map(|(dc, dr)| {
                        let g = index((col + dc, row + dr));
                        DepthPoint {
                            grid: g as u32,
                            position: grid[g].position,
                        }
                    })
                })
                .collect();
            let groups: Vec<u32> = halves
                .iter()
                .map(|h| crate::mesh::detail_depth_group(word, col, row, h.side, h.slot))
                .collect();
            for (i, half) in halves.iter().enumerate() {
                let tri_word = table.word(col + half.cell.0, row + half.cell.1, half.slot);
                let mut depth: Vec<DepthPoint> = Vec::with_capacity(6);
                for (j, points) in read.iter().enumerate() {
                    if groups[j] != groups[i] {
                        continue;
                    }
                    for p in points {
                        if !depth.iter().any(|q| q.grid == p.grid) {
                            depth.push(*p);
                        }
                    }
                }
                let mut c: [DetailCorner; 3] = core::array::from_fn(|v| {
                    let (dc, dr) = half.corners[v];
                    DetailCorner {
                        col: col + dc,
                        row: row + dr,
                        v,
                        averaged: None,
                    }
                });
                let p = |k: usize| (c[k].col as i64, c[k].row as i64);
                let (a, b, d) = (p(0), p(1), p(2));
                if (b.0 - a.0) * (d.1 - a.1) - (b.1 - a.1) * (d.0 - a.0) < 0 {
                    c.swap(1, 2);
                }
                let out = HalfOut {
                    corners: c,
                    word: tri_word,
                    depth,
                };
                if half.media {
                    media.push(out);
                } else {
                    dry.push(out);
                }
            }
            for ((mc, mr), [a, b]) in crate::mesh::detail_block_averaged(word, col, row) {
                let at = |(c, r): (u32, u32)| (col + c, row + r);
                let (a, b) = (at(a), at(b));
                let (pa, pb) = (grid[index(a)].position, grid[index(b)].position);
                let m = index(at((mc, mr)));
                grid[m].position = core::array::from_fn(|i| (pa[i] + pb[i]) * 0.5);
                averaged[m] = Some([a, b]);
            }
        }
    }
    let mut out = DetailGeometry {
        num_media_triangles: media.len() as u32,
        coord_scale: [sx, sy],
        ..Default::default()
    };
    for h in media.into_iter().chain(dry) {
        out.words.push(h.word);
        out.depth.push(h.depth);
        for k in h.corners {
            let g = index((k.col, k.row));
            out.vertices.push(grid[g]);
            out.corners.push(DetailCorner {
                averaged: averaged[g],
                ..k
            });
        }
    }
    out
}

struct HalfOut {
    corners: [DetailCorner; 3],
    word: u32,
    depth: Vec<DepthPoint>,
}

#[derive(Clone, Debug)]
pub struct LandscapeDetail {
    pub table: DetailLayerTable,
    pub textures: Vec<(mandrake_common::FourCC, Pix0r1Image)>,
    pub entry_layers: Vec<Option<(u32, [f32; 2])>>,
}

use mandrake_tag::pix0r1::Pix0r1Image;

pub const MAX_MIP_TEXTURE_DIM: u32 = 8192;

pub fn build_rgba_mip_chain(w: u32, h: u32, rgba: Vec<u8>) -> Option<Vec<(u32, u32, Vec<u8>)>> {
    if w == 0 || h == 0 || w > MAX_MIP_TEXTURE_DIM || h > MAX_MIP_TEXTURE_DIM {
        return None;
    }
    let expected = usize::try_from(w)
        .ok()?
        .checked_mul(usize::try_from(h).ok()?)?
        .checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let mut levels = vec![(w, h, rgba)];
    loop {
        let (lw, lh, prev) = levels.last()?;
        if *lw == 1 && *lh == 1 {
            break;
        }
        let (nw, nh) = ((*lw / 2).max(1), (*lh / 2).max(1));
        let lw_u = *lw as usize;
        let lh_u = *lh as usize;
        let nw_u = nw as usize;
        let nh_u = nh as usize;
        let next_len = nw_u.checked_mul(nh_u)?.checked_mul(4)?;
        let mut next = vec![0u8; next_len];
        for y in 0..nh_u {
            for x in 0..nw_u {
                let dst = (y * nw_u + x) * 4;
                for ch in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (2 * x + dx).min(lw_u - 1);
                        let sy = (2 * y + dy).min(lh_u - 1);
                        sum += u32::from(prev[(sy * lw_u + sx) * 4 + ch]);
                    }
                    next[dst + ch] = ((sum + 2) / 4) as u8;
                }
            }
        }
        levels.push((nw, nh, next));
    }
    Some(levels)
}

impl LandscapeDetail {
    pub fn new(
        map: &DetailMap,
        mut texture: impl FnMut(mandrake_common::FourCC) -> Option<Pix0r1Image>,
    ) -> Option<Self> {
        let table = DetailLayerTable::new(map);
        let mut textures: Vec<(mandrake_common::FourCC, Pix0r1Image)> = Vec::new();
        let mut entry_layers = vec![None; table.entries.len()];
        let mut used = [false; DETAIL_MAP_ENTRY_COUNT];
        for w in table.words.iter().flatten() {
            for l in 0..layer_count(*w) {
                used[layer_entry(*w, l) as usize] = true;
            }
        }
        for (i, e) in table.entries.iter().enumerate().skip(1) {
            let Some(id) = e.texture else {
                continue;
            };
            let layer = match textures.iter().position(|(t, _)| *t == id) {
                Some(l) => l,
                None => match texture(id) {
                    Some(img) => {
                        textures.push((id, img));
                        textures.len() - 1
                    }
                    None if used[i] => return None,
                    None => continue,
                },
            };
            let img = &textures[layer].1;
            entry_layers[i] = Some((layer as u32, e.texture_scale(img.width, img.height)));
        }
        Some(Self {
            table,
            textures,
            entry_layers,
        })
    }

    pub fn vertices(&self, geometry: &DetailGeometry) -> Vec<DetailVertex> {
        let layer = |e: u8| self.entry_layers.get(e as usize).copied().flatten();
        let [kx, ky] = geometry.coord_scale;
        geometry
            .corners
            .iter()
            .enumerate()
            .map(|(i, c)| {
                DetailVertex::new_scaled(
                    geometry.words[i / 3],
                    c.v,
                    [c.col as f32 * kx, c.row as f32 * ky],
                    layer,
                )
            })
            .collect()
    }

    pub fn array_size(&self) -> (u32, u32) {
        self.textures
            .iter()
            .fold((1, 1), |(w, h), (_, t)| (w.max(t.width), h.max(t.height)))
    }

    pub fn mip_chain(&self, i: usize) -> Vec<(u32, u32, Vec<u8>)> {
        let (w, h) = self.array_size();
        self.mip_chain_at(i, w, h)
    }

    pub fn mip_chain_at(&self, i: usize, target_w: u32, target_h: u32) -> Vec<(u32, u32, Vec<u8>)> {
        let (w, h) = (target_w.max(1), target_h.max(1));
        let t = &self.textures[i].1;
        let mut rgba: Vec<u8> = t
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        if (t.width, t.height) != (w, h) {
            if let Some(img) = image::RgbaImage::from_raw(t.width, t.height, rgba) {
                rgba = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle)
                    .into_raw();
            } else {
                return Vec::new();
            }
        }
        build_rgba_mip_chain(w, h, rgba).unwrap_or_default()
    }
}

pub const DETAIL_TEXTURE_ANISOTROPY: u16 = 8;

pub const DETAIL_ARRAY_MAX_BYTES: u64 = 256 * 1024 * 1024;

const LARGE_TEXTURE_LOG_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;

pub fn estimated_rgba8_mip_array_bytes(width: u32, height: u32, layers: u32) -> (u32, u64) {
    let mut w = width.max(1);
    let mut h = height.max(1);
    let mut mips = 0u32;
    let mut per_layer = 0u64;
    loop {
        mips += 1;
        per_layer =
            per_layer.saturating_add(u64::from(w).saturating_mul(u64::from(h)).saturating_mul(4));
        if w == 1 && h == 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    (mips, per_layer.saturating_mul(u64::from(layers.max(1))))
}

pub fn bounded_detail_array_size(
    raw_width: u32,
    raw_height: u32,
    layers: u32,
    max_dim: u32,
    max_bytes: u64,
) -> (u32, u32) {
    let dim_limit = max_dim.max(1);
    let mut w = raw_width.max(1);
    let mut h = raw_height.max(1);
    while (w > dim_limit
        || h > dim_limit
        || estimated_rgba8_mip_array_bytes(w, h, layers).1 > max_bytes)
        && (w > 1 || h > 1)
    {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    (w, h)
}

pub struct DetailTextures {
    pub texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
}

impl Drop for DetailTextures {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

impl DetailTextures {
    pub fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Detail Texture Bind Group Layout"),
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
        })
    }

    pub fn compute_array_layout(
        device: &wgpu::Device,
        detail: &LandscapeDetail,
    ) -> (u32, u32, u32, u32) {
        let limits = device.limits();
        Self::compute_array_layout_for_limits(
            limits.max_texture_dimension_2d,
            limits.max_texture_array_layers,
            detail,
        )
    }

    pub fn compute_array_layout_for_limits(
        max_texture_dimension_2d: u32,
        max_texture_array_layers: u32,
        detail: &LandscapeDetail,
    ) -> (u32, u32, u32, u32) {
        let (raw_w, raw_h) = detail.array_size();
        let raw_layers = detail.textures.len().max(1) as u32;
        let max_dim = max_texture_dimension_2d.clamp(1, MAX_MIP_TEXTURE_DIM);
        let max_layers = max_texture_array_layers.max(1);
        let layers = raw_layers.min(max_layers);
        if raw_layers > layers {
            tracing::warn!(
                "Detail Texture Array layer count {} exceeds max_texture_array_layers={}; clamping to {}",
                raw_layers,
                max_layers,
                layers,
            );
        }
        let (w, h) =
            bounded_detail_array_size(raw_w, raw_h, layers, max_dim, DETAIL_ARRAY_MAX_BYTES);
        let (w, h) = (w.clamp(1, max_dim), h.clamp(1, max_dim));
        let (mips, est_bytes) = estimated_rgba8_mip_array_bytes(w, h, layers);
        if (w, h) != (raw_w, raw_h) {
            let (_, raw_bytes) = estimated_rgba8_mip_array_bytes(raw_w, raw_h, layers);
            tracing::warn!(
                "Detail Texture Array {}x{}x{} (est={:.1} MiB) exceeds single-array budget; \
                 capping layer dimensions to {}x{}x{} (mips={}, est={:.1} MiB)",
                raw_w,
                raw_h,
                layers,
                raw_bytes as f64 / (1024.0 * 1024.0),
                w,
                h,
                layers,
                mips,
                est_bytes as f64 / (1024.0 * 1024.0),
            );
        }
        if est_bytes > LARGE_TEXTURE_LOG_THRESHOLD_BYTES {
            tracing::info!(
                "Allocating large GPU texture 'Detail Texture Array': {}x{}x{}, mips={}, \
                 format=Rgba8Unorm, est={:.1} MiB",
                w,
                h,
                layers,
                mips,
                est_bytes as f64 / (1024.0 * 1024.0),
            );
        }
        (w, h, layers, mips)
    }

    pub fn allocate_empty(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        width: u32,
        height: u32,
        layers: u32,
        mips: u32,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Detail Texture Array"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: layers,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Detail Texture Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: DETAIL_TEXTURE_ANISOTROPY,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Detail Texture Bind Group"),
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
        Self {
            texture,
            bind_group,
        }
    }

    pub fn upload_layer(
        &self,
        queue: &wgpu::Queue,
        layer: u32,
        mip_chain: &[(u32, u32, Vec<u8>)],
    ) -> usize {
        let mut uploaded = 0usize;
        for (level, (lw, lh, data)) in mip_chain.iter().enumerate() {
            uploaded = uploaded.saturating_add(data.len());
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * *lw),
                    rows_per_image: Some(*lh),
                },
                wgpu::Extent3d {
                    width: *lw,
                    height: *lh,
                    depth_or_array_layers: 1,
                },
            );
        }
        uploaded
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        detail: &LandscapeDetail,
    ) -> Self {
        let (w, h, layers, mips) = Self::compute_array_layout(device, detail);
        let out = Self::allocate_empty(device, layout, w, h, layers, mips);
        let mut pending_upload_bytes = 0u64;
        for i in 0..detail.textures.len().min(layers as usize) {
            let chain = detail.mip_chain_at(i, w, h);
            pending_upload_bytes = pending_upload_bytes
                .saturating_add(out.upload_layer(queue, i as u32, &chain) as u64);
            if pending_upload_bytes >= LARGE_TEXTURE_LOG_THRESHOLD_BYTES {
                queue.submit(std::iter::empty());
                pending_upload_bytes = 0;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_of_three_entries() {
        assert_eq!(layer_word(5, 5, 5), 5 << 9 | 7);
        assert_eq!(layer_word(0, 0, 0), DETAIL_WORD_MIXED);
        assert_eq!(
            layer_word(3, 2, 3),
            DETAIL_WORD_MIXED | 2 << 9 | 0b010 | 3 << 16 | 0b101 << 3
        );
        assert_eq!(layer_word(0, 4, 0), DETAIL_WORD_MIXED | 4 << 9 | 0b010);
        let w = layer_word(9, 1, 4);
        assert_eq!(layer_count(w), 3);
        assert_eq!([0, 1, 2].map(|l| layer_entry(w, l)), [1, 4, 9]);
        assert!(layer_weight(w, 0, 1) && layer_weight(w, 1, 2) && layer_weight(w, 2, 0));
        assert_eq!(layer_word(3, 3, 3), 0x0000_0607);
        assert_eq!(layer_count(0x4003_022a), 2);
    }

    #[test]
    fn build_rgba_mip_chain_validates_and_downsamples() {
        assert!(build_rgba_mip_chain(0, 4, vec![]).is_none());
        assert!(build_rgba_mip_chain(4, 0, vec![]).is_none());
        assert!(build_rgba_mip_chain(MAX_MIP_TEXTURE_DIM + 1, 1, vec![]).is_none());
        assert!(build_rgba_mip_chain(u32::MAX, u32::MAX, vec![]).is_none());
        assert!(build_rgba_mip_chain(4, 4, vec![0u8; 4 * 4 * 4 - 1]).is_none());

        let chain = build_rgba_mip_chain(4, 4, vec![128u8; 4 * 4 * 4]).expect("valid 4x4");
        assert_eq!(chain.len(), 3);
        assert_eq!((chain[0].0, chain[0].1), (4, 4));
        assert_eq!((chain[1].0, chain[1].1), (2, 2));
        assert_eq!((chain[2].0, chain[2].1), (1, 1));
        assert_eq!(chain[2].2, vec![128, 128, 128, 128]);
    }

    #[test]
    fn bounded_detail_array_keeps_stock_and_hd_native_while_capping_outliers() {
        assert_eq!(
            bounded_detail_array_size(512, 512, 127, 8192, DETAIL_ARRAY_MAX_BYTES),
            (512, 512)
        );
        assert_eq!(
            bounded_detail_array_size(1024, 1024, 40, 8192, DETAIL_ARRAY_MAX_BYTES),
            (1024, 1024)
        );
        assert_eq!(
            bounded_detail_array_size(2048, 2048, 12, 8192, DETAIL_ARRAY_MAX_BYTES),
            (2048, 2048)
        );

        let capped = bounded_detail_array_size(4096, 4096, 31, 8192, DETAIL_ARRAY_MAX_BYTES);
        assert_eq!(capped, (1024, 1024));
        assert!(
            estimated_rgba8_mip_array_bytes(capped.0, capped.1, 31).1 <= DETAIL_ARRAY_MAX_BYTES
        );

        let dim_capped = bounded_detail_array_size(8192, 4096, 1, 4096, DETAIL_ARRAY_MAX_BYTES);
        assert_eq!(dim_capped, (4096, 2048));
    }

    #[test]
    fn estimated_rgba8_mip_array_bytes_sums_full_chain() {
        let (mips, bytes) = estimated_rgba8_mip_array_bytes(4, 4, 2);
        assert_eq!(mips, 3);
        assert_eq!(bytes, ((16 + 4 + 1) * 4) * 2);
    }

    #[test]
    fn tfl_16_cell_submesh_scales_detail_uvs_2x_and_filters_cells() {
        let id = mandrake_common::FourCC::new(*b"dirt");
        let mut cleared = [0u8; 64];
        cleared[..4].copy_from_slice(&[0xff; 4]);
        let mut entries = vec![DetailMapEntry::from_bytes(&cleared); DETAIL_MAP_ENTRY_COUNT];
        let mut entry_raw = cleared;
        entry_raw[..4].copy_from_slice(&id.0);
        entry_raw[4] = 3;
        entries[1] = DetailMapEntry::from_bytes(&entry_raw);

        let make_detail = |w: u32, h: u32| {
            let dmap = DetailMap {
                width: w,
                height: h,
                header: [w as i32, h as i32, 0, 0, 0, 0, 0x100, 0],
                cell_entries: vec![1; (w * h) as usize],
                triangle_entries: vec![0; (w * h * 2) as usize],
                entries: entries.clone(),
            };
            LandscapeDetail::new(&dmap, |_| {
                Some(Pix0r1Image {
                    width: 64,
                    height: 64,
                    primary: 0,
                    rgb: vec![128; 64 * 64 * 3],
                    bits_read: 0,
                })
            })
            .expect("detail")
        };

        let make_mesh = |submesh_w: u16, submesh_h: u16, cell_width: u16, cell_height: u16| {
            let total_cells = u32::from(cell_width) * u32::from(cell_height);
            mandrake_tag::MeshTag {
                mesh_id: id,
                landscape_tag: id,
                media_tag: id,
                submesh_w,
                submesh_h,
                cell_width,
                cell_height,
                total_cells,
                mesh_offset: 0,
                mesh_size: 0,
                cells: vec![mandrake_tag::mesh::Myth2Cell::default(); total_cells as usize],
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
            }
        };

        let m2_mesh = make_mesh(1, 1, 32, 32);
        let m2_detail = make_detail(32, 32);
        let m2_geom = detail_landscape_geometry(&m2_mesh, 1.0, 0, None, &m2_detail.table);
        assert_eq!(m2_geom.coord_scale, [1.0, 1.0]);
        let m2_verts = m2_detail.vertices(&m2_geom);
        let m2_far = m2_geom
            .corners
            .iter()
            .zip(&m2_verts)
            .find(|(c, _)| (c.col, c.row) == (32, 32))
            .expect("Myth II (32, 32) submesh corner")
            .1;

        let tfl_mesh = make_mesh(1, 1, 16, 16);
        let tfl_detail = make_detail(16, 16);
        let tfl_geom =
            detail_landscape_geometry_filtered(&tfl_mesh, 2.0, 0, &tfl_detail.table, |c, r| {
                let drawn = !(c == 0 && r == 0);
                let first_pass = c == 1 && r == 0;
                (drawn, first_pass)
            });
        assert_eq!(tfl_geom.coord_scale, [2.0, 2.0]);
        assert_eq!(tfl_geom.num_media_triangles, 2);
        assert_eq!(tfl_geom.vertices.len(), (16 * 16 - 1) * 2 * 3);

        let tfl_verts = tfl_detail.vertices(&tfl_geom);
        let tfl_far = tfl_geom
            .corners
            .iter()
            .zip(&tfl_verts)
            .find(|(c, _)| (c.col, c.row) == (16, 16))
            .expect("TFL (16, 16) submesh corner")
            .1;
        assert_eq!(tfl_far.coords[0], m2_far.coords[0]);
        assert_eq!(tfl_far.coords[0], [-2.0, 2.0]);
    }
}
