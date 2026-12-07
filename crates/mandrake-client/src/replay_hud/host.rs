use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use crate::clock::Instant;

use super::{
    KillFeedEntry, KillFeedLog, NORMAL_SPEED_INDEX, ReplayHudAction, ReplayStatsSnapshot,
    ReplayTheater,
};

pub const SEEK_FRAME_BUDGET: Duration = Duration::from_millis(16);

pub const FALLBACK_TEAM_COLORS: [[u8; 3]; 8] = [
    [72, 136, 224],
    [212, 68, 60],
    [76, 176, 92],
    [220, 176, 60],
    [176, 96, 212],
    [68, 192, 196],
    [228, 128, 56],
    [196, 196, 196],
];

pub const ENEMY_TEAM_COLOR: [u8; 3] = [204, 68, 58];

pub fn fallback_team_color(team_index: i16) -> [u8; 3] {
    if team_index < 0 {
        ENEMY_TEAM_COLOR
    } else {
        FALLBACK_TEAM_COLORS[(team_index as usize) % FALLBACK_TEAM_COLORS.len()]
    }
}

pub fn rgb16_to_rgb8(color: &[u16]) -> Option<[u8; 3]> {
    let rgb = [
        (*color.first()? >> 8) as u8,
        (*color.get(1)? >> 8) as u8,
        (*color.get(2)? >> 8) as u8,
    ];
    (rgb != [0, 0, 0]).then_some(rgb)
}

