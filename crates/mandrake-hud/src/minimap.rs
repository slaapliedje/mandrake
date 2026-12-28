use mandrake_view::interface_bitmap::InterfaceArt;

use mandrake_sprites::world_view::{MinimapStart, MinimapView, WorldView};

// Visibility and blips moved to mandrake-sprites (shared with the Apollo V4 port).
pub use mandrake_sprites::visibility::*;

/// 0..=255 from the engine's 16-bit transparency (0 opaque), as the client renderer's.
pub fn transparency_alpha(transparency: u16) -> u8 {
    ((0xffff - transparency as u32) >> 8) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapState {
    Hidden,
    FadingIn,
    Shown,
    FadingOut,
}

impl MapState {
    /// The engine's number for the state, which map actions read (`overhead_map_state`).
    pub fn engine_state(self) -> i16 {
        match self {
            MapState::Hidden => 0,
            MapState::FadingIn => 1,
            MapState::Shown => 2,
            MapState::FadingOut => 3,
        }
    }
}

pub fn fade_transparency(state: MapState, count: i32) -> (u16, u16) {
    let map = |c: i32| (c.wrapping_mul(0xbfff) / 15) as u16;
    let line = |c: i32| c.wrapping_mul(0x1111) as u16;
    match state {
        MapState::Hidden => (0xffff, 0xffff),
        MapState::Shown => (0x4000, 0),
        MapState::FadingIn => (!map(count), !line(count)),
        MapState::FadingOut => (map(count).wrapping_add(0x4000), line(count)),
    }
}

pub fn centring_offset(w: i32, h: i32, x: (i16, i16), y: (i16, i16)) -> (i16, i16) {
    let dx = x.1 as i32 - x.0 as i32;
    let dy = y.1 as i32 - y.0 as i32;
    (
        (((w - dx) >> 1) - (x.0 as u16) as i32) as i16,
        (((h - dy) >> 1) - y.0 as i32) as i16,
    )
}

pub const CORNER_ROWS: [usize; 4] = [4, 2, 1, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fill {
    pub rect: [i32; 4],
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct MinimapFrame {
    pub dst: [i32; 4],
    pub map_alpha: u8,
    pub fills: Vec<Fill>,
    pub fill_alpha: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutlineView {
    pub from: (i32, i32),
    pub to: (i32, i32),
    pub polygon: Vec<[i32; 2]>,
}

#[derive(Clone, Copy)]
pub struct MapSight<'a> {
    pub center: (i16, i16),
    pub explored: &'a dyn Fn(i32, i32) -> bool,
}

pub struct OverheadMap {
    pub map: Vec<u8>,
    pub map_w: i32,
    pub map_h: i32,
    pub window: (i32, i32),
    pub explored_only: bool,
    pub tables: [BlipTable; 2],
    pub team_mode: bool,
    pub overlay: Vec<u8>,
    pub overlay_w: i32,
    pub overlay_h: i32,
    pub mesh: (i32, i32),
    pub state: MapState,
    pub count: i32,
    pub transparency: (u16, u16),
    pub zoom: f32,
    pub screen: (i32, i32),
    pub relative_zoom: f32,
    pub offset: (i16, i16),
    pub scroll: (i16, i16),
    pub stamp_local: i32,
    pub stamp_tick: i32,
    pub rect: [i32; 4],
    pub view_drop: i32,
    pub scaled: (i32, i32),
    pub blips: Vec<(i32, i16, (i32, i32))>,
    pub blip_tick: i32,
    pub true_color_map: Option<Vec<u8>>,
    pub press: u8,
    pub resizing: bool,
    pub resize_anchor_y: i16,
    pub resize_start_top: i16,
    pub last_frame: Option<(i32, i32)>,
    pub overlay_rev: u64,
    /// Rows of the explored overlay rebuilt per update; 0 rebuilds it whole when due, as the
    /// original does. A slow machine spreads the rebuild over a few frames instead.
    pub rebuild_rows: i32,
    pub rebuild_job: Option<RebuildJob>,
    /// A revision of the explored cells, from a caller that counts their changes; None (the
    /// default) rebuilds whenever due, as the original does. With it, a due rebuild whose
    /// revision and window match the last one's is skipped: it would give the same overlay.
    pub explored_rev: Option<u64>,
    /// The revision and window (scroll and size) of the last rebuild begun.
    last_rebuild: Option<(u64, i32, i32, i32, i32)>,
}

/// A rebuild of the explored overlay in progress (see `OverheadMap::rebuild_rows`).
#[derive(Debug, Clone, Copy)]
pub struct RebuildJob {
    sx: i32,
    sy: i32,
    copy_w: i32,
    copy_h: i32,
    step_x: i32,
    step_y: i32,
    row: i32,
    bbox: (i16, i16, i16, i16),
    changed: bool,
}

const MIN_ZOOM: f32 = 0.5;

pub fn map_window(screen_w: i32, screen_h: i32) -> (i32, i32) {
    let w = match screen_w {
        ..=0x320 => 0x80,
        0x321..=0x500 => 0x100,
        0x501..=0x690 => 0x180,
        _ => 0x200,
    };
    let h = match screen_h {
        ..=0x280 => 0x80,
        0x281..=0x438 => 0x100,
        0x439..=0x578 => 0x180,
        _ => 0x200,
    };
    (w, h)
}

pub const MESH_FLAG_EXPLORED_MAP: u32 = 0x8_0000;
pub const MESH_FLAG_UNCLAMPED_WINDOW: u32 = 0x800_0000;

impl OverheadMap {
    pub fn new(
        art: &InterfaceArt,
        mesh: (i32, i32),
        mesh_flags: u32,
        screen: (i32, i32),
        team_colors: &[[u16; 3]],
        team_mode: bool,
    ) -> Option<Self> {
        let (bitmap, _) = art.bitmap(0, 0, 0)?;
        let (map_w, map_h) = (bitmap.width, bitmap.height);
        if map_w < 8 || map_h < 8 || map_w > 0x1000 || map_h > 0x1000 || mesh.0 <= 0 || mesh.1 <= 0
        {
            return None;
        }
        let mut map: Vec<u8> = bitmap
            .pixels
            .iter()
            .map(|p| p.map_or(0, |(i, _)| i))
            .collect();
        let mut colors = art.coll.color_table.clone();
        let tables = [
            free_blip_colors(&mut map, &mut colors, None),
            free_blip_colors(&mut map, &mut colors, Some(team_colors)),
        ];
        Some(Self::from_map(
            map, map_w, map_h, tables, mesh, mesh_flags, screen, team_mode,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_map(
        map: Vec<u8>,
        map_w: i32,
        map_h: i32,
        tables: [BlipTable; 2],
        mesh: (i32, i32),
        mesh_flags: u32,
        screen: (i32, i32),
        team_mode: bool,
    ) -> Self {
        let explored_only = mesh_flags & MESH_FLAG_EXPLORED_MAP != 0;
        let mut window = map_window(screen.0, screen.1);
        let (mut ow, mut oh) = (map_w, map_h);
        if explored_only {
            if mesh_flags & MESH_FLAG_UNCLAMPED_WINDOW == 0 {
                ow = ow.min(window.0);
                oh = oh.min(window.1);
            }
            window = (ow, oh);
        }
        let mut m = Self {
            map,
            map_w,
            map_h,
            window,
            explored_only,
            tables,
            team_mode,
            overlay: vec![0; (ow * oh) as usize],
            overlay_w: ow,
            overlay_h: oh,
            mesh,
            state: MapState::Hidden,
            count: 0,
            transparency: (0xffff, 0xffff),
            zoom: 1.0,
            screen,
            relative_zoom: 1.0,
            offset: (0, 0),
            scroll: (0, 0),
            stamp_local: 0,
            stamp_tick: 0,
            rect: [0; 4],
            view_drop: 0,
            scaled: (0, 0),
            blips: Vec::new(),
            blip_tick: -1,
            true_color_map: None,
            press: 0,
            resizing: false,
            resize_anchor_y: 0,
            resize_start_top: 0,
            last_frame: None,
            overlay_rev: 0,
            rebuild_rows: 0,
            rebuild_job: None,
            explored_rev: None,
            last_rebuild: None,
        };
        m.set_zoom(m.base_scale() * m.relative_zoom);
        m
    }

    pub fn table(&self) -> &BlipTable {
        &self.tables[self.team_mode as usize]
    }

    pub fn base_scale(&self) -> f32 {
        let (w, h) = if self.explored_only {
            self.window
        } else {
            (self.map_w, self.map_h)
        };
        mandrake_tag::hud::minimap_base_scale(w, h, self.screen.0, self.screen.1)
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom;
        self.scaled = (
            (self.map_w as f32 * zoom) as i32,
            (self.map_h as f32 * zoom) as i32,
        );
        self.relative_zoom = zoom / self.base_scale();
    }

    pub fn rezoom(&mut self, screen: (i32, i32)) {
        self.screen = screen;
        self.last_frame = None;
        self.set_zoom(self.base_scale() * self.relative_zoom);
    }

    fn active(&self) -> bool {
        matches!(self.state, MapState::FadingIn | MapState::Shown)
    }

    fn clamp_zoom(&self, zoom: f32, (frame_w, frame_h): (i32, i32)) -> f32 {
        let fit = ((frame_w - 10) as f32 / self.overlay_w as f32)
            .min((frame_h - 10) as f32 / self.overlay_h as f32);
        let max_zoom = fit.max(MIN_ZOOM);
        if !zoom.is_finite() || zoom < MIN_ZOOM {
            MIN_ZOOM
        } else {
            zoom.min(max_zoom)
        }
    }

    fn update_rect(&mut self, frame_w: i32) {
        let pos = (
            (self.offset.0 as f32 * self.zoom) as i32 as i16 as i32,
            (self.offset.1 as f32 * self.zoom) as i32 as i16 as i32,
        );
        let (dw, dh) = if self.explored_only {
            (
                (self.window.0 as f32 * self.zoom) as i32,
                (self.window.1 as f32 * self.zoom) as i32,
            )
        } else {
            self.scaled
        };
        let left = pos.0 + frame_w - 5 - dw;
        let top = pos.1 + 5 + self.view_drop;
        self.rect = [top, left, top + dh, left + dw];
    }

    fn apply_clamped_zoom(&mut self, zoom: f32) {
        let clamped = match self.last_frame {
            Some(frame) => self.clamp_zoom(zoom, frame),
            None => {
                if self.screen.0 > 10 && self.screen.1 > 10 {
                    self.clamp_zoom(zoom, self.screen)
                } else if !zoom.is_finite() || zoom < MIN_ZOOM {
                    MIN_ZOOM
                } else {
                    zoom
                }
            }
        };
        self.set_zoom(clamped);
        if let Some((frame_w, _)) = self.last_frame {
            self.update_rect(frame_w);
        }
    }

    fn hit_pixel(&self, px: i32, py: i32) -> Option<(i32, i32)> {
        if !self.active() || !self.zoom.is_finite() || self.zoom <= 0.0 {
            return None;
        }
        let [top, left, bottom, right] = self.rect;
        if px < left || px >= right || py < top || py >= bottom {
            return None;
        }
        let (mx, my) = self.overlay_pixel(px, py);
        if self.explored_only {
            if mx < 0 || my < 0 || mx >= self.overlay_w || my >= self.overlay_h {
                return None;
            }
            if self.overlay[(my * self.overlay_w + mx) as usize] == 0 {
                return None;
            }
        }
        Some((mx, my))
    }

    pub fn set_visible(&mut self, show: bool) {
        match (show, self.state) {
            (true, MapState::Hidden) => {
                self.state = MapState::FadingIn;
                self.count = 0;
                self.stamp_local = 0;
            }
            (true, MapState::FadingOut) => {
                self.state = MapState::FadingIn;
                self.count = 14 - self.count;
            }
            (false, MapState::Shown) => {
                self.state = MapState::FadingOut;
                self.count = 0;
            }
            (false, MapState::FadingIn) => {
                self.state = MapState::FadingOut;
                self.count = 14 - self.count;
            }
            _ => {}
        }
        self.transparency = fade_transparency(self.state, self.count);
        self.rect = [0; 4];
        if !show {
            self.press = 0;
            self.resizing = false;
        }
    }

    pub fn step_fade(&mut self, elapsed: i32) {
        self.count += elapsed;
        match self.state {
            MapState::FadingIn if self.count > 14 => self.state = MapState::Shown,
            MapState::FadingOut if self.count > 14 => self.state = MapState::Hidden,
            _ => {}
        }
        self.transparency = fade_transparency(self.state, self.count);
    }

    pub fn drawn(&self) -> bool {
        self.state != MapState::Hidden
    }

    #[cfg(test)]
    fn rebuild_with(&mut self, center: (i16, i16), explored: impl Fn(i32, i32) -> bool) {
        if let Some(mut job) = self.begin_rebuild(center) {
            self.rebuild_some_rows(&mut job, i32::MAX, &explored);
            self.finish_rebuild(&job);
        }
    }

    /// Starts a rebuild of the explored overlay: works out the window's scroll and returns the
    /// rows to do, or None when there are none (a map shown whole, or no map).
    fn begin_rebuild(&mut self, center: (i16, i16)) -> Option<RebuildJob> {
        if !self.explored_only {
            if self.overlay_rev == 0 {
                self.overlay.copy_from_slice(&self.map);
                self.overlay_rev = 1;
            }
            return None;
        }
        let (mw, mh) = self.mesh;
        let (map_w, map_h) = (self.map_w, self.map_h);
        if mw <= 0 || mh <= 0 || map_w <= 0 || map_h <= 0 {
            return None;
        }
        let (win_w, win_h) = self.window;
        let step_x = (mw << 16) / map_w;
        let step_y = (mh << 16) / map_h;
        let (cx, cy) = (center.0 as i32, center.1 as i32);
        let map_cx = (mw - cx) * map_w / mw;
        let map_cy = cy * map_h / mh;
        let half =
            |v: i32| ((v as i16 as i32 + ((v as i16 as u16 >> 15) as i32)) as i16 >> 1) as i32;
        let mut sx = ((map_cx - half(win_w)) as i16).max(0) as i32;
        let mut sy_raw = (map_cy - half(win_h)) as i16 as i32;
        let (mut copy_w, mut copy_h) = (win_w, win_h);
        if map_w < sx + win_w {
            sx = map_w - win_w;
            sy_raw = sy_raw.max(0);
            if map_h < sy_raw + win_h {
                sy_raw = map_h - win_h;
            }
            sy_raw = sy_raw.max(0);
            if map_w < sx + win_w {
                copy_w = map_w - sx;
            }
        } else if map_h < sy_raw + win_h {
            sy_raw = map_h - win_h;
        }
        let sy = (sy_raw as i16).max(0) as i32;
        if map_h < sy + copy_h {
            copy_h = map_h - sy;
        }
        self.scroll = (sx as i16, sy as i16);
        Some(RebuildJob {
            sx,
            sy,
            copy_w,
            copy_h,
            step_x,
            step_y,
            row: 0,
            bbox: (0x7fff, -0x8000, 0x7fff, -0x8000),
            changed: self.overlay_rev == 0,
        })
    }

    /// Rebuilds up to `rows` more rows of the job; true when all are done.
    fn rebuild_some_rows(
        &mut self,
        job: &mut RebuildJob,
        rows: i32,
        explored: &impl Fn(i32, i32) -> bool,
    ) -> bool {
        let (mw, _) = self.mesh;
        let map_w = self.map_w;
        let RebuildJob {
            sx,
            sy,
            copy_w,
            copy_h,
            step_x,
            step_y,
            ..
        } = *job;
        let (mut x0, mut x1, mut y0, mut y1) = job.bbox;
        let ow = self.overlay_w;
        let mut changed = job.changed;
        let end = copy_h.min(job.row.saturating_add(rows));
        let mut acc_y = step_y * (sy + job.row);
        for row in job.row..end {
            let cell_y = acc_y >> 16;
            let mut acc_x = (mw << 16) - 1 - sx * step_x;
            // A cell spans several bitmap pixels: ask once per cell along the row.
            let mut last: Option<(i32, bool)> = None;
            for x in 0..copy_w.max(0) {
                let cell_x = acc_x >> 16;
                let src = ((row + sy) * map_w + sx + x) as usize;
                let dst = (row * ow + x) as usize;
                let explored = match last {
                    Some((c, e)) if c == cell_x => e,
                    _ => {
                        let e = explored(cell_x, cell_y);
                        last = Some((cell_x, e));
                        e
                    }
                };
                if let (Some(d), true) = (self.overlay.get_mut(dst), explored) {
                    let px = self.map.get(src).copied().unwrap_or(0);
                    if *d != px {
                        *d = px;
                        changed = true;
                    }
                    let (xi, ri) = (x as i16, row as i16);
                    x0 = x0.min(xi);
                    x1 = x1.max(xi);
                    y0 = y0.min(ri);
                    y1 = y1.max(ri);
                } else if let Some(d) = self.overlay.get_mut(dst)
                    && *d != 0
                {
                    *d = 0;
                    changed = true;
                }
                acc_x -= step_x;
            }
            acc_y += step_y;
        }
        job.row = end.max(job.row);
        job.bbox = (x0, x1, y0, y1);
        job.changed = changed;
        job.row >= copy_h
    }

    /// Ends a rebuild: the rounded corners, the revision, the centring offset.
    fn finish_rebuild(&mut self, job: &RebuildJob) {
        let mut changed = job.changed;
        let (w, h) = (self.overlay_w as usize, self.overlay_h as usize);
        if w >= 8 && h >= 8 {
            for (k, &n) in CORNER_ROWS.iter().enumerate() {
                for (row, left) in [(k, 0), (h - 1 - k, 0), (k, w - n), (h - 1 - k, w - n)] {
                    for x in left..(left + n).min(w) {
                        if let Some(p) = self.overlay.get_mut(row * w + x)
                            && *p != 0
                        {
                            *p = 0;
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.overlay_rev += 1;
        }
        let (x0, x1, y0, y1) = job.bbox;
        self.offset = centring_offset(job.copy_w, job.copy_h, (x0, x1), (y0, y1));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        tick: i32,
        local: i32,
        frame_w: i32,
        frame_h: i32,
        monsters: &[BlipMonster],
        rules: &BlipRules,
        vis: &Visibility,
    ) {
        // Not through `update_with`'s `&dyn`: the rebuild asks for every bitmap pixel, and a
        // direct closure lets the lookup be inlined.
        self.update_sight(
            tick,
            local,
            (frame_w, frame_h),
            vis.center,
            |cell_x, cell_y| vis.is_explored(cell_x, cell_y),
            |m| m.update_blips(monsters, rules, vis),
        );
    }

    pub fn update_with(
        &mut self,
        tick: i32,
        local: i32,
        frame: (i32, i32),
        sight: MapSight<'_>,
        blips: impl FnOnce(&mut Self),
    ) -> bool {
        self.update_sight(tick, local, frame, sight.center, sight.explored, blips)
    }

    fn update_sight(
        &mut self,
        tick: i32,
        local: i32,
        (frame_w, frame_h): (i32, i32),
        center: (i16, i16),
        explored: impl Fn(i32, i32) -> bool,
        blips: impl FnOnce(&mut Self),
    ) -> bool {
        if !self.drawn() {
            return false;
        }
        self.last_frame = Some((frame_w, frame_h));
        self.set_zoom(self.clamp_zoom(self.zoom, (frame_w, frame_h)));
        if tick > self.blip_tick {
            blips(self);
            self.blips.sort_by_key(|b| b.1);
            self.blip_tick = tick;
        }
        let pos = (
            (self.offset.0 as f32 * self.zoom) as i32 as i16 as i32,
            (self.offset.1 as f32 * self.zoom) as i32 as i16 as i32,
        );
        let rebuilt =
            self.stamp_local == 0 || tick - self.stamp_tick > 15 || local - self.stamp_local > 15;
        if rebuilt {
            if local - self.stamp_local > 15 {
                self.stamp_local = local;
            }
            self.stamp_tick = tick;
            let job = self.begin_rebuild(center);
            let key = self
                .explored_rev
                .zip(job)
                .map(|(rev, j)| (rev, j.sx, j.sy, j.copy_w, j.copy_h));
            // Unchanged since the last rebuild began (a job still running keeps going).
            if key.is_none() || key != self.last_rebuild {
                self.last_rebuild = key;
                self.rebuild_job = job;
                if self.rebuild_rows <= 0
                    && let Some(mut job) = self.rebuild_job.take()
                {
                    self.rebuild_some_rows(&mut job, i32::MAX, &explored);
                    self.finish_rebuild(&job);
                }
            }
        }
        if let Some(mut job) = self.rebuild_job.take() {
            if self.rebuild_some_rows(&mut job, self.rebuild_rows, &explored) {
                self.finish_rebuild(&job);
            } else {
                self.rebuild_job = Some(job);
            }
        }
        let (dw, dh) = if self.explored_only {
            (
                (self.window.0 as f32 * self.zoom) as i32,
                (self.window.1 as f32 * self.zoom) as i32,
            )
        } else {
            self.scaled
        };
        let left = pos.0 + frame_w - 5 - dw;
        let top = pos.1 + 5 + self.view_drop;
        self.rect = [top, left, top + dh, left + dw];
        rebuilt
    }

    pub fn redraw(&mut self) {
        self.stamp_local = 0;
    }

    pub fn draws(&self, view: &OutlineView, frame_origin: (i32, i32)) -> Option<MinimapFrame> {
        self.draws_with(Some(view), frame_origin, OUTLINE_COLOR)
    }

    pub fn draws_with(
        &self,
        view: Option<&OutlineView>,
        frame_origin: (i32, i32),
        outline_color: [u8; 3],
    ) -> Option<MinimapFrame> {
        if !self.drawn() {
            return None;
        }
        let [top, left, bottom, right] = self.rect;
        let (dw, dh) = (right - left, bottom - top);
        let fill_alpha = transparency_alpha(self.transparency.1);
        let mut fills = Vec::new();
        for &(_, t, p) in &self.blips {
            let Some((x, y)) = self.blip_point(p) else {
                continue;
            };
            let Some(color) = self.table().color(t as usize) else {
                continue;
            };
            fills.push(Fill {
                rect: [
                    frame_origin.0 + left + x - 1,
                    frame_origin.1 + top + y - 1,
                    2,
                    2,
                ],
                color,
            });
        }
        for (a, b) in view.map_or_else(Vec::new, |v| self.outline_segments(v)) {
            for r in gl_line(a, b) {
                fills.push(Fill {
                    rect: [frame_origin.0 + r[0], frame_origin.1 + r[1], r[2], r[3]],
                    color: outline_color,
                });
            }
        }
        Some(MinimapFrame {
            dst: [frame_origin.0 + left, frame_origin.1 + top, dw, dh],
            map_alpha: transparency_alpha(self.transparency.0),
            fills,
            fill_alpha,
        })
    }

    fn update_blips(&mut self, monsters: &[BlipMonster], rules: &BlipRules, vis: &Visibility) {
        let visible = |x, y| vis.is_visible(x, y);
        self.blips = monsters
            .iter()
            .filter_map(|m| {
                let t = blip_type(m, rules, &visible);
                (t != -1).then_some((m.object, t, m.position))
            })
            .collect();
    }

    fn blip_point(&self, p: (i32, i32)) -> Option<(i32, i32)> {
        let (x, y) = self.map_point(p);
        let w = self.rect[3] - self.rect[1];
        let h = self.rect[2] - self.rect[0];
        ((x as u32) < w as u32 && (y as u32) < h as u32).then_some((x, y))
    }

    fn map_point(&self, p: (i32, i32)) -> (i32, i32) {
        let k = 1.0f32 / 512.0;
        let fx = (p.0 as f32 * k) / self.mesh.0 as f32;
        let fx = (1.0f32 - fx) * self.map_w as f32 - self.scroll.0 as f32;
        let fy = (p.1 as f32 * k) / self.mesh.1 as f32;
        let fy = fy * self.map_h as f32 - self.scroll.1 as f32;
        (
            (fx * self.zoom) as i32 as i16 as i32,
            (fy * self.zoom) as i32 as i16 as i32,
        )
    }

    /// The pixel for a place, where `order_point` takes it back to one.
    pub fn frame_point(&self, p: (i32, i32)) -> (i32, i32) {
        let (x, y) = self.map_point(p);
        (
            (x + self.rect[1]) as i16 as i32,
            (y + self.rect[0]) as i16 as i32,
        )
    }

    pub fn outline_segments(&self, view: &OutlineView) -> Vec<((i32, i32), (i32, i32))> {
        let a = self.frame_point(view.from);
        let b = self.frame_point(view.to);
        let mut out = vec![(a, b)];
        let dx = (view.to.0 - view.from.0) as f32;
        let dy = (view.to.1 - view.from.1) as f32;
        let len = ((dx * dx + dy * dy) as f64).sqrt();
        let k = (2560.0f64 / len) as f32;
        let t = 0.577_307_7f32;
        let (bx, by) = (view.to.0 as f32, view.to.1 as f32);
        let p1 = (
            (bx - (dx + -t * dy) * k) as i32,
            (by - (dy + t * dx) * k) as i32,
        );
        let p2 = (
            (bx - (dx - -t * dy) * k) as i32,
            (by - (dy - t * dx) * k) as i32,
        );
        out.push((self.frame_point(p1), b));
        out.push((self.frame_point(p2), b));
        let n = view.polygon.len();
        let pts: Vec<(i32, i32)> = view
            .polygon
            .iter()
            .map(|q| self.frame_point((q[0], q[1])))
            .collect();
        for i in 0..n {
            out.push((pts[i], pts[(i + 1) % n]));
        }
        out
    }

    pub fn click(&mut self, px: i32, py: i32, pressed: bool) -> Option<(i32, i32)> {
        if !self.drawn() {
            return None;
        }
        let [top, left, bottom, right] = self.rect;
        let inside = px >= left && px < right && py >= top && py < bottom;
        if pressed {
            self.press = 0;
        }
        let on_map = inside && {
            if self.explored_only {
                let (mx, my) = self.overlay_pixel(px, py);
                mx >= 0
                    && my >= 0
                    && mx < self.overlay_w
                    && my < self.overlay_h
                    && self.overlay[(my * self.overlay_w + mx) as usize] != 0
            } else {
                true
            }
        };
        match self.press {
            0 => self.press = if on_map { 2 } else { 1 },
            2 if !on_map && self.explored_only => return None,
            1 => return None,
            _ => {}
        }
        if self.press != 2 || !on_map {
            return None;
        }
        Some(self.world_point(px, py))
    }

    pub fn overlay_pixel(&self, px: i32, py: i32) -> (i32, i32) {
        let [top, left, _, _] = self.rect;
        (
            (((px - left) * self.window.0) as f32 / (self.window.0 as f32 * self.zoom)) as i32,
            (((py - top) * self.window.1) as f32 / (self.window.1 as f32 * self.zoom)) as i32,
        )
    }

    pub fn is_resizing(&self) -> bool {
        self.resizing
    }

    pub fn begin_resize(&mut self, px: i32, py: i32) -> bool {
        let Some((_, my)) = self.hit_pixel(px, py) else {
            return false;
        };
        self.resize_anchor_y = my as i16;
        self.resize_start_top = self.rect[0] as i16;
        self.resizing = true;
        self.resize_drag(py);
        true
    }

    pub fn resize_drag(&mut self, py: i32) {
        if !self.resizing {
            return;
        }
        let anchor_y = i32::from(self.resize_anchor_y);
        let dy = py - i32::from(self.resize_start_top);
        if anchor_y < 0 || dy < 0 {
            return;
        }
        let new_zoom = (dy as f32 + 0.5) / (anchor_y as f32 + 0.5);
        self.apply_clamped_zoom(new_zoom);
    }

    pub fn reset_zoom_at(&mut self, px: i32, py: i32) -> bool {
        if self.hit_pixel(px, py).is_none() {
            return false;
        }
        self.apply_clamped_zoom(self.base_scale());
        true
    }

    pub fn release(&mut self) {
        self.press = 0;
        self.resizing = false;
    }

    pub fn takes(&self, px: i32, py: i32) -> bool {
        let [top, left, bottom, right] = self.rect;
        self.drawn() && px >= left && px < right && py >= top && py < bottom
    }

    pub fn world_point(&self, px: i32, py: i32) -> (i32, i32) {
        let sx = (self.scroll.0 as f32 * self.zoom) as i32;
        let sy = (self.scroll.1 as f32 * self.zoom) as i32;
        let (w, h) = (self.mesh.0 << 9, self.mesh.1 << 9);
        let x = (w - 1) - w.wrapping_mul(sx + px - self.rect[1]) / self.scaled.0.max(1);
        let y = h.wrapping_mul(sy + py - self.rect[0]) / self.scaled.1.max(1);
        (x, y)
    }

    pub fn order_point(&self, px: i32, py: i32) -> Option<(i32, i32)> {
        self.hit_pixel(px, py)?;
        Some(self.world_point(px, py))
    }
}

pub fn gl_line(a: (i32, i32), b: (i32, i32)) -> Vec<[i32; 4]> {
    let (a, b) = if a.1 > b.1 { (b, a) } else { (a, b) };
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dx == 0 && dy == 0 {
        return Vec::new();
    }
    let mut runs: Vec<[i32; 4]> = Vec::new();
    if dx.abs() >= dy.abs() {
        let (lo, hi) = (a.0.min(b.0), a.0.max(b.0));
        for i in lo..hi {
            let y =
                (a.1 as f64 + (i as f64 + 0.5 - a.0 as f64) * dy as f64 / dx as f64).floor() as i32;
            if let Some(last) = runs.last_mut()
                && last[1] == y
                && last[0] + last[2] == i
            {
                last[2] += 1;
            } else {
                runs.push([i, y, 1, 1]);
            }
        }
    } else {
        for j in a.1..b.1 {
            let x =
                (a.0 as f64 + (j as f64 + 0.5 - a.1 as f64) * dx as f64 / dy as f64).floor() as i32;
            if let Some(last) = runs.last_mut()
                && last[0] == x
                && last[1] + last[3] == j
            {
                last[3] += 1;
            } else {
                runs.push([x, j, 1, 1]);
            }
        }
    }
    runs
}

pub struct Minimap {
    pub map: OverheadMap,
    pub vis: Visibility,
    pub last_local: i32,
    pub dragging: bool,
}

impl Minimap {
    #[cfg(all(test, feature = "slow-tests"))]
    pub fn load(
        game_dir: &std::path::Path,
        plugins: &[&str],
        mesh_tag: &mandrake_tag::MeshTag,
        mesh_flags: u32,
        start: &MinimapStart,
        screen: (i32, i32),
    ) -> Option<Self> {
        Self::load_with_options(
            game_dir, plugins, None, None, mesh_tag, mesh_flags, start, screen,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn load_with_options(
        game_dir: &std::path::Path,
        plugins: &[&str],
        interface: Option<&str>,
        metaserver: Option<&str>,
        mesh_tag: &mandrake_tag::MeshTag,
        mesh_flags: u32,
        start: &MinimapStart,
        screen: (i32, i32),
    ) -> Option<Self> {
        let tags =
            mandrake_tag::TagLookup::open(&mandrake_tag::engine_interface_tag_files_with_options(
                game_dir, plugins, interface, metaserver,
            ));
        let id = mesh_tag.overhead_tag?;
        let raw = tags.get(mandrake_common::FourCC(*b".256"), id)?;
        let art = InterfaceArt::from_bytes(raw)?;
        let mesh = start.mesh_cells;
        let map = OverheadMap::new(
            &art,
            mesh,
            mesh_flags,
            screen,
            &start.team_colors,
            start.team_mode,
        )?;
        let mut mm = Self {
            map,
            vis: Visibility::new(mesh.0, mesh.1),
            last_local: 1,
            dragging: false,
        };
        let view = &start.view;
        mm.vis
            .build_initial(&view.visibility, view.local_team, view.game_options);
        Some(mm)
    }

    pub fn from_rgba(
        rgba: &[u8],
        width: u32,
        height: u32,
        mesh_flags: u32,
        start: &MinimapStart,
        screen: (i32, i32),
    ) -> Option<Self> {
        if width < 8
            || height < 8
            || width > 0x1000
            || height > 0x1000
            || rgba.len() < (width as usize) * (height as usize) * 4
        {
            return None;
        }
        let mut colors = vec![[0u16; 4]; 256];
        colors[1] = [0x4000, 0x4000, 0x4000, 0];
        let mut map = vec![1u8; (width * height) as usize];
        let tables = [
            free_blip_colors(&mut map, &mut colors, None),
            free_blip_colors(&mut map, &mut colors, Some(&start.team_colors)),
        ];
        let mesh = start.mesh_cells;
        let mut overhead = OverheadMap::from_map(
            map,
            width as i32,
            height as i32,
            tables,
            mesh,
            mesh_flags,
            screen,
            start.team_mode,
        );
        overhead.true_color_map = Some(rgba[..(width as usize) * (height as usize) * 4].to_vec());
        let mut mm = Self {
            map: overhead,
            vis: Visibility::new(mesh.0, mesh.1),
            last_local: 1,
            dragging: false,
        };
        let view = &start.view;
        mm.vis
            .build_initial(&view.visibility, view.local_team, view.game_options);
        Some(mm)
    }

    pub fn before_tick(&mut self, tick: u32, view: Option<&MinimapView>) {
        let Some(view) = view else {
            return;
        };
        self.vis.update(
            tick as i32,
            &view.visibility,
            view.local_team,
            view.game_options,
        );
    }

    pub fn set_visible(&mut self, shown: bool, local: i32) {
        self.step(local);
        if !shown {
            self.dragging = false;
        }
        self.map.set_visible(shown);
    }

    fn step(&mut self, local: i32) {
        let elapsed = local - self.last_local;
        if elapsed > 0 {
            self.map.step_fade(elapsed);
            self.last_local = local;
        }
    }

    pub fn update(&mut self, world: &WorldView, local: i32, frame: (i32, i32)) {
        self.step(local);
        let Some(view) = world.minimap.as_ref() else {
            return;
        };
        let rules = BlipRules {
            team_mode: self.map.team_mode,
            ..view.rules
        };
        self.map.update(
            world.tick as i32,
            local,
            frame.0,
            frame.1,
            &world.blips,
            &rules,
            &self.vis,
        );
        static MINIMAP_DUMP_DIR: std::sync::OnceLock<Option<std::path::PathBuf>> =
            std::sync::OnceLock::new();
        if let Some(dir) = MINIMAP_DUMP_DIR
            .get_or_init(|| std::env::var_os("MYTH2_MINIMAP_DUMP").map(std::path::PathBuf::from))
            .as_deref()
        {
            let t = world.tick;
            let words = |v: &[u32]| v.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
            let _ = std::fs::write(dir.join(format!("overlay.t{t}.bin")), &self.map.overlay);
            let _ = std::fs::write(
                dir.join(format!("visible.t{t}.bin")),
                words(&self.vis.visible),
            );
            let _ = std::fs::write(
                dir.join(format!("explored.t{t}.bin")),
                words(&self.vis.explored),
            );
            let blips: Vec<String> = self
                .map
                .blips
                .iter()
                .map(|(o, ty, p)| format!("[{o} {ty} {},{}]", p.0, p.1))
                .collect();
            let _ = std::fs::write(
                dir.join(format!("state.t{t}.txt")),
                format!(
                    "state {:?} count {} transp {:#x}/{:#x} off {:?} scroll {:?} zoom {} vcentre {:?} rect {:?} blips {} {}\n",
                    self.map.state,
                    self.map.count,
                    self.map.transparency.0,
                    self.map.transparency.1,
                    self.map.offset,
                    self.map.scroll,
                    self.map.zoom,
                    self.vis.center,
                    self.map.rect,
                    blips.len(),
                    blips.join(" ")
                ),
            );
        }
    }
}

impl OverheadMap {
    pub fn overlay_rgba(&self) -> Vec<u8> {
        let table = &self.table().shading;
        let mut out = Vec::with_capacity(self.overlay.len() * 4);
        if let Some(tc) = self.true_color_map.as_deref()
            && self.map_w > 0
            && self.map_h > 0
            && tc.len() == (self.map_w as usize) * (self.map_h as usize) * 4
        {
            let ow = self.overlay_w as usize;
            let mw = self.map_w as usize;
            let sx = i32::from(self.scroll.0);
            let sy = i32::from(self.scroll.1);
            for (idx, &i) in self.overlay.iter().enumerate() {
                if i == 0 {
                    out.extend_from_slice(&[0, 0, 0, 0]);
                } else if i == 1 {
                    let ox = (idx % ow) as i32;
                    let oy = (idx / ow) as i32;
                    let mx = (ox + sx).clamp(0, self.map_w - 1) as usize;
                    let my = (oy + sy).clamp(0, self.map_h - 1) as usize;
                    let o = (my * mw + mx) * 4;
                    out.extend_from_slice(&tc[o..o + 4]);
                } else {
                    let c = table.get(i as usize).copied().unwrap_or(0);
                    out.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, 0xff]);
                }
            }
            return out;
        }
        for &i in &self.overlay {
            if i == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let c = table.get(i as usize).copied().unwrap_or(0);
                out.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, 0xff]);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinimapFrameKey {
    pub tick: u32,
    pub local_time: i32,
    pub size: (i32, i32),
    pub origin: (i32, i32),
    pub view_region_version: u64,
    pub camera_bits: [u32; 9],
    pub state: MapState,
    pub count: i32,
    pub transparency: (u16, u16),
    pub zoom_bits: u32,
    pub offset: (i16, i16),
    pub scroll: (i16, i16),
    pub rect: [i32; 4],
    pub view_drop: i32,
    pub team_mode: bool,
    pub overlay_rev: u64,
    pub stamp_local: i32,
    pub stamp_tick: i32,
    pub blip_tick: i32,
    pub last_local: i32,
}

impl MinimapFrameKey {
    pub fn of(
        mm: &Minimap,
        tick: u32,
        local_time: i32,
        size: (i32, i32),
        origin: (i32, i32),
        view_region_version: u64,
        camera: &mandrake_view::camera::Camera,
    ) -> Self {
        let m = &mm.map;
        Self {
            tick,
            local_time,
            size,
            origin,
            view_region_version,
            camera_bits: [
                camera.target[0].to_bits(),
                camera.target[1].to_bits(),
                camera.target[2].to_bits(),
                camera.distance.to_bits(),
                camera.yaw.to_bits(),
                camera.pitch.to_bits(),
                camera.fov_y.to_bits(),
                camera.near.to_bits(),
                camera.far.to_bits(),
            ],
            state: m.state,
            count: m.count,
            transparency: m.transparency,
            zoom_bits: m.zoom.to_bits(),
            offset: m.offset,
            scroll: m.scroll,
            rect: m.rect,
            view_drop: m.view_drop,
            team_mode: m.team_mode,
            overlay_rev: m.overlay_rev,
            stamp_local: m.stamp_local,
            stamp_tick: m.stamp_tick,
            blip_tick: m.blip_tick,
            last_local: mm.last_local,
        }
    }

    pub fn can_reuse(&self, mm: &Minimap) -> bool {
        !mm.map.drawn() || mm.map.stamp_local != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_sprites::drawn_world::game_blip_rules;
    #[cfg(feature = "slow-tests")]
    use mandrake_sprites::drawn_world::{blip_monsters, visibility_monsters};
    #[cfg(feature = "slow-tests")]
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn engine_tables_are_the_sims() {
        let t = mandrake_sim::engine_move::trig_tables();
        assert_eq!(t.sine, mandrake_math::engine::SINE);
        assert_eq!(t.cosine, mandrake_math::engine::COSINE);
        assert_eq!(t.tangent, mandrake_math::engine::TANGENT);
        let grid = (-200..=200).flat_map(|x| (-200..=200).map(move |y| (x * 37, y * 41)));
        for (x, y) in grid.chain([(12345, -678), (-40000, -1), (i32::MIN, i32::MAX)]) {
            assert_eq!(
                mandrake_sim::engine_move::arctangent(x, y),
                mandrake_math::engine::arctangent(x, y)
            );
            assert_eq!(
                mandrake_sim::engine_move::distance2d(x, y),
                mandrake_math::engine::distance2d(x, y)
            );
        }
    }

    #[test]
    fn blips_read_the_alliance_matrix() {
        use mandrake_sim::engine_rng::EngineWorld;
        let new_world = || {
            let mut w = EngineWorld::default();
            w.players.teams = vec![Default::default(); 3];
            w.game_options = mandrake_common::game_options::ALLIANCES;
            w
        };
        let m = BlipMonster {
            used: true,
            team: 1,
            owner: -1,
            ..Default::default()
        };
        let all = |_, _| true;
        let blip = |w: &EngineWorld| {
            let rules = BlipRules {
                game_options: 0x4000,
                local_team: 0,
                ..game_blip_rules(w)
            };
            blip_type(&m, &rules, &all)
        };
        let mut w = new_world();
        assert_eq!(blip(&w), 5);
        w.ally_with_team(1, 0, true);
        assert_eq!(blip(&w), 1, "team 1 takes the local team for an ally");
        let mut w = new_world();
        w.ally_with_team(0, 1, true);
        assert_eq!(blip(&w), 1, "the local team takes team 1 for an ally");
        w.ally_with_team(0, 1, false);
        assert_eq!(blip(&w), 5);
    }

    #[test]
    fn visibility_rasterises_and_swaps() {
        let mut v = Visibility::new(192, 192);
        let m = VisibilityMonster {
            used: true,
            stencil: 2,
            team: 0,
            position: (100 << 9, 50 << 9),
            ..Default::default()
        };
        v.build_initial(&[m], 0, 4);
        assert!(v.is_visible(100, 50));
        assert!(v.is_visible(112, 50));
        assert!(!v.is_visible(113, 50));
        assert!(v.is_explored(88, 50));
        assert_eq!(v.center, (100, 50));
        let mut w = Visibility::new(192, 192);
        w.build_initial(&[VisibilityMonster { team: 1, ..m }], 0, 4);
        assert!(!w.is_visible(100, 50));
    }

    #[test]
    fn centring_offset_on_the_le3e_box() {
        assert_eq!(centring_offset(154, 154, (105, 153), (36, 89)), (-52, 14));
    }

    #[test]
    fn fade_steps_match_the_engine() {
        assert_eq!(fade_transparency(MapState::FadingIn, 5), (0xc000, 0xaaaa));
        assert_eq!(fade_transparency(MapState::FadingIn, 6), (0xb333, 0x9999));
        assert_eq!(fade_transparency(MapState::Shown, 20), (0x4000, 0));
        assert_eq!(fade_transparency(MapState::FadingIn, 0), (0xffff, 0xffff));
        assert_eq!(transparency_alpha(0x4000), 0xbf);
    }

    #[test]
    fn map_window_by_screen_size() {
        assert_eq!(map_window(1024, 768), (256, 256));
        assert_eq!(map_window(3840, 2160), (512, 512));
        assert_eq!(map_window(640, 480), (128, 128));
    }

    #[test]
    fn gl_line_columns() {
        let px = gl_line((0, 0), (4, 2));
        assert_eq!(px, vec![[0, 0, 2, 1], [2, 1, 2, 1]]);
        let v = gl_line((5, 3), (5, 0));
        assert_eq!(v, vec![[5, 0, 1, 3]]);
    }

    #[test]
    fn rebuilds_skipped_by_revision_leave_the_same_overlay() {
        let table = BlipTable {
            shading: vec![0; 256],
            index: [0; 20],
        };
        let make = || {
            let map: Vec<u8> = (0..300u32 * 260).map(|i| (i * 7 % 251) as u8).collect();
            let mut m = OverheadMap::from_map(
                map,
                300,
                260,
                [table.clone(), table.clone()],
                (96, 80),
                MESH_FLAG_EXPLORED_MAP,
                (640, 480),
                false,
            );
            m.state = MapState::Shown;
            m.rebuild_rows = 24;
            m
        };
        let (mut every, mut skipping) = (make(), make());
        let (mut started_every, mut started_skipping) = (0, 0);
        let mut rev = 0u64;
        for tick in 1..400 {
            // The explored cells change at ticks 90 and 250; the centre moves at 170.
            let wide = if tick >= 250 {
                3
            } else if tick >= 90 {
                2
            } else {
                1
            };
            if tick == 90 || tick == 250 {
                rev += 1;
            }
            let explored = move |x: i32, y: i32| (x * 3 + y * 5) % 7 < wide + 2;
            let center = if tick >= 170 { (50, 44) } else { (40, 30) };
            skipping.explored_rev = Some(rev);
            for (m, started) in [
                (&mut every, &mut started_every),
                (&mut skipping, &mut started_skipping),
            ] {
                let before = m.stamp_tick;
                let had_job = m.rebuild_job.is_some();
                m.update_sight(tick, tick, (640, 480), center, explored, |_| {});
                if m.stamp_tick != before
                    && (m.rebuild_job.is_some() != had_job || m.rebuild_job.is_some())
                {
                    *started += 1;
                }
            }
            if every.rebuild_job.is_none() && skipping.rebuild_job.is_none() {
                assert!(every.overlay == skipping.overlay, "tick {tick}");
                assert_eq!(
                    (every.offset, every.scroll),
                    (skipping.offset, skipping.scroll)
                );
            }
        }
        assert!(every.overlay == skipping.overlay);
        assert!(
            started_skipping < started_every / 2,
            "{started_skipping} rebuilds against {started_every}"
        );
    }

    #[test]
    fn rebuild_spread_over_updates_matches_a_whole_rebuild() {
        let table = BlipTable {
            shading: vec![0; 256],
            index: [0; 20],
        };
        let make = || {
            let map: Vec<u8> = (0..300u32 * 260).map(|i| (i * 7 % 251) as u8).collect();
            OverheadMap::from_map(
                map,
                300,
                260,
                [table.clone(), table.clone()],
                (96, 80),
                MESH_FLAG_EXPLORED_MAP,
                (640, 480),
                false,
            )
        };
        let explored = |x: i32, y: i32| (x * 3 + y * 5) % 7 < 4;
        let mut whole = make();
        whole.rebuild_with((40, 30), explored);
        let mut spread = make();
        let mut job = spread
            .begin_rebuild((40, 30))
            .expect("an explored map has rows");
        let mut updates = 0;
        while !spread.rebuild_some_rows(&mut job, 24, &explored) {
            updates += 1;
        }
        spread.finish_rebuild(&job);
        assert!(updates >= 4, "the window's rows took {updates} updates");
        assert!(spread.overlay == whole.overlay);
        assert_eq!(
            (spread.overlay_rev, spread.offset, spread.scroll),
            (whole.overlay_rev, whole.offset, whole.scroll)
        );
    }

    #[test]
    fn rebuild_handles_tiny_map_without_underflow_or_div_zero() {
        let tables = [
            BlipTable {
                shading: vec![0; 256],
                index: [0; 20],
            },
            BlipTable {
                shading: vec![0; 256],
                index: [0; 20],
            },
        ];
        let mut tiny = OverheadMap::from_map(
            vec![1; 4],
            2,
            2,
            tables.clone(),
            (0, 0),
            MESH_FLAG_EXPLORED_MAP,
            (800, 600),
            false,
        );
        tiny.rebuild_with((0, 0), |_, _| true);
        let mut small = OverheadMap::from_map(
            vec![1; 9],
            3,
            3,
            tables,
            (16, 16),
            MESH_FLAG_EXPLORED_MAP,
            (800, 600),
            false,
        );
        small.rebuild_with((8, 8), |_, _| true);
        assert_eq!(small.overlay_rev, 1);
        small.rebuild_with((8, 8), |_, _| true);
        assert_eq!(small.overlay_rev, 1);
    }

    fn blip_rules() -> BlipRules {
        BlipRules {
            mode: 2,
            game_type: 13,
            game_options: 0x200c_40fc,
            local_team: 0,
            local_player: 0,
            team_mode: false,
            solo_replay: false,
            allied_selectable: false,
            alliances: Default::default(),
        }
    }

    #[test]
    fn blip_types_of_the_le3e_capture() {
        let rules = blip_rules();
        let own = BlipMonster {
            used: true,
            team: 0,
            owner: 0,
            ..Default::default()
        };
        let none = |_, _| false;
        let all = |_, _| true;
        assert_eq!(blip_type(&own, &rules, &all), 4);
        assert_eq!(blip_type(&own, &rules, &none), -1);
        assert_eq!(blip_type(&BlipMonster { owner: 1, ..own }, &rules, &all), 1);
        let enemy = BlipMonster { team: 1, ..own };
        assert_eq!(blip_type(&enemy, &rules, &none), -1);
        assert_eq!(blip_type(&enemy, &rules, &|_, _| true), 5);
        let deer = BlipMonster {
            team: 2,
            class: 5,
            definition_flags: 0x1_0800,
            ..own
        };
        assert_eq!(blip_type(&deer, &rules, &|_, _| true), -1);
    }

    #[test]
    fn world_point_is_x_mirrored() {
        let mut m = OverheadMap {
            map: vec![1; 150 * 150],
            map_w: 150,
            map_h: 150,
            window: (256, 256),
            explored_only: false,
            tables: [
                BlipTable {
                    shading: vec![0; 256],
                    index: [0xff; 20],
                },
                BlipTable {
                    shading: vec![0; 256],
                    index: [0xff; 20],
                },
            ],
            team_mode: false,
            overlay: vec![1; 150 * 150],
            overlay_w: 150,
            overlay_h: 150,
            mesh: (96, 96),
            state: MapState::Shown,
            count: 20,
            transparency: (0x4000, 0),
            zoom: 1.0,
            screen: (1024, 768),
            relative_zoom: 1.0,
            offset: (0, 0),
            scroll: (0, 0),
            stamp_local: 0,
            stamp_tick: 0,
            rect: [5, 865, 159, 1019],
            view_drop: 0,
            scaled: (0, 0),
            blips: Vec::new(),
            blip_tick: -1,
            true_color_map: None,
            press: 0,
            resizing: false,
            resize_anchor_y: 0,
            resize_start_top: 0,
            last_frame: None,
            overlay_rev: 0,
            rebuild_rows: 0,
            rebuild_job: None,
            explored_rev: None,
            last_rebuild: None,
        };
        m.set_zoom(1.026_667);
        assert_eq!(m.scaled, (154, 154));
        assert_eq!(m.world_point(865, 5), (96 * 512 - 1, 0));
        let (x, y) = m.world_point(865 + 77, 5 + 77);
        assert_eq!(
            (x, y),
            (96 * 512 - 1 - 96 * 512 * 77 / 154, 96 * 512 * 77 / 154)
        );
        assert_eq!(m.frame_point((26029, 37809)), (937, 123));
        assert!(m.click(940, 100, true).is_some());
    }

    #[test]
    fn local_object_visibility_is_the_engine_rule() {
        let v = |flags, kind, bits| {
            let o = local_object_visibility(flags, kind, bits, 13, 0x726);
            (o.drawn, o.full)
        };
        const LIMITED: u32 = 0x400_0000;
        assert_eq!(v(0x200, 2, 3), (false, false));
        assert_eq!(v(0x2000_0000, 2, 3), (false, false));
        assert_eq!(v(0x8400410, 2, 0), (true, true));
        assert_eq!(v(LIMITED, 2, 0), (false, false));
        assert_eq!(v(LIMITED, 2, 1), (true, false));
        assert_eq!(v(LIMITED, 2, 3), (true, true));
        assert_eq!(v(LIMITED | 0x1000_0000, 2, 3), (true, false));
        assert_eq!(v(LIMITED, 2, 2), (true, true));
        assert_eq!(v(LIMITED | 0x1000_0000, 2, 2), (false, false));
        assert_eq!(v(LIMITED, 6, 0), (true, true));
        let t3 = |version| local_object_visibility(LIMITED, 6, 0, 3, version).drawn;
        assert!(t3(0x5e6) && !t3(0x5e7));
    }

    #[test]
    fn order_point_respects_state_bounds_and_explored_overlay() {
        let tables = [
            BlipTable {
                shading: vec![0; 256],
                index: [0xff; 20],
            },
            BlipTable {
                shading: vec![0; 256],
                index: [0xff; 20],
            },
        ];
        let mut m = OverheadMap::from_map(
            vec![1; 100 * 100],
            100,
            100,
            tables,
            (64, 64),
            MESH_FLAG_EXPLORED_MAP,
            (1024, 768),
            false,
        );
        m.set_zoom(1.0);
        m.rect = [10, 800, 110, 900];
        m.overlay.fill(0);
        m.overlay[50 * 100 + 50] = 1;

        assert_eq!(m.state, MapState::Hidden);
        assert_eq!(m.order_point(850, 60), None);

        m.state = MapState::FadingIn;
        assert_eq!(m.order_point(850, 60), Some(m.world_point(850, 60)));

        m.state = MapState::Shown;
        assert_eq!(m.order_point(850, 60), Some(m.world_point(850, 60)));
        assert_eq!(m.order_point(820, 30), None);
        assert_eq!(m.order_point(799, 60), None);
        assert_eq!(m.order_point(900, 60), None);
        assert_eq!(m.order_point(850, 9), None);
        assert_eq!(m.order_point(850, 110), None);

        m.state = MapState::FadingOut;
        assert_eq!(m.order_point(850, 60), None);

        m.explored_only = false;
        m.state = MapState::Shown;
        assert_eq!(m.order_point(820, 30), Some(m.world_point(820, 30)));
    }
}
