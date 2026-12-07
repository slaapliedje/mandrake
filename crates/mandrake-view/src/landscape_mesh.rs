//! The landscape's triangles and grid as the engine builds them, with no GPU types: shared by
//! mandrake-render's terrain mesh and by software renderers (the Apollo V4 port in `amiga/`).

use mandrake_tag::mesh::{
    LOD_CELL_DRAWN_SHIFT, LOD_EDGE_SUBDIVIDED_MASK, LOD_MEDIA_SHIFT, MeshLod,
};

/// A grid vertex: its position (1 unit = `cell_size`, X mirrored as the client draws it), its
/// texture coordinate over the whole landscape, and the cell's flags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridPoint {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub cell_flags: u16,
}

/// The `(cell_width + 1) x (cell_height + 1)` landscape grid, row by row.
pub fn grid_points(
    mesh: &mandrake_tag::MeshTag,
    cell_size: f32,
    mesh_flags: u32,
) -> Vec<GridPoint> {
    let cols = u32::from(mesh.cell_width);
    let rows = u32::from(mesh.cell_height);
    let (vw, vh) = (cols + 1, rows + 1);
    let half_w = f32::from(mesh.cell_width) * cell_size * 0.5;
    let half_d = f32::from(mesh.cell_height) * cell_size * 0.5;
    let mut out = Vec::with_capacity((vw * vh) as usize);
    for r in 0..vh {
        for c in 0..vw {
            let cx = (c as usize).min(mesh.cell_width as usize - 1);
            let cy = (r as usize).min(mesh.cell_height as usize - 1);
            let cell = mesh.cell_at(cx, cy).copied().unwrap_or_default();
            let y = f32::from(crate::media::mesh_vertex_height(
                cell.physical_height,
                cell.media_height,
                cell.flags,
                cell.model_index,
                mesh_flags,
            )) / 512.0;
            out.push(GridPoint {
                position: [
                    half_w - c as f32 * cell_size,
                    y,
                    r as f32 * cell_size - half_d,
                ],
                uv: [c as f32 / cols as f32, r as f32 / rows as f32],
                cell_flags: cell.flags,
            });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodTriangle {
    pub corners: [(u32, u32); 3],
    pub media: bool,
}

pub const LOD_FAN_SIDES: [[(u32, u32); 4]; 4] = [
    [(1, 1), (2, 0), (1, 0), (0, 0)],
    [(1, 1), (2, 2), (2, 1), (2, 0)],
    [(1, 1), (0, 2), (1, 2), (2, 2)],
    [(1, 1), (0, 0), (0, 1), (0, 2)],
];

pub fn lod_block_triangles(word: u16, col: u32, row: u32) -> Vec<LodTriangle> {
    let bit = |b: u32| u32::from(word) >> b & 1 != 0;
    let tri = |corners: [(u32, u32); 3], media_bit: u32| LodTriangle {
        corners,
        media: bit(media_bit),
    };
    if word & LOD_EDGE_SUBDIVIDED_MASK == 0 {
        let v = if block_diagonal(col, row) == 0 {
            [(2, 2), (2, 0), (0, 0), (0, 2)]
        } else {
            [(2, 0), (0, 0), (0, 2), (2, 2)]
        };
        return vec![
            tri([v[0], v[1], v[2]], LOD_MEDIA_SHIFT),
            tri([v[2], v[3], v[0]], LOD_MEDIA_SHIFT),
        ];
    }
    let mut out = Vec::with_capacity(8);
    for (s, [c, a, mid, b]) in LOD_FAN_SIDES.iter().copied().enumerate() {
        let s = s as u32;
        if bit(s) {
            if bit(LOD_CELL_DRAWN_SHIFT + ((s + 1) & 3)) {
                out.push(tri([c, a, mid], LOD_MEDIA_SHIFT + 1 + 2 * s));
            }
            if bit(LOD_CELL_DRAWN_SHIFT + s) {
                out.push(tri([c, mid, b], LOD_MEDIA_SHIFT + 2 * s));
            }
        } else {
            out.push(tri([c, a, b], LOD_MEDIA_SHIFT + 2 * s));
        }
    }
    out
}

pub fn block_diagonal(col: u32, row: u32) -> u32 {
    ((row ^ col) >> 1) & 1
}

pub fn block_word(mesh: &mandrake_tag::MeshTag, lod: Option<&MeshLod>, col: u32, row: u32) -> u16 {
    lod.and_then(|l| l.word((col / 2) as usize, (row / 2) as usize))
        .unwrap_or_else(|| {
            let f = |dc: u32, dr: u32| {
                mesh.cell_at((col + dc) as usize, (row + dr) as usize)
                    .map_or(0, |c| c.flags)
            };
            0x00ff
                | mandrake_tag::mesh::lod_media_bits_from_cells(f(0, 0), f(1, 0), f(1, 1), f(0, 1))
        })
}

pub fn block_triangles(
    mesh: &mandrake_tag::MeshTag,
    lod: Option<&MeshLod>,
    col: u32,
    row: u32,
) -> impl Iterator<Item = ([(u32, u32); 3], bool)> {
    lod_block_triangles(block_word(mesh, lod, col, row), col, row)
        .into_iter()
        .map(move |t| (t.corners.map(|(dc, dr)| (col + dc, row + dr)), t.media))
}

pub fn landscape_triangles(
    mesh: &mandrake_tag::MeshTag,
    lod: Option<&MeshLod>,
) -> Vec<([u32; 3], bool)> {
    let (cols, rows) = (u32::from(mesh.cell_width), u32::from(mesh.cell_height));
    let vw = cols + 1;
    let mut out = Vec::with_capacity((cols * rows * 2) as usize);
    for by in 0..rows / 2 {
        for bx in 0..cols / 2 {
            let word = block_word(mesh, lod, 2 * bx, 2 * by);
            out.extend(wound_block_triangles(word, 2 * bx, 2 * by, vw));
        }
    }
    out
}

pub fn wound_block_triangles(
    word: u16,
    col: u32,
    row: u32,
    vw: u32,
) -> impl Iterator<Item = ([u32; 3], bool)> {
    lod_block_triangles(word, col, row)
        .into_iter()
        .map(move |t| {
            let p = t.corners.map(|(dc, dr)| (col + dc, row + dr));
            let turn = |a: (u32, u32), b: (u32, u32), c: (u32, u32)| {
                let (ax, ay) = (a.0 as i64, a.1 as i64);
                (b.0 as i64 - ax) * (c.1 as i64 - ay) - (b.1 as i64 - ay) * (c.0 as i64 - ax)
            };
            let p = if turn(p[0], p[1], p[2]) < 0 {
                [p[0], p[2], p[1]]
            } else {
                p
            };
            (p.map(|(c, r)| r * vw + c), t.media)
        })
}
