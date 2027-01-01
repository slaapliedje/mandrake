//! The original engine's depth fog (the client's `--fog engine`), made for the V4.
//!
//! A pixel at view depth w (clip w, in cells) is mixed toward the map's fog colour F:
//! `c·f + F·(1 − f)`, with `f = exp(−density · 512 · z)` and z the client's clip z,
//! `far / (far − near) · (w − near)` (near 0.5, far 360). Maggie can only darken (texel × light),
//! so:
//! - before the landscape is drawn, the CPU rasterises its triangles' depths into a small map,
//!   one table entry (light and colour to add) a 4x4 pixels;
//! - the landscape's spans take Maggie's light from the map at their middle, sprites and models
//!   from their own depth;
//! - after the landscape, models and sprites, one pass adds each map cell's colour to its pixels.
//!   Objects get the colour of the ground behind them: close, for things standing on it.
//!
//! The aim is the look, not the PC's exact pixels: at a hill's edge up to 3 pixels take the
//! other side's fog. Measured on the V4 (cr01): work per span (a plane a triangle, marking the
//! colours, adding in place) cost 10-20 ms a frame; the map is one lookup a span.
//!
//! The two parts cannot carry into the next colour field: each table entry's add is capped by
//! its light.

use crate::fast::Frame16;

/// The client's camera planes, which its fog depth is measured with.
const NEAR: f32 = 0.5;
const FAR: f32 = 360.0;
/// The table covers w from 0.5 to 256 cells by its float bits' top 16 (sign, exponent and 7
/// mantissa bits: steps under 1% of w). Nearer is clamped to the first entry, farther to the last.
const FIRST: u32 = 0x3f00; // 0.5
const ENTRIES: usize = 0x4380 - 0x3f00; // to 256.0
/// The last table place, 24.8.
const TOP: i32 = ((ENTRIES - 1) << 8) as i32;

/// The fog of one map: for each depth bucket, Maggie's light (high half) and the RGB565 colour
/// to add (low half).
pub struct Fog {
    table: Vec<u32>,
    density: f32,
    color: [f32; 3],
}

impl Fog {
    /// The map's fog (`MeshFog`: colour as 16-bit channels, density per world unit). None when the
    /// density is 0 (no fog).
    pub fn new(color: [u16; 3], density: f32) -> Option<Self> {
        // Also false for NaN.
        if density.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
            return None;
        }
        let color = color.map(|c| f32::from(c) / 65535.0);
        let mut fog = Self {
            table: Vec::with_capacity(ENTRIES),
            density,
            color,
        };
        for i in 0..ENTRIES as u32 {
            // The bucket's middle.
            let w = f32::from_bits(((FIRST + i) << 16) | 0x8000);
            let e = fog.entry(fog.factor(w));
            fog.table.push(e);
        }
        Some(fog)
    }

    /// How much of the pixel's own colour is left at depth w (1 near, falling with depth).
    pub fn factor(&self, w: f32) -> f32 {
        let z = FAR / (FAR - NEAR) * (w - NEAR);
        (-self.density * 512.0 * z).exp().clamp(0.0, 1.0)
    }

    /// Light (floored) and the colour to add. Maggie's product c * light truncates; the add
    /// makes up that loss as averaged over every channel value (5- and 6-bit apart), then
    /// rounds (the add pass saturates, so the sum cannot carry into the next channel).
    fn entry(&self, f: f32) -> u32 {
        let light = ((f * 65536.0) as u32).min(0xffff);
        let loss = |max: u32| {
            if light == 0xffff {
                return 0.0;
            }
            let lost: f32 = (0..=max)
                .map(|c| (c * light) as f32 / 65536.0 - ((c * light) >> 16) as f32)
                .sum();
            lost / (max + 1) as f32
        };
        let (l5, l6) = (loss(31), loss(63));
        // Capped so that full scale darkened plus the add stays in the field: no carries.
        let add = |k: usize, max: f32, l: f32| {
            let cap = max as u32 - ((max as u32 * light) >> 16);
            ((self.color[k] * (1.0 - f) * max + l + 0.5) as u16).min(cap as u16)
        };
        let add565 = (add(0, 31.0, l5) << 11) | (add(1, 63.0, l6) << 5) | add(2, 31.0, l5);
        (light << 16) | u32::from(add565)
    }

    /// The entry for depth w.
    pub fn at_w(&self, w: f32) -> u32 {
        self.table[index(w.max(0.0).to_bits())]
    }

    /// The entry for a landscape triangle's sort key (`far_first_key` of its nearest corner's w).
    pub fn at_key(&self, key: u32) -> u32 {
        self.table[index(!key & 0x7fff_ffff)]
    }

    /// `rgb` with `f` of its own colour left and the rest the fog's (`factor`'s mix).
    pub fn mix(&self, rgb: [u8; 3], f: f32) -> [u8; 3] {
        [0, 1, 2].map(|k| {
            let c = f32::from(rgb[k]) * f + self.color[k] * 255.0 * (1.0 - f);
            (c + 0.5).clamp(0.0, 255.0) as u8
        })
    }

    /// The fog's colour as RGB565, and the colour of `c` at depth w (for CPU drawing).
    pub fn color565(&self) -> u16 {
        let q = |k: usize, max: f32| (self.color[k] * max + 0.5) as u16;
        (q(0, 31.0) << 11) | (q(1, 63.0) << 5) | q(2, 31.0)
    }
}

fn index(w_bits: u32) -> usize {
    ((w_bits >> 16).saturating_sub(FIRST) as usize).min(ENTRIES - 1)
}

/// Maggie's light on an RGB565 colour: each channel times light / 65536, rounded down.
#[inline(always)]
pub fn mul565(c: u16, light: u16) -> u16 {
    if light == 0xffff {
        return c;
    }
    let l = u32::from(light);
    let (r, g, b) = (
        u32::from(c >> 11),
        u32::from((c >> 5) & 63),
        u32::from(c & 31),
    );
    (((r * l) >> 16) << 11 | ((g * l) >> 16) << 5 | ((b * l) >> 16)) as u16
}

/// What the span writers read. Keep the layout: the assembly reads it (`fast.rs`'s
/// `m2soft_mag_rows` and `m2soft_pend_row`).
#[repr(C)]
pub struct FogState {
    /// 0: non-zero while a frame is drawn with fog.
    pub on: u32,
    /// 4: the light and the colour to add of what is being drawn (a table entry's halves).
    pub light: u16,
    pub add: u16,
    /// 8
    pub table: *const u32,
    /// 12: the raster's cell in pixels, 16.16 cell units a pixel, cells a pixel (f32s: 4 or 8).
    pub cell: f32,
    pub cell_fx: f32,
    pub cell_inv: f32,
    /// 24: with 8x8 cells, the 4x4 map's columns << 16 | rows (0 with 4x4 cells).
    pub fine: u32,
    /// 28: the frame's view (a span's x and y from its address) and its row length in pixels.
    pub base: *const u16,
    pub width: i32,
    /// 36: the map (table entries, one a 4x4 pixels), its row length in bytes, (unused), its
    /// rows.
    pub map: *mut u32,
    pub map_row: i32,
    pub cur: *const u32,
    pub map_rows: i32,
    /// 52: non-zero when this frame keeps the last frame's map (the view has not changed).
    pub reuse: u32,
    /// 56: `m2soft_mag_rows`'s rows left in its map row; (unused).
    pub y: i32,
    pub ystep: i32,
    /// 64: where `cover` notes what it replaces, while the sprites are drawn.
    pub covered: *mut Vec<(u32, u32)>,
}

#[cfg(target_arch = "m68k")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(offset_of!(FogState, light) == 4 && offset_of!(FogState, table) == 8);
    assert!(offset_of!(FogState, base) == 28 && offset_of!(FogState, map) == 36);
    assert!(offset_of!(FogState, cur) == 44 && offset_of!(FogState, y) == 56);
    assert!(size_of::<FogState>() == 68);
};

