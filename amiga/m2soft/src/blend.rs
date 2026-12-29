//! See-through sprites (smoke) drawn by the CPU, for comparing ways to fake blending on the V4,
//! where Maggie cannot blend: a real blend, an ordered dither ("screen door") and the hard cut
//! the sprite pages use (alpha at least a half drawn, the rest not).

use crate::fast::{Frame16, rgb565};
use crate::sprites::spread565;

/// An image with soft alpha: premultiplied colour and alpha in 32nds, and the straight colour
/// for the methods that write whole pixels.
pub struct SoftImage {
    pub w: u32,
    pub h: u32,
    premul: Vec<u32>,
    alpha: Vec<u8>,
    straight: Vec<u16>,
}

impl SoftImage {
    /// From premultiplied RGBA (the sprite set's texels).
    pub fn from_premul_rgba(w: u32, h: u32, rgba: &[u8]) -> Self {
        let mut premul = Vec::with_capacity((w * h) as usize);
        let mut alpha = Vec::with_capacity((w * h) as usize);
        let mut straight = Vec::with_capacity((w * h) as usize);
        for p in rgba.as_chunks::<4>().0 {
            let a = u32::from(p[3]);
            premul.push(spread565(rgb565(p[0], p[1], p[2])));
            alpha.push(((a * 32 + 127) / 255) as u8);
            let un = |c: u8| {
                (u32::from(c) * 255)
                    .checked_div(a)
                    .map_or(0, |v| v.min(255) as u8)
            };
            straight.push(rgb565(un(p[0]), un(p[1]), un(p[2])));
        }
        Self {
            w,
            h,
            premul,
            alpha,
            straight,
        }
    }
}

/// The sprite images with soft alpha (smoke, snow: at least half their visible texels partly
/// see-through), which the sprite pages' one-bit alpha would cut away: drawn blended by the CPU.
#[derive(Default)]
pub struct SoftSprites {
    images: Vec<Option<SoftImage>>,
    frames: Vec<u32>,
}

impl SoftSprites {
    /// `images` are premultiplied RGBA, or no texels for one known to have no soft alpha;
    /// `frame_images` gives each frame index its image.
    pub fn new<B: AsRef<[u8]>>(
        images: impl IntoIterator<Item = (u32, u32, B)>,
        frame_images: Vec<u32>,
    ) -> Self {
        let images = images
            .into_iter()
            .map(|(w, h, rgba)| {
                let rgba = rgba.as_ref();
                let px = rgba.as_chunks::<4>().0;
                let seen = px.iter().filter(|p| p[3] > 0).count();
                let soft = px.iter().filter(|p| p[3] > 0 && p[3] < 240).count();
                (seen > 0 && soft * 2 >= seen).then(|| SoftImage::from_premul_rgba(w, h, rgba))
            })
            .collect();
        Self {
            images,
            frames: frame_images,
        }
    }

    /// The soft image of a billboard's layer, if it has one.
    pub fn get(&self, layer: u32) -> Option<&SoftImage> {
        let n = *self.frames.get(layer as usize)?;
        self.images.get(n as usize)?.as_ref()
    }

    pub fn count(&self) -> usize {
        self.images.iter().flatten().count()
    }

    pub fn bytes(&self) -> usize {
        self.images
            .iter()
            .flatten()
            .map(|i| i.premul.len() * 7)
            .sum()
    }
}

/// How a see-through image is put on the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Alpha at least a half drawn whole, the rest left out (what the sprite pages do).
    Cut,
    /// A blend in 32nds of alpha.
    Blend,
    /// A 4x4 ordered dither of the alpha, fixed to the screen.
    Dither4,
    /// A 2x2 checkerboard: none, a half or all.
    Checker,
}

static BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Draws `img` scaled by `scale` with its top left at (x, y), its alpha times `opacity` (in
/// 32nds), nearest texel. Returns the pixels visited.
pub fn draw(
    frame: &mut Frame16,
    img: &SoftImage,
    (x, y): (i32, i32),
    scale: f32,
    opacity: u32,
    method: Method,
) -> u32 {
    let (fw, fh) = (frame.width as i32, frame.height as i32);
    let (dw, dh) = ((img.w as f32 * scale) as i32, (img.h as f32 * scale) as i32);
    let step = ((1 << 16) as f32 / scale) as i32;
    let (x0, x1) = (x.max(0), (x + dw).min(fw));
    let (y0, y1) = (y.max(0), (y + dh).min(fh));
    if x0 >= x1 || y0 >= y1 {
        return 0;
    }
    let fwu = fw as usize;
    let pixels = frame.pixels_mut();
    let iw = img.w as usize;
    let mix = Mix::new(opacity, opacity);
    for py in y0..y1 {
        let v = (((py - y) * step) >> 16).min(img.h as i32 - 1) as usize;
        let row = &mut pixels[py as usize * fwu..(py as usize + 1) * fwu];
        let src = v * iw;
        let mut u = (x0 - x) * step;
        match method {
            Method::Blend => blend_row(
                &mut row[x0 as usize..x1 as usize],
                img,
                src,
                (u, step),
                &mix,
            ),
            Method::Cut => {
                for d in &mut row[x0 as usize..x1 as usize] {
                    let k = src + (u >> 16) as usize;
                    u += step;
                    if (u32::from(img.alpha[k]) * opacity) >> 5 >= 16 {
                        *d = img.straight[k];
                    }
                }
            }
            Method::Dither4 | Method::Checker => {
                let by = (py & 3) as usize;
                for (px, d) in (x0..x1).zip(&mut row[x0 as usize..x1 as usize]) {
                    let k = src + (u >> 16) as usize;
                    u += step;
                    let a = (u32::from(img.alpha[k]) * opacity) >> 5;
                    let on = if method == Method::Dither4 {
                        // 17 levels: a in 32nds against thresholds 1..31 in steps of 2.
                        a > u32::from(BAYER4[by][(px & 3) as usize]) * 2
                    } else {
                        a >= 24 || (a >= 8 && (px ^ py) & 1 == 0)
                    };
                    if on {
                        *d = img.straight[k];
                    }
                }
            }
        }
    }
    ((x1 - x0) * (y1 - y0)) as u32
}

/// How one sprite is blended: its texels' alpha times its opacity (a table over the 33 alpha
/// levels, made once a sprite), and its colour times `colour` (32nds).
pub(crate) struct Mix {
    alpha: [u8; 34],
    colour: u32,
}

impl Mix {
    /// `opacity` and `colour` in 32nds.
    pub(crate) fn new(opacity: u32, colour: u32) -> Self {
        let mut alpha = [0u8; 34];
        for (k, a) in alpha.iter_mut().enumerate().take(33) {
            *a = ((k as u32 * opacity) >> 5) as u8;
        }
        Self { alpha, colour }
    }
}

/// Blends one row: `dst` gets texels of the image row starting at texel `row`, from `u` in steps
/// of `step` (16.16; may be negative, for a mirrored sprite), as `mix` says.
pub(crate) fn blend_row(
    dst: &mut [u16],
    img: &SoftImage,
    row: usize,
    (u, step): (i32, i32),
    mix: &Mix,
) {
    if dst.is_empty() {
        return;
    }
    #[cfg(target_arch = "m68k")]
    {
        let args = BlendRow {
            dst: dst.as_mut_ptr(),
            count: dst.len() as u32,
            premul: img.premul[row..].as_ptr(),
            alpha: img.alpha[row..].as_ptr(),
            u,
            step,
            table: mix.alpha.as_ptr(),
            colour: mix.colour,
        };
        // SAFETY: dst has count pixels; the caller keeps u inside the image row.
        unsafe { m2soft_blend_row(&args) };
    }
    #[cfg(not(target_arch = "m68k"))]
    {
        let mut u = u;
        for d in dst {
            let k = row + (u >> 16) as usize;
            u = u.wrapping_add(step);
            let a = u32::from(mix.alpha[usize::from(img.alpha[k])]);
            if a == 0 {
                continue;
            }
            let dd = spread565(*d);
            let m = ((img.premul[k].wrapping_mul(mix.colour))
                .wrapping_add(dd.wrapping_mul(32 - a))
                >> 5)
                & 0x07E0_F81F;
            *d = (m | m >> 16) as u16;
        }
    }
}

#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
#[repr(C)]
struct BlendRow {
    dst: *mut u16,      // 0
    count: u32,         // 4
    premul: *const u32, // 8: spread
    alpha: *const u8,   // 12: 32nds
    u: i32,             // 16: 16.16 texels (the whole part under 32768)
    step: i32,          // 20
    table: *const u8,   // 24: `Mix::alpha`
    colour: u32,        // 28: 32nds
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_blend_row(args: *const BlendRow);
}

// The blend loop of `draw` in registers: d0 u, d1 step, d2 colour, d3 pixels left, d4 the
// texel's index (u's whole part, a word after a swap, computed a pixel ahead: an index made by
// the ALU and used at once costs a 3-cycle bubble), a1 the frame, a2 colours, a3 alphas, a4 the
// alpha table. The colour is read even for a texel with no alpha (it is in the image).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_blend_row",
    "m2soft_blend_row:",
    "    move.l 4(%sp),%a0",
    "    movem.l %d2-%d7/%a2-%a4,-(%sp)",
    "    move.l (%a0),%a1",
    "    move.l 4(%a0),%d3",
    "    move.l 8(%a0),%a2",
    "    move.l 12(%a0),%a3",
    "    move.l 16(%a0),%d0",
    "    move.l 20(%a0),%d1",
    "    move.l 24(%a0),%a4",
    "    move.l 28(%a0),%d2",
    "    move.l %d0,%d4",
    "    swap %d4",
    "    add.l %d1,%d0",
    "1:  moveq #0,%d5",
    "    move.b 0(%a3,%d4.w),%d5",
    "    move.l 0(%a2,%d4.w*4),%d6",
    "    move.l %d0,%d4",
    "    swap %d4",
    "    add.l %d1,%d0",
    "    move.b 0(%a4,%d5.w),%d5",
    "    beq.s 4f",
    "    mulu.l %d2,%d6",
    "    move.w (%a1),%d7",
    "    swap %d7",
    "    move.w (%a1),%d7",
    "    and.l #0x07E0F81F,%d7",
    "    sub.l #32,%d5",
    "    neg.l %d5",
    "    mulu.l %d5,%d7",
    "    add.l %d6,%d7",
    "    lsr.l #5,%d7",
    "    and.l #0x07E0F81F,%d7",
    "    move.l %d7,%d5",
    "    swap %d5",
    "    or.w %d5,%d7",
    "    move.w %d7,(%a1)",
    "4:  addq.l #2,%a1",
    "    subq.l #1,%d3",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a4",
    "    rts",
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mostly_see_through_images_are_soft() {
        let hard = [
            [255, 0, 0, 255],
            [0, 0, 0, 0],
            [255, 0, 0, 255],
            [128, 0, 0, 128],
        ]
        .concat();
        let soft = [
            [64, 64, 64, 64],
            [0, 0, 0, 0],
            [32, 32, 32, 32],
            [255, 255, 255, 255],
        ]
        .concat();
        let set = SoftSprites::new([(2, 2, &hard[..]), (2, 2, &soft[..])], vec![1, 0]);
        assert!(set.get(0).is_some(), "layer 0 shows the soft image");
        assert!(set.get(1).is_none(), "layer 1 shows the hard one");
        assert!(set.get(2).is_none());
        assert_eq!(set.count(), 1);
    }

    #[test]
    fn a_half_white_over_black_blends_to_half() {
        let img = SoftImage::from_premul_rgba(1, 1, &[128, 128, 128, 128]);
        for (m, want) in [
            (Method::Blend, Some(15)),
            (Method::Cut, Some(31)),
            (Method::Checker, None),
        ] {
            let mut f = Frame16::new(2, 2);
            draw(&mut f, &img, (0, 0), 2.0, 32, m);
            let r: Vec<u16> = f.pixels().iter().map(|p| p >> 11).collect();
            match want {
                Some(w) => assert!(r.iter().all(|&x| x.abs_diff(w) <= 1), "{m:?} {r:?}"),
                // Half on, half off.
                None => assert_eq!(r.iter().filter(|&&x| x > 0).count(), 2, "{r:?}"),
            }
        }
    }
}
