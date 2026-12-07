//! The landscape renderer's fast path, for the 68080. Same picture as `draw_landscape` (the
//! reference) within rounding, but:
//! - triangles are grouped in tiles of 8x8 cells with bounding boxes; only tiles inside the view
//!   frustum are looked at, and each grid vertex is transformed at most once a frame;
//! - triangles are filled as scanline spans by walking their edges, not by testing every pixel of
//!   their bounding box;
//! - the inner loop is integer: 16.16 texture coordinates stepped once per 2-pixel pair (the
//!   original's span width), texels packed as 0x00RRGGBB, the two-texel average done on all three
//!   channels at once.
//!
//! Painter's order only (the original's): no depth buffer.

use core::ops::Range;

use mandrake_view::camera::Mat4;

use crate::{ClipVertex, Frame, Landscape, Stats, clip_near, signed_area, to_screen};

const TILE: u32 = 8;

/// Tiles and packed texels, built once per map.
pub struct FastLandscape {
    tiles: Vec<Tile>,
    tris: Vec<[u32; 3]>,
    texels: Vec<u32>,
    tex_w: i32,
    tex_h: i32,
    /// The 16 (quarter-texel x, y) positions' neighbour, as a texel offset pair.
    neighbour: [(i32, i32); 16],
}

struct Tile {
    tris: Range<u32>,
    min: [f32; 3],
    max: [f32; 3],
}

/// Per-frame scratch, kept between frames to avoid allocating.
#[derive(Default)]
pub struct Scratch {
    clip: Vec<[f32; 4]>,
    stamp: Vec<u32>,
    frame_no: u32,
    todo: Vec<(f32, u32)>,
}

impl FastLandscape {
    pub fn new(land: &Landscape, cell_cols: u32, cell_rows: u32) -> Self {
        let vw = cell_cols + 1;
        let tiles_x = cell_cols.div_ceil(TILE);
        let tiles_y = cell_rows.div_ceil(TILE);
        let mut buckets: Vec<Vec<[u32; 3]>> = vec![Vec::new(); (tiles_x * tiles_y) as usize];
        for t in &land.triangles {
            // The triangle's first corner decides its tile (all corners are in one 2x2 block).
            let (c, r) = (t[0] % vw, t[0] / vw);
            let (c, r) = (c.min(cell_cols - 1), r.min(cell_rows - 1));
            buckets[((r / TILE) * tiles_x + c / TILE) as usize].push(*t);
        }
        let mut tris = Vec::with_capacity(land.triangles.len());
        let mut tiles = Vec::with_capacity(buckets.len());
        for b in buckets {
            if b.is_empty() {
                continue;
            }
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            for v in b.iter().flatten() {
                let p = land.points[*v as usize].position;
                for k in 0..3 {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
            let start = tris.len() as u32;
            tris.extend_from_slice(&b);
            tiles.push(Tile {
                tris: start..tris.len() as u32,
                min,
                max,
            });
        }
        let texels = land
            .texels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]))
            .collect();
        let neighbour = core::array::from_fn(|i| {
            let shift = (i * 2) as u32;
            (
                ((crate::NEIGHBOUR_DX >> shift) & 3) as i32 - 1,
                ((crate::NEIGHBOUR_DY >> shift) & 3) as i32 - 1,
            )
        });
        Self {
            tiles,
            tris,
            texels,
            tex_w: land.tex_w as i32,
            tex_h: land.tex_h as i32,
            neighbour,
        }
    }
}

/// The six frustum planes (a, b, c, d: inside when a x + b y + c z + d >= 0) of a zero-to-one
/// depth projection.
fn frustum(m: &Mat4) -> [[f32; 4]; 6] {
    let row = |i: usize| [m.cols[0][i], m.cols[1][i], m.cols[2][i], m.cols[3][i]];
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|k| a[k] + b[k]);
    let sub = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|k| a[k] - b[k]);
    [
        add(r3, r0),
        sub(r3, r0),
        add(r3, r1),
        sub(r3, r1),
        r2,
        sub(r3, r2),
    ]
}