pub fn decode_mac_trimmed(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    mandrake_rec::mac_roman::decode(&bytes[..end])
        .trim()
        .to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackedUnit<K: Copy> {
    pub def_key: K,
    pub extra_index: u32,
    pub team: i16,
    pub color: [u8; 3],
    pub world_pos: [f32; 3],
}

pub struct AliveUnitTracker<Id, K>
where
    Id: Copy + Eq + Hash + Ord,
    K: Copy + Eq + Hash,
{
    curr: HashMap<Id, TrackedUnit<K>>,
    prev: HashMap<Id, TrackedUnit<K>>,
    unit_names: HashMap<K, Arc<str>>,
    recorded_victims: HashSet<Id>,
    disappeared: Vec<(Id, TrackedUnit<K>)>,
}

impl<Id, K> Default for AliveUnitTracker<Id, K>
where
    Id: Copy + Eq + Hash + Ord,
    K: Copy + Eq + Hash,
{
    fn default() -> Self {
        Self {
            curr: HashMap::new(),
            prev: HashMap::new(),
            unit_names: HashMap::new(),
            recorded_victims: HashSet::new(),
            disappeared: Vec::new(),
        }
    }
}

impl<Id, K> AliveUnitTracker<Id, K>
where
    Id: Copy + Eq + Hash + Ord,
    K: Copy + Eq + Hash,
{
    pub fn clear(&mut self) {
        self.curr.clear();
        self.prev.clear();
        self.recorded_victims.clear();
        self.disappeared.clear();
    }

    pub fn reseed(&mut self, fill: impl FnOnce(&mut HashMap<Id, TrackedUnit<K>>)) {
        self.curr.clear();
        fill(&mut self.curr);
    }

    pub fn begin_tick(&mut self, fill: impl FnOnce(&mut HashMap<Id, TrackedUnit<K>>)) {
        std::mem::swap(&mut self.prev, &mut self.curr);
        self.curr.clear();
        fill(&mut self.curr);
        self.recorded_victims.clear();
        self.disappeared.clear();
    }

    pub fn lookup(&self, id: &Id) -> Option<TrackedUnit<K>> {
        self.prev.get(id).or_else(|| self.curr.get(id)).copied()
    }

    pub fn lookup_by_extra_index(&self, extra_index: u32) -> Option<(Id, TrackedUnit<K>)> {
        self.prev
            .iter()
            .find(|(_, info)| info.extra_index == extra_index)
            .or_else(|| {
                self.curr
                    .iter()
                    .find(|(_, info)| info.extra_index == extra_index)
            })
            .map(|(&id, &info)| (id, info))
    }

    pub fn mark_recorded(&mut self, id: Id) {
        self.recorded_victims.insert(id);
    }

    pub fn resolve_name(&mut self, key: K, compute: impl FnOnce(K) -> String) -> Arc<str> {
        if let Some(cached) = self.unit_names.get(&key) {
            return Arc::clone(cached);
        }
        let resolved: Arc<str> = Arc::from(compute(key));
        self.unit_names.insert(key, Arc::clone(&resolved));
        resolved
    }

    pub fn record_disappeared(
        &mut self,
        tick: u32,
        kill_feed: &mut KillFeedLog,
        skip: impl Fn(Id) -> bool,
        to_u32: impl Fn(Id) -> u32,
        mut resolve: impl FnMut(K) -> String,
    ) {
        self.disappeared.clear();
        for (&id, &info) in &self.prev {
            if !self.curr.contains_key(&id) && !self.recorded_victims.contains(&id) && !skip(id) {
                self.disappeared.push((id, info));
            }
        }
        if self.disappeared.len() > 1 {
            self.disappeared.sort_unstable_by_key(|&(id, _)| id);
        }
        for i in 0..self.disappeared.len() {
            let (victim_id, info) = self.disappeared[i];
            let victim_name = self.resolve_name(info.def_key, &mut resolve);
            kill_feed.record(KillFeedEntry {
                tick,
                victim_id: to_u32(victim_id),
                victim_name,
                victim_team: info.team,
                victim_color: info.color,
                killer_name: None,
                killer_team: None,
                killer_color: None,
                world_pos: Some(info.world_pos),
            });
        }
    }

    #[cfg(test)]
    pub fn cached_name_count(&self) -> usize {
        self.unit_names.len()
    }
}

pub trait ReplayTheaterHost {
    type Checkpoint: Clone;
    type SeekGuard;

    fn hud_log_label(&self) -> &'static str;
    fn replay_active(&self) -> bool;
    fn theater(&self) -> Option<&ReplayTheater<Self::Checkpoint>>;
    fn theater_mut(&mut self) -> Option<&mut ReplayTheater<Self::Checkpoint>>;

    fn current_tick(&self) -> Option<u32>;
    fn is_paused(&self) -> bool;
    fn set_paused(&mut self, paused: bool);
    fn speed_index(&self) -> i16;
    fn set_speed_index(&mut self, index: i16);
    fn speed_scale(&self) -> f32;

    fn build_stats(&self) -> Option<ReplayStatsSnapshot>;
    fn capture_checkpoint(&self) -> Option<Self::Checkpoint>;
    fn restore_checkpoint_and_resync(&mut self, checkpoint: &Self::Checkpoint, rewound: bool);

    fn begin_seek_slice(&mut self) -> Self::SeekGuard;
    fn is_seek_stopped(&self) -> bool;
    fn step_seek_tick(&mut self) -> bool;
    fn finish_seek_slice(&mut self, guard: Self::SeekGuard, jumped: bool, stepped: u32);
    fn on_seek_finished(&mut self, jumped: bool, stepped: u32);
}

pub fn is_visible<H: ReplayTheaterHost>(host: &H) -> bool {
    host.replay_active() && host.theater().is_some_and(|t| t.state.visible)
}

pub fn is_seeking<H: ReplayTheaterHost>(host: &H) -> bool {
    host.replay_active()
        && host
            .theater()
            .is_some_and(|t| t.pending_seek_target.is_some())
}

pub fn sync_playback<H: ReplayTheaterHost>(host: &mut H) {
    if !host.replay_active() {
        return;
    }
    let tick = host.current_tick().unwrap_or(0);
    let paused = host.is_paused() || host.speed_index() == 0;
    let speed_index = host.speed_index();
    if let Some(theater) = host.theater_mut() {
        theater.sync_playback(tick, paused, speed_index);
    }
}

fn refresh_stats_if_open<H: ReplayTheaterHost>(host: &mut H, force: bool) {
    let Some((stats_open, stats_tick, stats_empty)) = host.theater().map(|t| {
        (
            t.state.stats_open,
            t.stats.current_tick,
            t.stats.teams.is_empty(),
        )
    }) else {
        return;
    };
    if !stats_open {
        return;
    }
    let cur_tick = host.current_tick().unwrap_or(0);
    if (force || stats_tick != cur_tick || stats_empty)
        && let Some(snapshot) = host.build_stats()
        && let Some(theater) = host.theater_mut()
    {
        theater.stats = snapshot;
    }
}

pub fn toggle_hud<H: ReplayTheaterHost>(host: &mut H) {
    if !host.replay_active() {
        return;
    }
    let label = host.hud_log_label();
    let Some(theater) = host.theater_mut() else {
        return;
    };
    theater.state.toggle_visible();
    let visible = theater.state.visible;
    info!("{label} {}", if visible { "shown" } else { "hidden" });
    if visible {
        sync_playback(host);
        refresh_stats_if_open(host, true);
    }
}

pub fn handle_action<H: ReplayTheaterHost>(host: &mut H, action: ReplayHudAction) {
    if !host.replay_active() || host.theater().is_none() {
        return;
    }
    match action {
        ReplayHudAction::TogglePause => {
            let currently_paused = host.is_paused() || host.speed_index() == 0;
            if currently_paused {
                host.set_paused(false);
                if host.speed_index() == 0 {
                    host.set_speed_index(NORMAL_SPEED_INDEX);
                }
            } else {
                host.set_paused(true);
            }
            crate::crash_report::set_pause_and_speed(host.is_paused(), Some(host.speed_scale()));
            sync_playback(host);
        }
        ReplayHudAction::SetSpeedIndex(idx) => {
            host.set_speed_index(idx);
            crate::crash_report::set_pause_and_speed(host.is_paused(), Some(host.speed_scale()));
            sync_playback(host);
        }
        ReplayHudAction::SeekToTick(target) => {
            if let Some(theater) = host.theater_mut() {
                theater.request_seek(target);
            }
        }
        ReplayHudAction::ToggleStatsPanel => {
            refresh_stats_if_open(host, true);
        }
        ReplayHudAction::Hide => {}
    }
}

pub fn sync_for_render<H: ReplayTheaterHost>(host: &mut H) {
    if !is_visible(host) {
        return;
    }
    sync_playback(host);
    refresh_stats_if_open(host, false);
}

pub fn maybe_capture_checkpoint<H: ReplayTheaterHost>(host: &mut H) {
    if !host.replay_active() || host.theater().is_none() {
        return;
    }
    let Some(tick) = host.current_tick() else {
        return;
    };
    let should_capture = host
        .theater()
        .is_some_and(|t| t.checkpoints.should_capture(tick));
    if should_capture
        && let Some(cp) = host.capture_checkpoint()
        && let Some(theater) = host.theater_mut()
    {
        theater.checkpoints.insert(tick, cp);
    }
    sync_playback(host);
}

pub fn on_pointer_move<H: ReplayTheaterHost>(
    host: &mut H,
    lx: f32,
    ly: f32,
    vw: i32,
    vh: i32,
) -> bool {
    if !is_visible(host) {
        return false;
    }
    let (action, consumed) = {
        let Some(theater) = host.theater_mut() else {
            return false;
        };
        let action = theater.state.on_pointer_move(lx, ly, vw, vh);
        let consumed = theater.state.dragging_scrub || theater.state.contains_point(lx, ly, vw, vh);
        (action, consumed)
    };
    if let Some(action) = action {
        handle_action(host, action);
    }
    consumed
}

pub fn on_pointer_down<H: ReplayTheaterHost>(
    host: &mut H,
    lx: f32,
    ly: f32,
    vw: i32,
    vh: i32,
) -> bool {
    if !is_visible(host) {
        return false;
    }
    let (consumed, action) = {
        let Some(theater) = host.theater_mut() else {
            return false;
        };
        theater.state.on_pointer_down(lx, ly, vw, vh)
    };
    if let Some(action) = action {
        handle_action(host, action);
    }
    consumed
}

pub fn on_pointer_up<H: ReplayTheaterHost>(host: &mut H) -> bool {
    if !host.replay_active() {
        return false;
    }
    host.theater_mut()
        .is_some_and(|theater| theater.state.on_pointer_up())
}

pub fn contains_point<H: ReplayTheaterHost>(host: &H, lx: f32, ly: f32, vw: i32, vh: i32) -> bool {
    if !is_visible(host) {
        return false;
    }
    host.theater()
        .is_some_and(|t| t.state.contains_point(lx, ly, vw, vh))
}

pub fn step_seek<H: ReplayTheaterHost>(host: &mut H, budget: Duration) -> bool {
    if !host.replay_active() {
        return true;
    }
    let Some(target_tick) = host.theater().and_then(|t| t.pending_seek_target) else {
        return true;
    };
    let started = Instant::now();
    let Some(current_tick) = host.current_tick() else {
        if let Some(theater) = host.theater_mut() {
            theater.clear_seek();
        }
        return true;
    };

    if current_tick == target_tick {
        if let Some(theater) = host.theater_mut() {
            theater.clear_seek();
        }
        sync_playback(host);
        return true;
    }

    let restore_choice = host.theater().and_then(|t| {
        let (cp_tick, cp) = t.checkpoints.nearest_at_or_before(target_tick)?;
        let need_restore = target_tick < current_tick || cp_tick > current_tick;
        need_restore.then(|| (cp_tick, cp.clone()))
    });

    let mut jumped = false;
    if let Some((cp_tick, cp)) = restore_choice {
        let rewound = cp_tick < current_tick;
        host.restore_checkpoint_and_resync(&cp, rewound);
        jumped = true;
    }

    let guard = host.begin_seek_slice();
    let mut stepped: u32 = 0;
    let mut hit_stop = false;
    loop {
        let Some(cur) = host.current_tick() else {
            hit_stop = true;
            break;
        };
        if cur >= target_tick || host.is_seek_stopped() {
            break;
        }
        if stepped > 0 && started.elapsed() >= budget {
            break;
        }
        if !host.step_seek_tick() {
            hit_stop = true;
            break;
        }
        stepped += 1;
    }
    host.finish_seek_slice(guard, jumped, stepped);

    let done = hit_stop
        || host.current_tick().is_none_or(|cur| cur >= target_tick)
        || host.is_seek_stopped();
    if done {
        if let Some(theater) = host.theater_mut() {
            theater.clear_seek();
        }
        host.on_seek_finished(jumped, stepped);
        refresh_stats_if_open(host, true);
    }
    sync_playback(host);
    done
}

pub fn step_seek_budgeted<H: ReplayTheaterHost>(host: &mut H) -> bool {
    step_seek(host, SEEK_FRAME_BUDGET)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost {
        active: bool,
        tick: u32,
        end_tick: u32,
        paused: bool,
        speed_index: i16,
        theater: Option<ReplayTheater<u32>>,
        restores: Vec<(u32, bool)>,
        slice_finishes: Vec<(bool, u32)>,
        seek_finishes: Vec<(bool, u32)>,
        stats_builds: usize,
    }

    impl MockHost {
        fn new(end_tick: u32) -> Self {
            let mut theater = ReplayTheater::new(end_tick);
            theater.checkpoints.insert(0, 0);
            Self {
                active: true,
                tick: 0,
                end_tick,
                paused: false,
                speed_index: NORMAL_SPEED_INDEX,
                theater: Some(theater),
                restores: Vec::new(),
                slice_finishes: Vec::new(),
                seek_finishes: Vec::new(),
                stats_builds: 0,
            }
        }
    }

    impl ReplayTheaterHost for MockHost {
        type Checkpoint = u32;
        type SeekGuard = ();

        fn hud_log_label(&self) -> &'static str {
            "Mock film theater HUD"
        }

        fn replay_active(&self) -> bool {
            self.active
        }

        fn theater(&self) -> Option<&ReplayTheater<u32>> {
            self.theater.as_ref()
        }

        fn theater_mut(&mut self) -> Option<&mut ReplayTheater<u32>> {
            self.theater.as_mut()
        }

        fn current_tick(&self) -> Option<u32> {
            Some(self.tick)
        }

        fn is_paused(&self) -> bool {
            self.paused
        }

        fn set_paused(&mut self, paused: bool) {
            self.paused = paused;
        }

        fn speed_index(&self) -> i16 {
            self.speed_index
        }

        fn set_speed_index(&mut self, index: i16) {
            self.speed_index = index;
        }

        fn speed_scale(&self) -> f32 {
            1.0
        }

        fn build_stats(&self) -> Option<ReplayStatsSnapshot> {
            Some(ReplayStatsSnapshot {
                current_tick: self.tick,
                teams: Vec::new(),
            })
        }

        fn capture_checkpoint(&self) -> Option<u32> {
            Some(self.tick)
        }

        fn restore_checkpoint_and_resync(&mut self, checkpoint: &u32, rewound: bool) {
            self.tick = *checkpoint;
            self.restores.push((*checkpoint, rewound));
        }

        fn begin_seek_slice(&mut self) {}

        fn is_seek_stopped(&self) -> bool {
            self.tick >= self.end_tick
        }

        fn step_seek_tick(&mut self) -> bool {
            if self.tick >= self.end_tick {
                return false;
            }
            self.tick += 1;
            maybe_capture_checkpoint(self);
            true
        }

        fn finish_seek_slice(&mut self, _guard: (), jumped: bool, stepped: u32) {
            self.slice_finishes.push((jumped, stepped));
        }

        fn on_seek_finished(&mut self, jumped: bool, stepped: u32) {
            self.seek_finishes.push((jumped, stepped));
            self.stats_builds += 1;
        }
    }

    #[test]
    fn toggle_pause_restores_normal_speed_when_speed_index_is_zero() {
        let mut host = MockHost::new(1000);
        host.speed_index = 0;
        host.paused = false;

        handle_action(&mut host, ReplayHudAction::TogglePause);
        assert!(!host.paused);
        assert_eq!(host.speed_index, NORMAL_SPEED_INDEX);
        assert!(!host.theater.as_ref().unwrap().state.paused);
        assert_eq!(
            host.theater.as_ref().unwrap().state.speed_index,
            NORMAL_SPEED_INDEX
        );

        handle_action(&mut host, ReplayHudAction::TogglePause);
        assert!(host.paused);
        assert!(host.theater.as_ref().unwrap().state.paused);

        handle_action(&mut host, ReplayHudAction::TogglePause);
        assert!(!host.paused);
        assert!(!host.theater.as_ref().unwrap().state.paused);
    }

    #[test]
    fn seek_uses_checkpoints_for_rewind_and_forward_jumps() {
        let mut host = MockHost::new(1200);
        handle_action(&mut host, ReplayHudAction::SeekToTick(950));
        assert!(step_seek(&mut host, Duration::from_secs(5)));
        assert_eq!(host.tick, 950);
        assert!(host.restores.is_empty());
        assert_eq!(host.slice_finishes.last(), Some(&(false, 950)));
        assert!(!is_seeking(&host));

        handle_action(&mut host, ReplayHudAction::SeekToTick(450));
        assert!(step_seek(&mut host, Duration::from_secs(5)));
        assert_eq!(host.tick, 450);
        assert_eq!(host.restores.last(), Some(&(300, true)));
        assert_eq!(host.slice_finishes.last(), Some(&(true, 150)));

        handle_action(&mut host, ReplayHudAction::SeekToTick(920));
        assert!(step_seek(&mut host, Duration::from_secs(5)));
        assert_eq!(host.tick, 920);
        assert_eq!(host.restores.last(), Some(&(900, false)));
        assert_eq!(host.slice_finishes.last(), Some(&(true, 20)));
    }

    #[test]
    fn seek_stops_cleanly_at_recording_end_and_handles_zero_budget_multi_slice() {
        let mut host = MockHost::new(20);
        host.theater.as_mut().unwrap().state.total_ticks = 50;
        handle_action(&mut host, ReplayHudAction::SeekToTick(40));
        assert!(!step_seek(&mut host, Duration::ZERO));
        assert_eq!(host.tick, 1);
        assert!(is_seeking(&host));

        assert!(step_seek(&mut host, Duration::from_secs(5)));
        assert_eq!(host.tick, 20);
        assert!(!is_seeking(&host));
    }

    #[test]
    fn alive_unit_tracker_resolves_names_lazily_and_reuses_buffers() {
        let mut tracker: AliveUnitTracker<u32, u16> = AliveUnitTracker::default();
        let mut log = KillFeedLog::new();
        let mut name_calls = 0usize;

        let unit = |def_key: u16, x: f32| TrackedUnit {
            def_key,
            extra_index: 0,
            team: 0,
            color: [10, 20, 30],
            world_pos: [x, 0.0, 0.0],
        };

        tracker.reseed(|m| {
            m.insert(1, unit(10, 1.0));
            m.insert(2, unit(10, 2.0));
            m.insert(3, unit(20, 3.0));
        });
        assert_eq!(tracker.cached_name_count(), 0);

        tracker.begin_tick(|m| {
            m.insert(1, unit(10, 1.5));
            m.insert(2, unit(10, 2.5));
            m.insert(3, unit(20, 3.5));
        });
        tracker.record_disappeared(
            1,
            &mut log,
            |_| false,
            |id| id,
            |k| {
                name_calls += 1;
                format!("unit-{k}")
            },
        );
        assert_eq!(name_calls, 0);
        assert_eq!(tracker.cached_name_count(), 0);
        assert!(log.is_empty());

        tracker.begin_tick(|m| {
            m.insert(3, unit(20, 4.0));
        });
        tracker.record_disappeared(
            2,
            &mut log,
            |_| false,
            |id| id,
            |k| {
                name_calls += 1;
                format!("unit-{k}")
            },
        );
        assert_eq!(name_calls, 1);
        assert_eq!(tracker.cached_name_count(), 1);
        assert_eq!(log.len(), 2);
        let entries = log.entries_up_to(2);
        assert_eq!(&*entries[0].victim_name, "unit-10");
        assert_eq!(&*entries[1].victim_name, "unit-10");
        assert!(Arc::ptr_eq(
            &entries[0].victim_name,
            &entries[1].victim_name
        ));
    }

    #[test]
    fn pointer_dispatch_respects_visibility_and_routes_actions() {
        let mut host = MockHost::new(1000);
        let layout = crate::replay_hud::ReplayHudLayout::compute(1280, 720, false);
        let px = (layout.play_pause.x + 5) as f32;
        let py = (layout.play_pause.y + 5) as f32;

        assert!(!contains_point(&host, px, py, 1280, 720));
        assert!(!on_pointer_down(&mut host, px, py, 1280, 720));
        assert!(!host.paused);

        toggle_hud(&mut host);
        assert!(is_visible(&host));
        assert!(contains_point(&host, px, py, 1280, 720));
        assert!(on_pointer_down(&mut host, px, py, 1280, 720));
        assert!(host.paused);
        assert!(!on_pointer_up(&mut host));
    }
}
