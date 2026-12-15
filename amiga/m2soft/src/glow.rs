//! Glows on the ground: the light that burning projectiles and fires cast around them (the
//! original's "lighten" overlays). The PC client paints them into the landscape's shading every
//! frame, which on the V4 would mean encoding the landscape's DXT1 pages again each frame. Here
//! the glows are drawn on the screen instead: each overlay is laid over the ground as a few small
//! triangles into a mask of summed shade levels, then one pass adds the map's light colour to the
//! landscape's pixels (before the models and sprites, which it does not light).

use crate::fast::Frame16;
use crate::sprites::screen_point;
use mandrake_view::camera::Mat4;

/// World units per overlay pixel (the landscape's: 8 a cell).
const UNITS_PER_PIXEL: i32 = 64;
/// Overlay pixels per side of one piece laid over the ground (two cells).
const PIECE: i32 = 16;
/// At most this many pieces per side (a large glow is laid over the ground less closely).
const MAX_PIECES: i32 = 4;
/// Glows and shadows at most this many overlay pixels a side (three cells) are laid flat
/// ([`GlowMask::stamp`]); the units' shadows are 8-20.
const FLAT_MAX: i32 = 24;
/// Cells added to a glow's reach when testing it against the view (the ground under its corners
/// can be higher or lower than under its middle).
const SLOPE_MARGIN: f32 = 1.0;

/// One glow: an overlay of `width` x `height` bytes whose top-left corner is at world `(x, y)`.
pub struct Glow<'a> {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    pub pixels: &'a [u8],
    /// The overlay's strength, 0..=0xffff (the original's intensity).
    pub intensity: u16,
}

/// The glows of one frame: their shade levels added up per 2x2 block of screen pixels
/// (saturating, as the original's shading stops at its top level), then turned into colour in one
/// pass. Half the screen's resolution is plenty: the client's glows are painted into landscape
/// pixels of 64 world units, a few screen pixels each.
pub struct GlowMask {
    /// The mask's size: half the frame's, rounded up.
    width: u32,
    height: u32,
    levels: Vec<u8>,
    /// Each row's touched blocks of `block` columns, a bit each: shadows and glows at both
    /// ends of a row leave the middle unvisited.
    rows: Vec<u32>,
    block: u32,
    /// The view's four sides as planes in the renderer's frame (normalised, inside positive).
    sides: [[f32; 4]; 4],
    /// The glow being added, bordered (kept to reuse its allocation).
    pad: Vec<u8>,
}

