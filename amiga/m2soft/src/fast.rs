//! The landscape renderer's fast path, for the 68080. Same picture as `draw_landscape` (the
//! reference) within rounding, but:
//! - triangles are grouped in tiles of 8x8 cells with bounding boxes; only tiles inside the view
//!   frustum are looked at, and each grid vertex is transformed at most once a frame;
//! - triangles are filled as scanline spans by walking their edges, not by testing every pixel of
//!   their bounding box;
//! - the inner loop is integer: 16.16 texture coordinates stepped once per 2-pixel pair (the
//!   original's span width), texels packed as 0x00RRGGBB, the two-texel average done on all three
//!   channels at once.
//!
//! Painter's order only (the original's): no depth buffer.

use core::ops::Range;

use mandrake_view::camera::Mat4;

use crate::{ClipVertex, Landscape, Stats, clip_near, signed_area, to_screen};

/// An RGB565 frame, the V4 screen's format. Width must be even: pixels are stored in pairs, so a
/// 2-pixel span (the original renderer's unit) is one aligned 32-bit store.
const GUARD_WORDS: usize = 16;
const GUARD_VALUE: u32 = 0xa5a5_a5a5;

pub struct Frame16 {
    pub width: u32,
    /// The rows drawing sees: the view window (`set_view`), the whole frame by default.
    pub height: u32,
    /// The whole frame's rows, and the window's first row.
    full_height: u32,
    view_top: u32,
    pairs: Vec<u32>,
    /// Where the leading guard words start, so that the pixels start on a 64-byte boundary
    /// (SAGA shows a frame buffer from such an address).
    lead: usize,
}

impl Frame16 {
    pub fn new(width: u32, height: u32) -> Self {
        assert!(width.is_multiple_of(2), "Frame16 needs an even width");
        let n = (width / 2 * height) as usize;
        let mut pairs = vec![0; n + 2 * GUARD_WORDS + 15];
        let misalign = (pairs.as_ptr() as usize + GUARD_WORDS * 4) % 64;
        let lead = (64 - misalign) % 64 / 4;
        pairs[lead..lead + GUARD_WORDS].fill(GUARD_VALUE);
        pairs[lead + GUARD_WORDS + n..lead + 2 * GUARD_WORDS + n].fill(GUARD_VALUE);
        Self {
            width,
            height,
            full_height: height,
            view_top: 0,
            pairs,
            lead,
        }
    }

    /// The whole frame's pixel pairs.
    fn body(&self) -> core::ops::Range<usize> {
        let start = self.lead + GUARD_WORDS;
        start..start + (self.width / 2 * self.full_height) as usize
    }

    /// The view window's pixel pairs.
    fn view(&self) -> core::ops::Range<usize> {
        let start = self.lead + GUARD_WORDS + (self.width / 2 * self.view_top) as usize;
        start..start + (self.width / 2 * self.height) as usize
    }

    /// Limits drawing (`height`, `pixels`, `clear`) to `rows` rows from `top`, as the client's
    /// world view between the bars. The screen and screenshots still take the whole frame.
    pub fn set_view(&mut self, top: u32, rows: u32) {
        let top = top.min(self.full_height);
        self.view_top = top;
        self.height = rows.min(self.full_height - top);
    }

    /// Clears the view window.
    pub fn clear(&mut self) {
        let r = self.view();
        let body = &mut self.pairs[r];
        #[cfg(target_arch = "m68k")]
        let body = {
            // 16 longs (64 bytes) a pass, as cpu.md's fastest measured fill (702 MB/s).
            let whole = body.len() & !15;
            // SAFETY: the kernel writes exactly `whole` u32s from the start of `body`.
            unsafe { m2soft_clear(body.as_mut_ptr(), whole as u32 / 16) };
            &mut body[whole..]
        };
        body.fill(0);
    }

    /// Whether the guard words around the pixels are untouched (hardware drawing went nowhere
    /// it should not).
    pub fn guards_ok(&self) -> bool {
        let r = self.body();
        self.pairs[r.start - GUARD_WORDS..r.start]
            .iter()
            .chain(&self.pairs[r.end..r.end + GUARD_WORDS])
            .all(|&w| w == GUARD_VALUE)
    }

    fn as_u16(pairs: &[u32]) -> &[u16] {
        // SAFETY: a u32 is two u16s, with stricter alignment; the length doubles.
        unsafe { core::slice::from_raw_parts(pairs.as_ptr().cast(), pairs.len() * 2) }
    }

    fn as_u16_mut(pairs: &mut [u32]) -> &mut [u16] {
        // SAFETY: as in `as_u16`.
        unsafe { core::slice::from_raw_parts_mut(pairs.as_mut_ptr().cast(), pairs.len() * 2) }
    }

    /// The view window's pixel pairs, to copy whole.
    pub(crate) fn pairs(&self) -> &[u32] {
        &self.pairs[self.view()]
    }

    pub(crate) fn pairs_mut(&mut self) -> &mut [u32] {
        let v = self.view();
        &mut self.pairs[v]
    }

    /// Pixel pairs as pixels.
    pub(crate) fn halves(pairs: &[u32]) -> &[u16] {
        Self::as_u16(pairs)
    }

    /// The view window's pixels.
    pub fn pixels(&self) -> &[u16] {
        Self::as_u16(&self.pairs[self.view()])
    }

    pub fn pixels_mut(&mut self) -> &mut [u16] {
        let r = self.view();
        Self::as_u16_mut(&mut self.pairs[r])
    }

    /// The whole frame's pixels (what the screen shows) and its rows.
    pub fn screen_pixels(&self) -> &[u16] {
        Self::as_u16(&self.pairs[self.body()])
    }

    pub fn screen_pixels_mut(&mut self) -> &mut [u16] {
        let r = self.body();
        Self::as_u16_mut(&mut self.pairs[r])
    }

    pub fn screen_height(&self) -> u32 {
        self.full_height
    }

    /// Binary PPM (P6) of the whole frame, each channel widened by repeating its top bits.
    pub fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.full_height).into_bytes();
        out.reserve(self.screen_pixels().len() * 3);
        for &p in self.screen_pixels() {
            let (r, g, b) = ((p >> 11) as u8, (p >> 5 & 63) as u8, (p & 31) as u8);
            out.extend_from_slice(&[r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]);
        }
        out
    }
}

/// RGB565 from 8-bit channels (truncated, as a 16-bit screen shows them).
pub fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
}

const TILE: u32 = 8;
/// Tiles a culling group holds (`FastLandscape::groups`).
const GROUP: usize = 8;

/// Tiles and packed texels, built once per map.
pub struct FastLandscape {
    tiles: Vec<Tile>,
    /// Runs of `GROUP` consecutive tiles and the box around them: a run outside the view is
    /// skipped whole, and the tiles keep their order (equal sort keys keep it).
    groups: Vec<(Range<u32>, [f32; 3], [f32; 3])>,
    grid: Grid,
    tris: Vec<[u32; 3]>,
    texels: Vec<u16>,
    tex_w: i32,
    tex_h: i32,
    /// The 16 (quarter-texel x, y) positions' neighbour, as a texel offset pair.
    neighbour: [(i32, i32); 16],
    /// The texels with a border of `PAD` copies of the edge texels on every side (the same as
    /// clamping), so the inner loop needs no clamps. Row length `pad_stride`.
    padded: Vec<u16>,
    pad_stride: i32,
    /// `neighbour` as offsets in `padded`.
    pad_neighbour: [i32; 16],
    /// The grid points' positions, packed (12 bytes each) for the vertex kernel.
    pos: Vec<[f32; 3]>,
    tile_verts: Vec<u32>,
    /// The grid points' texture positions, packed (8 bytes each) for `m2soft_draw_run`.
    uv: Vec<[f32; 2]>,
    /// Per triangle (of `tris`): under the water (every corner a submerged point;
    /// [`Self::set_water`]). Empty: no water.
    water: Vec<bool>,
}

const PAD: i32 = 2;

/// Whether every triangle's corner is one of the `points` vertices; says what is wrong if not. Seen
/// about once in 450 starts on the V4, with corners that had just passed a bounds check, so it says
/// whether a second look, and a third after reading other memory, find the same.
fn corners_ok(tris: &[[u32; 3]], points: usize) -> bool {
    let bad = |t: &[u32; 3]| t.iter().any(|&v| v as usize >= points);
    let Some(first) = tris.iter().position(bad) else {
        return true;
    };
    let look = || {
        let n = tris.iter().filter(|t| bad(t)).count();
        let near = &tris[first.saturating_sub(2)..(first + 3).min(tris.len())];
        format!("{n} bad, around it {near:x?}")
    };
    let again = look();
    let other = vec![1u32; 1 << 18];
    let sum: u32 = other.iter().sum();
    eprintln!(
        "landscape: triangle {first} of {} at {:p} has a corner past {points:x}; second look: \
         {again}; after reading {sum} other words: {}",
        tris.len(),
        &tris[first],
        look()
    );
    false
}

/// For timing the stages: 0 draws everything, 1 walks rows but draws no pixels, 2 also skips the
/// row walk (set up and sort only).
/// Spans filled (PC builds only: an atomic add is a system call on the 68k port).
pub static SPANS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub static SKIP_STAGE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// Screen coordinates (pixels) beyond which a triangle takes the float path.
const GUARD: f32 = 4096.0;
/// Texture gradients (texels a pixel) beyond which a triangle takes the float path.
const MAX_GRAD: f32 = 1024.0;

/// How to simplify a landscape's mesh ([`FastLandscape::simplified`]).
pub struct Simple<'a> {
    /// The Maggie texture tiles' size in cells: a triangle must lie inside one.
    pub texture_cells: u32,
    /// How far the ground may move from the map's mesh (cells of height).
    pub error: f32,
    /// The grid points under water (empty: none). The points of triangles across the shore stay.
    pub submerged: &'a [bool],
    /// Where the triangles are kept between runs (making them takes seconds on the V4).
    pub cache: Option<&'a std::path::Path>,
}

/// As `simplify_tiles`, from the cache when it has them.
fn simplify_cached(
    land: &Landscape,
    vw: u32,
    tile: u32,
    tiles_x: u32,
    tiles_y: u32,
    simple: &Simple<'_>,
    buckets: &mut [Vec<[u32; 3]>],
) {
    // Raised when the simplifier's results change.
    const VERSION: i32 = 2;
    let Some(dir) = simple.cache else {
        simplify_tiles(land, vw, tile, tiles_x, tiles_y, simple, buckets);
        return;
    };
    let bytes = |words: &mut dyn Iterator<Item = u32>| -> Vec<u8> {
        words.flat_map(u32::to_le_bytes).collect()
    };
    let heights = bytes(&mut land.points.iter().map(|p| p.position[1].to_bits()));
    let before = bytes(&mut land.triangles.iter().flatten().copied());
    let under: Vec<u8> = simple.submerged.iter().map(|&u| u8::from(u)).collect();
    let texture_cells = simple.texture_cells.to_le_bytes();
    let key = crate::maggie::cache_key(
        &[&heights, &before, &under, &texture_cells],
        [
            vw as i32,
            tile as i32,
            simple.error.to_bits() as i32,
            VERSION,
        ],
    );
    let path = dir.join(format!("m2ground-{key:016x}.bin"));
    let points = land.points.len() as u32;
    if let Ok(file) = std::fs::read(&path)
        && let Some(tiles) = read_tiles(&file, buckets.len(), points)
    {
        buckets.clone_from_slice(&tiles);
        return;
    }
    simplify_tiles(land, vw, tile, tiles_x, tiles_y, simple, buckets);
    let _ = std::fs::write(path, write_tiles(buckets));
}

/// Each tile's number of triangles, then all their corners, then a checksum (little-endian).
fn write_tiles(tiles: &[Vec<[u32; 3]>]) -> Vec<u8> {
    let mut out: Vec<u8> = tiles
        .iter()
        .map(|t| t.len() as u32)
        .chain(tiles.iter().flatten().flatten().copied())
        .flat_map(u32::to_le_bytes)
        .collect();
    let sum = crate::maggie::cache_key(&[&out], [0; 4]);
    out.extend(sum.to_le_bytes());
    out
}

/// What `write_tiles` wrote for `count` tiles of a grid of `points`; `None` for anything else.
fn read_tiles(file: &[u8], count: usize, points: u32) -> Option<Vec<Vec<[u32; 3]>>> {
    let (body, sum) = file.split_last_chunk::<8>()?;
    if crate::maggie::cache_key(&[body], [0; 4]) != u64::from_le_bytes(*sum) {
        return None;
    }
    let (words, _) = body.as_chunks::<4>();
    let mut words = words.iter().map(|&w| u32::from_le_bytes(w));
    let lens: Vec<u32> = words.by_ref().take(count).collect();
    let mut corner = || words.next().filter(|&v| v < points);
    let tiles = lens
        .iter()
        .map(|&n| {
            (0..n)
                .map(|_| Some([corner()?, corner()?, corner()?]))
                .collect()
        })
        .collect::<Option<Vec<_>>>()?;
    (tiles.len() == count && words.next().is_none()).then_some(tiles)
}

/// Simplifies the triangles of each tile (`buckets`, row-major) that they cover completely.
fn simplify_tiles(
    land: &Landscape,
    vw: u32,
    tile: u32,
    tiles_x: u32,
    tiles_y: u32,
    simple: &Simple<'_>,
    buckets: &mut [Vec<[u32; 3]>],
) {
    use crate::simplify;
    let n = tile as i32;
    let height = |v: u32| land.points[v as usize].position[1];
    let under = |v: u32| simple.submerged.get(v as usize).copied().unwrap_or(false);
    let mut keep = vec![false; land.points.len()];
    for t in buckets.iter().flatten() {
        if t.iter().any(|&v| under(v)) && !t.iter().all(|&v| under(v)) {
            t.iter().for_each(|&v| keep[v as usize] = true);
        }
    }
    let corner = |i: usize| {
        (
            (i as u32 % tiles_x * tile) as i32,
            (i as u32 / tiles_x * tile) as i32,
        )
    };
    let local = |i: usize, v: u32| {
        let (x0, y0) = corner(i);
        [(v % vw) as i32 - x0, (v / vw) as i32 - y0]
    };
    let area2 = |p: [[i32; 2]; 3]| {
        (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0])
    };
    // Per tile it can be done for, its points: those whose triangles lie inside the tile and
    // cover it, all in one texture tile.
    let points: Vec<Option<Vec<[i32; 2]>>> = buckets
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let (x0, y0) = corner(i);
            let tc = simple.texture_cells as i32;
            let mut ps: Vec<[i32; 2]> = b.iter().flatten().map(|&v| local(i, v)).collect();
            ps.sort_unstable();
            ps.dedup();
            let covered: i32 = b.iter().map(|t| area2(t.map(|v| local(i, v))).abs()).sum();
            (x0 / tc == (x0 + n - 1) / tc
                && y0 / tc == (y0 + n - 1) / tc
                && ps.iter().flatten().all(|c| (0..=n).contains(c))
                && covered == 2 * n * n)
                .then_some(ps)
        })
        .collect();
    // Per tile, the points along its sides (left, right, top, bottom), by their place on them.
    let sides: Vec<Option<[Vec<i32>; 4]>> = points
        .iter()
        .map(|ps| {
            let ps = ps.as_ref()?;
            // Sorted by column, then row: each side comes out in order.
            let side = |axis: usize, at: i32| {
                ps.iter()
                    .filter(|p| p[axis] == at)
                    .map(|p| p[1 - axis])
                    .collect()
            };
            Some([side(0, 0), side(0, n), side(1, 0), side(1, n)])
        })
        .collect();
    let mut heights = vec![0.0; ((n + 1) * (n + 1)) as usize];
    for i in 0..buckets.len() {
        let (Some(ps), Some(own)) = (&points[i], &sides[i]) else {
            continue;
        };
        let (x0, y0) = corner(i);
        let global = |p: [i32; 2]| (p[1] + y0) as u32 * vw + (p[0] + x0) as u32;
        let (tx, ty) = (i as u32 % tiles_x, i as u32 / tiles_x);
        let mut ring = Vec::new();
        for (k, (axis, at, beside)) in [
            (0, 0, (tx > 0).then(|| i - 1)),
            (0, n, (tx + 1 < tiles_x).then(|| i + 1)),
            (1, 0, (ty > 0).then(|| i - tiles_x as usize)),
            (1, n, (ty + 1 < tiles_y).then(|| i + tiles_x as usize)),
        ]
        .into_iter()
        .enumerate()
        {
            let side = &own[k];
            let point = |k: i32| if axis == 0 { [at, k] } else { [k, at] };
            // The neighbour simplifies the same points the same way, or keeps all of them.
            let shared = beside
                .filter(|&j| !buckets[j].is_empty())
                .is_none_or(|j| sides[j].as_ref().is_some_and(|o| o[k ^ 1] == *side));
            if shared {
                let side: Vec<_> = side
                    .iter()
                    .map(|&k| {
                        let v = global(point(k));
                        (k, height(v), keep[v as usize])
                    })
                    .collect();
                ring.extend(simplify::edge(&side, simple.error).into_iter().map(point));
            } else {
                ring.extend(side.iter().copied().map(point));
            }
        }
        // The mesh's height at every grid point of the tile.
        for t in &buckets[i] {
            let p = t.map(|v| local(i, v));
            let whole = area2(p);
            let lo = [0, 1].map(|k| p.iter().map(|c| c[k]).min().unwrap_or(0));
            let hi = [0, 1].map(|k| p.iter().map(|c| c[k]).max().unwrap_or(0));
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let q = [x, y];
                    let w = [
                        area2([p[1], p[2], q]),
                        area2([p[2], p[0], q]),
                        area2([p[0], p[1], q]),
                    ];
                    if whole != 0 && w.iter().all(|&w| w * whole.signum() >= 0) {
                        heights[(y * (n + 1) + x) as usize] =
                            (0..3).map(|k| w[k] as f32 * height(t[k])).sum::<f32>() / whole as f32;
                    }
                }
            }
        }
        let kept: Vec<_> = ps
            .iter()
            .copied()
            .filter(|&p| keep[global(p) as usize])
            .filter(|p| p.iter().all(|&c| c > 0 && c < n))
            .collect();
        let ground = simplify::Ground {
            size: n,
            heights: &heights,
        };
        let new = simplify::tile(ground, &ring, &kept, ps, simple.error);
        let flip = area2(buckets[i][0].map(|v| local(i, v))) < 0;
        buckets[i] = new
            .into_iter()
            .map(|t| {
                let [a, b, c] = t.map(global);
                if flip { [a, c, b] } else { [a, b, c] }
            })
            .collect();
    }
}

struct Tile {
    tris: Range<u32>,
    /// The tile's grid vertices, each once (in `FastLandscape::tile_verts`).
    verts: Range<u32>,
    min: [f32; 3],
    max: [f32; 3],
}

/// Per-frame scratch, kept between frames to avoid allocating.
#[derive(Default)]
pub struct Scratch {
    /// Per grid vertex, valid for the vertices of this frame's visible tiles. One record per
    /// vertex: one bounds check and one place in memory per corner.
    vtx: Vec<Vtx>,
    /// The sort's three histograms (2048, 2048 and 1024 slots, each with one more in front).
    counts: Vec<u32>,
    /// Triangles to draw: sort keys and triangle indices, sorted together (two u32 arrays: u64
    /// arithmetic in the sort was miscompiled for the 68k, see `radix_sort_pairs`).
    todo_key: Vec<u32>,
    todo_tri: Vec<u32>,
    tmp_key: Vec<u32>,
    tmp_tri: Vec<u32>,
    /// A doubled row of the fog's coarse map (`fog::raster_done`).
    fog_row: Vec<u32>,
}

/// A grid vertex this frame: clip position, screen position, clip-code bits (`OUT_*`), the depth
/// sort key (`far_first_key` of w).
#[derive(Clone, Copy, Default)]
#[repr(C)] // shared with m2soft_vertices: keep the layout
struct Vtx {
    clip: [f32; 4],
    screen: [f32; 2],
    code: u32,
    key: u32,
}

