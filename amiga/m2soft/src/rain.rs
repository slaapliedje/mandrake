//! The map's rain and snow drawn by the CPU, straight into the frame.
//!
//! The PC client draws each drop as a textured quad through the GPU, after a search for the map
//! cells in view. On the V4 that cost about half the frame rate (cr01: 32 fps dry, 17 with
//! rain): the drops are hundreds of quads about two pixels wide, so Maggie spent its time on
//! one-pixel-wide spans and the CPU on the cell search and the sprite records. Here a drop is a
//! short line in the colours of the game's own drop image, blended (Maggie cannot blend), found
//! by [`ParticleField::screen_streaks`](mandrake_sprites::particles::ParticleField::screen_streaks)
//! without the cell search. Drops are drawn over everything, as the PC's pre-render layer does,
//! and not hidden by hills. With fog, a drop takes the fog of its own depth (the fog pass has
//! already run, and the ground behind a drop is farther than the drop): its colours are kept in
//! 32 bands from clear to all fog, so the pixel loop is the same.

use mandrake_sprites::particles::{ScreenStreak, StreakShape};

use crate::fast::Frame16;
use crate::fast::rgb565;
use crate::fog::Fog;
use crate::sprites::{blend565, spread565};

/// One drop image, shaded: for lines, a colour and coverage per column (the image's x runs
/// along the streak); for upright drops (snow), the image itself.
struct Art {
    /// Spread colours per column, a row of them per fog band (one band without fog).
    colour: Vec<u32>,
    cover: Vec<u8>,
    /// The columns' and texels' shaded colours, for the fog bands.
    rgb: Vec<[u8; 3]>,
    texel_rgb: Vec<Option<[u8; 3]>>,
    /// The part of the image's height that has solid texels: a line is that much of the
    /// image's width across.
    solid: f32,
    w: u32,
    h: u32,
    /// Shaded texels, spread (see `spread565`); `u32::MAX` is transparent. A copy per band.
    texels: Vec<u32>,
}

/// The fog's bands: 0 all fog .. `BANDS - 1` clear.
const BANDS: usize = 32;
/// The depth steps of [`RainArt::set_fog`]'s band table (world units; 1/8 of a cell), and how
/// many (beyond, the last).
const DEPTH_SHIFT: u32 = 6;
const DEPTH_STEPS: usize = 4096;

/// The drop images of a map's weather, ready for [`draw_rain`].
#[derive(Default)]
pub struct RainArt {
    arts: Vec<Option<Art>>,
    /// The fog band per depth step; empty without fog.
    band_of: Vec<u8>,
}

/// A shade that leaves the image's colours as they are.
pub const UNSHADED: [u8; 8] = [255, 0, 0, 0, 0, 0, 0, 0];

