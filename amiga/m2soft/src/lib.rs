//! A software renderer for the Apollo V4 port: the landscape drawn on the CPU as the client's
//! default ("software") sampling draws it, which reproduces the original 1.8.5 software renderer.
//!
//! What it copies from the client (docs/rendering.md, terrain.wgsl):
//! - geometry from `mandrake_view::landscape_mesh` (the LOD block triangles and the grid);
//! - texture coordinates interpolated affinely in screen space, per triangle;
//! - the two-texel filter on 2-pixel spans (`software_landscape_grad`);
//! - the original's painter's order, farthest triangle first (`DepthOrder::Painter`), or a depth
//!   buffer as the GPU draws (`DepthOrder::ZBuffer`), to compare against the client exactly.
//!
//! This first version uses f32 and favours being right over being fast; `fast` is the V4 path.

#![cfg_attr(target_arch = "m68k", feature(asm_experimental_arch))]

pub mod blend;
pub mod fast;
pub mod fog;
pub mod glow;
pub mod maggie;
pub mod marks;
pub mod models;
pub mod rain;
pub mod shade;
pub mod simplify;
pub mod sprites;
pub mod still;

use mandrake_tag::MeshTag;
use mandrake_tag::mesh::MeshLod;
use mandrake_view::camera::Mat4;
use mandrake_view::landscape_mesh::{GridPoint, grid_points, landscape_triangles};

/// The landscape ready to draw: grid, triangles and the shaded colour map.
pub struct Landscape {
    pub points: Vec<GridPoint>,
    pub triangles: Vec<[u32; 3]>,
    /// RGBA8 texels, `tex_w * tex_h`.
    pub texels: Vec<u8>,
    pub tex_w: u32,
    pub tex_h: u32,
    /// The map without the shadows painted into `texels`, and where they are: the Maggie tiles
    /// are kept on disk without them (`maggie::MaggieLandscape::with_cache`). None if nothing
    /// says what was painted; can be dropped once the tiles are made.
    pub bare: Option<Bare>,
}

/// See [`Landscape::bare`].
pub struct Bare {
    pub texels: mandrake_view::landscape::LandscapeTexels,
    pub painted: Vec<mandrake_view::landscape::PixelRect>,
}