/// Appends each triangle in `range` that is not wholly outside one frustum plane to `tri`, with
/// its sort key in `key`: farthest first by the nearest corner, the largest key of the three.
#[cfg(not(target_arch = "m68k"))]
fn classify(
    tris: &[[u32; 3]],
    range: Range<u32>,
    vtx: &[Vtx],
    key: &mut Vec<u32>,
    tri: &mut Vec<u32>,
) {
    for ti in range {
        let t = tris[ti as usize];
        let mut code_and = !0u32;
        let mut k = 0u32;
        for &v in &t {
            let vx = &vtx[v as usize];
            code_and &= vx.code;
            k = k.max(vx.key);
        }
        if code_and & OUT_PLANES != 0 {
            continue;
        }
        key.push(k);
        tri.push(ti);
    }
}

// The Rust loop compiled to about 140 cycles a triangle on the 68k.
#[cfg(target_arch = "m68k")]
fn classify(
    tris: &[[u32; 3]],
    range: Range<u32>,
    vtx: &[Vtx],
    key: &mut Vec<u32>,
    tri: &mut Vec<u32>,
) {
    let n = range.len();
    if n == 0 {
        return;
    }
    assert!(range.end as usize <= tris.len());
    // FastLandscape::new checked every corner index against the grid's points, and the
    // caller sizes `vtx` to them.
    debug_assert!(
        tris[range.start as usize..range.end as usize]
            .iter()
            .flatten()
            .all(|&v| (v as usize) < vtx.len())
    );
    key.reserve(n);
    tri.reserve(n);
    let (k0, t0) = (key.len(), tri.len());
    assert_eq!(k0, t0);
    // SAFETY: the indices are in range (above); both vectors have room for n more, and the kernel
    // writes exactly the count it returns into each.
    unsafe {
        let got = m2soft_classify(
            tris.as_ptr(),
            range.start,
            n as u32,
            vtx.as_ptr(),
            key.as_mut_ptr().add(k0),
            tri.as_mut_ptr().add(t0),
        ) as usize;
        key.set_len(k0 + got);
        tri.set_len(t0 + got);
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_classify(
        tris: *const [u32; 3],
        first: u32,
        n: u32,
        vtx: *const Vtx,
        key: *mut u32,
        tri: *mut u32,
    ) -> u32;
}

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_classify",
    "m2soft_classify:",
    "    movem.l %d2-%d7/%a2-%a4,-(%sp)",
    "    move.l 40(%sp),%a0",
    "    move.l 44(%sp),%d6",
    "    move.l 48(%sp),%d7",
    "    move.l 52(%sp),%a1",
    "    move.l 56(%sp),%a2",
    "    move.l 60(%sp),%a3",
    "    moveq #0,%d5",
    "    move.l %d6,%d0",
    "    mulu.l #12,%d0",
    "    add.l %d0,%a0",
    "1:",
    "    move.l (%a0)+,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a4",
    "    move.l 24(%a4),%d1",
    "    move.l 28(%a4),%d2",
    "    move.l (%a0)+,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a4",
    "    and.l 24(%a4),%d1",
    "    move.l 28(%a4),%d3",
    "    cmp.l %d3,%d2",
    "    bcc.s 2f",
    "    move.l %d3,%d2",
    "2:",
    "    move.l (%a0)+,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a4",
    "    and.l 24(%a4),%d1",
    "    move.l 28(%a4),%d3",
    "    cmp.l %d3,%d2",
    "    bcc.s 3f",
    "    move.l %d3,%d2",
    "3:",
    "    andi.l #{planes},%d1",
    "    bne.s 4f",
    "    move.l %d2,(%a2)+",
    "    move.l %d6,(%a3)+",
    "    addq.l #1,%d5",
    "4:",
    "    addq.l #1,%d6",
    "    subq.l #1,%d7",
    "    bne.s 1b",
    "    move.l %d5,%d0",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a4",
    "    rts",
    planes = const OUT_PLANES,
);

/// Transform the grid vertices in `list` (each listed once): clip position, clip codes, screen
/// position and depth key into `vtx`. `k` is the guard band in NDC (x, y), half the frame's width
/// and height, and the smallest w counted as in front.
fn transform_vertices_ref(
    list: &[u32],
    pos: &[[f32; 3]],
    m: &[[f32; 4]; 4],
    k: &[f32; 5],
    vtx: &mut [Vtx],
) {
    let [gx, gy, hw, hh, eps] = *k;
    for &v in list {
        let v = v as usize;
        let vx = &mut vtx[v];
        let [x, y, z] = pos[v];
        let c: [f32; 4] =
            core::array::from_fn(|i| m[0][i] * x + m[1][i] * y + m[2][i] * z + m[3][i]);
        let w = c[3];
        vx.clip = c;
        vx.code = neg(w - c[0])
            | neg(w + c[0]) << 1
            | neg(w - c[1]) << 2
            | neg(w + c[1]) << 3
            | neg(c[2]) << 4
            | neg(w - c[2]) << 5
            | neg(w - eps) << 6
            | (neg(gx * w - c[0].abs()) | neg(gy * w - c[1].abs())) << 7;
        let inv = 1.0 / w;
        vx.screen = [(c[0] * inv + 1.0) * hw, (1.0 - c[1] * inv) * hh];
        vx.key = far_first_key(w) as u32;
    }
}

#[cfg(not(target_arch = "m68k"))]
use transform_vertices_ref as transform_vertices;

/// Compare `transform_vertices` with the Rust reference on random vertices: (vertices, codes that
/// differ, keys that differ, the largest clip and screen differences in units of the last place).
pub fn selftest_vertices(n: usize) -> (usize, usize, usize, u32, u32) {
    let mut seed = 0x1234_5678u32;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    let pos: Vec<[f32; 3]> = (0..n)
        .map(|_| [rnd(-80.0, 80.0), rnd(-4.0, 12.0), rnd(-80.0, 80.0)])
        .collect();
    let m = [
        [1.3, 0.1, 0.2, 0.19],
        [0.05, 1.7, -0.6, -0.59],
        [-0.4, 0.3, 0.9, 0.91],
        [2.0, -5.0, 3.0, 4.0],
    ];
    let k = [6.0, 8.0, 320.0, 240.0, 1e-6];
    let list: Vec<u32> = (0..n as u32).collect();
    let (mut a, mut b) = (vec![Vtx::default(); n], vec![Vtx::default(); n]);
    transform_vertices_ref(&list, &pos, &m, &k, &mut a);
    transform_vertices(&list, &pos, &m, &k, &mut b);
    // Errors against an f64 calculation, in millionths of the largest term (cancellation makes
    // last-place counts meaningless near zero).
    let (mut codes, mut keys, mut err_ref, mut err_new) = (0, 0, 0u32, 0u32);
    for (v, (p, q)) in a.iter().zip(&b).enumerate() {
        codes += usize::from(p.code != q.code);
        keys += usize::from(p.key != q.key);
        let [x, y, z] = pos[v].map(f64::from);
        for i in 0..4 {
            let t = [
                f64::from(m[0][i]) * x,
                f64::from(m[1][i]) * y,
                f64::from(m[2][i]) * z,
                f64::from(m[3][i]),
            ];
            let exact = t.iter().sum::<f64>();
            let scale = t.iter().fold(0.0f64, |s, v| s.max(v.abs()));
            let e = |c: f32| ((f64::from(c) - exact).abs() / scale * 1e6) as u32;
            err_ref = err_ref.max(e(p.clip[i]));
            err_new = err_new.max(e(q.clip[i]));
        }
    }
    (n, codes, keys, err_ref, err_new)
}

/// `transform_vertices` for the 68080: the arguments of `m2soft_vertices`.
#[cfg(target_arch = "m68k")]
#[repr(C)]
struct XfArgs {
    list: *const u32,
    n: u32,
    pos: *const [f32; 3],
    m: *const [f32; 4],
    k: *const f32,
    vtx: *mut Vtx,
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_vertices(args: *const XfArgs);
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_clear(dst: *mut u32, passes: u32);
}

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_clear",
    "m2soft_clear:",
    "    move.l 4(%sp),%a0",
    "    move.l 8(%sp),%d1",
    "    beq.s 2f",
    "    moveq #0,%d0",
    "1:",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    move.l %d0,(%a0)+",
    "    subq.l #1,%d1",
    "    bne.s 1b",
    "2:",
    "    rts",
);

#[cfg(target_arch = "m68k")]
fn transform_vertices(
    list: &[u32],
    pos: &[[f32; 3]],
    m: &[[f32; 4]; 4],
    k: &[f32; 5],
    vtx: &mut [Vtx],
) {
    // The kernel indexes without checks: check the indices once here.
    assert!(pos.len() == vtx.len() && list.iter().all(|&v| (v as usize) < vtx.len()));
    let args = XfArgs {
        list: list.as_ptr(),
        n: list.len() as u32,
        pos: pos.as_ptr(),
        m: m.as_ptr(),
        k: k.as_ptr(),
        vtx: vtx.as_mut_ptr(),
    };
    // SAFETY: the indices are checked above; list is not empty (callers check).
    unsafe { m2soft_vertices(&args) };
}

// The vertex kernel (after vampire-v4-dev xformbench `xfAsmFull`): loads, then the twelve
// products and sums ordered so neighbours do not wait on each other (the 68080's FPU takes 5-6
// cycles a result but one an independent operation). Clip codes come from the stored
// single-precision clip values (reloaded), as sign bits: `fmove.s fp,dN`, `add.l`, `addx.l`,
// which gives exactly the Rust version's bits except the guard-band product (extended here).
// a5 args, a4 list, d4 count, a0 matrix (column-major), a1 point, a2 constants, a3 Vtx (32 bytes:
// clip 0, screen 16, code 24, key 28).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_vertices",
    "m2soft_vertices:",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    movem.l %d2-%d4/%a2-%a5,-(%sp)",
    "    move.l 104(%sp),%a5",
    "    move.l (%a5),%a4",
    "    move.l 4(%a5),%d4",
    "    move.l 12(%a5),%a0",
    "    move.l 16(%a5),%a2",
    "1:",
    "    move.l (%a4)+,%d0",
    "    move.l %d0,%d1",
    "    add.l %d1,%d1",
    "    add.l %d0,%d1",
    "    lsl.l #2,%d1",
    "    move.l 8(%a5),%a1",
    "    add.l %d1,%a1",
    "    move.l %d0,%d1",
    "    lsl.l #5,%d1",
    "    move.l 20(%a5),%a3",
    "    add.l %d1,%a3",
    // transform
    "    fmove.s (%a1),%fp0",
    "    fmove.s 4(%a1),%fp1",
    "    fmove.s 8(%a1),%fp2",
    "    fmove.s (%a0),%fp3",
    "    fmove.s 4(%a0),%fp4",
    "    fmove.s 8(%a0),%fp5",
    "    fmove.s 12(%a0),%fp6",
    "    fmul.x %fp0,%fp3",
    "    fmul.x %fp0,%fp4",
    "    fmul.x %fp0,%fp5",
    "    fmul.x %fp0,%fp6",
    "    fmove.s 16(%a0),%fp0",
    "    fmove.s 20(%a0),%fp7",
    "    fmul.x %fp1,%fp0",
    "    fmul.x %fp1,%fp7",
    "    fadd.x %fp0,%fp3",
    "    fadd.x %fp7,%fp4",
    "    fmove.s 24(%a0),%fp0",
    "    fmul.x %fp1,%fp0",
    "    fmul.s 28(%a0),%fp1",
    "    fadd.x %fp0,%fp5",
    "    fadd.x %fp1,%fp6",
    "    fmove.s 32(%a0),%fp0",
    "    fmove.s 36(%a0),%fp1",
    "    fmul.x %fp2,%fp0",
    "    fmul.x %fp2,%fp1",
    "    fmove.s 40(%a0),%fp7",
    "    fmul.x %fp2,%fp7",
    "    fmul.s 44(%a0),%fp2",
    "    fadd.s 48(%a0),%fp0",
    "    fadd.s 52(%a0),%fp1",
    "    fadd.s 56(%a0),%fp7",
    "    fadd.s 60(%a0),%fp2",
    "    fadd.x %fp0,%fp3",
    "    fadd.x %fp1,%fp4",
    "    fadd.x %fp7,%fp5",
    "    fadd.x %fp2,%fp6",
    "    fmove.s %fp3,(%a3)",
    "    fmove.s %fp4,4(%a3)",
    "    fmove.s %fp5,8(%a3)",
    "    fmove.s %fp6,12(%a3)",
    // the codes, from the stored values
    "    fmove.s (%a3),%fp3",
    "    fmove.s 4(%a3),%fp4",
    "    fmove.s 8(%a3),%fp5",
    "    fmove.s 12(%a3),%fp6",
    "    moveq #0,%d1",
    "    fmove.s (%a2),%fp0",
    "    fmul.x %fp6,%fp0",
    "    fmove.s 4(%a2),%fp1",
    "    fmul.x %fp6,%fp1",
    "    fabs.x %fp3,%fp2",
    "    fabs.x %fp4,%fp7",
    "    fsub.x %fp2,%fp0",
    "    fsub.x %fp7,%fp1",
    "    fmove.s %fp0,%d0",
    "    fmove.s %fp1,%d2",
    "    or.l %d2,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.x %fp6,%fp0",
    "    fsub.s 16(%a2),%fp0",
    "    fmove.x %fp6,%fp1",
    "    fsub.x %fp5,%fp1",
    "    fmove.x %fp6,%fp2",
    "    fadd.x %fp4,%fp2",
    "    fmove.x %fp6,%fp7",
    "    fsub.x %fp4,%fp7",
    "    fmove.s %fp0,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.s %fp1,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    move.l 8(%a3),%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.s %fp2,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.s %fp7,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.x %fp6,%fp0",
    "    fadd.x %fp3,%fp0",
    "    fmove.x %fp6,%fp1",
    "    fsub.x %fp3,%fp1",
    "    fmove.s %fp0,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    fmove.s %fp1,%d0",
    "    add.l %d0,%d0",
    "    addx.l %d1,%d1",
    "    move.l %d1,24(%a3)",
    // screen position
    "    fmove.l #1,%fp0",
    "    fmove.x %fp0,%fp7",
    "    fdiv.x %fp6,%fp0",
    "    fmove.x %fp3,%fp1",
    "    fmul.x %fp0,%fp1",
    "    fmove.x %fp4,%fp2",
    "    fmul.x %fp0,%fp2",
    "    fadd.x %fp7,%fp1",
    "    fsub.x %fp2,%fp7",
    "    fmul.s 8(%a2),%fp1",
    "    fmul.s 12(%a2),%fp7",
    "    fmove.s %fp1,16(%a3)",
    "    fmove.s %fp7,20(%a3)",
    // depth key: far_first_key of w's bits
    "    move.l 12(%a3),%d0",
    "    bmi.s 2f",
    "    not.l %d0",
    "    bclr #31,%d0",
    "2:",
    "    move.l %d0,28(%a3)",
    "    subq.l #1,%d4",
    "    bne.w 1b",
    "    movem.l (%sp)+,%d2-%d4/%a2-%a5",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    rts",
);

/// Clip-code bits. The first seven: outside a plane (a triangle with all three corners outside
/// the same one is not drawn). `OUT_SLOW`: needs near clipping or is beyond the guard band, so
/// the triangle takes the float path.
const OUT_PLANES: u32 = 0x7f;
const OUT_NEAR: u32 = 1 << 4;
const OUT_W: u32 = 1 << 6;
const OUT_GUARD: u32 = 1 << 7;
const OUT_SLOW: u32 = OUT_NEAR | OUT_W | OUT_GUARD;

/// 1 when `v` is negative (its sign bit): a test without a float compare-and-branch, which costs
/// about 15 cycles on the 68080.
#[inline(always)]
fn neg(v: f32) -> u32 {
    v.to_bits() >> 31
}

impl FastLandscape {
    /// Whether the landscape is sure to cover every pixel of the view, so the frame needs no
    /// clear. It needs the eye over the map (a cell in from its edge) and above the ground near
    /// it, and a height m with the near plane above it, the far plane below it, the rays
    /// through the view's corners meeting y = m inside the map, and no ground lower than m
    /// under the quad they meet it in (`Grid::block_low` gives a lower bound). Every pixel's ray
    /// meets y = m inside that quad, at or below the ground, having started above it over the
    /// map, so it crosses the landscape. m starts at the map's lowest height and is raised to
    /// the bound found under the last quad. False when unsure. A one-pixel crack between
    /// triangles (rare in the 68k's fixed point) then keeps the buffer's earlier pixel.
    pub fn covers_view(&self, view_proj: &Mat4, eye: [f32; 3]) -> bool {
        let g = &self.grid;
        if !g.inside(eye[0], eye[2]) {
            return false;
        }
        let eye_ground = match g.high_near(&self.pos, eye[0], eye[2]) {
            Some(h) if eye[1] > h => h,
            _ => return false,
        };
        let Some(inv) = view_proj.inverse() else {
            return false;
        };
        let rays = [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|[x, y]| {
            (
                inv.transform_point3([x, y, 0.0]),
                inv.transform_point3([x, y, 1.0]),
            )
        });
        let mut m = g.min_y;
        for _ in 0..4 {
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            let mut all_inside = true;
            for (n, f) in &rays {
                if !(n[1] > m && f[1] < m) {
                    return false;
                }
                let t = (n[1] - m) / (n[1] - f[1]);
                let (x, z) = (n[0] + t * (f[0] - n[0]), n[2] + t * (f[2] - n[2]));
                if !g.inside(x, z) {
                    all_inside = false;
                    break;
                }
                lo = [lo[0].min(x), lo[1].min(z)];
                hi = [hi[0].max(x), hi[1].max(z)];
            }
            if all_inside {
                let ground = g.lowest_under(lo, hi);
                if ground >= m {
                    return true;
                }
                if lo[0] < hi[0] && ground > g.min_y {
                    // Not proven at m: retry with the bound found (a higher m gives a nearer,
                    // smaller quad).
                    m = ground;
                    continue;
                }
                return false;
            }
            // A corner missed the map at m: try halfway to the eye's ground.
            if eye_ground <= m {
                return false;
            }
            m = 0.5 * (m + eye_ground);
        }
        false
    }

