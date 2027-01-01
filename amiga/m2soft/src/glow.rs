//! Glows on the ground: the light that burning projectiles and fires cast around them (the
//! original's "lighten" overlays). The PC client paints them into the landscape's shading every
//! frame, which on the V4 would mean encoding the landscape's DXT1 pages again each frame. Here
//! the glows are drawn on the screen instead: each overlay is laid over the ground as a few small
//! triangles into a mask of summed shade levels, then one pass adds the map's light colour to the
//! landscape's pixels (before the models and sprites, which it does not light).

use crate::fast::Frame16;
use crate::sprites::screen_point;
use mandrake_sprites::fasthash::FastMap;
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

/// A flat overlay of at most this many texels a side may be a speck (`GlowMask::speck`) ...
const SPECK_MAX: i32 = 8;
/// ... when it covers at most this many mask pixels.
const SPECK_AREA: f32 = 9.0;
/// Bytes a row of a flat one's doubled image (`Padded::up`): a power of two past `2 * FLAT_MAX`,
/// for the 68k's kernel to index without a multiply.
const UP_ROW: usize = 64;
/// From this intensity up an image is laid as it is. A shadow under a standing unit has 0xfeff:
/// scaled by it, every level would only lose one to rounding.
const FULL_INTENSITY: u32 = 0xfe00;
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
    /// Each mask column's block (`column / block`): two divides a row cost more than the row's
    /// pixels on the 68k.
    block_of: Vec<u8>,
    /// The view's four sides as planes in the renderer's frame (normalised, inside positive).
    sides: [[f32; 4]; 4],
    /// The glows' bordered images by source (see `Padded`): a unit's shadow is the same image
    /// from frame to frame, so it is built once.
    padded: FastMap<(usize, u32, u16, u16), Padded>,
    /// Walk the flat glows' rows in Rust even where there is a kernel for them (to check it).
    pub plain_rows: bool,
    /// Sample every glow, however small (to compare).
    pub no_specks: bool,
    /// Statistics: glows laid as specks, and the CPU cycles they took.
    pub specks: [u64; 2],
    /// Statistics: rows and pixels the flat glows walked, and the triangle glows laid.
    pub walked: [u64; 3],
    /// Statistics: flat glows stamped by the 68k's kernel.
    pub kernel: u32,
    /// Statistics: CPU cycles in `add`'s parts (cull, image cache, corners, stamp).
    pub parts: [u64; 4],
}

/// An overlay's shade levels with a border of zeros all round, so that the bilinear sampling
/// needs no checks; and a checksum of the bytes it was made from.
struct Padded {
    sum: u32,
    pad: Vec<u8>,
    /// A flat one's image at twice its size, each byte the bilinear sample at its middle: read
    /// nearest, it stands in for the bilinear sample at a fraction of the cost (within a
    /// quarter of a texel's step).
    up: Vec<u8>,
    /// A large one's texels whose bilinear sample can be above zero: by its top-left texel's
    /// place in `pad`, the four texels or-ed together.
    any: Vec<u8>,
    /// A large one's grid pieces (`grid`) that sample anything but zero, a bit each, by rows.
    used: u16,
}

/// The pieces a `w` x `h` overlay is laid over the ground in, along each side.
fn grid(w: i32, h: i32) -> (i32, i32) {
    let n = |s: i32| ((s + PIECE - 1) / PIECE).clamp(1, MAX_PIECES);
    (n(w), n(h))
}

/// `Padded::used` of an image: a piece counts with the texels around it that its bilinear
/// samples reach.
fn used_pieces(pixels: &[u8], w: i32, h: i32) -> u16 {
    let (nx, ny) = grid(w, h);
    let mut used = 0;
    for j in 0..ny {
        for i in 0..nx {
            let (x0, x1) = ((w * i / nx - 1).max(0), (w * (i + 1) / nx + 2).min(w));
            let (y0, y1) = ((h * j / ny - 1).max(0), (h * (j + 1) / ny + 2).min(h));
            let any = (y0..y1).any(|y| {
                let row = &pixels[(y * w + x0) as usize..(y * w + x1) as usize];
                row.iter().any(|&p| p != 0)
            });
            used |= u16::from(any) << (j * MAX_PIECES + i);
        }
    }
    used
}

/// A checksum of an image's bytes: of at most 64 words spread over it and its last bytes (an
/// image is checked every frame it is drawn, and a whole one cost ~60 us on the V4; it only has
/// to tell a cached image from another that came back at the same address).
fn checksum(b: &[u8]) -> u32 {
    let (words, rest) = b.as_chunks::<4>();
    let mut h = b.len() as u32;
    let step = words.len().div_ceil(64).max(1);
    for w in words.iter().step_by(step) {
        h = (h.rotate_left(5) ^ u32::from_ne_bytes(*w)).wrapping_mul(0x2722_0a95);
    }
    if let Some(w) = words.last() {
        h = (h.rotate_left(5) ^ u32::from_ne_bytes(*w)).wrapping_mul(0x2722_0a95);
    }
    for &x in rest {
        h = (h.rotate_left(5) ^ u32::from(x)).wrapping_mul(0x2722_0a95);
    }
    h
}