impl GlowMask {
    /// A mask for frames of `width` x `height` pixels.
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.div_ceil(2), height.div_ceil(2));
        Self {
            width,
            height,
            levels: vec![0; (width * height) as usize],
            rows: vec![0; height as usize],
            block: width.div_ceil(32).max(1),
            sides: [[0.0; 4]; 4],
            pad: Vec::new(),
        }
    }

    /// For tests: the sum of the levels and of the rows' ranges.
    pub fn sums(&self) -> (u64, u64) {
        let l = self.levels.iter().map(|&v| u64::from(v)).sum();
        let r = self.rows.iter().map(|&r| u64::from(r.count_ones())).sum();
        (l, r)
    }

    /// Marks columns `[first, end)` of row `y` as touched.
    #[inline]
    fn mark(&mut self, y: usize, first: u32, end: u32) {
        if first < end {
            let (a, b) = (first / self.block, (end - 1) / self.block);
            // Bits a..=b (b < 32).
            self.rows[y] |= (u32::MAX >> (31 - b)) & (u32::MAX << a);
        }
    }

    /// Sets the view for this frame's glows.
    pub fn begin(&mut self, vp: &Mat4) {
        let row = |r: usize| [vp.cols[0][r], vp.cols[1][r], vp.cols[2][r], vp.cols[3][r]];
        let (x, y, w) = (row(0), row(1), row(3));
        let side = |a: [f32; 4], b: [f32; 4], k: f32| {
            let p = [
                a[0] + k * b[0],
                a[1] + k * b[1],
                a[2] + k * b[2],
                a[3] + k * b[3],
            ];
            let n = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-12);
            p.map(|v| v / n)
        };
        self.sides = [
            side(w, x, 1.0),
            side(w, x, -1.0),
            side(w, y, 1.0),
            side(w, y, -1.0),
        ];
    }

    /// Adds one glow; `ground` gives the renderer's point on the ground at world `(x, y)`.
    /// Returns the mask pixels it touched, or `None` when it is off screen.
    pub fn add(
        &mut self,
        vp: &Mat4,
        glow: &Glow<'_>,
        ground: &dyn Fn(i32, i32) -> [f32; 3],
    ) -> Option<u32> {
        let (w, h) = (i32::from(glow.width), i32::from(glow.height));
        if w == 0 || h == 0 || glow.pixels.len() < (w * h) as usize || glow.intensity == 0 {
            return None;
        }
        // Projected straight into the mask's half-size screen.
        let size = (self.width, self.height);
        // Off screen, judged by a sphere around its middle against the view's sides: one
        // height lookup and four dot products for the many glows out of view.
        let mid = ground(
            glow.x + w * UNITS_PER_PIXEL / 2,
            glow.y + h * UNITS_PER_PIXEL / 2,
        );
        let half = (w.max(h) * UNITS_PER_PIXEL) as f32 / 512.0 * 0.75;
        let radius = half + SLOPE_MARGIN;
        if self
            .sides
            .iter()
            .any(|p| p[0] * mid[0] + p[1] * mid[1] + p[2] * mid[2] + p[3] < -radius)
        {
            return None;
        }
        // The overlay's shade levels (its bytes times its intensity) with a border of zeros, so
        // that the bilinear sampling needs no checks.
        let mut pad = std::mem::take(&mut self.pad);
        let stride = w as usize + 2;
        pad.clear();
        pad.resize(stride * (h as usize + 2), 0);
        let intensity = u32::from(glow.intensity);
        for (row, src_row) in pad[stride + 1..]
            .chunks_mut(stride)
            .zip(glow.pixels.chunks_exact(w as usize))
        {
            for (d, &b) in row.iter_mut().zip(src_row) {
                *d = ((u32::from(b) * intensity) >> 16) as u8;
            }
        }
        let src = Src {
            pixels: &pad,
            stride,
            w,
            h,
        };
        // A small glow or shadow (the burning projectiles' are half a cell) is laid flat at its middle's
        // height: three corners on screen give its image's steps, and its screen rectangle is
        // filled with them (no triangles, no more height lookups).
        if w <= FLAT_MAX && h <= FLAT_MAX {
            let cell = UNITS_PER_PIXEL as f32 / 512.0;
            // The renderer's frame runs x against the world's x and z along its y, a cell a
            // unit (`MeshTag::marker_world_position`). The corners (0, 0), (w, 0), (0, h),
            // (w, h), in a loop: a closure returning them came out wrong for the 68k
            // (`amiga/rust/bugs/f32-array-closure.md`).
            let mut corners = [[0.0f32; 2]; 4];
            let mut all = true;
            for (k, c) in corners.iter_mut().enumerate() {
                let du = if k & 1 != 0 { w } else { 0 } * 2 - w;
                let dv = if k & 2 != 0 { h } else { 0 } * 2 - h;
                let p = [
                    mid[0] - du as f32 * 0.5 * cell,
                    mid[1],
                    mid[2] + dv as f32 * 0.5 * cell,
                ];
                match screen_point(vp, p, size) {
                    Some(q) => *c = q,
                    None => all = false,
                }
            }
            if all {
                let [o, pu, pv, pd] = corners;
                let touched = self.stamp(&src, o, pu, pv, pd);
                self.pad = pad;
                return Some(touched);
            }
        }
        let nx = ((w + PIECE - 1) / PIECE).clamp(1, MAX_PIECES);
        let ny = ((h + PIECE - 1) / PIECE).clamp(1, MAX_PIECES);
        // The grid's corners on screen, with their overlay coordinates.
        let mut pts = [[None::<[f32; 4]>; MAX_PIECES as usize + 1]; MAX_PIECES as usize + 1];
        for (j, row) in pts.iter_mut().enumerate().take(ny as usize + 1) {
            let v = (h * j as i32) as f32 / ny as f32;
            for (i, p) in row.iter_mut().enumerate().take(nx as usize + 1) {
                let u = (w * i as i32) as f32 / nx as f32;
                let wx = glow.x + (u * UNITS_PER_PIXEL as f32) as i32;
                let wy = glow.y + (v * UNITS_PER_PIXEL as f32) as i32;
                *p = screen_point(vp, ground(wx, wy), size).map(|s| [s[0], s[1], u, v]);
            }
        }
        let mut touched = 0;
        for j in 0..ny as usize {
            for i in 0..nx as usize {
                let (Some(a), Some(b), Some(c), Some(d)) =
                    (pts[j][i], pts[j][i + 1], pts[j + 1][i], pts[j + 1][i + 1])
                else {
                    continue;
                };
                touched += self.triangle(&src, [a, b, d]);
                touched += self.triangle(&src, [a, d, c]);
            }
        }
        self.pad = pad;
        Some(touched)
    }

    /// Adds `light` to the frame where glows were added, and clears the mask for the next frame.
    pub fn apply(&mut self, frame: &mut Frame16, light: &GlowLight) {
        let (stride, fh) = (frame.width as usize, frame.height as usize);
        let (mw, block) = (self.width as usize, self.block as usize);
        let pixels = frame.pixels_mut();
        for my in 0..self.rows.len() {
            let mut bits = core::mem::take(&mut self.rows[my]);
            while bits != 0 {
                let b = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let (x0, x1) = (b * block, ((b + 1) * block).min(mw));
                if x0 >= x1 {
                    continue;
                }
                let at = my * mw;
                let levels = &mut self.levels[at + x0..at + x1];
                // The block's two frame rows (the last may be past the frame's bottom), the
                // mask's levels read once for both.
                let rows = if 2 * my + 1 < fh { 2 } else { 1 };
                let base = 2 * my * stride;
                #[cfg(target_arch = "m68k")]
                if light.darken && 2 * x1 <= stride {
                    // SAFETY: the block's pixels, 2 * x0 .. 2 * x1 of one or two frame rows, are
                    // inside the frame; `levels` is written for its length only.
                    unsafe {
                        m2soft_glow_darken(
                            levels.as_mut_ptr(),
                            levels.len() as u32,
                            pixels.as_mut_ptr().add(base + 2 * x0),
                            if rows == 2 { 2 * stride as u32 } else { 0 },
                            light.ramp.as_ptr(),
                            light.spread,
                        );
                    }
                    continue;
                }
                for (i, l) in levels.iter().enumerate() {
                    let a = u32::from(light.ramp[usize::from(*l)]);
                    if a == 0 {
                        continue;
                    }
                    let px = 2 * (x0 + i);
                    let n = if px + 1 < stride { 2 } else { 1 };
                    for r in 0..rows {
                        for k in 0..n {
                            let d = &mut pixels[base + r * stride + px + k];
                            *d = if light.darken {
                                crate::sprites::blend565(light.spread, *d, a)
                            } else {
                                add565(*d, ((light.spread * a) >> 5) & 0x07e0_f81f)
                            };
                        }
                    }
                }
                levels.fill(0);
            }
        }
    }

    /// A flat glow whose image corners (0, 0), (w, 0), (0, h) and (w, h) are at `o`, `pu`, `pv`
    /// and `pd` on screen: its screen rectangle, each pixel mapped back into the image.
    fn stamp(
        &mut self,
        src: &Src<'_>,
        o: [f32; 2],
        pu: [f32; 2],
        pv: [f32; 2],
        pd: [f32; 2],
    ) -> u32 {
        let (a, b) = ([pu[0] - o[0], pu[1] - o[1]], [pv[0] - o[0], pv[1] - o[1]]);
        let det = a[0] * b[1] - b[0] * a[1];
        if det.abs() < 1e-6 {
            return 0;
        }
        // The box in integers: the corners as 16.16 screen positions.
        let fx = [o[0], pu[0], pv[0], pd[0]].map(to_fix);
        let fy = [o[1], pu[1], pv[1], pd[1]].map(to_fix);
        let lo = |v: &[i32; 4]| v[0].min(v[1]).min(v[2]).min(v[3]);
        let hi = |v: &[i32; 4]| v[0].max(v[1]).max(v[2]).max(v[3]);
        // The first pixel whose centre is at or past a 16.16 position: ceil(x - 0.5).
        let first = |x: i32| (x - 0x8000 + 0xffff) >> 16;
        let x0 = first(lo(&fx)).max(0);
        let x1 = first(hi(&fx)).min(self.width as i32);
        let y0 = first(lo(&fy)).max(0);
        let y1 = first(hi(&fy)).min(self.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return 0;
        }
        // Image coordinates per screen step: the inverse of the corners' map.
        let (wf, hf) = (src.w as f32, src.h as f32);
        let inv = 1.0 / det;
        let (udx, udy) = (wf * b[1] * inv, -wf * b[0] * inv);
        let (vdx, vdy) = (-hf * a[1] * inv, hf * a[0] * inv);
        let fix = |f: f32| (f * 65536.0) as i32;
        let (su, sv) = (fix(udx), fix(vdx));
        let (su_row, sv_row) = (fix(udy), fix(vdy));
        let (dx, dy) = (x0 as f32 + 0.5 - o[0], y0 as f32 + 0.5 - o[1]);
        let (mut u_row, mut v_row) = (fix(udx * dx + udy * dy), fix(vdx * dx + vdy * dy));
        let (uw, vh) = ((src.w as u32) << 16, (src.h as u32) << 16);
        let fw = self.width as usize;
        let mut touched = 0;
        let n = x1 - x0;
        for py in y0..y1 {
            // Only the row's pixels inside the image (most of a slanting shadow's box is not).
            let (a0, a1) = inside(u_row, su, uw, n);
            let (b0, b1) = inside(v_row, sv, vh, n);
            let (i0, i1) = (a0.max(b0), a1.min(b1));
            let at = py as usize * fw + x0 as usize;
            if i0 < i1 {
                let row = &mut self.levels[at + i0 as usize..at + i1 as usize];
                touched += row_add(row, src, (u_row + su * i0, v_row + sv * i0), (su, sv));
                self.mark(py as usize, (x0 + i0) as u32, (x0 + i1) as u32);
            }
            u_row += su_row;
            v_row += sv_row;
        }
        touched
    }

    /// One screen triangle of corners `[x, y, u, v]` (u, v in overlay pixels).
    fn triangle(&mut self, src: &Src<'_>, mut t: [[f32; 4]; 3]) -> u32 {
        // Sorted by y with two swaps (no library sort).
        if t[1][1] < t[0][1] {
            t.swap(0, 1);
        }
        if t[2][1] < t[1][1] {
            t.swap(1, 2);
        }
        if t[1][1] < t[0][1] {
            t.swap(0, 1);
        }
        let (fw, fh) = (self.width as i32, self.height as i32);
        let y0 = ceil_px(t[0][1]).max(0);
        let y1 = ceil_px(t[2][1]).min(fh);
        let (e1, e2) = (
            [t[1][0] - t[0][0], t[1][1] - t[0][1]],
            [t[2][0] - t[0][0], t[2][1] - t[0][1]],
        );
        let det = e1[0] * e2[1] - e2[0] * e1[1];
        if y0 >= y1 || det.abs() < 1e-6 {
            return 0;
        }
        // u and v as planes over the screen: their steps along x and y.
        let inv = 1.0 / det;
        let grad = |k: usize| {
            let (d1, d2) = (t[1][k] - t[0][k], t[2][k] - t[0][k]);
            (
                (d1 * e2[1] - d2 * e1[1]) * inv,
                (d2 * e1[0] - d1 * e2[0]) * inv,
            )
        };
        let ((udx, udy), (vdx, vdy)) = (grad(2), grad(3));
        // The edges' x per y: the long one (0 to 2) and the two short ones.
        let slope = |a: &[f32; 4], b: &[f32; 4]| {
            let dy = b[1] - a[1];
            if dy > 1e-6 { (b[0] - a[0]) / dy } else { 0.0 }
        };
        let (k02, k01, k12) = (
            slope(&t[0], &t[2]),
            slope(&t[0], &t[1]),
            slope(&t[1], &t[2]),
        );
        let fix = |f: f32| (f * 65536.0) as i32;
        let (su, sv) = (fix(udx), fix(vdx));
        let mut touched = 0;
        for py in y0..y1 {
            let yc = py as f32 + 0.5;
            let long = t[0][0] + k02 * (yc - t[0][1]);
            let short = if yc < t[1][1] {
                t[0][0] + k01 * (yc - t[0][1])
            } else {
                t[1][0] + k12 * (yc - t[1][1])
            };
            let (l, r) = if long <= short {
                (long, short)
            } else {
                (short, long)
            };
            let x0 = ceil_px(l).max(0);
            let x1 = ceil_px(r).min(fw);
            if x0 >= x1 {
                continue;
            }
            let (dx, dy) = (x0 as f32 + 0.5 - t[0][0], yc - t[0][1]);
            let mut u = fix(t[0][2] + udx * dx + udy * dy);
            let mut v = fix(t[0][3] + vdx * dx + vdy * dy);
            let at = (py * fw) as usize;
            let row = &mut self.levels[at + x0 as usize..at + x1 as usize];
            for d in row {
                let s = src.sample(u, v);
                if s != 0 {
                    *d = d.saturating_add(s);
                    touched += 1;
                }
                u += su;
                v += sv;
            }
            self.mark(py as usize, x0 as u32, x1 as u32);
        }
        touched
    }
}