    /// The built tables as raw words, for the `soak` test program.
    #[doc(hidden)]
    pub fn tables(&self) -> [(&'static str, &[u32]); 5] {
        // SAFETY: plain numbers without padding; every element type is a multiple of 4 bytes
        // or, for the 16-bit texels, cut to whole words of an allocation aligned for the check.
        fn words<T>(v: &[T]) -> &[u32] {
            let (head, mid, _) = unsafe { v.align_to::<u32>() };
            debug_assert!(head.len() < 2);
            mid
        }
        [
            ("tris", words(&self.tris)),
            ("tile_verts", words(&self.tile_verts)),
            ("texels", words(&self.texels)),
            ("padded", words(&self.padded)),
            ("uv", words(&self.uv)),
        ]
    }

    /// The triangles in drawing-table order (the index the Maggie tile table follows).
    pub fn tris(&self) -> &[[u32; 3]] {
        &self.tris
    }

    pub fn new(land: &Landscape, cell_cols: u32, cell_rows: u32) -> Self {
        Self::build(land, cell_cols, cell_rows, TILE, None)
    }

    /// The grid points' positions (row-major, `cols + 1` a row; x and z in cells, y in
    /// cells of height), for moving the water's points (its wobble). Tiles keep the boxes
    /// they were built with: widen them first with [`Self::widen_boxes`].
    pub fn points_mut(&mut self) -> &mut [[f32; 3]] {
        &mut self.pos
    }

    /// Marks the triangles whose corners are all submerged (`submerged`: per grid point): those
    /// [`draw_landscape_split`] draws before its callback.
    pub fn set_water(&mut self, submerged: &[bool]) {
        let sub = |v: u32| submerged.get(v as usize).copied().unwrap_or(false);
        self.water = self
            .tris
            .iter()
            .map(|t| sub(t[0]) && sub(t[1]) && sub(t[2]))
            .collect();
    }

    /// How many tiles the landscape is cut into.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// The grid points tile `tile`'s triangles use, each once.
    pub fn tile_points(&self, tile: usize) -> &[u32] {
        let r = &self.tiles[tile].verts;
        &self.tile_verts[r.start as usize..r.end as usize]
    }

    /// Calls `f` with each tile the view may show (the culling `draw_landscape_fast` does).
    pub fn visible_tiles(&self, view_proj: &Mat4, mut f: impl FnMut(usize)) {
        let cull = Cull::new(frustum(view_proj));
        for (r, min, max) in &self.groups {
            if cull.outside(*min, *max) {
                continue;
            }
            let start = r.start as usize;
            for (k, tile) in self.tiles[start..r.end as usize].iter().enumerate() {
                if !cull.outside(tile.min, tile.max) {
                    f(start + k);
                }
            }
        }
    }

    /// Widens every tile's and group's box by `by` on each axis, both ways: room for points
    /// moved later with [`Self::points_mut`].
    pub fn widen_boxes(&mut self, by: [f32; 3]) {
        let widen = |min: &mut [f32; 3], max: &mut [f32; 3]| {
            for k in 0..3 {
                min[k] -= by[k];
                max[k] += by[k];
            }
        };
        for t in &mut self.tiles {
            widen(&mut t.min, &mut t.max);
        }
        for (_, min, max) in &mut self.groups {
            widen(min, max);
        }
    }

    /// As `new`, with fewer triangles (`simplify`): the ground stays within `simple.error` of the
    /// map's. The tiles are the largest even divisor of the texture tiles up to 10 cells (even:
    /// the map's mesh is made of 2x2-cell blocks), or 8 cells if it has none, when tiles
    /// crossing a texture tile keep the map's triangles.
    pub fn simplified(
        land: &Landscape,
        cell_cols: u32,
        cell_rows: u32,
        simple: &Simple<'_>,
    ) -> Self {
        let tile = (2..=10)
            .rev()
            .step_by(2)
            .find(|b| simple.texture_cells.is_multiple_of(*b))
            .unwrap_or(8);
        Self::build(land, cell_cols, cell_rows, tile, Some(simple))
    }

    /// Builds again if the tables came out damaged (`corners_ok`).
    fn build(
        land: &Landscape,
        cell_cols: u32,
        cell_rows: u32,
        tile: u32,
        simple: Option<&Simple<'_>>,
    ) -> Self {
        (0..3)
            .find_map(|_| Self::try_build(land, cell_cols, cell_rows, tile, simple))
            .expect("the landscape's triangles have corners outside the map")
    }

    fn try_build(
        land: &Landscape,
        cell_cols: u32,
        cell_rows: u32,
        tile: u32,
        simple: Option<&Simple<'_>>,
    ) -> Option<Self> {
        let vw = cell_cols + 1;
        let tiles_x = cell_cols.div_ceil(tile);
        let tiles_y = cell_rows.div_ceil(tile);
        let mut buckets: Vec<Vec<[u32; 3]>> = vec![Vec::new(); (tiles_x * tiles_y) as usize];
        for t in &land.triangles {
            // The triangle's first corner decides its tile (all corners are in one 2x2 block);
            // simplified, its lowest column and row, as the Maggie tiles' (a first corner on the
            // block's far edge would put it in the next tile, sticking out of it).
            let (c, r) = if simple.is_some() {
                (
                    t.map(|v| v % vw).into_iter().min().unwrap_or(0),
                    t.map(|v| v / vw).into_iter().min().unwrap_or(0),
                )
            } else {
                (t[0] % vw, t[0] / vw)
            };
            let (c, r) = (c.min(cell_cols - 1), r.min(cell_rows - 1));
            buckets[((r / tile) * tiles_x + c / tile) as usize].push(*t);
        }
        // Per block of the tile grid: a lower bound of the ground in it, or minus infinity when
        // it has a cell no triangle covers (its centre in none) or no triangles at all.
        let block_low = {
            let mut hit = vec![false; (cell_cols * cell_rows) as usize];
            for t in &land.triangles {
                let p = t.map(|v| ((v % vw) as i32, (v / vw) as i32));
                let lo = (p.iter().map(|q| q.0).min(), p.iter().map(|q| q.1).min());
                let hi = (p.iter().map(|q| q.0).max(), p.iter().map(|q| q.1).max());
                let (Some(c0), Some(r0), Some(c1), Some(r1)) = (lo.0, lo.1, hi.0, hi.1) else {
                    continue;
                };
                for r in r0..r1.min(cell_rows as i32) {
                    for c in c0..c1.min(cell_cols as i32) {
                        // Doubled coordinates: the centre (2c + 1, 2r + 1) exactly.
                        let (x, y) = (2 * c + 1, 2 * r + 1);
                        let e = |a: (i32, i32), b: (i32, i32)| {
                            (2 * b.0 - 2 * a.0) * (y - 2 * a.1)
                                - (2 * b.1 - 2 * a.1) * (x - 2 * a.0)
                        };
                        let d = [e(p[0], p[1]), e(p[1], p[2]), e(p[2], p[0])];
                        if d.iter().all(|&v| v >= 0) || d.iter().all(|&v| v <= 0) {
                            hit[(r * cell_cols as i32 + c) as usize] = true;
                        }
                    }
                }
            }
            // The lowest vertex of the triangles meeting each block bounds the ground there.
            let mut low = vec![f32::INFINITY; buckets.len()];
            for t in &land.triangles {
                let y = t
                    .iter()
                    .map(|&v| land.points[v as usize].position[1])
                    .fold(f32::INFINITY, f32::min);
                let cs = t.map(|v| v % vw);
                let rs = t.map(|v| v / vw);
                let block = |v: u32, n: u32| v.min(n - 1) / tile;
                let (bc0, bc1) = (block(cs.into_iter().min().unwrap_or(0), cell_cols), {
                    // A vertex on a block's far edge does not enter the next block.
                    let m = cs.into_iter().max().unwrap_or(0);
                    block(m.saturating_sub(1), cell_cols)
                });
                let (br0, br1) = (block(rs.into_iter().min().unwrap_or(0), cell_rows), {
                    let m = rs.into_iter().max().unwrap_or(0);
                    block(m.saturating_sub(1), cell_rows)
                });
                for br in br0..=br1.max(br0) {
                    for bc in bc0..=bc1.max(bc0) {
                        let b = (br * tiles_x + bc) as usize;
                        low[b] = low[b].min(y);
                    }
                }
            }
            for (i, &h) in hit.iter().enumerate() {
                if !h {
                    let (c, r) = (i as u32 % cell_cols, i as u32 / cell_cols);
                    low[((r / tile) * tiles_x + c / tile) as usize] = f32::NEG_INFINITY;
                }
            }
            for (l, b) in low.iter_mut().zip(&buckets) {
                if b.is_empty() || !l.is_finite() {
                    *l = f32::NEG_INFINITY;
                }
            }
            low
        };
        let error = simple.map_or(0.0, |s| s.error.max(0.0));
        let block_low = block_low.into_iter().map(|l| l - error).collect();
        if let Some(s) = simple {
            simplify_cached(land, vw, tile, tiles_x, tiles_y, s, &mut buckets);
        }
        let mut tris = Vec::with_capacity(land.triangles.len());
        let mut tile_verts = Vec::new();
        let mut tiles = Vec::with_capacity(buckets.len());
        for b in buckets {
            if b.is_empty() {
                continue;
            }
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            for v in b.iter().flatten() {
                let p = land.points[*v as usize].position;
                for k in 0..3 {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
            let start = tris.len() as u32;
            tris.extend_from_slice(&b);
            let mut vs: Vec<u32> = b.iter().flatten().copied().collect();
            vs.sort_unstable();
            vs.dedup();
            let vstart = tile_verts.len() as u32;
            tile_verts.extend_from_slice(&vs);
            let verts = vstart..tile_verts.len() as u32;
            let tris_range = start..tris.len() as u32;
            tiles.push(Tile {
                verts,
                tris: tris_range,
                min,
                max,
            });
        }
        let texels: Vec<u16> = land
            .texels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| rgb565(p[0], p[1], p[2]))
            .collect();
        let neighbour = core::array::from_fn(|i| {
            let shift = (i * 2) as u32;
            (
                ((crate::NEIGHBOUR_DX >> shift) & 3) as i32 - 1,
                ((crate::NEIGHBOUR_DY >> shift) & 3) as i32 - 1,
            )
        });
        let (tw, th) = (land.tex_w as i32, land.tex_h as i32);
        // A power-of-two row length: the span loop finds a row with a shift and a mask.
        let pad_stride = ((tw + 2 * PAD) as u32).next_power_of_two() as i32;
        let mut padded = Vec::with_capacity((pad_stride * (th + 2 * PAD)) as usize);
        for y in -PAD..th + PAD {
            let row = (y.clamp(0, th - 1) * tw) as usize;
            let row = &texels[row..row + tw as usize];
            padded.resize(padded.len() + PAD as usize, row[0]);
            padded.extend_from_slice(row);
            let right = (pad_stride - PAD - tw) as usize;
            padded.resize(padded.len() + right, row[row.len() - 1]);
        }
        // m2soft_draw_run indexes the vertices without checks.
        if !corners_ok(&tris, land.points.len()) {
            return None;
        }
        let pad_neighbour = neighbour.map(|(dx, dy)| dy * pad_stride + dx);
        let mut grid = Grid {
            block_low,
            tiles_x,
            tile,
            ..Grid::new(land, vw, cell_rows + 1)
        };
        grid.min_y -= error;
        let groups = (0..tiles.len())
            .step_by(GROUP)
            .map(|a| {
                let b = (a + GROUP).min(tiles.len());
                let mut min = [f32::INFINITY; 3];
                let mut max = [f32::NEG_INFINITY; 3];
                for t in &tiles[a..b] {
                    for k in 0..3 {
                        min[k] = min[k].min(t.min[k]);
                        max[k] = max[k].max(t.max[k]);
                    }
                }
                (a as u32..b as u32, min, max)
            })
            .collect();
        Some(Self {
            grid,
            groups,
            padded,
            pad_stride,
            pad_neighbour,
            pos: land.points.iter().map(|p| p.position).collect(),
            tile_verts,
            water: Vec::new(),
            uv: land.points.iter().map(|p| p.uv).collect(),
            tiles,
            tris,
            texels,
            tex_w: land.tex_w as i32,
            tex_h: land.tex_h as i32,
            neighbour,
        })
    }
}

/// The landscape's grid of points, for `FastLandscape::covers_view`.
struct Grid {
    cols: u32,
    rows: u32,
    origin: [f32; 2],
    /// Point spacing along x and z (either can be negative).
    step: [f32; 2],
    /// x and z bounds, inset by a cell.
    inner: [f32; 4],
    min_y: f32,
    /// Per block of the tile grid (`tile` cells square, `tiles_x` a row): a lower bound of the
    /// ground in it, minus infinity for a block with a hole.
    block_low: Vec<f32>,
    tiles_x: u32,
    tile: u32,
}

impl Grid {
    fn new(land: &Landscape, cols: u32, rows: u32) -> Self {
        let p = |i: u32| land.points[i as usize].position;
        let (o, px, pz) = (p(0), p(1.min(cols - 1)), p(cols.min(cols * rows - 1)));
        let step = [px[0] - o[0], pz[2] - o[2]];
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for q in &land.points {
            for k in 0..3 {
                lo[k] = lo[k].min(q.position[k]);
                hi[k] = hi[k].max(q.position[k]);
            }
        }
        let (ax, az) = (step[0].abs(), step[1].abs());
        Grid {
            cols,
            rows,
            origin: [o[0], o[2]],
            step,
            inner: [lo[0] + ax, hi[0] - ax, lo[2] + az, hi[2] - az],
            min_y: lo[1],
            block_low: Vec::new(),
            tiles_x: 1,
            tile: 1,
        }
    }

    /// A lower bound of the ground under the x-z box `lo`..`hi` (inside the grid): minus
    /// infinity if it meets a hole.
    fn lowest_under(&self, lo: [f32; 2], hi: [f32; 2]) -> f32 {
        let (ca, cb) = (self.cell(lo[0], 0), self.cell(hi[0], 0));
        let (ra, rb) = (self.cell(lo[1], 1), self.cell(hi[1], 1));
        let last = |n: u32| i64::from(n.saturating_sub(2));
        let (c0, c1) = (
            ca.min(cb).clamp(0, last(self.cols)),
            ca.max(cb).clamp(0, last(self.cols)),
        );
        let (r0, r1) = (
            ra.min(rb).clamp(0, last(self.rows)),
            ra.max(rb).clamp(0, last(self.rows)),
        );
        // 32-bit counters and a plain compare (no NaN here): 64-bit steps are pairs of
        // instructions on the 68k.
        let t = self.tile as i32;
        let (c0, c1, r0, r1) = (c0 as i32 / t, c1 as i32 / t, r0 as i32 / t, r1 as i32 / t);
        let mut low = f32::INFINITY;
        for br in r0..=r1 {
            let row = &self.block_low[(br * self.tiles_x as i32) as usize..];
            for &v in &row[c0 as usize..=c1 as usize] {
                if v < low {
                    low = v;
                }
            }
        }
        low
    }

    /// The cell column (k = 0, from x) or row (k = 1, from z) of a coordinate inside the grid,
    /// where it is positive, so truncating is flooring (`floor` is a slow call on the 68k).
    fn cell(&self, v: f32, k: usize) -> i64 {
        ((v - self.origin[k]) / self.step[k]) as i64
    }

    fn inside(&self, x: f32, z: f32) -> bool {
        x > self.inner[0] && x < self.inner[1] && z > self.inner[2] && z < self.inner[3]
    }

    /// The highest of `pos` (the grid's points) within a cell of (x, z), or None off the grid.
    fn high_near(&self, pos: &[[f32; 3]], x: f32, z: f32) -> Option<f32> {
        if self.step[0] == 0.0 || self.step[1] == 0.0 {
            return None;
        }
        let (c, r) = (self.cell(x, 0), self.cell(z, 1));
        let mut high = f32::NEG_INFINITY;
        for rr in r - 1..=r + 2 {
            for cc in c - 1..=c + 2 {
                if cc < 0 || rr < 0 || cc >= i64::from(self.cols) || rr >= i64::from(self.rows) {
                    return None;
                }
                high = high.max(pos[(rr * i64::from(self.cols) + cc) as usize][1]);
            }
        }
        Some(high)
    }
}

/// The six frustum planes (a, b, c, d: inside when a x + b y + c z + d >= 0) of a zero-to-one
/// depth projection.
fn frustum(m: &Mat4) -> [[f32; 4]; 6] {
    let row = |i: usize| [m.cols[0][i], m.cols[1][i], m.cols[2][i], m.cols[3][i]];
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|k| a[k] + b[k]);
    let sub = |a: [f32; 4], b: [f32; 4]| core::array::from_fn(|k| a[k] - b[k]);
    [
        add(r3, r0),
        sub(r3, r0),
        add(r3, r1),
        sub(r3, r1),
        r2,
        sub(r3, r2),
    ]
}

/// The frustum's planes with, for each, which of a box's corners is furthest along its normal
/// (per axis: true for the box's max), chosen once a frame instead of per box.
struct Cull {
    planes: [[f32; 4]; 6],
    far: [[bool; 3]; 6],
}

impl Cull {
    fn new(planes: [[f32; 4]; 6]) -> Self {
        Cull {
            far: planes.map(|p| [p[0] >= 0.0, p[1] >= 0.0, p[2] >= 0.0]),
            planes,
        }
    }

