//! The overhead map on the V4: mandrake-hud's `Minimap` (the client's, with its visibility, blips
//! and fade) supplies the map bitmap and its frame; here the bitmap is turned into RGB565 when it
//! changes and blended over each frame by the CPU, scaled to its window by the nearest pixel.

use m2soft::fast::{Frame16, rgb565};
use mandrake_hud::minimap::{Minimap, OutlineView};
use mandrake_sprites::world_view::{MinimapView, WorldView};
use mandrake_tag::Rect;

use crate::overlay::{blend, fill};

pub struct Map {
    pub mm: Minimap,
    /// The map view of the last tick (`before_tick`), reused for the frames until the next.
    tick_view: Option<MinimapView>,
    blip_tick: Option<u32>,
    key: Option<(u64, bool, i32, i32)>,
    /// RGB565 per bitmap pixel; `None` where the bitmap is empty (index 0).
    pixels: Vec<Option<u16>>,
}

impl Map {
    pub fn new(mm: Minimap) -> Self {
        Map {
            mm,
            tick_view: None,
            blip_tick: None,
            key: None,
            pixels: Vec::new(),
        }
    }

    /// Before each tick, as the client: the visibility the map reveals from.
    pub fn before_tick(&mut self, sim: &m2replay::Simulation) {
        self.tick_view = mandrake_sprites::drawn_world::minimap_view(sim);
        self.mm
            .before_tick(sim.current_tick, self.tick_view.as_ref());
    }

    /// Each frame: the fade, the bitmap (every 15 ticks) and the blips (once a tick). The map
    /// reads only the tick, the blip rules and the blips, so the tick's view is reused and the
    /// blips are made only when the tick has moved.
    pub fn update(&mut self, sim: &m2replay::Simulation, size: (i32, i32)) {
        let tick = sim.current_tick;
        let blips = if self.blip_tick != Some(tick) {
            self.blip_tick = Some(tick);
            mandrake_sprites::drawn_world::blip_monsters(&sim.engine)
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
        if a > 0 && ow > 0 && oh > 0 && dw > 0 && dh > 0 {
            // 16.16 steps through the bitmap: no divide per pixel.
            let (stx, sty) = ((ow << 16) / dw, (oh << 16) / dh);
            let (x0, x1) = (dx.max(0), (dx + dw).min(fw));
            for y in dy.max(0)..(dy + dh).min(fh) {
                let sy = (((y - dy) * sty) >> 16) as usize;
                let src = &self.pixels[sy * ow as usize..][..ow as usize];
                let row = &mut dst[(y * fw) as usize..][..fw as usize];
                let mut sx = (x0 - dx) * stx;
                for p in &mut row[x0 as usize..x1.max(x0) as usize] {
                    if let Some(c) = src[(sx >> 16) as usize] {
                        *p = if a >= 32 { c } else { blend(*p, c, a) };
                    }
                    sx += stx;
                }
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
