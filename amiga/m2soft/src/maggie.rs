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

/// The `lift` of a landscape drawn without fog: what rounding down to RGB565, in the texture and
/// again in the frame, takes from each channel on average.
pub const LIFT: [u8; 3] = [5, 4, 6];

fn lifted(px: [u8; 3], lift: [u8; 3]) -> [u8; 3] {
    let up = |k: usize| px[k].saturating_add(lift[k]);
    [up(0), up(1), up(2)]
}

/// The landscape texture as Maggie tiles.
pub struct MaggieLandscape {
    /// All tiles, each `TILE_BYTES`, the first at `base` (32-byte aligned within `store`).
    store: Vec<u8>,
    base: usize,
    tiles_x: i32,
    tiles_y: i32,
    /// The landscape's texels, across and down.
    size: (i32, i32),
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
    /// Added to every texel's channels (`with_cache`).
    lift: [u8; 3],
    /// Each tile's levels, decoded for the software stand-in.
    #[cfg(not(target_arch = "m68k"))]
    decoded: Vec<[Vec<[u8; 3]>; LEVELS]>,
    /// Whether Maggie samples the mip chain (`texSize | $10`). Off by default: on the V4 it
    /// changed no frame time at any of the three test cameras, and it softens the far landscape.
    pub mip: bool,
}

/// The cache file's key: FNV-1a over what makes the texels (a word at a time) and the sizes, with
/// the encoder's version, so a changed encoder or landscape never reads a stale file.
pub(crate) fn cache_key(sources: &[&[u8]], size: [i32; 4]) -> u64 {
    const ENCODER_VERSION: u64 = 3;
    let start = 0xcbf2_9ce4_8422_2325u64 ^ ENCODER_VERSION;
    // `h = (h ^ w) * 0x100_0000_01b3` in 32-bit halves: the 68k calls a function for a 64-bit
    // product, and a map has millions of these.
    let (mut hi, mut lo) = ((start >> 32) as u32, start as u32);
    let mut mix = |w: u32| {
        const K: u32 = 0x1b3;
        let x = lo ^ w;
        let low = (x & 0xffff) * K;
        let mid = (x >> 16) * K + (low >> 16);
        lo = mid << 16 | low & 0xffff;
        hi = hi
            .wrapping_mul(K)
            .wrapping_add(mid >> 16)
            .wrapping_add(x << 8);
    };
    for v in size {
        mix(v as u32);
    }
    for source in sources {
        let (words, rest) = source.as_chunks::<4>();
        for &w in words {
            mix(u32::from_le_bytes(w));
        }
        for &b in rest {
            mix(b.into());
        }
    }
    u64::from(hi) << 32 | u64::from(lo)
}

/// Texels a side of the cells tiles are encoded in: one block of the smallest level.
const CELL: i32 = 4 << (LEVELS - 1);
const CELLS: i32 = TILE / CELL;

/// Encode the blocks of one cell of a tile (`texel` gives the tile's), in every level, that
/// cover a block of `blocks` (a bit for each of the cell's first-level blocks, by rows).
fn encode_cell(
    tile: &mut [u8],
    (cx, cy): (i32, i32),
    blocks: u64,
    texel: impl Fn(i32, i32) -> [u8; 3],
) {
    let mut level: Vec<[u8; 3]> = (0..CELL * CELL)
        .map(|i| texel(cx * CELL + i % CELL, cy * CELL + i / CELL))
        .collect();
    let (mut off, mut size, mut blocks) = (0, CELL, blocks);
    for l in 0..LEVELS {
        if l > 0 {
            level = box_half(&level, size);
            size /= 2;
            // A block here covers two by two of the level before.
            let n = size / 4;
            let any = |i: i32| {
                let at = 4 * n * (i / n) + 2 * (i % n);
                blocks >> at & 3 != 0 || blocks >> (at + 2 * n) & 3 != 0
            };
            blocks = (0..n * n).filter(|&i| any(i)).fold(0, |b, i| b | 1 << i);
        }
        let n = size / 4;
        let row = (TILE >> l) / 4;
        for i in (0..n * n).filter(|i| blocks >> i & 1 != 0) {
            let (bx, by) = (i % n, i / n);
            let px = core::array::from_fn(|k| {
                let (x, y) = (4 * bx + (k as i32 & 3), 4 * by + (k as i32 >> 2));
                level[(y * size + x) as usize]
            });
            let at = off + (((cy * n + by) * row + cx * n + bx) * 8) as usize;
            tile[at..at + 8].copy_from_slice(&encode_block(&px));
        }
        off += level_bytes(l);
    }
}