/// The billboard shader's shade (`billboard.wgsl`): `c * k + (p, q, r) + l * (x, y, z)` with
/// `l = 0.4 r + 0.6 g + 0.2 b`, for an opaque texel; `shade` as `ParticleSprites::shade` gives it.
fn shaded(rgb: [f32; 3], shade: [u8; 8]) -> [u8; 3] {
    let f = |b: u8| f32::from(b) / 255.0;
    let l = 0.4 * rgb[0] + 0.6 * rgb[1] + 0.2 * rgb[2];
    let mut out = [0u8; 3];
    for k in 0..3 {
        let s = rgb[k] * f(shade[0]) + f(shade[1 + k]) + l * f(shade[4 + k]);
        out[k] = (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    }
    out
}

impl RainArt {
    /// `image(i)` gives drop image `i` as RGBA (width, height, texels; alpha under 128 is
    /// transparent), for `count` images; `shade` is the drops' shade.
    pub fn new<B: AsRef<[u8]>>(
        count: usize,
        image: impl Fn(usize) -> Option<(u32, u32, B)>,
        shade: [u8; 8],
    ) -> Self {
        let arts = (0..count)
            .map(|i| {
                let (w, h, rgba) = image(i)?;
                let rgba = rgba.as_ref();
                if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
                    return None;
                }
                let texel = |x: u32, y: u32| {
                    let o = ((y * w + x) * 4) as usize;
                    (rgba[o + 3] >= 128).then(|| [0, 1, 2].map(|k| f32::from(rgba[o + k]) / 255.0))
                };
                let spread = |c: [f32; 3]| {
                    let [r, g, b] = shaded(c, shade);
                    spread565(rgb565(r, g, b))
                };
                // The rows with solid texels: the streak's core (the rest is a soft edge).
                let rows: Vec<u32> = (0..h)
                    .filter(|&y| (0..w).any(|x| texel(x, y).is_some()))
                    .collect();
                let (top, bottom) = (*rows.first()?, *rows.last()?);
                let band = bottom - top + 1;
                let (mut colour, mut cover, mut rgb) = (Vec::new(), Vec::new(), Vec::new());
                for x in 0..w {
                    let (mut sum, mut n) = ([0f32; 3], 0u32);
                    for c in (top..=bottom).filter_map(|y| texel(x, y)) {
                        for k in 0..3 {
                            sum[k] += c[k];
                        }
                        n += 1;
                    }
                    let mean = sum.map(|s| s / n.max(1) as f32);
                    colour.push(spread(mean));
                    rgb.push(shaded(mean, shade));
                    cover.push((n * 32 / band) as u8);
                }
                let texel_rgb: Vec<_> = (0..h)
                    .flat_map(|y| (0..w).map(move |x| (x, y)))
                    .map(|(x, y)| texel(x, y).map(|c| shaded(c, shade)))
                    .collect();
                let texels = texel_rgb
                    .iter()
                    .map(|c| c.map_or(u32::MAX, |[r, g, b]| spread565(rgb565(r, g, b))))
                    .collect();
                Some(Art {
                    colour,
                    cover,
                    rgb,
                    texel_rgb,
                    solid: band as f32 / h as f32,
                    w,
                    h,
                    texels,
                })
            })
            .collect();
        Self {
            arts,
            band_of: Vec::new(),
        }
    }

    /// Fogs the drops with `fog`; `units_per_w` is world units per unit of the fog's depth w.
    pub fn set_fog(&mut self, fog: &Fog, units_per_w: f32) {
        self.band_of = (0..DEPTH_STEPS)
            .map(|i| {
                let depth = ((i << DEPTH_SHIFT) + (1 << (DEPTH_SHIFT - 1))) as f32;
                let f = fog.factor(depth / units_per_w);
                (f * (BANDS - 1) as f32 + 0.5) as u8
            })
            .collect();
        let band = |b: usize| b as f32 / (BANDS - 1) as f32;
        let spread = |[r, g, b]: [u8; 3]| spread565(rgb565(r, g, b));
        for a in self.arts.iter_mut().flatten() {
            a.colour = (0..BANDS)
                .flat_map(|b| a.rgb.iter().map(move |&c| (b, c)))
                .map(|(b, c)| spread(fog.mix(c, band(b))))
                .collect();
            a.texels = (0..BANDS)
                .flat_map(|b| a.texel_rgb.iter().map(move |&c| (b, c)))
                .map(|(b, c)| c.map_or(u32::MAX, |c| spread(fog.mix(c, band(b)))))
                .collect();
        }
    }

    /// The fog band of a drop `depth` world units ahead (0 without fog).
    fn band(&self, depth: i32) -> usize {
        if self.band_of.is_empty() {
            return 0;
        }
        let i = (depth.max(0) >> DEPTH_SHIFT) as usize;
        usize::from(self.band_of[i.min(DEPTH_STEPS - 1)])
    }

    pub fn is_empty(&self) -> bool {
        self.arts.iter().all(Option::is_none)
    }
}

/// What [`draw_rain`] did, for the frame report.
#[derive(Clone, Copy, Debug, Default)]
pub struct RainStats {
    pub drops: u32,
    pub pixels: u32,
}

