//! The landscape's pixels through Maggie, the V4's span rasteriser: an optional look for speed
//! (`m2frame --maggie`), never the original one. The CPU still culls, sorts and walks the edges
//! (`fast`); Maggie fills each span from a DXT1 copy of the landscape texture with its bilinear
//! filter, where the software path reproduces the original two-texel filter.
//!
//! Maggie takes square power-of-two DXT1 textures, so the landscape texture is cut into 256x256
//! tiles. Each holds 240 texels of content (a whole number of cells, so a triangle never spans two
//! tiles) inside an 8-texel border copied from the neighbouring texels, because the bilinear
//! filter wraps at a texture's edge. Texture positions stay 16.16 texels: for a 256 texture,
//! Maggie's 8:24 normalised coordinates are the same numbers.
//!
//! On the 68k the spans go to Maggie's registers. Elsewhere a software stand-in (DXT1 decode and
//! a bilinear sample) draws them, to check tiles and coordinates without the hardware.

use crate::Landscape;

pub const TILE: i32 = 256;
pub const BORDER: i32 = 8;
pub const CONTENT: i32 = TILE - 2 * BORDER;
/// The cells a texture tile covers on a side, for `FastLandscape::with_lod`.
pub fn cells_per_tile(land: &crate::Landscape, cell_cols: u32) -> u32 {
    (CONTENT / (land.tex_w / cell_cols) as i32) as u32
}

/// Mip levels a tile carries: 256, 128, 64 and 32 texels (Maggie's chain ends at 32).
pub const LEVELS: usize = 4;
/// One level's bytes (DXT1: 8 bytes a 4x4 block).
const fn level_bytes(level: usize) -> usize {
    ((TILE as usize) >> level) * ((TILE as usize) >> level) / 2
}
/// A tile's bytes: its mip chain, largest level first, as maggie.library lays textures out
/// (`GetTextureMipMapOffset`). The texture address is the first level's.
pub(crate) const TILE_BYTES: usize =
    level_bytes(0) + level_bytes(1) + level_bytes(2) + level_bytes(3);

/// The landscape texture as Maggie tiles.
pub struct MaggieLandscape {
    /// All tiles, each `TILE_BYTES`, the first at `base` (32-byte aligned within `store`).
    store: Vec<u8>,
    base: usize,
    tiles_x: i32,
    /// Grid cells a tile holds along each axis, and the grid's columns plus one (vertex row).
    cells_per_tile: i32,
    vertex_cols: u32,
    /// Texels a cell (the texture is a whole number of texels per cell).
    texels_per_cell: i32,
    /// Where the last span's tail goes (Maggie keeps a span's last 8 bytes until another span
    /// starts, and the next user of Maggie would write them there): allocated at run time (no
    /// relocated address involved) and never freed.
    #[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
    sink: *mut u32,
    by_triangle: Vec<MagTri>,
    /// Each tile's levels, decoded for the software stand-in.
    #[cfg(not(target_arch = "m68k"))]
    decoded: Vec<[Vec<u16>; LEVELS]>,
    /// Whether Maggie samples the mip chain (`texSize | $10`). Off by default: on the V4 it
    /// changed no frame time at any of the three test cameras, and it softens the far landscape.
    pub mip: bool,
}

/// The cache file's key: FNV-1a over the texels (a word at a time) and the sizes, with the
/// encoder's version, so a changed encoder or landscape never reads a stale file.
fn cache_key(texels: &[u8], size: [i32; 4]) -> u64 {
    const ENCODER_VERSION: u64 = 2;
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ ENCODER_VERSION;
    let mut mix = |w: u64| h = (h ^ w).wrapping_mul(0x0000_0100_0000_01b3);
    for v in size {
        mix(v as u32 as u64);
    }
    let (words, rest) = texels.as_chunks::<4>();
    for &w in words {
        mix(u64::from(u32::from_le_bytes(w)));
    }
    for &b in rest {
        mix(u64::from(b));
    }
    h
}

