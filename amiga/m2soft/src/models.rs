//! 3D models (the map's houses, walls, bridges...) drawn over the landscape with Maggie: the
//! triangles the PC client's model meshes are built from (`mandrake_view::model::
//! build_model_geometry`), their bitmaps packed into DXT1 pages as the sprites' are, one span a
//! row with a 16-bit depth buffer. The original's own back-face rule decides which surfaces are
//! drawn (`EngineSurface::faces`, the eye in the model's geometry space). Each span's ends are
//! perspective-correct, affine between them (Maggie steps linearly).
//!
//! The depth buffer is cleared only over the rows the models cover; the sprites test against it
//! there (`depth_band`), so units go behind houses.
//!
//! An instance's mesh can be changed or hidden (`set_mesh`): animated models show one mesh a
//! frame.
//!
//! Not yet: category-2 surfaces (drawn under the landscape, seen only through translucent
//! water), translucent surfaces, animated materials, model shading and tints, and the
//! landscape hiding models.

use mandrake_tag::model::GEOMETRY_SURFACE_CATEGORY_2;
use mandrake_view::camera::Mat4;
use mandrake_view::model::{ModelGroup, ModelVertex};
use mandrake_view::model_surfaces::EngineGeometry;

use crate::fast::Frame16;
use crate::sprites::SpritePages;
use crate::{ClipVertex, clip_near, to_screen};

/// One model's geometry, as `build_model_geometry` gives it, and the image (in the scene's image
/// list) of each group's bitmap.
pub struct MeshInput<'a> {
    pub vertices: &'a [ModelVertex],
    pub indices: &'a [u32],
    pub groups: &'a [ModelGroup],
    pub group_images: &'a [Option<u32>],
    pub engine: &'a EngineGeometry,
}

struct Tri {
    /// First of its three vertices (they are consecutive).
    first: u32,
    image: u32,
    surface: u32,
}

struct Surface {
    normal: [f32; 3],
    distance: f32,
    two_sided: bool,
}

struct Mesh {
    pos: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    tris: Vec<Tri>,
    surfaces: Vec<Surface>,
    origin: [f32; 3],
    centre: [f32; 3],
    radius: f32,
}

struct Instance {
    mesh: u32,
    /// Drawn (an animated model can be hidden, or missing its frame's mesh).
    shown: bool,
    m: [[f32; 4]; 4],
    /// The inverse of the matrix's rotation part (rows), for the eye in model space.
    inv: [[f32; 3]; 3],
    centre: [f32; 3],
    radius: f32,
}

/// Counts from one frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModelStats {
    pub instances: u32,
    pub triangles: u32,
    pub spans: u32,
    /// CPU cycles (the 68080's counter; 0 elsewhere): culling and transforming, clearing the
    /// depth, the triangles.
    pub cycles: [u32; 3],
}

/// The map's models, their textures and the depth buffer.
pub struct ModelScene {
    meshes: Vec<Mesh>,
    instances: Vec<Instance>,
    pages: SpritePages,
    depth: Vec<u16>,
    depth_base: usize,
    width: u32,
    /// This frame: the rows whose depth is cleared (`start..end`), and the depth scale.
    band: (u32, u32),
    w_near: f32,
    // Scratch: the visible instances' clip-space vertices, and their screen x, y and 1/w (w 0
    // when behind the near plane).
    clip: Vec<[f32; 4]>,
    screen: Vec<[f32; 3]>,
    /// Per row, the columns whose depth was written last frame (start, end): only those are
    /// cleared again; the rest stays 0xFFFF.
    dirty: Vec<(u16, u16)>,
}

/// Nearer than this (in clip w) nothing is drawn.
const MIN_W: f32 = 34.0 / 512.0;
const DEPTH_MAX: f32 = 65535.0;

#[inline(always)]
fn mul_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 4] {
    // Written out, the four rows interleaved, so the FPU's multiplies overlap.
    let (x, y, z) = (p[0], p[1], p[2]);
    let (a, b, c, d) = (m[0][0] * x, m[0][1] * x, m[0][2] * x, m[0][3] * x);
    let (a, b, c, d) = (
        a + m[1][0] * y,
        b + m[1][1] * y,
        c + m[1][2] * y,
        d + m[1][3] * y,
    );
    let (a, b, c, d) = (
        a + m[2][0] * z,
        b + m[2][1] * z,
        c + m[2][2] * z,
        d + m[2][3] * z,
    );
    [a + m[3][0], b + m[3][1], c + m[3][2], d + m[3][3]]
}

/// `a * b`, column-major (`a` applied last).
fn mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    core::array::from_fn(|c| core::array::from_fn(|r| (0..4).map(|k| a[k][r] * b[c][k]).sum()))
}