/// Draws `streaks` (pixels in the frame's view window) over the frame.
pub fn draw_rain(frame: &mut Frame16, streaks: &[ScreenStreak], art: &RainArt) -> RainStats {
    let (w, h) = (frame.width as i32, frame.height as i32);
    let px = frame.pixels_mut();
    let mut stats = RainStats::default();
    for s in streaks {
        let Some(Some(a)) = art.arts.get(usize::from(s.bitmap)) else {
            continue;
        };
        // Opacity in 256ths: the distance fade.
        let opacity = (65536 - u32::from(s.transparency)) >> 8;
        let band = art.band(s.depth);
        let drawn = match s.shape {
            StreakShape::Line { ends, width } => {
                let n = a.cover.len();
                let colours = &a.colour[band * n..(band + 1) * n];
                line(
                    px,
                    (w, h),
                    ends,
                    width * a.solid,
                    (colours, &a.cover),
                    opacity,
                )
            }
            StreakShape::Sprite { x, y, mirror } => {
                let n = (a.w * a.h) as usize;
                let texels = &a.texels[band * n..(band + 1) * n];
                sprite(px, (w, h), [x, y], mirror, a, texels, opacity)
            }
        };
        if drawn > 0 {
            stats.drops += 1;
            stats.pixels += drawn;
        }
    }
    stats
}

/// The part `[t0, t1]` of `p + t d` (t in 0..1) inside `lo..hi` on one axis.
fn clip_axis(p: f32, d: f32, lo: f32, hi: f32, t: &mut [f32; 2]) {
    if d == 0.0 {
        if p < lo || p > hi {
            *t = [1.0, 0.0];
        }
        return;
    }
    let (a, b) = ((lo - p) / d, (hi - p) / d);
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    t[0] = t[0].max(a);
    t[1] = t[1].min(b);
}

fn line(
    px: &mut [u16],
    size: (i32, i32),
    ends: [[f32; 2]; 2],
    width: f32,
    ink: (&[u32], &[u8]),
    opacity: u32,
) -> u32 {
    line_with(px, size, ends, width, ink, opacity, true)
}

/// `a / b` rounded down and up (`b` != 0).
fn div_floor(a: i32, b: i32) -> i32 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

fn div_ceil(a: i32, b: i32) -> i32 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) == (b < 0)) {
        q + 1
    } else {
        q
    }
}

/// The steps `i` (0..=n) at which `p + s i` (16.16) lies in `lo..=hi` (whole pixels).
fn clip_steps(p: i32, s: i32, lo: i32, hi: i32, i: &mut [i32; 2]) {
    let (lo, hi) = ((lo << 16) - p, (hi << 16) - p);
    if s == 0 {
        if lo > 0 || hi < 0 {
            *i = [1, 0];
        }
    } else if s > 0 {
        i[0] = i[0].max(div_ceil(lo, s));
        i[1] = i[1].min(div_floor(hi, s));
    } else {
        i[0] = i[0].max(div_ceil(hi, s));
        i[1] = i[1].min(div_floor(lo, s));
    }
}