/// What a triangle's spans need: its tile, and the tile's origin to subtract from texture
/// positions (16.16 texels).
#[derive(Clone, Copy)]
#[repr(C)] // read by fast.rs's m2soft_draw_run: keep the layout
pub struct MagTri {
    pub tile: u32,
    pub u_origin: i32,
    pub v_origin: i32,
}

impl MaggieLandscape {
    /// `tris` in the fast path's order (`FastLandscape::tris`): each one's tile is found once
    /// here, not per frame.
    pub fn new(land: &Landscape, cell_cols: u32, cell_rows: u32, tris: &[[u32; 3]]) -> Self {
        Self::with_cache(land, cell_cols, cell_rows, tris, None)
    }

    /// As `new`, keeping the encoded tiles in `cache_dir` (one file per landscape, named by a
    /// hash of its texels and size): encoding them takes seconds on the V4, reading them back
    /// a fraction of that. A missing or unwritable directory only costs the encoding.
    pub fn with_cache(
        land: &Landscape,
        cell_cols: u32,
        cell_rows: u32,
        tris: &[[u32; 3]],
        cache_dir: Option<&std::path::Path>,
    ) -> Self {
        let (tw, th) = (land.tex_w as i32, land.tex_h as i32);
        let texels_per_cell = tw / cell_cols as i32;
        assert_eq!(
            texels_per_cell * cell_cols as i32,
            tw,
            "texels a cell must be whole"
        );
        assert_eq!(
            th / cell_rows as i32,
            texels_per_cell,
            "square cells expected"
        );
        let cells_per_tile = CONTENT / texels_per_cell;
        let tiles_x = (cell_cols as i32 + cells_per_tile - 1) / cells_per_tile;
        let tiles_y = (cell_rows as i32 + cells_per_tile - 1) / cells_per_tile;
        let n = (tiles_x * tiles_y) as usize;
        let mut store = vec![0u8; n * TILE_BYTES + 32];
        let base = store.as_ptr().align_offset(32);
        let tiles = base..base + n * TILE_BYTES;
        let cache = cache_dir.map(|d| {
            d.join(format!(
                "m2tiles-{:016x}.bin",
                cache_key(&land.texels, [tw, th, cell_cols as i32, cell_rows as i32])
            ))
        });
        let cached = cache
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .filter(|b| b.len() == tiles.len());
        if let Some(bytes) = cached {
            store[tiles].copy_from_slice(&bytes);
        } else {
            let step = cells_per_tile * texels_per_cell;
            let texel = |x: i32, y: i32| {
                let i = ((y.clamp(0, th - 1) * tw + x.clamp(0, tw - 1)) * 4) as usize;
                [land.texels[i], land.texels[i + 1], land.texels[i + 2]]
            };
            for ty in 0..tiles_y {
                for tx in 0..tiles_x {
                    let (ox, oy) = (tx * step - BORDER, ty * step - BORDER);
                    let at = base + ((ty * tiles_x + tx) as usize) * TILE_BYTES;
                    let mut level: Vec<[u8; 3]> = (0..TILE * TILE)
                        .map(|i| texel(ox + i % TILE, oy + i / TILE))
                        .collect();
                    let mut off = at;
                    for l in 0..LEVELS {
                        let size = TILE >> l;
                        if l > 0 {
                            level = box_half(&level, size * 2);
                        }
                        let out = &mut store[off..off + level_bytes(l)];
                        encode_dxt1(out, size, |x, y| level[(y * size + x) as usize]);
                        off += level_bytes(l);
                    }
                }
            }
            if let Some(p) = &cache {
                // A partial file would be rejected by its length next time.
                let _ = std::fs::write(p, &store[tiles]);
            }
        }
        #[cfg(not(target_arch = "m68k"))]
        let decoded = (0..n)
            .map(|k| {
                let mut off = base + k * TILE_BYTES;
                core::array::from_fn(|l| {
                    let d = decode_dxt1(&store[off..off + level_bytes(l)], TILE >> l);
                    off += level_bytes(l);
                    d
                })
            })
            .collect();
        let mut this = Self {
            store,
            base,
            tiles_x,
            cells_per_tile,
            vertex_cols: cell_cols + 1,
            texels_per_cell,
            sink: sink(SinkSlot::Landscape),
            by_triangle: Vec::new(),
            #[cfg(not(target_arch = "m68k"))]
            decoded,
            mip: false,
        };
        this.by_triangle = tris.iter().map(|&t| this.triangle(t)).collect();
        this
    }

