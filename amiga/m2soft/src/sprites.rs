//! Sprites drawn by the CPU over the landscape: the sprite list the PC client draws
//! (`mandrake-sprites`), placed as its billboard shader places screen-aligned sprites
//! (`billboard.wgsl`, `screen_aligned_vertex`), nearest texel, the transparent texels skipped.
//!
//! Not yet: tints and shading, translucency, media clipping, reflections, velocity and world
//! quads, connectors and facing arrows (those billboards are counted as skipped).

use mandrake_view::billboard::{BillboardInstance, SpritePassOrder};
use mandrake_view::camera::Mat4;

use crate::fast::{Frame16, rgb565};

/// The flag the sprite set puts on billboards whose frame is in the team-colour cache
/// (`mandrake_sprites::decode::TEAM_CACHE_FLAG`; m2view checks they agree).
pub const TEAM_CACHE_FLAG: u32 = 1 << 31;

const FLAG_FLIP_X: u32 = 1;
const FLAG_INTERFACE: u32 = 4;
const FLAG_CENTRED_Y: u32 = 16;
const FLAG_ARROW: u32 = 32;
const FLAG_CONNECTOR: u32 = 256;
const FLAG_REFLECTION: u32 = 4096;
const FLAG_VELOCITY_QUAD: u32 = 1 << 15;
const FLAG_MIRROR_Y: u32 = 1 << 16;
const FLAG_WORLD_QUAD: u32 = 1 << 19;
const NOT_DRAWN: u32 = FLAG_INTERFACE
    | FLAG_ARROW
    | FLAG_CONNECTOR
    | FLAG_REFLECTION
    | FLAG_VELOCITY_QUAD
    | FLAG_WORLD_QUAD;
/// Nearer than this (in clip w) a sprite is not drawn, as in the shader.
const MIN_W: f32 = 34.0 / 512.0;
/// An opaque texel that would read as the transparent key takes this value instead.
const TRANSPARENT: u16 = 0;
const NEAR_BLACK: u16 = 0x0020;

struct Image {
    w: u32,
    h: u32,
    px: Vec<u16>,
}

/// Decoded sprite images in the frame's format, and which image each frame index shows.
#[derive(Default)]
pub struct SpriteStore {
    images: Vec<Image>,
    frames: Vec<u32>,
}

impl SpriteStore {
    /// `images` are RGBA (alpha under 128 is transparent, as DXT1's one bit); `frame_images` gives
    /// each frame index (a billboard's layer) its image.
    pub fn new<'a>(
        images: impl IntoIterator<Item = (u32, u32, &'a [u8])>,
        frame_images: Vec<u32>,
    ) -> Self {
        let images = images
            .into_iter()
            .map(|(w, h, rgba)| Image {
                w,
                h,
                px: rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| match (p[3] >= 128, rgb565(p[0], p[1], p[2])) {
                        (false, _) => TRANSPARENT,
                        (true, TRANSPARENT) => NEAR_BLACK,
                        (true, c) => c,
                    })
                    .collect(),
            })
            .collect();
        Self {
            images,
            frames: frame_images,
        }
    }

    pub fn bytes(&self) -> usize {
        self.images.iter().map(|i| i.px.len() * 2).sum::<usize>() + self.frames.len() * 4
    }

    pub fn image_count(&self) -> usize {
        self.images.len()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteStats {
    pub drawn: u32,
    pub skipped: u32,
    pub culled: u32,
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l > 0.0 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        a
    }
}

fn clip(vp: &Mat4, p: [f32; 3]) -> [f32; 4] {
    let c = &vp.cols;
    let mut out = [0.0; 4];
    for (r, o) in out.iter_mut().enumerate() {
        *o = c[0][r] * p[0] + c[1][r] * p[1] + c[2][r] * p[2] + c[3][r];
    }
    out
}

/// Draw the sprites of a finished list (`finish_sprites_into`): the depth-sorted range, then the
/// overlays, in their order (back to front, as the client draws them).
pub fn draw_sprites(
    frame: &mut Frame16,
    vp: &Mat4,
    billboards: &[BillboardInstance],
    order: &SpritePassOrder,
    store: &SpriteStore,
    team: Option<&SpriteStore>,
) -> SpriteStats {
    let c = &vp.cols;
    let right = normalize([c[0][0], c[1][0], c[2][0]]);
    let fwd = normalize([c[0][3], c[1][3], c[2][3]]);
    let up = cross(right, fwd);
    let mut stats = SpriteStats::default();
    let ranges = [order.sorted.clone(), order.overlay.clone()];
    for i in ranges.into_iter().flatten() {
        let Some(b) = billboards.get(i as usize) else {
            continue;
        };
        if b.flags & NOT_DRAWN != 0 {
            stats.skipped += 1;
            continue;
        }
        let store = if b.flags & TEAM_CACHE_FLAG != 0 {
            match team {
                Some(t) => t,
                None => {
                    stats.skipped += 1;
                    continue;
                }
            }
        } else {
            store
        };
        let Some(image) = store
            .frames
            .get(b.layer() as usize)
            .and_then(|&n| store.images.get(n as usize))
        else {
            stats.skipped += 1;
            continue;
        };
        if draw_one(frame, vp, (right, up), b, image) {
            stats.drawn += 1;
        } else {
            stats.culled += 1;
        }
    }
    stats
}