    /// Whether the box is wholly outside one of the planes (its furthest corner behind it).
    fn outside(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        self.planes.iter().zip(&self.far).any(|(p, f)| {
            let x = if f[0] { max[0] } else { min[0] };
            let y = if f[1] { max[1] } else { min[1] };
            let z = if f[2] { max[2] } else { min[2] };
            p[0] * x + p[1] * y + p[2] * z + p[3] < 0.0
        })
    }
}

pub fn draw_landscape_fast(
    land: &Landscape,
    fast: &FastLandscape,
    view_proj: &Mat4,
    scratch: &mut Scratch,
    frame: &mut Frame16,
    mag: Option<&crate::maggie::MaggieSpans>,
) -> Stats {
    draw_landscape_split(land, fast, view_proj, scratch, frame, mag, None)
}

/// What [`draw_landscape_split`] calls between the water's triangles and the dry land's.
pub type Between<'a> = &'a mut dyn FnMut(&mut Frame16);

/// As [`draw_landscape_fast`], but with `between` the triangles under the water (`set_water`)
/// are drawn first, each part in painter's order, and `between` is called before the dry land:
/// what it draws (the reflections) shows only where the water is.
pub fn draw_landscape_split(
    land: &Landscape,
    fast: &FastLandscape,
    view_proj: &Mat4,
    scratch: &mut Scratch,
    frame: &mut Frame16,
    mag: Option<&crate::maggie::MaggieSpans>,
    mut between: Option<Between<'_>>,
) -> Stats {
    if let Some(m) = mag {
        m.begin();
    }
    let m = &view_proj.cols;
    let planes = frustum(view_proj);
    let n = land.points.len();
    if scratch.vtx.len() != n {
        scratch.vtx = vec![Vtx::default(); n];
    }
    // The triangles' corner indices were checked against `fast`'s grid (FastLandscape::new);
    // `classify` and the draw kernels index `vtx` with them.
    assert_eq!(fast.uv.len(), n, "landscape and fast landscape differ");
    scratch.todo_key.clear();
    scratch.todo_tri.clear();
    let mut stats = Stats {
        triangles_in: fast.tris.len() as u32,
        ..Stats::default()
    };
    let c0 = crate::cycle_count();
    let (hw, hh) = (0.5 * frame.width as f32, 0.5 * frame.height as f32);
    // The guard band in NDC units (|x / w| <= g), kept inside GUARD pixels.
    let (gx, gy) = ((GUARD - 64.0) / hw - 1.0, (GUARD - 64.0) / hh - 1.0);

    let cull = Cull::new(planes);
    let visible = fast
        .groups
        .iter()
        .filter(|(_, min, max)| !cull.outside(*min, *max))
        .flat_map(|(r, _, _)| &fast.tiles[r.start as usize..r.end as usize]);
    for tile in visible {
        if cull.outside(tile.min, tile.max) {
            continue;
        }
        let (tris, verts) = (tile.tris.clone(), &tile.verts);
        stats.triangles_tested += tris.len() as u32;
        // The tile's vertices in one call (a vertex on a border of two visible tiles is
        // transformed twice, to the same values).
        let verts = &fast.tile_verts[verts.start as usize..verts.end as usize];
        if !verts.is_empty() {
            let k = [gx, gy, hw, hh, 1e-6];
            transform_vertices(verts, &fast.pos, m, &k, &mut scratch.vtx);
        }
        classify(
            &fast.tris,
            tris,
            &scratch.vtx,
            &mut scratch.todo_key,
            &mut scratch.todo_tri,
        );
    }
    let c1 = crate::cycle_count();
    // Farthest first (the original's painter's order).
    // A radix sort: the GCC backend makes every swap in core's sorts a memmove call on the 68k.
    radix_sort_pairs(
        &mut scratch.todo_key,
        &mut scratch.todo_tri,
        &mut scratch.tmp_key,
        &mut scratch.tmp_tri,
        &mut scratch.counts,
    );

    stats.triangles_sorted = scratch.todo_tri.len() as u32;
    // Fog: the triangles' depths into the map, farthest first (the spans' light comes from it).
    // Those crossing the near plane or beyond the guard band are clipped first, as drawn (a far
    // triangle behind them would otherwise keep their cells).
    if crate::fog::needs_raster() {
        let fc = crate::cycle_count();
        let vtx = &scratch.vtx;
        for &ti in &scratch.todo_tri {
            let t = fast.tris[ti as usize];
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            let (va, vb, vc) = (&vtx[a], &vtx[b], &vtx[c]);
            #[cfg(target_arch = "m68k")]
            if (va.code | vb.code | vc.code) & OUT_SLOW == 0 {
                // SAFETY: the corners are Vtx (repr(C): clip at 0, screen at 16).
                unsafe {
                    crate::fog::m2soft_fog_raster(
                        va.clip.as_ptr(),
                        vb.clip.as_ptr(),
                        vc.clip.as_ptr(),
                    )
                };
            }
            #[cfg(not(target_arch = "m68k"))]
            if (va.code | vb.code | vc.code) & OUT_SLOW == 0 {
                crate::fog::raster_tri(
                    va.screen[0],
                    va.screen[1],
                    va.clip[3],
                    vb.screen[0],
                    vb.screen[1],
                    vb.clip[3],
                    vc.screen[0],
                    vc.screen[1],
                    vc.clip[3],
                );
            }
            if (va.code | vb.code | vc.code) & OUT_SLOW != 0 {
                let sc = crate::cycle_count();
                stats.fog_clipped[1] += 1;
                let corner = |v: &Vtx| ClipVertex {
                    pos: v.clip,
                    uv: [0.0; 2],
                };
                let (poly, n) = clip_near(&[corner(va), corner(vb), corner(vc)]);
                for k in 1..n.saturating_sub(1) {
                    let (p, q, r) = (&poly[0], &poly[k], &poly[k + 1]);
                    let (sp, sq, sr) = (
                        to_screen(p, frame.width, frame.height),
                        to_screen(q, frame.width, frame.height),
                        to_screen(r, frame.width, frame.height),
                    );
                    // Pieces this far off the screen would overflow the rasteriser's 16.16.
                    let far = |c: &[f32; 5]| c[0].abs() > 32768.0 || c[1].abs() > 32768.0;
                    if far(&sp) || far(&sq) || far(&sr) {
                        continue;
                    }
                    crate::fog::raster_tri(
                        sp[0], sp[1], p.pos[3], sq[0], sq[1], q.pos[3], sr[0], sr[1], r.pos[3],
                    );
                }
                stats.fog_clipped[0] += crate::cycle_count().wrapping_sub(sc);
            }
        }
        crate::fog::raster_done(&mut scratch.fog_row);
        stats.fog_cycles = crate::cycle_count().wrapping_sub(fc);
    }
    // After the fog's raster, which wants every triangle farthest first.
    // The water's triangles first (stable: each part stays farthest first).
    let split = if between.is_some() && fast.water.len() == fast.tris.len() {
        let todo = &mut scratch.todo_tri;
        let water = &fast.water;
        let (mut wet, mut dry): (Vec<u32>, Vec<u32>) =
            todo.iter().partition(|&&t| water[t as usize]);
        let n = wet.len();
        todo.clear();
        todo.append(&mut wet);
        todo.append(&mut dry);
        n
    } else {
        scratch.todo_tri.len()
    };
    let c2 = crate::cycle_count();
    let skip = SKIP_STAGE.load(core::sync::atomic::Ordering::Relaxed);
    let todo = core::mem::take(&mut scratch.todo_tri);
    // The set-up kernel's frame and output, filled per triangle.
    let mut ctx = TriCtx {
        tex_w: fast.tex_w as f32,
        tex_h: fast.tex_h as f32,
        w: frame.width as i32,
        h: frame.height as i32,
        base: frame.pixels_mut().as_mut_ptr(),
        u_origin: 0,
        v_origin: 0,
    };
    let mut out = TriOut::default();
    // On the 68k the Maggie path's ordinary triangles are drawn by m2soft_draw_run, which stops
    // at each triangle the code below must draw (near-plane clipping, steep texture): the
    // order stays the same.
    #[cfg(target_arch = "m68k")]
    let mut run = mag.filter(|_| skip == 0).map(|m| {
        let mt = m.land.by_triangle();
        // FastLandscape::new checked every corner index against the grid's points.
        assert!(mt.len() == fast.tris.len() && fast.uv.len() == scratch.vtx.len());
        DrawRun {
            todo: todo.as_ptr(),
            n: todo.len() as u32,
            i: 0,
            tris: fast.tris.as_ptr(),
            vtx: scratch.vtx.as_ptr(),
            uv: fast.uv.as_ptr(),
            mag_tris: mt.as_ptr(),
            tile_base: m.land.tile_ptr(0),
            drawn: 0,
            pixels: 0,
            ctx: TriCtx { ..ctx },
            tin: TriIn { c: [[0.0; 4]; 3] },
            out: TriOut::default(),
        }
    });
    let mut next = 0;
    let mut end = split;
    loop {
        if next == end {
            // The water is drawn: the callback's turn (once), then the dry land.
            if let Some(f) = between.take() {
                f(frame);
                if let Some(m) = mag {
                    m.begin();
                }
            }
            if end == todo.len() {
                break;
            }
            end = todo.len();
            continue;
        }
        #[cfg(target_arch = "m68k")]
        if let Some(r) = &mut run {
            r.i = next as u32;
            r.n = end as u32;
            // SAFETY: the indices are checked above; the frame rows come from tri_setup.
            unsafe { m2soft_draw_run(r) };
            next = r.i as usize;
            if next == end {
                continue;
            }
        }
        let ti = todo[next] as usize;
        next += 1;
        let t = fast.tris[ti];
        // Plain casts: an array `map` is out-of-line helper calls through the GCC backend.
        let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
        let vtx = &scratch.vtx;
        if (vtx[a].code | vtx[b].code | vtx[c].code) & OUT_SLOW == 0 {
            // Inside the guard band and in front of the near plane: no clipping.
            let corner = |k: usize| {
                let [x, y] = vtx[k].screen;
                let [u, v] = fast.uv[k];
                [x, y, 0.0, u, v]
            };
            let (p, q, r) = (corner(a), corner(b), corner(c));
            // Front faces turn clockwise on screen (y down): negative area.
            let area = (q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1]);
            if neg(area) == 0 {
                continue;
            }
            if let Some(m) = mag {
                let mt = m.land.tri(ti);
                ctx.u_origin = mt.u_origin;
                ctx.v_origin = mt.v_origin;
                let tin = TriIn {
                    c: [
                        [p[0], p[1], p[3], p[4]],
                        [q[0], q[1], q[3], q[4]],
                        [r[0], r[1], r[3], r[4]],
                    ],
                };
                tri_setup(&tin, &ctx, &mut out);
                match out.status {
                    -2 => continue,
                    -1 => {
                        let Some(uv) = UvGrad::new(fast, &p, &q, &r) else {
                            continue;
                        };
                        stats.triangles_drawn += 1;
                        if skip < 2 {
                            stats.pixels += fill(fast, frame, &uv, &[p, q, r]);
                        }
                    }
                    halves => {
                        stats.triangles_drawn += 1;
                        if skip < 1 {
                            m.triangle(&mt, out.dudx, out.dvdx);
                            for h in &mut out.h[..halves as usize] {
                                // SAFETY: tri_setup keeps the rows inside the frame.
                                stats.pixels += u64::from(unsafe { mag_rows(m, &mt, h) });
                            }
                        }
                    }
                }
                continue;
            }
            let Some(uv) = UvGrad::new(fast, &p, &q, &r) else {
                continue;
            };
            stats.triangles_drawn += 1;
            if skip < 2 {
                let mt = mag.map(|m| (m, m.land.tri(ti)));
                stats.pixels += match fill_fixed(fast, frame, &uv, &[p, q, r], true, mt) {
                    Some(n) => n,
                    None => fill(fast, frame, &uv, &[p, q, r]),
                };
            }
            continue;
        }
        let corner = |k: usize| ClipVertex {
            pos: vtx[k].clip,
            uv: land.points[k].uv,
        };
        let (corners, n) = clip_near(&[corner(a), corner(b), corner(c)]);
        let poly = &corners[..n];
        if poly.len() < 3 {
            continue;
        }
        let mut screen = [[0.0f32; 5]; 4];
        for (s, c) in screen.iter_mut().zip(poly) {
            *s = to_screen(c, frame.width, frame.height);
        }
        let screen = &screen[..poly.len()];
        if signed_area(screen) >= 0.0 {
            continue;
        }
        let Some(uv) = UvGrad::new(fast, &screen[0], &screen[1], &screen[2]) else {
            continue;
        };
        stats.triangles_drawn += 1;
        for k in 1..screen.len() - 1 {
            if skip < 2 {
                let tri = [screen[0], screen[k], screen[k + 1]];
                let mt = mag.map(|m| (m, m.land.tri(ti)));
                stats.pixels += match fill_fixed(fast, frame, &uv, &tri, false, mt) {
                    Some(n) => n,
                    None => fill(fast, frame, &uv, &tri),
                };
            }
        }
    }
    #[cfg(target_arch = "m68k")]
    if let Some(r) = &run {
        stats.triangles_drawn += r.drawn;
        stats.pixels += u64::from(r.pixels);
    }
    scratch.todo_tri = todo;
    if let Some(m) = mag {
        m.finish();
    }
    let c3 = crate::cycle_count();
    stats.cycles = [
        c1.wrapping_sub(c0),
        c2.wrapping_sub(c1),
        c3.wrapping_sub(c2),
    ];
    stats
}

/// Texture position in texels as planes over the screen.
struct UvGrad {
    u0: f32,
    dudx: f32,
    dudy: f32,
    v0: f32,
    dvdx: f32,
    dvdy: f32,
}

impl UvGrad {
    fn new(f: &FastLandscape, a: &[f32; 5], b: &[f32; 5], c: &[f32; 5]) -> Option<Self> {
        Self::with_size(f.tex_w as f32, f.tex_h as f32, a, b, c)
    }

    fn with_size(tw: f32, th: f32, a: &[f32; 5], b: &[f32; 5], c: &[f32; 5]) -> Option<Self> {
        let (e1x, e1y, e2x, e2y) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let det = e1x * e2y - e2x * e1y;
        if det.abs() < 1e-12 {
            return None;
        }
        let plane = |fa: f32, fb: f32, fc: f32, scale: f32| {
            let (d1, d2) = ((fb - fa) * scale, (fc - fa) * scale);
            let dx = (d1 * e2y - d2 * e1y) / det;
            let dy = (d2 * e1x - d1 * e2x) / det;
            (fa * scale - dx * a[0] - dy * a[1], dx, dy)
        };
        let (u0, dudx, dudy) = plane(a[3], b[3], c[3], tw);
        let (v0, dvdx, dvdy) = plane(a[4], b[4], c[4], th);
        Some(Self {
            u0,
            dudx,
            dudy,
            v0,
            dvdx,
            dvdy,
        })
    }
}

/// Fill one screen triangle (corners clockwise on screen) as spans; pixel centres at +0.5, a
/// pixel is drawn when its centre is in [left edge, right edge) and [top, bottom).
fn fill(f: &FastLandscape, frame: &mut Frame16, uv: &UvGrad, t: &[[f32; 5]; 3]) -> u64 {
    let mut p = [(t[0][0], t[0][1]), (t[1][0], t[1][1]), (t[2][0], t[2][1])];
    p.sort_by(|a, b| a.1.total_cmp(&b.1));
    let [(x0, y0), (x1, y1), (x2, y2)] = p;
    let (w, h) = (frame.width as i32, frame.height as i32);
    let y_start = ((y0 - 0.5).ceil() as i32).max(0);
    let y_end = ((y2 - 0.5).ceil() as i32).min(h);
    if y_start >= y_end || y2 - y0 <= 0.0 {
        return 0;
    }
    let long = (x2 - x0) / (y2 - y0);
    // Is the long edge (0->2) on the left? Compare it with corner 1 at corner 1's height.
    let long_at_1 = x0 + long * (y1 - y0);
    let long_left = long_at_1 < x1;
    let (tw, th) = (f.tex_w - 1, f.tex_h - 1);
    let mut n = 0u64;
    for py in y_start..y_end {
        let yc = py as f32 + 0.5;
        let xl_long = x0 + long * (yc - y0);
        let x_short = if yc < y1 {
            if y1 - y0 <= 0.0 {
                x1
            } else {
                x0 + (x1 - x0) * (yc - y0) / (y1 - y0)
            }
        } else if y2 - y1 <= 0.0 {
            x1
        } else {
            x1 + (x2 - x1) * (yc - y1) / (y2 - y1)
        };
        let (xl, xr) = if long_left {
            (xl_long, x_short)
        } else {
            (x_short, xl_long)
        };
        let xs = ((xl - 0.5).ceil() as i32).max(0);
        let xe = ((xr - 0.5).ceil() as i32).min(w);
        if xs >= xe {
            continue;
        }
        // terrain.wgsl samples at the 2-pixel span's left edge, half a pixel up: (x & !1, y).
        let sx = xs & !1;
        let sy = py as f32;
        let mut u = ((uv.u0 + uv.dudx * sx as f32 + uv.dudy * sy) * 65536.0) as i32;
        let mut v = ((uv.v0 + uv.dvdx * sx as f32 + uv.dvdy * sy) * 65536.0) as i32;
        let du = (uv.dudx * 2.0 * 65536.0) as i32;
        let dv = (uv.dvdx * 2.0 * 65536.0) as i32;
        let row = (py * w) as usize;
        let mut px = sx;
        while px < xe {
            let ix = u >> 16;
            let iy = v >> 16;
            let q = (((v >> 14) & 3) * 4 + ((u >> 14) & 3)) as usize;
            let (nx, ny) = f.neighbour[q];
            let a = f.texels[(iy.clamp(0, th) * f.tex_w + ix.clamp(0, tw)) as usize];
            let b = f.texels[((iy + ny).clamp(0, th) * f.tex_w + (ix + nx).clamp(0, tw)) as usize];
            let c = average(a, b);
            if px >= xs {
                frame.pixels_mut()[row + px as usize] = c;
                n += 1;
            }
            if px + 1 < xe {
                frame.pixels_mut()[row + px as usize + 1] = c;
                n += 1;
            }
            px += 2;
            u = u.wrapping_add(du);
            v = v.wrapping_add(dv);
        }
        // SAFETY: xs..xe of row py is inside the frame.
        unsafe {
            crate::fog::cpu_span(
                frame.pixels_mut()[row + xs as usize..].as_mut_ptr(),
                (xe - xs) as usize,
            )
        };
    }
    n
}

/// 16.16 from a float known to be in range (the guard checks make it so): no saturating checks.
#[inline(always)]
fn fx(v: f32) -> i32 {
    // SAFETY: callers keep |v| well under 32768 (screen guard band, MAX_GRAD, texture size).
    unsafe { (v * 65536.0).to_int_unchecked::<i32>() }
}

struct Edge {
    x: i32,
    dx: i32,
}

impl Edge {
    /// The edge (xa, ya)-(xb, yb) at the centre of row `r` (which it must cross), stepping a row
    /// at a time. `dy16` is yb - ya in 16.16, known positive.
    #[inline(always)]
    fn new(xa: f32, ya: f32, xb: f32, yb: f32, dy16: i32, r: i32) -> Self {
        let rc = r as f32 + 0.5;
        if dy16 < 0x8000 {
            // Under half a row: it crosses one row centre at most, and no step is needed.
            return Self {
                x: fx(xa + (xb - xa) * ((rc - ya) / (yb - ya))),
                dx: 0,
            };
        }
        // |slope| < 2 GUARD here, so its 16.16 form fits.
        let s = (xb - xa) / (yb - ya);
        Self {
            x: fx(xa + s * (rc - ya)),
            dx: fx(s),
        }
    }
}

/// `fill` with integer edge walking and a clamp-free texel loop. The same pixel rules and texture
/// positions (to 16.16 rounding). None when the triangle is outside the guard band or its texture
/// gradient is extreme: then the float `fill` draws it.
fn fill_fixed(
    f: &FastLandscape,
    frame: &mut Frame16,
    uv: &UvGrad,
    t: &[[f32; 5]; 3],
    guarded: bool,
    mag: Option<(&crate::maggie::MaggieSpans, crate::maggie::MagTri)>,
) -> Option<u64> {
    if !guarded {
        for c in t {
            if !(c[0] > -GUARD && c[0] < GUARD && c[1] > -GUARD && c[1] < GUARD) {
                return None;
            }
        }
    }
    if !(uv.dudx.abs() < MAX_GRAD
        && uv.dudy.abs() < MAX_GRAD
        && uv.dvdx.abs() < MAX_GRAD
        && uv.dvdy.abs() < MAX_GRAD)
    {
        return None;
    }
    // Corners by height (16.16 integers compared), ties kept in order. Plain locals: slice swaps
    // become memmove on the 68k.
    let c = |k: usize| (t[k][0], t[k][1], fx(t[k][1]));
    let ((mut x0, mut y0, mut v0), (mut x1, mut y1, mut v1), (mut x2, mut y2, mut v2)) =
        (c(0), c(1), c(2));
    if v1 < v0 {
        (x0, y0, v0, x1, y1, v1) = (x1, y1, v1, x0, y0, v0);
    }
    if v2 < v1 {
        (x1, y1, v1, x2, y2, v2) = (x2, y2, v2, x1, y1, v1);
    }
    if v1 < v0 {
        (x0, y0, v0, x1, y1, v1) = (x1, y1, v1, x0, y0, v0);
    }
    let (w, h) = (frame.width as i32, frame.height as i32);
    // ceil(y - 0.5): the first row whose centre is at or below y.
    let row = |y16: i32| (y16 + 0x7fff) >> 16;
    let y_start = row(v0).max(0);
    let y_end = row(v2).min(h);
    if y_start >= y_end || v2 <= v0 {
        return Some(0);
    }
    // Is the long edge (0->2) left of corner 1? The sign of a cross product, without a compare.
    let long_left = neg((x2 - x0) * (y1 - y0) - (x1 - x0) * (y2 - y0)) != 0;
    let mut long = Edge::new(x0, y0, x2, y2, v2 - v0, y_start);
    let mid = row(v1).clamp(y_start, y_end);

    // Texture position at (xa, row): stepped a row at a time, then moved along the row by
    // multiplying. Wrapping arithmetic is exact as long as the final position fits, which it
    // does near the triangle.
    let xa = x0 as i32;
    let mut u_row = fx(uv.u0 + uv.dudx * xa as f32 + uv.dudy * y_start as f32);
    let mut v_row = fx(uv.v0 + uv.dvdx * xa as f32 + uv.dvdy * y_start as f32);
    // Steps rounded to nearest: they accumulate over a span or a triangle.
    let step = |g: f32| {
        fx(g + if g < 0.0 {
            -0.5 / 65536.0
        } else {
            0.5 / 65536.0
        })
    };
    let (dudx, dudy, dvdx, dvdy) = (step(uv.dudx), step(uv.dudy), step(uv.dvdx), step(uv.dvdy));
    let (lo, hu, hv) = (-(1 << 16), (f.tex_w + 1) << 16, (f.tex_h + 1) << 16);
    let in_pad = |a: i32, b: i32, hi: i32| a >= lo && a < hi && b >= lo && b < hi;
    let stride = f.pad_stride;
    // SAFETY: the origin is inside `padded` (PAD rows and columns in).
    let tex = unsafe { f.padded.as_ptr().offset((PAD * stride + PAD) as isize) };
    let width = frame.width as usize;

    let skip_pixels = SKIP_STAGE.load(core::sync::atomic::Ordering::Relaxed) >= 1;
    if let Some((m, t)) = &mag {
        m.triangle(t, dudx, dvdx);
    }
    let mut n = 0u64;
    let mut py = y_start;
    for half in 0..2 {
        let (end, mut short) = if half == 0 {
            if mid == y_start {
                continue;
            }
            (mid, Edge::new(x0, y0, x1, y1, v1 - v0, y_start))
        } else {
            if mid == y_end {
                break;
            }
            (y_end, Edge::new(x1, y1, x2, y2, v2 - v1, mid))
        };
        if let Some((m, t)) = &mag
            && !skip_pixels
            && py < end
        {
            let (l, r) = if long_left {
                (&mut long, &mut short)
            } else {
                (&mut short, &mut long)
            };
            let base = frame.pixels_mut().as_mut_ptr();
            // u at pixel xs of a row is u_row + dudx (xs - xa) - u_origin: fold the constant part
            // into the row value (wrapping, so every u is exactly as before).
            let fold_u = dudx.wrapping_mul(xa).wrapping_add(t.u_origin);
            let fold_v = dvdx.wrapping_mul(xa).wrapping_add(t.v_origin);
            let mut st = MagRows {
                dxl: l.dx,
                dxr: r.dx,
                dudy,
                dvdy,
                row_bytes: (width * 2) as i32,
                // SAFETY (both): rows py..end are inside the frame.
                row_end: unsafe { base.add(end as usize * width) },
                w,
                xl: l.x,
                xr: r.x,
                ur: u_row.wrapping_sub(fold_u),
                vr: v_row.wrapping_sub(fold_v),
                dudx,
                dvdx,
                row: unsafe { base.add(py as usize * width) },
            };
            // SAFETY: the rows are inside the frame and each span is clamped to 0..w.
            n += u64::from(unsafe { mag_rows(m, t, &mut st) });
            (l.x, r.x) = (st.xl, st.xr);
            u_row = st.ur.wrapping_add(fold_u);
            v_row = st.vr.wrapping_add(fold_v);
            py = end;
        }
        while py < end {
            let (xl, xr) = if long_left {
                (long.x, short.x)
            } else {
                (short.x, long.x)
            };
            let xs = ((xl + 0x7fff) >> 16).max(0);
            let xe = ((xr + 0x7fff) >> 16).min(w);
            if xs < xe {
                n += (xe - xs) as u64;
                #[cfg(not(target_arch = "m68k"))]
                SPANS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                if let Some((m, t)) = &mag {
                    if !skip_pixels {
                        let u = u_row.wrapping_add(dudx.wrapping_mul(xs - xa)) - t.u_origin;
                        let v = v_row.wrapping_add(dvdx.wrapping_mul(xs - xa)) - t.v_origin;
                        let r = py as usize * width + xs as usize;
                        let dest = frame.pixels_mut()[r..r + (xe - xs) as usize].as_mut_ptr();
                        // SAFETY: dest holds xe - xs pixels (1..=width).
                        unsafe { m.span(dest, xe - xs, u, v, t, dudx, dvdx) };
                    }
                } else {
                    // terrain.wgsl samples at the 2-pixel span's left edge: (x & !1, y).
                    let sx = xs & !1;
                    let u = u_row.wrapping_add(dudx.wrapping_mul(sx - xa));
                    let v = v_row.wrapping_add(dvdx.wrapping_mul(sx - xa));
                    let (du, dv) = (dudx.wrapping_mul(2), dvdx.wrapping_mul(2));
                    let pairs = (xe - sx + 1) >> 1;
                    let ul = u.wrapping_add(du.wrapping_mul(pairs - 1));
                    let vl = v.wrapping_add(dv.wrapping_mul(pairs - 1));
                    let r = py as usize * width;
                    let out = &mut frame.pixels_mut()[r + sx as usize..r + xe as usize];
                    if skip_pixels {
                    } else if in_pad(u, ul, hu) && in_pad(v, vl, hv) {
                        // SAFETY: u and v start and end inside the padding and move linearly, so
                        // every texel read (and its neighbour, one texel away) is inside `padded`.
                        unsafe {
                            span_padded(out, sx < xs, tex, stride, &f.pad_neighbour, u, v, du, dv)
                        };
                    } else {
                        span_clamped(f, out, sx < xs, u, v, du, dv);
                    }
                    if !skip_pixels {
                        let d = frame.pixels_mut()[r + xs as usize..].as_mut_ptr();
                        // SAFETY: xs..xe of row py is inside the frame.
                        unsafe { crate::fog::cpu_span(d, (xe - xs) as usize) };
                    }
                }
            }
            long.x = long.x.wrapping_add(long.dx);
            short.x = short.x.wrapping_add(short.dx);
            u_row = u_row.wrapping_add(dudy);
            v_row = v_row.wrapping_add(dvdy);
            py += 1;
        }
    }
    Some(n)
}