/// The inverse of a 3x3 matrix given as columns, as rows.
fn invert3(m: &[[f32; 4]; 4]) -> [[f32; 3]; 3] {
    let a = |r: usize, c: usize| m[c][r];
    let cof =
        |r0: usize, r1: usize, c0: usize, c1: usize| a(r0, c0) * a(r1, c1) - a(r0, c1) * a(r1, c0);
    let det = a(0, 0) * cof(1, 2, 1, 2) - a(0, 1) * cof(1, 2, 0, 2) + a(0, 2) * cof(1, 2, 0, 1);
    let k = if det.abs() > 1e-12 { 1.0 / det } else { 0.0 };
    [
        [
            cof(1, 2, 1, 2) * k,
            -cof(0, 2, 1, 2) * k,
            cof(0, 1, 1, 2) * k,
        ],
        [
            -cof(1, 2, 0, 2) * k,
            cof(0, 2, 0, 2) * k,
            -cof(0, 1, 0, 2) * k,
        ],
        [
            cof(1, 2, 0, 1) * k,
            -cof(0, 2, 0, 1) * k,
            cof(0, 1, 0, 1) * k,
        ],
    ]
}

/// The view frustum's planes (inward, normalised) from a zero-to-one view-projection.
fn planes(vp: &Mat4) -> [[f32; 4]; 6] {
    let c = &vp.cols;
    let row = |i: usize| [c[0][i], c[1][i], c[2][i], c[3][i]];
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add = |a: [f32; 4], b: [f32; 4], s: f32| -> [f32; 4] {
        core::array::from_fn(|k| a[k] + s * b[k])
    };
    let mut p = [
        add(r3, r0, 1.0),
        add(r3, r0, -1.0),
        add(r3, r1, 1.0),
        add(r3, r1, -1.0),
        r2,
        add(r3, r2, -1.0),
    ];
    for q in &mut p {
        let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt().max(1e-12);
        for v in q.iter_mut() {
            *v /= l;
        }
    }
    p
}