/// Encodes the cells with blocks in `masks` (as `painted_blocks` lays them out), from the RGBA
/// `texels` of a `tw` x `th` landscape cut into `tiles_x` tiles a row, every `step` texels.
fn encode_tiles(
    tiles: &mut [u8],
    texels: &[u8],
    (tw, th): (i32, i32),
    (tiles_x, step): (i32, i32),
    lift: [u8; 3],
    masks: &mut dyn Iterator<Item = u64>,
) {
    for (i, blocks) in masks.enumerate().filter(|&(_, m)| m != 0) {
        let (tile, cell) = (i as i32 / (CELLS * CELLS), i as i32 % (CELLS * CELLS));
        let (ox, oy) = (
            tile % tiles_x * step - BORDER,
            tile / tiles_x * step - BORDER,
        );
        let out = &mut tiles[tile as usize * TILE_BYTES..][..TILE_BYTES];
        encode_cell(out, (cell % CELLS, cell / CELLS), blocks, |x, y| {
            let (x, y) = ((ox + x).clamp(0, tw - 1), (oy + y).clamp(0, th - 1));
            let i = ((y * tw + x) * 4) as usize;
            lifted([texels[i], texels[i + 1], texels[i + 2]], lift)
        });
    }
}

/// The cells (by tile, `CELLS * CELLS` each) and their first-level blocks that hold any texel of
/// `rects` in a `tw` x `th` landscape cut into tiles every `step` texels. The texels past the
/// landscape's edge repeat its last ones.
fn painted_blocks(
    rects: &[mandrake_view::landscape::PixelRect],
    (tw, th): (i32, i32),
    (tiles_x, tiles_y): (i32, i32),
    step: i32,
) -> Vec<u64> {
    let mut masks = vec![0u64; (tiles_x * tiles_y * CELLS * CELLS) as usize];
    let span = |at: u32, len: u32, end: i32| {
        let (a, b) = (at as i32, (at + len) as i32);
        (
            if a == 0 { -BORDER } else { a },
            if b >= end { b + TILE } else { b },
        )
    };
    for r in rects {
        let ((x0, x1), (y0, y1)) = (span(r.x, r.width, tw), span(r.y, r.height, th));
        // The tiles whose TILE texels from `t * step - BORDER` meet it.
        let first = |a: i32| ((a + BORDER - TILE).div_euclid(step) + 1).max(0);
        let last = |b: i32, n: i32| ((b - 1 + BORDER).div_euclid(step) + 1).min(n);
        for ty in first(y0)..last(y1, tiles_y) {
            for tx in first(x0)..last(x1, tiles_x) {
                let (ox, oy) = (tx * step - BORDER, ty * step - BORDER);
                let blocks = |a: i32, b: i32| (a.max(0) / 4)..((b.min(TILE) + 3) / 4);
                for by in blocks(y0 - oy, y1 - oy) {
                    for bx in blocks(x0 - ox, x1 - ox) {
                        let n = CELL / 4;
                        let cell = (by / n) * CELLS + bx / n;
                        let at = (ty * tiles_x + tx) * CELLS * CELLS + cell;
                        masks[at as usize] |= 1 << ((by % n) * n + bx % n);
                    }
                }
            }
        }
    }
    masks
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
        Self::with_cache(land, cell_cols, cell_rows, tris, [0; 3], None)
    }

    /// As `new`, keeping the encoded tiles in `cache_dir` (one file per landscape, named by a
    /// hash of its texels and size): encoding them takes seconds on the V4, reading them back
    /// a fraction of that. `lift` is added to every texel's channels. A missing or unwritable directory only costs the encoding.
    pub fn with_cache(
        land: &Landscape,
        cell_cols: u32,
        cell_rows: u32,
        tris: &[[u32; 3]],
        lift: [u8; 3],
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
        // Kept without the scenery's shadows: a solo game's scenery is drawn by its seed, and
        // each new game would encode the whole map again and leave another file.
        let table;
        let sources: Vec<&[u8]> = match &land.bare {
            Some(b) => {
                table = b.texels.table().as_flattened();
                vec![b.texels.color_index(), b.texels.shade(), table]
            }
            None => vec![&land.texels],
        };
        let sources: Vec<&[u8]> = sources
            .into_iter()
            .chain((lift != [0; 3]).then_some(&lift[..]))
            .collect();
        let cache = cache_dir.map(|d| {
            d.join(format!(
                "m2tiles-{:016x}.bin",
                cache_key(&sources, [tw, th, cell_cols as i32, cell_rows as i32])
            ))
        });
        let step = cells_per_tile * texels_per_cell;
        let size = (tw, th);
        let encode = |store: &mut [u8], texels: &[u8], masks: &mut dyn Iterator<Item = u64>| {
            encode_tiles(
                &mut store[tiles.clone()],
                texels,
                size,
                (tiles_x, step),
                lift,
                masks,
            );
        };
        let cached = cache
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .filter(|b| b.len() == tiles.len());
        if let Some(bytes) = cached {
            store[tiles.clone()].copy_from_slice(&bytes);
        } else {
            let whole = &mut core::iter::repeat_n(u64::MAX, n * (CELLS * CELLS) as usize);
            match &land.bare {
                Some(b) => encode(&mut store, &b.texels.rgba(&[]), whole),
                None => encode(&mut store, &land.texels, whole),
            }
            if let Some(p) = &cache {
                // A partial file would be rejected by its length next time.
                let _ = std::fs::write(p, &store[tiles.clone()]);
            }
        }
        if let Some(b) = &land.bare {
            let masks = painted_blocks(&b.painted, (tw, th), (tiles_x, tiles_y), step);
            encode(&mut store, &land.texels, &mut masks.into_iter());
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
            tiles_y,
            size,
            cells_per_tile,
            vertex_cols: cell_cols + 1,
            texels_per_cell,
            sink: sink(SinkSlot::Landscape),
            by_triangle: Vec::new(),
            #[cfg(not(target_arch = "m68k"))]
            decoded,
            mip: false,
            lift,
        };
        this.by_triangle = tris.iter().map(|&t| this.triangle(t)).collect();
        this
    }

    /// `rect` of the landscape now looks like `rgba`: its blocks encoded again in every tile that
    /// shows them. `rect` is made of whole 4x4 blocks. Only the full-size level: with `mip` the
    /// smaller ones keep the old ground.
    pub fn patch(&mut self, rect: mandrake_view::landscape::PixelRect, rgba: &[u8]) {
        let step = self.cells_per_tile * self.texels_per_cell;
        let (w, h) = (rect.width as i32, rect.height as i32);
        let (x0, y0) = (rect.x as i32, rect.y as i32);
        debug_assert!((x0 | y0 | w | h | step | BORDER) & 3 == 0);
        let (tw, th) = self.size;
        // Past the landscape's edge the tiles repeat its last texels.
        let span = |a: i32, len: i32, end: i32| {
            (
                if a == 0 { -BORDER } else { a },
                if a + len >= end {
                    a + len + TILE
                } else {
                    a + len
                },
            )
        };
        let ((l, r), (t, b)) = (span(x0, w, tw), span(y0, h, th));
        let first = |a: i32| ((a + BORDER - TILE).div_euclid(step) + 1).max(0);
        let last = |b: i32, n: i32| ((b - 1 + BORDER).div_euclid(step) + 1).min(n);
        for ty in first(t)..last(b, self.tiles_y) {
            for tx in first(l)..last(r, self.tiles_x) {
                let (ox, oy) = (tx * step - BORDER, ty * step - BORDER);
                let tile = (ty * self.tiles_x + tx) as usize;
                let at = self.base + tile * TILE_BYTES;
                for by in (t - oy).max(0) / 4..(b - oy).min(TILE) / 4 {
                    for bx in (l - ox).max(0) / 4..(r - ox).min(TILE) / 4 {
                        let (x, y) = (ox + 4 * bx - x0, oy + 4 * by - y0);
                        let lift = |p| lifted(p, self.lift);
                        let mut px = [[0u8; 3]; 16];
                        if x >= 0 && y >= 0 && x + 4 <= w && y + 4 <= h {
                            for (row, px) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                                let i = (((y + row as i32) * w + x) * 4) as usize;
                                let from = rgba[i..i + 16].as_chunks::<4>().0;
                                for (p, &[r, g, b, _]) in px.iter_mut().zip(from) {
                                    *p = lift([r, g, b]);
                                }
                            }
                        } else {
                            for (k, p) in px.iter_mut().enumerate() {
                                let k = k as i32;
                                let x = (ox + 4 * bx + (k & 3)).clamp(0, tw - 1) - x0;
                                let y = (oy + 4 * by + (k >> 2)).clamp(0, th - 1) - y0;
                                let i = ((y * w + x) * 4) as usize;
                                *p = lift([rgba[i], rgba[i + 1], rgba[i + 2]]);
                            }
                        }
                        let block = encode_block(&px);
                        let o = at + ((by * (TILE / 4) + bx) * 8) as usize;
                        self.store[o..o + 8].copy_from_slice(&block);
                        #[cfg(not(target_arch = "m68k"))]
                        for (k, c) in decode_dxt1(&block, 4).into_iter().enumerate() {
                            let (x, y) = (4 * bx as usize + k % 4, 4 * by as usize + k / 4);
                            self.decoded[tile][0][y * TILE as usize + x] = c;
                        }
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn tile_count(&self) -> usize {
        (self.tiles_x * self.tiles_y) as usize
    }

    /// A tile's full-size level, encoded and as the stand-in has it.
    #[cfg(test)]
    pub(crate) fn top_level(&self, tile: usize) -> (&[u8], &[[u8; 3]]) {
        let at = self.base + tile * TILE_BYTES;
        (&self.store[at..at + level_bytes(0)], &self.decoded[tile][0])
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
    // Plain loops, as `encode_block`.
    let size = size as usize;
    let mut out = Vec::with_capacity(size * size / 4);
    for rows in src.chunks_exact(2 * size) {
        let (upper, lower) = rows.split_at(size);
        for (a, b) in upper.as_chunks::<2>().0.iter().zip(lower.as_chunks().0) {
            let [[p, q], [r, s]]: [&[[u8; 3]; 2]; 2] = [a, b];
            let mean = |k: usize| {
                let sum = u32::from(p[k]) + u32::from(q[k]) + u32::from(r[k]) + u32::from(s[k]);
                ((sum + 2) >> 2) as u8
            };
            out.push([mean(0), mean(1), mean(2)]);
        }
    }
    out
}

/// Encode a `size` x `size` RGB texture as DXT1, four-colour blocks (no transparency): for each
/// 4x4 block the corners of the colours' bounding box as end points, each texel the nearest of
/// the four colours.
fn encode_block(px: &[[u8; 3]; 16]) -> [u8; 8] {
    // Plain loops over words: rustc's GCC backend turns iterator chains here into thousands of
    // cycles a block.
    let (mut lo, mut hi) = ([255i32; 3], [0i32; 3]);
    let mut c = [[0i32; 3]; 16];
    let mut i = 0;
    while i < 16 {
        let mut k = 0;
        while k < 3 {
            let v = i32::from(px[i][k]);
            c[i][k] = v;
            if v < lo[k] {
                lo[k] = v;
            }
            if v > hi[k] {
                hi[k] = v;
            }
            k += 1;
        }
        i += 1;
    }
    let bytes = |c: [i32; 3]| [c[0] as u8, c[1] as u8, c[2] as u8];
    // Each channel of `hi` is at least `lo`'s, so c0 >= c1.
    let (c0, c1) = (to565(bytes(hi)), to565(bytes(lo)));
    let mut bits = 0u32;
    if c0 != c1 {
        let (a, b) = (from565(c0), from565(c1));
        let mut palette = [[0i32; 3]; 4];
        let mut k = 0;
        while k < 3 {
            let (a, b) = (i32::from(a[k]), i32::from(b[k]));
            palette[0][k] = a;
            palette[1][k] = b;
            palette[2][k] = (2 * a + b) / 3;
            palette[3][k] = (a + 2 * b) / 3;
            k += 1;
        }
        let mut i = 16;
        while i > 0 {
            i -= 1;
            let p = &c[i];
            let far = |q: &[i32; 3]| {
                let (r, g, b) = (q[0] - p[0], q[1] - p[1], q[2] - p[2]);
                r * r + g * g + b * b
            };
            // The first of the nearest, in the order 0..4.
            let (mut best, mut least) = (0, far(&palette[0]));
            let d = far(&palette[1]);
            if d < least {
                (best, least) = (1, d);
            }
            let d = far(&palette[2]);
            if d < least {
                (best, least) = (2, d);
            }
            if far(&palette[3]) < least {
                best = 3;
            }
            bits = bits << 2 | best;
        }
    }
    let ([a, b], [c, d], [e, f, g, h]) = (c0.to_le_bytes(), c1.to_le_bytes(), bits.to_le_bytes());
    [a, b, c, d, e, f, g, h]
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
fn decode_dxt1(tile: &[u8], size: i32) -> Vec<[u8; 3]> {
    let blocks = (size / 4) as usize;
    let mut out = vec![[0; 3]; (size * size) as usize];
    for (b, blk) in tile.as_chunks::<8>().0.iter().enumerate() {
        let c0 = u16::from_le_bytes([blk[0], blk[1]]);
        let c1 = u16::from_le_bytes([blk[2], blk[3]]);
        let bits = u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]);
        let pal = dxt1_palette(c0, c1);
        let (bx, by) = (b % blocks, b / blocks);
        for i in 0..16 {
            let p = pal[(bits >> (2 * i) & 3) as usize];
            out[(by * 4 + i / 4) * size as usize + bx * 4 + i % 4] = p;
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
            // An address as a number: a `*mut` result would be read from a0, and gcc returns it in d0.
            fn __amiga_rt_maggie_sink(flush: Option<extern "C" fn()>) -> usize;
        }
        extern "C" fn at_exit() {
            flush_tails();
        }
        // SAFETY: returns the same never-freed block every time (or null if exec had no memory);
        // the first call also has `flush_tails` run at exit.
        let s = unsafe { __amiga_rt_maggie_sink(Some(at_exit)) } as *mut u32;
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

/// Which part of the sink a user's tails go to: each its own.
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
                unsafe { *dest.add(i) = sample(tex, TILE >> level, u >> level, v >> level, light) };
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

/// The stand-in's pixel: the bilinear sample (texel corners at whole coordinates, wrapping as
/// Maggie does) times `light` / 65536, rounded down to RGB565 only then. Fitted to frames from
/// the V4 (core 12900): at full light the texels act as if they had five bits a channel, the rest 0.
#[cfg(not(target_arch = "m68k"))]
fn sample(tex: &[[u8; 3]], size: i32, u: i32, v: i32, light: u16) -> u16 {
    let m = size - 1;
    let (x, y) = ((u >> 16) & m, (v >> 16) & m);
    let (fx, fy) = ((u >> 8) & 0xff, (v >> 8) & 0xff);
    let full = light == 0xffff;
    let at = |x: i32, y: i32| {
        let [r, g, b] = tex[((y & m) * size + (x & m)) as usize];
        if full {
            [r & 0xf8, g & 0xf8, b & 0xf8]
        } else {
            [r, g, b]
        }
    };
    let (a, b, c, d) = (at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1));
    let l = u32::from(light) + u32::from(full);
    to565(core::array::from_fn(|k| {
        let top = i32::from(a[k]) * (256 - fx) + i32::from(b[k]) * fx;
        let bot = i32::from(c[k]) * (256 - fx) + i32::from(d[k]) * fx;
        let px = (top * (256 - fy) + bot * fy) >> 16;
        ((px as u32 * l) >> 16) as u8
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_key_in_halves_is_the_64_bit_one() {
        let bytes: Vec<u8> = (0..4099u32).map(|i| ((i * i * 31) >> 5) as u8).collect();
        let size = [-3, 7, 1 << 30, 512];
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ 3;
        let words = size
            .iter()
            .map(|&v| v as u32)
            .chain(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&w| u32::from_le_bytes(w)),
            )
            .chain(bytes.as_chunks::<4>().1.iter().map(|&b| b.into()));
        for w in words {
            h = (h ^ u64::from(w)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        assert_eq!(cache_key(&[&bytes], size), h);
    }

    #[test]
    fn dxt1_round_trip_is_close() {
        let mut out = vec![0u8; TILE_BYTES];
        let f = |x: i32, y: i32| [(x / 2) as u8, (y / 2) as u8, ((x + y) / 4) as u8];
        for i in 0..CELLS * CELLS {
            encode_cell(&mut out, (i % CELLS, i / CELLS), u64::MAX, f);
        }
        let back = decode_dxt1(&out[..level_bytes(0)], TILE);
        let mut worst = 0;
        for y in 0..TILE {
            for x in 0..TILE {
                let a = f(x, y);
                let b = back[(y * TILE + x) as usize];
                for k in 0..3 {
                    worst = worst.max((i32::from(a[k]) - i32::from(b[k])).abs());
                }
            }
        }
        // Smooth gradients: a block's colours lie close to its line between the end points.
        assert!(worst <= 24, "worst channel error {worst}");
    }

    /// As `encode_block`, the long way.
    fn encode_block_plainly(px: &[[u8; 3]; 16]) -> [u8; 8] {
        let mut lo = [255u8; 3];
        let mut hi = [0u8; 3];
        for p in px {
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
        let ([a, b], [c, d], [e, f, g, h]) =
            (c0.to_le_bytes(), c1.to_le_bytes(), bits.to_le_bytes());
        [a, b, c, d, e, f, g, h]
    }

    #[test]
    fn blocks_are_encoded_as_the_plain_way() {
        let mut seed = 9u32;
        let mut dice = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        for round in 0..20_000 {
            let base = [dice(256), dice(256), dice(256)];
            let spread = [1, 4, 20, 256][round % 4];
            let px = core::array::from_fn(|_| base.map(|c| (c + dice(spread)).min(255) as u8));
            assert_eq!(encode_block(&px), encode_block_plainly(&px), "{px:?}");
        }
    }

    #[test]
    fn painting_a_few_blocks_gives_the_tiles_of_the_painted_landscape() {
        use mandrake_view::landscape::PixelRect;
        // Two by two tiles, the last ones partly past the landscape's edge.
        let ((tw, th), step) = ((420, 390), CONTENT);
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(0x41c6_4e6d).wrapping_add(12345);
            (seed >> 16) as u8
        };
        let bare: Vec<u8> = (0..tw * th * 4).map(|_| noise()).collect();
        let rect = |x, y, width, height| PixelRect {
            x,
            y,
            width,
            height,
        };
        // At both edges, across the tiles' borders, and one texel.
        let rects = [
            rect(0, 100, 5, 9),
            rect(225, 230, 30, 21),
            rect(410, 380, 10, 10),
            rect(77, 0, 1, 1),
        ];
        let mut painted = bare.clone();
        for r in &rects {
            for y in r.y..r.y + r.height {
                for x in r.x..r.x + r.width {
                    let i = ((y * tw as u32 + x) * 4) as usize;
                    painted[i..i + 3].iter_mut().for_each(|c| *c ^= 0x55);
                }
            }
        }
        let whole = |texels: &[u8]| {
            let mut out = vec![0u8; 4 * TILE_BYTES];
            let mut all = core::iter::repeat_n(u64::MAX, (4 * CELLS * CELLS) as usize);
            encode_tiles(&mut out, texels, (tw, th), (2, step), LIFT, &mut all);
            out
        };
        let mut patched = whole(&bare);
        let masks = painted_blocks(&rects, (tw, th), (2, 2), step);
        let used: u32 = masks.iter().map(|m| m.count_ones()).sum();
        assert!(used < 1000, "{used} blocks");
        encode_tiles(
            &mut patched,
            &painted,
            (tw, th),
            (2, step),
            LIFT,
            &mut masks.into_iter(),
        );
        assert!(patched == whole(&painted));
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