/// A guarded triangle for `tri_setup`: x, y, u, v (u, v 0..1) for each corner, in the mesh's
/// order. Shared with `c/tri_setup.c`.
#[repr(C)]
pub struct TriIn {
    pub c: [[f32; 4]; 3],
}

/// The frame and texture for `tri_setup`. Shared with `c/tri_setup.c`.
#[repr(C)]
pub struct TriCtx {
    pub tex_w: f32,
    pub tex_h: f32,
    pub w: i32,
    pub h: i32,
    pub base: *mut u16,
    pub u_origin: i32,
    pub v_origin: i32,
}

/// What `tri_setup` produced: status -2 (degenerate: skip), -1 (texture gradient too steep: the
/// float `fill` draws it) or the number of halves in `h`, with the texture steps for Maggie.
#[repr(C)]
pub struct TriOut {
    pub status: i32,
    pub dudx: i32,
    pub dvdx: i32,
    pub h: [MagRows; 2],
}

impl Default for TriOut {
    fn default() -> Self {
        let rows = MagRows {
            dxl: 0,
            dxr: 0,
            dudy: 0,
            dvdy: 0,
            row_bytes: 0,
            row_end: core::ptr::null_mut(),
            w: 0,
            xl: 0,
            xr: 0,
            ur: 0,
            vr: 0,
            dudx: 0,
            dvdx: 0,
            row: core::ptr::null_mut(),
        };
        Self {
            status: 0,
            dudx: 0,
            dvdx: 0,
            h: [rows, rows],
        }
    }
}

/// The Maggie path's set-up of a guarded triangle (corners inside the guard band, any winding):
/// `UvGrad::new` and `fill_fixed` up to its row loops, giving the row state of each half. The
/// reference for the C kernel; the 68k uses the kernel.
pub fn tri_setup_ref(t: &TriIn, k: &TriCtx, o: &mut TriOut) {
    let corner = |i: usize| [t.c[i][0], t.c[i][1], 0.0, t.c[i][2], t.c[i][3]];
    let (a, b, c) = (corner(0), corner(1), corner(2));
    let Some(uv) = UvGrad::with_size(k.tex_w, k.tex_h, &a, &b, &c) else {
        o.status = -2;
        return;
    };
    if !(uv.dudx.abs() < MAX_GRAD
        && uv.dudy.abs() < MAX_GRAD
        && uv.dvdx.abs() < MAX_GRAD
        && uv.dvdy.abs() < MAX_GRAD)
    {
        o.status = -1;
        return;
    }
    let cr = |i: usize| (t.c[i][0], t.c[i][1], fx(t.c[i][1]));
    let ((mut x0, mut y0, mut v0), (mut x1, mut y1, mut v1), (mut x2, mut y2, mut v2)) =
        (cr(0), cr(1), cr(2));
    if v1 < v0 {
        (x0, y0, v0, x1, y1, v1) = (x1, y1, v1, x0, y0, v0);
    }
    if v2 < v1 {
        (x1, y1, v1, x2, y2, v2) = (x2, y2, v2, x1, y1, v1);
    }
    if v1 < v0 {
        (x0, y0, v0, x1, y1, v1) = (x1, y1, v1, x0, y0, v0);
    }
    let row = |y16: i32| (y16 + 0x7fff) >> 16;
    let y_start = row(v0).max(0);
    let y_end = row(v2).min(k.h);
    o.status = 0;
    if y_start >= y_end || v2 <= v0 {
        return;
    }
    let long_left = neg((x2 - x0) * (y1 - y0) - (x1 - x0) * (y2 - y0)) != 0;
    let long = Edge::new(x0, y0, x2, y2, v2 - v0, y_start);
    let mid = row(v1).clamp(y_start, y_end);
    let xa = x0 as i32;
    let u_row = fx(uv.u0 + uv.dudx * xa as f32 + uv.dudy * y_start as f32);
    let v_row = fx(uv.v0 + uv.dvdx * xa as f32 + uv.dvdy * y_start as f32);
    let step = |g: f32| {
        fx(g + if g < 0.0 {
            -0.5 / 65536.0
        } else {
            0.5 / 65536.0
        })
    };
    let (dudx, dudy, dvdx, dvdy) = (step(uv.dudx), step(uv.dudy), step(uv.dvdx), step(uv.dvdy));
    o.dudx = dudx;
    o.dvdx = dvdx;
    let fold_u = dudx.wrapping_mul(xa).wrapping_add(k.u_origin);
    let fold_v = dvdx.wrapping_mul(xa).wrapping_add(k.v_origin);
    let mut n = 0;
    for half in 0..2 {
        let (from, end, sh) = if half == 0 {
            if mid == y_start {
                continue;
            }
            (y_start, mid, Edge::new(x0, y0, x1, y1, v1 - v0, y_start))
        } else {
            if mid == y_end {
                break;
            }
            (mid, y_end, Edge::new(x1, y1, x2, y2, v2 - v1, mid))
        };
        let rows = from - y_start;
        let lg = Edge {
            x: long.x.wrapping_add(long.dx.wrapping_mul(rows)),
            dx: long.dx,
        };
        let (l, r) = if long_left { (&lg, &sh) } else { (&sh, &lg) };
        o.h[n] = MagRows {
            dxl: l.dx,
            dxr: r.dx,
            dudy,
            dvdy,
            row_bytes: k.w * 2,
            row_end: k.base.wrapping_add((end * k.w) as usize),
            w: k.w,
            xl: l.x,
            xr: r.x,
            ur: u_row
                .wrapping_add(dudy.wrapping_mul(rows))
                .wrapping_sub(fold_u),
            vr: v_row
                .wrapping_add(dvdy.wrapping_mul(rows))
                .wrapping_sub(fold_v),
            dudx,
            dvdx,
            row: k.base.wrapping_add((from * k.w) as usize),
        };
        n += 1;
    }
    o.status = n as i32;
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_tri_setup(t: *const TriIn, k: *const TriCtx, o: *mut TriOut);
}

/// The set-up used for drawing: `m2soft_tri_setup` (68080 assembly) on the 68k, the Rust
/// reference elsewhere.
#[cfg(target_arch = "m68k")]
pub fn tri_setup_kernel(t: &TriIn, k: &TriCtx, o: &mut TriOut) {
    // SAFETY: plain data in and out; the kernel only writes `o`.
    unsafe { m2soft_tri_setup(t, k, o) }
}

#[cfg(not(target_arch = "m68k"))]
pub use tri_setup_ref as tri_setup_kernel;

/// The state of `m2soft_draw_run`: keep the layout (offsets in the assembly, checked below).
#[cfg(target_arch = "m68k")]
#[repr(C)]
struct DrawRun {
    todo: *const u32,
    n: u32,
    /// In: the first triangle of `todo` to draw. Out: where it stopped (`n`, or a triangle for
    /// the Rust path).
    i: u32,
    tris: *const [u32; 3],
    vtx: *const Vtx,
    uv: *const [f32; 2],
    mag_tris: *const crate::maggie::MagTri,
    tile_base: *const u8,
    drawn: u32,
    pixels: u32,
    ctx: TriCtx,
    tin: TriIn,
    out: TriOut,
}

#[cfg(target_arch = "m68k")]
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(DrawRun, drawn) == 32 && offset_of!(DrawRun, ctx) == 40);
    assert!(offset_of!(DrawRun, tin) == 68 && offset_of!(DrawRun, out) == 116);
    assert!(offset_of!(Vtx, screen) == 16 && offset_of!(Vtx, code) == 24);
    assert!(core::mem::size_of::<Vtx>() == 32 && core::mem::size_of::<MagRows>() == 56);
    assert!(core::mem::size_of::<crate::maggie::MagTri>() == 12);
};

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_draw_run(r: *mut DrawRun);
}

// Draws the sorted triangles todo[i..] on the Maggie path until one needs the Rust: for each,
// stop if a corner is outside the guard band or behind the near plane (OUT_SLOW); skip it if it
// faces away (area not negative); m2soft_tri_setup; skip if degenerate, stop if the texture is
// too steep; else count it, set Maggie's texture and steps, and run m2soft_mag_rows for each half.
// a5 the DrawRun, a6 todo, d6 n, d7 i; a2-a4 the corners' Vtx, d1-d3 their indices, d5 the
// triangle index.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_draw_run",
    "m2soft_draw_run:",
    "    fmovem.x %fp2-%fp3,-(%sp)",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l 72(%sp),%a5",
    "    move.l (%a5),%a6",
    "    move.l 4(%a5),%d6",
    "    move.l 8(%a5),%d7",
    "1:  cmp.l %d6,%d7",
    "    bcc.w 80f",
    "    move.l (%a6,%d7.l*4),%d5",
    "    move.l %d5,%d1",
    "    add.l %d1,%d1",
    "    add.l %d5,%d1",
    "    lsl.l #2,%d1",
    "    move.l 12(%a5),%a0",
    "    movem.l (%a0,%d1.l),%d1-%d3",
    "    move.l 16(%a5),%a1",
    "    move.l %d1,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a2",
    "    move.l %d2,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a3",
    "    move.l %d3,%d0",
    "    lsl.l #5,%d0",
    "    lea (%a1,%d0.l),%a4",
    "    move.l 24(%a2),%d0",
    "    or.l 24(%a3),%d0",
    "    or.l 24(%a4),%d0",
    "    and.l #{out_slow},%d0",
    "    bne.w 81f",
    // area = (qx - px)(ry - py) - (rx - px)(qy - py); front faces negative
    "    fmove.s 16(%a2),%fp0",
    "    fmove.s 20(%a2),%fp1",
    "    fmove.s 16(%a3),%fp2",
    "    fmove.s 20(%a4),%fp3",
    "    fsub.x %fp0,%fp2",
    "    fsub.x %fp1,%fp3",
    "    fneg.x %fp1",
    "    fadd.s 20(%a3),%fp1",
    "    fneg.x %fp0",
    "    fadd.s 16(%a4),%fp0",
    "    fmul.x %fp3,%fp2",
    "    fmul.x %fp1,%fp0",
    "    fsub.x %fp0,%fp2",
    "    fmove.s %fp2,%d0",
    "    tst.l %d0",
    "    bpl.w 70f",
    // the set-up's input: x, y, u, v of each corner; the triangle's texture origin
    "    lea 68(%a5),%a0",
    "    move.l 20(%a5),%a1",
    "    move.l 16(%a2),(%a0)+",
    "    move.l 20(%a2),(%a0)+",
    "    move.l (%a1,%d1.l*8),(%a0)+",
    "    move.l 4(%a1,%d1.l*8),(%a0)+",
    "    move.l 16(%a3),(%a0)+",
    "    move.l 20(%a3),(%a0)+",
    "    move.l (%a1,%d2.l*8),(%a0)+",
    "    move.l 4(%a1,%d2.l*8),(%a0)+",
    "    move.l 16(%a4),(%a0)+",
    "    move.l 20(%a4),(%a0)+",
    "    move.l (%a1,%d3.l*8),(%a0)+",
    "    move.l 4(%a1,%d3.l*8),(%a0)",
    "    move.l %d5,%d1",
    "    add.l %d1,%d1",
    "    add.l %d5,%d1",
    "    lsl.l #2,%d1",
    "    move.l 24(%a5),%a0",
    "    add.l %d1,%a0",
    "    move.l (%a0)+,%d4",
    "    move.l (%a0)+,60(%a5)",
    "    move.l (%a0),64(%a5)",
    "    pea 116(%a5)",
    "    pea 40(%a5)",
    "    pea 68(%a5)",
    "    jsr m2soft_tri_setup",
    "    lea 12(%sp),%sp",
    "    move.l 116(%a5),%d3",
    "    bmi.w 75f",
    "    bsr.w m2soft_pend_flush",
    "    addq.l #1,32(%a5)",
    "    muls.l #{tile_bytes},%d4",
    "    add.l 28(%a5),%d4",
    "    lea 0xdff250,%a0",
    "    move.l %d4,(%a0)",
    "    move.l 120(%a5),40(%a0)",
    "    move.l 124(%a5),44(%a0)",
    "    lea 128(%a5),%a2",
    "2:  tst.l %d3",
    "    beq.w 70f",
    "    cmp.l #1,%d3",
    "    bne.s 3f",
    "    move.l %a2,%a0",
    "    lea m2soft_pend+8,%a1",
    "    moveq #13,%d0",
    "4:  move.l (%a0)+,(%a1)+",
    "    dbra %d0,4b",
    "    move.l #1,m2soft_pend",
    // With fog: the half's first map row (at 64) and the rows left in it after the first (68).
    "    tst.l m2soft_fog+36",
    "    beq.w 70f",
    "    move.l m2soft_pend+60,%d0",
    "    sub.l m2soft_fog+28,%d0",
    "    move.l m2soft_fog+32,%d1",
    "    add.l %d1,%d1",
    "    divs.l %d1,%d0",
    "    moveq #3,%d1",
    "    and.l %d0,%d1",
    "    neg.l %d1",
    "    addq.l #3,%d1",
    "    move.l %d1,m2soft_pend+68",
    "    asr.l #2,%d0",
    "    muls.l m2soft_fog+40,%d0",
    "    add.l m2soft_fog+36,%d0",
    "    move.l %d0,m2soft_pend+64",
    "    bra.w 70f",
    "3:  move.l %a2,-(%sp)",
    "    jsr m2soft_mag_rows",
    "    addq.l #4,%sp",
    "    add.l %d0,36(%a5)",
    "    lea 56(%a2),%a2",
    "    subq.l #1,%d3",
    "    bra.w 2b",
    "70: addq.l #1,%d7",
    "    bra.w 1b",
    "75: addq.l #2,%d3",
    "    beq.w 70b",
    "    moveq #2,%d0",
    "    bra.w 90f",
    "80: moveq #0,%d0",
    "    bra.w 90f",
    "81: moveq #1,%d0",
    "90: move.l %d0,-(%sp)",
    "    bsr.w m2soft_pend_flush",
    "    move.l m2soft_pend+4,%d0",
    "    add.l %d0,36(%a5)",
    "    clr.l m2soft_pend+4",
    "    move.l (%sp)+,%d0",
    "    move.l %d7,8(%a5)",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    fmovem.x (%sp)+,%fp2-%fp3",
    "    rts",
    out_slow = const OUT_SLOW,
    tile_bytes = const crate::maggie::TILE_BYTES,
);

