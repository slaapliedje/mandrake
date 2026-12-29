//! Sprites drawn over the landscape: the sprite list the PC client draws (`mandrake-sprites`),
//! placed as its billboard shader places screen-aligned sprites (`billboard.wgsl`,
//! `screen_aligned_vertex`), nearest texel, the transparent texels skipped. Two ways to draw them:
//! - [`SpriteStore`]: the CPU copies texels from RGB565 images;
//! - [`SpritePages`]: Maggie draws one span a sprite row from DXT1 pages (1024x1024, the images
//!   packed on 4-texel block boundaries, transparent texels in DXT1's three-colour mode). Off the
//!   68k a software stand-in decodes the pages, so the PC shows what the V4 will.
//!
//! The map's tint (night) is a colour multiply ([`crate::shade`]); soft images (smoke) are blended
//! by the CPU ([`crate::blend`]). Not yet: other shading, translucency of hard images, connectors and
//! facing arrows (those billboards are counted as skipped).
//!
//! Water, done the V4's way rather than the PC's: a unit wading is cut at the surface and its
//! faint see-through copy below it is left out; reflections are drawn first, under every other
//! sprite, every other screen row (half the spans, and the gaps read as water), each row shifted
//! by a small ripple, and stopped where the water plane under them turns to dry land.

use mandrake_view::billboard::{BillboardInstance, SpritePassOrder};
use mandrake_view::camera::Mat4;

use crate::fast::{Frame16, rgb565};
use crate::models::DepthBand;

/// The flag the sprite set puts on billboards whose frame is in the team-colour cache
/// (`mandrake_sprites::decode::TEAM_CACHE_FLAG`; m2view checks they agree).
pub const TEAM_CACHE_FLAG: u32 = 1 << 31;

const FLAG_FLIP_X: u32 = 1;
const FLAG_INTERFACE: u32 = 4;
const FLAG_CENTRED_Y: u32 = 16;
const FLAG_ARROW: u32 = 32;
const FLAG_CONNECTOR: u32 = 256;
const FLAG_MEDIA_CLIP: u32 = 1 << 11;
const FLAG_REFLECTION: u32 = 4096;
const FLAG_SUBMERGED: u32 = 1 << 14;
const FLAG_VELOCITY_QUAD: u32 = 1 << 15;
const FLAG_MIRROR_Y: u32 = 1 << 16;
const FLAG_WORLD_QUAD: u32 = 1 << 19;
const NOT_DRAWN: u32 = FLAG_INTERFACE | FLAG_ARROW | FLAG_REFLECTION;
/// Drawn as a quad of four world corners, not a screen rectangle.
const QUAD_FLAGS: u32 = FLAG_CONNECTOR | FLAG_VELOCITY_QUAD | FLAG_WORLD_QUAD;
/// Nearer than this (in clip w) a sprite is not drawn, as in the shader.
pub(crate) const MIN_W: f32 = 34.0 / 512.0;
/// An opaque texel that would read as the transparent key takes this value instead.
pub(crate) const TRANSPARENT: u16 = 0;
const NEAR_BLACK: u16 = 0x0020;

fn texel565(p: &[u8; 4]) -> u16 {
    match (p[3] >= 128, rgb565(p[0], p[1], p[2])) {
        (false, _) => TRANSPARENT,
        (true, TRANSPARENT) => NEAR_BLACK,
        (true, c) => c,
    }
}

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
    pub fn new<B: AsRef<[u8]>>(
        images: impl IntoIterator<Item = (u32, u32, B)>,
        frame_images: Vec<u32>,
    ) -> Self {
        let images = images
            .into_iter()
            .map(|(w, h, rgba)| Image {
                w,
                h,
                px: rgba
                    .as_ref()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(texel565)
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

pub const PAGE: u32 = 1024;
pub(crate) const PAGE_LOG2: u16 = 10;

/// Where an image lies: its texture (`page`), its corner there and the texture's size (log2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) page: u16,
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) w: u16,
    pub(crate) h: u16,
    pub(crate) log2: u16,
}

const UNPLACED: Place = Place {
    page: u16::MAX,
    x: 0,
    y: 0,
    w: 0,
    h: 0,
    log2: 0,
};

/// How the images are laid out in Maggie textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Packed into 1024x1024 pages.
    Pages,
    /// One texture an image, the smallest square that holds it (32 at least): Maggie's texture
    /// cache then holds a small image whole, where a page's rows are 2 KB apart.
    Own,
    /// As `Own` without a transparent edge, so a power-of-two image fills its texture: for the
    /// models, whose texture coordinates never leave the image.
    Exact,
    /// Images up to 64x64 in textures of their own, bigger ones packed into pages (a square of
    /// their own wastes most memory on them).
    Mixed,
}

/// A 16.16 texel coordinate or step as Maggie's 8:24 fraction of a texture `1 << log2` wide.
#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
#[inline]
pub(crate) fn mag(c: i32, log2: u16) -> u32 {
    if log2 >= 8 {
        (c >> (log2 - 8)) as u32
    } else {
        (c << (8 - log2)) as u32
    }
}

/// Each image whose cell fits `max` in a texture of its own, the smallest power-of-two square
/// (32..max) holding it, with a transparent `edge` if asked; the rest are left unplaced.
fn own_textures(sizes: &[(u32, u32)], max: u32, edge: bool) -> (Vec<Place>, usize) {
    let mut n = 0u16;
    let places = sizes
        .iter()
        .map(|&(w, h)| {
            let side = if edge { cell(w).max(cell(h)) } else { w.max(h) };
            if w == 0 || h == 0 || side > max {
                return UNPLACED;
            }
            let log2 = side.next_power_of_two().max(32).trailing_zeros() as u16;
            n += 1;
            Place {
                page: n - 1,
                x: 0,
                y: 0,
                w: w as u16,
                h: h as u16,
                log2,
            }
        })
        .collect();
    (places, usize::from(n))
}

/// Sprite images as Maggie textures.
pub struct SpritePages {
    store: Vec<u8>,
    base: usize,
    pages: usize,
    /// Each texture's byte offset from `base`, and its size (log2).
    texs: Vec<(usize, u16)>,
    places: Vec<Place>,
    frames: Vec<u32>,
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    sink: *mut u32,
    #[cfg(not(target_arch = "m68k"))]
    decoded: Vec<Vec<u16>>,
    /// Whether the pages came from the cache file.
    pub from_cache: bool,
}

/// An image's cell in the pages: at least one transparent texel after it, rounded up to whole
/// DXT1 blocks, so no block mixes two images and a step past the edge reads transparency.
fn cell(n: u32) -> u32 {
    (n + 1).div_ceil(4) * 4
}

/// Shelf packing, tallest first (ties in image order: the same layout every run).
fn pack(sizes: &[(u32, u32)]) -> (Vec<Place>, usize) {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(cell(sizes[i].1)), i));
    let mut places = vec![UNPLACED; sizes.len()];
    let (mut page, mut x, mut y, mut shelf) = (0u32, 0u32, 0u32, 0u32);
    let mut used = false;
    for i in order {
        let (w, h) = sizes[i];
        let (cw, ch) = (cell(w), cell(h));
        if w == 0 || h == 0 || cw > PAGE || ch > PAGE {
            continue;
        }
        if x + cw > PAGE {
            (x, y, shelf) = (0, y + shelf, 0);
        }
        if y + ch > PAGE {
            (page, x, y, shelf) = (page + 1, 0, 0, 0);
        }
        places[i] = Place {
            page: page as u16,
            x: x as u16,
            y: y as u16,
            w: w as u16,
            h: h as u16,
            log2: PAGE_LOG2,
        };
        used = true;
        x += cw;
        shelf = shelf.max(ch);
    }
    (places, if used { page as usize + 1 } else { 0 })
}

fn from565(c: u16) -> [u8; 3] {
    let (r, g, b) = ((c >> 11) as u8, (c >> 5 & 63) as u8, (c & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// The four entries of a DXT1 block: four colours when c0 > c1, else three and transparency.
#[cfg(any(test, not(target_arch = "m68k")))]
fn dxt1_palette(c0: u16, c1: u16) -> ([[u8; 3]; 4], bool) {
    let (a, b) = (from565(c0), from565(c1));
    let mix = |wa: u16, wb: u16, d: u16| -> [u8; 3] {
        core::array::from_fn(|k| ((u16::from(a[k]) * wa + u16::from(b[k]) * wb) / d) as u8)
    };
    if c0 > c1 {
        ([a, b, mix(2, 1, 3), mix(1, 2, 3)], false)
    } else {
        ([a, b, mix(1, 1, 2), [0; 3]], true)
    }
}

/// One 4x4 block. Texels are 0x01RRGGBB when opaque, 0 when transparent.
// Plain loops over words, as `maggie::encode_block`: rustc's GCC backend turns iterator chains
// here into thousands of cycles a block, and a map has a million blocks.
fn encode_block(px: &[u32; 16]) -> [u8; 8] {
    // The opaque texels' colours, in order.
    let mut c = [[0i32; 3]; 16];
    let (mut lo, mut hi) = ([255i32; 3], [0i32; 3]);
    let (mut n, mut holes) = (0usize, 0u32);
    let mut i = 0;
    while i < 16 {
        let p = px[i];
        if p & 0x0100_0000 != 0 {
            let q = [
                (p >> 16 & 255) as i32,
                (p >> 8 & 255) as i32,
                (p & 255) as i32,
            ];
            let mut k = 0;
            while k < 3 {
                if q[k] < lo[k] {
                    lo[k] = q[k];
                }
                if q[k] > hi[k] {
                    hi[k] = q[k];
                }
                k += 1;
            }
            c[n & 15] = q;
            n += 1;
        } else {
            holes |= 3 << (2 * i);
        }
        i += 1;
    }
    let block = |c0: u16, c1: u16, bits: u32| {
        let (a, b, c) = (c0.to_le_bytes(), c1.to_le_bytes(), bits.to_le_bytes());
        [a[0], a[1], b[0], b[1], c[0], c[1], c[2], c[3]]
    };
    if n == 0 {
        return block(0, 0, u32::MAX);
    }
    // End points: real colours of the block, far apart: the texel lowest along the colours'
    // spread (the bounding box's diagonal), then the texel furthest from it, then the texel
    // furthest from that (ties along the diagonal cannot merge two colours).
    let axis = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let (mut start, mut least) = (c[0], i32::MAX);
    let mut i = 0;
    while i < n {
        let q = &c[i & 15];
        let along = q[0] * axis[0] + q[1] * axis[1] + q[2] * axis[2];
        if along < least {
            (start, least) = (*q, along);
        }
        i += 1;
    }
    let dist = |a: &[i32; 3], b: &[i32; 3]| {
        let (r, g, b) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
        r * r + g * g + b * b
    };
    // The last of the furthest.
    let furthest = |from: [i32; 3]| {
        let (mut far, mut most) = (from, 0);
        let mut i = 0;
        while i < n {
            let d = dist(&c[i & 15], &from);
            if d >= most {
                (far, most) = (c[i & 15], d);
            }
            i += 1;
        }
        far
    };
    let e_hi = furthest(start);
    let e_lo = furthest(e_hi);
    let to565 = |c: [i32; 3]| rgb565(c[0] as u8, c[1] as u8, c[2] as u8);
    let (h, l) = (to565(e_hi), to565(e_lo));
    let (c0, c1) = if holes != 0 {
        (h.min(l), h.max(l))
    } else {
        (h.max(l), h.min(l))
    };
    if c0 == c1 {
        return block(c0, c1, holes);
    }
    // `dxt1_palette`, in words.
    let (a, b, three) = (from565(c0), from565(c1), c0 <= c1);
    let mut pal = [[0i32; 3]; 4];
    let mut k = 0;
    while k < 3 {
        let (a, b) = (i32::from(a[k]), i32::from(b[k]));
        pal[0][k] = a;
        pal[1][k] = b;
        if three {
            pal[2][k] = (a + b) / 2;
        } else {
            pal[2][k] = (2 * a + b) / 3;
            pal[3][k] = (a + 2 * b) / 3;
        }
        k += 1;
    }
    let mut bits = holes;
    let (mut i, mut next) = (0, 0);
    while i < 16 {
        if holes >> (2 * i) & 1 == 0 {
            let q = &c[next & 15];
            next += 1;
            // The first of the nearest.
            let (mut best, mut least) = (0, dist(&pal[0], q));
            let d = dist(&pal[1], q);
            if d < least {
                (best, least) = (1, d);
            }
            let d = dist(&pal[2], q);
            if d < least {
                (best, least) = (2, d);
            }
            if !three && dist(&pal[3], q) < least {
                best = 3;
            }
            bits |= best << (2 * i);
        }
        i += 1;
    }
    block(c0, c1, bits)
}

/// The blocks of a `w` x `h` RGBA image, by rows, its last ones filled up with transparency.
fn encode_image((w, h): (u32, u32), rgba: &[u8], out: &mut Vec<u8>) {
    let (w, blocks) = (w as usize, w.div_ceil(4) as usize);
    let mut rows = vec![0u32; blocks * 16];
    let texels = rgba.as_chunks::<4>().0;
    for by in 0..h.div_ceil(4) as usize {
        rows.fill(0);
        for (row, px) in rows
            .chunks_exact_mut(blocks * 4)
            .zip(texels[by * 4 * w..].chunks_exact(w))
        {
            for (d, p) in row.iter_mut().zip(px) {
                if p[3] >= 128 {
                    let [r, g, b, _] = p.map(u32::from);
                    *d = 0x0100_0000 | r << 16 | g << 8 | b;
                }
            }
        }
        for bx in 0..blocks {
            let mut px = [0u32; 16];
            for (r, px) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let at = (r * blocks + bx) * 4;
                px.copy_from_slice(&rows[at..at + 4]);
            }
            out.extend_from_slice(&encode_block(&px));
        }
    }
}

/// `encode_image`'s length in bytes.
fn encoded_len((w, h): (u32, u32)) -> usize {
    (w.div_ceil(4) * h.div_ceil(4)) as usize * 8
}

#[cfg(not(target_arch = "m68k"))]
fn decode_texture(page: &[u8], log2: u16) -> Vec<u16> {
    let side = 1usize << log2;
    let blocks = side / 4;
    let mut out = vec![TRANSPARENT; side * side];
    for (n, blk) in page.as_chunks::<8>().0.iter().enumerate() {
        let c0 = u16::from_le_bytes([blk[0], blk[1]]);
        let c1 = u16::from_le_bytes([blk[2], blk[3]]);
        let bits = u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]);
        let (pal, three) = dxt1_palette(c0, c1);
        let (bx, by) = (n % blocks, n / blocks);
        for i in 0..16 {
            let k = (bits >> (2 * i) & 3) as usize;
            if three && k == 3 {
                continue;
            }
            let c = pal[k];
            out[(by * 4 + i / 4) * side + bx * 4 + i % 4] = texel565(&[c[0], c[1], c[2], 255]);
        }
    }
    out
}

