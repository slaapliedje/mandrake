//! The map's tint on sprites, rain and models (the night darkening): the PC's tinting shader
//! (`billboard.wgsl`: `c*k + a*pqr + lum(c)*xyz`, lum = 0.4r + 0.6g + 0.2b) as one multiply per
//! channel, which Maggie does for nothing through its colour register (`LIGHT_RGBA`). Exact for
//! grey texels; a coloured texel keeps more of its own colour than on the PC.

use mandrake_view::billboard::{BILLBOARD_FLAG_SHADE, BillboardInstance};

/// No tint: Maggie's colour register at white.
pub const WHITE: u32 = 0x00ff_ffff;

/// The multiply for a tint's factors, as Maggie's `0x00RRGGBB`.
pub fn rgb(kpqr: [f32; 4], xyz: [f32; 4]) -> u32 {
    let lum = 0.4 + 0.6 + 0.2;
    let ch = |k: usize| {
        let m = kpqr[0] + kpqr[1 + k] + lum * xyz[k];
        (m.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
    };
    (ch(0) << 16) | (ch(1) << 8) | ch(2)
}

/// The multiply for a packed tint (`mandrake_view::media::tint_factors`' input).
pub fn of_tint(tint: [u8; 8]) -> u32 {
    let (kpqr, xyz) = mandrake_view::media::tint_factors(tint);
    rgb(kpqr, xyz)
}

/// A billboard's multiply: white unless the sprite set shaded it.
pub fn of_billboard(b: &BillboardInstance) -> u32 {
    if b.flags & BILLBOARD_FLAG_SHADE == 0 {
        WHITE
    } else {
        rgb(b.shade_kpqr, b.shade_xyz)
    }
}

/// An RGB565 colour times a multiply (each channel times m / 256, rounded down).
#[inline(always)]
pub fn mul565(c: u16, m: u32) -> u16 {
    if m == WHITE {
        return c;
    }
    let (r, g, b) = (
        u32::from(c >> 11),
        u32::from((c >> 5) & 63),
        u32::from(c & 31),
    );
    let (mr, mg, mb) = ((m >> 16) & 0xff, (m >> 8) & 0xff, m & 0xff);
    (((r * mr) >> 8) << 11 | ((g * mg) >> 8) << 5 | ((b * mb) >> 8)) as u16
}

/// An RGB colour times a multiply.
pub fn mul_rgb(c: [u8; 3], m: u32) -> [u8; 3] {
    let f = [(m >> 16) & 0xff, (m >> 8) & 0xff, m & 0xff];
    [0, 1, 2].map(|k| ((u32::from(c[k]) * f[k] + 127) / 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dark_blue_tint_darkens_and_tints_grey() {
        // slot 0: k = 1 - p, xyz = p * colour.
        let tint = mandrake_view::media::slot0_tint(192, [0x2000, 0x3000, 0x8000]);
        let m = of_tint(tint);
        let (r, g, b) = ((m >> 16) & 0xff, (m >> 8) & 0xff, m & 0xff);
        assert!(r < 255 && g < 255 && b < 255, "{m:06x}");
        assert!(b > g && g > r, "{m:06x}");
        assert_eq!(of_tint(mandrake_view::media::SLOT0_IDENTITY), WHITE);
        assert_eq!(mul565(0xffff, WHITE), 0xffff);
        assert_eq!(mul565(0xffff, 0x0080_80ff) >> 11, 15);
    }
}
