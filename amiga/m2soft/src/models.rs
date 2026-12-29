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
use crate::sprites::{Place, SpritePages};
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

#[repr(C)]
struct Tri {
    /// First of its three vertices (they are consecutive).
    first: u32,
    image: u32,
    surface: u32,
}

#[repr(C)]
struct Surface {
    normal: [f32; 3],
    distance: f32,
    two_sided: bool,
}

struct Mesh {
    pos: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    tris: Vec<Tri>,
    /// The surfaces that lie in the ground (the original's category 2: the water round a dock,
    /// where the landscape has a hole), drawn by `draw_ground`.
    ground: Vec<Tri>,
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
    /// Triangles drawn by the float walker (a large depth range, or values too big for the
    /// integer one), and their spans.
    pub float_triangles: u32,
    pub float_spans: u32,
    /// CPU cycles (the 68080's counter; 0 elsewhere): culling and transforming, clearing the
    /// depth, the triangles.
    pub cycles: [u32; 3],
}

/// The map's models, their textures and the depth buffer.
pub struct ModelScene {
    meshes: Vec<Mesh>,
    instances: Vec<Instance>,
    pages: SpritePages,
    /// The models' depths, which the sprites test, and those of the reflections and the surfaces
    /// in the ground (made when first needed): apart, so that the models' last while the camera
    /// stands ([`crate::still`]).
    depths: Depths,
    ground_depths: Option<Depths>,
    width: u32,
    // Scratch: the visible instances' clip-space vertices, and their screen x, y and 1/w (w 0
    // when behind the near plane).
    clip: Vec<[f32; 4]>,
    screen: Vec<[f32; 3]>,
    /// The map's tint as a colour multiply ([`crate::shade`]).
    shade: u32,
    /// Where instances changed their mesh since `changed_in_view`: the spheres of what was
    /// there and what is.
    changes: Vec<([f32; 3], f32)>,
}

/// A depth buffer.
struct Depths {
    depth: Vec<u16>,
    depth_base: usize,
    /// The last drawing: the rows whose depth is cleared (`start..end`), and the depth scale.
    band: (u32, u32),
    w_near: f32,
    /// Per row, the columns whose depth was written last time (start, end): only those are
    /// cleared again; the rest stays 0xFFFF.
    dirty: Vec<(u16, u16)>,
}