/// Adds the image's bilinear samples along a row (`uv` and its `step` in 16.16 image pixels,
/// every sample inside the image) to `row`, saturating; the count of samples above zero.
#[cfg(not(target_arch = "m68k"))]
fn row_add(row: &mut [u8], src: &Src<'_>, (mut u, mut v): (i32, i32), (su, sv): (i32, i32)) -> u32 {
    let mut touched = 0;
    for d in row {
        let s = src.sample(u, v);
        if s != 0 {
            *d = d.saturating_add(s);
            touched += 1;
        }
        u += su;
        v += sv;
    }
    touched
}

#[cfg(target_arch = "m68k")]
fn row_add(row: &mut [u8], src: &Src<'_>, (u, v): (i32, i32), (su, sv): (i32, i32)) -> u32 {
    // SAFETY: every sample is inside the image, so its four texels are inside the bordered
    // copy (see `Src::sample`); `row` is written for its length only.
    unsafe {
        m2soft_glow_row(
            row.as_mut_ptr(),
            row.len() as u32,
            u + 0x8000,
            v + 0x8000,
            su,
            sv,
            src.pixels.as_ptr(),
            src.stride as u32,
        )
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    /// `row_add`, with `u` and `v` given 0x8000 more (so that the top-left texel of the
    /// bordered image is at their whole part).
    fn m2soft_glow_row(
        row: *mut u8,
        n: u32,
        u: i32,
        v: i32,
        su: i32,
        sv: i32,
        src: *const u8,
        stride: u32,
    ) -> u32;
}

// The bilinear sample as `Src::sample` computes it (top = p00 * 256 + (p01 - p00) * fx, the
// same down the column, >> 16), skipped when its four texels are zero: most of a shadow's box.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_glow_row",
    "m2soft_glow_row:",
    "    movem.l %d2-%d7/%a2-%a5,-(%sp)",
    "    move.l 44(%sp),%a0",
    "    move.l 48(%sp),%d7",
    "    move.l 52(%sp),%d4",
    "    move.l 56(%sp),%d5",
    "    move.l 60(%sp),%a4",
    "    move.l 64(%sp),%a5",
    "    move.l 68(%sp),%a1",
    "    move.l 72(%sp),%d6",
    "    sub.l %a3,%a3",
    "    tst.l %d7",
    "    beq.w 9f",
    "1:  move.l %d4,%d0",
    "    clr.w %d0",
    "    swap %d0",
    "    move.l %d5,%d1",
    "    clr.w %d1",
    "    swap %d1",
    "    mulu.w %d6,%d1",
    "    add.l %d0,%d1",
    "    lea 0(%a1,%d1.l),%a2",
    "    move.b (%a2),%d0",
    "    or.b 1(%a2),%d0",
    "    or.b 0(%a2,%d6.l),%d0",
    "    or.b 1(%a2,%d6.l),%d0",
    "    beq.s 8f",
    "    move.l %d4,%d2",
    "    lsr.l #8,%d2",
    "    and.l #0xff,%d2",
    "    moveq #0,%d0",
    "    move.b (%a2),%d0",
    "    moveq #0,%d1",
    "    move.b 1(%a2),%d1",
    "    sub.l %d0,%d1",
    "    muls.l %d2,%d1",
    "    lsl.l #8,%d0",
    "    add.l %d1,%d0",
    "    moveq #0,%d1",
    "    move.b 0(%a2,%d6.l),%d1",
    "    moveq #0,%d3",
    "    move.b 1(%a2,%d6.l),%d3",
    "    sub.l %d1,%d3",
    "    muls.l %d2,%d3",
    "    lsl.l #8,%d1",
    "    add.l %d3,%d1",
    "    sub.l %d0,%d1",
    "    move.l %d5,%d2",
    "    lsr.l #8,%d2",
    "    and.l #0xff,%d2",
    "    muls.l %d2,%d1",
    "    lsl.l #8,%d0",
    "    add.l %d1,%d0",
    "    swap %d0",
    "    tst.b %d0",
    "    beq.s 8f",
    "    move.b (%a0),%d1",
    "    add.b %d0,%d1",
    "    bcc.s 7f",
    "    st %d1",
    "7:  move.b %d1,(%a0)",
    "    addq.l #1,%a3",
    "8:  addq.l #1,%a0",
    "    add.l %a4,%d4",
    "    add.l %a5,%d5",
    "    subq.l #1,%d7",
    "    bne.w 1b",
    "9:  move.l %a3,%d0",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a5",
    "    rts",
);

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    /// The shadow pass over one block: each level's two by two pixels (one row of two when
    /// `row_bytes` is 0) mixed toward `spread` by `ramp[level]` 32nds as `blend565`; the levels
    /// cleared.
    fn m2soft_glow_darken(
        levels: *mut u8,
        n: u32,
        px: *mut u16,
        row_bytes: u32,
        ramp: *const u8,
        spread: u32,
    );
}

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_glow_darken",
    "m2soft_glow_darken:",
    "    movem.l %d2-%d7/%a2-%a3,-(%sp)",
    "    move.l 36(%sp),%a0",
    "    move.l 40(%sp),%d7",
    "    move.l 44(%sp),%a1",
    "    move.l 48(%sp),%d4",
    "    move.l 52(%sp),%a2",
    "    move.l 56(%sp),%d6",
    "    move.l #0x07e0f81f,%d5",
    "    tst.l %d7",
    "    beq.w 9f",
    "1:  moveq #0,%d0",
    "    move.b (%a0),%d0",
    "    beq.w 8f",
    "    clr.b (%a0)",
    "    moveq #0,%d3",
    "    move.b 0(%a2,%d0.l),%d3",
    "    beq.w 8f",
    "    move.l %a1,%a3",
    "    move.w (%a3),%d0",
    "    swap %d0",
    "    move.w (%a3),%d0",
    "    and.l %d5,%d0",
    "    move.l %d6,%d1",
    "    sub.l %d0,%d1",
    "    muls.l %d3,%d1",
    "    lsr.l #5,%d1",
    "    add.l %d0,%d1",
    "    and.l %d5,%d1",
    "    move.l %d1,%d0",
    "    swap %d0",
    "    or.w %d1,%d0",
    "    move.w %d0,(%a3)+",
    "    move.w (%a3),%d0",
    "    swap %d0",
    "    move.w (%a3),%d0",
    "    and.l %d5,%d0",
    "    move.l %d6,%d1",
    "    sub.l %d0,%d1",
    "    muls.l %d3,%d1",
    "    lsr.l #5,%d1",
    "    add.l %d0,%d1",
    "    and.l %d5,%d1",
    "    move.l %d1,%d0",
    "    swap %d0",
    "    or.w %d1,%d0",
    "    move.w %d0,(%a3)+",
    "    tst.l %d4",
    "    beq.s 8f",
    "    lea 0(%a1,%d4.l),%a3",
    "    move.w (%a3),%d0",
    "    swap %d0",
    "    move.w (%a3),%d0",
    "    and.l %d5,%d0",
    "    move.l %d6,%d1",
    "    sub.l %d0,%d1",
    "    muls.l %d3,%d1",
    "    lsr.l #5,%d1",
    "    add.l %d0,%d1",
    "    and.l %d5,%d1",
    "    move.l %d1,%d0",
    "    swap %d0",
    "    or.w %d1,%d0",
    "    move.w %d0,(%a3)+",
    "    move.w (%a3),%d0",
    "    swap %d0",
    "    move.w (%a3),%d0",
    "    and.l %d5,%d0",
    "    move.l %d6,%d1",
    "    sub.l %d0,%d1",
    "    muls.l %d3,%d1",
    "    lsr.l #5,%d1",
    "    add.l %d0,%d1",
    "    and.l %d5,%d1",
    "    move.l %d1,%d0",
    "    swap %d0",
    "    or.w %d1,%d0",
    "    move.w %d0,(%a3)+",
    "8:  addq.l #1,%a0",
    "    addq.l #4,%a1",
    "    subq.l #1,%d7",
    "    bne.w 1b",
    "9:  movem.l (%sp)+,%d2-%d7/%a2-%a3",
    "    rts",
);