/// Bordered images kept at most; past it the cache starts again.
const PADDED_MAX: usize = 1024;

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
            block_of: (0..width)
                .map(|x| (x / width.div_ceil(32).max(1)) as u8)
                .collect(),
            sides: [[0.0; 4]; 4],
            padded: FastMap::default(),
            plain_rows: false,
            no_specks: false,
            specks: [0; 2],
            walked: [0; 3],
            kernel: 0,
            parts: [0; 4],
        }
    }

    /// Whether this mask is for frames of `width` x `height` (the view grows when a bar is
    /// hidden).
    pub fn fits(&self, width: u32, height: u32) -> bool {
        (self.width, self.height) == (width.div_ceil(2), height.div_ceil(2))
    }

    /// For tests: the sum of the levels and of the rows' ranges.
    pub fn sums(&self) -> (u64, u64) {
        let l = self.levels.iter().map(|&v| u64::from(v)).sum();
        let r = self.rows.iter().map(|&r| u64::from(r.count_ones())).sum();
        (l, r)
    }

    /// For tests: the levels and the rows' touched blocks.
    pub fn contents(&self) -> (&[u8], &[u32]) {
        (&self.levels, &self.rows)
    }

    /// The frame's runs that `apply` will change, in a frame of `width` x `height`: row, first
    /// column, end column.
    pub(crate) fn touched(&self, width: u32, height: u32, mut run: impl FnMut(u32, u32, u32)) {
        for (my, &row) in (0u32..).zip(&self.rows) {
            let mut bits = row;
            while bits != 0 {
                let b = bits.trailing_zeros();
                let n = (bits >> b).trailing_ones();
                bits &= !((u32::MAX >> (32 - n)) << b);
                let (x0, x1) = (2 * b * self.block, (2 * (b + n) * self.block).min(width));
                for y in 2 * my..(2 * my + 2).min(height) {
                    if x0 < x1 {
                        run(y, x0, x1);
                    }
                }
            }
        }
    }

    /// Marks columns `[first, end)` of row `y` as touched.
    #[inline]
    fn mark(&mut self, y: usize, first: u32, end: u32) {
        if first < end {
            let (a, b) = (
                u32::from(self.block_of[first as usize]),
                u32::from(self.block_of[end as usize - 1]),
            );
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
        let c0 = crate::cycle_count();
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
        let c1 = crate::cycle_count();
        self.parts[0] += u64::from(c1.wrapping_sub(c0));
        if w <= SPECK_MAX
            && h <= SPECK_MAX
            && !self.no_specks
            && let Some(touched) = self.speck(vp, glow, mid)
        {
            self.specks[0] += 1;
            self.specks[1] += u64::from(crate::cycle_count().wrapping_sub(c1));
            return Some(touched);
        }
        let stride = w as usize + 2;
        let source = &glow.pixels[..(w * h) as usize];
        // Kept by image alone: a fading glow's intensity changes from frame to frame, so it is
        // applied as the image is sampled.
        let key = (
            source.as_ptr() as usize,
            source.len() as u32,
            glow.width,
            glow.height,
        );
        let mut padded = std::mem::take(&mut self.padded);
        // The kept image is this one if their bytes' checksum agrees: the sprite cache clears
        // itself now and then, and an address can come back with another image.
        let sum = checksum(source);
        if padded.get(&key).is_none_or(|p| p.sum != sum) {
            if padded.len() >= PADDED_MAX {
                padded.clear();
            }
            let mut pad = vec![0u8; stride * (h as usize + 2)];
            for (row, src_row) in pad[stride + 1..]
                .chunks_mut(stride)
                .zip(source.chunks_exact(w as usize))
            {
                row[..w as usize].copy_from_slice(src_row);
            }
            let flat = w <= FLAT_MAX && h <= FLAT_MAX;
            let any = if flat {
                Vec::new()
            } else {
                any_of_four(&pad, stride)
            };
            let up = if flat {
                let src = Src {
                    pixels: &pad,
                    any: &any,
                    stride,
                    w,
                    h,
                    intensity: 0x1_0000,
                };
                let mut up = vec![0u8; UP_ROW * 2 * h as usize];
                for (y, row) in up.as_chunks_mut::<UP_ROW>().0.iter_mut().enumerate() {
                    for (x, d) in row.iter_mut().enumerate().take(2 * w as usize) {
                        *d = src.sample((2 * x as i32 + 1) << 14, (2 * y as i32 + 1) << 14);
                    }
                }
                up
            } else {
                Vec::new()
            };
            let used = used_pieces(source, w, h);
            padded.insert(
                key,
                Padded {
                    sum,
                    pad,
                    up,
                    any,
                    used,
                },
            );
        }
        let c2 = crate::cycle_count();
        self.parts[1] += u64::from(c2.wrapping_sub(c1));
        let entry = &padded[&key];
        let pad = &entry.pad;
        let intensity = u32::from(glow.intensity);
        let src = Src {
            pixels: pad,
            any: &entry.any,
            stride,
            w,
            h,
            intensity,
        };
        // A small glow or shadow (the burning projectiles' are half a cell) is laid flat at its middle's
        // height: three corners on screen give its image's steps, and its screen rectangle is
        // filled with them (no triangles, no more height lookups).
        if w <= FLAT_MAX && h <= FLAT_MAX {
            let cell = UNITS_PER_PIXEL as f32 / 512.0;
            // The renderer's frame runs x against the world's x and z along its y, a cell a
            // unit (`MeshTag::marker_world_position`). The corners (0, 0), (w, 0), (0, h),
            // (w, h) are the middle's clip position plus or minus half the overlay's two sides
            // in clip space: one projection for the four.
            let (hw, hh) = (w as f32 * 0.5 * cell, h as f32 * 0.5 * cell);
            let (cu, cv, m) = (&vp.cols[0], &vp.cols[2], crate::sprites::clip(vp, mid));
            let mut corners = [[0.0f32; 2]; 4];
            let mut all = true;
            let (sw, sh) = (size.0 as f32 * 0.5, size.1 as f32 * 0.5);
            for (k, c) in corners.iter_mut().enumerate() {
                let su = if k & 1 != 0 { -hw } else { hw };
                let sv = if k & 2 != 0 { hh } else { -hh };
                let q = |r: usize| m[r] + su * cu[r] + sv * cv[r];
                let qw = q(3);
                if qw > crate::sprites::MIN_W {
                    let iw = 1.0 / qw;
                    *c = [(q(0) * iw + 1.0) * sw, (1.0 - q(1) * iw) * sh];
                } else {
                    all = false;
                }
            }
            let c3 = crate::cycle_count();
            self.parts[2] += u64::from(c3.wrapping_sub(c2));
            if all {
                let [o, pu, pv, pd] = corners;
                let up = Up {
                    pixels: &entry.up,
                    w,
                    h,
                    intensity,
                };
                let touched = self.stamp(&up, o, pu, pv, pd);
                self.parts[3] += u64::from(crate::cycle_count().wrapping_sub(c3));
                self.padded = padded;
                return Some(touched);
            }
        }
        self.walked[2] += 1;
        let (nx, ny) = grid(w, h);
        let used = entry.used;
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
                if used >> (j * MAX_PIECES as usize + i) & 1 == 0 {
                    continue;
                }
                let (Some(a), Some(b), Some(c), Some(d)) =
                    (pts[j][i], pts[j][i + 1], pts[j + 1][i], pts[j + 1][i + 1])
                else {
                    continue;
                };
                touched += self.triangle(&src, [a, b, d]);
                touched += self.triangle(&src, [a, d, c]);
            }
        }
        self.padded = padded;
        Some(touched)
    }

    /// A glow or shadow of a few mask pixels (most of a battle's: arrows and scraps on the
    /// ground) as an even box with the image's whole strength: its texels could not be told
    /// apart, and sampling them cost several times the pixels. `None` when it is larger.
    #[inline(never)]
    fn speck(&mut self, vp: &Mat4, glow: &Glow<'_>, mid: [f32; 3]) -> Option<u32> {
        let cell = UNITS_PER_PIXEL as f32 / 512.0;
        let (w, h) = (usize::from(glow.width), usize::from(glow.height));
        let (hw, hh) = (w as f32 * 0.5 * cell, h as f32 * 0.5 * cell);
        let m = crate::sprites::clip(vp, mid);
        if m[3] <= crate::sprites::MIN_W {
            return None;
        }
        let iw = 1.0 / m[3];
        let (px, py) = (m[0] * iw, m[1] * iw);
        let (sw, sh) = (self.width as f32 * 0.5, self.height as f32 * 0.5);
        // Half the overlay's two sides on screen, by the projection's slope at its middle.
        let (cu, cv) = (&vp.cols[0], &vp.cols[2]);
        let (kx, ky) = (sw * iw, sh * iw);
        let ax = (cu[0] - px * cu[3]) * hw * kx;
        let ay = (cu[1] - py * cu[3]) * hw * ky;
        let bx = (cv[0] - px * cv[3]) * hh * kx;
        let by = (cv[1] - py * cv[3]) * hh * ky;
        let area = 4.0 * (ax * by - ay * bx).abs();
        if area > SPECK_AREA {
            return None;
        }
        let (ex, ey) = (ax.abs() + bx.abs(), ay.abs() + by.abs());
        let (cx, cy) = ((px + 1.0) * sw, (1.0 - py) * sh);
        // The pixels whose centres the box covers, at least one each way.
        let first = |x: i32| (x - 0x8000 + 0xffff) >> 16;
        let (x0, y0) = (first(to_fix(cx - ex)), first(to_fix(cy - ey)));
        let x1 = first(to_fix(cx + ex)).max(x0 + 1);
        let y1 = first(to_fix(cy + ey)).max(y0 + 1);
        // The image's strength spread over the box's pixels, before the screen's edges cut it.
        let mut sum = 0u32;
        for &p in &glow.pixels[..w * h] {
            sum += u32::from(p);
        }
        let share = area * f32::from(glow.intensity) / 65536.0;
        let level = sum as f32 * share / ((w * h) as i32 * (x1 - x0) * (y1 - y0)) as f32;
        let level = (level as i32).clamp(0, 255) as u8;
        let (x0, x1) = (x0.max(0), x1.min(self.width as i32));
        let (y0, y1) = (y0.max(0), y1.min(self.height as i32));
        if level == 0 || x0 >= x1 || y0 >= y1 {
            return Some(0);
        }
        let fw = self.width as usize;
        for y in y0 as usize..y1 as usize {
            for l in &mut self.levels[y * fw + x0 as usize..y * fw + x1 as usize] {
                *l = l.saturating_add(level);
            }
            self.mark(y, x0 as u32, x1 as u32);
        }
        Some(((x1 - x0) * (y1 - y0)) as u32)
    }

    /// Adds `light` to the frame where glows were added, and clears the mask for the next frame.
    pub fn apply(&mut self, frame: &mut Frame16, light: &GlowLight) {
        let (stride, fh) = (frame.width as usize, frame.height as usize);
        let (mw, block) = (self.width as usize, self.block as usize);
        let pixels = frame.pixels_mut();
        for my in 0..self.rows.len() {
            let mut bits = core::mem::take(&mut self.rows[my]);
            while bits != 0 {
                // Neighbouring blocks go in one run: each run is a call.
                let b = bits.trailing_zeros();
                let n = (bits >> b).trailing_ones();
                bits &= !((u32::MAX >> (32 - n)) << b);
                let (b, n) = (b as usize, n as usize);
                let (x0, x1) = (b * block, ((b + n) * block).min(mw));
                if x0 >= x1 {
                    continue;
                }
                let at = my * mw;
                let levels = &mut self.levels[at + x0..at + x1];
                // The run's two frame rows (the last may be past the frame's bottom), the
                // mask's levels read once for both.
                let rows = if 2 * my + 1 < fh { 2 } else { 1 };
                let base = 2 * my * stride;
                #[cfg(target_arch = "m68k")]
                if light.darken && 2 * x1 <= stride {
                    let row_bytes = if rows == 2 { 2 * stride as u32 } else { 0 };
                    let px = pixels.as_mut_ptr().wrapping_add(base + 2 * x0);
                    // SAFETY: the run's pixels, 2 * x0 .. 2 * x1 of one or two frame rows, are
                    // inside the frame.
                    unsafe { darken(levels, px, row_bytes, light) };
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
        src: &Up<'_>,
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
        // Written out: `.map` compiled to calls of a generic array map on the 68k.
        let fx = [to_fix(o[0]), to_fix(pu[0]), to_fix(pv[0]), to_fix(pd[0])];
        let fy = [to_fix(o[1]), to_fix(pu[1]), to_fix(pv[1]), to_fix(pd[1])];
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
        // Seen square to the map, a coordinate is the same all along a row: the rows it leaves
        // out go first, and the others need no test for it.
        let (mut y0, mut y1) = (y0, y1);
        for (step, start, row_step, limit) in [(su, u_row, su_row, uw), (sv, v_row, sv_row, vh)] {
            if step == 0 {
                let (r0, r1) = inside(start, row_step, limit, y1 - y0);
                if r0 >= r1 {
                    return 0;
                }
                y1 = y0 + r1;
                y0 += r0;
                u_row += su_row * r0;
                v_row += sv_row * r0;
                // Both steps cannot be 0 (`det`), so `start` above is still the first row's.
                break;
            }
        }
        let rows = y1 - y0;
        let mut ua = RowInside::new(u_row, su, su_row, uw, n, rows);
        let mut va = RowInside::new(v_row, sv, sv_row, vh, n, rows);
        #[cfg(target_arch = "m68k")]
        if !self.plain_rows
            && crate::ammx() != crate::Ammx::None
            && let (Some((la, ha)), Some((lb, hb))) = (ua.bounds(), va.bounds())
        {
            let mut r = StampRows {
                low: [la, lb],
                high: [ha, hb],
                n,
                rows,
                at: [u_row.wrapping_mul(2), v_row.wrapping_mul(KERNEL_V)],
                step: [su.wrapping_mul(2), sv.wrapping_mul(KERNEL_V)],
                row_step: [su_row.wrapping_mul(2), sv_row.wrapping_mul(KERNEL_V)],
                levels: self.levels[y0 as usize * fw + x0 as usize..].as_mut_ptr(),
                pitch: fw as u32,
                marks: self.rows[y0 as usize..].as_mut_ptr(),
                block_of: self.block_of[x0 as usize..].as_ptr(),
                src: src.pixels.as_ptr(),
                intensity: src.intensity >> 8,
                walked: 0,
                wide: u32::from(crate::ammx() == crate::Ammx::Bits128),
            };
            // SAFETY: the box x0..x0 + n, y0..y1 is inside the mask, so every level, mark and
            // column the kernel touches is; the bounds keep every sample inside the image.
            unsafe { m2soft_glow_stamp(&mut r) };
            self.kernel += 1;
            self.walked[0] += rows as u64;
            self.walked[1] += u64::from(r.walked);
            return r.walked;
        }
        for py in y0..y1 {
            // Only the row's pixels inside the image (most of a slanting shadow's box is not).
            let (a0, a1) = ua.next(u_row, su, uw, n);
            let (b0, b1) = va.next(v_row, sv, vh, n);
            let (i0, i1) = (a0.max(b0), a1.min(b1));
            let at = py as usize * fw + x0 as usize;
            self.walked[0] += 1;
            if i0 < i1 {
                self.walked[1] += (i1 - i0) as u64;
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
        // Coordinates step in 16.16: a float conversion or two a row cost more than the row's few
        // pixels. Corners behind or beside the eye can be too far out for that.
        const FAR: f32 = 8192.0;
        if t.iter().any(|p| p[0].abs() > FAR || p[1].abs() > FAR) {
            return 0;
        }
        // The edges' x at each row's middle: the long one (0 to 2) and the two short ones. Each
        // starts at its own first row, so two triangles agree on the edge they share.
        let y_mid = ceil_px(t[1][1]);
        let edge = |a: &[f32; 4], b: &[f32; 4]| {
            let (dy, top) = (b[1] - a[1], ceil_px(a[1]));
            let k = if dy > 1e-6 { (b[0] - a[0]) / dy } else { 0.0 };
            let (x, k) = (to_fix(a[0] + k * (top as f32 + 0.5 - a[1])), to_fix(k));
            move |y: i32| x.wrapping_add(k.wrapping_mul(y - top))
        };
        let (long, upper, lower) = (edge(&t[0], &t[2]), edge(&t[0], &t[1]), edge(&t[1], &t[2]));
        // The first pixel whose middle is at or past a 16.16 position: ceil(x - 0.5).
        let first = |x: i32| (x - 0x8000 + 0xffff) >> 16;
        let fix = |f: f32| (f * 65536.0) as i32;
        let (su, sv) = (fix(udx), fix(vdx));
        let (su_row, sv_row) = (fix(udy), fix(vdy));
        // u and v at the box's first column in view, on the first row.
        let xa = ceil_px(t[0][0].min(t[1][0]).min(t[2][0])).clamp(0, fw);
        let (dx, dy) = (xa as f32 + 0.5 - t[0][0], y0 as f32 + 0.5 - t[0][1]);
        let mut u_row = fix(t[0][2] + udx * dx + udy * dy);
        let mut v_row = fix(t[0][3] + vdx * dx + vdy * dy);
        let mut touched = 0;
        for py in y0..y1 {
            let (a, b) = (long(py), if py < y_mid { upper(py) } else { lower(py) });
            let (x0, x1) = (first(a.min(b)).max(xa), first(a.max(b)).min(fw));
            let mut u = u_row.wrapping_add(su.wrapping_mul(x0 - xa));
            let mut v = v_row.wrapping_add(sv.wrapping_mul(x0 - xa));
            u_row = u_row.wrapping_add(su_row);
            v_row = v_row.wrapping_add(sv_row);
            if x0 >= x1 {
                continue;
            }
            let at = (py * fw) as usize;
            let row = &mut self.levels[at + x0 as usize..at + x1 as usize];
            for d in row {
                let s = src.scaled(src.sample(u, v));
                if s != 0 {
                    *d = d.saturating_add(s);
                    touched += 1;
                }
                u = u.wrapping_add(su);
                v = v.wrapping_add(sv);
            }
            self.mark(py as usize, x0 as u32, x1 as u32);
        }
        touched
    }
}

/// Adds the image's samples along a row (`uv` and its `step` in 16.16 image pixels, every
/// sample inside the image) to `row`, saturating; the count of samples above zero.
fn row_add(row: &mut [u8], src: &Up<'_>, (mut u, mut v): (i32, i32), (su, sv): (i32, i32)) -> u32 {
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
unsafe extern "C" {
    /// `GlowMask::stamp`'s rows: each row's span from the stepped bounds, its samples added
    /// (`row_add`) and its blocks marked. It steps the fields of `r` as it goes.
    fn m2soft_glow_stamp(r: *mut StampRows);
}

/// What `m2soft_glow_stamp` works from (it knows the fields' offsets).
#[cfg(target_arch = "m68k")]
#[repr(C)]
struct StampRows {
    low: [FloorSteps; 2],
    high: [FloorSteps; 2],
    n: i32,
    rows: i32,
    at: [i32; 2],
    step: [i32; 2],
    row_step: [i32; 2],
    levels: *mut u8,
    pitch: u32,
    marks: *mut u32,
    block_of: *const u8,
    src: *const u8,
    /// The intensity's high byte (`FULL_INTENSITY`'s and up: the samples as they are).
    intensity: u32,
    walked: u32,
    /// The core's AMMX is the 128-bit one.
    wide: u32,
}

/// The kernel's scale for v: its integer part is then an offset into the doubled image (whose
/// low bits, below `UP_ROW`, are masked off), as twice u's is a column. Steps can wrap: the
/// samples themselves are inside the image, so their positions come out right.
#[cfg(target_arch = "m68k")]
const KERNEL_V: i32 = 2 * UP_ROW as i32;

// A row at a time through a call cost several times its pixels: the spans are ~17 pixels. An
// index the ALU has just made stalls the load that uses it, so four are made before four loads;
// the four levels are then added at once: `paddusb d2,d3,d3` ($FE02 $3314), or on the 128-bit
// cores `splatl d2,v0` ($FE02 $8041), `vaddus.b (a0),v0,v1` ($FE10 $0154) and, for the four
// bytes only, `storemask v1,d3,(a0)` ($FE10 $1344).
// d3: the row's first pixel, d4: its last, then the count.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".section .text.m2soft_glow,\"ax\"",
    ".even",
    ".globl m2soft_glow_stamp",
    "m2soft_glow_stamp:",
    "    movem.l %d2-%d7/%a2-%a5,-(%sp)",
    "    move.l 44(%sp),%a2",
    "    move.l 128(%a2),%a1",
    "    move.l 96(%a2),%a3",
    "    move.l 100(%a2),%a5",
    "    moveq #-64,%d7",
    "1:  moveq #0,%d3",
    "    move.l 0(%a2),%d0",
    "    move.l 4(%a2),%d1",
    "    move.l %d0,%d2",
    "    add.l 8(%a2),%d2",
    "    add.l 12(%a2),%d1",
    "    cmp.l 16(%a2),%d1",
    "    blt.s 7f",
    "    addq.l #1,%d2",
    "    sub.l 16(%a2),%d1",
    "7:  move.l %d2,0(%a2)",
    "    move.l %d1,4(%a2)",
    "    cmp.l %d3,%d0",
    "    bge.s 7f",
    "    move.l %d0,%d3",
    "7:",
    "    move.l 20(%a2),%d0",
    "    move.l 24(%a2),%d1",
    "    move.l %d0,%d2",
    "    add.l 28(%a2),%d2",
    "    add.l 32(%a2),%d1",
    "    cmp.l 36(%a2),%d1",
    "    blt.s 7f",
    "    addq.l #1,%d2",
    "    sub.l 36(%a2),%d1",
    "7:  move.l %d2,20(%a2)",
    "    move.l %d1,24(%a2)",
    "    cmp.l %d3,%d0",
    "    bge.s 7f",
    "    move.l %d0,%d3",
    "7:",
    "    neg.l %d3",
    "    move.l 80(%a2),%d4",
    "    subq.l #1,%d4",
    "    move.l 40(%a2),%d0",
    "    move.l 44(%a2),%d1",
    "    move.l %d0,%d2",
    "    add.l 48(%a2),%d2",
    "    add.l 52(%a2),%d1",
    "    cmp.l 56(%a2),%d1",
    "    blt.s 7f",
    "    addq.l #1,%d2",
    "    sub.l 56(%a2),%d1",
    "7:  move.l %d2,40(%a2)",
    "    move.l %d1,44(%a2)",
    "    cmp.l %d4,%d0",
    "    bge.s 7f",
    "    move.l %d0,%d4",
    "7:",
    "    move.l 60(%a2),%d0",
    "    move.l 64(%a2),%d1",
    "    move.l %d0,%d2",
    "    add.l 68(%a2),%d2",
    "    add.l 72(%a2),%d1",
    "    cmp.l 76(%a2),%d1",
    "    blt.s 7f",
    "    addq.l #1,%d2",
    "    sub.l 76(%a2),%d1",
    "7:  move.l %d2,60(%a2)",
    "    move.l %d1,64(%a2)",
    "    cmp.l %d4,%d0",
    "    bge.s 7f",
    "    move.l %d0,%d4",
    "7:",
    "    sub.l %d3,%d4",
    "    bmi.w 6f",
    "    addq.l #1,%d4",
    "    add.l %d4,136(%a2)",
    // The row's blocks: bits block_of[first] ..= block_of[last].
    "    move.l 124(%a2),%a0",
    "    add.l %d3,%a0",
    "    moveq #0,%d0",
    "    move.b (%a0),%d0",
    "    add.l %d4,%a0",
    "    moveq #0,%d1",
    "    move.b -1(%a0),%d1",
    "    moveq #-1,%d2",
    "    lsl.l %d0,%d2",
    "    moveq #31,%d0",
    "    sub.l %d1,%d0",
    "    moveq #-1,%d1",
    "    lsr.l %d0,%d1",
    "    and.l %d1,%d2",
    "    move.l 120(%a2),%a0",
    "    or.l %d2,(%a0)",
    "    move.l 112(%a2),%a0",
    "    add.l %d3,%a0",
    "    lea 0(%a0,%d4.l),%a4",
    "    move.l %a3,%d0",
    "    muls.l %d3,%d0",
    "    add.l 88(%a2),%d0",
    "    move.l %a5,%d1",
    "    muls.l %d3,%d1",
    "    add.l 92(%a2),%d1",
    "    subq.l #4,%d4",
    "    bmi.w 5f",
    "3:",
    "    move.l %d1,%d2",
    "    move.l %d0,%d6",
    "    swap %d2",
    "    swap %d6",
    "    and.l %d7,%d2",
    "    add.l %a5,%d1",
    "    add.l %a3,%d0",
    "    add.w %d6,%d2",
    "    move.l %d1,%d3",
    "    move.l %d0,%d6",
    "    swap %d3",
    "    swap %d6",
    "    and.l %d7,%d3",
    "    add.l %a5,%d1",
    "    add.l %a3,%d0",
    "    add.w %d6,%d3",
    "    move.l %d1,%d4",
    "    move.l %d0,%d6",
    "    swap %d4",
    "    swap %d6",
    "    and.l %d7,%d4",
    "    add.l %a5,%d1",
    "    add.l %a3,%d0",
    "    add.w %d6,%d4",
    "    move.l %d1,%d5",
    "    move.l %d0,%d6",
    "    swap %d5",
    "    swap %d6",
    "    and.l %d7,%d5",
    "    add.l %a5,%d1",
    "    add.l %a3,%d0",
    "    add.w %d6,%d5",
    "    move.b 0(%a1,%d2.w),%d2",
    "    lsl.l #8,%d2",
    "    move.b 0(%a1,%d3.w),%d2",
    "    lsl.l #8,%d2",
    "    move.b 0(%a1,%d4.w),%d2",
    "    lsl.l #8,%d2",
    "    move.b 0(%a1,%d5.w),%d2",
    // Below full intensity: levels 0 and 2, then 1 and 3, by one multiply each.
    "    move.l 132(%a2),%d5",
    "    cmp.l #0xfe,%d5",
    "    bcc.s 8f",
    "    move.l %d2,%d4",
    "    and.l #0x00ff00ff,%d2",
    "    lsr.l #8,%d4",
    "    mulu.l %d5,%d2",
    "    and.l #0x00ff00ff,%d4",
    "    lsr.l #8,%d2",
    "    mulu.l %d5,%d4",
    "    and.l #0x00ff00ff,%d2",
    "    and.l #0xff00ff00,%d4",
    "    or.l %d4,%d2",
    "8:  tst.l 140(%a2)",
    "    beq.s 8f",
    "    move.l #0xf000,%d3",
    "    .short 0xfe02,0x8041",
    "    .short 0xfe10,0x0154",
    "    .short 0xfe10,0x1344",
    "    addq.l #4,%a0",
    "    bra.s 9f",
    "8:  move.l (%a0),%d3",
    "    .short 0xfe02,0x3314",
    "    move.l %d3,(%a0)+",
    "9:  move.l %a4,%d2",
    "    sub.l %a0,%d2",
    "    subq.l #4,%d2",
    "    bpl.w 3b",
    "5:  cmp.l %a4,%a0",
    "    bcc.s 6f",
    "2:",
    "    move.l %d1,%d2",
    "    move.l %d0,%d6",
    "    swap %d2",
    "    swap %d6",
    "    and.l %d7,%d2",
    "    add.l %a5,%d1",
    "    add.l %a3,%d0",
    "    add.w %d6,%d2",
    "    moveq #0,%d3",
    "    move.b 0(%a1,%d2.w),%d3",
    "    move.l 132(%a2),%d5",
    "    cmp.l #0xfe,%d5",
    "    bcc.s 8f",
    "    mulu.w %d5,%d3",
    "    lsr.l #8,%d3",
    "8:  add.b (%a0),%d3",
    "    scs %d2",
    "    or.b %d2,%d3",
    "    move.b %d3,(%a0)+",
    "    cmp.l %a4,%a0",
    "    bcs.s 2b",
    "6:  move.l 104(%a2),%d0",
    "    add.l %d0,88(%a2)",
    "    move.l 108(%a2),%d0",
    "    add.l %d0,92(%a2)",
    "    move.l 116(%a2),%d0",
    "    add.l %d0,112(%a2)",
    "    addq.l #4,120(%a2)",
    "    subq.l #1,84(%a2)",
    "    bne.w 1b",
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
unsafe extern "C" {
    /// `m2soft_glow_darken` for `pairs` pairs of levels, through AMMX: each pair's four pixels
    /// of a row are widened to 8-bit channels (`unpack1632`), each half scaled and the dark
    /// colour's share added (`pmula`, by `mix`'s entry for its ramp value), and cut back
    /// (`pack3216`).
    fn m2soft_glow_darken2(
        levels: *mut u8,
        pairs: u32,
        px: *mut u16,
        row_bytes: u32,
        ramp: *const u8,
        mix: *const u32,
    );
    /// The same for `quads` of four levels (eight pixels a row) on the 128-bit cores.
    fn m2soft_glow_darken4(
        levels: *mut u8,
        quads: u32,
        px: *mut u16,
        row_bytes: u32,
        ramp: *const u8,
        mix: *const u32,
    );
}

/// The shadow pass over one run of levels: as many as go through the core's AMMX, the rest (all,
/// with `--shadow-ammx off`) by `m2soft_glow_darken`.
///
/// # Safety
/// `px` must hold two pixels for each level, in one row, or two `row_bytes` apart.
#[cfg(target_arch = "m68k")]
unsafe fn darken(levels: &mut [u8], px: *mut u16, row_bytes: u32, light: &GlowLight) {
    let (n, l) = (levels.len(), levels.as_mut_ptr());
    let (ramp, mix) = (light.ramp.as_ptr(), light.mix.as_ptr());
    let unit = if AMMX_DARKEN.load(core::sync::atomic::Ordering::Relaxed) {
        crate::ammx()
    } else {
        crate::Ammx::None
    };
    // SAFETY: the caller's; `levels` is written for its length only.
    unsafe {
        let done = match unit {
            crate::Ammx::Bits128 if n >= 4 => {
                m2soft_glow_darken4(l, n as u32 / 4, px, row_bytes, ramp, mix);
                n & !3
            }
            crate::Ammx::Bits64 if n >= 2 => {
                m2soft_glow_darken2(l, n as u32 / 2, px, row_bytes, ramp, mix);
                n & !1
            }
            _ => 0,
        };
        if done < n {
            let (l, px) = (l.add(done), px.add(2 * done));
            m2soft_glow_darken(l, (n - done) as u32, px, row_bytes, ramp, light.spread);
        }
    }
}

/// The shadow pass by the unit in use against the same sums in plain code, for `glowtest
/// check`: runs that differ (a pixel the unit does by more than rounding, one outside touched,
/// or a level left), and the cycles of 210 runs of 320 levels.
#[cfg(target_arch = "m68k")]
pub fn check_darken() -> (u32, u32) {
    let mut seed = 0x1357_2468u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };
    let light = GlowLight::darken([20, 10, 40], 1.0 / 40.0);
    let taken = match crate::ammx() {
        crate::Ammx::Bits128 => 4,
        crate::Ammx::Bits64 => 2,
        crate::Ammx::None => usize::MAX,
    };
    let mixed = |p: u16, level: u8| {
        let t = usize::from(light.ramp[usize::from(level)]);
        let e = light.mix[2 * t];
        let (p, a) = (u32::from(p), e >> 24);
        let (r, g, b) = (p >> 11, (p >> 5) & 63, p & 31);
        let ch = |c: u32, e: u32| (if a == 255 { c } else { (a * c) >> 8 } + (e & 255)).min(255);
        let r = ch(r << 3 | r >> 2, e >> 16);
        let g = ch(g << 2 | g >> 4, e >> 8);
        let b = ch(b << 3 | b >> 2, e);
        ((r >> 3) << 11 | (g >> 2) << 5 | b >> 3) as u16
    };
    let mut wrong = 0;
    for run in 0..400usize {
        let (n, rows, lead) = (1 + next() as usize % 24, 1 + run % 2, next() as usize % 8);
        let stride = 2 * n + 16;
        let levels: Vec<u8> = (0..n)
            .map(|_| if next() % 3 == 0 { 0 } else { next() as u8 })
            .collect();
        let before: Vec<u16> = (0..2 * stride).map(|_| next() as u16).collect();
        let (mut l, mut px) = (levels.clone(), before.clone());
        let row_bytes = if rows == 2 { 2 * stride as u32 } else { 0 };
        // SAFETY: 2 n pixels from `lead` (at most 7) in rows of 2 n + 16.
        unsafe { darken(&mut l, px.as_mut_ptr().add(lead), row_bytes, &light) };
        let ammx = if taken == usize::MAX {
            0
        } else {
            n / taken * taken
        };
        let right = px.iter().zip(&before).enumerate().all(|(i, (&got, &p))| {
            let (x, y) = ((i % stride).wrapping_sub(lead), i / stride);
            if x >= 2 * n || y >= rows {
                return got == p;
            }
            let level = levels[x / 2];
            if x / 2 < ammx {
                got == mixed(p, level)
            } else {
                let t = u32::from(light.ramp[usize::from(level)]);
                got == if t == 0 {
                    p
                } else {
                    crate::sprites::blend565(light.spread, p, t)
                }
            }
        });
        wrong += u32::from(!right || l.iter().any(|&v| v != 0));
    }
    let (mut l, mut px) = (vec![0u8; 320], vec![0x8410u16; 640 * 420]);
    let mut cycles = 0u32;
    for two in px.as_chunks_mut::<1280>().0 {
        l.fill(40);
        let t = crate::cycle_count();
        // SAFETY: two rows of 640 pixels for 320 levels.
        unsafe { darken(&mut l, two.as_mut_ptr(), 1280, &light) };
        cycles = cycles.wrapping_add(crate::cycle_count().wrapping_sub(t));
    }
    (wrong, cycles)
}

// AMMX by hand (encodings from the PRM, checked by ~/dev/vampire-probes/blendprobe on core 12900):
//   load (a1),d4              $FE11 $0401
//   unpack1632 d4,d2:d3       $FE04 $021E   (d2 the first two pixels)
//   pmula (a5),d2,d2          $FE15 $2219
//   pmula (a6),d3,d3          $FE16 $3319
//   pack3216 d2,d3,(a1)       $FE11 $2307
//   the same at (a3) for the second row: $FE13 $0401, $FE13 $2307
// The ramp is at most 32, so an entry is at mix + 8 t.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".section .text.m2soft_glow,\"ax\"",
    ".even",
    ".globl m2soft_glow_darken2",
    "m2soft_glow_darken2:",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l 48(%sp),%a0",
    "    move.l 52(%sp),%d7",
    "    move.l 56(%sp),%a1",
    "    move.l 60(%sp),%d5",
    "    move.l 64(%sp),%a2",
    "    move.l 68(%sp),%a4",
    "    tst.l %d7",
    "    beq.w 9f",
    "1:  moveq #0,%d0",
    "    moveq #0,%d1",
    "    move.b (%a0),%d0",
    "    move.b 1(%a0),%d1",
    "    move.l %d0,%d6",
    "    or.l %d1,%d6",
    "    beq.s 8f",
    "    clr.b (%a0)",
    "    clr.b 1(%a0)",
    "    move.b 0(%a2,%d0.l),%d0",
    "    move.b 0(%a2,%d1.l),%d1",
    "    move.l %d0,%d6",
    "    or.l %d1,%d6",
    "    beq.s 8f",
    "    lea 0(%a4,%d0.l*8),%a5",
    "    lea 0(%a4,%d1.l*8),%a6",
    "    .short 0xfe11,0x0401",
    "    .short 0xfe04,0x021e",
    "    .short 0xfe15,0x2219",
    "    .short 0xfe16,0x3319",
    "    .short 0xfe11,0x2307",
    "    tst.l %d5",
    "    beq.s 8f",
    "    lea 0(%a1,%d5.l),%a3",
    "    .short 0xfe13,0x0401",
    "    .short 0xfe04,0x021e",
    "    .short 0xfe15,0x2219",
    "    .short 0xfe16,0x3319",
    "    .short 0xfe13,0x2307",
    "8:  addq.l #2,%a0",
    "    addq.l #8,%a1",
    "    subq.l #1,%d7",
    "    bne.s 1b",
    "9:  movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
);

// Four levels a turn: each level's two pixels are one of the two-pixel groups `unpackpix` deals
// out in turn to v0 (levels 0 and 2) and v1 (1 and 3), so their mix entries go to v4 and v5 the
// same way, by v7 (ones in its first half).
//   vloadm (sp),v7        $FE17 $7043     splatl dN,vM          $FE0N $8M41
//   bsel v2,v7,v4         $FE02 $744D     bsel v3,v7,v5         $FE03 $754D
//   unpackpix (a1),v0:v1  $FE11 $0060     packpix v1,v0,(a1)    $FE11 $1047
//   vmula v4,v0,v0        $FE04 $0059     vmula v5,v1,v1        $FE05 $1159
//   the same at (a3) for the second row: $FE13
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".section .text.m2soft_glow,\"ax\"",
    ".even",
    ".globl m2soft_glow_darken4",
    "m2soft_glow_darken4:",
    "    movem.l %d2-%d7/%a2-%a4,-(%sp)",
    "    move.l 40(%sp),%a0",
    "    move.l 44(%sp),%d7",
    "    move.l 48(%sp),%a1",
    "    move.l 52(%sp),%d5",
    "    move.l 56(%sp),%a2",
    "    move.l 60(%sp),%a4",
    "    clr.l -(%sp)",
    "    clr.l -(%sp)",
    "    pea -1",
    "    pea -1",
    "    .short 0xfe17,0x7043",
    "    lea 16(%sp),%sp",
    "    tst.l %d7",
    "    beq.w 9f",
    "1:  tst.l (%a0)",
    "    beq.w 8f",
    "    moveq #0,%d0",
    "    moveq #0,%d1",
    "    moveq #0,%d2",
    "    moveq #0,%d3",
    "    move.b (%a0),%d0",
    "    move.b 1(%a0),%d1",
    "    move.b 2(%a0),%d2",
    "    move.b 3(%a0),%d3",
    "    clr.l (%a0)",
    "    move.b 0(%a2,%d0.l),%d0",
    "    move.b 0(%a2,%d1.l),%d1",
    "    move.b 0(%a2,%d2.l),%d2",
    "    move.b 0(%a2,%d3.l),%d3",
    "    move.l %d0,%d6",
    "    or.l %d1,%d6",
    "    or.l %d2,%d6",
    "    or.l %d3,%d6",
    "    beq.s 8f",
    "    move.l 0(%a4,%d0.l*8),%d0",
    "    move.l 0(%a4,%d1.l*8),%d1",
    "    move.l 0(%a4,%d2.l*8),%d2",
    "    move.l 0(%a4,%d3.l*8),%d3",
    "    .short 0xfe00,0x8241",
    "    .short 0xfe01,0x8341",
    "    .short 0xfe02,0x8441",
    "    .short 0xfe03,0x8541",
    "    .short 0xfe02,0x744d",
    "    .short 0xfe03,0x754d",
    "    .short 0xfe11,0x0060",
    "    .short 0xfe04,0x0059",
    "    .short 0xfe05,0x1159",
    "    .short 0xfe11,0x1047",
    "    tst.l %d5",
    "    beq.s 8f",
    "    lea 0(%a1,%d5.l),%a3",
    "    .short 0xfe13,0x0060",
    "    .short 0xfe04,0x0059",
    "    .short 0xfe05,0x1159",
    "    .short 0xfe13,0x1047",
    "8:  addq.l #4,%a0",
    "    lea 16(%a1),%a1",
    "    subq.l #1,%d7",
    "    bne.w 1b",
    "9:  movem.l (%sp)+,%d2-%d7/%a2-%a4",
    "    rts",
);

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".section .text.m2soft_glow,\"ax\"",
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

/// `floor((a + k * b) / c)` for k = 0, 1, 2...: a quotient and remainder stepped exactly, one
/// divide for all rows.
#[derive(Clone, Copy)]
#[repr(C)]
struct FloorSteps {
    q: i32,
    r: i32,
    dq: i32,
    dr: i32,
    c: i32,
}

impl FloorSteps {
    fn new(a: i32, b: i32, c: i32) -> Self {
        Self {
            q: a.div_euclid(c),
            r: a.rem_euclid(c),
            dq: b.div_euclid(c),
            dr: b.rem_euclid(c),
            c,
        }
    }

    #[inline]
    fn step(&mut self) {
        self.q += self.dq;
        self.r += self.dr;
        if self.r >= self.c {
            self.q += 1;
            self.r -= self.c;
        }
    }
}

/// [`inside`] for each row of a box, where the row's start moves by `row_step`: the bounds are
/// floors of linear functions of the row, stepped without the four divides a row. Boxes whose
/// values could come near overflow (where `inside` saturates) are left to `inside`.
enum RowInside {
    /// The coordinate does not change along a row, and every row's is inside.
    All,
    Each,
    Stepped {
        start_over: FloorSteps,
        rest_over: FloorSteps,
        rising: bool,
    },
}

impl RowInside {
    fn new(start: i32, step: i32, row_step: i32, limit: u32, n: i32, rows: i32) -> Self {
        if step == 0 {
            return Self::All;
        }
        const SAFE: i64 = 1 << 29;
        let end = i64::from(start) + i64::from(row_step) * i64::from(rows);
        if i64::from(step).abs() >= SAFE
            || i64::from(start).abs() >= SAFE
            || end.abs() >= SAFE
            || i64::from(limit) >= SAFE
            || n <= 0
        {
            return Self::Each;
        }
        let last = limit as i32 - 1;
        let c = step.abs();
        Self::Stepped {
            start_over: FloorSteps::new(start, row_step, c),
            rest_over: FloorSteps::new(last - start, -row_step, c),
            rising: step > 0,
        }
    }

    /// The stepped bounds as the kernel takes them: a row's first pixel is minus the first's
    /// quotient, its last the second's.
    #[cfg(target_arch = "m68k")]
    fn bounds(&self) -> Option<(FloorSteps, FloorSteps)> {
        let flat = |q| FloorSteps {
            q,
            r: 0,
            dq: 0,
            dr: 0,
            c: 1,
        };
        match *self {
            // From 0 on, to past any row's end.
            Self::All => Some((flat(0), flat(i32::MAX))),
            Self::Each => None,
            Self::Stepped {
                start_over,
                rest_over,
                rising: true,
            } => Some((start_over, rest_over)),
            Self::Stepped {
                start_over,
                rest_over,
                rising: false,
            } => Some((rest_over, start_over)),
        }
    }

    /// This row's span (`start`, `step`, `limit` and `n` are this row's arguments to `inside`),
    /// then on to the next row.
    #[inline]
    fn next(&mut self, start: i32, step: i32, limit: u32, n: i32) -> (i32, i32) {
        match self {
            Self::All => (0, n),
            Self::Each => inside(start, step, limit, n),
            Self::Stepped {
                start_over,
                rest_over,
                rising,
            } => {
                let (lo, hi) = if *rising {
                    (-start_over.q, rest_over.q)
                } else {
                    (-rest_over.q, start_over.q)
                };
                start_over.step();
                rest_over.step();
                (lo.max(0), hi.saturating_add(1).clamp(0, n))
            }
        }
    }
}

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
    /// For the AMMX darkening (`m2soft_glow_darken2`): for each ramp value t (32nds), twice the
    /// pixel `pmula` takes: alpha (32 - t) * 8 (255 for t = 0: left as it is) and the colour
    /// times t / 32 (8-bit channels, widened as `unpack1632` widens a pixel). Read only by
    /// the 68k kernel.
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    mix: [u32; 66],
}

/// Shadows through AMMX (`--shadow-ammx`); on by default.
pub static AMMX_DARKEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);