#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".bss",
    ".balign 4",
    ".globl m2soft_fog",
    "m2soft_fog:",
    "    .space 68",
    // Statistics: rows and cells the raster walked.
    ".globl m2soft_fog_count",
    "m2soft_fog_count:",
    "    .space 8",
    ".text",
);

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    static mut m2soft_fog: FogState;
    static mut m2soft_fog_count: [u32; 2];
}

/// Statistics (68k): the rows and cells the fog's raster has walked so far.
pub fn raster_counts() -> [u32; 2] {
    #[cfg(target_arch = "m68k")]
    // SAFETY: one thread draws.
    unsafe {
        (&raw const m2soft_fog_count).read()
    }
    #[cfg(not(target_arch = "m68k"))]
    [0; 2]
}

#[cfg(not(target_arch = "m68k"))]
const OFF: FogState = FogState {
    on: 0,
    light: 0xffff,
    add: 0,
    table: core::ptr::null(),
    cell: 4.0,
    cell_fx: 16384.0,
    cell_inv: 0.25,
    fine: 0,
    base: core::ptr::null(),
    width: 0,
    map: core::ptr::null_mut(),
    map_row: 0,
    cur: core::ptr::null(),
    map_rows: 0,
    reuse: 0,
    y: 0,
    ystep: 0,
    covered: core::ptr::null_mut(),
};

#[cfg(all(not(target_arch = "m68k"), not(test)))]
static mut M2SOFT_FOG: FogState = OFF;

// Tests run in threads: each its own fog.
#[cfg(all(not(target_arch = "m68k"), test))]
std::thread_local! {
    static M2SOFT_FOG: core::cell::UnsafeCell<FogState> = const { core::cell::UnsafeCell::new(OFF) };
}

#[inline(always)]
pub fn state() -> *mut FogState {
    #[cfg(target_arch = "m68k")]
    {
        &raw mut m2soft_fog
    }
    #[cfg(all(not(target_arch = "m68k"), not(test)))]
    {
        &raw mut M2SOFT_FOG
    }
    #[cfg(all(not(target_arch = "m68k"), test))]
    {
        M2SOFT_FOG.with(|f| f.get())
    }
}

/// What the fog's depths depend on: the view, the fog, the frame size and the cell size.
type ViewKey = ([[f32; 4]; 4], usize, u32, usize, bool);

/// The map: a table entry a 4x4 pixels (66 KB at 640x416, inside the data cache).
pub struct FogPass {
    map: Vec<u32>,
    w4: usize,
    h4: usize,
    /// One map row's colours, each four times: a pixel row's to add.
    row: Vec<u16>,
    /// Rasterise the landscape's depths at 8x8 pixels: a quarter of the cells, written to the
    /// front of `map` and spread to their four by [`raster_done`].
    cell8: bool,
    /// The last frame's view, fog, frame size and cells (see `begin_view`).
    last: Option<ViewKey>,
    keep: bool,
    /// The map's cells the sprites have written over: place and the ground's entry
    /// (`start_sprites`).
    covered: Vec<(u32, u32)>,
}

impl FogPass {
    pub fn new(width: u32, height: u32) -> Self {
        let (w4, h4) = ((width as usize).div_ceil(4), (height as usize).div_ceil(4));
        Self {
            map: vec![0; w4 * h4],
            w4,
            h4,
            row: vec![0; w4 * 4],
            cell8: false,
            last: None,
            keep: true,
            covered: Vec::new(),
        }
    }

    /// Keep the last frame's map while the view matrix is the same (`true`, the default): the
    /// landscape's depths change only with the camera (the water's wobble aside).
    pub fn set_keep(&mut self, on: bool) {
        self.keep = on;
    }

    /// [`FogPass::begin`] for a frame seen through `view` (the view-projection matrix's
    /// columns): when it is the last frame's, with the same fog and cells, the map is kept and
    /// the landscape's raster skipped.
    pub fn begin_view(&mut self, fog: &Fog, frame: &mut Frame16, view: &[[f32; 4]; 4]) {
        let key = (
            *view,
            fog.table.as_ptr() as usize,
            frame.width,
            frame.pixels_mut().len(),
            self.cell8,
        );
        let same = self.keep && self.last == Some(key);
        self.last = Some(key);
        if !same {
            self.begin(fog, frame);
            return;
        }
        let (s, base) = (state(), frame.pixels_mut().as_ptr());
        // SAFETY: one thread draws; the map and its size are the last frame's.
        unsafe {
            (*s).on = 1;
            (*s).table = fog.table.as_ptr();
            (*s).base = base;
            (*s).width = frame.width as i32;
            (*s).map = self.map.as_mut_ptr();
            (*s).map_row = (self.w4 * 4) as i32;
            (*s).map_rows = self.h4 as i32;
            (*s).cell = 4.0;
            (*s).cell_fx = 16384.0;
            (*s).cell_inv = 0.25;
            (*s).fine = 0;
            (*s).reuse = 1;
        }
        clear_entry();
    }

    /// Rasterise the landscape's depths at 8x8 pixels (`true`) or 4x4 (`false`, the default).
    /// The spans' light and the colour pass still read a 4x4 map.
    pub fn set_cell8(&mut self, on: bool) {
        self.cell8 = on;
    }

    /// Start drawing `frame` with `fog`: the map holds the nearest entry (no fog) until the
    /// landscape's triangles are rasterised into it ([`raster_tri`]).
    pub fn begin(&mut self, fog: &Fog, frame: &mut Frame16) {
        let w4 = (frame.width as usize).div_ceil(4);
        let h4 = (frame.pixels_mut().len() / frame.width as usize).div_ceil(4);
        if w4 * h4 > self.map.len() {
            return;
        }
        let (s, base) = (state(), frame.pixels_mut().as_ptr());
        let coarse = self.cell8;
        // SAFETY: one thread draws.
        unsafe {
            (*s).on = 1;
            (*s).reuse = 0;
            (*s).table = fog.table.as_ptr();
            (*s).base = base;
            (*s).width = frame.width as i32;
            if coarse {
                let (w8, h8) = (w4.div_ceil(2), h4.div_ceil(2));
                self.map[..w8 * h8].fill(fog.table[0]);
                (*s).map = self.map.as_mut_ptr();
                (*s).map_row = (w8 * 4) as i32;
                (*s).map_rows = h8 as i32;
                (*s).cell = 8.0;
                (*s).cell_fx = 8192.0;
                (*s).cell_inv = 0.125;
                (*s).fine = (w4 << 16 | h4) as u32;
            } else {
                self.map[..w4 * h4].fill(fog.table[0]);
                (*s).map = self.map.as_mut_ptr();
                (*s).map_row = (w4 * 4) as i32;
                (*s).map_rows = h4 as i32;
                (*s).cell = 4.0;
                (*s).cell_fx = 16384.0;
                (*s).cell_inv = 0.25;
                (*s).fine = 0;
            }
        }
        self.w4 = w4;
        self.h4 = h4;
        clear_entry();
    }

    /// Before the sprites are drawn: they write their own fog over the ground's behind them
    /// ([`cover`]). `apply` puts the ground's back, for the next frame may keep it.
    pub fn start_sprites(&mut self) {
        if on() {
            self.covered.clear();
            // SAFETY: one thread draws; `apply` takes the pointer back.
            unsafe { (*state()).covered = &raw mut self.covered };
        }
    }