/// [`line`]; `kernel` false draws with the Rust loop even on the 68k (for [`selftest`]).
///
/// Set up in whole numbers: the ends become 16.16 once and are clipped on the very steps the
/// pixel loop takes (float rounding and saturating casts cost about 10 µs a line on the V4).
/// Ends further off the screen than that format holds take [`line_float`].
fn line_with(
    px: &mut [u16],
    (w, h): (i32, i32),
    [a, b]: [[f32; 2]; 2],
    width: f32,
    (colours, cover): (&[u32], &[u8]),
    opacity: u32,
    kernel: bool,
) -> u32 {
    // |v| >= 8192, infinite or not a number, from the exponent (float compares are slow).
    let far = |v: f32| (v.to_bits() >> 23) & 0xff >= 127 + 13;
    if far(a[0]) || far(a[1]) || far(b[0]) || far(b[1]) {
        return line_float(px, (w, h), [a, b], width, (colours, cover), opacity, kernel);
    }
    let fix = |v: f32| mandrake_view::f32_to_i32(v * 65536.0);
    let (ax, ay) = (fix(a[0]), fix(a[1]));
    let (dx, dy) = (fix(b[0]) - ax, fix(b[1]) - ay);
    let n = ((dx.abs().max(dy.abs()) + 0xffff) >> 16).max(1);
    let opacity = (opacity * mandrake_view::f32_to_i32(width.clamp(0.0, 1.0) * 256.0) as u32) >> 8;
    let thick = mandrake_view::f32_to_i32(width + 0.5).clamp(1, 4);
    let steep = dy.abs() >= dx.abs();
    let first = -(thick - 1) / 2;
    let (lo, hi) = (-first, (thick - 1) + first);
    let (x_range, y_range) = if steep {
        ((lo, w - 1 - hi), (0, h - 1))
    } else {
        ((0, w - 1), (lo, h - 1 - hi))
    };
    let (sx, sy) = (dx / n, dy / n);
    let mut i = [0, n];
    // Most lines lie wholly on the screen: no clipping (each takes four divides). The last
    // step lies between the ends, since the steps are rounded towards zero.
    let inside = |v: i32, (lo, hi): (i32, i32)| v >= lo << 16 && v <= hi << 16;
    if !(inside(ax, x_range)
        && inside(ax + dx, x_range)
        && inside(ay, y_range)
        && inside(ay + dy, y_range))
    {
        clip_steps(ax, sx, x_range.0, x_range.1, &mut i);
        clip_steps(ay, sy, y_range.0, y_range.1, &mut i);
    }
    let [i0, i1] = i;
    if i1 < i0 {
        return 0;
    }
    let last = cover.len() as i32 - 1;
    let cstep = (last << 16) / n;
    let across = if steep { 1 } else { w };
    let run = Run {
        start: first * across,
        pitch: w,
        x: ax + 0x8000 + sx * i0,
        y: ay + 0x8000 + sy * i0,
        sx,
        sy,
        c: cstep * i0,
        cstep,
        count: (i1 - i0 + 1) as u32,
        opacity,
        across,
        thick,
    };
    let steps = if kernel {
        run.draw(px, colours, cover)
    } else {
        run.draw_rust(px, colours, cover)
    };
    steps * thick as u32
}

/// [`line_with`] set up in floats, for ends far off the screen.
fn line_float(
    px: &mut [u16],
    (w, h): (i32, i32),
    [a, b]: [[f32; 2]; 2],
    width: f32,
    (colours, cover): (&[u32], &[u8]),
    opacity: u32,
    kernel: bool,
) -> u32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let n = dx.abs().max(dy.abs()).ceil().max(1.0);
    // A line thinner than a pixel is drawn one pixel wide and fainter.
    let opacity = (opacity as f32 * width.clamp(0.0, 1.0)) as u32;
    let thick = (width + 0.5).clamp(1.0, 4.0) as i32;
    // Steep lines are thickened along x, flat ones along y; the line is clipped so that the
    // whole thickness stays on the screen, and the pixel loop needs no tests.
    let steep = dy.abs() >= dx.abs();
    let first = -(thick - 1) / 2;
    let (lo, hi) = (-first, (thick - 1) + first);
    let (x_range, y_range) = if steep {
        ((lo, w - 1 - hi), (0, h - 1))
    } else {
        ((0, w - 1), (lo, h - 1 - hi))
    };
    let mut t = [0.0f32, 1.0];
    clip_axis(a[0], dx, x_range.0 as f32, x_range.1 as f32, &mut t);
    clip_axis(a[1], dy, y_range.0 as f32, y_range.1 as f32, &mut t);
    if t[0] > t[1] {
        return 0;
    }
    let (i0, i1) = ((t[0] * n).ceil() as i32, (t[1] * n).floor() as i32);
    if i1 < i0 {
        return 0;
    }
    let last = cover.len() as i32 - 1;
    // 16.16 steps: position and the image column (no divide in the loop: one cost a fifth
    // of the V4's time here).
    let (sx, sy) = ((dx / n * 65536.0) as i32, (dy / n * 65536.0) as i32);
    let cstep = (last << 16) / n as i32;
    let across = if steep { 1 } else { w };
    let run = Run {
        start: first * across,
        pitch: w,
        x: ((a[0] + 0.5) * 65536.0) as i32 + sx * i0,
        y: ((a[1] + 0.5) * 65536.0) as i32 + sy * i0,
        sx,
        sy,
        c: cstep * i0,
        cstep,
        count: (i1 - i0 + 1) as u32,
        opacity,
        across,
        thick,
    };
    let steps = if kernel {
        run.draw(px, colours, cover)
    } else {
        run.draw_rust(px, colours, cover)
    };
    steps * thick as u32
}