/// A cache file's key: two 32-bit lanes (32-bit arithmetic: the 68k has no fast 64-bit multiply).
/// The same on every machine, so that a PC can make the V4's files.
pub struct Key(u32, u32);

impl Default for Key {
    fn default() -> Self {
        const ENCODER_VERSION: u32 = 1;
        Self(0x811c_9dc5 ^ ENCODER_VERSION, 0x2545_f491)
    }
}

impl Key {
    pub fn mix(&mut self, w: u32) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x9e37_79b9);
        self.1 = (self.1 ^ w).wrapping_mul(0x0100_0193);
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.mix(bytes.len() as u32);
        let (words, rest) = bytes.as_chunks::<4>();
        for &w in words {
            self.mix(u32::from_be_bytes(w));
        }
        for &b in rest {
            self.mix(b.into());
        }
    }

    pub fn finish(self) -> [u32; 2] {
        [self.0, self.1]
    }
}

/// The images [`SpritePages`] are made of, their texels asked for only when no cache file has the
/// pages.
pub trait Images {
    fn sizes(&self) -> Vec<(u32, u32)>;
    /// Mixes in the images' sizes and what their texels are made from.
    fn key(&self, key: &mut Key);
    /// Image `i` as RGBA (alpha under 128 is transparent).
    fn texels(&self, i: usize) -> std::borrow::Cow<'_, [u8]>;
    /// The images in sets, each with a key of what its texels are made from: a cache file a set,
    /// so that a game whose sprites partly differ encodes only those. None: one file for all.
    fn sets(&self) -> Option<Vec<(u64, Vec<usize>)>> {
        None
    }
}

impl Images for [(u32, u32, &[u8])] {
    fn sizes(&self) -> Vec<(u32, u32)> {
        self.iter().map(|&(w, h, _)| (w, h)).collect()
    }

    fn key(&self, key: &mut Key) {
        for &(w, h, px) in self {
            key.mix(w);
            key.mix(h);
            for &t in px.as_chunks::<4>().0 {
                key.mix(u32::from_le_bytes(t));
            }
        }
    }

    fn texels(&self, i: usize) -> std::borrow::Cow<'_, [u8]> {
        self[i].2.into()
    }
}

fn pages_key(images: &(impl Images + ?Sized), count: usize, frames: &[u32]) -> u64 {
    let mut key = Key::default();
    key.mix(count as u32);
    images.key(&mut key);
    for &f in frames {
        key.mix(f);
    }
    let [a, b] = key.finish();
    u64::from(a) << 32 | u64::from(b)
}

impl SpritePages {
    /// Pack and encode `images`, or read the result from `cache_dir` when an earlier run left it
    /// there.
    pub fn build(
        images: &(impl Images + ?Sized),
        frame_images: Vec<u32>,
        cache_dir: Option<&std::path::Path>,
    ) -> Self {
        Self::build_as(images, frame_images, cache_dir, Layout::Pages)
    }

    /// As [`Self::build`], in `layout`.
    pub fn build_as(
        images: &(impl Images + ?Sized),
        frame_images: Vec<u32>,
        cache_dir: Option<&std::path::Path>,
        layout: Layout,
    ) -> Self {
        let sizes = images.sizes();
        let (places, pages) = match layout {
            Layout::Pages => pack(&sizes),
            Layout::Own => own_textures(&sizes, PAGE, true),
            Layout::Exact => own_textures(&sizes, PAGE, false),
            Layout::Mixed => {
                let (mut places, own) = own_textures(&sizes, 64, true);
                // The rest packed into pages after the small textures.
                let rest: Vec<(u32, u32)> = sizes
                    .iter()
                    .zip(&places)
                    .map(|(&s, p)| if *p == UNPLACED { s } else { (0, 0) })
                    .collect();
                let (packed, pages) = pack(&rest);
                for (p, q) in places.iter_mut().zip(packed) {
                    if q != UNPLACED {
                        *p = Place {
                            page: q.page + own as u16,
                            ..q
                        };
                    }
                }
                (places, own + pages)
            }
        };
        // Each texture's size, and its offset (DXT1, half a byte a texel: every texture is a
        // multiple of 512 bytes, so 32-byte alignment holds throughout).
        let mut logs = vec![PAGE_LOG2; pages];
        for pl in places.iter().filter(|p| **p != UNPLACED) {
            logs[usize::from(pl.page)] = pl.log2;
        }
        let mut texs = Vec::with_capacity(pages);
        let mut total = 0usize;
        for &log2 in &logs {
            texs.push((total, log2));
            total += 1usize << (2 * log2 - 1);
        }
        let mut store = vec![0u8; total + 32];
        let base = store.as_ptr().align_offset(32);
        let body = base..base + total;
        for block in store[body.clone()].as_chunks_mut::<8>().0 {
            *block = [0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];
        }
        // Puts the encoded images `which` in their places.
        let lay = |store: &mut [u8], which: &[usize], encoded: &[u8]| {
            let mut from = encoded;
            for &i in which {
                let pl = places[i];
                debug_assert!((pl.x | pl.y) & 3 == 0);
                let (off, log2) = texs[usize::from(pl.page)];
                let pitch = 2usize << log2;
                let mut at = base + off + usize::from(pl.y) / 4 * pitch + usize::from(pl.x) * 2;
                let row = sizes[i].0.div_ceil(4) as usize * 8;
                for _ in 0..sizes[i].1.div_ceil(4) {
                    let (line, rest) = from.split_at(row);
                    store[at..at + row].copy_from_slice(line);
                    at += pitch;
                    from = rest;
                }
            }
        };
        let placed = |which: Vec<usize>| -> Vec<usize> {
            let mut which = which;
            which.retain(|&i| places[i] != UNPLACED);
            which
        };
        let (prefix, sets) = match images.sets() {
            Some(sets) => ("m2images", sets),
            None => {
                let prefix = match layout {
                    Layout::Pages => "m2sprites",
                    Layout::Own => "m2spriteo",
                    Layout::Exact => "m2spritex",
                    Layout::Mixed => "m2spritem",
                };
                let key = cache_dir.map_or(0, |_| pages_key(images, sizes.len(), &frame_images));
                (prefix, vec![(key, (0..sizes.len()).collect())])
            }
        };
        let mut from_cache = cache_dir.is_some();
        for (key, which) in sets {
            let which = placed(which);
            let len: usize = which.iter().map(|&i| encoded_len(sizes[i])).sum();
            if len == 0 {
                continue;
            }
            let file = cache_dir.map(|d| d.join(format!("{prefix}-{key:016x}.bin")));
            let cached = file.as_ref().and_then(|p| std::fs::read(p).ok());
            if let Some(bytes) = cached.filter(|b| b.len() == len) {
                lay(&mut store, &which, &bytes);
                continue;
            }
            from_cache = false;
            let mut bytes = Vec::with_capacity(len);
            for &i in &which {
                encode_image(sizes[i], &images.texels(i), &mut bytes);
            }
            lay(&mut store, &which, &bytes);
            if let Some(p) = &file {
                // A partial file would be rejected by its length next time.
                let _ = std::fs::write(p, &bytes);
            }
        }
        #[cfg(not(target_arch = "m68k"))]
        let decoded = texs
            .iter()
            .map(|&(off, log2)| {
                decode_texture(
                    &store[base + off..base + off + (1usize << (2 * log2 - 1))],
                    log2,
                )
            })
            .collect();
        Self {
            store,
            base,
            pages,
            texs,
            places,
            frames: frame_images,
            sink: crate::maggie::sink(crate::maggie::SinkSlot::Sprites),
            #[cfg(not(target_arch = "m68k"))]
            decoded,
            from_cache,
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages
    }

    pub fn bytes(&self) -> usize {
        self.store.len()
    }

    /// Images too big for a page (not drawn).
    pub fn unplaced(&self) -> usize {
        self.places.iter().filter(|p| **p == UNPLACED).count()
    }

    /// Where image `n` lies, if it was placed.
    pub(crate) fn place(&self, n: u32) -> Option<Place> {
        self.places
            .get(n as usize)
            .copied()
            .filter(|p| *p != UNPLACED)
    }

    /// Page `n` decoded to RGB565 (the stand-in's texture).
    #[cfg(not(target_arch = "m68k"))]
    pub(crate) fn decoded_page(&self, n: u16) -> &[u16] {
        &self.decoded[usize::from(n)]
    }

    /// A page's blocks, and whatever is stored after them.
    fn page(&self, page: u16) -> &[u8] {
        &self.store[self.base + self.texs[usize::from(page)].0..]
    }

    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    pub(crate) fn page_ptr(&self, page: u16) -> *const u8 {
        self.store[self.base + self.texs[usize::from(page)].0..].as_ptr()
    }

    /// Send Maggie's last span tail to the sink: before the CPU reads the frame and before exit.
    pub fn finish(&self) {
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            w32(PIX_DEST, self.sink as u32);
            w16(START_LENGTH, 1);
            w16(START_LENGTH, 1);
        }
    }
}