/// The steps `i` in `0..n` for which `start + step * i` is in `0..limit`, as `[first, end)`.
fn inside(start: i32, step: i32, limit: u32, n: i32) -> (i32, i32) {
    // In 32 bits: a 64-bit divide is a library call on the 68k (four a row cost more than the
    // pixels they save). Image limits are under 2^24, so only `start` can be large.
    let last = limit as i32 - 1;
    let floor = |a: i32, b: i32| a.div_euclid(b);
    let ceil = |a: i32, b: i32| -(a.saturating_neg()).div_euclid(b);
    let (lo, hi) = match step {
        0 if (0..=last).contains(&start) => (0, n - 1),
        0 => return (0, 0),
        s if s > 0 => (
            ceil(start.saturating_neg(), s),
            floor(last.saturating_sub(start), s),
        ),
        s => (ceil(start.saturating_sub(last), -s), floor(start, -s)),
    };
    (lo.max(0), hi.saturating_add(1).clamp(0, n))
}

/// A screen position as 16.16, limited to +-16384 pixels (corners near the camera can project
/// far outside the screen).
#[inline]
fn to_fix(x: f32) -> i32 {
    const LIMIT: i32 = 16384 << 16;
    ((x * 65536.0) as i32).clamp(-LIMIT, LIMIT)
}