fn box_outside(planes: &[[f32; 4]; 6], min: [f32; 3], max: [f32; 3]) -> bool {
    planes.iter().any(|p| {
        // The box corner furthest along the plane's normal.
        let x = if p[0] >= 0.0 { max[0] } else { min[0] };
        let y = if p[1] >= 0.0 { max[1] } else { min[1] };
        let z = if p[2] >= 0.0 { max[2] } else { min[2] };
        p[0] * x + p[1] * y + p[2] * z + p[3] < 0.0
    })
}

pub fn draw_landscape_fast(
    land: &Landscape,
    fast: &FastLandscape,
    view_proj: &Mat4,
    scratch: &mut Scratch,
    frame: &mut Frame,
) -> Stats {
    let m = &view_proj.cols;
    let planes = frustum(view_proj);
    if scratch.stamp.len() != land.points.len() {
        scratch.stamp = vec![0; land.points.len()];
        scratch.clip = vec![[0.0; 4]; land.points.len()];
        scratch.frame_no = 0;
    }
    scratch.frame_no = scratch.frame_no.wrapping_add(1).max(1);
    let stamp_now = scratch.frame_no;
    scratch.todo.clear();
    let mut stats = Stats {
        triangles_in: fast.tris.len() as u32,
        ..Stats::default()
    };

    for tile in &fast.tiles {
        if box_outside(&planes, tile.min, tile.max) {
            continue;
        }
        for ti in tile.tris.clone() {
            let t = fast.tris[ti as usize];
            let mut w = [0.0f32; 3];
            let mut cl = [[0.0f32; 4]; 3];
            for (k, &v) in t.iter().enumerate() {
                let v = v as usize;
                if scratch.stamp[v] != stamp_now {
                    let [x, y, z] = land.points[v].position;
                    scratch.clip[v] =
                        core::array::from_fn(|i| m[0][i] * x + m[1][i] * y + m[2][i] * z + m[3][i]);
                    scratch.stamp[v] = stamp_now;
                }
                cl[k] = scratch.clip[v];
                w[k] = cl[k][3];
            }
            if (0..3).all(|k| cl[k][2] > w[k])
                || (0..3).all(|k| w[k] <= 0.0)
                || (0..3).all(|k| cl[k][0] > w[k])
                || (0..3).all(|k| cl[k][0] < -w[k])
                || (0..3).all(|k| cl[k][1] > w[k])
                || (0..3).all(|k| cl[k][1] < -w[k])
            {
                continue;
            }
            scratch.todo.push((w[0].min(w[1]).min(w[2]), ti));
        }
    }
    // Farthest first (the original's painter's order).
    scratch.todo.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));

    let todo = core::mem::take(&mut scratch.todo);
    for &(_, ti) in &todo {
        let t = fast.tris[ti as usize];
        let v = t.map(|k| ClipVertex {
            pos: scratch.clip[k as usize],
            uv: land.points[k as usize].uv,
        });
        let poly = clip_near(&v);
        if poly.len() < 3 {
            continue;
        }
        let mut screen = [[0.0f32; 5]; 4];
        for (s, c) in screen.iter_mut().zip(&poly) {
            *s = to_screen(c, frame);
        }
        let screen = &screen[..poly.len()];
        if signed_area(screen) >= 0.0 {
            continue;
        }
        let Some(uv) = UvGrad::new(fast, &screen[0], &screen[1], &screen[2]) else {
            continue;
        };
        stats.triangles_drawn += 1;
        for k in 1..screen.len() - 1 {
            stats.pixels += fill(fast, frame, &uv, [screen[0], screen[k], screen[k + 1]]);
        }
    }
    scratch.todo = todo;
    stats
}

/// Texture position in texels as planes over the screen.
struct UvGrad {
    u0: f32,
    dudx: f32,
    dudy: f32,
    v0: f32,
    dvdx: f32,
    dvdy: f32,
}