/// What draws a sprite list.
#[derive(Clone, Copy)]
pub enum Sprites<'a> {
    Cpu(&'a SpriteStore),
    Maggie(&'a SpritePages),
}

impl Sprites<'_> {
    fn size(&self, layer: u32) -> Option<(u32, u32)> {
        match self {
            Self::Cpu(s) => {
                let i = s.images.get(*s.frames.get(layer as usize)? as usize)?;
                Some((i.w, i.h))
            }
            Self::Maggie(p) => {
                let pl = p.places.get(*p.frames.get(layer as usize)? as usize)?;
                (pl.page != u16::MAX).then_some((u32::from(pl.w), u32::from(pl.h)))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteStats {
    pub drawn: u32,
    pub skipped: u32,
    pub culled: u32,
    /// Drawn blended by the CPU (soft images).
    pub blended: u32,
    /// Reflections drawn in the water.
    pub reflections: u32,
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

/// Where the sprites' projection puts world point `p` (the renderer's frame) in a view of `size`
/// pixels; `None` at or behind the near limit.
pub fn screen_point(vp: &Mat4, p: [f32; 3], (w, h): (u32, u32)) -> Option<[f32; 2]> {
    let c = clip(vp, p);
    (c[3] > MIN_W).then(|| {
        let iw = 1.0 / c[3];
        [
            (c[0] * iw + 1.0) * w as f32 * 0.5,
            (1.0 - c[1] * iw) * h as f32 * 0.5,
        ]
    })
}

pub(crate) fn clip(vp: &Mat4, p: [f32; 3]) -> [f32; 4] {
    let c = &vp.cols;
    let mut out = [0.0; 4];
    for (r, o) in out.iter_mut().enumerate() {
        *o = c[0][r] * p[0] + c[1][r] * p[1] + c[2][r] * p[2] + c[3][r];
    }
    out
}

/// A sprite's pixels on screen and its texel steps (16.16, from the first pixel's centre).
struct Rect {
    px0: i32,
    px1: i32,
    py0: i32,
    py1: i32,
    u0: i32,
    du: i32,
    v0: i32,
    dv: i32,
    flip: bool,
    mirror: bool,
    /// Clip w of the sprite's position: its depth against the models.
    w: f32,
    /// A reflection's ripple phase: only even rows are drawn, each shifted by the ripple.
    ripple: Option<i32>,
}

/// A reflection row's sideways shift, in pixels, by (row / 2 + phase) & 7.
static RIPPLE: [i32; 8] = [0, 1, 1, 1, 0, -1, -1, -1];

impl Rect {
    /// For row `py`: `None` to leave it out, otherwise its shift in pixels.
    fn row_shift(&self, py: i32, fw: i32) -> Option<i32> {
        let Some(phase) = self.ripple else {
            return Some(0);
        };
        if py & 1 != 0 {
            return None;
        }
        let dx = RIPPLE[((py >> 1) + phase) as usize & 7];
        Some(if self.px0 + dx < 0 || self.px1 + dx > fw {
            0
        } else {
            dx
        })
    }

    /// Start at row `py` (moving the texture row with it).
    fn start_at(&mut self, py: i32) {
        if py > self.py0 {
            self.v0 = self.v0.wrapping_add(self.dv.wrapping_mul(py - self.py0));
            self.py0 = py;
        }
    }
}

/// The water under the reflections: whether the water plane at a point (render x, z) is water
/// (the land there is under the surface), and the time that moves the ripple.
pub struct Water<'a> {
    pub is_water: &'a dyn Fn(f32, f32) -> bool,
    pub time: i32,
}

/// Where screen point (sx, sy) looks at the plane y = `plane`: its (x, z), through the inverse
/// view-projection.
fn plane_point(
    inv: &Mat4,
    (sx, sy): (f32, f32),
    (w, h): (f32, f32),
    plane: f32,
) -> Option<(f32, f32)> {
    let (nx, ny) = (sx / w * 2.0 - 1.0, 1.0 - sy / h * 2.0);
    // Both points in memory before the first call: GCC lost `ny` when it was kept in a register
    // over it (amiga/rust/bugs/caller-saves.md).
    let ends = [[nx, ny, 0.0], [nx, ny, 1.0]];
    let a = inv.transform_point3(ends[0]);
    let b = inv.transform_point3(ends[1]);
    let d = b[1] - a[1];
    if d.abs() < 1e-6 {
        return None;
    }
    let t = (plane - a[1]) / d;
    (t > 0.0).then(|| (a[0] + (b[0] - a[0]) * t, a[2] + (b[2] - a[2]) * t))
}

/// The screen row where the surface at the sprite's place (height `surface`) is: rows from it
/// down are under the water.
fn surface_row(vp: &Mat4, b: &BillboardInstance, surface: f32, size: (u32, u32)) -> Option<i32> {
    let p = [b.position[0], surface, b.position[2]];
    screen_point(vp, p, size).map(|s| (s[1] - 0.5).ceil() as i32)
}

enum Placed {
    Culled,
    Offscreen,
    On(Rect),
}

fn place(
    (fw, fh): (u32, u32),
    vp: &Mat4,
    (right, up): ([f32; 3], [f32; 3]),
    b: &BillboardInstance,
    (iw, ih): (u32, u32),
) -> Placed {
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
    if hi <= lo || iw == 0 || ih == 0 {
        return Placed::Culled;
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
        return Placed::Culled;
    }
    let (w, h) = (fw as f32, fh as f32);
    let sx = |p: [f32; 4]| (p[0] / p[3] + 1.0) * 0.5 * w;
    let sy_ = |p: [f32; 4]| (1.0 - p[1] / p[3]) * 0.5 * h;
    // The bottom-left corner (x0, lo) and the top-right one (x1, hi).
    let (left, rgt) = (sx(a), sx(z));
    let (bottom, top) = (sy_(a), sy_(z));
    if !(rgt > left && bottom > top) {
        return Placed::Culled;
    }
    let px0 = (left - 0.5).ceil().max(0.0) as i32;
    let px1 = (rgt - 0.5).ceil().min(w) as i32;
    let py0 = (top - 0.5).ceil().max(0.0) as i32;
    let py1 = (bottom - 0.5).ceil().min(h) as i32;
    if px0 >= px1 || py0 >= py1 {
        return Placed::Offscreen;
    }
    let (iwf, ihf) = (iw as f32, ih as f32);
    let u0 = ((((px0 as f32 + 0.5 - left) / (rgt - left)) * iwf * 65536.0) as i32).max(0);
    let mut du = ((iwf / (rgt - left)) * 65536.0) as i32;
    // Rounding must not carry the last pixel past the image (the CPU would clamp there, Maggie
    // would read the padding).
    let (last, end) = (px1 - px0 - 1, ((iw as i32) << 16) - 1);
    if last > 0 && u0.saturating_add(du.saturating_mul(last)) > end {
        du = ((end - u0) / last).max(0);
    }
    Placed::On(Rect {
        px0,
        px1,
        py0,
        py1,
        du,
        dv: ((ihf / (bottom - top)) * 65536.0) as i32,
        u0: u0.min(end),
        v0: (((py0 as f32 + 0.5 - top) / (bottom - top)) * ihf * 65536.0) as i32,
        flip,
        mirror,
        w: clip(vp, b.position)[3],
        ripple: None,
    })
}

/// Draw the sprites of a finished list (`finish_sprites_into`): the depth-sorted range, then the
/// overlays, in their order (back to front, as the client draws them). Where the models left
/// depth (`depth`), the sprites' rows there are hidden behind them.
pub fn draw_sprites(
    frame: &mut Frame16,
    vp: &Mat4,
    billboards: &[BillboardInstance],
    order: &SpritePassOrder,
    (sprites, soft): (Sprites<'_>, Option<&crate::blend::SoftSprites>),
    team: Option<Sprites<'_>>,
    (mut depth, water): (Option<DepthBand<'_>>, Option<&Water<'_>>),
) -> SpriteStats {
    let c = &vp.cols;
    let right = normalize([c[0][0], c[1][0], c[2][0]]);
    let fwd = normalize([c[0][3], c[1][3], c[2][3]]);
    let up = cross(right, fwd);
    let axes = QuadAxes::new(vp, right, up, fwd);
    let mut stats = SpriteStats::default();
    let mut maggie_used = None;
    let fsize = (frame.width, frame.height);
    let source = |b: &BillboardInstance| {
        if b.flags & TEAM_CACHE_FLAG != 0 {
            team
        } else {
            Some(sprites)
        }
    };
    // The reflections, under everything else (the original draws them before the sprites).
    if let Some(wt) = water {
        let inv = vp.inverse();
        for i in order.reflections.clone() {
            let Some(b) = billboards.get(i as usize) else {
                continue;
            };
            if b.flags & FLAG_REFLECTION == 0 || b.flags & FLAG_SUBMERGED != 0 {
                continue;
            }
            if b.flags & QUAD_FLAGS != 0 {
                // An arrow's or bolt's reflection: the shared code has already mirrored it under
                // the surface, so it is drawn like the arrow, where there is water under it.
                if b.flags & FLAG_VELOCITY_QUAD == 0 || !(wt.is_water)(b.position[0], b.position[2])
                {
                    continue;
                }
                let Some((src, size)) = source(b).and_then(|s| Some((s, s.size(b.layer())?)))
                else {
                    stats.skipped += 1;
                    continue;
                };
                set_shade(crate::shade::of_billboard(b));
                let p = b.position;
                crate::fog::set_w(c[0][3] * p[0] + c[1][3] * p[1] + c[2][3] * p[2] + c[3][3]);
                if world_quad(frame, vp, &axes, b, src, b.layer(), size, depth.as_mut()) {
                    stats.drawn += 1;
                    stats.reflections += 1;
                    if let Sprites::Maggie(p) = src {
                        maggie_used = Some(p);
                    }
                } else {
                    stats.culled += 1;
                }
                continue;
            }
            let layer = b.layer();
            let Some((src, size)) = source(b).and_then(|s| Some((s, s.size(layer)?))) else {
                stats.skipped += 1;
                continue;
            };
            let soft_img = soft
                .filter(|_| b.flags & TEAM_CACHE_FLAG == 0)
                .and_then(|s| s.get(layer));
            // Hanging down from the mirrored point, upside down.
            let mut m = *b;
            m.flags ^= FLAG_MIRROR_Y;
            m.position[1] = b.media[1];
            let mut r = match place(fsize, vp, (right, up), &m, size) {
                Placed::Culled => {
                    stats.culled += 1;
                    continue;
                }
                Placed::Offscreen => {
                    stats.drawn += 1;
                    continue;
                }
                Placed::On(r) => r,
            };
            // Only under the surface, and only as far as the plane under the rows is water.
            if let Some(row) = surface_row(vp, b, b.media[0], fsize) {
                r.start_at(row);
            }
            if let Some(inv) = &inv {
                let cx = (r.px0 + r.px1) as f32 * 0.5;
                let (w, h) = (fsize.0 as f32, fsize.1 as f32);
                let mut py = r.py0;
                while py < r.py1 {
                    let dry = plane_point(inv, (cx, py as f32 + 0.5), (w, h), b.media[0])
                        .is_none_or(|(x, z)| !(wt.is_water)(x, z));
                    if dry {
                        r.py1 = py;
                        break;
                    }
                    py += 2;
                }
            }
            stats.drawn += 1;
            if r.py0 >= r.py1 {
                continue;
            }
            r.ripple = Some(wt.time >> 1);
            stats.reflections += 1;
            set_shade(crate::shade::of_billboard(b));
            let p = m.position;
            crate::fog::set_w(c[0][3] * p[0] + c[1][3] * p[1] + c[2][3] * p[2] + c[3][3]);
            if let Some(img) = soft_img {
                // Smoke over the water: blended by the CPU like the smoke itself.
                for s in [Some(sprites), team].into_iter().flatten() {
                    if let Sprites::Maggie(p) = s {
                        p.finish();
                    }
                }
                soft_rect(frame, &r, img, b, depth.as_mut());
                stats.blended += 1;
                continue;
            }
            match src {
                Sprites::Cpu(s) => {
                    let img = &s.images[s.frames[layer as usize] as usize];
                    cpu_rect(frame, &r, img, depth.as_mut());
                }
                Sprites::Maggie(p) => {
                    let n = p.frames[layer as usize] as usize;
                    maggie_rect(frame, &r, p, p.places[n], depth.as_mut());
                    maggie_used = Some(p);
                }
            }
        }
    }
    let ranges = [order.sorted.clone(), order.overlay.clone()];
    for i in ranges.into_iter().flatten() {
        let Some(b) = billboards.get(i as usize) else {
            continue;
        };
        if b.flags & NOT_DRAWN != 0
            || b.flags & (FLAG_MEDIA_CLIP | FLAG_SUBMERGED) == FLAG_MEDIA_CLIP | FLAG_SUBMERGED
        {
            stats.skipped += 1;
            continue;
        }
        set_shade(crate::shade::of_billboard(b));
        // The fog at the sprite's place (its depth: clip w).
        let p = b.position;
        crate::fog::set_w(c[0][3] * p[0] + c[1][3] * p[1] + c[2][3] * p[2] + c[3][3]);
        let Some(src) = source(b) else {
            stats.skipped += 1;
            continue;
        };
        let layer = b.layer();
        let Some(size) = src.size(layer) else {
            stats.skipped += 1;
            continue;
        };
        // A soft image (smoke, snow) is blended by the CPU: the pages' one-bit alpha would cut
        // most of it away.
        if let Some(img) = soft
            .filter(|_| b.flags & (TEAM_CACHE_FLAG | QUAD_FLAGS) == 0)
            .and_then(|s| s.get(layer))
        {
            match place((frame.width, frame.height), vp, (right, up), b, size) {
                Placed::Culled => stats.culled += 1,
                Placed::Offscreen => stats.drawn += 1,
                Placed::On(r) => {
                    if let Sprites::Maggie(p) = sprites {
                        // Maggie's last span (the landscape's too) lands before the CPU reads
                        // the frame.
                        p.finish();
                    }
                    soft_rect(frame, &r, img, b, depth.as_mut());
                    stats.drawn += 1;
                    stats.blended += 1;
                }
            }
            continue;
        }
        if b.flags & QUAD_FLAGS != 0 {
            if world_quad(frame, vp, &axes, b, src, layer, size, depth.as_mut()) {
                stats.drawn += 1;
                if let Sprites::Maggie(p) = src {
                    maggie_used = Some(p);
                }
            } else {
                stats.culled += 1;
            }
            continue;
        }
        let mut r = match place(fsize, vp, (right, up), b, size) {
            Placed::Culled => {
                stats.culled += 1;
                continue;
            }
            Placed::Offscreen => {
                stats.drawn += 1;
                continue;
            }
            Placed::On(r) => r,
        };
        stats.drawn += 1;
        // Wading: the rows under the surface are hidden.
        if b.flags & FLAG_MEDIA_CLIP != 0
            && let Some(row) = surface_row(vp, b, b.media[0], fsize)
        {
            r.py1 = r.py1.min(row);
            if r.py0 >= r.py1 {
                continue;
            }
        }
        match src {
            Sprites::Cpu(s) => {
                let img = &s.images[s.frames[layer as usize] as usize];
                cpu_rect(frame, &r, img, depth.as_mut());
            }
            Sprites::Maggie(p) => {
                let n = p.frames[layer as usize] as usize;
                maggie_rect(frame, &r, p, p.places[n], depth.as_mut());
                cover_fog(&r, p, p.places[n], depth.as_mut());
                maggie_used = Some(p);
            }
        }
    }
    set_shade(crate::shade::WHITE);
    if let Some(p) = maggie_used {
        p.finish();
    }
    stats
}

/// A soft image blended into the frame, its alpha times the billboard's opacity and its colour
/// also times the fog's light and the tint (as one grey: the night tints are close to grey).
/// In the rows the models cover, only where it is in front of them.
fn soft_rect(
    frame: &mut Frame16,
    r: &Rect,
    img: &crate::blend::SoftImage,
    b: &BillboardInstance,
    mut depth: Option<&mut DepthBand<'_>>,
) {
    let opacity = (b.tint[3].clamp(0.0, 1.0) * 32.0 + 0.5) as u32;
    if opacity == 0 {
        return;
    }
    let m = shade();
    let grey = (((m >> 16) & 0xff) + ((m >> 8) & 0xff) + (m & 0xff)) as f32 / (3.0 * 255.0);
    let light = f32::from(crate::fog::light()) / 65535.0;
    let colour = (opacity as f32 * light * grey + 0.5) as u32;
    let (iw, ih) = (img.w as i32, img.h as i32);
    let (u_start, du) = if r.flip {
        ((iw << 16) - 1 - r.u0, -r.du)
    } else {
        (r.u0, r.du)
    };
    // Keep every step inside the image row (the placement can reach a texel past its edge).
    let mut n = r.px1 - r.px0;
    let inside = |k: i32| {
        let t = (u_start as i64 + du as i64 * k as i64) >> 16;
        (0..iw as i64).contains(&t)
    };
    if !inside(0) {
        return;
    }
    while n > 0 && !inside(n - 1) {
        n -= 1;
    }
    let z = depth.as_ref().map_or(0, |d| (d.depth_of(r.w) >> 16) as u16);
    let mix = crate::blend::Mix::new(opacity, colour);
    let fw = frame.width as usize;
    let pixels = frame.pixels_mut();
    let mut v = r.v0;
    for py in r.py0..r.py1 {
        let Some(dx) = r.row_shift(py, fw as i32) else {
            v = v.wrapping_add(r.dv);
            continue;
        };
        let row = (v >> 16).clamp(0, ih - 1);
        let row = if r.mirror { ih - 1 - row } else { row } as usize;
        let at = py as usize * fw + (r.px0 + dx) as usize;
        let line = &mut pixels[at..at + n as usize];
        let src_row = row * img.w as usize;
        match depth
            .as_deref_mut()
            .filter(|d| d.rows.contains(&(py as u32)))
        {
            None => crate::blend::blend_row(line, img, src_row, (u_start, du), &mix),
            Some(d) => {
                // The runs in front of the models (a model's depth is at most `z` there).
                let x0 = (r.px0 + dx) as usize;
                let zr = &d.row(py as u32)[x0..x0 + n as usize];
                let mut k = 0;
                while k < zr.len() {
                    if z > zr[k] {
                        k += 1;
                        continue;
                    }
                    let start = k;
                    while k < zr.len() && z <= zr[k] {
                        k += 1;
                    }
                    let u = u_start.wrapping_add(du.wrapping_mul(start as i32));
                    crate::blend::blend_row(&mut line[start..k], img, src_row, (u, du), &mix);
                }
            }
        }
        v = v.wrapping_add(r.dv);
    }
}

/// The tint multiply of the sprite being drawn (one thread draws).
static mut SHADE: u32 = crate::shade::WHITE;

fn set_shade(m: u32) {
    // SAFETY: one thread draws.
    unsafe { SHADE = m }
}

#[inline(always)]
fn shade() -> u32 {
    // SAFETY: one thread draws.
    unsafe { SHADE }
}

/// The view axes for quad sprites, and their images in clip space (the view-projection without
/// its translation), so a corner offset along them is added in clip space directly.
struct QuadAxes {
    cr: [f32; 4],
    cu: [f32; 4],
    cf: [f32; 4],
}

impl QuadAxes {
    fn new(vp: &Mat4, right: [f32; 3], up: [f32; 3], fwd: [f32; 3]) -> Self {
        let c = &vp.cols;
        let dir = |d: [f32; 3]| {
            let mut o = [0.0; 4];
            for (r, o) in o.iter_mut().enumerate() {
                *o = c[0][r] * d[0] + c[1][r] * d[1] + c[2][r] * d[2];
            }
            o
        };
        Self {
            cr: dir(right),
            cu: dir(up),
            cf: dir(fwd),
        }
    }
}

/// A sprite drawn as a quad of four world corners, as the billboard shader's branches:
/// - a connector strip segment (a fence's rails, a rope): vertical, from `position` along
///   `(anchor.x, size.x, anchor.y)`, `size.y` high, the image's left edge at the segment's right
///   end on screen;
/// - a velocity quad (rain, streaking projectiles): stretched along `media.xyz` in the view;
/// - a world quad: corners `position`, `media.xy`, `anchor`, `size` at `position.y`.
///
/// Drawn as two triangles, affine, one span a row. Whether any of it was drawn. Written as plain
/// loops: on the 68k the array `map` closures this used were not inlined (rain spent ~4% of the
/// CPU in them).
#[allow(clippy::too_many_arguments)]
fn world_quad(
    frame: &mut Frame16,
    vp: &Mat4,
    axes: &QuadAxes,
    b: &BillboardInstance,
    src: Sprites<'_>,
    layer: u32,
    (iw, ih): (u32, u32),
    mut depth: Option<&mut DepthBand<'_>>,
) -> bool {
    // Clip-space corners in order around the quad, and each one's image position (0..1, v down).
    let p0 = b.position;
    let mut corners = [[0.0f32; 4]; 4];
    let uv: Option<[[f32; 2]; 4]> = if b.flags & FLAG_CONNECTOR != 0 {
        let p1 = [p0[0] + b.anchor[0], p0[1] + b.size[0], p0[2] + b.anchor[1]];
        let world = [
            p0,
            p1,
            [p1[0], p1[1] + b.size[1], p1[2]],
            [p0[0], p0[1] + b.size[1], p0[2]],
        ];
        for (c, p) in corners.iter_mut().zip(world) {
            *c = clip(vp, p);
        }
        None
    } else if b.flags & FLAG_VELOCITY_QUAD != 0 {
        let u = [b.media[0], b.media[1], b.media[2]];
        let c0 = clip(vp, p0);
        // Corners (cx, cy): (0, 0), (1, 0), (1, 1), (0, 1).
        for (k, c) in corners.iter_mut().enumerate() {
            let a = if k == 1 || k == 2 {
                b.size[1]
            } else {
                b.size[0]
            };
            let bb = if k >= 2 { b.anchor[0] } else { b.anchor[1] };
            let (v0, v1, v2) = (-a * u[0] - bb * u[1], -a * u[1] + bb * u[0], -a * u[2]);
            for r in 0..4 {
                c[r] = c0[r] + axes.cr[r] * v0 + axes.cu[r] * v1 - axes.cf[r] * v2;
            }
        }
        Some([[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]])
    } else {
        let y = p0[1];
        let world = [
            p0,
            [b.media[0], y, b.media[1]],
            [b.anchor[0], y, b.anchor[1]],
            [b.size[0], y, b.size[1]],
        ];
        for (c, p) in corners.iter_mut().zip(world) {
            *c = clip(vp, p);
        }
        Some([[1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [1.0, 1.0]])
    };
    if corners.iter().any(|c| c[3] <= MIN_W) {
        return false;
    }
    let (hw, hh) = (frame.width as f32 * 0.5, frame.height as f32 * 0.5);
    let mut scr = [[0.0f32; 2]; 4];
    for (s, c) in scr.iter_mut().zip(&corners) {
        let iw = 1.0 / c[3];
        *s = [(c[0] * iw + 1.0) * hw, (1.0 - c[1] * iw) * hh];
    }
    let uv = uv.unwrap_or_else(|| {
        let end_left = scr[1][0] < scr[0][0] || scr[2][0] < scr[3][0];
        let (s, e) = if end_left { (0.0, 1.0) } else { (1.0, 0.0) };
        [[s, 1.0], [e, 1.0], [e, 0.0], [s, 0.0]]
    });
    // Per corner: screen x, y, and texel u, v in the image (half a texel in from the edges).
    let (iwf, ihf) = (iw as f32 - 1.0, ih as f32 - 1.0);
    let mut q = [[0.0f32; 4]; 4];
    for k in 0..4 {
        q[k] = [
            scr[k][0],
            scr[k][1],
            0.5 + uv[k][0] * iwf,
            0.5 + uv[k][1] * ihf,
        ];
    }
    let z = depth.as_ref().map_or(0, |d| {
        d.depth_of((corners[0][3] + corners[1][3] + corners[2][3] + corners[3][3]) * 0.25)
    });
    #[cfg(target_arch = "m68k")]
    if let Some(drew) = affine_quad_maggie(frame, &q, src, layer, z, depth.as_deref_mut()) {
        return drew;
    }
    let mut any = false;
    for tri in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
        any |= affine_triangle(frame, &tri, src, layer, z, depth.as_deref_mut());
    }
    any
}

/// The rows of a convex quad (screen x, y and texel u, v of each corner, in order around it), as
/// one polygon: each row's left and right edge in 16.16 at the row's centre, and u, v (16.16) at
/// x = 0 of that row. The texture's plane comes from the first three corners, as the two
/// triangles' first one's did.
#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
struct QuadWalk {
    corners: [[f32; 4]; 4],
    bot: usize,
    ya: i32,
    yb: i32,
    du: i32,
    dv: i32,
    u_row: i32,
    v_row: i32,
    du_row: i32,
    dv_row: i32,
    // One chain of edges each way round from the top corner to the bottom one: the corner it
    // has reached, that corner's first row, and x at the row's centre with its step a row.
    chains: [(usize, i32, i32, i32); 2],
}

#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
fn quad_fx(a: f32) -> i32 {
    (a * 65536.0) as i32
}

/// The first row whose centre is at or below `y` (ceil(y - 0.5)).
#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
fn quad_first_row(y: f32) -> i32 {
    (quad_fx(y) - 0x8000 + 0xffff) >> 16
}

#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
impl QuadWalk {
    const EMPTY: Self = Self {
        corners: [[0.0; 4]; 4],
        bot: 0,
        ya: 0,
        yb: 0,
        du: 0,
        dv: 0,
        u_row: 0,
        v_row: 0,
        du_row: 0,
        dv_row: 0,
        chains: [(0, 0, 0, 0); 2],
    };

    #[cfg(test)]
    fn new(c: &[[f32; 4]; 4], fh: i32) -> Option<Self> {
        let mut w = Self::EMPTY;
        w.start(c, fh).then_some(w)
    }

    /// Sets the walker up for the quad `c` (false: nothing to walk). Filled in place, field by
    /// field: built as a value and returned, the 132-byte walker was copied twice a quad (two
    /// memcpy calls on the 68k).
    #[inline(always)]
    fn start(&mut self, c: &[[f32; 4]; 4], fh: i32) -> bool {
        let (e1x, e1y, e2x, e2y) = (
            c[1][0] - c[0][0],
            c[1][1] - c[0][1],
            c[2][0] - c[0][0],
            c[2][1] - c[0][1],
        );
        let area = e1x * e2y - e2x * e1y;
        if area.abs() < 1e-3 || c.iter().any(|p| p[0].abs() > 8192.0 || p[1].abs() > 8192.0) {
            return false;
        }
        let inv = 1.0 / area;
        let plane = |n: usize| {
            let (a, b) = (c[1][n] - c[0][n], c[2][n] - c[0][n]);
            let gx = (a * e2y - b * e1y) * inv;
            let gy = (b * e1x - a * e2x) * inv;
            (c[0][n] - gx * c[0][0] - gy * c[0][1], gx, gy)
        };
        let (pu, pv) = (plane(2), plane(3));
        let (mut top, mut bot) = (0usize, 0usize);
        for k in 1..4 {
            if c[k][1] < c[top][1] {
                top = k;
            }
            if c[k][1] > c[bot][1] {
                bot = k;
            }
        }
        let ya = quad_first_row(c[top][1]).max(0);
        let yb = quad_first_row(c[bot][1]).min(fh);
        let yc = ya as f32 + 0.5;
        for k in 0..4 {
            for n in 0..4 {
                self.corners[k][n] = c[k][n];
            }
        }
        self.bot = bot;
        self.ya = ya;
        self.yb = yb;
        self.du = quad_fx(pu.1);
        self.dv = quad_fx(pv.1);
        self.u_row = quad_fx(pu.0 + pu.2 * yc);
        self.v_row = quad_fx(pv.0 + pv.2 * yc);
        self.du_row = quad_fx(pu.2);
        self.dv_row = quad_fx(pv.2);
        self.chains[0] = (top, ya, 0, 0);
        self.chains[1] = (top, ya, 0, 0);
        self.advance(0, ya);
        self.advance(1, ya);
        true
    }

    /// Moves chain `k` (0 forwards round the corners, 1 backwards) on to the edge covering row
    /// `y`.
    fn advance(&mut self, k: usize, y: i32) {
        let step = if k == 0 { 1 } else { 3 };
        let c = &self.corners;
        let ch = &mut self.chains[k];
        while ch.1 <= y && ch.0 != self.bot {
            let from = ch.0;
            let to = (from + step) & 3;
            let (p, q) = (c[from], c[to]);
            let dy = q[1] - p[1];
            let slope = if dy > 1e-6 {
                ((q[0] - p[0]) / dy).clamp(-8192.0, 8192.0)
            } else {
                0.0
            };
            *ch = (
                to,
                quad_first_row(q[1]),
                quad_fx(p[0] + (y as f32 + 0.5 - p[1]) * slope),
                quad_fx(slope),
            );
        }
    }

    /// Row `y` (called for each row from `ya` up): its left and right edges, and u, v at x = 0.
    #[inline(always)]
    fn row(&mut self, y: i32) -> (i32, i32, i32, i32) {
        if self.chains[0].1 <= y {
            self.advance(0, y);
        }
        if self.chains[1].1 <= y {
            self.advance(1, y);
        }
        let (a, b) = (self.chains[0].2, self.chains[1].2);
        self.chains[0].2 = a.wrapping_add(self.chains[0].3);
        self.chains[1].2 = b.wrapping_add(self.chains[1].3);
        let (u, v) = (self.u_row, self.v_row);
        self.u_row = u.wrapping_add(self.du_row);
        self.v_row = v.wrapping_add(self.dv_row);
        let (l, r) = if a < b { (a, b) } else { (b, a) };
        (l, r, u, v)
    }
}

/// A convex quad on Maggie as one polygon ([`QuadWalk`]): one span a row instead of the two
/// triangles' two. Rain streaks are about two pixels wide, so their cost is the rows. `None`
/// where the triangles' general path is needed: a CPU image, or a depth band that does not cover
/// every row.
#[cfg(target_arch = "m68k")]
fn affine_quad_maggie(
    frame: &mut Frame16,
    c: &[[f32; 4]; 4],
    src: Sprites<'_>,
    layer: u32,
    z: u32,
    depth: Option<&mut DepthBand<'_>>,
) -> Option<bool> {
    use crate::maggie::regs::*;
    let Sprites::Maggie(pages) = src else {
        return None;
    };
    let (fw, fh) = (frame.width as i32, frame.height as i32);
    let mut walk = QuadWalk::EMPTY;
    if !walk.start(c, fh) {
        return None;
    }
    let (ya, yb) = (walk.ya, walk.yb);
    if ya >= yb {
        return Some(false);
    }
    let fast_band = match depth {
        None => None,
        Some(d) if d.rows.contains(&(ya as u32)) && d.rows.contains(&(yb as u32 - 1)) => {
            Some(d.row_ptr(ya as u32))
        }
        Some(_) => return None,
    };
    let Some(pl) = pages.place(pages.frames[layer as usize]) else {
        return Some(false);
    };
    let (du, dv) = (walk.du, walk.dv);
    let k = pl.log2;
    w32(TEXTURE, pages.page_ptr(pl.page) as u32);
    w16(TEX_SIZE, k);
    w32(U_DELTA, mag(du, k));
    w32(V_DELTA, mag(dv, k));
    w16(LIGHT, crate::fog::light());
    w32(LIGHT_RGBA, shade());
    match fast_band {
        Some(_) => {
            w16(MODE, 0x000e);
            w32(DEPTH_START, z);
            w32(DEPTH_DELTA, 0);
        }
        None => w16(MODE, 0x0004),
    }
    let (pu0, pv0) = (i32::from(pl.x) << 16, i32::from(pl.y) << 16);
    let fwu = fw as usize;
    let base = frame.pixels_mut().as_mut_ptr();
    let mut row_px = ya as usize * fwu;
    let mut row_z = 0usize;
    let mut drew = false;
    for y in ya..yb {
        let (xl, xr, u0, v0) = walk.row(y);
        let x0 = ((xl - 0x8000 + 0xffff) >> 16).max(0);
        let x1 = ((xr - 0x8000 + 0xffff) >> 16).min(fw);
        if x1 > x0 {
            drew = true;
            let u = u0.wrapping_add(du.wrapping_mul(x0)).wrapping_add(du >> 1) + pu0;
            let v = v0.wrapping_add(dv.wrapping_mul(x0)).wrapping_add(dv >> 1) + pv0;
            if let Some((zp, _)) = fast_band {
                // SAFETY: the row is in the band, x0..x1 inside its width.
                w32(DEPTH_DEST, unsafe { zp.add(row_z + x0 as usize) } as u32);
            }
            // SAFETY: row y is in the frame and x0..x1 inside its width.
            w32(PIX_DEST, unsafe { base.add(row_px + x0 as usize) } as u32);
            w32(U_COORD, mag(u, k));
            w32(V_COORD, mag(v, k));
            w16(START_LENGTH, (x1 - x0) as u16);
        }
        row_px += fwu;
        if let Some((_, zstride)) = fast_band {
            row_z += zstride;
        }
    }
    Some(drew)
}

/// A triangle of an image: screen x, y and texel u, v of each corner. Each row's span gets u, v
/// at its first pixel and their steps along the row.
fn affine_triangle(
    frame: &mut Frame16,
    c: &[[f32; 4]; 3],
    src: Sprites<'_>,
    layer: u32,
    z: u32,
    mut depth: Option<&mut DepthBand<'_>>,
) -> bool {
    let (fw, fh) = (frame.width as i32, frame.height as i32);
    let area =
        (c[1][0] - c[0][0]) * (c[2][1] - c[0][1]) - (c[2][0] - c[0][0]) * (c[1][1] - c[0][1]);
    // Screen positions are walked in 16.16: keep them well inside its range.
    if area.abs() < 1e-3 || c.iter().any(|p| p[0].abs() > 8192.0 || p[1].abs() > 8192.0) {
        return false;
    }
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
    let (pu, pv) = (plane(2), plane(3));
    let mut o = [c[0], c[1], c[2]];
    if o[1][1] < o[0][1] {
        o.swap(0, 1);
    }
    if o[2][1] < o[1][1] {
        o.swap(1, 2);
    }
    if o[1][1] < o[0][1] {
        o.swap(0, 1);
    }
    let (t, m, bt) = (o[0], o[1], o[2]);
    let fx = |a: f32| (a * 65536.0) as i32;
    // The first row whose centre is at or below `y` (ceil(y - 0.5)), in integers.
    let first_row = |y: f32| (fx(y) - 0x8000 + 0xffff) >> 16;
    let ya = first_row(t[1]).max(0);
    let ym = first_row(m[1]);
    let yb = first_row(bt[1]).min(fh);
    if ya >= yb {
        return false;
    }
    let slope = |p: [f32; 4], q: [f32; 4]| {
        let dy = q[1] - p[1];
        if dy > 1e-6 {
            ((q[0] - p[0]) / dy).clamp(-8192.0, 8192.0)
        } else {
            0.0
        }
    };
    let (s_long, s_top, s_bot) = (slope(t, bt), slope(t, m), slope(m, bt));
    let yc = ya as f32 + 0.5;
    // Each edge's x at the first row's centre, and its step a row, in 16.16.
    let mut x_long = fx(t[0] + (yc - t[1]) * s_long);
    let mut x_top = fx(t[0] + (yc - t[1]) * s_top);
    let mut x_bot = fx(m[0] + (yc - m[1]) * s_bot);
    let (d_long, d_top, d_bot) = (fx(s_long), fx(s_top), fx(s_bot));
    let (du, dv) = (fx(pu.1), fx(pv.1));
    // u and v at x = 0 of the first row's centre, and their steps a row.
    let mut u_row = fx(pu.0 + pu.2 * yc);
    let mut v_row = fx(pv.0 + pv.2 * yc);
    let (du_row, dv_row) = (fx(pu.2), fx(pv.2));
    let mut drew = false;
    // The image's place on its Maggie page, looked up once for the whole triangle.
    let place = match src {
        Sprites::Maggie(p) => match p.place(p.frames[layer as usize]) {
            Some(pl) => Some(pl),
            None => return false,
        },
        Sprites::Cpu(_) => None,
    };
    #[cfg(target_arch = "m68k")]
    if let (Sprites::Maggie(p), Some(pl)) = (src, place) {
        use crate::maggie::regs::*;
        w32(TEXTURE, p.page_ptr(pl.page) as u32);
        w16(TEX_SIZE, pl.log2);
        w32(U_DELTA, mag(du, pl.log2));
        w32(V_DELTA, mag(dv, pl.log2));
        w16(LIGHT, crate::fog::light());
        w32(LIGHT_RGBA, shade());
    }
    let fwu = fw as usize;
    let pixels = frame.pixels_mut();
    // Maggie, with the depth band covering every row or no depth at all: a row is just its
    // addresses, u, v and length (rain streaks average two pixels a row, so the row's own cost
    // is all there is).
    #[cfg(target_arch = "m68k")]
    if let (Sprites::Maggie(_), Some(pl)) = (src, place) {
        // Some(band): the fast path applies, with these depth rows or none.
        let fast = match depth.as_deref_mut() {
            None => Some(None),
            Some(d) if d.rows.contains(&(ya as u32)) && d.rows.contains(&(yb as u32 - 1)) => {
                Some(Some(d.row_ptr(ya as u32)))
            }
            Some(_) => None,
        };
        if let Some(band) = fast {
            use crate::maggie::regs::*;
            match band {
                Some(_) => {
                    w16(MODE, 0x000e);
                    w32(DEPTH_START, z);
                    w32(DEPTH_DELTA, 0);
                }
                None => w16(MODE, 0x0004),
            }
            let (pu0, pv0) = (i32::from(pl.x) << 16, i32::from(pl.y) << 16);
            let base = pixels.as_mut_ptr();
            let mut row_px = ya as usize * fwu;
            let mut row_z = 0usize;
            for y in ya..yb {
                let xs = if y < ym { x_top } else { x_bot };
                let (xl, xr) = if x_long < xs {
                    (x_long, xs)
                } else {
                    (xs, x_long)
                };
                x_long = x_long.wrapping_add(d_long);
                x_top = x_top.wrapping_add(d_top);
                x_bot = x_bot.wrapping_add(d_bot);
                let (u0, v0) = (u_row, v_row);
                u_row = u_row.wrapping_add(du_row);
                v_row = v_row.wrapping_add(dv_row);
                let x0 = ((xl - 0x8000 + 0xffff) >> 16).max(0);
                let x1 = ((xr - 0x8000 + 0xffff) >> 16).min(fw);
                if x1 > x0 {
                    drew = true;
                    let u = u0.wrapping_add(du.wrapping_mul(x0)).wrapping_add(du >> 1) + pu0;
                    let v = v0.wrapping_add(dv.wrapping_mul(x0)).wrapping_add(dv >> 1) + pv0;
                    if let Some((zp, _)) = band {
                        // SAFETY: the row is in the band, x0..x1 inside its width.
                        w32(DEPTH_DEST, unsafe { zp.add(row_z + x0 as usize) } as u32);
                    }
                    // SAFETY: row y is in the frame and x0..x1 inside its width.
                    w32(PIX_DEST, unsafe { base.add(row_px + x0 as usize) } as u32);
                    w32(U_COORD, mag(u, pl.log2));
                    w32(V_COORD, mag(v, pl.log2));
                    w16(START_LENGTH, (x1 - x0) as u16);
                }
                row_px += fwu;
                if let Some((_, zstride)) = band {
                    row_z += zstride;
                }
            }
            return drew;
        }
    }
    for y in ya..yb {
        let xs = if y < ym { x_top } else { x_bot };
        let (xl, xr) = if x_long < xs {
            (x_long, xs)
        } else {
            (xs, x_long)
        };
        x_long = x_long.wrapping_add(d_long);
        x_top = x_top.wrapping_add(d_top);
        x_bot = x_bot.wrapping_add(d_bot);
        let (u0, v0) = (u_row, v_row);
        u_row = u_row.wrapping_add(du_row);
        v_row = v_row.wrapping_add(dv_row);
        let x0 = ((xl - 0x8000 + 0xffff) >> 16).max(0);
        let x1 = ((xr - 0x8000 + 0xffff) >> 16).min(fw);
        if x1 <= x0 {
            continue;
        }
        drew = true;
        // u, v at the centre of pixel x0.
        let u = u0.wrapping_add(du.wrapping_mul(x0)).wrapping_add(du >> 1);
        let v = v0.wrapping_add(dv.wrapping_mul(x0)).wrapping_add(dv >> 1);
        let len = (x1 - x0) as usize;
        let zrow = depth
            .as_deref_mut()
            .filter(|d| d.rows.contains(&(y as u32)))
            .map(|d| &mut d.row(y as u32)[x0 as usize..][..len]);
        let at = y as usize * fwu + x0 as usize;
        let dest = &mut pixels[at..at + len];
        strip_span(dest, zrow, z, (u, du, v, dv), src, layer, place);
    }
    drew
}

/// One row of a strip: `dest` from texel (u, v) of the image, stepping (du, dv) a pixel (16.16),
/// hidden where `zrow` (the models' depth) is nearer than `z`.
#[allow(unused_variables)]
fn strip_span(
    dest: &mut [u16],
    zrow: Option<&mut [u16]>,
    z: u32,
    (u, du, v, dv): (i32, i32, i32, i32),
    src: Sprites<'_>,
    layer: u32,
    place: Option<Place>,
) {
    let light = crate::fog::light();
    let zd = (z >> 16) as u16;
    match src {
        Sprites::Cpu(s) => {
            let img = &s.images[s.frames[layer as usize] as usize];
            let (iw, ih) = (img.w as i32, img.h as i32);
            let (mut u, mut v) = (u, v);
            for (k, d) in dest.iter_mut().enumerate() {
                let t =
                    img.px[((v >> 16).clamp(0, ih - 1) * iw + (u >> 16).clamp(0, iw - 1)) as usize];
                if t != TRANSPARENT && zrow.as_ref().is_none_or(|zr| zd <= zr[k]) {
                    *d = crate::shade::mul565(crate::fog::mul565(t, light), shade());
                }
                u = u.wrapping_add(du);
                v = v.wrapping_add(dv);
            }
        }
        Sprites::Maggie(p) => {
            let Some(pl) = place else {
                return;
            };
            let (pu, pv) = (u + (i32::from(pl.x) << 16), v + (i32::from(pl.y) << 16));
            #[cfg(target_arch = "m68k")]
            {
                use crate::maggie::regs::*;
                match &zrow {
                    Some(zr) => {
                        w16(MODE, 0x000e);
                        w32(DEPTH_DEST, zr.as_ptr() as u32);
                        w32(DEPTH_START, z);
                        w32(DEPTH_DELTA, 0);
                    }
                    None => w16(MODE, 0x0004),
                }
                w32(PIX_DEST, dest.as_mut_ptr() as u32);
                w32(U_COORD, mag(pu, pl.log2));
                w32(V_COORD, mag(pv, pl.log2));
                w16(START_LENGTH, dest.len() as u16);
            }
            #[cfg(not(target_arch = "m68k"))]
            {
                let page = p.decoded_page(pl.page);
                let side = 1u32 << pl.log2;
                let (mut u, mut v) = (pu, pv);
                for (k, d) in dest.iter_mut().enumerate() {
                    let t = page[((v >> 16) as u32 & (side - 1)) as usize * side as usize
                        + ((u >> 16) as u32 & (side - 1)) as usize];
                    if t != TRANSPARENT && zrow.as_ref().is_none_or(|zr| zd <= zr[k]) {
                        *d = crate::shade::mul565(crate::fog::mul565(t, light), shade());
                    }
                    u = u.wrapping_add(du);
                    v = v.wrapping_add(dv);
                }
            }
        }
    }
}

fn cpu_rect(frame: &mut Frame16, r: &Rect, img: &Image, mut depth: Option<&mut DepthBand<'_>>) {
    let light = crate::fog::light();
    let z = depth.as_ref().map_or(0, |d| (d.depth_of(r.w) >> 16) as u16);
    let (iw, ih) = (img.w as i32, img.h as i32);
    let fw = frame.width as usize;
    let pixels = frame.pixels_mut();
    let mut v = r.v0;
    for py in r.py0..r.py1 {
        let Some(dx) = r.row_shift(py, fw as i32) else {
            v = v.wrapping_add(r.dv);
            continue;
        };
        let row = (v >> 16).clamp(0, ih - 1);
        let row = if r.mirror { ih - 1 - row } else { row } as usize;
        let src = &img.px[row * img.w as usize..(row + 1) * img.w as usize];
        let dst = &mut pixels[py as usize * fw..(py as usize + 1) * fw];
        let (x0, x1) = ((r.px0 + dx) as usize, (r.px1 + dx) as usize);
        let zrow = depth
            .as_deref_mut()
            .filter(|d| d.rows.contains(&(py as u32)))
            .map(|d| d.row(py as u32));
        let mut u = r.u0;
        for (x, d) in (x0..x1).zip(&mut dst[x0..x1]) {
            let col = (u >> 16).clamp(0, iw - 1);
            let col = if r.flip { iw - 1 - col } else { col } as usize;
            let t = src[col];
            if t != TRANSPARENT && zrow.as_ref().is_none_or(|zr| z <= zr[x]) {
                *d = crate::shade::mul565(crate::fog::mul565(t, light), shade());
            }
            u = u.wrapping_add(r.du);
        }
        v = v.wrapping_add(r.dv);
    }
}

/// One span a row. Texture positions in the page are 16.16 texels; Maggie takes 8:24 fractions
/// of the texture, which for a 1024 page is the 16.16 value shifted right by two.
fn maggie_rect(
    frame: &mut Frame16,
    r: &Rect,
    p: &SpritePages,
    pl: Place,
    mut depth: Option<&mut DepthBand<'_>>,
) {
    let z = depth.as_ref().map_or(0, |d| d.depth_of(r.w));
    #[cfg(not(target_arch = "m68k"))]
    let light = crate::fog::light();
    let (iw, ih) = (i32::from(pl.w), i32::from(pl.h));
    let ox = i32::from(pl.x) << 16;
    let (u_start, du) = if r.flip {
        (ox + (iw << 16) - 1 - r.u0, -r.du)
    } else {
        (ox + r.u0, r.du)
    };
    let len = r.px1 - r.px0;
    #[cfg(target_arch = "m68k")]
    {
        use crate::maggie::regs::*;
        w32(TEXTURE, p.page_ptr(pl.page) as u32);
        w16(TEX_SIZE, pl.log2);
        w16(MODE, 0x0004);
        w32(U_DELTA, mag(du, pl.log2));
        w32(V_DELTA, 0);
        w16(LIGHT, crate::fog::light());
        w32(LIGHT_RGBA, shade());
    }
    let fw = frame.width as usize;
    let pixels = frame.pixels_mut();
    let mut v = r.v0;
    for py in r.py0..r.py1 {
        let Some(dx) = r.row_shift(py, fw as i32) else {
            v = v.wrapping_add(r.dv);
            continue;
        };
        let x0 = (r.px0 + dx) as usize;
        let row = (v >> 16).clamp(0, ih - 1);
        let row = if r.mirror { ih - 1 - row } else { row };
        let tv = (i32::from(pl.y) + row) << 16 | 0x8000;
        let dest = &mut pixels[py as usize * fw + x0..][..len as usize];
        // Rows where the models left depth test against it (without writing it).
        let zrow = depth
            .as_deref_mut()
            .filter(|d| d.rows.contains(&(py as u32)))
            .map(|d| &mut d.row(py as u32)[x0..][..len as usize]);
        #[cfg(target_arch = "m68k")]
        {
            use crate::maggie::regs::*;
            match &zrow {
                Some(zr) => {
                    w16(MODE, 0x000e);
                    w32(DEPTH_DEST, zr.as_ptr() as u32);
                    w32(DEPTH_START, z);
                    w32(DEPTH_DELTA, 0);
                }
                None => w16(MODE, 0x0004),
            }
            w32(PIX_DEST, dest.as_mut_ptr() as u32);
            w32(U_COORD, mag(u_start, pl.log2));
            w32(V_COORD, mag(tv, pl.log2));
            w16(START_LENGTH, len as u16);
        }
        #[cfg(not(target_arch = "m68k"))]
        {
            // The stand-in: point samples, wrapping at the page edge as Maggie does.
            let page = &p.decoded[usize::from(pl.page)];
            let side = 1u32 << pl.log2;
            let ty = ((tv >> 16) as u32 & (side - 1)) as usize;
            let mut u = u_start;
            let zd = (z >> 16) as u16;
            for (k, d) in dest.iter_mut().enumerate() {
                let t = page[ty * side as usize + ((u >> 16) as u32 & (side - 1)) as usize];
                if t != TRANSPARENT && zrow.as_ref().is_none_or(|zr| zd <= zr[k]) {
                    *d = crate::shade::mul565(crate::fog::mul565(t, light), shade());
                }
                u = u.wrapping_add(du);
            }
        }
        v = v.wrapping_add(r.dv);
    }
}

/// The fog's map takes the sprite's own depth where its pixels are (`fog::cover`): a tree's crown
/// would else have the fog of the hill far behind it.
fn cover_fog(r: &Rect, p: &SpritePages, pl: Place, mut depth: Option<&mut DepthBand<'_>>) {
    if !crate::fog::on() {
        return;
    }
    let z = depth.as_ref().map_or(0, |d| (d.depth_of(r.w) >> 16) as u16);
    let (iw, ih) = (i32::from(pl.w), i32::from(pl.h));
    let (u_start, du) = if r.flip {
        ((iw << 16) - 1 - r.u0, -r.du)
    } else {
        (r.u0, r.du)
    };
    let page = p.page(pl.page);
    // Bytes a row of the page's blocks.
    let stride = 2usize << pl.log2;
    crate::fog::cover((r.px0, r.px1), (r.py0, r.py1), |x, y| {
        let u = (u_start + du * (x - r.px0)) >> 16;
        let v = ((r.v0 + r.dv * (y - r.py0)) >> 16).clamp(0, ih - 1);
        let v = if r.mirror { ih - 1 - v } else { v };
        let (tx, ty) = (
            (i32::from(pl.x) + u.clamp(0, iw - 1)) as usize,
            (i32::from(pl.y) + v) as usize,
        );
        let at = (ty >> 2) * stride + (tx >> 2) * 8;
        let Some(&[a, b, c, d, ref rows @ ..]) =
            page.get(at..at + 8).and_then(|b| b.as_array::<8>())
        else {
            return false;
        };
        // DXT1: with colour 0 not above colour 1, index 3 is clear.
        let clear = u16::from_le_bytes([a, b]) <= u16::from_le_bytes([c, d])
            && rows[ty & 3] >> (2 * (tx & 3)) & 3 == 3;
        !clear
            && depth
                .as_deref_mut()
                .filter(|d| d.rows.contains(&(y as u32)))
                .is_none_or(|d| z <= d.row(y as u32)[x as usize])
    });
}

/// The interface rectangles among `billboards` (selection frames, health and mana bars, the
/// selection band), in view-window pixels, blended over the frame with their alpha. They go over
/// every sprite: `draw_sprites` leaves them out.
pub fn draw_interface_rects(frame: &mut Frame16, billboards: &[BillboardInstance]) {
    let (w, h) = (frame.width as i32, frame.height as i32);
    let pixels = frame.pixels_mut();
    for b in billboards.iter().filter(|b| b.is_interface_rect()) {
        let (x0, y0) = (b.uv_min[0] as i32, b.uv_min[1] as i32);
        let (x1, y1) = (b.uv_max[0] as i32, b.uv_max[1] as i32);
        let (x0, x1, y0, y1) = (x0.max(0), x1.min(w), y0.max(0), y1.min(h));
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let [r, g, bl] = [0, 1, 2].map(|k| (b.tint[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        let src = rgb565(r, g, bl);
        let a = (b.tint[3].clamp(0.0, 1.0) * 32.0 + 0.5) as u32;
        let wide = spread565(src);
        for y in y0..y1 {
            let row = &mut pixels[(y * w + x0) as usize..(y * w + x1) as usize];
            if a >= 32 {
                row.fill(src);
                continue;
            }
            for p in row {
                *p = blend565(wide, *p, a);
            }
        }
    }
}

/// An RGB565 pixel with its green moved to the top half (`0b00000ggggggg00000rrrrr000000bbbbb`
/// spread as `0x07E0_F81F`), so one multiply blends all three channels.
#[inline]
pub fn spread565(c: u16) -> u32 {
    (u32::from(c) | u32::from(c) << 16) & 0x07E0_F81F
}

/// `src` (spread) over `dst` with alpha `a` in 32nds.
#[inline]
pub(crate) fn blend565(src: u32, dst: u16, a: u32) -> u16 {
    let d = spread565(dst);
    let mixed = ((src.wrapping_sub(d)).wrapping_mul(a) >> 5).wrapping_add(d) & 0x07E0_F81F;
    (mixed | mixed >> 16) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_view::camera::Camera;

    fn test_image() -> Vec<u8> {
        // A 2x2 image: top row red/transparent, bottom row blue/green.
        [
            [255, 0, 0, 255],
            [0, 0, 0, 0],
            [0, 0, 255, 255],
            [0, 255, 0, 255],
        ]
        .concat()
    }

    fn draw(sprites: Sprites<'_>) -> Frame16 {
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
        let stats = draw_sprites(
            &mut frame,
            &vp,
            &[b],
            &order,
            (sprites, None),
            None,
            (None, None),
        );
        assert_eq!(stats.drawn, 1);
        frame
    }

    #[test]
    fn soft_sprites_are_hidden_where_a_model_is_nearer() {
        // A half see-through white image 8 x 4 over a black frame 8 x 4; the models cover rows
        // 1..3, nearer than the sprite in columns 0..4.
        let rgba: Vec<u8> = (0..32).flat_map(|_| [128, 128, 128, 128]).collect();
        let img = crate::blend::SoftImage::from_premul_rgba(8, 4, &rgba);
        let mut frame = Frame16::new(8, 4);
        frame.clear();
        let r = Rect {
            px0: 0,
            px1: 8,
            py0: 0,
            py1: 4,
            u0: 0x8000,
            du: 0x10000,
            v0: 0x8000,
            dv: 0x10000,
            flip: false,
            mirror: false,
            w: 10.0,
            ripple: None,
        };
        let b = BillboardInstance {
            tint: [1.0; 4],
            ..Default::default()
        };
        let (w_near, rows) = (1.0, 1..3);
        let sprite_z = (crate::models::DepthBand::for_test(0..0, w_near, 8, &mut []).depth_of(r.w)
            >> 16) as u16;
        // The band's rows are indexed from the frame's top.
        let mut depth = vec![u16::MAX; 8 * 4];
        for row in depth.chunks_mut(8).take(3).skip(1) {
            row[..4].fill(sprite_z - 1);
        }
        let mut band = crate::models::DepthBand::for_test(rows, w_near, 8, &mut depth);
        set_shade(crate::shade::WHITE);
        soft_rect(&mut frame, &r, &img, &b, Some(&mut band));
        let p = frame.pixels();
        for y in 0..4 {
            for x in 0..8 {
                let hidden = (1..3).contains(&y) && x < 4;
                assert_eq!(p[y * 8 + x] == 0, hidden, "pixel {x},{y}");
            }
        }
    }

    /// The 2x2 test image as `b` over a 64x64 frame, through the water's passes.
    fn draw_in_water(b: BillboardInstance, order: SpritePassOrder, water: &Water<'_>) -> Frame16 {
        let rgba = test_image();
        let store = SpriteStore::new([(2, 2, rgba.as_slice())], vec![0]);
        let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        cam.distance = 10.0;
        cam.pitch = 0.0;
        let vp = cam.view_proj_matrix(1.0);
        let mut frame = Frame16::new(64, 64);
        frame.clear();
        let sprites = (Sprites::Cpu(&store), None);
        draw_sprites(
            &mut frame,
            &vp,
            &[b],
            &order,
            sprites,
            None,
            (None, Some(water)),
        );
        frame
    }

    fn rows_with(frame: &Frame16, c: u16) -> Vec<usize> {
        let p = frame.pixels();
        let mut rows: Vec<usize> = (0..64).filter(|y| p[y * 64..][..64].contains(&c)).collect();
        rows.dedup();
        rows
    }

    #[test]
    fn a_wading_sprite_is_cut_at_the_surface() {
        let cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        let mut b = BillboardInstance::new(cam.target, [4.0, 4.0], [0.0; 2], [1.0; 2]);
        b.anchor = [0.5, 0.5];
        // The surface through the sprite's middle: its bottom row (blue, green) is under it.
        b.flags |= FLAG_MEDIA_CLIP;
        b.media[0] = cam.target[1];
        let order = SpritePassOrder {
            sorted: 0..1,
            ..Default::default()
        };
        let water = Water {
            is_water: &|_, _| true,
            time: 0,
        };
        let frame = draw_in_water(b, order, &water);
        assert!(!rows_with(&frame, rgb565(255, 0, 0)).is_empty());
        assert!(rows_with(&frame, rgb565(0, 0, 255)).is_empty());
        assert!(rows_with(&frame, rgb565(0, 255, 0)).is_empty());
    }

    #[test]
    fn an_arrows_reflection_is_drawn_only_over_water() {
        let cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        // A velocity quad lying across the view, already mirrored under the surface.
        let mut b = BillboardInstance::new(cam.target, [-2.0, 2.0], [0.0; 2], [1.0; 2]);
        b.flags |= FLAG_REFLECTION | FLAG_VELOCITY_QUAD;
        b.anchor = [-1.0, 1.0];
        b.media = [1.0, 0.0, 0.0, 0.0];
        let order = SpritePassOrder {
            reflections: 0..1,
            ..Default::default()
        };
        let drawn = |wet: bool| {
            let is_water = move |_: f32, _: f32| wet;
            let frame = draw_in_water(
                b,
                order.clone(),
                &Water {
                    is_water: &is_water,
                    time: 0,
                },
            );
            frame.pixels().iter().filter(|&&p| p != 0).count()
        };
        assert!(drawn(true) > 0);
        assert_eq!(drawn(false), 0);
    }

    #[test]
    fn a_reflection_hangs_upside_down_under_the_surface_on_every_other_row() {
        let cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        // Feet on a surface a little under the eye, the image standing on it.
        let surface = cam.target[1] - 1.0;
        let mut b = BillboardInstance::new(
            [cam.target[0], surface, cam.target[2]],
            [4.0, 4.0],
            [0.0; 2],
            [1.0; 2],
        );
        b.anchor = [0.5, 1.0];
        b.flags |= FLAG_REFLECTION;
        b.media = [surface, surface, 0.0, 0.0];
        let order = SpritePassOrder {
            reflections: 0..1,
            ..Default::default()
        };
        let water = Water {
            is_water: &|_, _| true,
            time: 0,
        };
        let frame = draw_in_water(b, order.clone(), &water);
        let (red, blue) = (
            rows_with(&frame, rgb565(255, 0, 0)),
            rows_with(&frame, rgb565(0, 0, 255)),
        );
        assert!(!red.is_empty() && !blue.is_empty());
        // Upside down: the feet's row (blue) nearest the surface, the head's (red) below it.
        assert!(blue[0] < red[0]);
        // Under the horizon (row 32: the eye looks level) and only on even rows.
        assert!(blue[0] >= 32);
        assert!(red.iter().chain(&blue).all(|y| y % 2 == 0));
        // Over dry land nothing is drawn.
        let dry = Water {
            is_water: &|_, _| false,
            time: 0,
        };
        let frame = draw_in_water(b, order, &dry);
        assert!(frame.pixels().iter().all(|&p| p == 0));
    }

    #[test]
    fn a_smoke_reflection_is_blended_under_the_surface_on_every_other_row() {
        let cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
        let surface = cam.target[1] - 1.0;
        let mut b = BillboardInstance::new(
            [cam.target[0], surface, cam.target[2]],
            [4.0, 4.0],
            [0.0; 2],
            [1.0; 2],
        );
        b.anchor = [0.5, 1.0];
        b.flags |= FLAG_REFLECTION;
        b.media = [surface, surface, 0.0, 0.0];
        let order = SpritePassOrder {
            reflections: 0..1,
            ..Default::default()
        };
        // Half-transparent white smoke, premultiplied.
        let rgba = [128u8, 128, 128, 128].repeat(4);
        let soft = crate::blend::SoftSprites::new([(2, 2, rgba.as_slice())], vec![0]);
        let draw_over = |is_water: &dyn Fn(f32, f32) -> bool| {
            let store = SpriteStore::new([(2, 2, rgba.as_slice())], vec![0]);
            let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
            cam.distance = 10.0;
            cam.pitch = 0.0;
            let vp = cam.view_proj_matrix(1.0);
            let mut frame = Frame16::new(64, 64);
            frame.clear();
            let water = Water { is_water, time: 0 };
            let stats = draw_sprites(
                &mut frame,
                &vp,
                &[b],
                &order,
                (Sprites::Cpu(&store), Some(&soft)),
                None,
                (None, Some(&water)),
            );
            (frame, stats)
        };
        let (frame, stats) = draw_over(&|_, _| true);
        assert_eq!((stats.reflections, stats.blended), (1, 1));
        let p = frame.pixels();
        let rows: Vec<usize> = (0..64)
            .filter(|y| p[y * 64..][..64].iter().any(|&c| c != 0))
            .collect();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|&y| y >= 32 && y % 2 == 0), "{rows:?}");
        // Blended, so dimmer than the full white.
        assert!(p.iter().all(|&c| c != 0xffff));
        let (frame, _) = draw_over(&|_, _| false);
        assert!(frame.pixels().iter().all(|&c| c == 0));
    }

    #[test]
    fn a_sprite_in_front_of_the_camera_is_drawn_upright_with_its_transparent_texels_kept() {
        let rgba = test_image();
        let store = SpriteStore::new([(2, 2, rgba.as_slice())], vec![0]);
        let frame = draw(Sprites::Cpu(&store));
        let p = frame.pixels();
        let (red, blue, green) = (rgb565(255, 0, 0), rgb565(0, 0, 255), rgb565(0, 255, 0));
        let first_row = |c: u16| p.iter().position(|&x| x == c).map(|i| i / 64);
        assert!(first_row(green).is_some());
        // Red above blue (row 0 at the top), and the transparent texel left as it was.
        assert!(first_row(red) < first_row(blue));
        let reds = p.iter().filter(|&&x| x == red).count();
        assert_eq!(reds, p.iter().filter(|&&x| x == green).count());
    }

    /// As `encode_block`, the long way.
    fn encode_block_plainly(px: &[u32; 16]) -> [u8; 8] {
        let rgb = |p: u32| [(p >> 16) as u8, (p >> 8) as u8, p as u8];
        let opaque = |p: u32| p & 0x0100_0000 != 0;
        if !px.iter().any(|&p| opaque(p)) {
            return [0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];
        }
        let holes = px.iter().any(|&p| !opaque(p));
        // End points: real colours of the block, far apart: the texel lowest along the colours'
        // spread (the bounding box's diagonal), then the texel furthest from it, then the texel
        // furthest from that (ties along the diagonal cannot merge two colours).
        let (mut lo, mut hi) = ([255i32; 3], [0i32; 3]);
        for &p in px.iter().filter(|&&p| opaque(p)) {
            let c = rgb(p);
            for k in 0..3 {
                lo[k] = lo[k].min(i32::from(c[k]));
                hi[k] = hi[k].max(i32::from(c[k]));
            }
        }
        let axis = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let along = |c: [u8; 3]| -> i32 { (0..3).map(|k| i32::from(c[k]) * axis[k]).sum() };
        let dist = |a: [u8; 3], b: [u8; 3]| -> i32 {
            (0..3)
                .map(|k| (i32::from(a[k]) - i32::from(b[k])).pow(2))
                .sum()
        };
        let colours = || px.iter().filter(|&&p| opaque(p)).map(|&p| rgb(p));
        let start = colours().min_by_key(|&c| along(c)).unwrap_or_default();
        let furthest = |from: [u8; 3]| colours().max_by_key(|&c| dist(c, from)).unwrap_or(from);
        let e_hi = furthest(start);
        let e_lo = furthest(e_hi);
        let (h, l) = (
            rgb565(e_hi[0], e_hi[1], e_hi[2]),
            rgb565(e_lo[0], e_lo[1], e_lo[2]),
        );
        let (c0, c1) = if holes {
            (h.min(l), h.max(l))
        } else {
            (h.max(l), h.min(l))
        };
        let (pal, three) = dxt1_palette(c0, c1);
        let choices = if three { 3 } else { 4 };
        let mut bits = 0u32;
        for (i, &p) in px.iter().enumerate() {
            let k = if !opaque(p) {
                3
            } else if c0 == c1 {
                0
            } else {
                let c = rgb(p);
                (0..choices)
                    .min_by_key(|&k| {
                        (0..3)
                            .map(|j| {
                                let d = i32::from(pal[k][j]) - i32::from(c[j]);
                                d * d
                            })
                            .sum::<i32>()
                    })
                    .unwrap_or(0)
            };
            bits |= (k as u32) << (2 * i);
        }
        let (a, b, c) = (c0.to_le_bytes(), c1.to_le_bytes(), bits.to_le_bytes());
        [a[0], a[1], b[0], b[1], c[0], c[1], c[2], c[3]]
    }

    #[test]
    fn blocks_are_encoded_as_the_plain_way() {
        let mut seed = 9u32;
        let mut dice = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        for round in 0..40_000 {
            let spread = [1, 4, 20, 256][round % 4];
            let holes = [0, 1, 8, 15, 16][round % 5];
            // A few colours, as a palette's, so that ties happen.
            let base = [dice(256), dice(256), dice(256)];
            let few: [u32; 5] = core::array::from_fn(|_| {
                let c = base.map(|c| (c + dice(spread)).min(255));
                0x0100_0000 | c[0] << 16 | c[1] << 8 | c[2]
            });
            let px = core::array::from_fn(|_| {
                if dice(16) < holes {
                    0
                } else {
                    few[dice(5) as usize]
                }
            });
            assert_eq!(encode_block(&px), encode_block_plainly(&px), "{px:x?}");
        }
    }

    #[test]
    fn maggie_pages_draw_the_same_pixels_as_the_cpu_for_a_two_colour_image() {
        // Two colours and transparency fit one three-colour DXT1 block exactly.
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let rgba: Vec<u8> = [red, [0; 4], blue, red].concat();
        let images = [(2, 2, rgba.as_slice())];
        let store = SpriteStore::new(images, vec![0]);
        let pages = SpritePages::build(&images[..], vec![0], None);
        assert_eq!((pages.page_count(), pages.unplaced()), (1, 0));
        let (a, b) = (draw(Sprites::Cpu(&store)), draw(Sprites::Maggie(&pages)));
        assert!(a.pixels().iter().any(|&p| p != 0));
        let diff: Vec<(usize, usize, u16, u16)> = (0..64 * 64)
            .filter(|&i| a.pixels()[i] != b.pixels()[i])
            .map(|i| (i % 64, i / 64, a.pixels()[i], b.pixels()[i]))
            .collect();
        assert!(diff.is_empty(), "{diff:?}");
    }

    /// Images each in a set of its own, counting the texels asked for.
    struct InSets<'a>(&'a [(u32, u32, &'a [u8])], std::cell::Cell<u32>);

    impl Images for InSets<'_> {
        fn sizes(&self) -> Vec<(u32, u32)> {
            self.0.sizes()
        }

        fn key(&self, key: &mut Key) {
            self.0.key(key);
        }

        fn texels(&self, i: usize) -> std::borrow::Cow<'_, [u8]> {
            self.1.set(self.1.get() + 1);
            self.0.texels(i)
        }

        fn sets(&self) -> Option<Vec<(u64, Vec<usize>)>> {
            let key = |i: usize| {
                let mut k = Key::default();
                self.0[i..=i].key(&mut k);
                u64::from(k.finish()[0])
            };
            Some((0..self.0.len()).map(|i| (key(i), vec![i])).collect())
        }
    }

    #[test]
    fn images_kept_in_sets_make_the_same_pages_and_are_encoded_once() {
        let dir = std::env::temp_dir().join(format!("m2soft-sets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let texels = |n: u32, seed: u32| -> Vec<u8> {
            (0..n)
                .flat_map(|i| {
                    let v = (i * 7 + seed) as u8;
                    [v, v ^ 0x55, 255 - v, if i % 5 == 0 { 0 } else { 255 }]
                })
                .collect()
        };
        let (a, b, c) = (texels(9 * 6, 1), texels(16 * 3, 2), texels(5 * 21, 3));
        let first = [(9, 6, &a[..]), (16, 3, &b[..])];
        let second = [(5, 21, &c[..]), (16, 3, &b[..]), (9, 6, &a[..])];
        for (images, encoded) in [(&first[..], 2), (&second[..], 1), (&second[..], 0)] {
            let sets = InSets(images, Default::default());
            let kept = SpritePages::build(&sets, vec![0], Some(&dir));
            assert_eq!(sets.1.get(), encoded);
            assert_eq!(kept.from_cache, encoded == 0);
            let plain = SpritePages::build(images, vec![0], None);
            let bytes = |p: &SpritePages| p.store[p.base..][..p.store.len() - 32].to_vec();
            assert_eq!(bytes(&kept), bytes(&plain));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn own_textures_draw_the_same_pixels_as_pages_and_the_cpu() {
        // 9x6 texels of red, blue and holes: two colours a block, so DXT1 keeps them exact, in
        // a 32x32 texture of its own.
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let rgba: Vec<u8> = (0..9 * 6)
            .flat_map(|i| match (i % 9 + i / 9) % 3 {
                0 => red,
                1 => blue,
                _ => [0; 4],
            })
            .collect();
        let images = [(9, 6, rgba.as_slice())];
        let store = SpriteStore::new(images, vec![0]);
        let pages = SpritePages::build(&images[..], vec![0], None);
        let own = SpritePages::build_as(&images[..], vec![0], None, Layout::Own);
        assert_eq!(own.place(0).map(|p| (p.page, p.log2)), Some((0, 5)));
        assert_eq!(own.bytes() - 32, 32 * 32 / 2);
        let cpu = draw(Sprites::Cpu(&store));
        assert!(cpu.pixels().iter().any(|&p| p != 0));
        for maggie in [&pages, &own] {
            let m = draw(Sprites::Maggie(maggie));
            let diff = (0..64 * 64)
                .filter(|&i| cpu.pixels()[i] != m.pixels()[i])
                .count();
            assert_eq!(diff, 0);
        }
    }

    #[test]
    fn maggie_coordinates_are_fractions_of_the_texture() {
        for log2 in 5..=10u16 {
            let side = 1i32 << log2;
            assert_eq!(mag(side << 16, log2), 1 << 24);
            assert_eq!(mag(1 << 16, log2), (1u32 << 24) >> log2);
        }
        assert_eq!(mag(-(1 << 16), 5), (-(1i32 << 19)) as u32);
    }

    #[test]
    fn dxt1_end_points_are_colours_of_the_block() {
        let px: [u32; 16] = core::array::from_fn(|i| match i % 3 {
            0 => 0x01ff_0000,
            1 => 0x0100_00ff,
            _ => 0x0100_ff00,
        });
        let blk = encode_block(&px);
        let ends = [
            u16::from_le_bytes([blk[0], blk[1]]),
            u16::from_le_bytes([blk[2], blk[3]]),
        ];
        let colours = [rgb565(255, 0, 0), rgb565(0, 0, 255), rgb565(0, 255, 0)];
        assert!(ends.iter().all(|e| colours.contains(e)), "{ends:04x?}");
    }

    #[test]
    fn packing_keeps_images_apart_on_block_boundaries() {
        let sizes = [(3, 5), (4, 4), (1000, 2), (2000, 3), (7, 9)];
        let (places, pages) = pack(&sizes);
        assert_eq!(pages, 1);
        assert_eq!(places[3], UNPLACED);
        for (i, a) in places.iter().enumerate().filter(|(_, p)| **p != UNPLACED) {
            assert!(a.x % 4 == 0 && a.y % 4 == 0);
            for b in places[i + 1..].iter().filter(|p| **p != UNPLACED) {
                let apart = a.x + cell(a.w.into()) as u16 <= b.x
                    || b.x + cell(b.w.into()) as u16 <= a.x
                    || a.y + cell(a.h.into()) as u16 <= b.y
                    || b.y + cell(b.h.into()) as u16 <= a.y;
                assert!(apart, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn interface_blend_matches_per_channel_mixing() {
        let (src, dst) = (rgb565(255, 128, 0), rgb565(0, 64, 255));
        assert_eq!(blend565(spread565(src), dst, 0), dst);
        let half = blend565(spread565(src), dst, 16);
        let ch = |c: u16, shift: u32, mask: u16| (c >> shift) & mask;
        for (shift, mask) in [(11, 31), (5, 63), (0, 31)] {
            let want = (ch(src, shift, mask) + ch(dst, shift, mask)) / 2;
            assert!(
                ch(half, shift, mask).abs_diff(want) <= 1,
                "channel at {shift}"
            );
        }
    }
}

#[cfg(test)]
mod quad_walk_tests {
    use super::*;

    /// The pixels of row `y` a convex polygon covers, by intersecting the row's centre line with
    /// its edges (the same ceil(x - 0.5) rule).
    fn reference(c: &[[f32; 4]; 4], y: i32) -> Option<(i32, i32)> {
        let yc = y as f32 + 0.5;
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for k in 0..4 {
            let (p, q) = (c[k], c[(k + 1) & 3]);
            let (a, b) = if p[1] < q[1] { (p, q) } else { (q, p) };
            if a[1] <= yc && yc < b[1] {
                let x = a[0] + (yc - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
        (lo <= hi).then(|| ((lo - 0.5).ceil() as i32, (hi - 0.5).ceil() as i32))
    }

    #[test]
    fn rows_match_a_scanline_reference() {
        let mut seed = 0x2545_f491u32;
        let mut rnd = |lo: f32, hi: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            lo + (seed >> 8) as f32 / (1u32 << 24) as f32 * (hi - lo)
        };
        let mut rows = 0;
        for _ in 0..2000 {
            // A parallelogram (a projected streak or tile): a corner and two sides.
            let (x, y) = (rnd(-20.0, 660.0), rnd(-20.0, 500.0));
            let (ax, ay, bx, by) = (
                rnd(-40.0, 40.0),
                rnd(-40.0, 40.0),
                rnd(-6.0, 6.0),
                rnd(-6.0, 6.0),
            );
            let mut c = [
                [x, y, 0.5, 0.5],
                [x + ax, y + ay, 7.5, 0.5],
                [x + ax + bx, y + ay + by, 7.5, 31.5],
                [x + bx, y + by, 0.5, 31.5],
            ];
            if rnd(0.0, 1.0) < 0.5 {
                c.reverse();
            }
            let Some(mut w) = QuadWalk::new(&c, 480) else {
                continue;
            };
            for y in w.ya..w.yb {
                let (l, r, _, _) = w.row(y);
                let got = ((l - 0x8000 + 0xffff) >> 16, (r - 0x8000 + 0xffff) >> 16);
                let want = reference(&c, y).unwrap_or(got);
                // 16.16 stepping may move an edge by a pixel where it passes a pixel centre.
                assert!(
                    (got.0 - want.0).abs() <= 1 && (got.1 - want.1).abs() <= 1,
                    "{c:?} row {y}: {got:?} vs {want:?}"
                );
                rows += 1;
            }
        }
        assert!(rows > 10_000, "{rows} rows");
    }

    #[test]
    fn texture_matches_the_corners() {
        let c = [
            [100.0, 100.0, 0.5, 0.5],
            [140.0, 110.0, 7.5, 0.5],
            [141.0, 140.0, 7.5, 31.5],
            [101.0, 130.0, 0.5, 31.5],
        ];
        let w = QuadWalk::new(&c, 480).unwrap();
        // u, v at a corner from the plane: u = u_row(y) + du * x, back at the first row.
        let y0 = w.ya as f32 + 0.5;
        let at = |x: f32, y: f32| {
            let dy = y - y0;
            (
                (w.u_row as f32 + w.du_row as f32 * dy + w.du as f32 * x) / 65536.0,
                (w.v_row as f32 + w.dv_row as f32 * dy + w.dv as f32 * x) / 65536.0,
            )
        };
        for p in &c[..3] {
            let (u, v) = at(p[0], p[1]);
            assert!(
                (u - p[2]).abs() < 0.01 && (v - p[3]).abs() < 0.01,
                "{p:?}: {u} {v}"
            );
        }
    }
}