/// The first pixel whose centre is at or past screen coordinate `x`: `ceil(x - 0.5)`, without a
/// library call (the 68080 has no rounding instruction gcc uses here). Coordinates far off the
/// screen are clamped.
#[inline]
fn ceil_px(x: f32) -> i32 {
    const K: f32 = 8192.0;
    let t = (x - 0.5).clamp(-K + 1.0, K - 1.0);
    // SAFETY: K - t is in 1..2K, finite and representable. (The checked cast's NaN path made
    // gcc convert through a data register, `fintrz.s dN`, which came out wrong on the 68080.)
    K as i32 - unsafe { (K - t).to_int_unchecked::<i32>() }
}

/// What [`GlowMask::apply`] adds: the colour, and how much of it for each summed shade level.
#[derive(Clone)]
pub struct GlowLight {
    /// The colour added at full strength (or mixed in, darkening), as RGB565 spread
    /// (`0x07E0F81F`).
    spread: u32,
    /// 32nds of `spread` for each shade level.
    ramp: [u8; 256],
    /// Mix toward the colour instead of adding it: shadows.
    darken: bool,
}

impl GlowLight {
    /// The map's light colour (8-bit channels); `share` of it is added once the levels reach
    /// `full`, less below (the original's shading reaches its lightest level a few levels above
    /// sunlit ground).
    pub fn new(rgb: [u8; 3], share: f32, full: u8) -> Self {
        let c =
            (u16::from(rgb[0] >> 3) << 11) | (u16::from(rgb[1] >> 2) << 5) | u16::from(rgb[2] >> 3);
        let top = share.clamp(0.0, 1.0) * 32.0;
        let full = f32::from(full.max(1));
        let mut ramp = [0u8; 256];
        for (l, r) in ramp.iter_mut().enumerate() {
            *r = (top * (l as f32 / full).min(1.0) + 0.5) as u8;
        }
        Self {
            spread: crate::sprites::spread565(c),
            ramp,
            darken: false,
        }
    }