fn draw_one(
    frame: &mut Frame16,
    vp: &Mat4,
    (right, up): ([f32; 3], [f32; 3]),
    b: &BillboardInstance,
    img: &Image,
) -> bool {
    let flip = b.flags & FLAG_FLIP_X != 0;
    let mirror = b.flags & FLAG_MIRROR_Y != 0;
    let ax = if flip { 1.0 - b.anchor[0] } else { b.anchor[0] };
    let (x0, x1) = (-ax * b.size[0], (1.0 - ax) * b.size[0]);
    let sy = b.size[1];
    let (mut lo, mut hi) = if b.flags & FLAG_CENTRED_Y != 0 {
        (-0.5 * sy, 0.5 * sy)
    } else {
        (-(1.0 - b.anchor[1]) * sy, b.anchor[1] * sy)
    };
    if mirror {
        (lo, hi) = (-hi, -lo);
    }
    if hi <= lo || img.w == 0 || img.h == 0 {
        return false;
    }
    let at = |x: f32, y: f32| {
        let o = b.position;
        [
            o[0] + right[0] * x + up[0] * y,
            o[1] + right[1] * x + up[1] * y,
            o[2] + right[2] * x + up[2] * y,
        ]
    };
    let (a, z) = (clip(vp, at(x0, lo)), clip(vp, at(x1, hi)));
    if a[3] <= MIN_W || z[3] <= MIN_W {
        return false;
    }
    let (w, h) = (frame.width as f32, frame.height as f32);
    let sx = |p: [f32; 4]| (p[0] / p[3] + 1.0) * 0.5 * w;
    let sy_ = |p: [f32; 4]| (1.0 - p[1] / p[3]) * 0.5 * h;
    // The bottom-left corner (x0, lo) and the top-right one (x1, hi).
    let (left, rgt) = (sx(a), sx(z));
    let (bottom, top) = (sy_(a), sy_(z));
    if !(rgt > left && bottom > top) {
        return false;
    }
    let px0 = (left - 0.5).ceil().max(0.0) as i32;
    let px1 = (rgt - 0.5).ceil().min(w) as i32;
    let py0 = (top - 0.5).ceil().max(0.0) as i32;
    let py1 = (bottom - 0.5).ceil().min(h) as i32;
    if px0 >= px1 || py0 >= py1 {
        return true;
    }
    // Texel steps in 16.16, from the first covered pixel's centre.
    let du = ((img.w as f32 / (rgt - left)) * 65536.0) as i64;
    let dv = ((img.h as f32 / (bottom - top)) * 65536.0) as i64;
    let u0 = (((px0 as f32 + 0.5 - left) / (rgt - left)) * img.w as f32 * 65536.0) as i64;
    let v0 = (((py0 as f32 + 0.5 - top) / (bottom - top)) * img.h as f32 * 65536.0) as i64;
    let (iw, ih) = (img.w as i64, img.h as i64);
    let fw = frame.width as usize;
    let pixels = frame.pixels_mut();
    let mut v = v0;
    for py in py0..py1 {
        let row = (v >> 16).clamp(0, ih - 1);
        let row = if mirror { ih - 1 - row } else { row } as usize;
        let src = &img.px[row * img.w as usize..(row + 1) * img.w as usize];
        let dst = &mut pixels[py as usize * fw..(py as usize + 1) * fw];
        let mut u = u0;
        for d in &mut dst[px0 as usize..px1 as usize] {
            let col = (u >> 16).clamp(0, iw - 1);
            let col = if flip { iw - 1 - col } else { col } as usize;
            let t = src[col];
            if t != TRANSPARENT {
                *d = t;
            }
            u += du;
        }
        v += dv;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_view::camera::Camera;

    #[test]
    fn a_sprite_in_front_of_the_camera_is_drawn_upright_with_its_transparent_texels_kept() {
        // A 2x2 image: top row red/transparent, bottom row blue/green.
        let rgba: Vec<u8> = [
            [255, 0, 0, 255],
            [0, 0, 0, 0],
            [0, 0, 255, 255],
            [0, 255, 0, 255],
        ]
        .concat();
        let store = SpriteStore::new([(2, 2, rgba.as_slice())], vec![0]);
        let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        cam.distance = 10.0;
        cam.pitch = 0.0;
        let vp = cam.view_proj_matrix(1.0);
        let mut b = BillboardInstance::new(cam.target, [4.0, 4.0], [0.0; 2], [1.0; 2]);
        b.anchor = [0.5, 0.5];
        let mut frame = Frame16::new(64, 64);
        frame.clear();
        let order = SpritePassOrder {
            sorted: 0..1,
            ..Default::default()
        };
        let stats = draw_sprites(&mut frame, &vp, &[b], &order, &store, None);
        assert_eq!(stats.drawn, 1);
        let p = frame.pixels();
        let at = |x: usize, y: usize| p[y * 64 + x];
        let (red, blue, green) = (rgb565(255, 0, 0), rgb565(0, 0, 255), rgb565(0, 255, 0));
        let drawn: Vec<u16> = p.iter().copied().filter(|&c| c != 0).collect();
        assert!(drawn.contains(&red) && drawn.contains(&blue) && drawn.contains(&green));
        // Red above blue (row 0 at the top), and the transparent texel left as it was.
        let (mut red_y, mut blue_y) = (None, None);
        for y in 0..64 {
            for x in 0..64 {
                if at(x, y) == red && red_y.is_none() {
                    red_y = Some(y);
                }
                if at(x, y) == blue && blue_y.is_none() {
                    blue_y = Some(y);
                }
            }
        }
        assert!(red_y < blue_y, "{red_y:?} {blue_y:?}");
    }
}
