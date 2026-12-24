//! The overhead map on the V4: mandrake-hud's `Minimap` (the client's, with its visibility, blips
//! and fade) supplies the map bitmap and its frame; here the bitmap is turned into RGB565 when it
//! changes and blended over each frame by the CPU, scaled to its window by the nearest pixel.

use m2soft::fast::{Frame16, rgb565};
use mandrake_hud::minimap::{Minimap, OutlineView};
use mandrake_sprites::world_view::{MinimapView, WorldView};
use mandrake_tag::Rect;

use crate::overlay::fill;

pub struct Map {
    pub mm: Minimap,
    /// The map view of the last tick (`after_tick`), reused for the frames until the next.
    tick_view: Option<MinimapView>,
    blip_tick: Option<u32>,
    /// Counts the ticks the explored cells changed: the map skips a rebuild that would find
    /// them, and its window, as at the last (`OverheadMap::explored_rev`).
    explored_rev: u64,
    /// The animator's `Visibility::explored_rev` when its explored cells were last copied.
    seen_rev: Option<u64>,
    key: Option<(u64, bool, i32, i32)>,
    /// RGB565 per bitmap pixel; `None` where the bitmap is empty (index 0).
    pixels: Vec<Option<u16>>,
    scaled: Scaled,
}

/// The bitmap scaled to its window and premultiplied by its alpha, as runs of non-empty pixels;
/// rebuilt when the bitmap, the window's size or the alpha changes (the alpha only while the map
/// fades).
#[derive(Default)]
struct Scaled {
    key: Option<(u64, bool, i32, i32, i32, i32, u32)>,
    /// (row, first column, index of its first pixel in `px`, length) in window coordinates.
    runs: Vec<(i32, i32, usize, usize)>,
    /// Each channel times alpha/32, spread out as `blend` does (`0x07E0F81F` fields); the plain
    /// RGB565 colour when the map is opaque.
    px: Vec<u32>,
}

const SPREAD: u32 = 0x07E0_F81F;

fn spread(c: u16) -> u32 {
    (u32::from(c) | u32::from(c) << 16) & SPREAD
}

impl Map {
    pub fn new(mut mm: Minimap) -> Self {
        // The explored overlay's rebuild (every 15 ticks, about 16,000 cell lookups) spread over
        // a few frames instead of one: the map changes when it is complete.
        mm.map.rebuild_rows = 24;
        Map {
            mm,
            tick_view: None,
            blip_tick: None,
            explored_rev: 0,
            seen_rev: None,
            key: None,
            pixels: Vec::new(),
            scaled: Scaled::default(),
        }
    }

    /// After each tick: the team visibility the map reveals from. The client updates the map's
    /// own `Visibility` before each tick (`Minimap::before_tick`); the unit animator keeps an
    /// identical one up from the same monsters at the same time (checked tick by tick on cr01),
    /// so the map takes the parts it reads from there instead of computing them again. The map
    /// view then needs only the blip rules.
    pub fn after_tick(
        &mut self,
        sim: &m2replay::Simulation,
        seen: &mandrake_sprites::visibility::Visibility,
    ) {
        let vis = &mut self.mm.vis;
        vis.visible.clone_from(&seen.visible);
        if self.seen_rev != Some(seen.explored_rev()) || vis.explored.len() != seen.explored.len() {
            self.seen_rev = Some(seen.explored_rev());
            if vis.explored != seen.explored {
                vis.explored.clone_from(&seen.explored);
                self.explored_rev += 1;
            }
        }
        self.mm.map.explored_rev = Some(self.explored_rev);
        vis.center = seen.center;
        let world = &sim.engine;
        self.tick_view = Some(MinimapView {
            visibility: Vec::new(),
            rules: mandrake_sprites::drawn_world::game_blip_rules(world),
            local_team: mandrake_sprites::visibility::local_team(world),
            game_options: world.game_options,
        });
    }

    /// Each frame: the fade, the bitmap (every 15 ticks) and the blips (once a tick). The map
    /// reads only the tick, the blip rules and the blips, so the tick's view is reused and the
    /// blips are made only when the tick has moved.
    /// `blips` are the frame's drawn world's (`blip_monsters` of the same tick), copied only when
    /// the tick has moved.
    pub fn update(
        &mut self,
        sim: &m2replay::Simulation,
        blips: &[mandrake_sprites::visibility::BlipMonster],
        size: (i32, i32),
    ) {
        let tick = sim.current_tick;
        let blips = if self.blip_tick != Some(tick) {
            self.blip_tick = Some(tick);
            blips.to_vec()
        } else {
            Vec::new()
        };
        let world = WorldView {
            tick,
            minimap: self.tick_view.take(),
            blips,
            ..WorldView::default()
        };
        let local = mandrake_sprites::media::local_time(tick);
        self.mm.update(&world, local, size);
        self.tick_view = world.minimap;
    }