// The triangle set-up of `tri_setup_ref` for the 68080. Differences from the Rust (all within
// the self-test's tolerances): one edge formula, s = dx / dy and x = xa + s (rc - ya), for both of
// the Rust's cases; the row-start texture position as au + gu (xa - ax) + gv (ys - ay) (no
// cancellation); steps rounded as trunc(g 65536 +- 0.5); extended precision between the values
// the Rust also keeps as f32 (stored here as single). Float tests are on the bits.
// Arguments on the stack: t, k, o. a0 t, a1 k, a2 o, a6 the scratch area (offsets below);
// d1-d3 the corners' 16.16 heights, sorted with a3-a5 pointing at the corners; d4 first row,
// d5 end row, d6 middle row, d7 sign bit set when the long edge is on the left.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_tri_setup",
    "m2soft_tri_setup:",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    lea -104(%sp),%sp",
    "    move.l %sp,%a6",
    "    move.l 224(%sp),%a0",
    "    move.l 228(%sp),%a1",
    "    move.l 232(%sp),%a2",
    // corner heights in 16.16, truncated
    "    fmove.s 4(%a0),%fp0",
    "    fmove.s 20(%a0),%fp1",
    "    fmove.s 36(%a0),%fp2",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp2,%fp2",
    "    fmove.l %fp0,%d1",
    "    fmove.l %fp1,%d2",
    "    fmove.l %fp2,%d3",
    "    bsr.w m2soft_pend_row",
    // the plane's edges (fp2-fp5: e1x e1y e2x e2y) and the texture differences (scratch 16-28)
    "    fmove.s (%a0),%fp0",
    "    fmove.s 4(%a0),%fp1",
    "    fmove.s 16(%a0),%fp2",
    "    fmove.s 20(%a0),%fp3",
    "    fmove.s 32(%a0),%fp4",
    "    fmove.s 36(%a0),%fp5",
    "    fmove.s 8(%a0),%fp6",
    "    fmove.s 24(%a0),%fp7",
    "    fsub.x %fp0,%fp2",
    "    fsub.x %fp1,%fp3",
    "    fsub.x %fp0,%fp4",
    "    fsub.x %fp1,%fp5",
    "    fsub.x %fp6,%fp7",
    "    fmove.s 40(%a0),%fp0",
    "    fmove.s 12(%a0),%fp1",
    "    fsub.x %fp6,%fp0",
    "    fmove.s 28(%a0),%fp6",
    "    fsub.x %fp1,%fp6",
    "    fneg.x %fp1",
    "    fadd.s 44(%a0),%fp1",
    "    fmul.s (%a1),%fp7",
    "    fmul.s (%a1),%fp0",
    "    fmul.s 4(%a1),%fp6",
    "    fmul.s 4(%a1),%fp1",
    "    fmove.s %fp7,16(%a6)",
    "    fmove.s %fp0,20(%a6)",
    "    fmove.s %fp6,24(%a6)",
    "    fmove.s %fp1,28(%a6)",
    // det = e1x e2y - e2x e1y; tiny: degenerate
    "    fmove.x %fp2,%fp0",
    "    fmul.x %fp5,%fp0",
    "    fmove.x %fp4,%fp1",
    "    fmul.x %fp3,%fp1",
    "    fsub.x %fp1,%fp0",
    "    fmove.s %fp0,%d0",
    "    and.l #0x7fffffff,%d0",
    "    cmp.l #0x2b8cbccc,%d0",
    "    bcs.w 90f",
    "    fmove.l #1,%fp1",
    "    fdiv.x %fp0,%fp1",
    "    bsr.w m2soft_pend_row",
    // while it divides: sort the corners by height (ties kept), rows
    "    move.l %a0,%a3",
    "    lea 16(%a0),%a4",
    "    lea 32(%a0),%a5",
    "    cmp.l %d1,%d2",
    "    bge.s 1f",
    "    exg %d1,%d2",
    "    exg %a3,%a4",
    "1:  cmp.l %d2,%d3",
    "    bge.s 2f",
    "    exg %d2,%d3",
    "    exg %a4,%a5",
    "2:  cmp.l %d1,%d2",
    "    bge.s 3f",
    "    exg %d1,%d2",
    "    exg %a3,%a4",
    "3:  move.l %d1,%d4",
    "    add.l #0x7fff,%d4",
    "    swap %d4",
    "    ext.l %d4",
    "    bpl.s 4f",
    "    moveq #0,%d4",
    "4:  move.l %d3,%d5",
    "    add.l #0x7fff,%d5",
    "    swap %d5",
    "    ext.l %d5",
    "    cmp.l 12(%a1),%d5",
    "    ble.s 5f",
    "    move.l 12(%a1),%d5",
    "5:  move.l %d2,%d6",
    "    add.l #0x7fff,%d6",
    "    swap %d6",
    "    ext.l %d6",
    "    cmp.l %d4,%d6",
    "    bge.s 6f",
    "    move.l %d4,%d6",
    "6:  cmp.l %d5,%d6",
    "    ble.s 7f",
    "    move.l %d5,%d6",
    // gradients: A..D = (e2y, e1y, e1x, e2x) / det; gu = (du1 A - du2 B, du2 C - du1 D)
    "7:  fmul.x %fp1,%fp2",
    "    fmul.x %fp1,%fp3",
    "    fmul.x %fp1,%fp4",
    "    fmul.x %fp1,%fp5",
    "    fmove.s 16(%a6),%fp0",
    "    fmul.x %fp5,%fp0",
    "    fmove.s 20(%a6),%fp1",
    "    fmul.x %fp3,%fp1",
    "    fmove.s 20(%a6),%fp6",
    "    fmul.x %fp2,%fp6",
    "    fmove.s 16(%a6),%fp7",
    "    fmul.x %fp4,%fp7",
    "    fsub.x %fp1,%fp0",
    "    fsub.x %fp7,%fp6",
    "    fmove.s 24(%a6),%fp1",
    "    fmul.x %fp5,%fp1",
    "    fmove.s 28(%a6),%fp7",
    "    fmul.x %fp3,%fp7",
    "    fmove.s %fp0,(%a6)",
    "    fmove.s %fp6,4(%a6)",
    "    fmove.s 28(%a6),%fp0",
    "    fmul.x %fp2,%fp0",
    "    fmove.s 24(%a6),%fp6",
    "    fmul.x %fp4,%fp6",
    "    fsub.x %fp7,%fp1",
    "    fsub.x %fp6,%fp0",
    "    fmove.s %fp1,8(%a6)",
    "    fmove.s %fp0,12(%a6)",
    "    bsr.w m2soft_pend_row",
    // any gradient of 1024 texels a pixel or more (or NaN): the float fill draws it
    "    move.l #0x7fffffff,%d0",
    "    and.l (%a6),%d0",
    "    cmp.l #0x44800000,%d0",
    "    bcc.w 91f",
    "    move.l #0x7fffffff,%d0",
    "    and.l 4(%a6),%d0",
    "    cmp.l #0x44800000,%d0",
    "    bcc.w 91f",
    "    move.l #0x7fffffff,%d0",
    "    and.l 8(%a6),%d0",
    "    cmp.l #0x44800000,%d0",
    "    bcc.w 91f",
    "    move.l #0x7fffffff,%d0",
    "    and.l 12(%a6),%d0",
    "    cmp.l #0x44800000,%d0",
    "    bcc.w 91f",
    // no rows: nothing to draw
    "    cmp.l %d5,%d4",
    "    bge.w 92f",
    "    cmp.l %d1,%d3",
    "    ble.w 92f",
    "    bsr.w m2soft_pend_row",
    // edges from the sorted corners: fp0 x0, fp1 y0; X12, d12 kept in scratch 32, 36
    "    fmove.s (%a3),%fp0",
    "    fmove.s 4(%a3),%fp1",
    "    fmove.s (%a4),%fp2",
    "    fmove.s 4(%a4),%fp3",
    "    fmove.s (%a5),%fp4",
    "    fmove.s 4(%a5),%fp5",
    "    fmove.x %fp5,%fp6",
    "    fsub.x %fp1,%fp6",
    "    fmove.x %fp4,%fp7",
    "    fsub.x %fp0,%fp7",
    "    fsub.x %fp3,%fp5",
    "    fsub.x %fp2,%fp4",
    "    fsub.x %fp1,%fp3",
    "    fsub.x %fp0,%fp2",
    "    fmove.s %fp4,32(%a6)",
    "    fmove.s %fp5,36(%a6)",
    // fp6 d02, fp7 X02, fp3 d01, fp2 X01; long left when X02 d01 - X01 d02 < 0
    "    fmove.x %fp7,%fp4",
    "    fmul.x %fp3,%fp4",
    "    fmove.x %fp2,%fp5",
    "    fmul.x %fp6,%fp5",
    "    fdiv.x %fp6,%fp7",
    "    fsub.x %fp5,%fp4",
    "    fdiv.x %fp3,%fp2",
    "    fmove.s %fp4,%d7",
    "    bsr.w m2soft_pend_row",
    // fp7 s02, fp2 s01; rows start at y_start + 0.5
    "    fmove.l %d4,%fp3",
    "    fadd.s #0x3f000000,%fp3",
    "    fsub.x %fp1,%fp3",
    "    fmove.x %fp7,%fp4",
    "    fmul.x %fp3,%fp4",
    "    fmul.x %fp2,%fp3",
    "    fmove.s 32(%a6),%fp6",
    "    fdiv.s 36(%a6),%fp6",
    "    fadd.x %fp0,%fp4",
    "    fadd.x %fp0,%fp3",
    "    fmul.s #0x47800000,%fp4",
    "    fmul.s #0x47800000,%fp3",
    "    fmul.s #0x47800000,%fp7",
    "    fmul.s #0x47800000,%fp2",
    "    fintrz.x %fp4,%fp4",
    "    fintrz.x %fp3,%fp3",
    "    fintrz.x %fp7,%fp7",
    "    fintrz.x %fp2,%fp2",
    "    fmove.l %fp4,40(%a6)",
    "    fmove.l %fp3,48(%a6)",
    "    fmove.l %fp7,44(%a6)",
    "    fmove.l %fp2,52(%a6)",
    "    bsr.w m2soft_pend_row",
    // short edge 1->2 from the middle row: fp6 s12
    "    fmove.l %d6,%fp5",
    "    fadd.s #0x3f000000,%fp5",
    "    fsub.s 4(%a4),%fp5",
    "    fmul.x %fp6,%fp5",
    "    fadd.s (%a4),%fp5",
    "    fmul.s #0x47800000,%fp6",
    "    fmul.s #0x47800000,%fp5",
    "    fintrz.x %fp6,%fp6",
    "    fintrz.x %fp5,%fp5",
    "    fmove.l %fp6,60(%a6)",
    "    fmove.l %fp5,56(%a6)",
    "    bsr.w m2soft_pend_row",
    // edges under half a row high take no step
    "    move.l %d3,%d0",
    "    sub.l %d1,%d0",
    "    cmp.l #0x8000,%d0",
    "    bge.s 1f",
    "    clr.l 44(%a6)",
    "1:  move.l %d2,%d0",
    "    sub.l %d1,%d0",
    "    cmp.l #0x8000,%d0",
    "    bge.s 2f",
    "    clr.l 52(%a6)",
    "2:  move.l %d3,%d0",
    "    sub.l %d2,%d0",
    "    cmp.l #0x8000,%d0",
    "    bge.s 3f",
    "    clr.l 60(%a6)",
    "    bsr.w m2soft_pend_row",
    // texture steps: trunc(g 65536 +- 0.5); row start: au + gux (xa - ax) + guy (ys - ay)
    "3:  move.l (%a6),%d0",
    "    and.l #0x80000000,%d0",
    "    or.l #0x3f000000,%d0",
    "    move.l 4(%a6),%d1",
    "    and.l #0x80000000,%d1",
    "    or.l #0x3f000000,%d1",
    "    move.l 8(%a6),%d2",
    "    and.l #0x80000000,%d2",
    "    or.l #0x3f000000,%d2",
    "    move.l 12(%a6),%d3",
    "    and.l #0x80000000,%d3",
    "    or.l #0x3f000000,%d3",
    "    fmove.s (%a6),%fp0",
    "    fmove.s 4(%a6),%fp1",
    "    fmove.s 8(%a6),%fp2",
    "    fmove.s 12(%a6),%fp3",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fmul.s #0x47800000,%fp3",
    "    fmove.s (%a3),%fp4",
    "    fintrz.x %fp4,%fp4",
    "    fmove.l %d4,%fp5",
    "    fadd.s %d0,%fp0",
    "    fadd.s %d1,%fp1",
    "    fadd.s %d2,%fp2",
    "    fadd.s %d3,%fp3",
    "    fmove.l %fp4,88(%a6)",
    "    fsub.s (%a0),%fp4",
    "    fsub.s 4(%a0),%fp5",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp1,%fp1",
    "    fintrz.x %fp2,%fp2",
    "    fintrz.x %fp3,%fp3",
    "    fmove.l %fp0,64(%a6)",
    "    fmove.l %fp1,68(%a6)",
    "    fmove.l %fp2,72(%a6)",
    "    fmove.l %fp3,76(%a6)",
    "    bsr.w m2soft_pend_row",
    "    fmove.s (%a6),%fp0",
    "    fmul.x %fp4,%fp0",
    "    fmove.s 4(%a6),%fp1",
    "    fmul.x %fp5,%fp1",
    "    fmove.s 8(%a6),%fp2",
    "    fmul.x %fp4,%fp2",
    "    fmove.s 12(%a6),%fp3",
    "    fmul.x %fp5,%fp3",
    "    fmove.s 8(%a0),%fp6",
    "    fmul.s (%a1),%fp6",
    "    fmove.s 12(%a0),%fp7",
    "    fmul.s 4(%a1),%fp7",
    "    fadd.x %fp1,%fp0",
    "    fadd.x %fp3,%fp2",
    "    fadd.x %fp6,%fp0",
    "    fadd.x %fp7,%fp2",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp2",
    "    fintrz.x %fp0,%fp0",
    "    fintrz.x %fp2,%fp2",
    "    fmove.l %fp0,80(%a6)",
    "    fmove.l %fp2,84(%a6)",
    "    bsr.w m2soft_pend_row",
    // folds: dudx xa + u_origin, dvdx xa + v_origin; header
    "    move.l 64(%a6),%d0",
    "    move.l %d0,4(%a2)",
    "    muls.l 88(%a6),%d0",
    "    add.l 20(%a1),%d0",
    "    move.l %d0,92(%a6)",
    "    move.l 72(%a6),%d0",
    "    move.l %d0,8(%a2)",
    "    muls.l 88(%a6),%d0",
    "    add.l 24(%a1),%d0",
    "    move.l %d0,96(%a6)",
    // the halves
    "    lea 12(%a2),%a3",
    "    sub.l %a4,%a4",
    "    cmp.l %d4,%d6",
    "    beq.s 1f",
    "    move.l %d4,%d0",
    "    move.l %d6,%d1",
    "    move.l 48(%a6),%d2",
    "    move.l 52(%a6),%d3",
    "    bsr.w 50f",
    "    lea 56(%a3),%a3",
    "    addq.l #1,%a4",
    "1:  cmp.l %d5,%d6",
    "    beq.s 2f",
    "    move.l %d6,%d0",
    "    move.l %d5,%d1",
    "    move.l 56(%a6),%d2",
    "    move.l 60(%a6),%d3",
    "    bsr.w 50f",
    "    addq.l #1,%a4",
    "2:  move.l %a4,(%a2)",
    "    bra.w 99f",
    "90: moveq #-2,%d0",
    "    move.l %d0,(%a2)",
    "    bra.w 99f",
    "91: moveq #-1,%d0",
    "    move.l %d0,(%a2)",
    "    bra.w 99f",
    "92: clr.l (%a2)",
    "99: lea 104(%sp),%sp",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    rts",
    // one half's MagRows at a3: d0 first row, d1 end row, d2 short edge x, d3 its step
    "50: movem.l %d5-%d6,-(%sp)",
    "    move.l 8(%a1),%d5",
    "    move.l %d5,24(%a3)",
    "    add.l %d5,%d5",
    "    move.l %d5,16(%a3)",
    "    muls.l %d5,%d1",
    "    add.l 16(%a1),%d1",
    "    move.l %d1,20(%a3)",
    "    move.l %d0,%d6",
    "    muls.l %d5,%d6",
    "    add.l 16(%a1),%d6",
    "    move.l %d6,52(%a3)",
    "    sub.l %d4,%d0",
    "    move.l 68(%a6),%d6",
    "    move.l %d6,8(%a3)",
    "    muls.l %d0,%d6",
    "    add.l 80(%a6),%d6",
    "    sub.l 92(%a6),%d6",
    "    move.l %d6,36(%a3)",
    "    move.l 76(%a6),%d6",
    "    move.l %d6,12(%a3)",
    "    muls.l %d0,%d6",
    "    add.l 84(%a6),%d6",
    "    sub.l 96(%a6),%d6",
    "    move.l %d6,40(%a3)",
    "    move.l 64(%a6),44(%a3)",
    "    move.l 72(%a6),48(%a3)",
    "    move.l 44(%a6),%d5",
    "    muls.l %d5,%d0",
    "    add.l 40(%a6),%d0",
    "    tst.l %d7",
    "    bmi.s 51f",
    "    move.l %d3,(%a3)",
    "    move.l %d2,28(%a3)",
    "    move.l %d5,4(%a3)",
    "    move.l %d0,32(%a3)",
    "    movem.l (%sp)+,%d5-%d6",
    "    rts",
    "51: move.l %d5,(%a3)",
    "    move.l %d0,28(%a3)",
    "    move.l %d3,4(%a3)",
    "    move.l %d2,32(%a3)",
    "    movem.l (%sp)+,%d5-%d6",
    "    rts",
);

/// Compare `tri_setup_kernel` with `tri_setup_ref` on random triangles: (triangles, statuses that
/// differ, edges that differ, and for the landscape-like ones the largest texture error of each
/// at the triangle's centre against an exact plane, in thousandths of a texel: reference, kernel).
pub fn selftest_tri(n: usize) -> (usize, usize, usize, u32, u32) {
    let mut seed = 0x2468_ace1u32;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    let mut frame = vec![0u16; 640 * 480];
    let k = TriCtx {
        tex_w: 1024.0,
        tex_h: 768.0,
        w: 640,
        h: 480,
        base: frame.as_mut_ptr(),
        u_origin: 0x0123_4567,
        v_origin: -0x0076_5432,
    };
    let (mut status, mut edges, mut err_ref, mut err_kernel) = (0, 0, 0u32, 0u32);
    // Edges agree when they start on the same rows and their x and step are within 1/1024 of a
    // pixel (the formulas differ in rounding).
    let edge_differs = |p: &MagRows, q: &MagRows| {
        let near = |a: i32, b: i32| a.wrapping_sub(b).unsigned_abs() <= 64;
        (p.row, p.row_end) != (q.row, q.row_end)
            || !(near(p.xl, q.xl) && near(p.xr, q.xr) && near(p.dxl, q.dxl) && near(p.dxr, q.dxr))
    };
    for i in 0..n {
        let (cx, cy, cu, cv) = (
            rnd(-60.0, 700.0),
            rnd(-60.0, 540.0),
            rnd(0.0, 1.0),
            rnd(0.0, 1.0),
        );
        // Mostly landscape-like: texture an affine map of the screen (up to 4 texels a pixel)
        // plus a little noise. Every 50th one a sliver, every 97th one steep.
        let size = if i % 50 == 0 { 0.01 } else { 40.0 };
        let g = [
            rnd(-4.0, 4.0),
            rnd(-4.0, 4.0),
            rnd(-4.0, 4.0),
            rnd(-4.0, 4.0),
        ];
        let noise = if i % 97 == 0 { 2.0 } else { 0.0005 };
        let mut c = [[0.0f32; 4]; 3];
        for corner in &mut c {
            let (dx, dy) = (rnd(-size, size), rnd(-40.0, 40.0));
            *corner = [
                cx + dx,
                cy + dy,
                cu + (g[0] * dx + g[1] * dy) / 1024.0 + rnd(-noise, noise),
                cv + (g[2] * dx + g[3] * dy) / 768.0 + rnd(-noise, noise),
            ];
        }
        let t = TriIn { c };
        let (mut a, mut b) = (TriOut::default(), TriOut::default());
        tri_setup_ref(&t, &k, &mut a);
        tri_setup_kernel(&t, &k, &mut b);
        if a.status != b.status {
            status += 1;
            continue;
        }
        // Texture differences only for the landscape-like ones: slivers have huge, ill-conditioned
        // gradients in both versions (and cover next to no pixels).
        if i % 50 == 0 || i % 97 == 0 {
            for h in 0..a.status.max(0) as usize {
                let (p, q) = (&a.h[h], &b.h[h]);
                edges += usize::from(edge_differs(p, q));
            }
            continue;
        }
        // Texture position at the triangle's centre (first row of the first half there, the
        // centroid's x) from each version, against the exact plane through the corners (f64).
        if a.status > 0 {
            let [p0, p1, p2] = c.map(|v| v.map(f64::from));
            let (e1x, e1y, e2x, e2y) = (p1[0] - p0[0], p1[1] - p0[1], p2[0] - p0[0], p2[1] - p0[1]);
            let det = e1x * e2y - e2x * e1y;
            let plane = |i: usize, scale: f64| {
                let (d1, d2) = ((p1[i] - p0[i]) * scale, (p2[i] - p0[i]) * scale);
                let gx = (d1 * e2y - d2 * e1y) / det;
                let gy = (d2 * e1x - d1 * e2x) / det;
                (p0[i] * scale - gx * p0[0] - gy * p0[1], gx, gy)
            };
            let (pu, pv) = (plane(2, f64::from(k.tex_w)), plane(3, f64::from(k.tex_h)));
            let xc = ((p0[0] + p1[0] + p2[0]) / 3.0).round();
            let err = |o: &TriOut| {
                let h = &o.h[0];
                let row = (h.row as usize - k.base as usize) / 2 / k.w as usize;
                let x = xc as i32;
                let u = h.ur.wrapping_add(h.dudx.wrapping_mul(x));
                let v = h.vr.wrapping_add(h.dvdx.wrapping_mul(x));
                let exact = |(c0, gx, gy): (f64, f64, f64), origin: i32| {
                    (c0 + gx * xc + gy * row as f64) * 65536.0 - f64::from(origin)
                };
                let du = (f64::from(u) - exact(pu, k.u_origin)).abs();
                let dv = (f64::from(v) - exact(pv, k.v_origin)).abs();
                (du.max(dv) / 65.536) as u32
            };
            err_ref = err_ref.max(err(&a));
            err_kernel = err_kernel.max(err(&b));
        }
    }
    (n, status, edges, err_ref, err_kernel)
}