/// One line's pixel loop: `count` steps from (`x`, `y`) (16.16, rounding included) by (`sx`,
/// `sy`), each blending `thick` pixels `across` apart from `start` pixels off the step's pixel,
/// in the colour and coverage of image column `c >> 16` (stepped by `cstep`). The caller has
/// clipped it to the frame.
#[derive(Clone, Copy, Debug)]
struct Run {
    start: i32,
    pitch: i32,
    x: i32,
    y: i32,
    sx: i32,
    sy: i32,
    c: i32,
    cstep: i32,
    count: u32,
    opacity: u32,
    across: i32,
    thick: i32,
}

impl Run {
    /// Draws the run; returns the steps drawn (each `thick` pixels).
    #[cfg(not(target_arch = "m68k"))]
    fn draw(&self, px: &mut [u16], colours: &[u32], cover: &[u8]) -> u32 {
        self.draw_rust(px, colours, cover)
    }

    #[cfg(target_arch = "m68k")]
    fn draw(&self, px: &mut [u16], colours: &[u32], cover: &[u8]) -> u32 {
        // The kernel doesn't check: the corners of the run must be in the frame.
        let ends = |k: i32| {
            let (x, y) = ((self.x + self.sx * k) >> 16, (self.y + self.sy * k) >> 16);
            let p = y * self.pitch + x + self.start;
            p >= 0 && p + (self.thick - 1) * self.across < px.len() as i32
        };
        let last_col = (self.c + self.cstep * (self.count as i32 - 1)) >> 16;
        assert!(
            ends(0)
                && ends(self.count as i32 - 1)
                && self.c >= 0
                && (last_col as usize) < cover.len()
                && colours.len() == cover.len()
        );
        let args = RunArgs {
            px: px.as_mut_ptr().wrapping_offset(self.start as isize),
            pitch: self.pitch * 2,
            x: self.x,
            y: self.y,
            sx: self.sx,
            sy: self.sy,
            c: self.c,
            cstep: self.cstep,
            count: self.count,
            opacity: self.opacity,
            across: self.across * 2,
            colours: colours.as_ptr(),
            cover: cover.as_ptr(),
            span: self.thick * self.across * 2,
        };
        // SAFETY: the run's ends, and so all of it (it is a straight line), are inside `px`.
        unsafe { m2soft_rain_run(&args) }
    }

    fn draw_rust(&self, px: &mut [u16], colours: &[u32], cover: &[u8]) -> u32 {
        let (mut x, mut y, mut c) = (self.x, self.y, self.c);
        let mut drawn = 0;
        for _ in 0..self.count {
            let col = (c >> 16) as usize;
            let alpha = (u32::from(cover[col]) * self.opacity) >> 8;
            let centre = (y >> 16) * self.pitch + (x >> 16) + self.start;
            x += self.sx;
            y += self.sy;
            c += self.cstep;
            if alpha == 0 {
                continue;
            }
            let colour = colours[col];
            let mut i = centre;
            for _ in 0..self.thick {
                if let Some(p) = px.get_mut(i as usize) {
                    *p = blend565(colour, *p, alpha);
                }
                i += self.across;
            }
            drawn += 1;
        }
        drawn
    }
}

/// The arguments of `m2soft_rain_run` (offsets used by the assembly).
#[cfg(target_arch = "m68k")]
#[repr(C)]
struct RunArgs {
    px: *mut u16,        // 0: the frame, offset by the run's `start`
    pitch: i32,          // 4: bytes a row
    x: i32,              // 8
    y: i32,              // 12
    sx: i32,             // 16
    sy: i32,             // 20
    c: i32,              // 24
    cstep: i32,          // 28
    count: u32,          // 32
    opacity: u32,        // 36: 256ths
    across: i32,         // 40: bytes between a step's pixels
    colours: *const u32, // 44: spread
    cover: *const u8,    // 48: 32nds
    span: i32,           // 52: thick * across, bytes
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_rain_run(args: *const RunArgs) -> u32;
}