    /// Shadows: each shade level taken off moves a pixel `per_level` (a fraction) of the way
    /// toward the map's dark colour, as the original's shading does below sunlit ground.
    pub fn darken(rgb: [u8; 3], per_level: f32) -> Self {
        let c =
            (u16::from(rgb[0] >> 3) << 11) | (u16::from(rgb[1] >> 2) << 5) | u16::from(rgb[2] >> 3);
        let mut ramp = [0u8; 256];
        for (l, r) in ramp.iter_mut().enumerate() {
            *r = (32.0 * per_level.max(0.0) * l as f32 + 0.5).min(32.0) as u8;
        }
        Self {
            spread: crate::sprites::spread565(c),
            ramp,
            darken: true,
        }
    }
}

struct Src<'a> {
    /// `w` x `h` shade levels with a border of zeros all round: `stride` = `w` + 2.
    pixels: &'a [u8],
    stride: usize,
    w: i32,
    h: i32,
}

impl Src<'_> {
    /// The overlay's shade levels at `(u, v)` (16.16 overlay pixels, centres at .5), bilinear.
    #[inline]
    fn sample(&self, u: i32, v: i32) -> u8 {
        let (u, v) = (u - 0x8000, v - 0x8000);
        // Bordered coordinates of the top-left texel, kept inside the border.
        let x0 = ((u >> 16) + 1).clamp(0, self.w) as usize;
        let y0 = ((v >> 16) + 1).clamp(0, self.h) as usize;
        let (fx, fy) = (((u >> 8) & 0xff) as u32, ((v >> 8) & 0xff) as u32);
        let at = y0 * self.stride + x0;
        // SAFETY: x0 <= w and y0 <= h, so at + stride + 1 <= (h + 1) * stride + w + 1, the last
        // index of the bordered (w + 2) x (h + 2) image.
        let p = |i: usize| u32::from(unsafe { *self.pixels.get_unchecked(i) });
        debug_assert!(at + self.stride + 1 < self.pixels.len());
        let top = p(at) * (256 - fx) + p(at + 1) * fx;
        let bottom = p(at + self.stride) * (256 - fx) + p(at + self.stride + 1) * fx;
        ((top * (256 - fy) + bottom * fy) >> 16) as u8
    }
}