    /// Once the landscape, the models and the sprites are drawn (and Maggie has finished):
    /// add each cell's colour to its pixels.
    pub fn apply(&mut self, frame: &mut Frame16) {
        if !on() {
            return;
        }
        let w = frame.width as usize;
        let px = frame.pixels_mut();
        let rows = px.len() / w;
        if w.div_ceil(4) != self.w4 || rows.div_ceil(4) > self.h4 {
            return;
        }
        // The add row starts at a multiple of 16 bytes, as the frame's rows do: the 68080's 64-bit
        // loads are slower from between two (3.5 ms a frame against 4.5, by the allocator's luck).
        let len = 4 * self.w4;
        self.row.resize(len + 8, 0);
        let lead = self.row.as_ptr().align_offset(16).min(8);
        let add = &mut self.row[lead..lead + len];
        for (y, row) in px.chunks_exact_mut(w).enumerate() {
            if y & 3 == 0 {
                expand(add, &self.map[(y >> 2) * self.w4..][..self.w4]);
            }
            add_row(row, &add[..w]);
        }
        // SAFETY: one thread draws.
        unsafe { (*state()).covered = core::ptr::null_mut() };
        // Backwards: a cell may have been covered twice.
        for (at, e) in self.covered.drain(..).rev() {
            self.map[at as usize] = e;
        }
    }
}

/// The cells whose middle pixel lies in `x0..x1`, `y0..y1` and satisfies `opaque(x, y)` get the
/// fog of what is being drawn (a sprite, at one depth) in place of the ground's behind it, if
/// that differs enough to see.
#[inline(always)]
pub fn cover((x0, x1): (i32, i32), (y0, y1): (i32, i32), mut opaque: impl FnMut(i32, i32) -> bool) {
    let s = state();
    // SAFETY: one thread draws; with fog on, the map holds `map_rows` rows of `map_row` bytes, and
    // the cells are clipped to it; `covered` is the pass's, between its two calls.
    unsafe {
        if (*s).on == 0 {
            return;
        }
        let Some(covered) = (*s).covered.as_mut() else {
            return;
        };
        let cols = (*s).map_row / 4;
        let own = u32::from((*s).light) << 16 | u32::from((*s).add);
        let light = i32::from((*s).light);
        let (c0, c1) = ((x0.max(0) + 1) >> 2, ((x1 + 1) >> 2).min(cols));
        for cy in (y0.max(0) + 1) >> 2..((y1 + 1) >> 2).min((*s).map_rows) {
            for cx in c0..c1 {
                let at = cy * cols + cx;
                let cell = (*s).map.add(at as usize);
                // Nearer than the ground by less than about a level of RGB565: leave it.
                if light - (*cell >> 16) as i32 > 0x600 && opaque(4 * cx + 2, 4 * cy + 2) {
                    covered.push((at as u32, *cell));
                    *cell = own;
                }
            }
        }
    }
}

/// Whether this frame's landscape must be rasterised into the map (fog on, the map not kept).
pub fn needs_raster() -> bool {
    // SAFETY: one thread draws.
    unsafe { (*state()).on != 0 && (*state()).reuse == 0 }
}

/// After the landscape's triangles are rasterised with 8x8 cells: spread each cell to its four
/// and set the 4x4 map for the spans. The coarse rows are at the front of the map: from the last
/// up, each is doubled into `row` and copied to its two rows (which start past every coarse row
/// still to be read). Nothing with 4x4 cells.
pub fn raster_done(row: &mut Vec<u32>) {
    let s = state();
    // SAFETY: one thread draws; `fine` was set by `begin` for this map, which holds w4 * h4.
    unsafe {
        let fine = (*s).fine;
        if fine == 0 || (*s).on == 0 {
            return;
        }
        let (w4, h4) = ((fine >> 16) as usize, (fine & 0xffff) as usize);
        let w8 = w4.div_ceil(2);
        row.resize(2 * w8, 0);
        let map = (*s).map;
        for r in (0..h4.div_ceil(2)).rev() {
            let src = core::slice::from_raw_parts(map.add(r * w8), w8);
            for (pair, &e) in row.as_chunks_mut::<2>().0.iter_mut().zip(src) {
                *pair = [e, e];
            }
            let y = 2 * r;
            core::ptr::copy_nonoverlapping(row.as_ptr(), map.add(y * w4), w4);
            if y + 1 < h4 {
                core::ptr::copy_nonoverlapping(row.as_ptr(), map.add((y + 1) * w4), w4);
            }
        }
        (*s).map_row = (w4 * 4) as i32;
        (*s).map_rows = h4 as i32;
        (*s).cell = 4.0;
        (*s).cell_fx = 16384.0;
        (*s).cell_inv = 0.25;
        (*s).fine = 0;
    }
}