// `Run::draw_rust` in registers: d0 x, d1 y, d2 column, d3 steps left, d5 alpha, d6 colour,
// d4/d7 the blend, a3 the frame, a4/a5 a step's pixels, a6 steps drawn.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_rain_run",
    "m2soft_rain_run:",
    "    move.l 4(%sp),%a0",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l (%a0),%a3",
    "    move.l 8(%a0),%d0",
    "    move.l 12(%a0),%d1",
    "    move.l 24(%a0),%d2",
    "    move.l 32(%a0),%d3",
    "    move.l 44(%a0),%a1",
    "    move.l 48(%a0),%a2",
    "    suba.l %a6,%a6",
    "1:",
    "    move.l %d2,%d4",
    "    clr.w %d4",
    "    swap %d4",
    "    moveq #0,%d5",
    "    move.b (%a2,%d4.l),%d5",
    "    beq.s 4f",
    "    mulu.l 36(%a0),%d5",
    "    lsr.l #8,%d5",
    "    beq.s 4f",
    "    move.l (%a1,%d4.l*4),%d6",
    "    move.l %d1,%d4",
    "    swap %d4",
    "    ext.l %d4",
    "    muls.l 4(%a0),%d4",
    "    move.l %d0,%d7",
    "    swap %d7",
    "    ext.l %d7",
    "    add.l %d7,%d7",
    "    add.l %d7,%d4",
    "    lea (%a3,%d4.l),%a4",
    "    move.l %a4,%a5",
    "    adda.l 52(%a0),%a5",
    "    addq.l #1,%a6",
    "3:",
    "    move.w (%a4),%d7",
    "    swap %d7",
    "    move.w (%a4),%d7",
    "    andi.l #0x07E0F81F,%d7",
    "    move.l %d6,%d4",
    "    sub.l %d7,%d4",
    "    muls.l %d5,%d4",
    "    lsr.l #5,%d4",
    "    add.l %d7,%d4",
    "    andi.l #0x07E0F81F,%d4",
    "    move.l %d4,%d7",
    "    swap %d7",
    "    or.w %d7,%d4",
    "    move.w %d4,(%a4)",
    "    adda.l 40(%a0),%a4",
    "    cmpa.l %a5,%a4",
    "    bne.s 3b",
    "4:",
    "    add.l 16(%a0),%d0",
    "    add.l 20(%a0),%d1",
    "    add.l 28(%a0),%d2",
    "    subq.l #1,%d3",
    "    bne.s 1b",
    "    move.l %a6,%d0",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
);