    /// The tile of triangle `ti` (an index into `FastLandscape::tris`).
    #[inline(always)]
    pub fn tri(&self, ti: usize) -> MagTri {
        self.by_triangle[ti]
    }

    /// The tile of the cell holding the triangle with these grid vertices.
    fn triangle(&self, t: [u32; 3]) -> MagTri {
        let col = t
            .map(|v| v % self.vertex_cols)
            .into_iter()
            .min()
            .unwrap_or(0) as i32;
        let row = t
            .map(|v| v / self.vertex_cols)
            .into_iter()
            .min()
            .unwrap_or(0) as i32;
        let (tx, ty) = (col / self.cells_per_tile, row / self.cells_per_tile);
        let step = self.cells_per_tile * self.texels_per_cell;
        MagTri {
            tile: (ty * self.tiles_x + tx) as u32,
            u_origin: (tx * step - BORDER) << 16,
            v_origin: (ty * step - BORDER) << 16,
        }
    }

    /// A tile's DXT1 data (32-byte aligned), as Maggie reads it.
    /// Every triangle's `MagTri`, in `FastLandscape::tris` order.
    pub fn by_triangle(&self) -> &[MagTri] {
        &self.by_triangle
    }

    pub fn tile_ptr(&self, tile: u32) -> *const u8 {
        self.store[self.base + tile as usize * TILE_BYTES..].as_ptr()
    }
}

/// Half a square RGB level's size (`size` its side): each texel the mean of four.
fn box_half(src: &[[u8; 3]], size: i32) -> Vec<[u8; 3]> {
    let half = size / 2;
    (0..half * half)
        .map(|i| {
            let (x, y) = (2 * (i % half), 2 * (i / half));
            let at = |dx: i32, dy: i32| src[((y + dy) * size + x + dx) as usize];
            let q = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
            core::array::from_fn(|k| {
                ((q.iter().map(|c| u16::from(c[k])).sum::<u16>() + 2) / 4) as u8
            })
        })
        .collect()
}