/// Rasterise a landscape triangle (screen corners x, y at depths w, as scalars: an array argument is
/// a memcpy through the GCC backend) into the map: each cell
/// whose centre it covers gets the entry of its depth there, the table place interpolated over
/// the triangle (as a plane on screen: the table is a log scale of w, close to linear in screen
/// space over a triangle). Farther triangles first, so the nearest one wins a cell; back faces
/// (hidden by the hill in front of them) are skipped, as the drawer does.
///
/// The corners must be in front of the near plane and inside the guard band (none of `OUT_SLOW`):
/// the casts below rely on it. Float compares cost the 68080 about 15 cycles each, so the set-up
/// has few of them.
#[allow(clippy::too_many_arguments)]
pub fn raster_tri(x0: f32, y0: f32, w0: f32, x1: f32, y1: f32, w1: f32, x2: f32, y2: f32, w2: f32) {
    let s = state();
    // SAFETY: one thread draws.
    let (map, table, map_row, rows, k) = unsafe {
        (
            (*s).map,
            (*s).table,
            (*s).map_row,
            (*s).map_rows,
            (*s).cell_inv,
        )
    };
    if map.is_null() || table.is_null() {
        return;
    }
    // Cell units (a cell is 4 or 8 pixels).
    let (x0, y0, x1, y1, x2, y2) = (x0 * k, y0 * k, x1 * k, y1 * k, x2 * k, y2 * k);
    let (ax, ay, bx, by) = (x1 - x0, y1 - y0, x2 - x0, y2 - y0);
    let det = ax * by - bx * ay;
    // Front faces have a negative area (y down); also drops slivers.
    if det > -1e-4 {
        return;
    }
    // Table places, 24.8 (w > 0 in front of the near plane): from the float bits, as `index`.
    let pl = |w: f32| (((w.to_bits() as i32) - ((FIRST << 16) as i32)) >> 8).clamp(0, TOP);
    let (p0, p1, p2) = (pl(w0), pl(w1), pl(w2));
    // Inside the triangle the depth is between its corners': clamping to them keeps a sliver's
    // steep (clamped) plane from reaching far past them at its edges.
    let (lo, hi) = (p0.min(p1).min(p2), p0.max(p1).max(p2));
    let (al, bl) = ((p1 - p0) as f32, (p2 - p0) as f32);
    let inv = 1.0 / det;
    // SAFETY (the casts here and below): finite values inside i32, the corners being inside the
    // guard band and the slopes bounded.
    let ldx =
        unsafe { ((al * by - bl * ay) * inv).to_int_unchecked::<i32>() }.clamp(-120 << 8, 120 << 8);
    let ldy =
        unsafe { ((bl * ax - al * bx) * inv).to_int_unchecked::<i32>() }.clamp(-120 << 8, 120 << 8);
    // At cell (0, 0)'s centre.
    let lc = p0
        + unsafe { (ldx as f32 * (0.5 - x0) + ldy as f32 * (0.5 - y0)).to_int_unchecked::<i32>() };
    let fx = |v: f32| unsafe { (v * 65536.0).to_int_unchecked::<i32>() };
    // Corners sorted by y (scalars: an array swap is a memmove call through the GCC backend).
    let (mut xa, mut ya, mut ia) = (x0, y0, fx(y0));
    let (mut xb, mut yb, mut ib) = (x1, y1, fx(y1));
    let (mut xc, mut yc, mut ic) = (x2, y2, fx(y2));
    if ib < ia {
        (xa, ya, ia, xb, yb, ib) = (xb, yb, ib, xa, ya, ia);
    }
    if ic < ib {
        (xb, yb, ib, xc, yc, ic) = (xc, yc, ic, xb, yb, ib);
    }
    if ib < ia {
        (xa, ya, ia, xb, yb, ib) = (xb, yb, ib, xa, ya, ia);
    }
    // Rows whose centre (cy + 0.5) is inside [ya, yc).
    let first = ((ia - 0x8000 + 0xffff) >> 16).max(0);
    let end = ((ic - 0x8000 + 0xffff) >> 16).min(rows);
    if first >= end {
        return;
    }
    // Slopes (x per row), 16.16; an edge less than 1/256 row tall crosses no row centre that
    // matters.
    let slope = |dx: f32, dy: f32, idy: i32| if idy < 256 { 0 } else { fx(dx / dy) };
    let k_ac = slope(xc - xa, yc - ya, ic - ia);
    let k_ab = slope(xb - xa, yb - ya, ib - ia);
    let k_bc = slope(xc - xb, yc - yb, ic - ib);
    // x at row cy's centre along the edge from (x, y), 16.16.
    let at = |x: f32, y: f32, k: i32, cy: i32| {
        fx(x + (cy as f32 + 0.5 - y) * (k as f32 * (1.0 / 65536.0)))
    };
    let mut long = at(xa, ya, k_ac, first);
    let mut upper = (first << 16) + 0x8000 < ib;
    let mut short = if upper {
        at(xa, ya, k_ab, first)
    } else {
        at(xb, yb, k_bc, first)
    };
    let cols = map_row >> 2;
    // SAFETY: first < rows.
    let mut line = unsafe { map.byte_add((first * map_row) as usize) };
    let mut lrow = lc + ldy * first;
    for cy in first..end {
        if upper && (cy << 16) + 0x8000 >= ib {
            // The short edge turns the corner at b.
            upper = false;
            short = at(xb, yb, k_bc, cy);
        }
        let (l, r) = if long < short {
            (long, short)
        } else {
            (short, long)
        };
        let c0 = ((l - 0x8000 + 0xffff) >> 16).max(0);
        let c1 = ((r - 0x8000 + 0xffff) >> 16).min(cols);
        if c0 < c1 {
            let mut lv = lrow + ldx * c0;
            let last = lv + ldx * (c1 - c0 - 1);
            // SAFETY: c0 .. c1 inside the row; the indices below ENTRIES.
            unsafe {
                let mut cell = line.add(c0 as usize);
                let stop = line.add(c1 as usize);
                if (lo..=hi).contains(&lv) && (lo..=hi).contains(&last) {
                    // The plane is linear along the row: both ends inside, all inside.
                    while cell != stop {
                        *cell = *table.add((lv >> 8) as usize);
                        cell = cell.add(1);
                        lv += ldx;
                    }
                } else {
                    while cell != stop {
                        *cell = *table.add((lv.clamp(lo, hi) >> 8) as usize);
                        cell = cell.add(1);
                        lv += ldx;
                    }
                }
            }
        }
        long += k_ac;
        short += if upper { k_ab } else { k_bc };
        // SAFETY: the next row is inside the map while cy + 1 < end <= rows.
        line = unsafe { line.byte_add(map_row as usize) };
        lrow += ldy;
    }
}