/// `GlowLight::mix` for the colour `c` (RGB565).
fn mix_table(c: u16) -> [u32; 66] {
    let widen5 = |v: u32| (v << 3) | (v >> 2);
    let widen6 = |v: u32| (v << 2) | (v >> 4);
    let rgb = [
        widen5(u32::from(c >> 11)),
        widen6(u32::from((c >> 5) & 63)),
        widen5(u32::from(c & 31)),
    ];
    let mut t = [0u32; 66];
    for k in 0..33u32 {
        let alpha = if k == 0 { 255 } else { (32 - k) * 8 };
        let [r, g, b] = rgb.map(|v| (v * k) >> 5);
        let e = alpha << 24 | r << 16 | g << 8 | b;
        t[2 * k as usize] = e;
        t[2 * k as usize + 1] = e;
    }
    t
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
            mix: mix_table(c),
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
            mix: mix_table(c),
        }
    }
}

/// Per texel of the bordered image `pad`: it, its right, lower and lower-right neighbours or-ed.
fn any_of_four(pad: &[u8], stride: usize) -> Vec<u8> {
    let mut any = vec![0u8; pad.len()];
    for (i, a) in any.iter_mut().enumerate().take(pad.len() - stride - 1) {
        *a = pad[i] | pad[i + 1] | pad[i + stride] | pad[i + stride + 1];
    }
    any
}