/// Time `tri_setup_kernel` and `tri_setup_ref` on the self-test's landscape-like triangles:
/// (microseconds per triangle for C, for Rust), each the best of `runs` passes.
pub fn bench_tri(n: usize, runs: u32) -> (f64, f64) {
    let mut seed = 0x1357_9bdfu32;
    let mut rnd = |lo: f32, hi: f32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        lo + (hi - lo) * ((seed >> 8) as f32 / (1u32 << 24) as f32)
    };
    let mut frame = vec![0u16; 640 * 480];
    let k = TriCtx {
        tex_w: 1024.0,
        tex_h: 1024.0,
        w: 640,
        h: 480,
        base: frame.as_mut_ptr(),
        u_origin: 0,
        v_origin: 0,
    };
    // Small triangles like the close-up's (5 to 20 pixels a side).
    let tris: Vec<TriIn> = (0..n)
        .map(|_| {
            let (cx, cy, cu, cv) = (
                rnd(0.0, 640.0),
                rnd(0.0, 480.0),
                rnd(0.1, 0.9),
                rnd(0.1, 0.9),
            );
            let mut c = [[0.0f32; 4]; 3];
            for corner in &mut c {
                let (dx, dy) = (rnd(-10.0, 10.0), rnd(-10.0, 10.0));
                *corner = [cx + dx, cy + dy, cu + dx / 1024.0, cv + dy / 1024.0];
            }
            TriIn { c }
        })
        .collect();
    let mut out = TriOut::default();
    let mut time = |f: fn(&TriIn, &TriCtx, &mut TriOut)| {
        let mut best = f64::MAX;
        for _ in 0..runs {
            let t = std::time::Instant::now();
            for tri in &tris {
                f(core::hint::black_box(tri), &k, &mut out);
                core::hint::black_box(&out);
            }
            best = best.min(t.elapsed().as_secs_f64() * 1e6 / n as f64);
        }
        best
    };
    (time(tri_setup_kernel), time(tri_setup_ref))
}

use tri_setup_kernel as tri_setup;

/// The state of `mag_rows`, shared with its assembly version: keep the field order.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct MagRows {
    dxl: i32,
    dxr: i32,
    dudy: i32,
    dvdy: i32,
    row_bytes: i32,
    row_end: *mut u16,
    w: i32,
    xl: i32,
    xr: i32,
    ur: i32,
    vr: i32,
    dudx: i32,
    dvdx: i32,
    row: *mut u16,
}

/// Maggie spans for the rows from `st.row` to `st.row_end` (at least one) of a triangle half:
/// each row's span runs from ceil(xl - 0.5) to ceil(xr - 0.5) clamped to 0..w, with u = ur + dudx x
/// (v likewise). Updates xl, xr, ur, vr and row; returns the pixel count.
///
/// # Safety
/// The rows must be inside the frame, and the triangle's texture set (`MaggieSpans::triangle`).
#[cfg(not(target_arch = "m68k"))]
unsafe fn mag_rows(
    m: &crate::maggie::MaggieSpans,
    t: &crate::maggie::MagTri,
    st: &mut MagRows,
) -> u32 {
    let mut n = 0u32;
    loop {
        let xs = ((st.xl.wrapping_add(0x7fff)) >> 16).max(0);
        let xe = ((st.xr.wrapping_add(0x7fff)) >> 16).min(st.w);
        if xs < xe {
            n += (xe - xs) as u32;
            SPANS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let u = st.ur.wrapping_add(st.dudx.wrapping_mul(xs));
            let v = st.vr.wrapping_add(st.dvdx.wrapping_mul(xs));
            // SAFETY: the caller's contract; xs < xe <= w.
            unsafe { m.span(st.row.add(xs as usize), xe - xs, u, v, t, st.dudx, st.dvdx) };
        }
        st.xl = st.xl.wrapping_add(st.dxl);
        st.xr = st.xr.wrapping_add(st.dxr);
        st.ur = st.ur.wrapping_add(st.dudy);
        st.vr = st.vr.wrapping_add(st.dvdy);
        // SAFETY: the caller's contract (row_end is a row start inside or just past the frame).
        st.row = unsafe { st.row.byte_add(st.row_bytes as usize) };
        if st.row == st.row_end {
            return n;
        }
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_mag_rows(st: *mut MagRows) -> u32;
}

#[cfg(target_arch = "m68k")]
#[inline(always)]
unsafe fn mag_rows(
    _m: &crate::maggie::MaggieSpans,
    _t: &crate::maggie::MagTri,
    st: &mut MagRows,
) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { m2soft_mag_rows(st) }
}

// The loop of `mag_rows` for the 68080, with Maggie's registers ($DFF250 + offset) written
// directly: pixDest (4), uCoord (32), vCoord (36), then startLength (14), which starts the span.
// a0 = state, a1 = row, a2 = Maggie, a4 = pixel count; the frame's width at 24(a0); d0 xl, d1 xr
// (both plus 0x7fff while looping, so rounding is swap, ext.l; ext sets N for the clamp at 0),
// d2 ur, d3 vr, d4 dudx, d5 dvdx; d6, d7, a3, a5, a6 scratch. The left and right edges are worked
// side by side for the 68080's two pipes.
//
// With fog (`m2soft_fog`, see fog.rs for its fields), a second copy of the loop: before each span,
// Maggie's light (LIGHT, 48) from the fog map's entry at the span's middle, a6 holding the map row
// (found once, then stepped every fourth pixel row; 56 counts the rows left in it).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".globl m2soft_mag_rows",
    "m2soft_mag_rows:",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    move.l 48(%sp),%a0",
    "    movem.l 28(%a0),%d0-%d5",
    "    move.l 52(%a0),%a1",
    "    lea 0xdff250,%a2",
    "    sub.l %a4,%a4",
    // Both edges kept biased by 0x7fff while looping: (x + 0x7fff) >> 16 is then swap, ext.l.
    "    add.l #0x7fff,%d0",
    "    add.l #0x7fff,%d1",
    "    tst.l m2soft_fog+36",
    "    bne.w 30f",
    // Without fog.
    "1:",
    "    move.l %d0,%d6",
    "    move.l %d1,%d7",
    "    swap %d6",
    "    swap %d7",
    "    ext.l %d7",
    "    ext.l %d6",
    "    bpl.s 2f",
    "    moveq #0,%d6",
    "2:",
    "    cmp.l 24(%a0),%d7",
    "    ble.s 3f",
    "    move.l 24(%a0),%d7",
    "3:",
    "    sub.l %d6,%d7",
    "    ble.s 4f",
    "    lea (%a1,%d6.l*2),%a3",
    "    move.l %d7,%a5",
    "    move.l %d4,%d7",
    "    muls.l %d6,%d7",
    "    muls.l %d5,%d6",
    "    add.l %a5,%a4",
    "    add.l %d2,%d7",
    "    add.l %d3,%d6",
    "    move.l %a3,4(%a2)",
    "    move.l %d7,32(%a2)",
    "    move.l %d6,36(%a2)",
    "    move.w %a5,14(%a2)",
    "4:",
    "    add.l (%a0),%d0",
    "    add.l 4(%a0),%d1",
    "    add.l 8(%a0),%d2",
    "    add.l 12(%a0),%d3",
    "    add.l 16(%a0),%a1",
    "    cmp.l 20(%a0),%a1",
    "    bne.s 1b",
    "    bra.w 40f",
    // With fog: a6 the map row of the pixel row, m2soft_fog+56 the rows left after this one
    // before the next map row (the rows step one at a time: row_bytes is the frame's).
    "30:",
    "    move.l %a1,%d7",
    "    sub.l m2soft_fog+28,%d7",
    "    move.l m2soft_fog+32,%d6",
    "    add.l %d6,%d6",
    "    divs.l %d6,%d7",
    "    moveq #3,%d6",
    "    and.l %d7,%d6",
    "    neg.l %d6",
    "    addq.l #3,%d6",
    "    move.l %d6,m2soft_fog+56",
    "    asr.l #2,%d7",
    "    muls.l m2soft_fog+40,%d7",
    "    add.l m2soft_fog+36,%d7",
    "    move.l %d7,%a6",
    "31:",
    "    move.l %d0,%d6",
    "    move.l %d1,%d7",
    "    swap %d6",
    "    swap %d7",
    "    ext.l %d7",
    "    ext.l %d6",
    "    bpl.s 32f",
    "    moveq #0,%d6",
    "32:",
    "    cmp.l 24(%a0),%d7",
    "    ble.s 33f",
    "    move.l 24(%a0),%d7",
    "33:",
    "    sub.l %d6,%d7",
    "    ble.s 34f",
    // The map's entry at the span's middle cell gives the light (its high word). The index is
    // worked out well before the load: used at once, it would stall it.
    "    lea (%a1,%d6.l*2),%a3",
    "    move.l %d7,%a5",
    "    lsr.l #1,%d7",
    "    move.l %a3,4(%a2)",
    "    add.l %d6,%d7",
    "    move.l %d6,%a3",
    "    asr.l #2,%d7",
    "    muls.l %d5,%d6",
    "    add.l %a5,%a4",
    "    add.l %d3,%d6",
    "    move.l %d6,36(%a2)",
    "    move.w (%a6,%d7.l*4),48(%a2)",
    "    move.l %a3,%d7",
    "    muls.l %d4,%d7",
    "    add.l %d2,%d7",
    "    move.l %d7,32(%a2)",
    "    move.w %a5,14(%a2)",
    "34:",
    "    subq.l #1,m2soft_fog+56",
    "    bpl.s 35f",
    "    moveq #3,%d7",
    "    move.l %d7,m2soft_fog+56",
    "    add.l m2soft_fog+40,%a6",
    "35:",
    "    add.l (%a0),%d0",
    "    add.l 4(%a0),%d1",
    "    add.l 8(%a0),%d2",
    "    add.l 12(%a0),%d3",
    "    add.l 16(%a0),%a1",
    "    cmp.l 20(%a0),%a1",
    "    bne.w 31b",
    "40:",
    "    sub.l #0x7fff,%d0",
    "    sub.l #0x7fff,%d1",
    "    movem.l %d0-%d3,28(%a0)",
    "    move.l %a1,52(%a0)",
    "    move.l %a4,%d0",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
);

// Overlap of the CPU and Maggie, which holds one span: `m2soft_draw_run` leaves each triangle's
// last half pending (`m2soft_pend`: a flag, a pixel count, then the half's `MagRows`), and the
// next triangle's set-up sends one of its rows at each of its `m2soft_pend_row` calls, so Maggie
// draws while the CPU sets up; the rest is sent (`m2soft_pend_flush`) before that triangle's
// texture is set, and before `m2soft_draw_run` returns. (A queue of every span cost more than it
// saved: the spans average about 15 pixels.)
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".bss",
    ".balign 16",
    ".globl m2soft_pend",
    "m2soft_pend:",
    "    .space 80",
    ".text",
    // Sends the pending half's next row, if any. Keeps every register (not the flags).
    ".globl m2soft_pend_row",
    "m2soft_pend_row:",
    "    tst.l m2soft_pend",
    "    beq.w 9f",
    "    movem.l %d0-%d2/%a0-%a1,-(%sp)",
    "    lea m2soft_pend+8,%a0",
    "    move.l 28(%a0),%d0",
    "    add.l #0x7fff,%d0",
    "    swap %d0",
    "    ext.l %d0",
    "    bpl.s 1f",
    "    moveq #0,%d0",
    "1:  move.l 32(%a0),%d1",
    "    add.l #0x7fff,%d1",
    "    swap %d1",
    "    ext.l %d1",
    "    cmp.l 24(%a0),%d1",
    "    ble.s 2f",
    "    move.l 24(%a0),%d1",
    "2:  sub.l %d0,%d1",
    "    ble.w 3f",
    // With fog, the light from the map's entry at the span's middle cell.
    "    tst.l m2soft_fog+36",
    "    beq.s 5f",
    "    move.l %d1,%d2",
    "    lsr.l #1,%d2",
    "    add.l %d0,%d2",
    "    move.l m2soft_pend+64,%a1",
    "    asr.l #2,%d2",
    "    add.l %d1,-4(%a0)",
    "    move.w (%a1,%d2.l*4),0xdff280",
    "    bra.s 7f",
    "5:  add.l %d1,-4(%a0)",
    "7:  move.l 52(%a0),%a1",
    "    lea (%a1,%d0.l*2),%a1",
    "    move.l %a1,0xdff254",
    "    move.l 44(%a0),%d2",
    "    muls.l %d0,%d2",
    "    add.l 36(%a0),%d2",
    "    move.l %d2,0xdff270",
    "    muls.l 48(%a0),%d0",
    "    add.l 40(%a0),%d0",
    "    move.l %d0,0xdff274",
    "    move.w %d1,0xdff25e",
    "3:  tst.l m2soft_fog+36",
    "    beq.s 6f",
    "    subq.l #1,m2soft_pend+68",
    "    bpl.s 6f",
    "    moveq #3,%d0",
    "    move.l %d0,m2soft_pend+68",
    "    move.l m2soft_fog+40,%d0",
    "    add.l %d0,m2soft_pend+64",
    "6:  move.l (%a0),%d0",
    "    add.l %d0,28(%a0)",
    "    move.l 4(%a0),%d0",
    "    add.l %d0,32(%a0)",
    "    move.l 8(%a0),%d0",
    "    add.l %d0,36(%a0)",
    "    move.l 12(%a0),%d0",
    "    add.l %d0,40(%a0)",
    "    move.l 16(%a0),%d0",
    "    add.l 52(%a0),%d0",
    "    move.l %d0,52(%a0)",
    "    cmp.l 20(%a0),%d0",
    "    bne.s 4f",
    "    clr.l m2soft_pend",
    "4:  movem.l (%sp)+,%d0-%d2/%a0-%a1",
    "9:  rts",
    // Sends the rest of the pending half. Clobbers d0, d1, a0, a1.
    ".globl m2soft_pend_flush",
    "m2soft_pend_flush:",
    "    tst.l m2soft_pend",
    "    beq.s 9f",
    "    pea m2soft_pend+8",
    "    jsr m2soft_mag_rows",
    "    addq.l #4,%sp",
    "    add.l %d0,m2soft_pend+4",
    "    clr.l m2soft_pend",
    "9:  rts",
);

/// Per-channel (a + b + 1) / 2 of two RGB565 texels, all three channels at once.
#[inline(always)]
fn average(a: u16, b: u16) -> u16 {
    (a | b) - (((a ^ b) & 0xf7de) >> 1)
}

/// The pixels of one span, from the 2-pixel pair at its left (`skip_first`: that pair's left
/// pixel is outside the triangle).
///
/// # Safety
/// Every 16.16 position u + k du, v + k dv for the span's pairs, and one texel around it, must
/// lie inside the padded texture that `tex` (its texel 0, 0) belongs to, whose row length
/// `stride` is a power of two.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
unsafe fn span_padded(
    out: &mut [u16],
    skip_first: bool,
    tex: *const u16,
    stride: i32,
    neighbour: &[i32; 16],
    mut u: i32,
    mut v: i32,
    du: i32,
    dv: i32,
) {
    let len = out.len();
    let p = out.as_mut_ptr();
    let mut k = 0usize;
    if skip_first {
        // SAFETY: the caller's contract; a skipped first pixel means the span holds two or more.
        unsafe { *p.add(1) = texel_pair(tex, stride, neighbour, u, v) };
        u = u.wrapping_add(du);
        v = v.wrapping_add(dv);
        k = 2;
    }
    let pairs = (len - k) / 2;
    if pairs > 0 {
        // SAFETY: the caller's contract; `pairs` pairs fit from k.
        unsafe { span_pairs(p.add(k), pairs, tex, stride, neighbour, u, v, du, dv) };
        u = u.wrapping_add(du.wrapping_mul(pairs as i32));
        v = v.wrapping_add(dv.wrapping_mul(pairs as i32));
        k += 2 * pairs;
    }
    if k < len {
        // SAFETY: k < len, and the caller's contract.
        unsafe { *p.add(k) = texel_pair(tex, stride, neighbour, u, v) };
    }
}

/// One 2-pixel pair's colour: the texel at (u, v) averaged with its quarter-position neighbour.
#[inline(always)]
unsafe fn texel_pair(tex: *const u16, stride: i32, neighbour: &[i32; 16], u: i32, v: i32) -> u16 {
    let i = ((v >> 16) * stride + (u >> 16)) as isize;
    let q = (((v >> 12) & 12) | ((u >> 14) & 3)) as usize;
    // SAFETY: the caller's contract (as for `span_padded`).
    unsafe { average(*tex.offset(i), *tex.offset(i + neighbour[q] as isize)) }
}

/// `pairs` 2-pixel pairs from `out`.
///
/// # Safety
/// As for `span_padded`, and `out` holds 2 `pairs` pixels.
#[allow(clippy::too_many_arguments)]
#[cfg(not(target_arch = "m68k"))]
unsafe fn span_pairs(
    out: *mut u16,
    pairs: usize,
    tex: *const u16,
    stride: i32,
    neighbour: &[i32; 16],
    mut u: i32,
    mut v: i32,
    du: i32,
    dv: i32,
) {
    for k in 0..pairs {
        // SAFETY: the caller's contract.
        unsafe {
            let c = texel_pair(tex, stride, neighbour, u, v);
            *out.add(2 * k) = c;
            *out.add(2 * k + 1) = c;
        }
        u = u.wrapping_add(du);
        v = v.wrapping_add(dv);
    }
}

/// The 68080 version of `span_pairs`, in assembly: no multiply (the row comes from a shift and a
/// mask, the stride being a power of two), every value in a register, and the loads kept clear of
/// the instructions that compute their addresses (an ALU result used as an address costs about
/// three cycles extra on the 68080).
#[allow(clippy::too_many_arguments)]
#[cfg(target_arch = "m68k")]
unsafe fn span_pairs(
    out: *mut u16,
    pairs: usize,
    tex: *const u16,
    stride: i32,
    neighbour: &[i32; 16],
    u: i32,
    v: i32,
    du: i32,
    dv: i32,
) {
    unsafe extern "C" {
        fn m2soft_span565(
            out: *mut u16,
            end: *mut u16,
            tex: *const u16,
            neighbour: *const i32,
            u: i32,
            v: i32,
            du: i32,
            dv: i32,
            shift: i32,
            mask: i32,
        );
    }
    let shift = 16 - stride.trailing_zeros() as i32;
    // SAFETY: the caller's contract; the routine writes 2 `pairs` pixels from `out`.
    unsafe {
        m2soft_span565(
            out,
            out.add(2 * pairs),
            tex,
            neighbour.as_ptr(),
            u,
            v,
            du,
            dv,
            shift,
            !(stride - 1),
        )
    }
}