// `raster_tri` for the 68080 (`m2soft_fog_raster(a, b, c)`, the corners' `Vtx`: clip w at 12,
// screen x, y at 16, 20). GCC's float set-up waited on each result (~1,300 cycles a triangle);
// here the set-up is ordered by hand and the walk is in integers. Corners as 16.16 cell units
// (x * 16384 or 8192 by the cell, rounded); the plane per cell in 24.8 table places; float constants as bits.
// Scratch on the stack: 0 ldx, 4 ldy, 8 map row bytes, 12 columns, 16 b's y (0x7fffffff once
// the short edge has turned), 20 b's x, 24 slope bc, 28 slope ac, 32 end row, 36 first row,
// 40 and 44 the corners' lowest and highest places.
// Row loop: d2 long edge x, d3 short edge x, d5 its slope, d6 row, a3 the plane at the row's
// cell 0, a4 the map row, a5 the table, a6 ldx, fp6 b-c's x per row (for the turn).
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_fog_raster",
    "m2soft_fog_raster:",
    "    movem.l %d2-%d7/%a2-%a6,-(%sp)",
    "    fmovem.x %fp2-%fp7,-(%sp)",
    "    lea -64(%sp),%sp",
    "    tst.l m2soft_fog+36",
    "    beq.w 99f",
    "    move.l 184(%sp),%a0",
    "    move.l 188(%sp),%a1",
    "    move.l 192(%sp),%a2",
    "    fmove.s 16(%a0),%fp0",
    "    fmove.s 20(%a0),%fp1",
    "    fmove.s 16(%a1),%fp2",
    "    fmove.s 20(%a1),%fp3",
    "    fmove.s 16(%a2),%fp4",
    "    fmove.s 20(%a2),%fp5",
    // The corners in 16.16 cells: d2/d3 a, d4/d5 b, d6/d7 c.
    "    fmove.x %fp0,%fp6",
    "    fmove.x %fp1,%fp7",
    "    fmul.s m2soft_fog+16,%fp6",
    "    fmul.s m2soft_fog+16,%fp7",
    "    fmove.l %fp6,%d2",
    "    fmove.l %fp7,%d3",
    "    fmove.x %fp2,%fp6",
    "    fmove.x %fp3,%fp7",
    "    fmul.s m2soft_fog+16,%fp6",
    "    fmul.s m2soft_fog+16,%fp7",
    "    fmove.l %fp6,%d4",
    "    fmove.l %fp7,%d5",
    "    fmove.x %fp4,%fp6",
    "    fmove.x %fp5,%fp7",
    "    fmul.s m2soft_fog+16,%fp6",
    "    fmul.s m2soft_fog+16,%fp7",
    "    fmove.l %fp6,%d6",
    "    fmove.l %fp7,%d7",
    // Edges in pixels and the area; front faces are negative (y down), slivers dropped.
    "    fsub.x %fp0,%fp2",
    "    fsub.x %fp1,%fp3",
    "    fsub.x %fp0,%fp4",
    "    fsub.x %fp1,%fp5",
    "    fmove.x %fp2,%fp6",
    "    fmove.x %fp4,%fp7",
    "    fmul.x %fp5,%fp6",
    "    fmul.x %fp3,%fp7",
    "    fsub.x %fp7,%fp6",
    "    fmove.s %fp6,%d0",
    "    tst.l %d0",
    "    bpl.w 99f",
    "    and.l #0x7fffffff,%d0",
    "    cmp.l #0x3ad1b717,%d0",
    "    bls.w 99f",
    // Table places, 24.8, from w's bits: a3 p0, d1 p1 - p0, d0 p2 - p0.
    "    move.l 12(%a0),%d0",
    "    sub.l #0x3f000000,%d0",
    "    asr.l #8,%d0",
    "    bpl.s 1f",
    "    moveq #0,%d0",
    "1:  cmp.l #{top},%d0",
    "    ble.s 2f",
    "    move.l #{top},%d0",
    "2:  move.l %d0,%a3",
    "    move.l 12(%a1),%d1",
    "    sub.l #0x3f000000,%d1",
    "    asr.l #8,%d1",
    "    bpl.s 1f",
    "    moveq #0,%d1",
    "1:  cmp.l #{top},%d1",
    "    ble.s 2f",
    "    move.l #{top},%d1",
    "2:  move.l 12(%a2),%d0",
    "    sub.l #0x3f000000,%d0",
    "    asr.l #8,%d0",
    "    bpl.s 1f",
    "    moveq #0,%d0",
    "1:  cmp.l #{top},%d0",
    "    ble.s 2f",
    "    move.l #{top},%d0",
    // The corners' range (40 lo, 44 hi): inside the triangle the plane stays in it.
    "2:  move.l %a3,%a0",
    "    move.l %a3,%a1",
    "    cmp.l %d1,%a0",
    "    ble.s 1f",
    "    move.l %d1,%a0",
    "1:  cmp.l %d0,%a0",
    "    ble.s 1f",
    "    move.l %d0,%a0",
    "1:  cmp.l %d1,%a1",
    "    bge.s 1f",
    "    move.l %d1,%a1",
    "1:  cmp.l %d0,%a1",
    "    bge.s 1f",
    "    move.l %d0,%a1",
    "1:  move.l %a0,40(%sp)",
    "    move.l %a1,44(%sp)",
    "    sub.l %a3,%d1",
    "    sub.l %a3,%d0",
    // The plane: dl/dx = (al by - bl ay) / det, dl/dy = (bl ax - al bx) / det, in 24.8 (as the
    // places) per cell (x the cell: the edges are in pixels).
    "    fmove.s #0x3f800000,%fp7",
    "    fdiv.x %fp6,%fp7",
    "    fmove.l %d1,%fp6",
    "    fmul.x %fp5,%fp6",
    "    fmove.l %d0,%fp5",
    "    fmul.x %fp3,%fp5",
    "    fsub.x %fp5,%fp6",
    "    fmove.l %d0,%fp3",
    "    fmul.x %fp2,%fp3",
    "    fmove.l %d1,%fp2",
    "    fmul.x %fp4,%fp2",
    "    fsub.x %fp2,%fp3",
    "    fmul.x %fp7,%fp6",
    "    fmul.x %fp7,%fp3",
    "    fmul.s m2soft_fog+12,%fp6",
    "    fmul.s m2soft_fog+12,%fp3",
    "    fmove.l %fp6,%d0",
    "    fmove.l %fp3,%d1",
    "    cmp.l #30720,%d0",
    "    ble.s 1f",
    "    move.l #30720,%d0",
    "1:  cmp.l #-30720,%d0",
    "    bge.s 2f",
    "    move.l #-30720,%d0",
    "2:  cmp.l #30720,%d1",
    "    ble.s 1f",
    "    move.l #30720,%d1",
    "1:  cmp.l #-30720,%d1",
    "    bge.s 2f",
    "    move.l #-30720,%d1",
    "2:  move.l %d0,0(%sp)",
    "    move.l %d1,4(%sp)",
    // At cell (0, 0)'s centre: a3 = p0 + ldx (0.5 - x0 / cell) + ldy (0.5 - y0 / cell).
    "    fmul.s m2soft_fog+20,%fp0",
    "    fmul.s m2soft_fog+20,%fp1",
    "    fmove.s #0x3f000000,%fp2",
    "    fmove.s #0x3f000000,%fp3",
    "    fsub.x %fp0,%fp2",
    "    fsub.x %fp1,%fp3",
    "    fmul.l %d0,%fp2",
    "    fmul.l %d1,%fp3",
    "    fadd.x %fp3,%fp2",
    "    fmove.l %fp2,%d0",
    "    add.l %a3,%d0",
    "    move.l %d0,%a3",
    // Corners sorted by y.
    "    cmp.l %d3,%d5",
    "    bge.s 1f",
    "    exg %d2,%d4",
    "    exg %d3,%d5",
    "1:  cmp.l %d5,%d7",
    "    bge.s 2f",
    "    exg %d4,%d6",
    "    exg %d5,%d7",
    "2:  cmp.l %d3,%d5",
    "    bge.s 3f",
    "    exg %d2,%d4",
    "    exg %d3,%d5",
    // Rows whose centre is inside [ya, yc): first (d0) .. end.
    "3:  move.l %d3,%d0",
    "    add.l #0x7fff,%d0",
    "    swap %d0",
    "    ext.l %d0",
    "    bpl.s 1f",
    "    moveq #0,%d0",
    "1:  move.l %d7,%d1",
    "    add.l #0x7fff,%d1",
    "    swap %d1",
    "    ext.l %d1",
    "    cmp.l m2soft_fog+48,%d1",
    "    ble.s 2f",
    "    move.l m2soft_fog+48,%d1",
    "2:  cmp.l %d1,%d0",
    "    bge.w 99f",
    "    move.l %d1,32(%sp)",
    "    move.l %d0,36(%sp)",
    // x per row along a-c (fp4), a-b (fp5), b-c (fp6); 0 for an edge under 1/256 row tall.
    "    move.l %d6,%d1",
    "    sub.l %d2,%d1",
    "    fmove.l %d1,%fp4",
    "    move.l %d7,%d1",
    "    sub.l %d3,%d1",
    "    cmp.l #256,%d1",
    "    bge.s 1f",
    "    fmove.s #0,%fp4",
    "    bra.s 2f",
    "1:  fdiv.l %d1,%fp4",
    "2:  move.l %d4,%d1",
    "    sub.l %d2,%d1",
    "    fmove.l %d1,%fp5",
    "    move.l %d5,%d1",
    "    sub.l %d3,%d1",
    "    cmp.l #256,%d1",
    "    bge.s 1f",
    "    fmove.s #0,%fp5",
    "    bra.s 2f",
    "1:  fdiv.l %d1,%fp5",
    "2:  move.l %d6,%d1",
    "    sub.l %d4,%d1",
    "    fmove.l %d1,%fp6",
    "    move.l %d7,%d1",
    "    sub.l %d5,%d1",
    "    cmp.l #256,%d1",
    "    bge.s 1f",
    "    fmove.s #0,%fp6",
    "    bra.s 2f",
    "1:  fdiv.l %d1,%fp6",
    // The slopes in 16.16: 28 ac, 24 bc, a1 ab.
    "2:  fmove.x %fp4,%fp0",
    "    fmove.x %fp6,%fp1",
    "    fmove.x %fp5,%fp2",
    "    fmul.s #0x47800000,%fp0",
    "    fmul.s #0x47800000,%fp1",
    "    fmul.s #0x47800000,%fp2",
    "    fmove.l %fp0,28(%sp)",
    "    fmove.l %fp1,24(%sp)",
    "    fmove.l %fp2,%d1",
    "    move.l %d1,%a1",
    "    move.l %d4,20(%sp)",
    "    move.l %d5,16(%sp)",
    // The edges' x at the first row's centre (d0): long (a0), short (a2) and its slope (a1).
    "    swap %d0",
    "    clr.w %d0",
    "    add.l #0x8000,%d0",
    "    move.l %d0,%d1",
    "    sub.l %d3,%d1",
    "    fmove.l %d1,%fp0",
    "    fmul.x %fp4,%fp0",
    "    fmove.l %fp0,%d1",
    "    add.l %d2,%d1",
    "    move.l %d1,%a0",
    "    cmp.l %d5,%d0",
    "    bge.s 7f",
    "    move.l %d0,%d1",
    "    sub.l %d3,%d1",
    "    fmove.l %d1,%fp0",
    "    fmul.x %fp5,%fp0",
    "    fmove.l %fp0,%d1",
    "    add.l %d2,%d1",
    "    move.l %d1,%a2",
    "    bra.s 8f",
    "7:  move.l %d0,%d1",
    "    sub.l %d5,%d1",
    "    fmove.l %d1,%fp0",
    "    fmul.x %fp6,%fp0",
    "    fmove.l %fp0,%d1",
    "    add.l %d4,%d1",
    "    move.l %d1,%a2",
    "    move.l 24(%sp),%a1",
    "    move.l #0x7fffffff,16(%sp)",
    "8:  move.l %a0,%d2",
    "    move.l %a2,%d3",
    "    move.l %a1,%d5",
    // The plane at the first row, its map row, the columns, the table, ldx.
    "    move.l 36(%sp),%d6",
    "    move.l 4(%sp),%d0",
    "    muls.l %d6,%d0",
    "    add.l %d0,%a3",
    "    move.l m2soft_fog+40,%d0",
    "    move.l %d0,8(%sp)",
    "    move.l %d0,%d1",
    "    asr.l #2,%d1",
    "    move.l %d1,12(%sp)",
    "    muls.l %d6,%d0",
    "    add.l m2soft_fog+36,%d0",
    "    move.l %d0,%a4",
    "    move.l m2soft_fog+8,%a5",
    "    move.l 0(%sp),%a6",
    // The rows.
    "10: addq.l #1,m2soft_fog_count",
    "    move.l %d6,%d0",
    "    swap %d0",
    "    clr.w %d0",
    "    add.l #0x8000,%d0",
    "    cmp.l 16(%sp),%d0",
    "    blt.s 11f",
    // The short edge turns the corner at b.
    "    sub.l 16(%sp),%d0",
    "    fmove.l %d0,%fp0",
    "    fmul.x %fp6,%fp0",
    "    fmove.l %fp0,%d3",
    "    add.l 20(%sp),%d3",
    "    move.l 24(%sp),%d5",
    "    move.l #0x7fffffff,16(%sp)",
    "11: move.l %d2,%d0",
    "    move.l %d3,%d1",
    "    cmp.l %d1,%d0",
    "    ble.s 12f",
    "    exg %d0,%d1",
    // Columns whose centre is inside [l, r): d0 .. d0 + d1.
    "12: add.l #0x7fff,%d0",
    "    swap %d0",
    "    ext.l %d0",
    "    bpl.s 13f",
    "    moveq #0,%d0",
    "13: add.l #0x7fff,%d1",
    "    swap %d1",
    "    ext.l %d1",
    "    cmp.l 12(%sp),%d1",
    "    ble.s 14f",
    "    move.l 12(%sp),%d1",
    "14: sub.l %d0,%d1",
    "    ble.w 19f",
    "    add.l %d1,m2soft_fog_count+4",
    "    lea (%a4,%d0.l*4),%a0",
    "    muls.l 0(%sp),%d0",
    "    add.l %a3,%d0",
    "    move.l %d1,%d7",
    "    subq.l #1,%d7",
    "    muls.l 0(%sp),%d7",
    "    add.l %d0,%d7",
    // Both ends inside the corners' range: all inside (the plane is linear), no clamp.
    "    cmp.l 40(%sp),%d0",
    "    blt.s 16f",
    "    cmp.l 44(%sp),%d0",
    "    bgt.s 16f",
    "    cmp.l 40(%sp),%d7",
    "    blt.s 16f",
    "    cmp.l 44(%sp),%d7",
    "    bgt.s 16f",
    // Two cells a turn, each place (d4, d7) worked out a cell before its load: an index used
    // right after it is made stalls the load.
    "    move.l %d0,%d4",
    "    add.l %a6,%d0",
    "    asr.l #8,%d4",
    "    lsr.l #1,%d1",
    "    bcc.s 14f",
    "    move.l (%a5,%d4.l*4),(%a0)+",
    "    move.l %d0,%d4",
    "    add.l %a6,%d0",
    "    asr.l #8,%d4",
    "    tst.l %d1",
    "14: beq.w 19f",
    "15: move.l %d0,%d7",
    "    add.l %a6,%d0",
    "    asr.l #8,%d7",
    "    move.l (%a5,%d4.l*4),(%a0)+",
    "    move.l %d0,%d4",
    "    add.l %a6,%d0",
    "    asr.l #8,%d4",
    "    move.l (%a5,%d7.l*4),(%a0)+",
    "    subq.l #1,%d1",
    "    bne.s 15b",
    "    bra.w 19f",
    "16: move.l %d0,%d4",
    "    cmp.l 40(%sp),%d4",
    "    bge.s 17f",
    "    move.l 40(%sp),%d4",
    "    bra.s 18f",
    "17: cmp.l 44(%sp),%d4",
    "    ble.s 18f",
    "    move.l 44(%sp),%d4",
    "18: asr.l #8,%d4",
    "    move.l (%a5,%d4.l*4),(%a0)+",
    "    add.l %a6,%d0",
    "    subq.l #1,%d1",
    "    bne.s 16b",
    "19: add.l 28(%sp),%d2",
    "    add.l %d5,%d3",
    "    add.l 8(%sp),%a4",
    "    add.l 4(%sp),%a3",
    "    addq.l #1,%d6",
    "    cmp.l 32(%sp),%d6",
    "    blt.w 10b",
    "99: lea 64(%sp),%sp",
    "    fmovem.x (%sp)+,%fp2-%fp7",
    "    movem.l (%sp)+,%d2-%d7/%a2-%a6",
    "    rts",
    top = const TOP,
);