impl UvGrad {
    fn new(f: &FastLandscape, a: &[f32; 5], b: &[f32; 5], c: &[f32; 5]) -> Option<Self> {
        let (e1x, e1y, e2x, e2y) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let det = e1x * e2y - e2x * e1y;
        if det.abs() < 1e-12 {
            return None;
        }
        let plane = |fa: f32, fb: f32, fc: f32, scale: f32| {
            let (d1, d2) = ((fb - fa) * scale, (fc - fa) * scale);
            let dx = (d1 * e2y - d2 * e1y) / det;
            let dy = (d2 * e1x - d1 * e2x) / det;
            (fa * scale - dx * a[0] - dy * a[1], dx, dy)
        };
        let (u0, dudx, dudy) = plane(a[3], b[3], c[3], f.tex_w as f32);
        let (v0, dvdx, dvdy) = plane(a[4], b[4], c[4], f.tex_h as f32);
        Some(Self {
            u0,
            dudx,
            dudy,
            v0,
            dvdx,
            dvdy,
        })
    }
}

/// Fill one screen triangle (corners clockwise on screen) as spans; pixel centres at +0.5, a
/// pixel is drawn when its centre is in [left edge, right edge) and [top, bottom).
fn fill(f: &FastLandscape, frame: &mut Frame, uv: &UvGrad, t: [[f32; 5]; 3]) -> u64 {
    let mut p = [(t[0][0], t[0][1]), (t[1][0], t[1][1]), (t[2][0], t[2][1])];
    p.sort_by(|a, b| a.1.total_cmp(&b.1));
    let [(x0, y0), (x1, y1), (x2, y2)] = p;
    let (w, h) = (frame.width as i32, frame.height as i32);
    let y_start = ((y0 - 0.5).ceil() as i32).max(0);
    let y_end = ((y2 - 0.5).ceil() as i32).min(h);
    if y_start >= y_end || y2 - y0 <= 0.0 {
        return 0;
    }
    let long = (x2 - x0) / (y2 - y0);
    // Is the long edge (0->2) on the left? Compare it with corner 1 at corner 1's height.
    let long_at_1 = x0 + long * (y1 - y0);
    let long_left = long_at_1 < x1;
    let (tw, th) = (f.tex_w - 1, f.tex_h - 1);
    let mut n = 0u64;
    for py in y_start..y_end {
        let yc = py as f32 + 0.5;
        let xl_long = x0 + long * (yc - y0);
        let x_short = if yc < y1 {
            if y1 - y0 <= 0.0 {
                x1
            } else {
                x0 + (x1 - x0) * (yc - y0) / (y1 - y0)
            }
        } else if y2 - y1 <= 0.0 {
            x1
        } else {
            x1 + (x2 - x1) * (yc - y1) / (y2 - y1)
        };
        let (xl, xr) = if long_left {
            (xl_long, x_short)
        } else {
            (x_short, xl_long)
        };
        let xs = ((xl - 0.5).ceil() as i32).max(0);
        let xe = ((xr - 0.5).ceil() as i32).min(w);
        if xs >= xe {
            continue;
        }
        // terrain.wgsl samples at the 2-pixel span's left edge, half a pixel up: (x & !1, y).
        let sx = xs & !1;
        let sy = py as f32;
        let mut u = ((uv.u0 + uv.dudx * sx as f32 + uv.dudy * sy) * 65536.0) as i32;
        let mut v = ((uv.v0 + uv.dvdx * sx as f32 + uv.dvdy * sy) * 65536.0) as i32;
        let du = (uv.dudx * 2.0 * 65536.0) as i32;
        let dv = (uv.dvdx * 2.0 * 65536.0) as i32;
        let row = (py * w) as usize;
        let mut px = sx;
        while px < xe {
            let ix = u >> 16;
            let iy = v >> 16;
            let q = (((v >> 14) & 3) * 4 + ((u >> 14) & 3)) as usize;
            let (nx, ny) = f.neighbour[q];
            let a = f.texels[(iy.clamp(0, th) * f.tex_w + ix.clamp(0, tw)) as usize];
            let b = f.texels[((iy + ny).clamp(0, th) * f.tex_w + (ix + nx).clamp(0, tw)) as usize];
            // Per-channel (a + b + 1) / 2, all three channels at once.
            let c = (a | b) - (((a ^ b) & 0x00fe_fefe) >> 1);
            if px >= xs {
                frame.pixels[row + px as usize] = c;
                n += 1;
            }
            if px + 1 < xe {
                frame.pixels[row + px as usize + 1] = c;
                n += 1;
            }
            px += 2;
            u = u.wrapping_add(du);
            v = v.wrapping_add(dv);
        }
    }
    n
}