// Arguments on the stack (GCC's m68k convention); d2-d7/a2-a5 saved: 40 bytes, so the first
// argument is at 44(sp). Registers: d0 u, d1 v, d2 shift, d3 row mask, d4-d7 scratch; a0 out,
// a1 texel 0,0, a2 neighbour offsets, a3 du, a4 dv, a5 end.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_span565",
    "m2soft_span565:",
    "movem.l %d2-%d7/%a2-%a5,-(%sp)",
    "move.l 44(%sp),%a0",
    "move.l 48(%sp),%a5",
    "move.l 52(%sp),%a1",
    "move.l 56(%sp),%a2",
    "move.l 60(%sp),%d0",
    "move.l 64(%sp),%d1",
    "move.l 68(%sp),%a3",
    "move.l 72(%sp),%a4",
    "move.l 76(%sp),%d2",
    "move.l 80(%sp),%d3",
    "1:",
    "move.l %d1,%d4",
    "move.l %d0,%d5",
    "asr.l %d2,%d4",
    "swap %d5",
    "and.l %d3,%d4",
    "ext.l %d5",
    "add.l %d5,%d4",
    "bfextu %d0{{#16:#2}},%d5",
    "bfextu %d1{{#16:#2}},%d6",
    "lsl.l #2,%d6",
    "move.w (%a1,%d4.l*2),%d7",
    "or.l %d6,%d5",
    "add.l %a3,%d0",
    "add.l %a4,%d1",
    "add.l (%a2,%d5.l*4),%d4",
    "move.w %d7,%d5",
    "move.w (%a1,%d4.l*2),%d4",
    "or.w %d4,%d5",
    "eor.w %d4,%d7",
    "lsr.w #1,%d7",
    "and.w #0x7bef,%d7",
    "sub.w %d7,%d5",
    "move.w %d5,(%a0)+",
    "move.w %d5,(%a0)+",
    "cmpa.l %a5,%a0",
    "bcs.s 1b",
    "movem.l (%sp)+,%d2-%d7/%a2-%a5",
    "rts",
);

/// `span_padded` for a span whose texture position leaves the padding: clamped lookups.
#[cold]
fn span_clamped(
    f: &FastLandscape,
    out: &mut [u16],
    skip_first: bool,
    mut u: i32,
    mut v: i32,
    du: i32,
    dv: i32,
) {
    let (tw, th) = (f.tex_w - 1, f.tex_h - 1);
    let mut k = 0usize;
    while k < out.len() {
        let (ix, iy) = (u >> 16, v >> 16);
        let (nx, ny) = f.neighbour[(((v >> 12) & 12) | ((u >> 14) & 3)) as usize];
        let a = f.texels[(iy.clamp(0, th) * f.tex_w + ix.clamp(0, tw)) as usize];
        let b = f.texels[((iy + ny).clamp(0, th) * f.tex_w + (ix + nx).clamp(0, tw)) as usize];
        let c = average(a, b);
        if k > 0 || !skip_first {
            out[k] = c;
        }
        if k + 1 < out.len() {
            out[k + 1] = c;
        }
        k += 2;
        u = u.wrapping_add(du);
        v = v.wrapping_add(dv);
    }
}

/// Times the span loop alone, for measuring it on the V4: `pairs` pairs into a scratch row, over
/// a `w` x `h` padded texture, stepping (du, dv) a pair. Returns the time per pair in ns.
pub fn bench_span(w: i32, h: i32, du: i32, dv: i32, pairs: usize, rounds: u32) -> f64 {
    let stride = ((w + 2 * PAD) as u32).next_power_of_two() as i32;
    let tex: Vec<u16> = (0..stride * (h + 2 * PAD)).map(|i| i as u16).collect();
    let neighbour = [0i32; 16].map(|_| 1);
    let mut out = vec![0u16; 2 * pairs];
    // SAFETY: origin PAD rows and columns in.
    let origin = unsafe { tex.as_ptr().offset((PAD * stride + PAD) as isize) };
    let t = std::time::Instant::now();
    for r in 0..rounds {
        let (u, v) = ((r as i32 % 64) << 16, (r as i32 % 64) << 16);
        // SAFETY: callers keep u + pairs du and v + pairs dv inside the texture.
        unsafe {
            span_pairs(
                out.as_mut_ptr(),
                pairs,
                origin,
                stride,
                &neighbour,
                u,
                v,
                du,
                dv,
            )
        };
    }
    let ns = t.elapsed().as_nanos() as f64;
    std::hint::black_box(&out);
    ns / (pairs as f64 * f64::from(rounds))
}

/// A u32 that sorts ascending as `w` sorts descending (farthest first), for any finite w.
fn far_first_key(w: f32) -> u64 {
    let b = w.to_bits();
    let ordered = if b & 0x8000_0000 != 0 {
        !b
    } else {
        b | 0x8000_0000
    };
    u64::from(!ordered)
}

/// Sort `keys` ascending, moving `vals` with them; ties keep their input order. Four 8-bit
/// passes, each skipped when every key has the same digit (the high bytes usually do), so a few
/// hundred keys cost about 1000 counters, not the 5000 of three 11-bit passes. All u32: the same
/// sort over u64 (key << 32 | value) ran correctly on the PC but was miscompiled for the 68k when
/// its digit function was inlined (counts past the end).
/// Each key's four bytes counted into `counts` (four tables of 257, one in from the start).
#[cfg(not(target_arch = "m68k"))]
fn radix_histogram(keys: &[u32], counts: &mut [u32]) {
    for &k in keys {
        counts[(k & 0xff) as usize + 1] += 1;
        counts[((k >> 8) & 0xff) as usize + 258] += 1;
        counts[((k >> 16) & 0xff) as usize + 515] += 1;
        counts[(k >> 24) as usize + 772] += 1;
    }
}

/// One pass: each pair to `tk`/`tv` at the place `count` gives for its byte at `shift`.
#[cfg(not(target_arch = "m68k"))]
fn radix_scatter(
    keys: &[u32],
    vals: &[u32],
    tk: &mut [u32],
    tv: &mut [u32],
    count: &mut [u32],
    shift: u32,
) {
    for (&k, &v) in keys.iter().zip(vals.iter()) {
        let b = ((k >> shift) & 0xff) as usize;
        let at = count[b] as usize;
        tk[at] = k;
        tv[at] = v;
        count[b] += 1;
    }
}

// Both loops compiled with bounds checks and spills on the 68k.
#[cfg(target_arch = "m68k")]
fn radix_histogram(keys: &[u32], counts: &mut [u32]) {
    assert!(counts.len() >= 4 * 257);
    if !keys.is_empty() {
        // SAFETY: every index the kernel writes is below 4 * 257.
        unsafe { m2soft_radix_hist(keys.as_ptr(), keys.len() as u32, counts.as_mut_ptr()) };
    }
}

#[cfg(target_arch = "m68k")]
fn radix_scatter(
    keys: &[u32],
    vals: &[u32],
    tk: &mut [u32],
    tv: &mut [u32],
    count: &mut [u32],
    shift: u32,
) {
    let n = keys.len();
    assert!(vals.len() == n && tk.len() == n && tv.len() == n && count.len() >= 256);
    assert!(shift <= 24);
    if n > 0 {
        // SAFETY: `count` holds the prefix sums of this byte's histogram of `keys`, so every
        // place written is below n.
        unsafe {
            m2soft_radix_scatter(
                keys.as_ptr(),
                vals.as_ptr(),
                n as u32,
                tk.as_mut_ptr(),
                tv.as_mut_ptr(),
                count.as_mut_ptr(),
                shift,
            )
        };
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2soft_radix_hist(keys: *const u32, n: u32, counts: *mut u32);
    fn m2soft_radix_scatter(
        keys: *const u32,
        vals: *const u32,
        n: u32,
        tk: *mut u32,
        tv: *mut u32,
        count: *mut u32,
        shift: u32,
    );
}

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_radix_hist",
    "m2soft_radix_hist:",
    "    movem.l %d2/%d5,-(%sp)",
    "    move.l 12(%sp),%a0",
    "    move.l 16(%sp),%d2",
    "    move.l 20(%sp),%a1",
    "    move.l #255,%d5",
    "1:",
    "    move.l (%a0)+,%d0",
    "    move.l %d0,%d1",
    "    and.l %d5,%d1",
    "    addq.l #1,4(%a1,%d1.l*4)",
    "    move.l %d0,%d1",
    "    lsr.l #8,%d1",
    "    and.l %d5,%d1",
    "    addq.l #1,1032(%a1,%d1.l*4)",
    "    move.l %d0,%d1",
    "    swap %d1",
    "    and.l %d5,%d1",
    "    addq.l #1,2060(%a1,%d1.l*4)",
    "    rol.l #8,%d0",
    "    and.l %d5,%d0",
    "    addq.l #1,3088(%a1,%d0.l*4)",
    "    subq.l #1,%d2",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d2/%d5",
    "    rts",
    ".globl m2soft_radix_scatter",
    "m2soft_radix_scatter:",
    "    movem.l %d2-%d7/%a2-%a5,-(%sp)",
    "    move.l 44(%sp),%a0",
    "    move.l 48(%sp),%a1",
    "    move.l 52(%sp),%d6",
    "    move.l 56(%sp),%a2",
    "    move.l 60(%sp),%a3",
    "    move.l 64(%sp),%a4",
    "    move.l 68(%sp),%d7",
    "    move.l #255,%d5",
    "1:",
    "    move.l (%a0)+,%d0",
    "    move.l (%a1)+,%d1",
    "    move.l %d0,%d2",
    "    lsr.l %d7,%d2",
    "    and.l %d5,%d2",
    "    lea (%a4,%d2.l*4),%a5",
    "    move.l (%a5),%d3",
    "    addq.l #1,(%a5)",
    "    move.l %d0,(%a2,%d3.l*4)",
    "    move.l %d1,(%a3,%d3.l*4)",
    "    subq.l #1,%d6",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a5",
    "    rts",
);

fn radix_sort_pairs(
    keys: &mut Vec<u32>,
    vals: &mut Vec<u32>,
    tk: &mut Vec<u32>,
    tv: &mut Vec<u32>,
    counts: &mut Vec<u32>,
) {
    let n = keys.len();
    assert_eq!(vals.len(), n);
    if n < 2 {
        return;
    }
    tk.clear();
    tk.resize(n, 0);
    tv.clear();
    tv.resize(n, 0);
    counts.clear();
    counts.resize(4 * 257, 0);
    radix_histogram(keys, counts);
    for pass in 0..4u32 {
        let base = pass as usize * 257;
        let shift = pass * 8;
        let count = &mut counts[base..base + 257];
        let first = ((keys[0] >> shift) & 0xff) as usize;
        if count[first + 1] as usize == n {
            continue;
        }
        for i in 1..257 {
            count[i] += count[i - 1];
        }
        radix_scatter(keys, vals, tk, tv, count, shift);
        core::mem::swap(keys, tk);
        core::mem::swap(vals, tv);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cull_matches_per_box_corner_choice() {
        let mut x = 0x2468_ace1u32;
        let mut f = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x % 2001) as f32 / 100.0 - 10.0
        };
        for _ in 0..200 {
            let planes: [[f32; 4]; 6] = core::array::from_fn(|_| [f(), f(), f(), f()]);
            let cull = super::Cull::new(planes);
            for _ in 0..50 {
                let (a, b): ([f32; 3], [f32; 3]) =
                    (core::array::from_fn(|_| f()), core::array::from_fn(|_| f()));
                let min = core::array::from_fn(|k| a[k].min(b[k]));
                let max = core::array::from_fn(|k| a[k].max(b[k]));
                let reference = planes.iter().any(|p| {
                    let x = if p[0] >= 0.0 { max[0] } else { min[0] };
                    let y = if p[1] >= 0.0 { max[1] } else { min[1] };
                    let z = if p[2] >= 0.0 { max[2] } else { min[2] };
                    p[0] * x + p[1] * y + p[2] * z + p[3] < 0.0
                });
                assert_eq!(cull.outside(min, max), reference);
            }
        }
    }

    #[test]
    fn radix_sort_matches_sort() {
        let mut seed = 12345u32;
        let mut v: Vec<u64> = (0..5000u32)
            .map(|i| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                // Mostly few distinct keys (ties keep their order), some across all 32 bits.
                let key = if i % 3 == 0 { seed } else { seed % 700 };
                u64::from(key) << 32 | u64::from(i)
            })
            .collect();
        let mut want = v.clone();
        want.sort_unstable();
        let mut keys: Vec<u32> = v.iter().map(|&x| (x >> 32) as u32).collect();
        let mut vals: Vec<u32> = v.iter().map(|&x| x as u32).collect();
        super::radix_sort_pairs(
            &mut keys,
            &mut vals,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        v = keys
            .iter()
            .zip(&vals)
            .map(|(&k, &x)| u64::from(k) << 32 | u64::from(x))
            .collect();
        assert_eq!(v, want);
    }

    /// A `cols` x `rows` grid of 2x2-cell blocks (as the maps' mesh is built), bumpy, two
    /// triangles a cell, with the cell at `hole` left out.
    fn grid(cols: u32, rows: u32, hole: (u32, u32)) -> crate::Landscape {
        let vw = cols + 1;
        let points = (0..(rows + 1) * vw)
            .map(|i| {
                let (c, r) = ((i % vw) as f32, (i / vw) as f32);
                crate::GridPoint {
                    position: [c, ((c * 0.7).sin() + (r * 1.3).cos()) * 0.3, r],
                    uv: [c / cols as f32, r / rows as f32],
                    cell_flags: 0,
                }
            })
            .collect();
        let mut triangles = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                if (c, r) != hole {
                    let v = r * vw + c;
                    triangles.push([v, v + 1, v + vw + 1]);
                    triangles.push([v, v + vw + 1, v + vw]);
                }
            }
        }
        crate::Landscape {
            points,
            triangles,
            texels: vec![0; (cols * 8 * rows * 8 * 4) as usize],
            tex_w: cols * 8,
            tex_h: rows * 8,
            bare: None,
        }
    }

    #[test]
    fn covers_view_only_when_the_map_fills_the_view() {
        use mandrake_view::camera::Mat4;
        let land = grid(64, 64, (999, 999));
        let f = super::FastLandscape::new(&land, 64, 64);
        let view = |eye: [f32; 3], target: [f32; 3]| {
            let vp = Mat4::perspective_rh_zo(1.0, 4.0 / 3.0, 0.1, 200.0)
                * Mat4::look_at_rh(eye, target, [0.0, 1.0, 0.0]);
            f.covers_view(&vp, eye)
        };
        // Looking down at the middle, and obliquely across it.
        assert!(view([32.0, 10.0, 32.0], [32.0, 0.0, 32.5]));
        assert!(view([32.0, 10.0, 26.0], [32.0, 0.0, 32.0]));
        // Seeing the horizon, past an edge (also a shallower oblique view: its top edge sees
        // past the far side), from outside the map, from under the ground.
        assert!(!view([32.0, 2.0, 32.0], [90.0, 2.0, 32.0]));
        assert!(!view([32.0, 6.0, 20.0], [32.0, 0.0, 30.0]));
        assert!(!view([32.0, 8.0, 58.0], [32.0, 0.0, 70.0]));
        assert!(!view([-5.0, 10.0, 32.0], [10.0, 0.0, 32.0]));
        assert!(!view([32.0, -2.0, 32.0], [32.0, -3.0, 32.5]));
        // A map with a hole: never.
        let holed = grid(64, 64, (32, 32));
        let h = super::FastLandscape::new(&holed, 64, 64);
        let vp = Mat4::perspective_rh_zo(1.0, 4.0 / 3.0, 0.1, 200.0)
            * Mat4::look_at_rh([32.0, 10.0, 32.0], [32.0, 0.0, 32.5], [0.0, 1.0, 0.0]);
        assert!(!h.covers_view(&vp, [32.0, 10.0, 32.0]));
        // A hole out of sight does not matter.
        let far_hole = grid(64, 64, (4, 60));
        let fh = super::FastLandscape::new(&far_hole, 64, 64);
        assert!(fh.covers_view(&vp, [32.0, 10.0, 32.0]));
    }

    #[test]
    fn saved_tiles_read_back_and_damaged_ones_do_not() {
        let tiles = vec![vec![[0, 1, 2], [2, 1, 3]], vec![], vec![[4, 5, 6]]];
        let file = super::write_tiles(&tiles);
        assert_eq!(super::read_tiles(&file, 3, 7), Some(tiles));
        assert_eq!(super::read_tiles(&file, 2, 7), None);
        assert_eq!(super::read_tiles(&file, 3, 6), None);
        assert_eq!(super::read_tiles(&file[..file.len() - 4], 3, 7), None);
        let mut damaged = file;
        damaged[13] ^= 1;
        assert_eq!(super::read_tiles(&damaged, 3, 7), None);
    }

    #[test]
    fn a_simplified_landscape_has_no_cracks() {
        // Texture tiles of 30 cells: tiles of 10 cells, the 36 x 24 grid's last ones partial.
        let mut land = grid(36, 24, (13, 4));
        for (i, p) in land.points.iter_mut().enumerate() {
            p.position[1] = ((i * 7) % 13) as f32 * 0.05;
        }
        let vw = 37;
        let submerged: Vec<bool> = (0..land.points.len()).map(|v| v % vw < 5).collect();
        let build = |error| {
            let simple = super::Simple {
                texture_cells: 30,
                error,
                submerged: &submerged,
                cache: None,
            };
            super::FastLandscape::simplified(&land, 36, 24, &simple)
        };
        let rc = |v: u32| ((v as usize % vw) as i64, (v as usize / vw) as i64);
        let area = |t: [u32; 3]| {
            let [(ac, ar), (bc, br), (cc, cr)] = t.map(rc);
            (bc - ac) * (cr - ar) - (cc - ac) * (br - ar)
        };
        let whole = |tris: &[[u32; 3]]| tris.iter().map(|&t| area(t)).sum::<i64>();
        // An edge used once, less its reverse: what is left is the outline.
        let outline = |tris: &[[u32; 3]]| {
            let mut edges = std::collections::BTreeMap::new();
            for t in tris {
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    *edges.entry((a.min(b), a.max(b))).or_insert(0) += if a < b { 1 } else { -1 };
                }
            }
            edges.retain(|_, n| *n != 0);
            // The tiles' own borders only, not the map's or the hole's.
            edges
                .into_keys()
                .filter(|&(a, b)| {
                    let ((ac, ar), (bc, br)) = (rc(a), rc(b));
                    (ac == bc && matches!(ac, 10 | 20 | 30)) || (ar == br && matches!(ar, 10 | 20))
                })
                .count()
        };
        for error in [0.0, 0.2, 0.7] {
            let f = build(error);
            assert!(
                f.tris
                    .iter()
                    .all(|&t| area(t).signum() == area(land.triangles[0]).signum())
            );
            assert_eq!(whole(&f.tris), whole(&land.triangles));
            assert_eq!(outline(&f.tris), 0);
            // The shore's points stay (columns 4 and 5).
            for v in (0..land.points.len() as u32).filter(|&v| matches!(rc(v).0, 4 | 5)) {
                assert!(f.tris.iter().flatten().any(|&u| u == v));
            }
        }
        assert!(build(0.7).tris.len() < build(0.2).tris.len());
        assert!(build(0.2).tris.len() < land.triangles.len());
    }
}

#[cfg(test)]
mod corner_tests {
    use super::corners_ok;

    #[test]
    fn corners_ok_finds_a_corner_past_the_points() {
        assert!(corners_ok(&[[0, 1, 2], [2, 3, 4]], 5));
        assert!(!corners_ok(&[[0, 1, 2], [2, 3, 5]], 5));
    }
}