/// Draw without fog from now on.
pub fn end() {
    let s = state();
    // SAFETY: one thread draws.
    unsafe {
        (*s).on = 0;
        (*s).table = core::ptr::null();
        (*s).map = core::ptr::null_mut();
    }
    clear_entry();
}

/// Use entry `e` (light and colour to add) for what is drawn next, and set Maggie's light.
#[inline(always)]
pub fn set(e: u32) {
    let s = state();
    // SAFETY: one thread draws.
    unsafe {
        (*s).light = (e >> 16) as u16;
        (*s).add = e as u16;
    }
    #[cfg(target_arch = "m68k")]
    crate::maggie::regs::w16(crate::maggie::regs::LIGHT, (e >> 16) as u16);
}

/// Use the entry for depth w, if fog is on (sprites and models: one depth each).
#[inline(always)]
pub fn set_w(w: f32) {
    // SAFETY: one thread draws; the table, when set, is the frame's fog's.
    let table = unsafe { (*state()).table };
    if !table.is_null() {
        // SAFETY: index() is below ENTRIES, the table's length.
        set(unsafe { *table.add(index(w.max(0.0).to_bits())) });
    }
}

/// Back to no fog for what is drawn next (light full, nothing added).
#[inline(always)]
pub fn clear_entry() {
    set(0xffff_0000);
}

/// Whether fog is on for the frame being drawn.
#[inline(always)]
pub fn on() -> bool {
    // SAFETY: one thread draws.
    unsafe { (*state()).on != 0 }
}

/// The light of what is being drawn (for the PC's stand-in for Maggie and the CPU's drawing).
#[inline(always)]
pub fn light() -> u16 {
    let s = state();
    // SAFETY: one thread draws. Before any fog the state is all zeros: full light then.
    unsafe { if (*s).on == 0 { 0xffff } else { (*s).light } }
}

/// Before a landscape span of `len` pixels at `dest` (in the frame) is drawn: its light from the
/// map at its middle (and Maggie's).
///
/// # Safety
/// `dest .. dest + len` must be inside the frame the fog was started for.
#[inline(always)]
pub unsafe fn before(dest: *mut u16, len: usize) {
    let s = state();
    // SAFETY: the caller's contract; one thread draws.
    unsafe {
        if (*s).on == 0 || (*s).map.is_null() {
            return;
        }
        let at = dest.offset_from((*s).base) as i32;
        let (y, x) = (at / (*s).width, at % (*s).width);
        let cx = (x + (len >> 1) as i32) >> 2;
        let e = *(*s)
            .map
            .byte_add(((y >> 2) * (*s).map_row) as usize)
            .add(cx as usize);
        (*s).light = (e >> 16) as u16;
        (*s).add = e as u16;
        #[cfg(target_arch = "m68k")]
        crate::maggie::regs::w16(crate::maggie::regs::LIGHT, (e >> 16) as u16);
    }
}