struct Src<'a> {
    /// `w` x `h` shade levels with a border of zeros all round: `stride` = `w` + 2.
    pixels: &'a [u8],
    /// `Padded::any`, or empty (a flat one's image, sampled only to be doubled).
    any: &'a [u8],
    stride: usize,
    w: i32,
    h: i32,
    /// The glow's intensity (0x10000 = the image as it is), for `scaled`.
    intensity: u32,
}

/// A flat glow's doubled image (`Padded::up`): `2w` x `2h` bytes.
struct Up<'a> {
    pixels: &'a [u8],
    w: i32,
    h: i32,
    /// The glow's intensity (0x10000 = the image as it is).
    intensity: u32,
}

impl Up<'_> {
    /// The image at `(u, v)` (16.16 image pixels, inside it): the doubled image's nearest byte.
    #[inline]
    fn sample(&self, u: i32, v: i32) -> u8 {
        let (x, y) = ((u >> 15) as usize, (v >> 15) as usize);
        let level = self.pixels[y * UP_ROW + x];
        // Full strength (shadows) is the image as it is.
        if self.intensity >= FULL_INTENSITY {
            return level;
        }
        // By the intensity's high byte: the kernel scales two levels in one multiply.
        ((u32::from(level) * (self.intensity >> 8)) >> 8) as u8
    }
}