/// Encode a `size` x `size` RGB texture as DXT1, four-colour blocks (no transparency): for each
/// 4x4 block the corners of the colours' bounding box as end points, each texel the nearest of
/// the four colours.
fn encode_dxt1(out: &mut [u8], size: i32, texel: impl Fn(i32, i32) -> [u8; 3]) {
    let blocks = size / 4;
    for by in 0..blocks {
        for bx in 0..blocks {
            let px: [[u8; 3]; 16] =
                core::array::from_fn(|i| texel(bx * 4 + (i as i32 & 3), by * 4 + (i as i32 >> 2)));
            let mut lo = [255u8; 3];
            let mut hi = [0u8; 3];
            for p in &px {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            let (mut c0, mut c1) = (to565(hi), to565(lo));
            if c0 < c1 {
                core::mem::swap(&mut c0, &mut c1);
            }
            let palette = dxt1_palette(c0, c1);
            let mut bits = 0u32;
            if c0 != c1 {
                for (i, p) in px.iter().enumerate() {
                    let best = (0..4)
                        .min_by_key(|&k| {
                            (0..3)
                                .map(|c| {
                                    let d = i32::from(palette[k][c]) - i32::from(p[c]);
                                    d * d
                                })
                                .sum::<i32>()
                        })
                        .unwrap_or(0);
                    bits |= (best as u32) << (2 * i);
                }
            }
            let at = ((by * blocks + bx) * 8) as usize;
            out[at..at + 2].copy_from_slice(&c0.to_le_bytes());
            out[at + 2..at + 4].copy_from_slice(&c1.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&bits.to_le_bytes());
        }
    }
}

fn to565(c: [u8; 3]) -> u16 {
    crate::fast::rgb565(c[0], c[1], c[2])
}

fn from565(c: u16) -> [u8; 3] {
    let (r, g, b) = ((c >> 11) as u8, (c >> 5 & 63) as u8, (c & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// The four colours of a four-colour DXT1 block (c0 > c1), or c0 four times when equal.
fn dxt1_palette(c0: u16, c1: u16) -> [[u8; 3]; 4] {
    let (a, b) = (from565(c0), from565(c1));
    let mix = |wa: u16, wb: u16| {
        core::array::from_fn(|k| ((u16::from(a[k]) * wa + u16::from(b[k]) * wb) / 3) as u8)
    };
    [a, b, mix(2, 1), mix(1, 2)]
}

#[cfg(not(target_arch = "m68k"))]
fn decode_dxt1(tile: &[u8], size: i32) -> Vec<u16> {
    let blocks = (size / 4) as usize;
    let mut out = vec![0u16; (size * size) as usize];
    for (b, blk) in tile.as_chunks::<8>().0.iter().enumerate() {
        let c0 = u16::from_le_bytes([blk[0], blk[1]]);
        let c1 = u16::from_le_bytes([blk[2], blk[3]]);
        let bits = u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]);
        let pal = dxt1_palette(c0, c1);
        let (bx, by) = (b % blocks, b / blocks);
        for i in 0..16 {
            let p = pal[(bits >> (2 * i) & 3) as usize];
            out[(by * 4 + i / 4) * size as usize + bx * 4 + i % 4] = to565(p);
        }
    }
    out
}

/// Spans for one frame. On the 68k: Maggie's registers (one user at a time; the caller holds the
/// V4's Maggie by agreement). Elsewhere: the software stand-in, into `pixels`.
pub struct MaggieSpans<'a> {
    pub land: &'a MaggieLandscape,
}

/// Where Maggie's span tails go: 64 bytes that are never freed, not even when the program ends
/// (on the 68k an exec block; Maggie delivers a tail only when a later span starts, which may be
/// the next program's first one).
#[cfg_attr(not(target_arch = "m68k"), allow(unused_variables))]
pub(crate) fn sink(slot: SinkSlot) -> *mut u32 {
    #[cfg(target_arch = "m68k")]
    {
        unsafe extern "C" {
            fn __amiga_rt_maggie_sink(flush: Option<extern "C" fn()>) -> *mut u32;
        }
        extern "C" fn at_exit() {
            flush_tails();
        }
        // SAFETY: returns the same never-freed block every time (or null if exec had no memory);
        // the first call also has `flush_tails` run at exit.
        let s = unsafe { __amiga_rt_maggie_sink(Some(at_exit)) };
        if !s.is_null() {
            // SAFETY: inside the 256-byte block: 64 bytes a slot.
            return unsafe { s.add(16 * slot as usize + 1) };
        }
    }
    Box::leak(Box::new([0u32; 16])).as_mut_ptr()
}

/// For the step log: the landscape's sink address and exec's memory attributes for it.
pub fn sink_info() -> (usize, u32) {
    let s = sink(SinkSlot::Landscape);
    #[cfg(target_arch = "m68k")]
    {
        unsafe extern "C" {
            fn __amiga_rt_mem_type(p: *mut u32) -> u32;
        }
        // SAFETY: exec's TypeOfMem only looks the address up.
        return (s as usize, unsafe { __amiga_rt_mem_type(s) });
    }
    #[allow(unreachable_code)]
    (s as usize, 0)
}

/// Which part of the sink a user's tails go to: each its own. One sink shared by the landscape and
/// the sprites hung the V4 in the first frame's sprites, every run (2026-12-20); separate slots
/// run, whatever their alignment. Why sharing hangs Maggie is not known.
#[derive(Clone, Copy)]
#[cfg_attr(not(target_arch = "m68k"), allow(dead_code))]
pub(crate) enum SinkSlot {
    Landscape = 0,
    Sprites = 1,
    Flush = 2,
}

/// Delivers both of Maggie's pending tails (colour and depth) into the sink, so that no later
/// span writes into a frame or depth buffer that has since been freed. Call before freeing any
/// buffer Maggie drew into, and before the program ends.
pub fn flush_tails() {
    #[cfg(target_arch = "m68k")]
    {
        use regs::*;
        let s = sink(SinkSlot::Flush);
        // SAFETY: the slot's 60 bytes: colour in the first 32, depth in the next 28.
        let z = unsafe { s.add(8) };
        // Depth written (16-bit out, z test and write): the depth stream's tail moves to the sink.
        w16(MODE, 0x0006);
        w32(DEPTH_DEST, z as u32);
        w32(DEPTH_START, 0);
        w32(DEPTH_DELTA, 0);
        w32(PIX_DEST, s as u32);
        w16(START_LENGTH, 1);
        w16(START_LENGTH, 1);
        // Then colour alone, so the last pending tail is a colour one into the sink as well.
        w16(MODE, 0x0004);
        w32(PIX_DEST, s as u32);
        w16(START_LENGTH, 1);
        w16(START_LENGTH, 1);
    }
}

#[cfg(target_arch = "m68k")]
pub(crate) mod regs {
    //! Maggie's registers at $DFF250 (maggie.library's `maggie_internal.h`). Write-only.
    pub const BASE: usize = 0xdff250;
    pub const TEXTURE: usize = 0;
    pub const PIX_DEST: usize = 4;
    pub const DEPTH_DEST: usize = 8;
    pub const START_LENGTH: usize = 14;
    pub const TEX_SIZE: usize = 16;
    pub const MODE: usize = 18;
    pub const MODULO: usize = 22;
    pub const U_DELTA_DELTA: usize = 24;
    pub const V_DELTA_DELTA: usize = 28;
    pub const U_COORD: usize = 32;
    pub const V_COORD: usize = 36;
    pub const U_DELTA: usize = 40;
    pub const V_DELTA: usize = 44;
    pub const LIGHT: usize = 48;
    pub const LIGHT_DELTA: usize = 50;
    pub const LIGHT_RGBA: usize = 52;
    pub const DEPTH_START: usize = 56;
    pub const DEPTH_DELTA: usize = 60;

    #[inline(always)]
    pub fn w32(off: usize, v: u32) {
        // SAFETY: a Maggie register on the V4 (fixed I/O address, always mapped).
        unsafe { core::ptr::write_volatile((BASE + off) as *mut u32, v) }
    }

    #[inline(always)]
    pub fn w16(off: usize, v: u16) {
        // SAFETY: as in `w32`.
        unsafe { core::ptr::write_volatile((BASE + off) as *mut u16, v) }
    }
}

impl MaggieSpans<'_> {
    /// Per-frame state: 16-bit output, bilinear, no depth, full light.
    pub fn begin(&self) {
        #[cfg(target_arch = "m68k")]
        {
            use regs::*;
            w16(MODE, 0x0005);
            w16(MODULO, 2);
            w16(TEX_SIZE, if self.land.mip { 0x18 } else { 8 });
            w32(U_DELTA_DELTA, 0);
            w32(V_DELTA_DELTA, 0);
            w16(LIGHT, 0xffff);
            w16(LIGHT_DELTA, 0);
            w32(LIGHT_RGBA, 0x00ff_ffff);
        }
    }

    /// Per-triangle state: its tile and texture steps (16.16 texels a pixel).
    #[inline(always)]
    pub fn triangle(&self, t: &MagTri, _dudx: i32, _dvdx: i32) {
        #[cfg(target_arch = "m68k")]
        {
            use regs::*;
            w32(TEXTURE, self.land.tile_ptr(t.tile) as u32);
            w32(U_DELTA, _dudx as u32);
            w32(V_DELTA, _dvdx as u32);
        }
        #[cfg(not(target_arch = "m68k"))]
        let _ = t;
    }

    /// One span of `len` (1..=2047) pixels from `dest`, texture position (u, v) in the tile.
    ///
    /// # Safety
    /// `dest` must hold `len` pixels.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    pub unsafe fn span(
        &self,
        dest: *mut u16,
        len: i32,
        u: i32,
        v: i32,
        _t: &MagTri,
        _dudx: i32,
        _dvdx: i32,
    ) {
        // SAFETY: the caller's contract (the span is inside the frame).
        unsafe { crate::fog::before(dest, len as usize) };
        #[cfg(target_arch = "m68k")]
        {
            use regs::*;
            w32(PIX_DEST, dest as u32);
            w32(U_COORD, u as u32);
            w32(V_COORD, v as u32);
            w16(START_LENGTH, len as u16);
        }
        #[cfg(not(target_arch = "m68k"))]
        {
            let light = crate::fog::light();
            // Maggie picks the level from the larger texture step along the span.
            let step = _dudx.unsigned_abs().max(_dvdx.unsigned_abs()) >> 16;
            let level = if self.land.mip {
                (u32::BITS - step.leading_zeros())
                    .saturating_sub(1)
                    .min(LEVELS as u32 - 1)
            } else {
                0
            };
            let tex = &self.land.decoded[_t.tile as usize][level as usize];
            let (mut u, mut v) = (u, v);
            for i in 0..len as usize {
                // SAFETY: the caller's contract.
                unsafe {
                    *dest.add(i) = crate::fog::mul565(
                        bilinear(tex, TILE >> level, u >> level, v >> level),
                        light,
                    )
                };
                u = u.wrapping_add(_dudx);
                v = v.wrapping_add(_dvdx);
            }
        }
    }

    /// Send the last span's tail to the sink: before the CPU reads the frame, and before exit.
    pub fn finish(&self) {
        #[cfg(target_arch = "m68k")]
        {
            use regs::*;
            w32(PIX_DEST, self.land.sink as u32);
            w16(START_LENGTH, 1);
            // A second span makes the first one's writes land (only one span is ever in flight).
            w16(START_LENGTH, 1);
        }
    }
}