/// After the CPU drew `len` landscape pixels at `dest` itself: darken them as Maggie's light
/// would.
///
/// # Safety
/// As [`before`].
pub unsafe fn cpu_span(dest: *mut u16, len: usize) {
    // SAFETY: as in `before`.
    unsafe {
        if !on() {
            return;
        }
        before(dest, len);
        let light = light();
        for p in core::slice::from_raw_parts_mut(dest, len) {
            *p = mul565(*p, light);
        }
    }
}

/// Each cell's colour (an entry's low half) four times into `row`.
#[cfg(not(target_arch = "m68k"))]
fn expand(row: &mut [u16], cells: &[u32]) {
    for (r4, &e) in row.as_chunks_mut::<4>().0.iter_mut().zip(cells) {
        r4.fill(e as u16);
    }
}

#[cfg(target_arch = "m68k")]
fn expand(row: &mut [u16], cells: &[u32]) {
    let n = cells.len().min(row.len() / 4);
    if n > 0 {
        // SAFETY: n cells, 4n pixels.
        unsafe { m2soft_fog_expand(row.as_mut_ptr(), cells.as_ptr(), n as u32) };
    }
}

/// `row += adds`, pixel by pixel.
#[cfg(not(target_arch = "m68k"))]
fn add_row(row: &mut [u16], adds: &[u16]) {
    for (p, &a) in row.iter_mut().zip(adds) {
        *p = p.wrapping_add(a);
    }
}

#[cfg(target_arch = "m68k")]
fn add_row(row: &mut [u16], adds: &[u16]) {
    let n = row.len().min(adds.len());
    let unit = crate::ammx();
    let turns = if unit == crate::Ammx::None { 0 } else { n / 16 };
    if turns > 0 {
        // SAFETY: turns of 16 pixels, inside both, by the unit the core has.
        unsafe {
            if unit == crate::Ammx::Bits128 {
                m2soft_fog_add128(row.as_mut_ptr(), adds.as_ptr(), turns as u32);
            } else {
                m2soft_fog_add(row.as_mut_ptr(), adds.as_ptr(), turns as u32);
            }
        }
    }
    for (p, &a) in row[turns * 16..n].iter_mut().zip(&adds[turns * 16..n]) {
        *p = p.wrapping_add(a);
    }
}

/// The fog's row add by the unit in use against the plain sum, for `glowtest check`: rows that
/// differ, and the cycles of 480 rows of 640 pixels.
pub fn check_add() -> (u32, u32) {
    let mut seed = 0x2468_1357u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as u16
    };
    let mut wrong = 0;
    for lead in 0..16 {
        for n in [0usize, 1, 15, 16, 17, 40, 640] {
            let base: Vec<u16> = (0..n + 64).map(|_| next()).collect();
            let adds: Vec<u16> = (0..n + lead).map(|_| next()).collect();
            let mut got = base.clone();
            add_row(&mut got[16 + lead..16 + lead + n], &adds[lead..]);
            let right = got.iter().zip(&base).enumerate().all(|(i, (&g, &b))| {
                let k = i.wrapping_sub(16 + lead);
                g == if k < n {
                    b.wrapping_add(adds[lead + k])
                } else {
                    b
                }
            });
            wrong += u32::from(!right);
        }
    }
    let (mut px, adds) = (vec![0u16; 640 * 480], vec![1u16; 640]);
    let t = crate::cycle_count();
    for row in px.as_chunks_mut::<640>().0 {
        add_row(row, &adds);
    }
    (wrong, crate::cycle_count().wrapping_sub(t))
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    /// [`raster_tri`] for corners at `a`, `b`, `c`: each a `fast::Vtx` (clip w at 12, screen x,
    /// y at 16, 20).
    pub fn m2soft_fog_raster(a: *const f32, b: *const f32, c: *const f32);
    fn m2soft_fog_add(px: *mut u16, adds: *const u16, turns: u32);
    fn m2soft_fog_add128(px: *mut u16, adds: *const u16, turns: u32);
    fn m2soft_fog_expand(row: *mut u16, cells: *const u32, n: u32);
}