impl Landscape {
    /// The landscape of a map from its mesh tag and its landscape `.256` tag (the client's
    /// texels, no water flags), with `shadows` (the scenery's static shadows) painted in.
    pub fn from_tags(
        mesh_data: &[u8],
        mesh: &MeshTag,
        dot256: &[u8],
        shadows: &[mandrake_view::landscape::ShadeOverlay<'_>],
    ) -> Result<Self, String> {
        Self::from_tags_with_shade(mesh_data, mesh, dot256, shadows, |_, _| {})
    }

    /// As `from_tags`, and gives `ground` the ground's shade levels (one byte a texel, a row
    /// `width` long, before the overlays) while they exist.
    pub fn from_tags_with_shade(
        mesh_data: &[u8],
        mesh: &MeshTag,
        dot256: &[u8],
        shadows: &[mandrake_view::landscape::ShadeOverlay<'_>],
        ground: impl FnOnce(&[u8], u32),
    ) -> Result<Self, String> {
        let lod = MeshLod::from_mesh_bytes(mesh_data, mesh.cell_width, mesh.cell_height);
        let tex = mandrake_tag::collection::TerrainTexture::from_dot256(
            dot256,
            mesh.submesh_w.into(),
            mesh.submesh_h.into(),
        )
        .map_err(|e| format!("landscape: {e}"))?;
        let lt = mandrake_view::landscape::LandscapeTexels::new(&tex, &mesh.landscape_shading);
        ground(lt.shade(), tex.width);
        let texels = lt.rgba(shadows);
        let painted = shadows
            .iter()
            .filter_map(|s| s.pixel_rect(tex.width, tex.height))
            .collect();
        let mut land = Self::new(mesh, lod.as_ref(), 0, texels, tex.width, tex.height);
        land.bare = Some(Bare {
            texels: lt,
            painted,
        });
        Ok(land)
    }

    /// `texels` as `LandscapeTexels::rgba` gives them; `mesh_flags` as the client's map media
    /// has them (0 for a map without water).
    pub fn new(
        mesh: &MeshTag,
        lod: Option<&MeshLod>,
        mesh_flags: u32,
        texels: Vec<u8>,
        tex_w: u32,
        tex_h: u32,
    ) -> Self {
        assert_eq!(texels.len(), (tex_w * tex_h * 4) as usize);
        Self {
            points: grid_points(mesh, 1.0, mesh_flags),
            triangles: landscape_triangles(mesh, lod)
                .into_iter()
                .map(|(t, _)| t)
                .collect(),
            texels,
            tex_w,
            tex_h,
            bare: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthOrder {
    /// The original engine's order: triangles sorted farthest first, no depth buffer.
    Painter,
    /// As the client's GPU draws: nearest wins per pixel (depth test `Less`).
    ZBuffer,
}

/// A 0x00RRGGBB frame.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    depth: Vec<f32>,
}

impl Frame {
    pub fn new(width: u32, height: u32) -> Self {
        let n = (width * height) as usize;
        Self {
            width,
            height,
            pixels: vec![0; n],
            depth: vec![f32::INFINITY; n],
        }
    }

    /// Drop the depth buffer, for painter's-order drawing (nothing to clear each frame).
    pub fn without_depth(mut self) -> Self {
        self.depth = Vec::new();
        self
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.depth.fill(f32::INFINITY);
    }

    /// Binary PPM (P6).
    pub fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.reserve(self.pixels.len() * 3);
        for p in &self.pixels {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        out
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ClipVertex {
    pub(crate) pos: [f32; 4],
    pub(crate) uv: [f32; 2],
}

/// Counts from one frame, for timing and checks.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub triangles_in: u32,
    pub triangles_drawn: u32,
    /// Fast path: triangles in tiles inside the frustum, and those left after the per-triangle
    /// culling (sorted and set up).
    pub triangles_tested: u32,
    pub triangles_sorted: u32,
    /// Fast path: spans (row pieces) filled.
    pub spans: u32,
    pub pixels: u64,
    /// Fast path on the 68k: CPU cycles spent culling and transforming the tiles, sorting, and
    /// setting up and drawing the triangles (0 elsewhere).
    pub cycles: [u32; 3],
    /// Fast path on the 68k: CPU cycles rasterising the fog's depths (inside the sorting's).
    pub fog_cycles: u32,
    /// Of those, the cycles and count of triangles clipped first (near plane or guard band).
    pub fog_clipped: [u32; 2],
}

/// Which AMMX unit the running core has. The 128-bit design took the 64-bit unit out: its
/// instructions no longer exist there, and the new ones do not before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Ammx {
    None = 1,
    Bits64,
    Bits128,
}

static AMMX: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// The core's number (`$DFF3EA`); 0 off the V4.
pub fn core_number() -> u16 {
    #[cfg(target_arch = "m68k")]
    // SAFETY: a SAGA register that is only read, with no side effects.
    unsafe {
        core::ptr::read_volatile(0xdf_f3ea as *const u16)
    }
    #[cfg(not(target_arch = "m68k"))]
    0
}

/// The unit of core `n`: 64-bit up to the first redesigned core (12934), 128-bit as documented
/// from 13012; those between are left alone.
fn ammx_of(n: u16) -> Ammx {
    match n {
        0 | 12934..=13011 => Ammx::None,
        1..=12933 => Ammx::Bits64,
        13012.. => Ammx::Bits128,
    }
}

/// The AMMX unit the kernels use.
#[inline]
pub fn ammx() -> Ammx {
    match AMMX.load(core::sync::atomic::Ordering::Relaxed) {
        1 => Ammx::None,
        2 => Ammx::Bits64,
        3 => Ammx::Bits128,
        _ => {
            let a = ammx_of(core_number());
            set_ammx(a);
            a
        }
    }
}

/// Overrides what the core's number says (`Ammx::None` for plain code, to compare).
pub fn set_ammx(a: Ammx) {
    AMMX.store(a as u8, core::sync::atomic::Ordering::Relaxed);
}

/// The 68080's cycle counter (CCC, about 99 MHz); 0 elsewhere.
#[inline]
pub fn cycle_count() -> u32 {
    #[cfg(target_arch = "m68k")]
    {
        let c: u32;
        // SAFETY: movec from CCC ($809) is readable in user mode on the 68080 and has no
        // side effects.
        unsafe { core::arch::asm!(".short 0x4e7a,0x0809", out("d0") c, options(nomem, nostack)) };
        c
    }
    #[cfg(not(target_arch = "m68k"))]
    0
}

pub fn draw_landscape(
    land: &Landscape,
    view_proj: &Mat4,
    order: DepthOrder,
    frame: &mut Frame,
) -> Stats {
    let m = &view_proj.cols;
    let clip: Vec<[f32; 4]> = land
        .points
        .iter()
        .map(|p| {
            let [x, y, z] = p.position;
            core::array::from_fn(|i| m[0][i] * x + m[1][i] * y + m[2][i] * z + m[3][i])
        })
        .collect();

    let mut stats = Stats {
        triangles_in: land.triangles.len() as u32,
        ..Stats::default()
    };
    // Sort key: the triangle's nearest corner (clip w is the view distance); farthest first.
    let mut todo: Vec<(f32, u32)> = Vec::with_capacity(land.triangles.len());
    for (i, t) in land.triangles.iter().enumerate() {
        let w = t.map(|v| clip[v as usize][3]);
        let z = t.map(|v| clip[v as usize][2]);
        if z.iter().zip(&w).all(|(z, w)| z > w) || w.iter().all(|w| *w <= 0.0) {
            continue; // beyond the far plane, or behind the eye
        }
        let x = t.map(|v| clip[v as usize][0]);
        let y = t.map(|v| clip[v as usize][1]);
        if (0..3).all(|k| x[k] > w[k])
            || (0..3).all(|k| x[k] < -w[k])
            || (0..3).all(|k| y[k] > w[k])
            || (0..3).all(|k| y[k] < -w[k])
        {
            continue; // wholly off one side of the screen
        }
        todo.push((w[0].min(w[1]).min(w[2]), i as u32));
    }
    if order == DepthOrder::Painter {
        todo.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
    for (_, i) in todo {
        let t = land.triangles[i as usize];
        let v = t.map(|k| ClipVertex {
            pos: clip[k as usize],
            uv: land.points[k as usize].uv,
        });
        let (corners, n) = clip_near(&v);
        let poly = &corners[..n];
        if poly.len() < 3 {
            continue;
        }
        let screen: Vec<[f32; 5]> = poly
            .iter()
            .map(|c| to_screen(c, frame.width, frame.height))
            .collect();
        // Front faces turn counter-clockwise in NDC (y up), so clockwise on screen (y down).
        let area = signed_area(&screen);
        if area >= 0.0 {
            continue;
        }
        stats.triangles_drawn += 1;
        // UV is affine in screen space over the whole (unclipped) triangle; take its plane from
        // the clipped polygon's first three corners, which lie in the same plane.
        let Some(plane) = UvPlane::new(&screen[0], &screen[1], &screen[2]) else {
            continue;
        };
        for k in 1..screen.len() - 1 {
            stats.pixels += raster(
                land,
                frame,
                order,
                &plane,
                [screen[0], screen[k], screen[k + 1]],
            );
        }
    }
    stats
}

/// Clip a triangle against the near plane (z >= 0 in a zero-to-one projection), as the GPU does.
/// The triangle clipped to the near plane: up to four corners, in the first `n` of the array (no
/// allocation: this runs for every triangle crossing the near plane).
pub(crate) fn clip_near(v: &[ClipVertex; 3]) -> ([ClipVertex; 4], usize) {
    let mut out = [v[0]; 4];
    let mut n = 0;
    let mut push = |c: ClipVertex| {
        out[n] = c;
        n += 1;
    };
    for i in 0..3 {
        let a = v[i];
        let b = v[(i + 1) % 3];
        let (da, db) = (a.pos[2], b.pos[2]);
        if da >= 0.0 {
            push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let pos: [f32; 4] = core::array::from_fn(|k| a.pos[k] + (b.pos[k] - a.pos[k]) * t);
            // The GPU interpolates uv*w and w linearly in clip space, then divides.
            let (wa, wb) = (a.pos[3], b.pos[3]);
            let uv =
                core::array::from_fn(|k| (a.uv[k] * wa * (1.0 - t) + b.uv[k] * wb * t) / pos[3]);
            push(ClipVertex { pos, uv });
        }
    }
    (out, n)
}

/// Screen x, y (pixels, y down), depth z/w, u, v.
pub(crate) fn to_screen(c: &ClipVertex, width: u32, height: u32) -> [f32; 5] {
    let inv = 1.0 / c.pos[3];
    [
        (c.pos[0] * inv + 1.0) * 0.5 * width as f32,
        (1.0 - c.pos[1] * inv) * 0.5 * height as f32,
        c.pos[2] * inv,
        c.uv[0],
        c.uv[1],
    ]
}

pub(crate) fn signed_area(p: &[[f32; 5]]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (q, r) = (p[i], p[(i + 1) % p.len()]);
        a += q[0] * r[1] - r[0] * q[1];
    }
    a * 0.5
}

/// u and v as planes over the screen: value = base + dx * x + dy * y.
struct UvPlane {
    base: [f32; 3],
    dx: [f32; 3],
    dy: [f32; 3],
}

impl UvPlane {
    fn new(a: &[f32; 5], b: &[f32; 5], c: &[f32; 5]) -> Option<Self> {
        let (e1x, e1y, e2x, e2y) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let det = e1x * e2y - e2x * e1y;
        if det.abs() < 1e-12 {
            return None;
        }
        let mut base = [0.0; 3];
        let mut dx = [0.0; 3];
        let mut dy = [0.0; 3];
        // components: 0 = depth, 1 = u, 2 = v
        for k in 0..3 {
            let (fa, fb, fc) = (a[2 + k], b[2 + k], c[2 + k]);
            let (d1, d2) = (fb - fa, fc - fa);
            dx[k] = (d1 * e2y - d2 * e1y) / det;
            dy[k] = (d2 * e1x - d1 * e2x) / det;
            base[k] = fa - dx[k] * a[0] - dy[k] * a[1];
        }
        Some(Self { base, dx, dy })
    }

    fn at(&self, k: usize, x: f32, y: f32) -> f32 {
        self.base[k] + self.dx[k] * x + self.dy[k] * y
    }
}

/// The software renderer's neighbour for each quarter-texel position (terrain.wgsl).
pub(crate) const NEIGHBOUR_DX: u32 = 0x9194_9464;
pub(crate) const NEIGHBOUR_DY: u32 = 0x6a95_5401;

fn raster(
    land: &Landscape,
    f: &mut Frame,
    order: DepthOrder,
    plane: &UvPlane,
    t: [[f32; 5]; 3],
) -> u64 {
    // Order the corners clockwise on screen is already given (area < 0); use edge functions with
    // the top-left rule over pixel centres.
    let (w, h) = (f.width as i32, f.height as i32);
    let min_x = t
        .iter()
        .map(|p| p[0])
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as i32;
    let max_x = t
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(w as f32) as i32;
    let min_y = t
        .iter()
        .map(|p| p[1])
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as i32;
    let max_y = t
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(h as f32) as i32;
    if min_x >= max_x || min_y >= max_y {
        return 0;
    }
    // Edge i runs from corner i to i+1; for a clockwise (screen) triangle the inside is where
    // every edge function is <= 0 with this sign convention; flip to make inside positive.
    let edge = |a: [f32; 5], b: [f32; 5]| {
        let (ex, ey) = (b[0] - a[0], b[1] - a[1]);
        // top-left rule (y down, inside on the right of a->b in screen space): an edge owns its
        // pixels if it is a top edge (horizontal, going right... mirrored here) or a left edge.
        let top_left = (ey == 0.0 && ex < 0.0) || ey > 0.0;
        (a, ex, ey, top_left)
    };
    let edges = [edge(t[0], t[1]), edge(t[1], t[2]), edge(t[2], t[0])];
    let (tw, th) = (land.tex_w as i32, land.tex_h as i32);
    let mut n = 0;
    for py in min_y..max_y {
        let cy = py as f32 + 0.5;
        for px in min_x..max_x {
            let cx = px as f32 + 0.5;
            let inside = edges.iter().all(|&(a, ex, ey, tl)| {
                let e = ex * (cy - a[1]) - ey * (cx - a[0]);
                e < 0.0 || (e == 0.0 && tl)
            });
            if !inside {
                continue;
            }
            let idx = (py * w + px) as usize;
            if order == DepthOrder::ZBuffer {
                let z = plane.at(0, cx, cy);
                if z >= f.depth[idx] {
                    continue;
                }
                f.depth[idx] = z;
            }
            // terrain.wgsl: uv at the 2-pixel span's left edge, half a pixel up.
            let sx = (px & !1) as f32;
            let sy = py as f32;
            let tu = plane.at(1, sx, sy) * tw as f32;
            let tv = plane.at(2, sx, sy) * th as f32;
            let (fu, fv) = (tu.floor(), tv.floor());
            let (ix, iy) = (fu as i32, fv as i32);
            let qx = ((tu - fu) * 4.0) as u32 & 3;
            let qy = ((tv - fv) * 4.0) as u32 & 3;
            let shift = (qy * 4 + qx) * 2;
            let nx = ((NEIGHBOUR_DX >> shift) & 3) as i32 - 1;
            let ny = ((NEIGHBOUR_DY >> shift) & 3) as i32 - 1;
            let at = |x: i32, y: i32| {
                let o = ((y.clamp(0, th - 1) * tw + x.clamp(0, tw - 1)) * 4) as usize;
                &land.texels[o..o + 3]
            };
            let (a, b) = (at(ix, iy), at(ix + nx, iy + ny));
            let mix = |k: usize| (u32::from(a[k]) + u32::from(b[k]) + 1) >> 1;
            f.pixels[idx] = mix(0) << 16 | mix(1) << 8 | mix(2);
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_cores_ammx_units() {
        let of = |n| super::ammx_of(n);
        assert_eq!([of(0), of(12934), of(13011)], [super::Ammx::None; 3]);
        assert_eq!([of(12846), of(12900), of(12933)], [super::Ammx::Bits64; 3]);
        assert_eq!([of(13012), of(13083)], [super::Ammx::Bits128; 2]);
    }
}
