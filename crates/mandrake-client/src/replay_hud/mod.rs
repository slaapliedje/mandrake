pub mod cache;
pub mod host;
pub mod render;
pub mod stats;

pub use cache::{CHECKPOINT_STRIDE_TICKS, MAX_CHECKPOINTS, ReplayCheckpointCache};
pub use host::{
    AliveUnitTracker, ENEMY_TEAM_COLOR, FALLBACK_TEAM_COLORS, ReplayTheaterHost, SEEK_FRAME_BUDGET,
    TrackedUnit, decode_mac_trimmed, fallback_team_color, rgb16_to_rgb8,
};
pub use render::ReplayHudRenderer;
pub use stats::{KillFeedEntry, KillFeedLog, ReplayStatsSnapshot, TeamArmyRow};

pub const TICKS_PER_SECOND: u32 = 30;
pub const NORMAL_SPEED_INDEX: i16 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplaySpeedPreset {
    pub label: &'static str,
    pub speed_index: i16,
}

pub const SPEED_PRESETS: [ReplaySpeedPreset; 7] = [
    ReplaySpeedPreset {
        label: "0.25x",
        speed_index: 3,
    },
    ReplaySpeedPreset {
        label: "0.5x",
        speed_index: 4,
    },
    ReplaySpeedPreset {
        label: "1x",
        speed_index: 5,
    },
    ReplaySpeedPreset {
        label: "2x",
        speed_index: 6,
    },
    ReplaySpeedPreset {
        label: "4x",
        speed_index: 7,
    },
    ReplaySpeedPreset {
        label: "8x",
        speed_index: 8,
    },
    ReplaySpeedPreset {
        label: "16x",
        speed_index: 9,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayHudAction {
    TogglePause,
    SetSpeedIndex(i16),
    SeekToTick(u32),
    ToggleStatsPanel,
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl UiRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn to_dst(self) -> [i32; 4] {
        [self.x, self.y, self.w, self.h]
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        let x0 = self.x as f32;
        let y0 = self.y as f32;
        let x1 = (self.x + self.w) as f32;
        let y1 = (self.y + self.h) as f32;
        px >= x0 && px < x1 && py >= y0 && py < y1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayHudLayout {
    pub bar: UiRect,
    pub play_pause: UiRect,
    pub time_box: UiRect,
    pub speed_buttons: [(ReplaySpeedPreset, UiRect); 7],
    pub stats_button: UiRect,
    pub hide_button: UiRect,
    pub scrub_hit: UiRect,
    pub scrub_track: UiRect,
    pub stats_panel: Option<UiRect>,
}

impl ReplayHudLayout {
    pub fn compute(viewport_w: i32, viewport_h: i32, stats_open: bool) -> Self {
        let vw = viewport_w.max(320);
        let vh = viewport_h.max(240);

        let bar_h = 58;
        let bottom_margin = 14;
        let side_margin = 16;
        let bar_w = (vw - side_margin * 2).clamp(300, 980);
        let bar_x = (vw - bar_w) / 2;
        let bar_y = (vh - bar_h - bottom_margin).max(8);
        let bar = UiRect::new(bar_x, bar_y, bar_w, bar_h);

        let pad_x = 10;
        let top_y = bar_y + 7;
        let btn_h = 20;
        let gap = 4;

        let play_w = 68;
        let play_pause = UiRect::new(bar_x + pad_x, top_y, play_w, btn_h);

        let hide_w = 24;
        let hide_x = bar_x + bar_w - pad_x - hide_w;
        let hide_button = UiRect::new(hide_x, top_y, hide_w, btn_h);

        let stats_w = 62;
        let stats_x = hide_x - gap - stats_w;
        let stats_button = UiRect::new(stats_x, top_y, stats_w, btn_h);

        let pill_w = if bar_w >= 840 {
            64
        } else if bar_w >= 680 {
            52
        } else {
            38
        };
        let pills_total =
            pill_w * SPEED_PRESETS.len() as i32 + gap * (SPEED_PRESETS.len() as i32 - 1);
        let pills_start_x = stats_x - gap * 2 - pills_total;
        let mut speed_buttons = [(SPEED_PRESETS[0], UiRect::new(0, 0, 0, 0)); 7];
        for (i, &preset) in SPEED_PRESETS.iter().enumerate() {
            let x = pills_start_x + i as i32 * (pill_w + gap);
            speed_buttons[i] = (preset, UiRect::new(x, top_y, pill_w, btn_h));
        }

        let time_x = play_pause.x + play_pause.w + 8;
        let time_w = (pills_start_x - 8 - time_x).max(0);
        let time_box = UiRect::new(time_x, top_y, time_w, btn_h);

        let track_x = bar_x + pad_x;
        let track_w = (bar_w - pad_x * 2).max(20);
        let scrub_hit = UiRect::new(track_x, bar_y + 31, track_w, 22);
        let scrub_track = UiRect::new(track_x, bar_y + 39, track_w, 6);

        let stats_panel = if stats_open {
            let panel_w = 360.min(vw - 24).max(220);
            let panel_x = (vw - panel_w - 14).max(12);
            let panel_y = 70.min((bar_y - 120).max(8));
            let panel_h = (bar_y - panel_y - 10).max(100);
            Some(UiRect::new(panel_x, panel_y, panel_w, panel_h))
        } else {
            None
        };

        Self {
            bar,
            play_pause,
            time_box,
            speed_buttons,
            stats_button,
            hide_button,
            scrub_hit,
            scrub_track,
            stats_panel,
        }
    }

    pub fn tick_for_x(&self, px: f32, total_ticks: u32) -> u32 {
        if total_ticks == 0 || self.scrub_track.w <= 1 {
            return 0;
        }
        let frac = ((px - self.scrub_track.x as f32) / (self.scrub_track.w as f32)).clamp(0.0, 1.0);
        (frac * total_ticks as f32).round() as u32
    }

    pub fn x_for_tick(&self, tick: u32, total_ticks: u32) -> i32 {
        if total_ticks == 0 || self.scrub_track.w <= 0 {
            return self.scrub_track.x;
        }
        let frac = (tick.min(total_ticks) as f32) / (total_ticks as f32);
        self.scrub_track.x + (frac * self.scrub_track.w as f32).round() as i32
    }
}

#[derive(Clone, Debug)]
pub struct ReplayHudState {
    pub visible: bool,
    pub stats_open: bool,
    pub paused: bool,
    pub speed_index: i16,
    pub current_tick: u32,
    pub total_ticks: u32,
    pub seeking_target: Option<u32>,
    pub dragging_scrub: bool,
    pub hovered_tick: Option<u32>,
    pub cursor_pos: Option<(f32, f32)>,
}

impl Default for ReplayHudState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ReplayHudState {
    pub fn new(total_ticks: u32) -> Self {
        Self {
            visible: false,
            stats_open: false,
            paused: false,
            speed_index: NORMAL_SPEED_INDEX,
            current_tick: 0,
            total_ticks,
            seeking_target: None,
            dragging_scrub: false,
            hovered_tick: None,
            cursor_pos: None,
        }
    }

    pub fn toggle_visible(&mut self) {
        self.set_visible(!self.visible);
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !visible {
            self.dragging_scrub = false;
            self.hovered_tick = None;
        }
    }

    pub fn toggle_stats_panel(&mut self) {
        self.stats_open = !self.stats_open;
    }

    pub fn layout(&self, viewport_w: i32, viewport_h: i32) -> ReplayHudLayout {
        ReplayHudLayout::compute(viewport_w, viewport_h, self.stats_open)
    }

    pub fn contains_point(&self, px: f32, py: f32, viewport_w: i32, viewport_h: i32) -> bool {
        if !self.visible {
            return false;
        }
        let layout = self.layout(viewport_w, viewport_h);
        layout.bar.contains(px, py)
            || layout
                .stats_panel
                .is_some_and(|panel| panel.contains(px, py))
    }

    pub fn on_pointer_move(
        &mut self,
        px: f32,
        py: f32,
        viewport_w: i32,
        viewport_h: i32,
    ) -> Option<ReplayHudAction> {
        if !self.visible {
            return None;
        }
        self.cursor_pos = Some((px, py));
        let layout = self.layout(viewport_w, viewport_h);
        if self.dragging_scrub {
            let tick = layout.tick_for_x(px, self.total_ticks);
            self.hovered_tick = Some(tick);
            return Some(ReplayHudAction::SeekToTick(tick));
        }
        if layout.scrub_hit.contains(px, py) {
            self.hovered_tick = Some(layout.tick_for_x(px, self.total_ticks));
        } else {
            self.hovered_tick = None;
        }
        None
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        viewport_w: i32,
        viewport_h: i32,
    ) -> (bool, Option<ReplayHudAction>) {
        if !self.visible {
            return (false, None);
        }
        self.cursor_pos = Some((px, py));
        let layout = self.layout(viewport_w, viewport_h);

        if layout.play_pause.contains(px, py) {
            return (true, Some(ReplayHudAction::TogglePause));
        }
        for (preset, rect) in layout.speed_buttons {
            if rect.contains(px, py) {
                return (
                    true,
                    Some(ReplayHudAction::SetSpeedIndex(preset.speed_index)),
                );
            }
        }
        if layout.stats_button.contains(px, py) {
            self.stats_open = !self.stats_open;
            return (true, Some(ReplayHudAction::ToggleStatsPanel));
        }
        if layout.hide_button.contains(px, py) {
            self.set_visible(false);
            return (true, Some(ReplayHudAction::Hide));
        }
        if layout.scrub_hit.contains(px, py) {
            self.dragging_scrub = true;
            let tick = layout.tick_for_x(px, self.total_ticks);
            self.hovered_tick = Some(tick);
            return (true, Some(ReplayHudAction::SeekToTick(tick)));
        }
        if layout.bar.contains(px, py)
            || layout
                .stats_panel
                .is_some_and(|panel| panel.contains(px, py))
        {
            return (true, None);
        }
        (false, None)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let was = self.dragging_scrub;
        self.dragging_scrub = false;
        was
    }

    pub fn format_time(tick: u32) -> String {
        let secs = tick / TICKS_PER_SECOND;
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

pub struct ReplayTheater<C> {
    pub state: ReplayHudState,
    pub checkpoints: ReplayCheckpointCache<C>,
    pub kill_feed: KillFeedLog,
    pub stats: ReplayStatsSnapshot,
    pub pending_seek_target: Option<u32>,
}

impl<C> ReplayTheater<C> {
    pub fn new(total_ticks: u32) -> Self {
        Self {
            state: ReplayHudState::new(total_ticks),
            checkpoints: ReplayCheckpointCache::new(),
            kill_feed: KillFeedLog::new(),
            stats: ReplayStatsSnapshot::default(),
            pending_seek_target: None,
        }
    }

    pub fn request_seek(&mut self, target_tick: u32) {
        let clamped = target_tick.min(self.state.total_ticks);
        self.pending_seek_target = Some(clamped);
        self.state.seeking_target = Some(clamped);
    }

    pub fn clear_seek(&mut self) {
        self.pending_seek_target = None;
        self.state.seeking_target = None;
    }

    pub fn sync_playback(&mut self, current_tick: u32, paused: bool, speed_index: i16) {
        self.state.current_tick = current_tick;
        self.state.paused = paused;
        self.state.speed_index = speed_index;
        if current_tick > self.state.total_ticks {
            self.state.total_ticks = current_tick;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_cache_pins_tick_zero_captures_on_stride_and_thins_at_cap() {
        let mut cache = ReplayCheckpointCache::new();
        assert_eq!(cache.stride_ticks(), 300);
        assert_eq!(cache.max_slots(), 48);

        for tick in 0..=(300 * 80) {
            cache.capture_if_due(tick, || tick);
        }

        assert_eq!(cache.len(), 48);
        assert_eq!(cache.get(0), Some(&0), "tick 0 must stay pinned");
        assert_eq!(
            cache.get(300 * 80),
            Some(&(300 * 80)),
            "newest checkpoint must stay pinned"
        );
        assert_eq!(cache.nearest_at_or_before(0), Some((0, &0)));
        assert_eq!(cache.nearest_at_or_before(150), Some((0, &0)));

        let (near_tick, &near_val) = cache.nearest_at_or_before(300 * 50 + 123).unwrap();
        assert!(near_tick <= 300 * 50 + 123);
        assert_eq!(near_tick, near_val);

        let ticks: Vec<u32> = cache.ticks().collect();
        assert!(ticks.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn hidden_hud_never_intercepts_pointer_events() {
        let mut state = ReplayHudState::new(3000);
        assert!(!state.visible);
        let layout = ReplayHudLayout::compute(1280, 720, false);
        let cx = (layout.play_pause.x + 10) as f32;
        let cy = (layout.play_pause.y + 10) as f32;

        assert!(!state.contains_point(cx, cy, 1280, 720));
        assert_eq!(state.on_pointer_down(cx, cy, 1280, 720), (false, None));
        assert_eq!(state.on_pointer_move(cx, cy, 1280, 720), None);
    }

    #[test]
    fn kill_feed_deduplicates_and_rewinds_cleanly_on_scrub() {
        let mut log = KillFeedLog::new();
        let make = |tick: u32, victim_id: u32, name: &str| KillFeedEntry {
            tick,
            victim_id,
            victim_name: std::sync::Arc::from(name),
            victim_team: 1,
            victim_color: [200, 40, 40],
            killer_name: Some(std::sync::Arc::from("Warrior")),
            killer_team: Some(0),
            killer_color: Some([40, 120, 220]),
            world_pos: Some([10.0, 2.0, 20.0]),
        };

        assert!(log.record(make(120, 10, "Thrall A")));
        assert!(!log.record(make(120, 10, "Thrall A")));
        assert!(log.record(make(450, 11, "Thrall B")));
        assert!(log.record(make(900, 12, "Soulless")));
        assert!(log.record(make(300, 13, "Ghoul")));

        assert_eq!(log.len(), 4);
        assert_eq!(log.count_up_to(100), 0);
        assert_eq!(log.count_up_to(120), 1);
        assert_eq!(log.count_up_to(450), 3);
        assert_eq!(log.count_up_to(900), 4);

        let recent_at_450: Vec<&str> = log
            .recent_up_to(450, 2)
            .into_iter()
            .map(|e| e.victim_name.as_ref())
            .collect();
        assert_eq!(recent_at_450, vec!["Thrall B", "Ghoul"]);

        let recent_after_rewind: Vec<&str> = log
            .recent_up_to(200, 5)
            .into_iter()
            .map(|e| e.victim_name.as_ref())
            .collect();
        assert_eq!(recent_after_rewind, vec!["Thrall A"]);
    }

    #[test]
    fn format_time_converts_ticks_to_mm_ss() {
        assert_eq!(ReplayHudState::format_time(0), "00:00");
        assert_eq!(ReplayHudState::format_time(29), "00:00");
        assert_eq!(ReplayHudState::format_time(30), "00:01");
        assert_eq!(ReplayHudState::format_time(30 * 65), "01:05");
    }
}