impl ModelScene {
    /// `images`: RGBA bitmaps (alpha under 128 transparent); `meshes`; `instances`: a mesh and
    /// its model matrix (column-major, as the client's); `width`: the frame's.
    pub fn new(
        images: &[(u32, u32, &[u8])],
        meshes: &[MeshInput<'_>],
        instances: &[(u32, [[f32; 4]; 4])],
        width: u32,
        height: u32,
        cache_dir: Option<&std::path::Path>,
    ) -> Self {
        let pages = SpritePages::build(images, (0..images.len() as u32).collect(), cache_dir);
        let meshes: Vec<Mesh> = meshes.iter().map(build_mesh).collect();
        let mut instances: Vec<Instance> = instances
            .iter()
            .map(|&(mesh, m)| Instance {
                mesh,
                shown: false,
                m,
                inv: invert3(&m),
                centre: [0.0; 3],
                radius: 0.0,
            })
            .collect();
        for inst in &mut instances {
            place(inst, &meshes, Some(inst.mesh));
        }
        let mut depth = vec![0xffffu16; (width * height) as usize + 32];
        let depth_base = depth.as_ptr().align_offset(64).min(31);
        depth.truncate((width * height) as usize + depth_base);
        Self {
            meshes,
            instances,
            pages,
            depth,
            depth_base,
            width,
            band: (0, 0),
            w_near: MIN_W,
            clip: Vec::new(),
            screen: Vec::new(),
            dirty: vec![(u16::MAX, 0); height as usize],
        }
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Show instance `i` (in `new`'s order) with mesh `mesh`, or hide it (`None`): an animated
    /// model's frame.
    pub fn set_mesh(&mut self, i: usize, mesh: Option<u32>) {
        if let Some(inst) = self.instances.get_mut(i)
            && (inst.shown != mesh.is_some() || mesh.is_some_and(|m| m != inst.mesh))
        {
            place(inst, &self.meshes, mesh);
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages.page_count()
    }

    pub fn pages_from_cache(&self) -> bool {
        self.pages.from_cache
    }

    /// The rows the depth buffer was cleared over this frame, and how to turn a clip w into a
    /// depth value there: what the sprites test against.
    pub fn depth_band(&mut self) -> Option<DepthBand<'_>> {
        let (start, end) = self.band;
        (start < end).then(|| DepthBand {
            rows: start..end,
            w_near: self.w_near,
            width: self.width,
            depth: &mut self.depth[self.depth_base..],
        })
    }

    /// Draw the models over `frame` (its view window); `eye` is the camera's world position.
    pub fn draw(&mut self, frame: &mut Frame16, vp: &Mat4, eye: [f32; 3]) -> ModelStats {
        let mut stats = ModelStats::default();
        self.band = (0, 0);
        let (fw, fh) = (frame.width, frame.height);
        if fw != self.width || (fw * fh) as usize > self.depth.len() - self.depth_base {
            return stats;
        }
        let pl = planes(vp);
        let visible: Vec<usize> = (0..self.instances.len())
            .filter(|&i| {
                let inst = &self.instances[i];
                inst.shown
                    && pl.iter().all(|q| {
                        q[0] * inst.centre[0] + q[1] * inst.centre[1] + q[2] * inst.centre[2] + q[3]
                            >= -inst.radius
                    })
            })
            .collect();
        if visible.is_empty() {
            return stats;
        }
        // The depth scale: from the nearest visible model to infinity.
        let fwd = pl[4];
        let mut w_near = f32::INFINITY;
        for &i in &visible {
            let inst = &self.instances[i];
            let d = fwd[0] * inst.centre[0]
                + fwd[1] * inst.centre[1]
                + fwd[2] * inst.centre[2]
                + fwd[3];
            w_near = w_near.min(d - inst.radius);
        }
        self.w_near = w_near.max(MIN_W);
        // The triangles facing the eye (the original's surface planes, with the eye in each
        // model's geometry space), their corners transformed, and the rows they cover. Model
        // corners are not shared between triangles, so back faces cost nothing past their test.
        let c0 = crate::cycle_count();
        let mut front: Vec<(usize, usize)> = Vec::new();
        self.clip.clear();
        self.screen.clear();
        let (sw, sh) = (fw as f32 * 0.5, fh as f32 * 0.5);
        let (mut y0, mut y1) = (fh as f32, 0.0f32);
        for &i in &visible {
            let inst = &self.instances[i];
            let mesh = &self.meshes[inst.mesh as usize];
            let mvp = mul(&vp.cols, &inst.m);
            let d = [
                eye[0] - inst.m[3][0],
                eye[1] - inst.m[3][1],
                eye[2] - inst.m[3][2],
            ];
            let r = &inst.inv;
            let e: [f32; 3] =
                core::array::from_fn(|k| r[k][0] * d[0] + r[k][1] * d[1] + r[k][2] * d[2]);
            let eg = [
                e[2] * 512.0 + mesh.origin[0],
                e[0] * 512.0 + mesh.origin[1],
                e[1] * 512.0 + mesh.origin[2],
            ];
            stats.instances += 1;
            for (ti, t) in mesh.tris.iter().enumerate() {
                let s = &mesh.surfaces[t.surface as usize];
                let side =
                    s.normal[0] * eg[0] + s.normal[1] * eg[1] + s.normal[2] * eg[2] + s.distance;
                if side <= 0.0 && !s.two_sided {
                    continue;
                }
                let j = t.first as usize;
                for &p in &mesh.pos[j..j + 3] {
                    let c = mul_point(&mvp, p);
                    if c[3] > MIN_W && c[2] >= 0.0 {
                        let q = 1.0 / c[3];
                        let y = (1.0 - c[1] * q) * sh;
                        y0 = y0.min(y);
                        y1 = y1.max(y);
                        self.screen.push([(c[0] * q + 1.0) * sw, y, q]);
                    } else {
                        (y0, y1) = (0.0, fh as f32);
                        self.screen.push([0.0; 3]);
                    }
                    self.clip.push(c);
                }
                front.push((i, ti));
            }
        }
        let band = (
            y0.floor().clamp(0.0, fh as f32) as u32,
            (y1.ceil() + 1.0).clamp(0.0, fh as f32) as u32,
        );
        if band.0 >= band.1 {
            return stats;
        }
        self.band = band;
        let c1 = crate::cycle_count();
        let depth = &mut self.depth[self.depth_base..];
        for (y, r) in self.dirty.iter_mut().enumerate() {
            if r.1 > r.0 {
                let at = y * fw as usize;
                depth[at + usize::from(r.0)..at + usize::from(r.1)].fill(0xffff);
            }
            *r = (u16::MAX, 0);
        }
        let c2 = crate::cycle_count();
        let mut sp = Spans::begin(frame, depth, &mut self.dirty, &self.pages, self.w_near);
        for (n, &(i, ti)) in front.iter().enumerate() {
            let inst = &self.instances[i];
            let mesh = &self.meshes[inst.mesh as usize];
            let t = &mesh.tris[ti];
            let j = t.first as usize;
            let k0 = 3 * n;
            let (a, b, c) = (&self.screen[k0], &self.screen[k0 + 1], &self.screen[k0 + 2]);
            if a[2] > 0.0 && b[2] > 0.0 && c[2] > 0.0 {
                let (ua, ub, uc) = (mesh.uv[j], mesh.uv[j + 1], mesh.uv[j + 2]);
                let corners = [
                    [a[0], a[1], a[2], ua[0], ua[1]],
                    [b[0], b[1], b[2], ub[0], ub[1]],
                    [c[0], c[1], c[2], uc[0], uc[1]],
                ];
                stats.spans += sp.triangle(&corners, t.image);
                stats.triangles += 1;
                continue;
            }
            // A corner behind the near plane: clip.
            let v = |k: usize| ClipVertex {
                pos: self.clip[k0 + k],
                uv: mesh.uv[j + k],
            };
            let tri = [v(0), v(1), v(2)];
            if tri.iter().all(|c| c.pos[3] <= MIN_W) {
                continue;
            }
            let (poly, n) = clip_near(&tri);
            if n < 3 {
                continue;
            }
            let scr: [[f32; 5]; 4] = poly.map(|c| {
                let s = to_screen(&c, fw, fh);
                [s[0], s[1], 1.0 / c.pos[3], s[3], s[4]]
            });
            for k in 1..n - 1 {
                stats.spans += sp.triangle(&[scr[0], scr[k], scr[k + 1]], t.image);
                stats.triangles += 1;
            }
        }
        sp.finish();
        let c3 = crate::cycle_count();
        stats.cycles = [
            c1.wrapping_sub(c0),
            c2.wrapping_sub(c1),
            c3.wrapping_sub(c2),
        ];
        stats
    }
}

/// Give `inst` mesh `mesh` (hidden for `None` or a mesh that isn't there): its bounding sphere.
fn place(inst: &mut Instance, meshes: &[Mesh], mesh: Option<u32>) {
    let Some((n, mm)) = mesh.and_then(|n| Some((n, meshes.get(n as usize)?))) else {
        inst.shown = false;
        return;
    };
    let m = &inst.m;
    let c = mul_point(m, mm.centre);
    let scale = (0..3)
        .map(|k| (m[k][0] * m[k][0] + m[k][1] * m[k][1] + m[k][2] * m[k][2]).sqrt())
        .fold(0.0f32, f32::max);
    inst.mesh = n;
    inst.shown = true;
    inst.centre = [c[0], c[1], c[2]];
    inst.radius = mm.radius * scale;
}

fn build_mesh(m: &MeshInput<'_>) -> Mesh {
    let pos: Vec<[f32; 3]> = m.vertices.iter().map(|v| v.position).collect();
    let uv: Vec<[f32; 2]> = m.vertices.iter().map(|v| v.uv).collect();
    let mut vertex_surface = vec![u32::MAX; pos.len()];
    for (si, s) in m.engine.surfaces.iter().enumerate() {
        if let Some(slot) = vertex_surface.get_mut(s.mesh_vertex as usize) {
            *slot = si as u32;
        }
    }
    let mut tris = Vec::new();
    for (g, &image) in m.groups.iter().zip(m.group_images) {
        let Some(image) = image else { continue };
        if g.translucent || g.category2 {
            continue;
        }
        for k in (g.index_offset..g.index_offset + g.index_count).step_by(3) {
            let first = m.indices[k as usize];
            let surface = vertex_surface
                .get(first as usize)
                .copied()
                .unwrap_or(u32::MAX);
            if surface == u32::MAX {
                continue;
            }
            tris.push(Tri {
                first,
                image,
                surface,
            });
        }
    }
    let surfaces = m
        .engine
        .surfaces
        .iter()
        .map(|s| Surface {
            normal: s.normal.map(f32::from),
            distance: s.distance as f32,
            two_sided: s.flags & mandrake_tag::model::GEOMETRY_SURFACE_TWO_SIDED != 0
                || s.flags & GEOMETRY_SURFACE_CATEGORY_2 != 0,
        })
        .collect();
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in &pos {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let centre: [f32; 3] = core::array::from_fn(|k| {
        if lo[k] <= hi[k] {
            (lo[k] + hi[k]) * 0.5
        } else {
            0.0
        }
    });
    let radius = pos
        .iter()
        .map(|p| ((0..3).map(|k| (p[k] - centre[k]).powi(2)).sum::<f32>()).sqrt())
        .fold(0.0, f32::max);
    Mesh {
        pos,
        uv,
        tris,
        surfaces,
        origin: m.engine.origin.map(f32::from),
        centre,
        radius,
    }
}

/// The depth the models left, for the sprites.
pub struct DepthBand<'a> {
    pub rows: core::ops::Range<u32>,
    w_near: f32,
    width: u32,
    depth: &'a mut [u16],
}

impl DepthBand<'_> {
    /// The depth value (16.16) of something at clip `w`.
    pub fn depth_of(&self, w: f32) -> u32 {
        depth_value(self.w_near, w)
    }

    /// Where row `y`'s depths start and the distance between rows, for a walker that steps
    /// rows itself (`y` must be in `rows`).
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    pub(crate) fn row_ptr(&mut self, y: u32) -> (*mut u16, usize) {
        (self.row(y).as_mut_ptr(), self.width as usize)
    }

    pub fn row(&mut self, y: u32) -> &mut [u16] {
        let w = self.width as usize;
        &mut self.depth[y as usize * w..(y as usize + 1) * w]
    }
}

/// `v` truncated to an integer, without the checks `as` adds (a float compare and branch each,
/// 15 cycles on the 080). Callers keep `v` well inside the i32 range.
#[inline(always)]
fn trunc_i(v: f32) -> i32 {
    debug_assert!(v.abs() < 2.0e9);
    // SAFETY: every caller's value is finite and far inside the i32 range (screen positions
    // clamped per triangle, texel positions inside a 1024 page, depths inside 0..=65535, all
    // times 65536 at most).
    unsafe { v.to_int_unchecked() }
}

/// `ceil(v)` as an integer, without a library call.
#[inline(always)]
fn ceil_i(v: f32) -> i32 {
    let i = trunc_i(v);
    if (i as f32) < v { i + 1 } else { i }
}

fn depth_value(w_near: f32, w: f32) -> u32 {
    let d = (DEPTH_MAX * (1.0 - w_near / w.max(w_near))).clamp(0.0, DEPTH_MAX);
    (d * 65536.0) as u32
}

/// The state of `Spans::z_rows` (offsets fixed for `m2soft_z_rows`).
#[repr(C)]
struct ZRows {
    dxl: i32,
    dxr: i32,
    dudy: i32,
    dvdy: i32,
    dddy: i32,
    row_bytes: i32,
    row_end: *mut u16,
    w: i32,
    xl: i32,
    xr: i32,
    ur: i32,
    vr: i32,
    dr: i32,
    dudx: i32,
    dvdx: i32,
    dddx: i32,
    row: *mut u16,
    zoff: i32,
    /// The row's entry of the dirty list (a `(u16, u16)`).
    dirty: *mut u16,
    spans: u32,
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_z_rows(st: *mut ZRows);
}

// `Spans::z_rows` for the 68080, writing Maggie's registers ($DFF250 + offset): pixDest (4),
// depthDest (8), uCoord (32), vCoord (36), depthStart (56), then startLength (14), which starts
// the span (the deltas are set per triangle). a0 = state, a1 = row, a2 = Maggie, a4 = dirty
// entry, a5 = depth offset, a6 = width; d0 xl, d1 xr (both plus 0x7fff while looping: rounding
// is then swap, ext.l), d2 ur, d3 vr, d4 dr; d5-d7, a3 scratch.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_z_rows",
    "m2soft_z_rows:",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l 48(%sp),%a0",
    "    movem.l 32(%a0),%d0-%d4",
    "    move.l 64(%a0),%a1",
    "    move.l 68(%a0),%a5",
    "    move.l 72(%a0),%a4",
    "    move.l 28(%a0),%a6",
    "    lea 0xdff250,%a2",
    "    add.l #0x7fff,%d0",
    "    add.l #0x7fff,%d1",
    "1:",
    "    move.l %d0,%d5",
    "    move.l %d1,%d6",
    "    swap %d5",
    "    swap %d6",
    "    ext.l %d6",
    "    ext.l %d5",
    "    bpl.s 2f",
    "    moveq #0,%d5",
    "2:",
    "    cmp.l %a6,%d6",
    "    ble.s 3f",
    "    move.l %a6,%d6",
    "3:",
    "    move.l %d6,%d7",
    "    sub.l %d5,%d7",
    "    ble.w 4f",
    "    cmp.w (%a4),%d5",
    "    bcc.s 5f",
    "    move.w %d5,(%a4)",
    "5:",
    "    cmp.w 2(%a4),%d6",
    "    bls.s 6f",
    "    move.w %d6,2(%a4)",
    "6:",
    "    lea (%a1,%d5.l*2),%a3",
    "    move.l 52(%a0),%d6",
    "    move.l %a3,4(%a2)",
    "    add.l %a5,%a3",
    "    muls.l %d5,%d6",
    "    move.l %a3,8(%a2)",
    "    add.l %d2,%d6",
    "    asr.l #2,%d6",
    "    move.l %d6,32(%a2)",
    "    move.l 56(%a0),%d6",
    "    muls.l %d5,%d6",
    "    add.l %d3,%d6",
    "    asr.l #2,%d6",
    "    move.l %d6,36(%a2)",
    "    muls.l 60(%a0),%d5",
    "    add.l %d4,%d5",
    "    bpl.s 7f",
    "    moveq #0,%d5",
    "7:",
    "    lsl.l #2,%d5",
    "    move.l %d5,56(%a2)",
    "    move.w %d7,14(%a2)",
    "    addq.l #1,76(%a0)",
    "4:",
    "    add.l (%a0),%d0",
    "    add.l 4(%a0),%d1",
    "    add.l 8(%a0),%d2",
    "    add.l 12(%a0),%d3",
    "    add.l 16(%a0),%d4",
    "    addq.l #4,%a4",
    "    add.l 20(%a0),%a1",
    "    cmp.l 24(%a0),%a1",
    "    bne.w 1b",
    "    sub.l #0x7fff,%d0",
    "    sub.l #0x7fff,%d1",
    "    movem.l %d0-%d4,32(%a0)",
    "    move.l %a1,64(%a0)",
    "    move.l %a4,72(%a0)",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
);

/// Triangles as Maggie spans with depth (or the stand-in off the 68k).
struct Spans<'a> {
    pixels: &'a mut [u16],
    dirty: &'a mut [(u16, u16)],
    width: i32,
    height: i32,
    depth: &'a mut [u16],
    pages: &'a SpritePages,
    w_near: f32,
    texture: u32,
}