// AMMX by hand (the assembler has no 68080 opcodes); encodings from the PRM:
//   load (a0)+,dN                     $FE18 $0N01       (vea (a0)+; d N; op $01)
//   paddw (a2)+,dN,dN                 $FE1A $NN11       (vea (a2)+; b N, d N)
//   store dN,(a1)+                    $FE19 $N004
// A turn: 16 pixels, the four loads first so that no instruction waits for the one before.
// On the 128-bit cores (words as in ApolloKnowledgeBase core/cpu-68080/prm/ammx):
//   vloadm (a0)+,v0-v1                $FE18 $0143
//   vadd.w (a2)+,vN,vN                $FE1A $NN51
//   vstorem v0-v1,(a1)+               $FE19 $0145
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2soft_fog_add",
    "m2soft_fog_add:",
    "    movem.l %d3-%d6/%a2,-(%sp)",
    "    move.l 24(%sp),%a0",
    "    move.l 28(%sp),%a2",
    "    move.l 32(%sp),%d0",
    "    move.l %a0,%a1",
    "1:",
    "    .short 0xfe18,0x0301",
    "    .short 0xfe18,0x0401",
    "    .short 0xfe18,0x0501",
    "    .short 0xfe18,0x0601",
    "    .short 0xfe1a,0x3311",
    "    .short 0xfe1a,0x4411",
    "    .short 0xfe1a,0x5511",
    "    .short 0xfe1a,0x6611",
    "    .short 0xfe19,0x3004",
    "    .short 0xfe19,0x4004",
    "    .short 0xfe19,0x5004",
    "    .short 0xfe19,0x6004",
    "    subq.l #1,%d0",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d3-%d6/%a2",
    "    rts",
    ".globl m2soft_fog_add128",
    "m2soft_fog_add128:",
    "    move.l %a2,-(%sp)",
    "    move.l 8(%sp),%a0",
    "    move.l 12(%sp),%a2",
    "    move.l 16(%sp),%d0",
    "    move.l %a0,%a1",
    "1:",
    "    .short 0xfe18,0x0143",
    "    .short 0xfe1a,0x0051",
    "    .short 0xfe1a,0x1151",
    "    .short 0xfe19,0x0145",
    "    subq.l #1,%d0",
    "    bne.s 1b",
    "    move.l (%sp)+,%a2",
    "    rts",
    // Each entry's low word four times: two long writes of add | add.
    ".globl m2soft_fog_expand",
    "m2soft_fog_expand:",
    "    move.l %d2,-(%sp)",
    "    move.l 8(%sp),%a1",
    "    move.l 12(%sp),%a0",
    "    move.l 16(%sp),%d0",
    "1:  move.l (%a0)+,%d1",
    "    move.w %d1,%d2",
    "    swap %d2",
    "    move.w %d1,%d2",
    "    move.l %d2,(%a1)+",
    "    move.l %d2,(%a1)+",
    "    subq.l #1,%d0",
    "    bne.s 1b",
    "    move.l (%sp)+,%d2",
    "    rts",
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_factor_is_the_clients() {
        let fog = Fog::new([52428; 3], 0.00003).unwrap();
        // The client: exp(-d * 512 * clip z), clip z = 360 / 359.5 * (w - 0.5).
        let w = 20.0f32;
        let z = 360.0 / 359.5 * (w - 0.5);
        assert!((fog.factor(w) - (-0.00003f32 * 512.0 * z).exp()).abs() < 1e-6);
        assert_eq!(fog.factor(0.1), 1.0);
    }

    #[test]
    fn darkened_plus_added_is_the_mix_on_average() {
        // Over every 5-bit red: Maggie's floor(c * light) plus the add (saturating) is within
        // half a step of the exact mix c f + F (1 - f) on average (the add is whole steps).
        for color in [[0u16; 3], [65535; 3], [52428, 30000, 65535]] {
            let fog = Fog::new(color, 0.0002).unwrap();
            let fr = f32::from(color[0]) / 65535.0 * 31.0;
            for w in [1.0f32, 5.0, 20.0, 60.0, 200.0] {
                let f = fog.factor(w);
                let e = fog.at_w(w);
                let (light, add) = ((e >> 16) as u16, e as u16);
                let (mut got, mut want) = (0.0f32, 0.0f32);
                for c in 0..32u16 {
                    let d = mul565(c << 11, light) >> 11;
                    got += f32::from((d + (add >> 11)).min(31));
                    want += (f32::from(c) * f + fr * (1.0 - f)).min(31.0);
                }
                let err = (got - want) / 32.0;
                assert!(err.abs() <= 0.5, "{color:?} w {w}: {err}");
            }
        }
    }

    #[test]
    fn keys_and_depths_find_the_same_entry() {
        let fog = Fog::new([40000; 3], 0.00005).unwrap();
        for w in [0.2f32, 0.5, 3.0, 17.25, 40.0, 300.0] {
            let b = w.to_bits();
            // far_first_key for a positive w.
            let key = !(b | 0x8000_0000);
            assert_eq!(fog.at_key(key), fog.at_w(w), "{w}");
        }
        // Nearer: less fog (more light, less added).
        assert!(fog.at_w(5.0) >> 16 > fog.at_w(30.0) >> 16);
    }

    #[test]
    fn darkened_plus_added_never_carries() {
        // Any texel, any depth, any fog colour: floor(c * light) plus the entry's add stays
        // inside each field, so adding two pixels at a time in one 32-bit add is exact.
        for color in [
            [0u16; 3],
            [65535; 3],
            [52428, 30000, 65535],
            [65535, 0, 12000],
        ] {
            let fog = Fog::new(color, 0.0002).unwrap();
            for e in fog.table.iter().copied() {
                let (light, add) = ((e >> 16) as u16, e as u16);
                for c in [0xffffu16, 0xf800, 0x07e0, 0x001f, 0x7bef, 0] {
                    let d = mul565(c, light);
                    let (r, g, b) = (
                        u32::from(d >> 11) + u32::from(add >> 11),
                        u32::from((d >> 5) & 63) + u32::from((add >> 5) & 63),
                        u32::from(d & 31) + u32::from(add & 31),
                    );
                    assert!(r <= 31 && g <= 63 && b <= 31, "{color:?} {e:08x} {c:04x}");
                }
            }
        }
    }

    #[test]
    fn a_sliver_keeps_its_corners_depth() {
        let fog = Fog::new([65535; 3], 0.0001).unwrap();
        let mut frame = Frame16::new(640, 416);
        let mut pass = FogPass::new(640, 416);
        pass.begin(&fog, &mut frame);
        // From cr01 (a cell at its edge went to the table's far end). Nearly in a line (the plane's slopes clamp), all at depths 11.5-12.7: no cell may get
        // a depth outside that.
        raster_tri(
            611.6, 401.6, 11.58, 575.6, 338.8, 12.71, 571.2, 331.2, 11.54,
        );
        raster_tri(0.0, 0.0, 11.58, 3.0, 63.0, 12.71, 6.0, 0.5, 11.54);
        let (lo, hi) = (fog.at_w(12.8) >> 16, fog.at_w(11.4) >> 16);
        // SAFETY: the map is the pass's, 160x104 cells.
        let st = state();
        let cells = unsafe { core::slice::from_raw_parts((*st).map, 160 * 104) };
        let near = fog.table[0];
        for &e in cells.iter().filter(|&&e| e != near) {
            assert!(
                (lo..=hi).contains(&(e >> 16)),
                "{:#x} outside {lo:#x}..{hi:#x}",
                e >> 16
            );
        }
        end();
    }

    #[test]
    fn the_map_gives_spans_their_light_and_the_pass_their_colour() {
        let fog = Fog::new([65535; 3], 0.0001).unwrap();
        let mut frame = Frame16::new(16, 8);
        let mut pass = FogPass::new(16, 8);
        pass.begin(&fog, &mut frame);
        // One flat triangle over the whole frame at depth 20, and one beyond it at 40 drawn
        // first: the nearer one wins.
        raster_tri(-50.0, -50.0, 40.0, -50.0, 100.0, 40.0, 100.0, -50.0, 40.0);
        raster_tri(-50.0, -50.0, 20.0, -50.0, 100.0, 20.0, 100.0, -50.0, 20.0);
        // A back face (the other winding) is skipped.
        raster_tri(-50.0, -50.0, 5.0, 100.0, -50.0, 5.0, -50.0, 100.0, 5.0);
        let e = fog.at_w(20.0);
        let (light, add) = ((e >> 16) as u16, e as u16);
        let p = frame.pixels_mut().as_mut_ptr();
        // A span drawn by the CPU over pixels 17..21 (row 1).
        for k in 17..21 {
            frame.pixels_mut()[k] = 0x1234;
        }
        // SAFETY: inside the frame.
        unsafe { cpu_span(p.add(17), 4) };
        assert_eq!(super::light(), light);
        pass.apply(&mut frame);
        end();
        let px = frame.pixels();
        assert_eq!(px[17], mul565(0x1234, light) + add);
        assert_eq!(px[0], add);
        assert_eq!(px[127], add);
        assert!(!on());
        assert_eq!(super::light(), 0xffff);
    }

    #[test]
    fn a_sprite_covers_the_ground_s_fog_for_one_frame() {
        let fog = Fog::new([0x8000; 3], 1.0 / 20_000.0).unwrap();
        let mut frame = Frame16::new(32, 16);
        let mut pass = FogPass::new(32, 16);
        pass.begin(&fog, &mut frame);
        let (far, near) = (fog.at_w(60.0), fog.at_w(10.0));
        pass.map.fill(far);
        pass.start_sprites();
        set_w(10.0);
        // Pixels 5..19 by 4..12: the middles of columns 1 to 3 (6, 10, 14) and 4 (18), rows 1, 2.
        cover((5, 19), (4, 12), |x, _| x != 10);
        let covered: Vec<usize> = (0..32).filter(|&i| pass.map[i] == near).collect();
        assert_eq!(covered, [9, 11, 12, 17, 19, 20]);
        // Hardly nearer than what is there: left alone.
        set_w(9.9);
        cover((0, 32), (4, 8), |_, _| true);
        assert_eq!(pass.map[9], near);
        pass.apply(&mut frame);
        assert!(pass.map.iter().all(|&e| e == far));
        end();
    }

    #[test]
    fn the_map_is_kept_while_the_view_is_unchanged() {
        let fog = Fog::new([65535; 3], 0.0001).unwrap();
        let mut frame = Frame16::new(16, 8);
        let mut pass = FogPass::new(16, 8);
        let (a, mut b) = ([[1.0f32; 4]; 4], [[1.0f32; 4]; 4]);
        pass.begin_view(&fog, &mut frame, &a);
        assert!(needs_raster());
        raster_tri(-50.0, -50.0, 20.0, -50.0, 100.0, 20.0, 100.0, -50.0, 20.0);
        let kept = pass.map.clone();
        end();
        // The same view: nothing to rasterise, the map as it was.
        pass.begin_view(&fog, &mut frame, &a);
        assert!(!needs_raster());
        assert_eq!(pass.map, kept);
        end();
        // Another view: cleared and rasterised again.
        b[3][0] = 2.0;
        pass.begin_view(&fog, &mut frame, &b);
        assert!(needs_raster());
        assert_ne!(pass.map, kept);
        end();
        // Kept off: every frame rasterised.
        pass.set_keep(false);
        pass.begin_view(&fog, &mut frame, &b);
        assert!(needs_raster());
        end();
    }
}