/// The stand-in's bilinear sample: texel corners at whole coordinates, wrapping as Maggie does.
#[cfg(not(target_arch = "m68k"))]
fn bilinear(tex: &[u16], size: i32, u: i32, v: i32) -> u16 {
    let m = size - 1;
    let (x, y) = ((u >> 16) & m, (v >> 16) & m);
    let (fx, fy) = ((u >> 8) & 0xff, (v >> 8) & 0xff);
    let at = |x: i32, y: i32| from565(tex[((y & m) * size + (x & m)) as usize]);
    let (a, b, c, d) = (at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1));
    let px: [u8; 3] = core::array::from_fn(|k| {
        let top = i32::from(a[k]) * (256 - fx) + i32::from(b[k]) * fx;
        let bot = i32::from(c[k]) * (256 - fx) + i32::from(d[k]) * fx;
        ((top * (256 - fy) + bot * fy) >> 16) as u8
    });
    to565(px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxt1_round_trip_is_close() {
        let mut out = vec![0u8; level_bytes(0)];
        let f = |x: i32, y: i32| [(x / 2) as u8, (y / 2) as u8, ((x + y) / 4) as u8];
        encode_dxt1(&mut out, TILE, f);
        let back = decode_dxt1(&out, TILE);
        let mut worst = 0;
        for y in 0..TILE {
            for x in 0..TILE {
                let a = f(x, y);
                let b = from565(back[(y * TILE + x) as usize]);
                for k in 0..3 {
                    worst = worst.max((i32::from(a[k]) - i32::from(b[k])).abs());
                }
            }
        }
        // Smooth gradients: a block's colours lie close to its line between the end points.
        assert!(worst <= 24, "worst channel error {worst}");
    }

    #[test]
    fn a_tile_carries_its_mip_chain_as_maggie_library_lays_it_out() {
        // GetTextureSize(DXT1, 8) in maggie_texture.c: 256, 128, 64 and 32 texel levels.
        assert_eq!(TILE_BYTES, (256 * 256 + 128 * 128 + 64 * 64 + 32 * 32) / 2);
        let flat = vec![[200u8, 100, 50]; 16];
        assert_eq!(box_half(&flat, 4), vec![[200, 100, 50]; 4]);
        let checker: Vec<[u8; 3]> = (0..16)
            .map(|i| {
                if (i % 4 + i / 4) % 2 == 0 {
                    [0; 3]
                } else {
                    [255; 3]
                }
            })
            .collect();
        assert!(box_half(&checker, 4).iter().all(|c| *c == [128; 3]));
    }
}