/// Draws `n` random runs over a random frame with [`Run::draw`] (the kernel on the 68k) and
/// with the Rust loop; returns how many runs' pixels or counts differ.
pub fn selftest(n: usize) -> usize {
    let mut seed = 0x1234_5678u32;
    let mut next = move |m: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % m.max(1)
    };
    let cover: Vec<u8> = (0..32).map(|_| next(33) as u8).collect();
    let colour: Vec<u32> = (0..32).map(|_| spread565(next(65536) as u16)).collect();
    let art = Art {
        colour,
        cover,
        rgb: Vec::new(),
        texel_rgb: Vec::new(),
        solid: 1.0,
        w: 32,
        h: 1,
        texels: Vec::new(),
    };
    let (w, h) = (64i32, 48i32);
    let mut bad = 0;
    for _ in 0..n {
        let background: Vec<u16> = (0..w * h).map(|_| next(65536) as u16).collect();
        let a = [
            next(w as u32 * 10) as f32 / 10.0,
            next(h as u32 * 10) as f32 / 10.0,
        ];
        let b = [
            next(w as u32 * 10) as f32 / 10.0,
            next(h as u32 * 10) as f32 / 10.0,
        ];
        let width = next(50) as f32 / 10.0;
        let opacity = next(257);
        let (mut one, mut two) = (background.clone(), background);
        let ink = (art.colour.as_slice(), art.cover.as_slice());
        let d1 = line_with(&mut one, (w, h), [a, b], width, ink, opacity, true);
        let d2 = line_with(&mut two, (w, h), [a, b], width, ink, opacity, false);
        if d1 != d2 || one != two {
            bad += 1;
        }
    }
    bad
}
fn sprite(
    px: &mut [u16],
    (w, h): (i32, i32),
    [x, y]: [[f32; 2]; 2],
    mirror: bool,
    art: &Art,
    texels: &[u32],
    opacity: u32,
) -> u32 {
    let (x0, x1) = (x[0].min(x[1]), x[0].max(x[1]));
    let (y0, y1) = (y[0].min(y[1]), y[0].max(y[1]));
    let (sw, sh) = (x1 - x0, y1 - y0);
    if sw < 0.5 || sh < 0.5 {
        return 0;
    }
    let alpha = (32 * opacity) >> 8;
    if alpha == 0 {
        return 0;
    }
    let (cx0, cx1) = ((x0 + 0.5) as i32, (x1 + 0.5) as i32);
    let (cy0, cy1) = ((y0 + 0.5) as i32, (y1 + 0.5) as i32);
    let mut drawn = 0;
    for py in cy0.max(0)..cy1.min(h) {
        let v = (((py as f32 + 0.5 - y0) / sh * art.h as f32) as u32).min(art.h - 1);
        for qx in cx0.max(0)..cx1.min(w) {
            let mut u = (((qx as f32 + 0.5 - x0) / sw * art.w as f32) as u32).min(art.w - 1);
            if mirror {
                u = art.w - 1 - u;
            }
            let c = texels[(v * art.w + u) as usize];
            if c == u32::MAX {
                continue;
            }
            let p = &mut px[(py * w + qx) as usize];
            *p = blend565(c, *p, alpha);
            drawn += 1;
        }
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole-number set-up stays inside the frame for lines anywhere around it, and takes
    /// about as many steps as the float one.
    #[test]
    fn whole_number_set_up_matches_the_float_one() {
        let mut seed = 0x2545_f491u32;
        let mut next = move |m: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % m.max(1)
        };
        let colours = vec![spread565(0xffff); 16];
        let cover = vec![32u8; 16];
        let (w, h) = (64i32, 48i32);
        let mut frame = vec![0u16; (w * h) as usize];
        let at = |v: u32| v as f32 / 8.0 - 60.0;
        for _ in 0..20_000 {
            let a = [at(next(1500)), at(next(1300))];
            let b = [at(next(1500)), at(next(1300))];
            let width = next(40) as f32 / 10.0;
            let ink = (colours.as_slice(), cover.as_slice());
            let i = line_with(&mut frame, (w, h), [a, b], width, ink, 200, false);
            let f = line_float(&mut frame, (w, h), [a, b], width, ink, 200, false);
            let thick = ((width + 0.5).clamp(1.0, 4.0)) as u32;
            assert!(
                i.abs_diff(f) <= 2 * thick,
                "{a:?} {b:?} {width}: {i} against {f}"
            );
        }
    }

    /// An 8x2 drop image: columns 0-3 white and opaque in one row, 4-7 grey in both.
    fn image() -> Vec<u8> {
        let mut v = Vec::new();
        for y in 0..2 {
            for x in 0..8 {
                let (c, a) = match (x < 4, y) {
                    (true, 0) => (255, 255),
                    (true, _) => (0, 0),
                    (false, _) => (128, 255),
                };
                v.extend_from_slice(&[c, c, c, a]);
            }
        }
        v
    }

    const PLAIN: [u8; 8] = UNSHADED;

    #[test]
    fn profile_follows_the_columns() {
        let img = image();
        let art = RainArt::new(1, |_| Some((8, 2, img.as_slice())), PLAIN);
        let a = art.arts[0].as_ref().unwrap();
        assert_eq!(a.cover, [16, 16, 16, 16, 32, 32, 32, 32]);
        assert_eq!(a.colour[0], spread565(0xFFFF));
        assert_eq!(a.colour[7], spread565(rgb565(128, 128, 128)));
    }

    #[test]
    fn a_vertical_line_is_drawn_and_clipped() {
        let img = image();
        let art = RainArt::new(1, |_| Some((8, 2, img.as_slice())), PLAIN);
        let mut frame = Frame16::new(16, 16);
        let line = ScreenStreak {
            bitmap: 0,
            transparency: 0,
            depth: 0,
            shape: StreakShape::Line {
                ends: [[4.0, -4.0], [4.0, 10.0]],
                width: 2.0,
            },
        };
        let stats = draw_rain(&mut frame, &[line], &art);
        let px = frame.pixels_mut();
        // Rows 0..=10 drawn, two pixels wide (columns 4 and 5), nothing left of them.
        assert_eq!(stats.pixels, 22);
        assert!((0..=10).all(|y| px[y * 16 + 4] != 0 && px[y * 16 + 5] != 0));
        assert!((0..16).all(|y| px[y * 16 + 3] == 0));
        assert!((11..16).all(|y| px[y * 16 + 4] == 0));
        // Fully opaque grey at the far end.
        assert_eq!(px[10 * 16 + 4], rgb565(128, 128, 128));
    }

    #[test]
    fn thick_lines_stay_inside_the_frame() {
        let img = image();
        let art = RainArt::new(1, |_| Some((8, 2, img.as_slice())), PLAIN);
        let mut frame = Frame16::new(16, 16);
        let line = |ends, width| ScreenStreak {
            bitmap: 0,
            transparency: 0,
            depth: 0,
            shape: StreakShape::Line { ends, width },
        };
        // Along the bottom row, three wide: the thickness would leave the frame.
        let along = line([[0.0, 15.0], [15.0, 15.0]], 3.0);
        assert_eq!(draw_rain(&mut frame, &[along], &art).pixels, 0);
        // Corner to corner and beyond, in every direction: only pixels inside the frame.
        for (a, b) in [
            ([-5.0, -5.0], [20.0, 20.0]),
            ([20.0, -5.0], [-5.0, 20.0]),
            ([15.9, 0.0], [0.0, 15.9]),
        ] {
            let mut frame = Frame16::new(16, 16);
            let r = draw_rain(&mut frame, &[line([a, b], 4.0)], &art);
            assert!(r.pixels > 0 && r.pixels <= 16 * 16);
            assert!(frame.guards_ok());
        }
    }

    #[test]
    fn far_drops_take_the_fog() {
        let img = image();
        let mut art = RainArt::new(1, |_| Some((8, 2, img.as_slice())), PLAIN);
        // A white fog, thick enough that 40 cells away little of the drop's grey is left.
        let fog = Fog::new([65535; 3], 0.0002).unwrap();
        art.set_fog(&fog, 512.0);
        let at = |depth: i32| {
            let mut frame = Frame16::new(16, 16);
            let line = ScreenStreak {
                bitmap: 0,
                transparency: 0,
                depth,
                shape: StreakShape::Line {
                    ends: [[4.0, 0.0], [4.0, 10.0]],
                    width: 2.0,
                },
            };
            draw_rain(&mut frame, &[line], &art);
            frame.pixels_mut()[10 * 16 + 4]
        };
        // Grey (128) near; nearly the fog's white far; the grey band in between.
        let (near, mid, far) = (at(0), at(4 * 512), at(40 * 512));
        let green = |c: u16| (c >> 5) & 63;
        assert_eq!(near, rgb565(128, 128, 128));
        assert!(
            green(near) < green(mid) && green(mid) < green(far),
            "{near:x} {mid:x} {far:x}"
        );
        assert!(green(far) >= 60);
    }

    #[test]
    fn kernel_and_loop_agree() {
        assert_eq!(selftest(2000), 0);
    }

    #[test]
    fn faded_and_offscreen_lines_draw_nothing() {
        let img = image();
        let art = RainArt::new(1, |_| Some((8, 2, img.as_slice())), PLAIN);
        let mut frame = Frame16::new(16, 16);
        let gone = ScreenStreak {
            bitmap: 0,
            transparency: 65535,
            depth: 0,
            shape: StreakShape::Line {
                ends: [[4.0, 0.0], [4.0, 10.0]],
                width: 1.0,
            },
        };
        let off = ScreenStreak {
            transparency: 0,
            shape: StreakShape::Line {
                ends: [[-9.0, 0.0], [-2.0, 10.0]],
                width: 1.0,
            },
            ..gone
        };
        assert_eq!(draw_rain(&mut frame, &[gone, off], &art).pixels, 0);
    }
}