/// Adds the spread colour `add` to `d`, each channel saturating.
#[inline]
fn add565(d: u16, add: u32) -> u16 {
    let s = crate::sprites::spread565(d) + add;
    let carry = s & 0x0801_0020;
    let fill = carry - ((carry & 0x0001_0020) >> 5) - ((carry & 0x0800_0000) >> 6);
    let s = (s | fill) & 0x07e0_f81f;
    (s | (s >> 16)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glows_out_of_view_are_skipped_and_in_view_laid() {
        // Looking straight down over 8 x 8 cells: the renderer's x and z are the screen's x and y, as m2view
        // maps the world (x against the world's x, z along its y, a cell a unit).
        let vp = Mat4 {
            cols: [
                [0.25, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 0.0],
                [0.0, 0.25, 0.0, 0.0],
                [0.0, 0.0, 0.5, 1.0],
            ],
        };
        let ground = |x: i32, y: i32| [-(x as f32) / 512.0, 0.0, y as f32 / 512.0];
        let mut mask = GlowMask::new(64, 64);
        mask.begin(&vp);
        for size in [8u16, 32] {
            // A flat one (half a cell or so) and one laid over the ground in pieces.
            let pixels = vec![255u8; usize::from(size) * usize::from(size)];
            let glow = |x: i32| Glow {
                x,
                y: -i32::from(size) * 32,
                width: size,
                height: size,
                pixels: &pixels,
                intensity: 0xffff,
            };
            let in_view = mask.add(&vp, &glow(-i32::from(size) * 32), &ground);
            assert!(in_view.unwrap() > 0, "{size}");
            assert_eq!(mask.add(&vp, &glow(512 * 10), &ground), None);
        }
        let mut frame = Frame16::new(64, 64);
        frame.clear();
        mask.apply(&mut frame, &GlowLight::new([255, 160, 0], 0.5, 16));
        let lit = frame.pixels().iter().filter(|&&p| p != 0).count();
        assert!(lit > 0 && lit < 64 * 64, "{lit}");
        assert!(mask.levels.iter().all(|&l| l == 0));
    }

    #[test]
    fn pixel_rounding_is_a_ceiling_of_the_centre() {
        for (x, want) in [
            (0.5, 0),
            (0.6, 1),
            (1.5, 1),
            (-0.5, -1),
            (-0.4, 0),
            (3.0, 3),
        ] {
            assert_eq!(ceil_px(x), want, "{x}");
        }
    }

    #[test]
    fn adding_saturates_each_channel() {
        // Nearly white plus orange: red and green stop at their maximum, blue stays.
        let d = 0xf7de;
        let add = crate::sprites::spread565(0xfd00);
        let out = add565(d, add);
        assert_eq!(out >> 11, 31);
        assert_eq!((out >> 5) & 63, 63);
        assert_eq!(out & 31, d & 31);
        // Black plus a little: the colour itself.
        assert_eq!(add565(0, crate::sprites::spread565(0x0841)), 0x0841);
    }

    #[test]
    fn a_rows_span_inside_the_image_is_the_brute_force_one() {
        let mut seed = 12345u32;
        let mut next = |m: i32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 8) as i32 % m
        };
        for _ in 0..20_000 {
            let (start, step) = (next(1 << 22) - (1 << 21), next(1 << 18) - (1 << 17));
            let (limit, n) = ((next(40) as u32 + 1) << 16, next(80));
            let step = if next(8) == 0 { 0 } else { step };
            let inside_at = |i: i32| ((start + step * i) as u32) < limit;
            let (lo, hi) = inside(start, step, limit, n);
            let want: Vec<i32> = (0..n).filter(|&i| inside_at(i)).collect();
            let got: Vec<i32> = (lo..hi).collect();
            assert_eq!(got, want, "start {start} step {step} limit {limit} n {n}");
        }
    }

    #[test]
    fn shadows_mix_toward_the_dark_colour_in_touched_blocks_only() {
        let mut frame = Frame16::new(64, 4);
        frame.pixels_mut().fill(0xffff);
        let mut mask = GlowMask::new(64, 4);
        // Half way to black at 16 levels; mask columns 0 and 31 (the row's two ends).
        let dark = GlowLight::darken([0, 0, 0], 1.0 / 32.0);
        mask.levels[0] = 16;
        mask.levels[31] = 255;
        mask.mark(0, 0, 1);
        mask.mark(0, 31, 32);
        mask.apply(&mut frame, &dark);
        let px = frame.pixels_mut();
        assert_eq!(px[0] >> 11, 15, "half way: {:04x}", px[0]);
        assert_eq!(px[62], 0, "saturated: black");
        assert_eq!(px[30], 0xffff, "untouched between");
        assert!(mask.levels.iter().all(|&l| l == 0) && mask.rows.iter().all(|&r| r == 0));
    }
}