impl Src<'_> {
    /// A sample's level at the glow's intensity.
    #[inline]
    fn scaled(&self, level: u8) -> u8 {
        ((u32::from(level) * self.intensity) >> 16) as u8
    }

    /// The overlay's shade levels at `(u, v)` (16.16 overlay pixels, centres at .5), bilinear.
    #[inline]
    fn sample(&self, u: i32, v: i32) -> u8 {
        let (u, v) = (u - 0x8000, v - 0x8000);
        // Bordered coordinates of the top-left texel, kept inside the border.
        let x0 = ((u >> 16) + 1).clamp(0, self.w) as usize;
        let y0 = ((v >> 16) + 1).clamp(0, self.h) as usize;
        let at = y0 * self.stride + x0;
        if self.any.get(at) == Some(&0) {
            return 0;
        }
        let (fx, fy) = (((u >> 8) & 0xff) as u32, ((v >> 8) & 0xff) as u32);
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
    fn stepped_rows_match_inside() {
        let mut seed = 0x9e37_79b9u32;
        let mut next = |m: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 4) % m
        };
        for _ in 0..4000 {
            let sign = |v: i32, b: u32| if b == 0 { v } else { -v };
            let limit = (next(256) + 1) << 16;
            // (A step of 0 is `stamp`'s to handle, before the rows.)
            let step = sign(next(3 << 16) as i32 + 1, next(2));
            let row_step = sign(next(4 << 16) as i32, next(2));
            let start = sign(next(300 << 16) as i32, next(2));
            let (n, rows) = (next(640) as i32 + 1, next(200) as i32 + 1);
            let mut r = RowInside::new(start, step, row_step, limit, n, rows);
            let mut s = start;
            for k in 0..rows {
                assert_eq!(
                    r.next(s, step, limit, n),
                    inside(s, step, limit, n),
                    "start {start} step {step} row step {row_step} limit {limit} row {k}"
                );
                s += row_step;
            }
        }
    }

    #[test]
    fn only_pieces_that_sample_something_are_used() {
        // 64 x 32: four pieces of 16 along, two of 16 down.
        let mut px = vec![0u8; 64 * 32];
        assert_eq!(used_pieces(&px, 64, 32), 0);
        px[64 * 4 + 24] = 9; // the middle of the second piece
        assert_eq!(used_pieces(&px, 64, 32), 0b0010);
        px[64 * 4 + 24] = 0;
        px[64 * 15 + 15] = 9; // a corner that four pieces share
        assert_eq!(used_pieces(&px, 64, 32), 0b0011_0011);
    }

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
    fn a_speck_has_about_the_strength_of_the_sampled_glow() {
        // Looking straight down over 24 x 24 cells: four texels are 1.3 mask pixels.
        let k = 1.0 / 12.0;
        let vp = Mat4 {
            cols: [
                [k, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 0.0],
                [0.0, k, 0.0, 0.0],
                [0.0, 0.0, 0.5, 1.0],
            ],
        };
        let ground = |x: i32, y: i32| [-(x as f32) / 512.0, 0.0, y as f32 / 512.0];
        let pixels = [100u8; 16];
        let total = |no_specks: bool| {
            let mut mask = GlowMask::new(64, 64);
            mask.no_specks = no_specks;
            mask.begin(&vp);
            // Many places, so that where the pixel centres fall evens out.
            for i in 0..400 {
                let glow = Glow {
                    x: (i % 20) * 211 - 2200,
                    y: (i / 20) * 223 - 2300,
                    width: 4,
                    height: 4,
                    pixels: &pixels,
                    intensity: 0x8000,
                };
                assert!(mask.add(&vp, &glow, &ground).is_some());
            }
            assert_eq!(mask.specks[0], if no_specks { 0 } else { 400 });
            mask.sums().0 as f32
        };
        let (even, sampled) = (total(false), total(true));
        assert!(
            (even / sampled - 1.0).abs() < 0.15,
            "{even} against {sampled}"
        );
    }

    #[test]
    fn bordered_images_are_kept_and_rebuilt_when_their_bytes_change() {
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
        let mut pixels = vec![100u8; 64];
        let mut lay = |pixels: &[u8]| {
            let glow = Glow {
                x: -256,
                y: -256,
                width: 8,
                height: 8,
                pixels,
                intensity: 0xffff,
            };
            mask.add(&vp, &glow, &ground).unwrap();
            let sum = mask.sums().0;
            mask.levels.fill(0);
            (sum, mask.padded.len())
        };
        let (first, n) = lay(&pixels);
        assert_eq!((lay(&pixels), n), ((first, 1), 1));
        // The same address with other bytes: built again, not the kept copy.
        pixels.fill(200);
        let (second, n) = lay(&pixels);
        assert!(second > first && n == 1, "{first} {second} {n}");
    }

    #[test]
    fn the_doubled_image_read_nearest_is_close_to_bilinear() {
        // A soft round shadow, 13 texels across (steps of up to 30 levels a texel).
        let (w, h) = (13i32, 13i32);
        let mut pad = vec![0u8; 15 * 15];
        for y in 0..13 {
            for x in 0..13 {
                let (dx, dy) = (x as f32 - 6.0, y as f32 - 6.0);
                pad[(y + 1) * 15 + x + 1] =
                    (200.0 * (1.0 - (dx * dx + dy * dy).sqrt() / 7.0)).max(0.0) as u8;
            }
        }
        let src = Src {
            any: &[],
            pixels: &pad,
            stride: 15,
            w,
            h,
            intensity: 0x1_0000,
        };
        let up: Vec<u8> = (0..2 * h)
            .flat_map(|y| (0..UP_ROW as i32).map(move |x| (x.min(2 * w - 1), y)))
            .map(|(x, y)| src.sample((2 * x + 1) << 14, (2 * y + 1) << 14))
            .collect();
        let up = Up {
            pixels: &up,
            w,
            h,
            intensity: 0x1_0000,
        };
        let mut worst = 0;
        for v in (0..h << 16).step_by(3001) {
            for u in (0..w << 16).step_by(2999) {
                worst = worst.max(up.sample(u, v).abs_diff(src.sample(u, v)));
            }
        }
        assert!(worst <= 16, "{worst}");
    }

    #[test]
    fn skipping_empty_texels_changes_no_sample() {
        let (w, h) = (9i32, 7i32);
        let stride = w as usize + 2;
        let mut pad = vec![0u8; stride * (h as usize + 2)];
        for (x, y, l) in [(2, 1, 200u8), (3, 1, 40), (8, 6, 255), (0, 5, 9)] {
            pad[(y + 1) * stride + x + 1] = l;
        }
        let any = any_of_four(&pad, stride);
        let src = |any| Src {
            pixels: &pad,
            any,
            stride,
            w,
            h,
            intensity: 0x1_0000,
        };
        let (all, skipping) = (src(&[]), src(&any));
        for v in (-0x8000..(h << 16) + 0x8000).step_by(0x1555) {
            for u in (-0x8000..(w << 16) + 0x8000).step_by(0x1555) {
                assert_eq!(all.sample(u, v), skipping.sample(u, v), "{u:#x} {v:#x}");
            }
        }
    }

    #[test]
    fn triangles_sharing_an_edge_cover_each_pixel_once() {
        let mut m = GlowMask::new(200, 160);
        let stride = 42;
        let pad = vec![100u8; stride * 42];
        let any = any_of_four(&pad, stride);
        let src = Src {
            pixels: &pad,
            any: &any,
            stride,
            w: 40,
            h: 40,
            intensity: 0x1_0000,
        };
        let (a, b) = ([10.3, 5.7, 0.0, 0.0], [83.1, 14.2, 40.0, 0.0]);
        let (c, d) = ([3.9, 61.8, 0.0, 40.0], [77.4, 70.6, 40.0, 40.0]);
        let n = m.triangle(&src, [a, b, d]) + m.triangle(&src, [a, d, c]);
        // Every level is one triangle's 100 (never 200), and the pixels add up to the area.
        assert!(m.levels.iter().all(|&l| l == 0 || l == 100 || l == 99));
        assert_eq!(m.levels.iter().filter(|&&l| l != 0).count() as u32, n);
        let cross = |p: [f32; 4], q: [f32; 4]| p[0] * q[1] - q[0] * p[1];
        let area = (cross(a, b) + cross(b, d) + cross(d, c) + cross(c, a)).abs() / 2.0;
        assert!((n as f32 - area).abs() < area * 0.01, "{n} of {area}");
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
