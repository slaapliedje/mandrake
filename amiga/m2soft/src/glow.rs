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
/// Glows at most this many overlay pixels a side (two cells) are laid flat ([`GlowMask::stamp`]).
const FLAT_MAX: i32 = 16;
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
    /// Each row's touched columns, `[first, end)`; empty when first >= end.
    rows: Vec<(u16, u16)>,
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
            rows: vec![(u16::MAX, 0); height as usize],
            sides: [[0.0; 4]; 4],
            pad: Vec::new(),
        }
    }

    /// For tests: the sum of the levels and of the rows' ranges.
    pub fn sums(&self) -> (u64, u64) {
        let l = self.levels.iter().map(|&v| u64::from(v)).sum();
        let r = self
            .rows
            .iter()
            .filter(|r| r.0 < r.1)
            .map(|r| u64::from(r.0) * 1000 + u64::from(r.1))
            .sum();
        (l, r)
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
        // A small glow (the burning projectiles' are half a cell) is laid flat at its middle's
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
        let pixels = frame.pixels_mut();
        for (my, r) in self.rows.iter_mut().enumerate() {
            let (x0, x1) = (usize::from(r.0), usize::from(r.1).min(self.width as usize));
            *r = (u16::MAX, 0);
            if x0 >= x1 {
                continue;
            }
            let at = my * self.width as usize;
            let levels = &mut self.levels[at + x0..at + x1];
            // The block's two frame rows (the last may be past the frame's bottom).
            for fy in (2 * my..2 * my + 2).filter(|&y| y < fh) {
                let (px0, px1) = (2 * x0, (2 * x1).min(stride));
                let row = &mut pixels[fy * stride + px0..fy * stride + px1];
                for (pair, l) in row.chunks_mut(2).zip(levels.iter()) {
                    let a = light.ramp[usize::from(*l)];
                    if a != 0 {
                        let add = ((light.spread * u32::from(a)) >> 5) & 0x07e0_f81f;
                        for d in pair {
                            *d = add565(*d, add);
                        }
                    }
                }
            }
            levels.fill(0);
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
        for py in y0..y1 {
            let at = py as usize * fw;
            let row = &mut self.levels[at + x0 as usize..at + x1 as usize];
            let (mut u, mut v) = (u_row, v_row);
            let (mut first, mut end) = (u16::MAX, 0u16);
            for (x, d) in (x0 as u16..).zip(row) {
                if (u as u32) < uw && (v as u32) < vh {
                    let s = src.sample(u, v);
                    if s != 0 {
                        *d = d.saturating_add(s);
                        touched += 1;
                        first = first.min(x);
                        end = x + 1;
                    }
                }
                u += su;
                v += sv;
            }
            if first < end {
                let r = &mut self.rows[py as usize];
                *r = (r.0.min(first), r.1.max(end));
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
            let r = &mut self.rows[py as usize];
            *r = (r.0.min(x0 as u16), r.1.max(x1 as u16));
        }
        touched
    }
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
    /// The colour added at full strength, as RGB565 spread (`0x07E0F81F`).
    spread: u32,
    /// 32nds of `spread` for each shade level.
    ramp: [u8; 256],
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
}