impl<'a> Spans<'a> {
    fn begin(
        frame: &'a mut Frame16,
        depth: &'a mut [u16],
        dirty: &'a mut [(u16, u16)],
        pages: &'a SpritePages,
        w_near: f32,
    ) -> Self {
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            w16(MODE, 0x0006);
            w16(TEX_SIZE, crate::sprites::PAGE_LOG2);
            w16(LIGHT, 0xffff);
            w16(LIGHT_DELTA, 0);
            w32(LIGHT_RGBA, 0x00ff_ffff);
            w16(MODULO, 2);
        }
        let (width, height) = (frame.width as i32, frame.height as i32);
        Self {
            pixels: frame.pixels_mut(),
            dirty,
            width,
            height,
            depth,
            pages,
            w_near,
            texture: u32::MAX,
        }
    }

    fn finish(&self) {
        self.pages.finish();
    }

    /// One triangle: screen x, y, 1/w, u, v (0..1 of the image) of each corner. The spans it
    /// drew. The edges are walked incrementally; texture coordinates are exact at each
    /// span's ends when the triangle's depth range is large, and a plane over the screen (affine,
    /// as Maggie steps) when it is small.
    fn triangle(&mut self, v: &[[f32; 5]; 3], image: u32) -> u32 {
        let Some(pl) = self.pages.place(image) else {
            return 0;
        };
        let (fw, fh) = (self.width, self.height);
        let (ix, iy) = (f32::from(pl.x), f32::from(pl.y));
        let (iw, ih) = (f32::from(pl.w), f32::from(pl.h));
        // Per corner: x, y, 1/w, u, v (u, v in page texels).
        let lim = 1.0e6;
        let mut c = [[0.0f32; 5]; 3];
        for k in 0..3 {
            let s = &v[k];
            c[k] = [
                s[0].clamp(-lim, lim),
                s[1].clamp(-lim, lim),
                s[2],
                ix + (s[3] * iw).clamp(0.5, iw - 0.5),
                iy + (s[4] * ih).clamp(0.5, ih - 0.5),
            ];
        }
        let area =
            (c[1][0] - c[0][0]) * (c[2][1] - c[0][1]) - (c[2][0] - c[0][0]) * (c[1][1] - c[0][1]);
        if area.abs() < 1e-3 {
            return 0;
        }
        let (qmin, qmax) = (
            c[0][2].min(c[1][2]).min(c[2][2]),
            c[0][2].max(c[1][2]).max(c[2][2]),
        );
        let perspective = qmax > qmin * 1.1;
        if perspective {
            for p in &mut c {
                p[3] *= p[2];
                p[4] *= p[2];
            }
        }
        // Planes over the screen: value = k + gx * x + gy * y.
        let inv = 1.0 / area;
        let (e1x, e1y, e2x, e2y) = (
            c[1][0] - c[0][0],
            c[1][1] - c[0][1],
            c[2][0] - c[0][0],
            c[2][1] - c[0][1],
        );
        let plane = |n: usize| {
            let (a, b) = (c[1][n] - c[0][n], c[2][n] - c[0][n]);
            let gx = (a * e2y - b * e1y) * inv;
            let gy = (b * e1x - a * e2x) * inv;
            (c[0][n] - gx * c[0][0] - gy * c[0][1], gx, gy)
        };
        let (pq, pu, pv) = (plane(2), plane(3), plane(4));
        // Corners by y; the long edge top-bottom, the short ones top-middle, middle-bottom.
        let (mut i0, mut i1, mut i2) = (0, 1, 2);
        if c[i0][1] > c[i1][1] {
            core::mem::swap(&mut i0, &mut i1);
        }
        if c[i1][1] > c[i2][1] {
            core::mem::swap(&mut i1, &mut i2);
        }
        if c[i0][1] > c[i1][1] {
            core::mem::swap(&mut i0, &mut i1);
        }
        let (t, m, b) = (c[i0], c[i1], c[i2]);
        let ya = ceil_i(t[1] - 0.5).max(0);
        let yb = ceil_i(b[1] - 0.5).min(fh);
        if ya >= yb {
            return 0;
        }
        let slope = |p: [f32; 5], q: [f32; 5]| {
            let dy = q[1] - p[1];
            if dy > 1e-6 { (q[0] - p[0]) / dy } else { 0.0 }
        };
        let (s_long, s_top, s_bot) = (slope(t, b), slope(t, m), slope(m, b));
        // The long edge is on the left when the middle corner lies right of it.
        let long_left = m[0] > t[0] + (m[1] - t[1]) * s_long;
        if self.texture != image {
            self.texture = image;
            #[cfg(target_arch = "m68k")]
            {
                use crate::maggie::regs::*;
                w32(TEXTURE, self.pages.page_ptr(pl.page) as u32);
            }
        }
        let dscale = DEPTH_MAX * 65536.0;
        let ddx = trunc_i(-dscale * self.w_near * pq.1);
        let fx = |a: f32| trunc_i(a * 65536.0);
        let (du_aff, dv_aff) = (fx(pu.1), fx(pv.1));
        if !perspective
            && let Some(n) =
                self.affine_rows(&c, (t, m, b), (pq, pu, pv), (ya, yb), long_left, pl.page)
        {
            return n;
        }
        let mut spans = 0;
        let mut yc = ya as f32 + 0.5;
        let mut x_long = t[0] + (yc - t[1]) * s_long;
        for y in ya..yb {
            let x_short = if yc < m[1] {
                t[0] + (yc - t[1]) * s_top
            } else {
                m[0] + (yc - m[1]) * s_bot
            };
            let (xl, xr) = if long_left {
                (x_long, x_short)
            } else {
                (x_short, x_long)
            };
            x_long += s_long;
            let x0 = ceil_i(xl - 0.5).max(0);
            let x1 = ceil_i(xr - 0.5).min(fw);
            let len = x1 - x0;
            let ycur = yc;
            yc += 1.0;
            if len <= 0 {
                continue;
            }
            let xs = x0 as f32 + 0.5;
            let at = |p: (f32, f32, f32), x: f32| p.0 + p.1 * x + p.2 * ycur;
            let qs = at(pq, xs).max(1e-6);
            let d0 = trunc_i(dscale * 0.5 * (1.0 - self.w_near * qs).clamp(0.0, 1.0)) as u32 * 2;
            let tex = if perspective {
                let xe = (x1 - 1) as f32 + 0.5;
                let qe = at(pq, xe).max(1e-6);
                let (rs, re) = (1.0 / qs, 1.0 / qe);
                let (us, ue) = (at(pu, xs) * rs, at(pu, xe) * re);
                let (vs, ve) = (at(pv, xs) * rs, at(pv, xe) * re);
                let n = 1.0 / (len - 1).max(1) as f32;
                (fx(us), fx((ue - us) * n), fx(vs), fx((ve - vs) * n))
            } else {
                (fx(at(pu, xs)), du_aff, fx(at(pv, xs)), dv_aff)
            };
            self.mark(y, x0, x1);
            self.span(
                (y * fw + x0) as usize,
                len as usize,
                tex,
                (d0, ddx),
                pl.page,
            );
            spans += 1;
        }
        spans
    }

    /// The rows of a triangle with little depth range, in 16.16 integers: the edges step per row,
    /// and u, v and depth come from their planes over the screen at each span's first pixel.
    /// None (nothing drawn) when a value would not fit, for the float walker to do instead.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn affine_rows(
        &mut self,
        c: &[[f32; 5]; 3],
        (t, m, b): ([f32; 5], [f32; 5], [f32; 5]),
        (pq, pu, pv): ((f32, f32, f32), (f32, f32, f32), (f32, f32, f32)),
        (ya, yb): (i32, i32),
        long_left: bool,
        page: u16,
    ) -> Option<u32> {
        const FIT: f32 = 16000.0;
        if c.iter().any(|p| p[0].abs() > FIT || p[1].abs() > FIT) {
            return None;
        }
        let dscale = DEPTH_MAX * 16384.0;
        // Depth as 14.16 (times 4 when written): dk + dx * x + dy * y.
        let pd = (
            dscale * (1.0 - self.w_near * pq.0),
            -dscale * self.w_near * pq.1,
            -dscale * self.w_near * pq.2,
        );
        // The steps must fit; the values inside the triangle do (texels in a page, depth under
        // 2^30), and the integer sums wrap exactly, so values between need not.
        let steep = |p: (f32, f32, f32), unit: f32| (p.1.abs() + p.2.abs()) * unit > 1.0e9;
        if steep(pu, 65536.0) || steep(pv, 65536.0) || steep(pd, 1.0) {
            return None;
        }
        let fx = |a: f32| trunc_i(a * 65536.0);
        let slope = |p: [f32; 5], q: [f32; 5]| {
            let dy = q[1] - p[1];
            if dy > 1e-6 {
                ((q[0] - p[0]) / dy).clamp(-FIT, FIT)
            } else {
                0.0
            }
        };
        let (s_long, s_top, s_bot) = (slope(t, b), slope(t, m), slope(m, b));
        let y0 = ya as f32 + 0.5;
        // Edge x at row centres, 16.16; the short edge switches at the middle corner's row.
        let mut x_long = fx(t[0] + (y0 - t[1]) * s_long);
        let ym = ceil_i(m[1] - 0.5).clamp(ya, yb);
        let mut x_short = if ya < ym {
            fx(t[0] + (y0 - t[1]) * s_top)
        } else {
            fx(m[0] + (y0 - m[1]) * s_bot)
        };
        let (dl, ds) = (fx(s_long), fx(if ya < ym { s_top } else { s_bot }));
        // Plane values at the top corner's column (pixel centre) on the first row, and their
        // steps: near the triangle, so they fit.
        let xt = trunc_i(t[0]);
        let xc = xt as f32 + 0.5;
        let at0 = |p: (f32, f32, f32), unit: f32| trunc_i((p.0 + p.1 * xc + p.2 * y0) * unit);
        let (u_row, du_y, du_x) = (at0(pu, 65536.0), fx(pu.2), fx(pu.1));
        let (v_row, dv_y, dv_x) = (at0(pv, 65536.0), fx(pv.2), fx(pv.1));
        let (d_row, dd_y, dd_x) = (at0(pd, 1.0), trunc_i(pd.2), trunc_i(pd.1));
        let fwi = self.width;
        // u, v and depth at column 0 of the first row (the sums wrap exactly).
        let xt_w = |row: i32, dx: i32| row.wrapping_sub(dx.wrapping_mul(xt));
        let mut st = ZRows {
            dxl: 0,
            dxr: 0,
            dudy: du_y,
            dvdy: dv_y,
            dddy: dd_y,
            row_bytes: fwi * 2,
            row_end: core::ptr::null_mut(),
            w: fwi,
            xl: 0,
            xr: 0,
            ur: xt_w(u_row, du_x),
            vr: xt_w(v_row, dv_x),
            dr: xt_w(d_row, dd_x),
            dudx: du_x,
            dvdx: dv_x,
            dddx: dd_x,
            // SAFETY: ya < yb <= height, so the row is inside the frame (and its dirty entry).
            row: unsafe { self.pixels.as_mut_ptr().add((ya * fwi) as usize) },
            // Used by the 68k kernel only (32-bit addresses there).
            zoff: (self.depth.as_ptr() as isize).wrapping_sub(self.pixels.as_ptr() as isize) as i32,
            // SAFETY: as above.
            dirty: unsafe { self.dirty.as_mut_ptr().add(ya as usize) }.cast(),
            spans: 0,
        };
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            w32(U_DELTA, (du_x >> 2) as u32);
            w32(V_DELTA, (dv_x >> 2) as u32);
            w32(DEPTH_DELTA, (dd_x << 2) as u32);
        }
        // The two halves: above the middle corner's row with the top edge, then the bottom edge.
        for (y_from, y_to, s_short) in [(ya, ym, ds), (ym, yb, fx(s_bot))] {
            if y_to <= y_from {
                continue;
            }
            if y_from == ym && ym > ya {
                x_short = fx(m[0] + (ym as f32 + 0.5 - m[1]) * s_bot);
            }
            (st.xl, st.dxl, st.xr, st.dxr) = if long_left {
                (x_long, dl, x_short, s_short)
            } else {
                (x_short, s_short, x_long, dl)
            };
            // SAFETY: y_to <= height.
            st.row_end = unsafe { st.row.add(((y_to - y_from) * fwi) as usize) };
            // SAFETY: rows y_from..y_to of the frame, depth band and dirty list; the triangle's
            // texture is set.
            unsafe { self.z_rows(&mut st, page) };
            (x_long, x_short) = if long_left {
                (st.xl, st.xr)
            } else {
                (st.xr, st.xl)
            };
        }
        Some(st.spans)
    }

    /// Spans for the rows from `st.row` to `st.row_end` (at least one) of a triangle half, with
    /// depth: each row's span runs from ceil(xl - 0.5) to ceil(xr - 0.5) clamped to 0..w, with
    /// u = ur plus dudx times x (v and depth likewise; depth at least 0), and its dirty range
    /// widened. Updates the edge, row and plane values and `spans`.
    ///
    /// # Safety
    /// The rows must be inside the frame, the depth band (`zoff` bytes from the pixels) and the
    /// dirty list; the texture set.
    #[cfg(not(target_arch = "m68k"))]
    unsafe fn z_rows(&mut self, st: &mut ZRows, page: u16) {
        let base = self.pixels.as_ptr();
        loop {
            let x0 = (st.xl.wrapping_add(0x7fff) >> 16).max(0);
            let x1 = (st.xr.wrapping_add(0x7fff) >> 16).min(st.w);
            // SAFETY: the caller's contract.
            let row = unsafe { st.row.offset_from(base) } as usize;
            if x1 > x0 {
                self.mark((row / st.w as usize) as i32, x0, x1);
                let u = st.ur.wrapping_add(st.dudx.wrapping_mul(x0));
                let v = st.vr.wrapping_add(st.dvdx.wrapping_mul(x0));
                let d = st.dr.wrapping_add(st.dddx.wrapping_mul(x0)).max(0) as u32;
                self.span(
                    row + x0 as usize,
                    (x1 - x0) as usize,
                    (u, st.dudx, v, st.dvdx),
                    (d << 2, st.dddx << 2),
                    page,
                );
                st.spans += 1;
            }
            st.xl = st.xl.wrapping_add(st.dxl);
            st.xr = st.xr.wrapping_add(st.dxr);
            st.ur = st.ur.wrapping_add(st.dudy);
            st.vr = st.vr.wrapping_add(st.dvdy);
            st.dr = st.dr.wrapping_add(st.dddy);
            // SAFETY: the caller's contract.
            st.row = unsafe { st.row.byte_add(st.row_bytes as usize) };
            st.dirty = unsafe { st.dirty.add(2) };
            if st.row == st.row_end {
                return;
            }
        }
    }

    #[cfg(target_arch = "m68k")]
    #[inline(always)]
    unsafe fn z_rows(&mut self, st: &mut ZRows, _page: u16) {
        // SAFETY: the caller's contract.
        unsafe { m2soft_z_rows(st) };
    }

    /// Widen row `y`'s written depth to cover `x0..x1`, for the next frame's clear.
    #[inline(always)]
    fn mark(&mut self, y: i32, x0: i32, x1: i32) {
        let r = &mut self.dirty[y as usize];
        r.0 = r.0.min(x0 as u16);
        r.1 = r.1.max(x1 as u16);
    }

    #[allow(clippy::too_many_arguments)]
    fn span(
        &mut self,
        at: usize,
        len: usize,
        (u0, du, v0, dv): (i32, i32, i32, i32),
        (d0, dd): (u32, i32),
        page: u16,
    ) {
        let dest = &mut self.pixels[at..at + len];
        let zdest = &mut self.depth[at..at + len];
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            let _ = page;
            w32(PIX_DEST, dest.as_mut_ptr() as u32);
            w32(DEPTH_DEST, zdest.as_mut_ptr() as u32);
            w32(U_COORD, (u0 >> 2) as u32);
            w32(V_COORD, (v0 >> 2) as u32);
            w32(U_DELTA, (du >> 2) as u32);
            w32(V_DELTA, (dv >> 2) as u32);
            w32(DEPTH_START, d0);
            w32(DEPTH_DELTA, dd as u32);
            w16(START_LENGTH, len as u16);
        }
        #[cfg(not(target_arch = "m68k"))]
        {
            let tex = self.pages.decoded_page(page);
            let p = crate::sprites::PAGE as i32;
            let (mut u, mut v, mut d) = (u0, v0, d0);
            for (px, z) in dest.iter_mut().zip(zdest.iter_mut()) {
                let zd = (d >> 16) as u16;
                if zd <= *z {
                    let t = tex[(((v >> 16) & (p - 1)) * p + ((u >> 16) & (p - 1))) as usize];
                    if t != crate::sprites::TRANSPARENT {
                        *px = t;
                        *z = zd;
                    }
                }
                u = u.wrapping_add(du);
                v = v.wrapping_add(dv);
                d = d.wrapping_add_signed(dd);
            }
        }
    }
}