    /// Blends the map, its blips and the camera's outline over the frame. `view` is the world's
    /// frame between the bars; `from`/`to` the camera's eye and target in world units.
    pub fn draw(&mut self, frame: &mut Frame16, view: Rect, from: (i32, i32), to: (i32, i32)) {
        let map = &self.mm.map;
        if !map.drawn() {
            return;
        }
        let key = (map.overlay_rev, map.team_mode, map.overlay_w, map.overlay_h);
        if self.key != Some(key) {
            self.key = Some(key);
            let shading = &map.table().shading;
            self.pixels = map
                .overlay
                .iter()
                .map(|&i| {
                    (i != 0).then(|| {
                        let c = shading.get(usize::from(i)).copied().unwrap_or(0);
                        rgb565((c >> 16) as u8, (c >> 8) as u8, c as u8)
                    })
                })
                .collect();
        }
        let outline = OutlineView {
            from,
            to,
            polygon: Vec::new(),
        };
        let Some(f) = map.draws(&outline, (view.left, view.top)) else {
            return;
        };
        let (fw, fh) = (frame.width as i32, frame.screen_height() as i32);
        let dst = frame.screen_pixels_mut();
        let a = u32::from(f.map_alpha) * 32 / 255;
        let (ow, oh) = (map.overlay_w, map.overlay_h);
        let [dx, dy, dw, dh] = f.dst;
        let skey = (map.overlay_rev, map.team_mode, ow, oh, dw, dh, a);
        if self.scaled.key != Some(skey) {
            self.scaled.key = Some(skey);
            self.scaled.runs.clear();
            self.scaled.px.clear();
            if a > 0 && ow > 0 && oh > 0 && dw > 0 && dh > 0 {
                let (stx, sty) = ((ow << 16) / dw, (oh << 16) / dh);
                for y in 0..dh {
                    let sy = ((y * sty) >> 16) as usize;
                    let src = &self.pixels[sy * ow as usize..][..ow as usize];
                    let mut run: Option<(i32, usize)> = None;
                    for x in 0..dw {
                        match src[((x * stx) >> 16) as usize] {
                            Some(c) => {
                                if run.is_none() {
                                    run = Some((x, self.scaled.px.len()));
                                }
                                self.scaled.px.push(if a >= 32 {
                                    u32::from(c)
                                } else {
                                    ((spread(c) * a) >> 5) & SPREAD
                                });
                            }
                            None => {
                                if let Some((x0, at)) = run.take() {
                                    self.scaled
                                        .runs
                                        .push((y, x0, at, self.scaled.px.len() - at));
                                }
                            }
                        }
                    }
                    if let Some((x0, at)) = run {
                        self.scaled
                            .runs
                            .push((y, x0, at, self.scaled.px.len() - at));
                    }
                }
            }
        }
        let keep = 32 - a.min(32);
        for &(row, x0, at, n) in &self.scaled.runs {
            let y = dy + row;
            if !(0..fh).contains(&y) {
                continue;
            }
            let (xa, xb) = ((dx + x0).max(0), (dx + x0 + n as i32).min(fw));
            if xa >= xb {
                continue;
            }
            let src = &self.scaled.px[at + (xa - dx - x0) as usize..][..(xb - xa) as usize];
            let out = &mut dst[(y * fw + xa) as usize..][..(xb - xa) as usize];
            if keep == 0 {
                for (p, &c) in out.iter_mut().zip(src) {
                    *p = c as u16;
                }
            } else {
                blend(out, src, keep);
            }
        }
        let fa = u32::from(f.fill_alpha) * 32 / 255;
        for b in &f.fills {
            let [x, y, w, h] = b.rect;
            let r = Rect {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            let c = rgb565(b.color[0], b.color[1], b.color[2]);
            fill(dst, (fw, fh), r, c, fa);
        }
    }
}

/// `out = out * keep / 32 + src` per pixel, `src` already scaled and spread.
#[cfg(not(target_arch = "m68k"))]
fn blend(out: &mut [u16], src: &[u32], keep: u32) {
    for (p, &c) in out.iter_mut().zip(src) {
        let r = (((spread(*p) * keep) >> 5) & SPREAD) + c;
        *p = (r | r >> 16) as u16;
    }
}

#[cfg(target_arch = "m68k")]
fn blend(out: &mut [u16], src: &[u32], keep: u32) {
    let n = out.len().min(src.len());
    if n > 0 {
        // SAFETY: the kernel reads `n` u32s from `src` and rewrites `n` u16s of `out`.
        unsafe { m2view_map_blend(out.as_mut_ptr(), src.as_ptr(), n as u32, keep) };
    }
}

#[cfg(target_arch = "m68k")]
unsafe extern "C" {
    fn m2view_map_blend(out: *mut u16, src: *const u32, n: u32, keep: u32);
}

// The same arithmetic as the Rust loop, with everything in registers: gcc spilled the loop's
// end to the stack and spread each pixel with a multiply.
#[cfg(target_arch = "m68k")]
core::arch::global_asm!(
    ".text",
    ".even",
    ".globl m2view_map_blend",
    "m2view_map_blend:",
    "    movem.l %d2-%d4,-(%sp)",
    "    move.l 16(%sp),%a0",
    "    move.l 20(%sp),%a1",
    "    move.l 24(%sp),%d4",
    "    move.l 28(%sp),%d3",
    "    move.l #0x07e0f81f,%d2",
    "1:",
    "    moveq #0,%d0",
    "    move.w (%a0),%d0",
    "    move.l %d0,%d1",
    "    swap %d1",
    "    or.l %d1,%d0",
    "    and.l %d2,%d0",
    "    mulu.l %d3,%d0",
    "    lsr.l #5,%d0",
    "    and.l %d2,%d0",
    "    add.l (%a1)+,%d0",
    "    move.l %d0,%d1",
    "    swap %d1",
    "    or.w %d1,%d0",
    "    move.w %d0,(%a0)+",
    "    subq.l #1,%d4",
    "    bne.s 1b",
    "    movem.l (%sp)+,%d2-%d4",
    "    rts",
);
