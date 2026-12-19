//! The game's own arrow (sequence 3 of the interface collection, as The Fallen Lords' shell uses)
//! as SAGA's 32x32 pointer sprite.

use std::path::Path;

use mandrake_common::FourCC;
use mandrake_tag::Rect;
use mandrake_tag::font::Bitmap32;
use mandrake_tag::interface::{InterfaceDefinition, STANDARD_INTERFACE_DEFINITION};
use mandrake_view::interface_bitmap::{self, InterfaceArt};

const ARROW_SEQUENCE: i32 = 3;
const SIZE: usize = 32;

/// The sprite as SAGA takes it.
pub struct PointerImage {
    /// Two pixels a long, two bytes each: colour index (0 transparent), then $FF opaque or $00
    /// half see-through.
    pub image: [u32; SIZE * SIZE / 2],
    /// Palette entries from 1, as 0x00RRGGBB.
    pub palette: Vec<u32>,
    /// The opaque pixels of the top-left 16x16, bit 15 leftmost: the outline the system gets.
    pub mask: [u16; 16],
    /// The hot spot in the image.
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    pub hot: (i32, i32),
}

/// The arrow from the game's interface tags in `data`.
pub fn load(data: &Path) -> Option<PointerImage> {
    let files = mandrake_tag::engine_interface_tag_files(data, &[]);
    let tags = mandrake_tag::TagLookup::open(&files);
    let inte = InterfaceDefinition::from_bytes(
        &tags.get(FourCC(*b"inte"), STANDARD_INTERFACE_DEFINITION)?,
    )
    .ok()?;
    let art = InterfaceArt::from_bytes(tags.get(FourCC(*b".256"), inte.collection?)?)?;
    let (bitmap, instance) = art.bitmap(ARROW_SEQUENCE, 0, 0)?;
    let (w, h) = (bitmap.width, bitmap.height);
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut canvas = Bitmap32::new(w, h, 0);
    interface_bitmap::copy_bitmap(
        &mut canvas,
        bitmap,
        art.palette(),
        0,
        0,
        Rect::new(0, 0, h, w),
        0,
    );
    let hot = (i32::from(instance.origin.0), i32::from(instance.origin.1));
    Some(from_argb(w as usize, h as usize, &canvas.pixels, hot))
}

/// The sprite of an ARGB image `w` x `h` (cut to 32x32): alpha under a quarter is transparent,
/// over three quarters opaque, the rest half see-through.
pub fn from_argb(w: usize, h: usize, pixels: &[u32], hot: (i32, i32)) -> PointerImage {
    let mut p = PointerImage {
        image: [0; SIZE * SIZE / 2],
        palette: Vec::new(),
        mask: [0; 16],
        hot,
    };
    let mut pairs = [0u16; SIZE * SIZE];
    for y in 0..h.min(SIZE) {
        for x in 0..w.min(SIZE) {
            let px = pixels[y * w + x];
            let a = px >> 24;
            if a < 0x40 {
                continue;
            }
            let rgb = px & 0xFF_FFFF;
            let index = match p.palette.iter().position(|&c| c == rgb) {
                Some(i) => i + 1,
                None if p.palette.len() < 255 => {
                    p.palette.push(rgb);
                    p.palette.len()
                }
                None => nearest(&p.palette, rgb) + 1,
            };
            let opaque = a >= 0xC0;
            pairs[y * SIZE + x] = (index as u16) << 8 | if opaque { 0xFF } else { 0 };
            if opaque && x < 16 && y < 16 {
                p.mask[y] |= 0x8000 >> x;
            }
        }
    }
    for (l, two) in p.image.iter_mut().zip(pairs.as_chunks::<2>().0) {
        *l = u32::from(two[0]) << 16 | u32::from(two[1]);
    }
    p
}

fn nearest(palette: &[u32], rgb: u32) -> usize {
    let d = |c: u32| {
        (0..3)
            .map(|s| {
                let (a, b) = ((c >> (8 * s)) & 0xFF, (rgb >> (8 * s)) & 0xFF);
                (a as i32 - b as i32).pow(2)
            })
            .sum::<i32>()
    };
    (0..palette.len())
        .min_by_key(|&i| d(palette[i]))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_become_indices_with_their_opacity_and_the_outline_follows_the_opaque_ones() {
        // 3 x 2: red, half-alpha green, transparent / red, blue, red.
        let (red, green, blue) = (0xFFFF_0000, 0x8000_FF00, 0xFF00_00FF);
        let p = from_argb(3, 2, &[red, green, 0, red, blue, red], (1, 1));
        assert_eq!(p.palette, [0xFF_0000, 0x00_FF00, 0x00_00FF]);
        // Row 0: (1, $FF) (2, $00) | (0, 0) and nothing.
        assert_eq!(p.image[0], 0x01FF_0200);
        assert_eq!(p.image[1], 0);
        // Row 1 starts at long 16: (1, $FF) (3, $FF) | (1, $FF).
        assert_eq!(p.image[16], 0x01FF_03FF);
        assert_eq!(p.image[17], 0x01FF_0000);
        assert_eq!(p.mask[0], 0x8000);
        assert_eq!(p.mask[1], 0xE000);
        assert_eq!(p.hot, (1, 1));
    }
}