impl Depths {
    fn new(width: u32, height: u32) -> Self {
        let mut depth = vec![0xffffu16; (width * height) as usize + 32];
        let depth_base = depth.as_ptr().align_offset(64).min(31);
        depth.truncate((width * height) as usize + depth_base);
        Self {
            depth,
            depth_base,
            band: (0, 0),
            w_near: MIN_W,
            dirty: vec![(u16::MAX, 0); height as usize],
        }
    }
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
        // A texture an image: in a shared 1024 page every step to another row of the image is far
        // away in memory, and Maggie waited for that at nearly every pixel of a house.
        let layout = crate::sprites::Layout::Exact;
        let pages = SpritePages::build_as(images, Vec::new(), cache_dir, layout);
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
        Self {
            meshes,
            instances,
            pages,
            depths: Depths::new(width, height),
            ground_depths: None,
            width,
            clip: Vec::new(),
            screen: Vec::new(),
            shade: crate::shade::WHITE,
            changes: Vec::new(),
        }
    }

    /// Tint every model by `m` (the map's tint, [`crate::shade::of_tint`]).
    pub fn set_shade(&mut self, m: u32) {
        self.shade = m;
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
            if inst.shown {
                self.changes.push((inst.centre, inst.radius));
            }
            place(inst, &self.meshes, mesh);
            if inst.shown {
                self.changes.push((inst.centre, inst.radius));
            }
        }
    }

    /// Whether any model in view changed (`set_mesh`) since the last call.
    pub fn changed_in_view(&mut self, vp: &Mat4) -> bool {
        if self.changes.is_empty() {
            return false;
        }
        let pl = planes(vp);
        self.changes.drain(..).fold(false, |any, (c, radius)| {
            any || (pl.iter()).all(|q| q[0] * c[0] + q[1] * c[1] + q[2] * c[2] + q[3] >= -radius)
        })
    }

    /// Row `y`'s depths where the last `draw` wrote any, in pairs, and their first pair's place.
    pub(crate) fn drawn_pairs(&self, y: u32) -> Option<(usize, &[[u16; 2]])> {
        if !(self.depths.band.0..self.depths.band.1).contains(&y) {
            return None;
        }
        let &(a, b) = self.depths.dirty.get(y as usize)?;
        let (a, b) = (usize::from(a / 2), usize::from(b).div_ceil(2));
        let row = self.depths.depth_base + (y * self.width) as usize;
        (a < b).then(|| (a, self.depths.depth[row + 2 * a..row + 2 * b].as_chunks().0))
    }

    /// Row `y`'s depths where the last `draw` wrote any inside `x0..x1`, and their first column
    /// (0xffff where it drew nothing).
    pub(crate) fn drawn(&self, y: u32, x0: u32, x1: u32) -> Option<(u32, &[u16])> {
        if !(self.depths.band.0..self.depths.band.1).contains(&y) {
            return None;
        }
        let &(a, b) = self.depths.dirty.get(y as usize)?;
        let (a, b) = (x0.max(u32::from(a)), x1.min(u32::from(b)));
        let row = self.depths.depth_base + (y * self.width) as usize;
        (a < b).then(|| (a, &self.depths.depth[row + a as usize..row + b as usize]))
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
        let d = &mut self.depths;
        let (start, end) = d.band;
        (start < end).then(|| DepthBand {
            rows: start..end,
            w_near: d.w_near,
            width: self.width,
            depth: &mut d.depth[d.depth_base..],
        })
    }

    /// Instance `i`'s bounding sphere in the world (centre, radius), as placed.
    pub fn instance_bounds(&self, i: usize) -> Option<([f32; 3], f32)> {
        self.instances.get(i).map(|inst| (inst.centre, inst.radius))
    }

    /// Draw the models over `frame` (its view window); `eye` is the camera's world position.
    pub fn draw(&mut self, frame: &mut Frame16, vp: &Mat4, eye: [f32; 3]) -> ModelStats {
        let items: Vec<(usize, Option<f32>)> =
            (0..self.instances.len()).map(|i| (i, None)).collect();
        let shade = self.shade;
        self.draw_items(frame, vp, eye, &items, shade, false)
    }

    /// Whether any instance has surfaces for `draw_ground`.
    pub fn has_ground(&self) -> bool {
        (self.instances.iter())
            .any(|i| (self.meshes.get(i.mesh as usize)).is_some_and(|m| !m.ground.is_empty()))
    }

    /// Draw the models' surfaces that lie in the ground. With the reflections, between the
    /// landscape's water and its dry land, and before them: the hills in front cover them, and
    /// their depths are not the models'.
    pub fn draw_ground(&mut self, frame: &mut Frame16, vp: &Mat4, eye: [f32; 3]) -> ModelStats {
        let has = |i: &usize| {
            let mesh = self.instances[*i].mesh as usize;
            self.meshes.get(mesh).is_some_and(|m| !m.ground.is_empty())
        };
        let items: Vec<(usize, Option<f32>)> = (0..self.instances.len())
            .filter(has)
            .map(|i| (i, None))
            .collect();
        if items.is_empty() {
            return ModelStats::default();
        }
        let shade = self.shade;
        self.with_ground_depths(frame, |s, frame| {
            s.draw_items(frame, vp, eye, &items, shade, true)
        })
    }

    /// Draw the reflections of instances in the water, before the models: each of `mirrored`
    /// (an instance and the height of the water's plane under it) upside down about the plane,
    /// times `shade` (the map's tint and the water's reflection tint). They are depth tested
    /// among themselves only. Drawn between the landscape's water and
    /// its dry land (`fast::draw_landscape_split`), they show only in the water.
    pub fn draw_reflections(
        &mut self,
        frame: &mut Frame16,
        vp: &Mat4,
        eye: [f32; 3],
        mirrored: &[(usize, f32)],
        shade: u32,
    ) -> ModelStats {
        let items: Vec<(usize, Option<f32>)> =
            mirrored.iter().map(|&(i, h)| (i, Some(h))).collect();
        self.with_ground_depths(frame, |s, frame| {
            s.draw_items(frame, vp, eye, &items, shade, false)
        })
    }

    /// `draw` with the ground's depths in place of the models'.
    fn with_ground_depths(
        &mut self,
        frame: &mut Frame16,
        draw: impl FnOnce(&mut Self, &mut Frame16) -> ModelStats,
    ) -> ModelStats {
        let own = (self.ground_depths.take())
            .unwrap_or_else(|| Depths::new(self.width, self.depths.dirty.len() as u32));
        let models = core::mem::replace(&mut self.depths, own);
        let stats = draw(self, frame);
        self.ground_depths = Some(core::mem::replace(&mut self.depths, models));
        stats
    }

    fn draw_items(
        &mut self,
        frame: &mut Frame16,
        vp: &Mat4,
        eye: [f32; 3],
        items: &[(usize, Option<f32>)],
        shade: u32,
        ground: bool,
    ) -> ModelStats {
        let mut stats = ModelStats::default();
        self.depths.band = (0, 0);
        let (fw, fh) = (frame.width, frame.height);
        if fw != self.width || (fw * fh) as usize > self.depths.depth.len() - self.depths.depth_base
        {
            return stats;
        }
        let pl = planes(vp);
        // A mirrored instance's centre is mirrored about its plane.
        let centre = |inst: &Instance, mirror: Option<f32>| match mirror {
            Some(h) => [inst.centre[0], 2.0 * h - inst.centre[1], inst.centre[2]],
            None => inst.centre,
        };
        let visible: Vec<(usize, Option<f32>)> = items
            .iter()
            .copied()
            .filter(|&(i, mirror)| {
                let Some(inst) = self.instances.get(i) else {
                    return false;
                };
                let c = centre(inst, mirror);
                inst.shown
                    && pl
                        .iter()
                        .all(|q| q[0] * c[0] + q[1] * c[1] + q[2] * c[2] + q[3] >= -inst.radius)
            })
            .collect();
        if visible.is_empty() {
            return stats;
        }
        // The depth scale: from the nearest visible model to infinity.
        let fwd = pl[4];
        let mut w_near = f32::INFINITY;
        for &(i, mirror) in &visible {
            let inst = &self.instances[i];
            let c = centre(inst, mirror);
            let d = fwd[0] * c[0] + fwd[1] * c[1] + fwd[2] * c[2] + fwd[3];
            w_near = w_near.min(d - inst.radius);
        }
        self.depths.w_near = w_near.max(MIN_W);
        // The triangles facing the eye (the original's surface planes, with the eye in each
        // model's geometry space), their corners transformed, and the rows they cover. Model
        // corners are not shared between triangles, so back faces cost nothing past their test.
        let c0 = crate::cycle_count();
        let mut front: Vec<[u32; 2]> = Vec::new();
        self.clip.clear();
        self.screen.clear();
        let (sw, sh) = (fw as f32 * 0.5, fh as f32 * 0.5);
        let (mut y0, mut y1) = (fh as f32, 0.0f32);
        for &(i, mirror) in &visible {
            let inst = &self.instances[i];
            let mesh = &self.meshes[inst.mesh as usize];
            // Mirrored: the world turned over about y = h; the surfaces that face the eye are
            // those of the model that face the mirrored eye (the client's reflection_triangles).
            let (mvp, eye) = match mirror {
                None => (mul(&vp.cols, &inst.m), eye),
                Some(h) => {
                    let flip = [
                        [1.0, 0.0, 0.0, 0.0],
                        [0.0, -1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                        [0.0, 2.0 * h, 0.0, 1.0],
                    ];
                    (
                        mul(&vp.cols, &mul(&flip, &inst.m)),
                        [eye[0], 2.0 * h - eye[1], eye[2]],
                    )
                }
            };
            let d = [
                eye[0] - inst.m[3][0],
                eye[1] - inst.m[3][1],
                eye[2] - inst.m[3][2],
            ];
            let r = &inst.inv;
            let e: [f32; 3] =
                core::array::from_fn(|k| r[k][0] * d[0] + r[k][1] * d[1] + r[k][2] * d[2]);
            // As bits: GCC saves a float register round the calls below and reads it back wrong
            // (amiga/rust/bugs/caller-saves.md).
            let eg = [
                (e[2] * 512.0 + mesh.origin[0]).to_bits(),
                (e[0] * 512.0 + mesh.origin[1]).to_bits(),
                (e[1] * 512.0 + mesh.origin[2]).to_bits(),
            ];
            stats.instances += 1;
            let tris = if ground { &mesh.ground } else { &mesh.tris };
            let nt = tris.len();
            self.screen.reserve(3 * nt);
            self.clip.reserve(3 * nt);
            front.reserve(nt);
            let (ns, nf) = (self.screen.len(), front.len());
            debug_assert_eq!(ns, self.clip.len());
            let mut x = Xform {
                mvp,
                eg: eg.map(f32::from_bits),
                sw,
                sh,
                fh: fh as f32,
                tris: tris.as_ptr(),
                ntris: nt as u32,
                surfaces: mesh.surfaces.as_ptr(),
                pos: mesh.pos.as_ptr(),
                // SAFETY: within the capacity just reserved.
                screen: unsafe { self.screen.as_mut_ptr().add(ns) },
                clip: unsafe { self.clip.as_mut_ptr().add(ns) },
                front: unsafe { front.as_mut_ptr().add(nf) },
                inst: i as u32,
                y0,
                y1,
            };
            // SAFETY: the outputs have room for every triangle's corners and entry (reserved
            // above), and the mesh's triangles index its own surfaces and corners.
            let k = unsafe { model_xform(&mut x) } as usize;
            // SAFETY: the transform wrote exactly k triangles' corners and entries.
            unsafe {
                self.screen.set_len(ns + 3 * k);
                self.clip.set_len(ns + 3 * k);
                front.set_len(nf + k);
            }
            (y0, y1) = (x.y0, x.y1);
        }
        let band = (
            y0.floor().clamp(0.0, fh as f32) as u32,
            (y1.ceil() + 1.0).clamp(0.0, fh as f32) as u32,
        );
        if band.0 >= band.1 {
            return stats;
        }
        self.depths.band = band;
        let c1 = crate::cycle_count();
        let depth = &mut self.depths.depth[self.depths.depth_base..];
        for (y, r) in self.depths.dirty.iter_mut().enumerate() {
            if r.1 > r.0 {
                let at = y * fw as usize;
                depth[at + usize::from(r.0)..at + usize::from(r.1)].fill(0xffff);
            }
            *r = (u16::MAX, 0);
        }
        let c2 = crate::cycle_count();
        let mut sp = Spans::begin(
            frame,
            depth,
            &mut self.depths.dirty,
            &self.pages,
            (self.depths.w_near, shade),
        );
        for (n, &[i, ti]) in front.iter().enumerate() {
            let (i, ti) = (i as usize, ti as usize);
            let inst = &self.instances[i];
            let mesh = &self.meshes[inst.mesh as usize];
            let t = if ground {
                &mesh.ground[ti]
            } else {
                &mesh.tris[ti]
            };
            let j = t.first as usize;
            let k0 = 3 * n;
            let (a, b, c) = (&self.screen[k0], &self.screen[k0 + 1], &self.screen[k0 + 2]);
            // The fog at the triangle's corners' mean depth (clip w).
            let (wa, wb, wc) = (self.clip[k0][3], self.clip[k0 + 1][3], self.clip[k0 + 2][3]);
            crate::fog::set_w((wa + wb + wc) * (1.0 / 3.0));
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
        stats.float_triangles = sp.float_triangles;
        stats.float_spans = sp.float_spans;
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
    let (mut tris, mut ground) = (Vec::new(), Vec::new());
    for (g, &image) in m.groups.iter().zip(m.group_images) {
        let Some(image) = image else { continue };
        if g.translucent {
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
            let list = if g.category2 { &mut ground } else { &mut tris };
            list.push(Tri {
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
        ground,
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

impl<'a> DepthBand<'a> {
    /// Tests: a band over `depth` (rows of `width`) from `rows.start`.
    #[cfg(test)]
    pub(crate) fn for_test(
        rows: core::ops::Range<u32>,
        w_near: f32,
        width: u32,
        depth: &'a mut [u16],
    ) -> Self {
        Self {
            rows,
            w_near,
            width,
            depth,
        }
    }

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
    fn m2soft_model_rows(
        s: *const ModelSetup,
        st: *mut ZRows,
        pixels: *mut u16,
        dirty: *mut u16,
    ) -> u32;
}

// `Spans::int_rows` for the 68080: a set-up triangle (`ModelSetup`, status 0) into the walker
// state (`ZRows`, whose row_bytes, w and zoff the caller has set), Maggie's per-triangle deltas,
// then `m2soft_z_rows` for each half. Arguments: setup, state, the frame's first pixel, the dirty
// list's first entry; returns the spans. a2 = setup, a3 = state, d4 = the long edge's x.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_model_rows",
    "m2soft_model_rows:",
    "    movem.l %d2-%d4/%a2-%a3,-(%sp)",
    "    move.l 24(%sp),%a2",
    "    move.l 28(%sp),%a3",
    "    move.l 32(%sp),%a0",
    "    move.l 36(%sp),%a1",
    "    move.l 100(%a2),%d0",
    "    move.l 20(%a3),%d1",
    "    muls.l %d0,%d1",
    "    add.l %d1,%a0",
    "    move.l %a0,64(%a3)",
    "    lea (%a1,%d0.l*4),%a1",
    "    move.l %a1,72(%a3)",
    "    clr.l 76(%a3)",
    "    move.l 152(%a2),8(%a3)",
    "    move.l 164(%a2),12(%a3)",
    "    move.l 176(%a2),16(%a3)",
    "    move.l 140(%a2),%d2",
    // u: delta to Maggie (8:24 from 16.16 texels of a 1024 page), plane at column 0
    "    move.l 148(%a2),%d0",
    "    move.l %d0,52(%a3)",
    "    move.l %d0,%d1",
    "    asr.l #2,%d1",
    "    move.l %d1,0xdff278",
    "    muls.l %d2,%d0",
    "    move.l 144(%a2),%d1",
    "    sub.l %d0,%d1",
    "    move.l %d1,40(%a3)",
    // v
    "    move.l 160(%a2),%d0",
    "    move.l %d0,56(%a3)",
    "    move.l %d0,%d1",
    "    asr.l #2,%d1",
    "    move.l %d1,0xdff27c",
    "    muls.l %d2,%d0",
    "    move.l 156(%a2),%d1",
    "    sub.l %d0,%d1",
    "    move.l %d1,44(%a3)",
    // depth
    "    move.l 172(%a2),%d0",
    "    move.l %d0,60(%a3)",
    "    move.l %d0,%d1",
    "    lsl.l #2,%d1",
    "    move.l %d1,0xdff28c",
    "    muls.l %d2,%d0",
    "    move.l 168(%a2),%d1",
    "    sub.l %d0,%d1",
    "    move.l %d1,48(%a3)",
    // the halves: rows ya..ym with the top edge, ym..yb with the bottom one
    "    move.l 116(%a2),%d4",
    "    move.l 100(%a2),%d2",
    "    move.l 104(%a2),%d3",
    "    move.l 124(%a2),%d0",
    "    move.l 128(%a2),%d1",
    "    bsr.s 1f",
    "    move.l 104(%a2),%d2",
    "    move.l 108(%a2),%d3",
    "    move.l 132(%a2),%d0",
    "    move.l 136(%a2),%d1",
    "    bsr.s 1f",
    "    move.l 76(%a3),%d0",
    "    movem.l (%sp)+,%d2-%d4/%a2-%a3",
    "    rts",
    // d2 first row, d3 end row, d0/d1 the short edge's x and step
    "1:  sub.l %d2,%d3",
    "    ble.s 9f",
    "    tst.l 112(%a2)",
    "    beq.s 2f",
    "    move.l %d4,32(%a3)",
    "    move.l 120(%a2),(%a3)",
    "    move.l %d0,36(%a3)",
    "    move.l %d1,4(%a3)",
    "    bra.s 3f",
    "2:  move.l %d0,32(%a3)",
    "    move.l %d1,(%a3)",
    "    move.l %d4,36(%a3)",
    "    move.l 120(%a2),4(%a3)",
    "3:  muls.l 20(%a3),%d3",
    "    add.l 64(%a3),%d3",
    "    move.l %d3,24(%a3)",
    "    move.l %a3,-(%sp)",
    "    bsr m2soft_z_rows",
    "    addq.l #4,%sp",
    "    move.l 32(%a3),%d4",
    "    tst.l 112(%a2)",
    "    bne.s 9f",
    "    move.l 36(%a3),%d4",
    "9:  rts",
);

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

/// The state of `Spans::p_rows`: a triangle half whose texture is exact at both ends of each span
/// (offsets fixed for `m2soft_p_rows`). Over the screen, 1/w is `q` plus `q_x` a column, and
/// u/w and v/w (u, v in texels times 16384: Maggie's 8:24 of a 1024 page) likewise.
#[repr(C)]
struct PRows {
    /// The row's values at column 0's centre, and their steps down.
    q: f64,
    u: f64,
    v: f64,
    q_y: f64,
    u_y: f64,
    v_y: f64,
    q_x: f32,
    u_x: f32,
    v_x: f32,
    /// The edges (16.16), and depth at column 0 (14.16; the sums wrap exactly).
    xl: i32,
    xr: i32,
    dxl: i32,
    dxr: i32,
    d: i32,
    d_x: i32,
    d_y: i32,
    w: i32,
    row_bytes: i32,
    row: *mut u16,
    row_end: *mut u16,
    /// Used by the 68k kernel only (32-bit addresses there).
    zoff: i32,
    dirty: *mut u16,
    spans: u32,
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_p_rows(st: *mut PRows);
}

#[cfg(target_arch = "m68k")]
const _: () = assert!(
    core::mem::offset_of!(PRows, q_x) == 48
        && core::mem::offset_of!(PRows, d) == 76
        && core::mem::offset_of!(PRows, spans) == 112
);

// `Spans::p_rows` for the 68080. Registers as in `m2soft_z_rows`: a0 = state, a1 = row, a2 =
// Maggie, a4 = dirty entry, a5 = depth offset, a6 = width; d0 xl, d1 xr (both plus 0x7fff), d4
// depth at column 0; d2, d3, d5-d7, a3 scratch. fp5-fp7: q, u, v at the row's column 0. With u0
// = us/qs at the first pixel, the step to the last is
// (ue/qe - u0) / (len - 1) = (ue - u0 * qe) / (qe * (len - 1)): one division for u and v.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_p_rows",
    "m2soft_p_rows:",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    move.l 120(%sp),%a0",
    "    fmove.d (%a0),%fp5",
    "    fmove.d 8(%a0),%fp6",
    "    fmove.d 16(%a0),%fp7",
    "    move.l 60(%a0),%d0",
    "    move.l 64(%a0),%d1",
    "    move.l 76(%a0),%d4",
    "    move.l 88(%a0),%a6",
    "    move.l 96(%a0),%a1",
    "    move.l 104(%a0),%a5",
    "    move.l 108(%a0),%a4",
    "    lea 0xdff250,%a2",
    "    move.l 80(%a0),%d2",
    "    lsl.l #2,%d2",
    "    move.l %d2,60(%a2)",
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
    // fp0, fp2, fp3: q, u, v at the span's first pixel
    "    fmove.l %d5,%fp0",
    "    move.l %d6,%d2",
    "    fmove.x %fp0,%fp2",
    "    subq.l #1,%d2",
    "    fmove.x %fp0,%fp3",
    "    cmp.w (%a4),%d5",
    "    bcc.s 5f",
    "    move.w %d5,(%a4)",
    "5:",
    "    fmul.s 48(%a0),%fp0",
    "    fmul.s 52(%a0),%fp2",
    "    fmul.s 56(%a0),%fp3",
    "    cmp.w 2(%a4),%d6",
    "    bls.s 6f",
    "    move.w %d6,2(%a4)",
    "6:",
    "    fmove.l %d2,%fp1",
    "    lea (%a1,%d5.l*2),%a3",
    "    muls.l 80(%a0),%d5",
    "    fadd.x %fp5,%fp0",
    "    fadd.x %fp6,%fp2",
    "    fadd.x %fp7,%fp3",
    "    fmove.x %fp1,%fp4",
    "    fmul.s 52(%a0),%fp1",
    "    add.l %d4,%d5",
    "    bpl.s 7f",
    "    moveq #0,%d5",
    "7:",
    "    fdiv.x %fp0,%fp2",
    "    lsl.l #2,%d5",
    "    fdiv.x %fp0,%fp3",
    // fp0, fp1, fp4: q, u, v at its last
    "    fmove.l %d2,%fp0",
    "    fmul.s 56(%a0),%fp4",
    "    fmul.s 48(%a0),%fp0",
    "    fadd.x %fp6,%fp1",
    "    move.l %d7,%d6",
    "    subq.l #1,%d6",
    "    bne.s 8f",
    "    moveq #1,%d6",
    "8:",
    "    fmove.l %fp2,%d2",
    "    fmove.l %fp3,%d3",
    "    fadd.x %fp7,%fp4",
    "    fadd.x %fp5,%fp0",
    "    move.l %d2,32(%a2)",
    "    move.l %d3,36(%a2)",
    "    move.l %a3,4(%a2)",
    "    fmul.x %fp0,%fp2",
    "    fmul.x %fp0,%fp3",
    "    add.l %a5,%a3",
    "    fmul.l %d6,%fp0",
    "    move.l %a3,8(%a2)",
    "    move.l %d5,56(%a2)",
    "    fsub.x %fp2,%fp1",
    "    fsub.x %fp3,%fp4",
    "    fmove.s #0x3f800000,%fp2",
    "    fdiv.x %fp0,%fp2",
    "    fmul.x %fp2,%fp1",
    "    fmul.x %fp2,%fp4",
    "    addq.l #1,112(%a0)",
    "    fmove.l %fp1,%d2",
    "    fmove.l %fp4,%d3",
    "    move.l %d2,40(%a2)",
    "    move.l %d3,44(%a2)",
    "    move.w %d7,14(%a2)",
    "4:",
    "    fadd.d 24(%a0),%fp5",
    "    add.l 68(%a0),%d0",
    "    add.l 72(%a0),%d1",
    "    fadd.d 32(%a0),%fp6",
    "    add.l 84(%a0),%d4",
    "    addq.l #4,%a4",
    "    fadd.d 40(%a0),%fp7",
    "    add.l 92(%a0),%a1",
    "    cmp.l 100(%a0),%a1",
    "    bne.w 1b",
    "    sub.l #0x7fff,%d0",
    "    sub.l #0x7fff,%d1",
    "    fmove.d %fp5,(%a0)",
    "    fmove.d %fp6,8(%a0)",
    "    fmove.d %fp7,16(%a0)",
    "    move.l %d0,60(%a0)",
    "    move.l %d1,64(%a0)",
    "    move.l %d4,76(%a0)",
    "    move.l %a1,96(%a0)",
    "    move.l %a4,108(%a0)",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
);

/// A model triangle's set-up for the integer walker (`Spans::int_rows`). In: the corners
/// (screen x, y, 1/w, u, v with u, v 0..1 of the image) and the image's place in its page. Out:
/// `status` -2 (nothing to draw), -1 (for the float walker: a large depth range, coordinates past
/// 16000 or gradients too steep for 16.16), 0 (set up): the rows (first, middle corner's, end),
/// the edges in 16.16 at row centres (long and top from the first row, bottom from the middle
/// corner's), and u, v (16.16 texels) and depth (14.16) at the top corner's column `xt` (pixel
/// centre) on the first row, with their steps. Shared with `m2soft_model_setup`: keep the layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelSetup {
    pub c: [[f32; 5]; 3],
    pub ix: f32,
    pub iy: f32,
    pub iw: f32,
    pub ih: f32,
    /// `iw - 0.5`, `ih - 0.5`.
    pub iw_hi: f32,
    pub ih_hi: f32,
    /// Depth is `dscale - dscale_wn * (1/w)`.
    pub dscale: f32,
    pub dscale_wn: f32,
    /// The frame's rows.
    pub h: i32,
    pub status: i32,
    pub ya: i32,
    pub ym: i32,
    pub yb: i32,
    pub long_left: i32,
    pub xl0: i32,
    pub dl: i32,
    pub xt0: i32,
    pub dt: i32,
    pub xb0: i32,
    pub db: i32,
    pub xt: i32,
    pub u_row: i32,
    pub du_x: i32,
    pub du_y: i32,
    pub v_row: i32,
    pub dv_x: i32,
    pub dv_y: i32,
    pub d_row: i32,
    pub dd_x: i32,
    pub dd_y: i32,
}

/// `v <= lim`, false for NaN.
fn within(v: f32, lim: f32) -> bool {
    v <= lim
}

/// The reference for `m2soft_model_setup` (used off the 68k). The kernel keeps extended
/// precision between steps, so its results can differ in the last bits.
pub fn model_setup_ref(s: &mut ModelSetup) {
    const FIT: f32 = 16000.0;
    s.status = -1;
    if s.c
        .iter()
        .any(|p| !(within(p[0].abs(), FIT) && within(p[1].abs(), FIT)))
    {
        return;
    }
    let mut c = s.c;
    for p in &mut c {
        p[3] = s.ix + (p[3] * s.iw).clamp(0.5, s.iw_hi);
        p[4] = s.iy + (p[4] * s.ih).clamp(0.5, s.ih_hi);
    }
    let (e1x, e1y, e2x, e2y) = (
        c[1][0] - c[0][0],
        c[1][1] - c[0][1],
        c[2][0] - c[0][0],
        c[2][1] - c[0][1],
    );
    let area = e1x * e2y - e2x * e1y;
    s.status = -2;
    if area.abs() < 1e-3 {
        return;
    }
    let qmin = c[0][2].min(c[1][2]).min(c[2][2]);
    let qmax = c[0][2].max(c[1][2]).max(c[2][2]);
    if qmax > qmin * 1.1 {
        s.status = -1;
        return;
    }
    let inv = 1.0 / area;
    let (ga, gb, gc, gd) = (e2y * inv, e1y * inv, e1x * inv, e2x * inv);
    let grad = |n: usize| {
        let (a, b) = (c[1][n] - c[0][n], c[2][n] - c[0][n]);
        (a * ga - b * gb, b * gc - a * gd)
    };
    let (gq, gu, gv) = (grad(2), grad(3), grad(4));
    let sum = |g: (f32, f32)| g.0.abs() + g.1.abs();
    if !within(sum(gu), 15258.789)
        || !within(sum(gv), 15258.789)
        || !within(sum(gq) * s.dscale_wn, 1.0e9)
    {
        s.status = -1;
        return;
    }
    // Corners by their 16.16 heights (ties kept in order).
    let y16 = |k: usize| (c[k][1] * 65536.0) as i32;
    let (mut i0, mut i1, mut i2) = (0, 1, 2);
    let (mut v0, mut v1, mut v2) = (y16(0), y16(1), y16(2));
    if v1 < v0 {
        (i0, i1, v0, v1) = (i1, i0, v1, v0);
    }
    if v2 < v1 {
        (i1, i2, v1, v2) = (i2, i1, v2, v1);
    }
    if v1 < v0 {
        (i0, i1, v0, v1) = (i1, i0, v1, v0);
    }
    let row = |v: i32| (v + 0x7fff) >> 16;
    let ya = row(v0).max(0);
    let yb = row(v2).min(s.h);
    if ya >= yb {
        return;
    }
    let ym = row(v1).clamp(ya, yb);
    let (t, m, b) = (c[i0], c[i1], c[i2]);
    let cross = (b[0] - t[0]) * (m[1] - t[1]) - (m[0] - t[0]) * (b[1] - t[1]);
    let slope = |p: [f32; 5], q: [f32; 5]| {
        let dy = q[1] - p[1];
        if dy > 1e-6 {
            ((q[0] - p[0]) / dy).clamp(-FIT, FIT)
        } else {
            0.0
        }
    };
    let (sl, st, sb) = (slope(t, b), slope(t, m), slope(m, b));
    let fx = |a: f32| (a * 65536.0) as i32;
    let y0 = ya as f32 + 0.5;
    let dyt = y0 - t[1];
    let xt = t[0] as i32;
    let dxt = xt as f32 + 0.5 - t[0];
    *s = ModelSetup {
        status: 0,
        ya,
        ym,
        yb,
        long_left: i32::from(cross < 0.0),
        xl0: fx(t[0] + dyt * sl),
        dl: fx(sl),
        xt0: fx(t[0] + dyt * st),
        dt: fx(st),
        xb0: fx(m[0] + (ym as f32 + 0.5 - m[1]) * sb),
        db: fx(sb),
        xt,
        u_row: fx(gu.0 * dxt + gu.1 * dyt + t[3]),
        du_x: fx(gu.0),
        du_y: fx(gu.1),
        v_row: fx(gv.0 * dxt + gv.1 * dyt + t[4]),
        dv_x: fx(gv.0),
        dv_y: fx(gv.1),
        d_row: (s.dscale - s.dscale_wn * (gq.0 * dxt + gq.1 * dyt + t[2])) as i32,
        dd_x: (-s.dscale_wn * gq.0) as i32,
        dd_y: (-s.dscale_wn * gq.1) as i32,
        ..*s
    };
}

/// One instance's corner transform: the triangles facing the eye, each corner in clip space
/// and on screen (x, y, 1/w), and the screen rows they reach. `m2soft_model_xform` (68080
/// assembly) on the 68k, `model_xform_ref` elsewhere. Shared with the kernel: keep the layout.
#[repr(C)]
#[derive(Clone, Copy)]
struct Xform {
    mvp: [[f32; 4]; 4],
    /// The eye in the mesh's geometry space.
    eg: [f32; 3],
    sw: f32,
    sh: f32,
    fh: f32,
    tris: *const Tri,
    ntris: u32,
    surfaces: *const Surface,
    pos: *const [f32; 3],
    /// Outputs, advanced past what was written: three corners and one entry per triangle.
    screen: *mut [f32; 3],
    clip: *mut [f32; 4],
    front: *mut [u32; 2],
    inst: u32,
    /// The rows reached so far (a corner behind the eye makes it the whole height).
    y0: f32,
    y1: f32,
}

#[cfg(target_arch = "m68k")]
const _: () = {
    use core::mem::offset_of;
    assert!(core::mem::size_of::<Xform>() == 128);
    assert!(offset_of!(Xform, eg) == 64 && offset_of!(Xform, sw) == 76);
    assert!(offset_of!(Xform, sh) == 80 && offset_of!(Xform, fh) == 84);
    assert!(offset_of!(Xform, tris) == 88 && offset_of!(Xform, ntris) == 92);
    assert!(offset_of!(Xform, surfaces) == 96 && offset_of!(Xform, pos) == 100);
    assert!(offset_of!(Xform, screen) == 104 && offset_of!(Xform, clip) == 108);
    assert!(offset_of!(Xform, front) == 112 && offset_of!(Xform, inst) == 116);
    assert!(offset_of!(Xform, y0) == 120 && offset_of!(Xform, y1) == 124);
    assert!(core::mem::size_of::<Tri>() == 12 && core::mem::size_of::<Surface>() == 18);
    assert!(offset_of!(Surface, distance) == 12 && offset_of!(Surface, two_sided) == 16);
};

/// The reference for `m2soft_model_xform`; returns how many triangles face the eye.
///
/// # Safety
/// `tris` holds `ntris` triangles whose surfaces and corners are in `surfaces` and `pos`, and
/// the outputs have room for `3 * ntris` corners and `ntris` entries.
unsafe fn model_xform_ref(x: &mut Xform) -> u32 {
    // SAFETY: as the caller promises.
    unsafe {
        let tris = core::slice::from_raw_parts(x.tris, x.ntris as usize);
        let mut n = 0;
        for (ti, t) in tris.iter().enumerate() {
            let s = &*x.surfaces.add(t.surface as usize);
            let side =
                s.normal[0] * x.eg[0] + s.normal[1] * x.eg[1] + s.normal[2] * x.eg[2] + s.distance;
            if side <= 0.0 && !s.two_sided {
                continue;
            }
            for k in 0..3 {
                let c = mul_point(&x.mvp, *x.pos.add(t.first as usize + k));
                let scr = if c[3] > MIN_W && c[2] >= 0.0 {
                    let q = 1.0 / c[3];
                    let y = (1.0 - c[1] * q) * x.sh;
                    x.y0 = x.y0.min(y);
                    x.y1 = x.y1.max(y);
                    [(c[0] * q + 1.0) * x.sw, y, q]
                } else {
                    (x.y0, x.y1) = (0.0, x.fh);
                    [0.0; 3]
                };
                x.screen.write(scr);
                x.screen = x.screen.add(1);
                x.clip.write(c);
                x.clip = x.clip.add(1);
            }
            x.front.write([x.inst, ti as u32]);
            x.front = x.front.add(1);
            n += 1;
        }
        n
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_model_xform(x: *mut Xform) -> u32;
}

/// # Safety
/// As `model_xform_ref`.
#[cfg(target_arch = "m68k")]
unsafe fn model_xform(x: &mut Xform) -> u32 {
    // SAFETY: as the caller promises.
    unsafe { m2soft_model_xform(x) }
}

#[cfg(not(target_arch = "m68k"))]
use model_xform_ref as model_xform;

// `model_xform_ref` for the 68080. The rows reached are kept as float bits compared as integers:
// the same as the float min and max for positive rows, and any negative row clamps to 0 later
// either way. a0 the Xform, a1 the triangle, a3 its surface or corner, a4/a5/a6 the screen,
// clip and entry outputs; d2 MIN_W's bits, d3 the triangle's number, d4 those left, d5 those
// facing, d6/d7 the rows.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_model_xform",
    "m2soft_model_xform:",
    "    move.l 4(%sp),%a0",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l 88(%a0),%a1",
    "    move.l 92(%a0),%d4",
    "    move.l 104(%a0),%a4",
    "    move.l 108(%a0),%a5",
    "    move.l 112(%a0),%a6",
    "    move.l 120(%a0),%d6",
    "    move.l 124(%a0),%d7",
    "    moveq #0,%d3",
    "    moveq #0,%d5",
    "    move.l #0x3d880000,%d2",
    "    tst.l %d4",
    "    beq.w 9f",
    // the side of the triangle's surface the eye is on (surfaces are 18 bytes on the 68k)
    "1:  move.l 8(%a1),%d0",
    "    move.l %d0,%d1",
    "    lsl.l #4,%d0",
    "    add.l %d1,%d1",
    "    add.l %d1,%d0",
    "    movea.l 96(%a0),%a3",
    "    adda.l %d0,%a3",
    "    fmove.s (%a3),%fp0",
    "    fmul.s 64(%a0),%fp0",
    "    fmove.s 4(%a3),%fp1",
    "    fmul.s 68(%a0),%fp1",
    "    fmove.s 8(%a3),%fp2",
    "    fmul.s 72(%a0),%fp2",
    "    fadd.x %fp1,%fp0",
    "    fadd.x %fp2,%fp0",
    "    fadd.s 12(%a3),%fp0",
    "    fmove.s %fp0,%d0",
    "    tst.l %d0",
    "    bgt.s 2f",
    "    tst.b 16(%a3)",
    "    beq.w 8f",
    "2:  move.l (%a1),%d0",
    "    move.l %d0,%d1",
    "    lsl.l #3,%d0",
    "    lsl.l #2,%d1",
    "    add.l %d1,%d0",
    "    movea.l 100(%a0),%a3",
    "    adda.l %d0,%a3",
    "    bsr.w 5f",
    "    bsr.w 5f",
    "    bsr.w 5f",
    "    move.l 116(%a0),(%a6)+",
    "    move.l %d3,(%a6)+",
    "    addq.l #1,%d5",
    "8:  addq.l #1,%d3",
    "    lea 12(%a1),%a1",
    "    subq.l #1,%d4",
    "    bne.w 1b",
    "9:  move.l %a4,104(%a0)",
    "    move.l %a5,108(%a0)",
    "    move.l %a6,112(%a0)",
    "    move.l %d6,120(%a0)",
    "    move.l %d7,124(%a0)",
    "    move.l %d5,%d0",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    rts",
    // one corner at (a3): the four rows interleaved so the multiplies overlap
    "5:  fmove.s (%a0),%fp0",
    "    fmove.s 4(%a0),%fp1",
    "    fmove.s 8(%a0),%fp2",
    "    fmove.s 12(%a0),%fp3",
    "    fmul.s (%a3),%fp0",
    "    fmul.s (%a3),%fp1",
    "    fmul.s (%a3),%fp2",
    "    fmul.s (%a3),%fp3",
    "    fmove.s 16(%a0),%fp4",
    "    fmove.s 20(%a0),%fp5",
    "    fmove.s 24(%a0),%fp6",
    "    fmove.s 28(%a0),%fp7",
    "    fmul.s 4(%a3),%fp4",
    "    fmul.s 4(%a3),%fp5",
    "    fmul.s 4(%a3),%fp6",
    "    fmul.s 4(%a3),%fp7",
    "    fadd.x %fp4,%fp0",
    "    fadd.x %fp5,%fp1",
    "    fadd.x %fp6,%fp2",
    "    fadd.x %fp7,%fp3",
    "    fmove.s 32(%a0),%fp4",
    "    fmove.s 36(%a0),%fp5",
    "    fmove.s 40(%a0),%fp6",
    "    fmove.s 44(%a0),%fp7",
    "    fmul.s 8(%a3),%fp4",
    "    fmul.s 8(%a3),%fp5",
    "    fmul.s 8(%a3),%fp6",
    "    fmul.s 8(%a3),%fp7",
    "    fadd.x %fp4,%fp0",
    "    fadd.x %fp5,%fp1",
    "    fadd.x %fp6,%fp2",
    "    fadd.x %fp7,%fp3",
    "    fadd.s 48(%a0),%fp0",
    "    fadd.s 52(%a0),%fp1",
    "    fadd.s 56(%a0),%fp2",
    "    fadd.s 60(%a0),%fp3",
    "    fmove.s %fp0,(%a5)+",
    "    fmove.s %fp1,(%a5)+",
    "    fmove.s %fp2,(%a5)+",
    "    fmove.s %fp3,(%a5)+",
    "    lea 12(%a3),%a3",
    // w > MIN_W and z >= 0 (-0 included), else the whole height
    "    move.l -4(%a5),%d0",
    "    cmp.l %d2,%d0",
    "    ble.s 6f",
    "    move.l -8(%a5),%d0",
    "    bpl.s 7f",
    "    cmp.l #0x80000000,%d0",
    "    bne.s 6f",
    "7:  fmove.s #0x3f800000,%fp4",
    "    fsdiv.x %fp3,%fp4",
    "    fmul.x %fp4,%fp0",
    "    fmul.x %fp4,%fp1",
    "    fmove.s #0x3f800000,%fp5",
    "    fadd.s #0x3f800000,%fp0",
    "    fsub.x %fp1,%fp5",
    "    fmul.s 76(%a0),%fp0",
    "    fmul.s 80(%a0),%fp5",
    "    fmove.s %fp0,(%a4)+",
    "    fmove.s %fp5,(%a4)+",
    "    fmove.s %fp4,(%a4)+",
    "    move.l -8(%a4),%d0",
    "    cmp.l %d6,%d0",
    "    bge.s 3f",
    "    move.l %d0,%d6",
    "3:  cmp.l %d7,%d0",
    "    ble.s 4f",
    "    move.l %d0,%d7",
    "4:  rts",
    "6:  clr.l (%a4)+",
    "    clr.l (%a4)+",
    "    clr.l (%a4)+",
    "    moveq #0,%d6",
    "    move.l 84(%a0),%d7",
    "    rts",
);

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_model_setup(s: *mut ModelSetup);
}

/// The set-up used for drawing: `m2soft_model_setup` (68080 assembly) on the 68k, the Rust
/// reference elsewhere.
#[cfg(target_arch = "m68k")]
pub fn model_setup(s: &mut ModelSetup) {
    // SAFETY: plain data; the kernel reads and writes only `s`.
    unsafe { m2soft_model_setup(s) }
}

#[cfg(not(target_arch = "m68k"))]
pub use model_setup_ref as model_setup;

// `model_setup_ref` for the 68080 (extended precision between steps; float tests on the bits).
// a0 the set-up, a1 a scratch area: the corners with u, v in texels (0-59), the gradients of
// 1/w, u, v (60-83) and the slopes long, top, bottom (84-95).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_model_setup",
    "m2soft_model_setup:",
    "    move.l 4(%sp),%a0",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    movem.l %d2-%d7/%a2-%a5,-(%sp)",
    "    lea -96(%sp),%sp",
    "    move.l %sp,%a1",
    "    moveq #-1,%d0",
    "    move.l %d0,96(%a0)",
    // |x|, |y| <= 16000 at each corner (NaN fails), else the float walker
    "    move.l #0x8cf40000,%d1",
    "    move.l 0(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    "    move.l 4(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    "    move.l 20(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    "    move.l 24(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    "    move.l 40(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    "    move.l 44(%a0),%d0",
    "    add.l %d0,%d0",
    "    cmp.l %d1,%d0",
    "    bhi.w 98f",
    // corners to the scratch area: x, y, 1/w; u, v in page texels, clamped to [0.5, size - 0.5]
    "    move.l 0(%a0),0(%a1)",
    "    move.l 4(%a0),4(%a1)",
    "    move.l 8(%a0),8(%a1)",
    "    fmove.s 12(%a0),%fp0",
    "    fmul.s 68(%a0),%fp0",
    "    fmove.s 16(%a0),%fp1",
    "    fmul.s 72(%a0),%fp1",
    "    fmove.s %fp0,%d0",
    "    fmove.s %fp1,%d2",
    "    cmp.l #0x3f000000,%d0",
    "    bge.s 1f",
    "    move.l #0x3f000000,%d0",
    "1:  cmp.l 76(%a0),%d0",
    "    ble.s 2f",
    "    move.l 76(%a0),%d0",
    "2:  cmp.l #0x3f000000,%d2",
    "    bge.s 3f",
    "    move.l #0x3f000000,%d2",
    "3:  cmp.l 80(%a0),%d2",
    "    ble.s 4f",
    "    move.l 80(%a0),%d2",
    "4:  fmove.s %d0,%fp0",
    "    fmove.s %d2,%fp1",
    "    fadd.s 60(%a0),%fp0",
    "    fadd.s 64(%a0),%fp1",
    "    fmove.s %fp0,12(%a1)",
    "    fmove.s %fp1,16(%a1)",
    "    move.l 20(%a0),20(%a1)",
    "    move.l 24(%a0),24(%a1)",
    "    move.l 28(%a0),28(%a1)",
    "    fmove.s 32(%a0),%fp0",
    "    fmul.s 68(%a0),%fp0",
    "    fmove.s 36(%a0),%fp1",
    "    fmul.s 72(%a0),%fp1",
    "    fmove.s %fp0,%d0",
    "    fmove.s %fp1,%d2",
    "    cmp.l #0x3f000000,%d0",
    "    bge.s 1f",
    "    move.l #0x3f000000,%d0",
    "1:  cmp.l 76(%a0),%d0",
    "    ble.s 2f",
    "    move.l 76(%a0),%d0",
    "2:  cmp.l #0x3f000000,%d2",
    "    bge.s 3f",
    "    move.l #0x3f000000,%d2",
    "3:  cmp.l 80(%a0),%d2",
    "    ble.s 4f",
    "    move.l 80(%a0),%d2",
    "4:  fmove.s %d0,%fp0",
    "    fmove.s %d2,%fp1",
    "    fadd.s 60(%a0),%fp0",
    "    fadd.s 64(%a0),%fp1",
    "    fmove.s %fp0,32(%a1)",
    "    fmove.s %fp1,36(%a1)",
    "    move.l 40(%a0),40(%a1)",
    "    move.l 44(%a0),44(%a1)",
    "    move.l 48(%a0),48(%a1)",
    "    fmove.s 52(%a0),%fp0",
    "    fmul.s 68(%a0),%fp0",
    "    fmove.s 56(%a0),%fp1",
    "    fmul.s 72(%a0),%fp1",
    "    fmove.s %fp0,%d0",
    "    fmove.s %fp1,%d2",
    "    cmp.l #0x3f000000,%d0",
    "    bge.s 1f",
    "    move.l #0x3f000000,%d0",
    "1:  cmp.l 76(%a0),%d0",
    "    ble.s 2f",
    "    move.l 76(%a0),%d0",
    "2:  cmp.l #0x3f000000,%d2",
    "    bge.s 3f",
    "    move.l #0x3f000000,%d2",
    "3:  cmp.l 80(%a0),%d2",
    "    ble.s 4f",
    "    move.l 80(%a0),%d2",
    "4:  fmove.s %d0,%fp0",
    "    fmove.s %d2,%fp1",
    "    fadd.s 60(%a0),%fp0",
    "    fadd.s 64(%a0),%fp1",
    "    fmove.s %fp0,52(%a1)",
    "    fmove.s %fp1,56(%a1)",
    // edges e1 = c1 - c0, e2 = c2 - c0 (fp2-fp5: e1x e1y e2x e2y); area
    "    fmove.s (%a1),%fp0",
    "    fmove.s 4(%a1),%fp1",
    "    fmove.s 20(%a1),%fp2",
    "    fmove.s 24(%a1),%fp3",
    "    fmove.s 40(%a1),%fp4",
    "    fmove.s 44(%a1),%fp5",
    "    fsub.x %fp0,%fp2",
    "    fsub.x %fp1,%fp3",
    "    fsub.x %fp0,%fp4",
    "    fsub.x %fp1,%fp5",
    "    fmove.x %fp2,%fp6",
    "    fmul.x %fp5,%fp6",
    "    fmove.x %fp4,%fp7",
    "    fmul.x %fp3,%fp7",
    "    fsub.x %fp7,%fp6",
    "    moveq #-2,%d0",
    "    move.l %d0,96(%a0)",
    "    fmove.s %fp6,%d0",
    "    and.l #0x7fffffff,%d0",
    "    cmp.l #0x3a83126f,%d0",
    "    bcs.w 99f",
    "    fmove.s #0x3f800000,%fp7",
    "    fdiv.x %fp6,%fp7",
    // while it divides: a depth range over 10% goes to the float walker (1/w is positive)
    "    move.l 8(%a1),%d3",
    "    move.l %d3,%d4",
    "    move.l 28(%a1),%d0",
    "    move.l 48(%a1),%d1",
    "    cmp.l %d0,%d3",
    "    ble.s 1f",
    "    move.l %d0,%d3",
    "1:  cmp.l %d0,%d4",
    "    bge.s 2f",
    "    move.l %d0,%d4",
    "2:  cmp.l %d1,%d3",
    "    ble.s 3f",
    "    move.l %d1,%d3",
    "3:  cmp.l %d1,%d4",
    "    bge.s 4f",
    "    move.l %d1,%d4",
    "4:  fmove.s %d3,%fp0",
    "    fmul.s #0x3f8ccccd,%fp0",
    "    fmove.s %fp0,%d3",
    "    cmp.l %d3,%d4",
    "    bgt.w 98f",
    // A..D = (e2y, e1y, e1x, e2x) / area in fp5 fp3 fp2 fp4; per value g = (a A - b B, b C - a D)
    "    fmul.x %fp7,%fp2",
    "    fmul.x %fp7,%fp3",
    "    fmul.x %fp7,%fp4",
    "    fmul.x %fp7,%fp5",
    "    fmove.s 28(%a1),%fp0",
    "    fsub.s 8(%a1),%fp0",
    "    fmove.s 48(%a1),%fp1",
    "    fsub.s 8(%a1),%fp1",
    "    fmove.x %fp0,%fp6",
    "    fmul.x %fp5,%fp6",
    "    fmove.x %fp1,%fp7",
    "    fmul.x %fp3,%fp7",
    "    fmul.x %fp2,%fp1",
    "    fmul.x %fp4,%fp0",
    "    fsub.x %fp7,%fp6",
    "    fsub.x %fp0,%fp1",
    "    fmove.s %fp6,60(%a1)",
    "    fmove.s %fp1,64(%a1)",
    "    fmove.s 32(%a1),%fp0",
    "    fsub.s 12(%a1),%fp0",
    "    fmove.s 52(%a1),%fp1",
    "    fsub.s 12(%a1),%fp1",
    "    fmove.x %fp0,%fp6",
    "    fmul.x %fp5,%fp6",
    "    fmove.x %fp1,%fp7",
    "    fmul.x %fp3,%fp7",
    "    fmul.x %fp2,%fp1",
    "    fmul.x %fp4,%fp0",
    "    fsub.x %fp7,%fp6",
    "    fsub.x %fp0,%fp1",
    "    fmove.s %fp6,68(%a1)",
    "    fmove.s %fp1,72(%a1)",
    "    fmove.s 36(%a1),%fp0",
    "    fsub.s 16(%a1),%fp0",
    "    fmove.s 56(%a1),%fp1",
    "    fsub.s 16(%a1),%fp1",
    "    fmove.x %fp0,%fp6",
    "    fmul.x %fp5,%fp6",
    "    fmove.x %fp1,%fp7",
    "    fmul.x %fp3,%fp7",
    "    fmul.x %fp2,%fp1",
    "    fmul.x %fp4,%fp0",
    "    fsub.x %fp7,%fp6",
    "    fsub.x %fp0,%fp1",
    "    fmove.s %fp6,76(%a1)",
    "    fmove.s %fp1,80(%a1)",
    // gradients too steep for 16.16 (or NaN): the float walker
    "    fmove.s 68(%a1),%fp0",
    "    fabs.x %fp0,%fp0",
    "    fmove.s 72(%a1),%fp1",
    "    fabs.x %fp1,%fp1",
    "    fadd.x %fp1,%fp0",
    "    fmove.s %fp0,%d0",
    "    cmp.l #0x466e6b28,%d0",
    "    bhi.w 98f",
    "    fmove.s 76(%a1),%fp0",
    "    fabs.x %fp0,%fp0",
    "    fmove.s 80(%a1),%fp1",
    "    fabs.x %fp1,%fp1",
    "    fadd.x %fp1,%fp0",
    "    fmove.s %fp0,%d0",
    "    cmp.l #0x466e6b28,%d0",
    "    bhi.w 98f",
    "    fmove.s 60(%a1),%fp0",
    "    fabs.x %fp0,%fp0",
    "    fmove.s 64(%a1),%fp1",
    "    fabs.x %fp1,%fp1",
    "    fadd.x %fp1,%fp0",
    "    fmul.s 88(%a0),%fp0",
    "    fmove.s %fp0,%d0",
    "    cmp.l #0x4e6e6b28,%d0",
    "    bhi.w 98f",
    // corners by 16.16 height (ties kept): d1-d3, a3-a5 top, middle, bottom; rows d4 first, d6 middle, d5 end
    "    fmove.s 4(%a1),%fp0",
    "    fmove.s 24(%a1),%fp1",
    "    fmove.s 44(%a1),%fp2",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp2,%fp2",
    "    fmove.l %fp0,%d1",
    "    fmove.l %fp1,%d2",
    "    fmove.l %fp2,%d3",
    "    move.l %a1,%a3",
    "    lea 20(%a1),%a4",
    "    lea 40(%a1),%a5",
    "    cmp.l %d1,%d2",
    "    bge.s 1f",
    "    exg %d1,%d2",
    "    exg %a3,%a4",
    "1:  cmp.l %d2,%d3",
    "    bge.s 2f",
    "    exg %d2,%d3",
    "    exg %a4,%a5",
    "2:  cmp.l %d1,%d2",
    "    bge.s 3f",
    "    exg %d1,%d2",
    "    exg %a3,%a4",
    "3:  move.l %d1,%d4",
    "    add.l #0x7fff,%d4",
    "    swap %d4",
    "    ext.l %d4",
    "    bpl.s 4f",
    "    moveq #0,%d4",
    "4:  move.l %d3,%d5",
    "    add.l #0x7fff,%d5",
    "    swap %d5",
    "    ext.l %d5",
    "    cmp.l 92(%a0),%d5",
    "    ble.s 5f",
    "    move.l 92(%a0),%d5",
    "5:  cmp.l %d5,%d4",
    "    bge.w 99f",
    "    move.l %d2,%d6",
    "    add.l #0x7fff,%d6",
    "    swap %d6",
    "    ext.l %d6",
    "    cmp.l %d4,%d6",
    "    bge.s 6f",
    "    move.l %d4,%d6",
    "6:  cmp.l %d5,%d6",
    "    ble.s 7f",
    "    move.l %d5,%d6",
    "7:  move.l %d4,100(%a0)",
    "    move.l %d6,104(%a0)",
    "    move.l %d5,108(%a0)",
    // long edge on the left when (bx - tx)(my - ty) - (mx - tx)(by - ty) < 0; the slopes
    "    fmove.s (%a5),%fp0",
    "    fsub.s (%a3),%fp0",
    "    fmove.s 4(%a4),%fp1",
    "    fsub.s 4(%a3),%fp1",
    "    fmove.s (%a4),%fp2",
    "    fsub.s (%a3),%fp2",
    "    fmove.s 4(%a5),%fp3",
    "    fsub.s 4(%a3),%fp3",
    "    fmove.x %fp0,%fp4",
    "    fmul.x %fp1,%fp4",
    "    fmove.x %fp2,%fp5",
    "    fmul.x %fp3,%fp5",
    "    fsub.x %fp5,%fp4",
    "    fmove.s %fp4,%d0",
    "    rol.l #1,%d0",
    "    moveq #1,%d1",
    "    and.l %d1,%d0",
    "    move.l %d0,112(%a0)",
    "    fmove.s (%a5),%fp4",
    "    fsub.s (%a4),%fp4",
    "    fmove.s 4(%a5),%fp5",
    "    fsub.s 4(%a4),%fp5",
    "    fmove.s %fp3,%d0",
    "    cmp.l #0x358637bd,%d0",
    "    ble.s 1f",
    "    fdiv.x %fp3,%fp0",
    "    fmove.s %fp0,%d0",
    "    bsr.w 50f",
    "    bra.s 2f",
    "1:  moveq #0,%d0",
    "2:  move.l %d0,84(%a1)",
    "    fmove.s %fp1,%d0",
    "    cmp.l #0x358637bd,%d0",
    "    ble.s 1f",
    "    fdiv.x %fp1,%fp2",
    "    fmove.s %fp2,%d0",
    "    bsr.w 50f",
    "    bra.s 2f",
    "1:  moveq #0,%d0",
    "2:  move.l %d0,88(%a1)",
    "    fmove.s %fp5,%d0",
    "    cmp.l #0x358637bd,%d0",
    "    ble.s 1f",
    "    fdiv.x %fp5,%fp4",
    "    fmove.s %fp4,%d0",
    "    bsr.w 50f",
    "    bra.s 2f",
    "1:  moveq #0,%d0",
    "2:  move.l %d0,92(%a1)",
    // edges in 16.16: long and top at the first row's centre, bottom at the middle corner's row
    "    fmove.l %d4,%fp7",
    "    fadd.s #0x3f000000,%fp7",
    "    fsub.s 4(%a3),%fp7",
    "    fmove.s 84(%a1),%fp0",
    "    fmul.x %fp7,%fp0",
    "    fadd.s (%a3),%fp0",
    "    fmove.s 88(%a1),%fp1",
    "    fmul.x %fp7,%fp1",
    "    fadd.s (%a3),%fp1",
    "    fmove.l %d6,%fp2",
    "    fadd.s #0x3f000000,%fp2",
    "    fsub.s 4(%a4),%fp2",
    "    fmul.s 92(%a1),%fp2",
    "    fadd.s (%a4),%fp2",
    "    fmove.s 84(%a1),%fp3",
    "    fmove.s 88(%a1),%fp4",
    "    fmove.s 92(%a1),%fp5",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fmul.s #0x47800000,%fp3",
    "    fmul.s #0x47800000,%fp4",
    "    fmul.s #0x47800000,%fp5",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp2,%fp2",
    "    fintrz.x %fp3,%fp3",
    "    fintrz.x %fp4,%fp4",
    "    fintrz.x %fp5,%fp5",
    "    fmove.l %fp0,116(%a0)",
    "    fmove.l %fp3,120(%a0)",
    "    fmove.l %fp1,124(%a0)",
    "    fmove.l %fp4,128(%a0)",
    "    fmove.l %fp2,132(%a0)",
    "    fmove.l %fp5,136(%a0)",
    // u, v, depth at the top corner's column (pixel centre) on the first row: fp0 dx, fp7 dy
    "    fmove.s (%a3),%fp0",
    "    fintrz.x %fp0,%fp0",
    "    fmove.l %fp0,140(%a0)",
    "    fadd.s #0x3f000000,%fp0",
    "    fsub.s (%a3),%fp0",
    "    fmove.s 68(%a1),%fp1",
    "    fmul.x %fp0,%fp1",
    "    fmove.s 72(%a1),%fp2",
    "    fmul.x %fp7,%fp2",
    "    fmove.s 76(%a1),%fp3",
    "    fmul.x %fp0,%fp3",
    "    fmove.s 80(%a1),%fp4",
    "    fmul.x %fp7,%fp4",
    "    fmove.s 60(%a1),%fp5",
    "    fmul.x %fp0,%fp5",
    "    fmove.s 64(%a1),%fp6",
    "    fmul.x %fp7,%fp6",
    "    fadd.x %fp2,%fp1",
    "    fadd.x %fp4,%fp3",
    "    fadd.x %fp6,%fp5",
    "    fadd.s 12(%a3),%fp1",
    "    fadd.s 16(%a3),%fp3",
    "    fadd.s 8(%a3),%fp5",
    "    fmul.s 88(%a0),%fp5",
    "    fneg.x %fp5,%fp5",
    "    fadd.s 84(%a0),%fp5",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp3",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp3,%fp3",
    "    fintrz.x %fp5,%fp5",
    "    fmove.l %fp1,144(%a0)",
    "    fmove.l %fp3,156(%a0)",
    "    fmove.l %fp5,168(%a0)",
    "    fmove.s 68(%a1),%fp0",
    "    fmove.s 72(%a1),%fp1",
    "    fmove.s 76(%a1),%fp2",
    "    fmove.s 80(%a1),%fp3",
    "    fmove.s 60(%a1),%fp4",
    "    fmove.s 64(%a1),%fp5",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fmul.s #0x47800000,%fp3",
    "    fmove.s 88(%a0),%fp6",
    "    fneg.x %fp6,%fp6",
    "    fmul.x %fp6,%fp4",
    "    fmul.x %fp6,%fp5",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp2,%fp2",
    "    fintrz.x %fp3,%fp3",
    "    fintrz.x %fp4,%fp4",
    "    fintrz.x %fp5,%fp5",
    "    fmove.l %fp0,148(%a0)",
    "    fmove.l %fp1,152(%a0)",
    "    fmove.l %fp2,160(%a0)",
    "    fmove.l %fp3,164(%a0)",
    "    fmove.l %fp4,172(%a0)",
    "    fmove.l %fp5,176(%a0)",
    "    clr.l 96(%a0)",
    "99: lea 96(%sp),%sp",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a5",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    rts",
    "98: moveq #-1,%d0",
    "    move.l %d0,96(%a0)",
    "    bra.s 99b",
    // d0: a single clamped to +-16000 (NaN too)
    "50: move.l %d0,%d1",
    "    and.l #0x7fffffff,%d1",
    "    cmp.l #0x467a0000,%d1",
    "    bls.s 51f",
    "    and.l #0x80000000,%d0",
    "    or.l #0x467a0000,%d0",
    "51: rts",
);

const _: () = {
    assert!(core::mem::size_of::<ModelSetup>() == 180);
    assert!(core::mem::offset_of!(ModelSetup, ix) == 60);
    assert!(core::mem::offset_of!(ModelSetup, h) == 92);
    assert!(core::mem::offset_of!(ModelSetup, status) == 96);
    assert!(core::mem::offset_of!(ModelSetup, long_left) == 112);
    assert!(core::mem::offset_of!(ModelSetup, xt) == 140);
    assert!(core::mem::offset_of!(ModelSetup, dd_y) == 176);
};

/// Triangles as Maggie spans with depth (or the stand-in off the 68k).
struct Spans<'a> {
    pixels: &'a mut [u16],
    dirty: &'a mut [(u16, u16)],
    width: i32,
    height: i32,
    depth: &'a mut [u16],
    pages: &'a SpritePages,
    w_near: f32,
    #[cfg_attr(target_arch = "m68k", allow(dead_code))]
    shade: u32,
    texture: u32,
    float_triangles: u32,
    float_spans: u32,
    /// The set-up's input and output, its per-frame and per-image fields filled once.
    setup: ModelSetup,
    /// The image `setup` holds and its place.
    image: u32,
    place: Place,
    /// The walker's state, its per-frame fields filled once (the 68k path).
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    zr: ZRows,
}

impl<'a> Spans<'a> {
    fn begin(
        frame: &'a mut Frame16,
        depth: &'a mut [u16],
        dirty: &'a mut [(u16, u16)],
        pages: &'a SpritePages,
        (w_near, shade): (f32, u32),
    ) -> Self {
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            w16(MODE, 0x0006);
            w16(TEX_SIZE, crate::sprites::PAGE_LOG2);
            w16(LIGHT, 0xffff);
            w16(LIGHT_DELTA, 0);
            w32(LIGHT_RGBA, shade);
            w16(MODULO, 2);
        }
        let (width, height) = (frame.width as i32, frame.height as i32);
        let dscale = DEPTH_MAX * 16384.0;
        let pixels = frame.pixels_mut();
        let zr = ZRows {
            dxl: 0,
            dxr: 0,
            dudy: 0,
            dvdy: 0,
            dddy: 0,
            row_bytes: width * 2,
            row_end: core::ptr::null_mut(),
            w: width,
            xl: 0,
            xr: 0,
            ur: 0,
            vr: 0,
            dr: 0,
            dudx: 0,
            dvdx: 0,
            dddx: 0,
            row: core::ptr::null_mut(),
            // Used by the 68k kernel only (32-bit addresses there).
            zoff: (depth.as_ptr() as isize).wrapping_sub(pixels.as_ptr() as isize) as i32,
            dirty: core::ptr::null_mut(),
            spans: 0,
        };
        Self {
            pixels,
            dirty,
            width,
            height,
            depth,
            pages,
            w_near,
            shade,
            texture: u32::MAX,
            float_triangles: 0,
            float_spans: 0,
            setup: ModelSetup {
                dscale,
                dscale_wn: dscale * w_near,
                h: height,
                ..Default::default()
            },
            image: u32::MAX,
            place: Place {
                page: 0,
                x: 0,
                y: 0,
                w: 0,
                h: 0,
                log2: crate::sprites::PAGE_LOG2,
            },
            zr,
        }
    }

    fn finish(&self) {
        self.pages.finish();
    }

    /// One triangle: screen x, y, 1/w, u, v (0..1 of the image) of each corner. The spans it
    /// drew. Most go to the integer walker (`int_rows`) after `model_setup`; those with a large
    /// depth range or huge coordinates to the float walker.
    fn triangle(&mut self, v: &[[f32; 5]; 3], image: u32) -> u32 {
        if image != self.image {
            let Some(pl) = self.pages.place(image) else {
                return 0;
            };
            // The walkers count in texels of a 1024 page whatever the texture's size: `k` of them
            // to a texel. The image's 0..1 runs from the middle of its first texel to the middle
            // of its last but for the half unit the set-up keeps clear itself.
            let k = f32::from(1u16 << (crate::sprites::PAGE_LOG2 - pl.log2));
            let inset = 0.5 * (k - 1.0);
            let (iw, ih) = (
                f32::from(pl.w) * k - 2.0 * inset,
                f32::from(pl.h) * k - 2.0 * inset,
            );
            let s = &mut self.setup;
            (s.ix, s.iy) = (f32::from(pl.x) * k + inset, f32::from(pl.y) * k + inset);
            (s.iw, s.ih, s.iw_hi, s.ih_hi) = (iw, ih, iw - 0.5, ih - 0.5);
            self.image = image;
            self.place = pl;
        }
        self.setup.c = *v;
        model_setup(&mut self.setup);
        let pl = self.place;
        match self.setup.status {
            0 => {
                self.set_texture(image, pl);
                self.rows(pl.page)
            }
            -1 => self.float_triangle(v, image, pl),
            _ => 0,
        }
    }

    /// The rows of the set-up triangle in `setup` (status 0), its texture set.
    #[cfg(target_arch = "m68k")]
    fn rows(&mut self, _page: u16) -> u32 {
        // SAFETY: status 0 keeps the rows inside the frame (and the dirty list); the state's
        // per-frame fields are this frame's.
        unsafe {
            m2soft_model_rows(
                &self.setup,
                &mut self.zr,
                self.pixels.as_mut_ptr(),
                self.dirty.as_mut_ptr().cast(),
            )
        }
    }

    #[cfg(not(target_arch = "m68k"))]
    fn rows(&mut self, page: u16) -> u32 {
        let s = self.setup;
        self.int_rows(&s, page)
    }

    fn set_texture(&mut self, image: u32, pl: Place) {
        if self.texture != image {
            self.texture = image;
            #[cfg(target_arch = "m68k")]
            {
                use crate::maggie::regs::*;
                w32(TEXTURE, self.pages.page_ptr(pl.page) as u32);
                w16(TEX_SIZE, pl.log2);
            }
            #[cfg(not(target_arch = "m68k"))]
            let _ = pl;
        }
    }

    /// The rows of a set-up triangle (`model_setup` status 0), in 16.16 integers: the edges step
    /// per row, and u, v and depth come from their planes at each span's first pixel.
    #[cfg_attr(target_arch = "m68k", allow(dead_code))]
    fn int_rows(&mut self, s: &ModelSetup, page: u16) -> u32 {
        let fwi = self.width;
        // u, v and depth at column 0 of the first row (the sums wrap exactly).
        let at0 = |row: i32, dx: i32| row.wrapping_sub(dx.wrapping_mul(s.xt));
        let mut st = ZRows {
            dxl: 0,
            dxr: 0,
            dudy: s.du_y,
            dvdy: s.dv_y,
            dddy: s.dd_y,
            row_bytes: fwi * 2,
            row_end: core::ptr::null_mut(),
            w: fwi,
            xl: 0,
            xr: 0,
            ur: at0(s.u_row, s.du_x),
            vr: at0(s.v_row, s.dv_x),
            dr: at0(s.d_row, s.dd_x),
            dudx: s.du_x,
            dvdx: s.dv_x,
            dddx: s.dd_x,
            // SAFETY: ya < yb <= height, so the row is inside the frame (and its dirty entry).
            row: unsafe { self.pixels.as_mut_ptr().add((s.ya * fwi) as usize) },
            // Used by the 68k kernel only (32-bit addresses there).
            zoff: (self.depth.as_ptr() as isize).wrapping_sub(self.pixels.as_ptr() as isize) as i32,
            // SAFETY: as above.
            dirty: unsafe { self.dirty.as_mut_ptr().add(s.ya as usize) }.cast(),
            spans: 0,
        };
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            w32(U_DELTA, (s.du_x >> 2) as u32);
            w32(V_DELTA, (s.dv_x >> 2) as u32);
            w32(DEPTH_DELTA, (s.dd_x << 2) as u32);
        }
        let long_left = s.long_left != 0;
        let mut x_long = s.xl0;
        // The two halves: above the middle corner's row with the top edge, then the bottom edge.
        for (y_from, y_to, x_short, dx_short) in
            [(s.ya, s.ym, s.xt0, s.dt), (s.ym, s.yb, s.xb0, s.db)]
        {
            if y_to <= y_from {
                continue;
            }
            (st.xl, st.dxl, st.xr, st.dxr) = if long_left {
                (x_long, s.dl, x_short, dx_short)
            } else {
                (x_short, dx_short, x_long, s.dl)
            };
            // SAFETY: y_to <= height.
            st.row_end = unsafe { st.row.add(((y_to - y_from) * fwi) as usize) };
            // SAFETY: rows y_from..y_to of the frame, depth band and dirty list; the triangle's
            // texture is set.
            unsafe { self.z_rows(&mut st, page) };
            x_long = if long_left { st.xl } else { st.xr };
        }
        st.spans
    }

    /// The float walker, for triangles the integer one (`int_rows`) does not take: the edges in
    /// floats, texture coordinates exact at each span's ends when the depth range is large, and a
    /// plane over the screen (affine, as Maggie steps) when it is small.
    fn float_triangle(&mut self, v: &[[f32; 5]; 3], image: u32, pl: Place) -> u32 {
        let (fw, fh) = (self.width, self.height);
        let (ix, iy, iw, ih) = (self.setup.ix, self.setup.iy, self.setup.iw, self.setup.ih);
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
        self.set_texture(image, pl);
        self.float_triangles += 1;
        // Near walls and roofs: the common case, with its own kernel.
        let fits = |p: &[f32; 5]| within(p[0].abs(), 16000.0) && within(p[1].abs(), 16000.0);
        let steep = (pq.1.abs() + pq.2.abs()) * self.setup.dscale_wn;
        if perspective && within(steep, 1.0e9) && c.iter().all(fits) {
            let fx = |a: f32| (a * 65536.0) as i32;
            let clamped = |s: f32| s.clamp(-16000.0, 16000.0);
            let (s_long, s_top, s_bot) = (clamped(s_long), clamped(s_top), clamped(s_bot));
            let y0 = ya as f32 + 0.5;
            let ym = ceil_i(m[1] - 0.5).clamp(ya, yb);
            // The values at column 0's centre on the first row, from the top corner.
            let (dx, dy) = (
                f64::from(0.5f32) - f64::from(t[0]),
                f64::from(y0) - f64::from(t[1]),
            );
            let at0 = |n: usize, p: (f32, f32, f32)| {
                f64::from(t[n]) + f64::from(p.1) * dx + f64::from(p.2) * dy
            };
            // Depth on the first row at the top corner's column, then back to column 0.
            let xt = t[0] as i32;
            let q_top = pq.1 * (xt as f32 + 0.5 - t[0]) + pq.2 * (y0 - t[1]) + t[2];
            let wn = self.setup.dscale_wn;
            let d_x = (-wn * pq.1) as i32;
            let d_top = (self.setup.dscale - wn * q_top) as i32;
            const T: f64 = 16384.0;
            let mut st = PRows {
                q: at0(2, pq),
                u: at0(3, pu) * T,
                v: at0(4, pv) * T,
                q_y: f64::from(pq.2),
                u_y: f64::from(pu.2) * T,
                v_y: f64::from(pv.2) * T,
                q_x: pq.1,
                u_x: pu.1 * T as f32,
                v_x: pv.1 * T as f32,
                xl: 0,
                xr: 0,
                dxl: 0,
                dxr: 0,
                d: d_top.wrapping_sub(d_x.wrapping_mul(xt)),
                d_x,
                d_y: (-wn * pq.2) as i32,
                w: fw,
                row_bytes: fw * 2,
                // SAFETY: ya < yb <= height, so the row is inside the frame (and its dirty entry).
                row: unsafe { self.pixels.as_mut_ptr().add((ya * fw) as usize) },
                row_end: core::ptr::null_mut(),
                zoff: self.zr.zoff,
                // SAFETY: as above.
                dirty: unsafe { self.dirty.as_mut_ptr().add(ya as usize) }.cast(),
                spans: 0,
            };
            let mut x_long = fx(t[0] + (y0 - t[1]) * s_long);
            for (y_from, y_to, x_short, d_short) in [
                (ya, ym, t[0] + (y0 - t[1]) * s_top, s_top),
                (ym, yb, m[0] + (ym as f32 + 0.5 - m[1]) * s_bot, s_bot),
            ] {
                if y_to <= y_from {
                    continue;
                }
                let (long, short) = ((x_long, fx(s_long)), (fx(x_short), fx(d_short)));
                let (l, r) = if long_left {
                    (long, short)
                } else {
                    (short, long)
                };
                (st.xl, st.dxl, st.xr, st.dxr) = (l.0, l.1, r.0, r.1);
                // SAFETY: y_to <= height; rows y_from..y_to of the frame, depth band and dirty
                // list; the triangle's texture is set.
                unsafe {
                    st.row_end = st.row.add(((y_to - y_from) * fw) as usize);
                    self.p_rows(&mut st, pl.page);
                }
                x_long = if long_left { st.xl } else { st.xr };
            }
            self.float_spans += st.spans;
            return st.spans;
        }
        let dscale = DEPTH_MAX * 65536.0;
        let ddx = trunc_i(-dscale * self.w_near * pq.1);
        let fx = |a: f32| trunc_i(a * 65536.0);
        let (du_aff, dv_aff) = (fx(pu.1), fx(pv.1));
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
        self.float_spans += spans;
        spans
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

    /// As `z_rows`, with the texture exact at both ends of each span (`PRows`).
    ///
    /// # Safety
    /// As `z_rows`'s.
    #[cfg(not(target_arch = "m68k"))]
    unsafe fn p_rows(&mut self, st: &mut PRows, page: u16) {
        let base = self.pixels.as_ptr();
        while st.row != st.row_end {
            let x0 = (st.xl.wrapping_add(0x7fff) >> 16).max(0);
            let x1 = (st.xr.wrapping_add(0x7fff) >> 16).min(st.w);
            // SAFETY: the caller's contract.
            let row = unsafe { st.row.offset_from(base) } as usize;
            if x1 > x0 {
                self.mark((row / st.w as usize) as i32, x0, x1);
                let at = |v: f64, step: f32, x: i32| v + f64::from(step) * f64::from(x);
                let (qs, qe) = (at(st.q, st.q_x, x0), at(st.q, st.q_x, x1 - 1));
                let k = 1.0 / (qe * f64::from((x1 - x0 - 1).max(1)));
                let texture = |v: f64, step: f32| {
                    let v0 = at(v, step, x0) / qs;
                    let dv = (at(v, step, x1 - 1) - v0 * qe) * k;
                    // `span` takes 16.16 texels.
                    ((v0 * 4.0) as i32, (dv * 4.0) as i32)
                };
                let ((u, du), (v, dv)) = (texture(st.u, st.u_x), texture(st.v, st.v_x));
                let d = st.d.wrapping_add(st.d_x.wrapping_mul(x0)).max(0) as u32;
                self.span(
                    row + x0 as usize,
                    (x1 - x0) as usize,
                    (u, du, v, dv),
                    (d << 2, st.d_x << 2),
                    page,
                );
                st.spans += 1;
            }
            st.xl = st.xl.wrapping_add(st.dxl);
            st.xr = st.xr.wrapping_add(st.dxr);
            st.q += st.q_y;
            st.u += st.u_y;
            st.v += st.v_y;
            st.d = st.d.wrapping_add(st.d_y);
            // SAFETY: the caller's contract.
            st.row = unsafe { st.row.byte_add(st.row_bytes as usize) };
            st.dirty = unsafe { st.dirty.add(2) };
        }
    }

    #[cfg(target_arch = "m68k")]
    #[inline(always)]
    unsafe fn p_rows(&mut self, st: &mut PRows, _page: u16) {
        // SAFETY: the caller's contract.
        unsafe { m2soft_p_rows(st) };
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
            let log2 = u32::from(self.place.log2);
            let (p, down) = (1i32 << log2, 26 - log2);
            let light = crate::fog::light();
            let (mut u, mut v, mut d) = (u0, v0, d0);
            for (px, z) in dest.iter_mut().zip(zdest.iter_mut()) {
                let zd = (d >> 16) as u16;
                if zd <= *z {
                    let t = tex[(((v >> down) & (p - 1)) * p + ((u >> down) & (p - 1))) as usize];
                    if t != crate::sprites::TRANSPARENT {
                        *px = crate::shade::mul565(crate::fog::mul565(t, light), self.shade);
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

/// Draws `n` pseudo-random triangles (some near, some far, some steep in depth) over a 640x480
/// frame with depth, through the drawing path used for models: the frame's pixels. For checking
/// changes to the triangle code (`modtest`).
#[doc(hidden)]
pub fn draw_test_triangles(n: usize, seed: u32) -> Vec<u16> {
    let mut seed = seed;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    // Four 64x64 images of stripes in different colours.
    let images: Vec<Vec<u8>> = (0..4u32)
        .map(|k| {
            (0..64 * 64)
                .flat_map(|i| {
                    let (x, y) = (i % 64, i / 64);
                    let on = (x / (4 + k) + y / (3 + k)) % 2 == 0;
                    [
                        if on { 200 } else { 40 },
                        (x * 4) as u8,
                        (y * 4) as u8,
                        if k == 3 && x % 7 == 0 { 0 } else { 255 },
                    ]
                })
                .collect()
        })
        .collect();
    let refs: Vec<(u32, u32, &[u8])> = images.iter().map(|v| (64, 64, v.as_slice())).collect();
    let pages = SpritePages::build(&refs[..], Vec::new(), None);
    let (w, h) = (640u32, 480u32);
    let mut frame = Frame16::new(w, h);
    frame.clear();
    let mut depth = vec![0xffffu16; (w * h) as usize];
    let mut dirty = vec![(u16::MAX, 0u16); h as usize];
    let mut sp = Spans::begin(
        &mut frame,
        &mut depth,
        &mut dirty,
        &pages,
        (MIN_W, crate::shade::WHITE),
    );
    for i in 0..n {
        let (cx, cy) = (rnd(-80.0, 720.0), rnd(-80.0, 560.0));
        let size = if i.is_multiple_of(13) {
            400.0
        } else {
            rnd(2.0, 60.0)
        };
        let q = rnd(0.02, 10.0);
        let dq = if i.is_multiple_of(5) { 0.5 } else { 0.02 };
        let mut v = [[0.0f32; 5]; 3];
        for c in &mut v {
            *c = [
                cx + rnd(-size, size),
                cy + rnd(-size, size),
                q * (1.0 + rnd(-dq, dq)),
                rnd(-0.1, 1.1),
                rnd(-0.1, 1.1),
            ];
        }
        sp.triangle(&v, i as u32 % 4);
    }
    sp.finish();
    frame.pixels().to_vec()
}

/// Random model triangles through `model_setup` (the kernel on the 68k) and `model_setup_ref`:
/// how many there were, how many statuses or rows differ, and the largest difference in the
/// edges (16.16 pixels), texture values (16.16 texels) and depth values (14.16), at the first
/// row and in the steps.
#[doc(hidden)]
pub fn selftest_setup(n: usize) -> (usize, usize, usize, [u32; 3]) {
    let mut seed = 0x0bad_cafeu32;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    let (mut status, mut rows, mut worst) = (0, 0, [0u32; 3]);
    for i in 0..n {
        let s0 = test_setup(&mut rnd, i);
        let (mut a, mut b) = (s0, s0);
        model_setup_ref(&mut a);
        model_setup(&mut b);
        if a.status != b.status {
            status += 1;
            continue;
        }
        if a.status != 0 {
            continue;
        }
        if (a.ya, a.ym, a.yb, a.long_left, a.xt) != (b.ya, b.ym, b.yb, b.long_left, b.xt) {
            rows += 1;
            continue;
        }
        let d = |p: i32, q: i32| p.wrapping_sub(q).unsigned_abs();
        let groups = [
            [
                (a.xl0, b.xl0),
                (a.dl, b.dl),
                (a.xt0, b.xt0),
                (a.dt, b.dt),
                (a.xb0, b.xb0),
                (a.db, b.db),
            ],
            [
                (a.u_row, b.u_row),
                (a.du_x, b.du_x),
                (a.du_y, b.du_y),
                (a.v_row, b.v_row),
                (a.dv_x, b.dv_x),
                (a.dv_y, b.dv_y),
            ],
            [
                (a.d_row, b.d_row),
                (a.dd_x, b.dd_x),
                (a.dd_y, b.dd_y),
                (0, 0),
                (0, 0),
                (0, 0),
            ],
        ];
        for (w, g) in worst.iter_mut().zip(groups) {
            for (p, q) in g {
                *w = (*w).max(d(p, q));
            }
        }
    }
    (n, status, rows, worst)
}

/// A random mesh and matrix for the transform's test: `n` triangles, some facing away, some
/// corners behind the eye.
struct XformTest {
    tris: Vec<Tri>,
    surfaces: Vec<Surface>,
    pos: Vec<[f32; 3]>,
    mvp: [[f32; 4]; 4],
}

impl XformTest {
    fn new(n: usize, behind: bool) -> Self {
        let mut seed = 0x2468_ace1u32;
        let mut rnd = |lo: f32, hi: f32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
        };
        let surfaces: Vec<Surface> = (0..64)
            .map(|k| Surface {
                normal: [rnd(-1.0, 1.0), rnd(-1.0, 1.0), rnd(-1.0, 1.0)],
                distance: rnd(-50.0, 50.0),
                two_sided: k % 7 == 0,
            })
            .collect();
        let pos: Vec<[f32; 3]> = (0..3 * n)
            .map(|_| {
                if behind {
                    [rnd(-20.0, 20.0), rnd(-20.0, 20.0), rnd(-3.0, 40.0)]
                } else {
                    // On screen: |x|, |y| within w (about z).
                    let z = rnd(2.0, 40.0);
                    [rnd(-0.6, 0.6) * z, rnd(-0.3, 0.6) * z, z]
                }
            })
            .collect();
        let tris = (0..n)
            .map(|k| Tri {
                first: 3 * k as u32,
                image: 0,
                surface: (k % 64) as u32,
            })
            .collect();
        // A perspective projection (w = z) with a little rotation and offset.
        let mvp = [
            [0.9, 0.1, 0.0, 0.0],
            [-0.1, 1.2, 0.0, 0.0],
            [0.05, -0.02, 1.0, 1.0],
            [0.3, -0.2, -0.5, 0.0],
        ];
        Self {
            tris,
            surfaces,
            pos,
            mvp,
        }
    }

    /// Runs `f` over the whole mesh: (facing, screen, clip, entries, y0, y1).
    #[allow(clippy::type_complexity)]
    fn run(
        &self,
        f: unsafe fn(&mut Xform) -> u32,
    ) -> (u32, Vec<[f32; 3]>, Vec<[f32; 4]>, Vec<[u32; 2]>, f32, f32) {
        let n = self.tris.len();
        let (mut screen, mut clip, mut front) = (
            Vec::with_capacity(3 * n),
            Vec::with_capacity(3 * n),
            Vec::with_capacity(n),
        );
        let mut x = Xform {
            mvp: self.mvp,
            eg: [3.0, -2.0, 1.0],
            sw: 320.0,
            sh: 240.0,
            fh: 480.0,
            tris: self.tris.as_ptr(),
            ntris: n as u32,
            surfaces: self.surfaces.as_ptr(),
            pos: self.pos.as_ptr(),
            screen: screen.as_mut_ptr(),
            clip: clip.as_mut_ptr(),
            front: front.as_mut_ptr(),
            inst: 7,
            y0: 480.0,
            y1: 0.0,
        };
        // SAFETY: room for every triangle; the mesh indexes only its own data.
        let k = unsafe { f(&mut x) };
        // SAFETY: k triangles were written.
        unsafe {
            screen.set_len(3 * k as usize);
            clip.set_len(3 * k as usize);
            front.set_len(k as usize);
        }
        (k, screen, clip, front, x.y0, x.y1)
    }
}

/// Checks the transform against its reference over `n` random triangles (with corners behind
/// the eye, or all in front): how many there were, whether the facing triangles and their
/// entries agree, and the largest relative difference in clip and screen values and in the
/// rows reached (as floored, clamped rows: reference, kernel).
#[doc(hidden)]
pub fn selftest_xform(n: usize, behind: bool) -> (usize, bool, f32, f32, (u32, u32), (u32, u32)) {
    let t = XformTest::new(n, behind);
    let a = t.run(model_xform_ref);
    let b = t.run(model_xform);
    let same = a.0 == b.0 && a.3 == b.3;
    let rel = |p: f32, q: f32| (p - q).abs() / p.abs().max(1.0);
    let mut wc = 0.0f32;
    for (p, q) in a.2.iter().zip(&b.2) {
        for k in 0..4 {
            wc = wc.max(rel(p[k], q[k]));
        }
    }
    let mut ws = 0.0f32;
    for (p, q) in a.1.iter().zip(&b.1) {
        for k in 0..3 {
            ws = ws.max(rel(p[k], q[k]));
        }
    }
    let row = |y: f32| y.floor().clamp(0.0, 480.0) as u32;
    (n, same, wc, ws, (row(a.4), row(b.4)), (row(a.5), row(b.5)))
}

/// Microseconds per triangle for `model_xform` (the kernel on the 68k) and `model_xform_ref`.
#[doc(hidden)]
pub fn bench_xform(n: usize) -> (f64, f64) {
    let t = XformTest::new(n, true);
    let time = |f: unsafe fn(&mut Xform) -> u32| {
        let s = std::time::Instant::now();
        for _ in 0..4 {
            core::hint::black_box(t.run(f));
        }
        s.elapsed().as_secs_f64() * 1e6 / (4 * n) as f64
    };
    (time(model_xform), time(model_xform_ref))
}

/// Microseconds per `model_setup` (the kernel on the 68k) and per `model_setup_ref`.
#[doc(hidden)]
pub fn bench_setup(n: usize) -> (f64, f64) {
    let mut seed = 0x0bad_cafeu32;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    let set: Vec<ModelSetup> = (0..n).map(|i| test_setup(&mut rnd, i)).collect();
    let time = |f: fn(&mut ModelSetup)| {
        let t = std::time::Instant::now();
        let mut sink = 0i32;
        for s in &set {
            let mut s = *s;
            f(&mut s);
            sink = sink.wrapping_add(s.u_row);
        }
        core::hint::black_box(sink);
        t.elapsed().as_secs_f64() * 1e6 / n as f64
    };
    (time(model_setup), time(model_setup_ref))
}

fn test_setup(rnd: &mut impl FnMut(f32, f32) -> f32, i: usize) -> ModelSetup {
    let (cx, cy) = (rnd(-80.0, 720.0), rnd(-80.0, 560.0));
    let size = if i.is_multiple_of(13) {
        400.0
    } else {
        rnd(2.0, 60.0)
    };
    let q = rnd(0.02, 10.0);
    let dq = if i.is_multiple_of(5) { 0.5 } else { 0.02 };
    let mut c = [[0.0f32; 5]; 3];
    for p in &mut c {
        *p = [
            cx + rnd(-size, size),
            cy + rnd(-size, size),
            q * (1.0 + rnd(-dq, dq)),
            rnd(-0.1, 1.1),
            rnd(-0.1, 1.1),
        ];
    }
    let dscale = DEPTH_MAX * 16384.0;
    ModelSetup {
        c,
        ix: 128.0,
        iy: 64.0,
        iw: 64.0,
        ih: 32.0,
        iw_hi: 63.5,
        ih_hi: 31.5,
        dscale,
        dscale_wn: dscale * MIN_W,
        h: 480,
        ..Default::default()
    }
}
