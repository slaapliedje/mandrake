use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(all(test, feature = "slow-tests"))]
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_sim::game_speed::{GameMode, GameSpeed};
use mandrake_tfl_sim::{TflSim, TflSimCheckpoint};

use crate::camera_control::MotionClock;
use crate::carnage_report::MapEnd;
use crate::object_history::FRACTION_ONE;
use crate::replay_hud::host::{self, AliveUnitTracker, ReplayTheaterHost, TrackedUnit};
use crate::replay_hud::{
    ReplayHudAction, ReplayStatsSnapshot, ReplayTheater, TeamArmyRow, decode_mac_trimmed,
    fallback_team_color, rgb16_to_rgb8,
};
use crate::tfl_game::TflReplay;
use crate::tfl_map::TflMap;

use super::game_scene::{GameView, steps_on};
use super::input::ObmoCamera;

const MONS_SPELLING_OFFSET: usize = 0x138;
const MONS_FLAG_UNTRACKED: u32 = 0x800;
const MONSTER_FLAG_DEAD: u32 = 0x4000_0000;

#[derive(Default)]
pub(super) struct TflReplayTracker {
    pub(super) alive: AliveUnitTracker<i16, FourCC>,
    untracked_defs: HashSet<FourCC>,
    untracked_defs_len: usize,
    untracked_defs_ready: bool,
}

impl TflReplayTracker {
    fn sync_untracked_defs(&mut self, sim: &TflSim) {
        let len = sim.statistics.definitions.len();
        if self.untracked_defs_ready && self.untracked_defs_len == len {
            return;
        }
        self.untracked_defs.clear();
        for &(tag, flags) in &sim.statistics.definitions {
            if flags & MONS_FLAG_UNTRACKED != 0 {
                self.untracked_defs.insert(tag);
            }
        }
        self.untracked_defs_len = len;
        self.untracked_defs_ready = true;
    }
}

pub(super) fn tfl_recording_total_ticks(map: &TflMap, sim: &TflSim) -> u32 {
    let last_cmd = sim.data.film.tick_commands.last().map_or(0, |tc| tc.tick);
    let header_end = map
        .film
        .as_ref()
        .map_or(sim.data.film.header.end_tick, |f| f.end_tick);
    header_end.max(last_cmd)
}

pub(super) fn new_tfl_replay_theater(
    map: &TflMap,
    sim: &TflSim,
) -> ReplayTheater<TflSimCheckpoint> {
    let mut theater = ReplayTheater::new(tfl_recording_total_ticks(map, sim));
    theater
        .checkpoints
        .capture_if_due(sim.tick, || sim.checkpoint());
    theater
}

fn tfl_team_color_rgb8(map: &TflMap, team_index: i16) -> [u8; 3] {
    if team_index >= 0
        && let Some(film) = map.film.as_ref()
    {
        for p in &film.players {
            if p.team == team_index
                && let Some(rgb) = rgb16_to_rgb8(&p.primary)
            {
                return rgb;
            }
        }
    }
    fallback_team_color(team_index)
}

fn tfl_team_display_label(map: &TflMap, team_index: i16) -> String {
    if team_index < 0 {
        return "Enemy".to_owned();
    }
    if let Some(film) = map.film.as_ref() {
        let mut team_players = film.players.iter().filter(|p| p.team == team_index);
        if let Some(first) = team_players.next() {
            let multi = team_players.next().is_some();
            let preferred = if multi && !first.team_name.trim().is_empty() {
                first.team_name.trim()
            } else if !first.name.trim().is_empty() {
                first.name.trim()
            } else {
                first.team_name.trim()
            };
            if !preferred.is_empty() {
                return preferred.to_owned();
            }
        }
        if film.game_type == crate::tfl_hud::GAME_TYPE_SOLO && team_index != 0 {
            return "Enemy".to_owned();
        }
    }
    format!("Team {}", team_index + 1)
}

fn untracked_defs_of(sim: &TflSim) -> HashSet<FourCC> {
    sim.statistics
        .definitions
        .iter()
        .filter_map(|&(tag, flags)| (flags & MONS_FLAG_UNTRACKED != 0).then_some(tag))
        .collect()
}

fn is_tracked_tfl_monster(
    untracked: &HashSet<FourCC>,
    m: &mandrake_tfl_sim::monsters::TflMonster,
) -> bool {
    m.identifier != 0 && (m.flags & MONSTER_FLAG_DEAD) == 0 && !untracked.contains(&m.definition)
}

fn resolve_tfl_monster_name(sim: &TflSim, def: FourCC) -> String {
    let resolved = sim
        .data
        .peek_def(b"mons", def)
        .and_then(|d| d.tag(MONS_SPELLING_OFFSET))
        .and_then(|stli_id| {
            let raw = match sim.data.peek_def(b"stli", stli_id) {
                Some(s) => s.0.clone(),
                None => crate::tfl_map::tag_data(&sim.data.archive, b"stli", stli_id)?,
            };
            let list = crate::unit_info::string_list(&raw);
            let first = list.first()?;
            let text = decode_mac_trimmed(first);
            (!text.is_empty()).then_some(text)
        });
    resolved.unwrap_or_else(|| def.as_str().trim().to_owned())
}

fn tfl_monster_world_pos(sim: &TflSim, m: &mandrake_tfl_sim::monsters::TflMonster) -> [f32; 3] {
    if let Some(o) = sim.objects.get(m.object) {
        [
            o.x as f32 / 1024.0,
            o.z as f32 / 1024.0,
            o.y as f32 / 1024.0,
        ]
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn fill_tfl_alive_monsters(
    map: &TflMap,
    sim: &TflSim,
    untracked: &HashSet<FourCC>,
    out: &mut HashMap<i16, TrackedUnit<FourCC>>,
) {
    for m in &sim.monsters {
        if !is_tracked_tfl_monster(untracked, m) {
            continue;
        }
        out.insert(
            m.identifier,
            TrackedUnit {
                def_key: m.definition,
                extra_index: 0,
                team: m.team,
                color: tfl_team_color_rgb8(map, m.team),
                world_pos: tfl_monster_world_pos(sim, m),
            },
        );
    }
}

pub(super) fn build_tfl_stats_snapshot(map: &TflMap, sim: &TflSim) -> ReplayStatsSnapshot {
    let untracked = untracked_defs_of(sim);
    let mut live_by_team: BTreeMap<i16, u32> = BTreeMap::new();
    for m in &sim.monsters {
        if is_tracked_tfl_monster(&untracked, m) {
            *live_by_team.entry(m.team).or_insert(0) += 1;
        }
    }

    let player_teams: HashMap<i16, i16> = sim
        .statistics_teams()
        .ok()
        .map(|teams| {
            teams
                .player_teams
                .into_iter()
                .enumerate()
                .map(|(slot, team)| (slot as i16, team))
                .collect()
        })
        .unwrap_or_else(|| {
            map.film
                .as_ref()
                .map(|f| f.players.iter().map(|p| (p.slot as i16, p.team)).collect())
                .unwrap_or_default()
        });

    let mut damage_taken_by_team: BTreeMap<i16, i32> = BTreeMap::new();
    let mut unit_agg_by_team: BTreeMap<i16, (u32, u32, u32, i32)> = BTreeMap::new();
    for (entry, rec) in sim.statistics.palette.iter().zip(&sim.statistics.units) {
        if untracked.contains(&entry.mons) {
            continue;
        }
        let team = if entry.player >= 0 {
            player_teams.get(&entry.player).copied().unwrap_or(-1)
        } else {
            -1
        };
        let dmg_taken = rec.hit_points_and_damage.saturating_sub(rec.hit_points);
        let taken = damage_taken_by_team.entry(team).or_insert(0);
        *taken = taken.wrapping_add(dmg_taken);

        let agg = unit_agg_by_team.entry(team).or_insert((0, 0, 0, 0));
        let fielded = rec.fielded.max(0) as u32;
        let alive = rec.alive.max(0) as u32;
        agg.0 += fielded;
        agg.1 += fielded.saturating_sub(alive);
        agg.2 += rec.kills.max(0) as u32;
        agg.3 = agg.3.wrapping_add(rec.damage);
    }

    let mut rows = Vec::new();
    let mut seen_teams = HashSet::new();

    for t in &sim.statistics.teams {
        let live = live_by_team.get(&t.team).copied().unwrap_or(0);
        let (agg_total, agg_losses, agg_kills, agg_dmg_dealt) = unit_agg_by_team
            .get(&t.team)
            .copied()
            .unwrap_or((0, 0, 0, 0));
        let losses = (t.losses.max(0) as u32).max(agg_losses);
        let stat_total = (t.survivors.max(0) as u32 + losses).max(agg_total);
        let total_units = (live + losses).max(stat_total);
        let kills = (t.kills.max(0) as u32).max(agg_kills);
        let dmg_dealt_raw = if t.damage != 0 {
            t.damage
        } else {
            agg_dmg_dealt
        };
        if total_units == 0 && kills == 0 && losses == 0 {
            continue;
        }
        seen_teams.insert(t.team);
        let dmg_taken = damage_taken_by_team.get(&t.team).copied().unwrap_or(0);
        rows.push(TeamArmyRow {
            team_index: t.team,
            team_name: tfl_team_display_label(map, t.team),
            color: tfl_team_color_rgb8(map, t.team),
            alive_units: live,
            total_units,
            kills,
            losses,
            damage_dealt: mandrake_sim::statistics::format_damage(dmg_dealt_raw).max(0) as u32,
            damage_taken: mandrake_sim::statistics::format_damage(dmg_taken).max(0) as u32,
        });
    }

    let mut extra_teams: BTreeMap<i16, ()> = BTreeMap::new();
    for &team in live_by_team.keys().chain(unit_agg_by_team.keys()) {
        if !seen_teams.contains(&team) {
            extra_teams.insert(team, ());
        }
    }

    for team in extra_teams.into_keys() {
        let live = live_by_team.get(&team).copied().unwrap_or(0);
        let (stat_total, losses, kills, dmg_dealt) =
            unit_agg_by_team.get(&team).copied().unwrap_or((0, 0, 0, 0));
        let total_units = (live + losses).max(stat_total);
        if total_units == 0 && kills == 0 && losses == 0 {
            continue;
        }
        if team < 0 && live == 0 && losses == 0 && kills == 0 {
            continue;
        }
        let dmg_taken = damage_taken_by_team.get(&team).copied().unwrap_or(0);
        rows.push(TeamArmyRow {
            team_index: team,
            team_name: tfl_team_display_label(map, team),
            color: tfl_team_color_rgb8(map, team),
            alive_units: live,
            total_units,
            kills,
            losses,
            damage_dealt: mandrake_sim::statistics::format_damage(dmg_dealt).max(0) as u32,
            damage_taken: mandrake_sim::statistics::format_damage(dmg_taken).max(0) as u32,
        });
    }

    ReplayStatsSnapshot {
        current_tick: sim.tick,
        teams: rows,
    }
}

impl ReplayTheaterHost for GameView {
    type Checkpoint = TflSimCheckpoint;
    type SeekGuard = ();

    fn hud_log_label(&self) -> &'static str {
        "TFL film theater HUD"
    }

    fn replay_active(&self) -> bool {
        self.live.is_none()
    }

    fn theater(&self) -> Option<&ReplayTheater<TflSimCheckpoint>> {
        self.replay_theater.as_ref()
    }

    fn theater_mut(&mut self) -> Option<&mut ReplayTheater<TflSimCheckpoint>> {
        self.replay_theater.as_mut()
    }

    fn current_tick(&self) -> Option<u32> {
        self.replay.as_ref().map(TflReplay::tick)
    }

    fn is_paused(&self) -> bool {
        self.paused
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    fn speed_index(&self) -> i16 {
        self.speed.index()
    }

    fn set_speed_index(&mut self, index: i16) {
        self.speed.set_film_index(index);
    }

    fn speed_scale(&self) -> f32 {
        f32::from(self.speed.speed()) / 256.0
    }

    fn build_stats(&self) -> Option<ReplayStatsSnapshot> {
        self.replay
            .as_ref()
            .and_then(TflReplay::sim)
            .map(|sim| build_tfl_stats_snapshot(&self.map, sim))
    }

    fn capture_checkpoint(&self) -> Option<TflSimCheckpoint> {
        self.replay.as_ref().and_then(TflReplay::checkpoint)
    }

    fn restore_checkpoint_and_resync(&mut self, checkpoint: &TflSimCheckpoint, rewound: bool) {
        if let Some(mut sound) = self.film_sound.take() {
            sound.stop();
        }
        if let Some(replay) = self.replay.as_mut() {
            replay.restore_checkpoint(checkpoint);
        }
        self.resync_after_jump(rewound);
    }

    fn begin_seek_slice(&mut self) {}

    fn is_seek_stopped(&self) -> bool {
        !steps_on(self.replay.as_ref(), self.film_end)
            || self.replay.as_ref().is_some_and(|r| r.stop().is_some())
    }

    fn step_seek_tick(&mut self) -> bool {
        let ok = self.replay.as_mut().is_some_and(TflReplay::step);
        if !ok {
            return false;
        }
        if let Some(replay) = self.replay.as_mut() {
            let _ = replay.take_sound_events();
            if let Some(sim) = replay.sim_mut() {
                let _ = sim.take_interest_events();
                let _ = sim.take_camera_movements();
                let _ = crate::tfl_net::interface_news(sim);
            }
        }
        self.record_tfl_kills();
        self.maybe_capture_tfl_checkpoint();
        true
    }

    fn finish_seek_slice(&mut self, _guard: (), jumped: bool, stepped: u32) {
        if jumped || stepped > 0 {
            self.world = self.world.wrapping_add(1);
            if let (Some(film), Some(sim)) = (
                self.film_ui.as_mut(),
                self.replay.as_ref().and_then(TflReplay::sim),
            ) {
                film.selection.forget_removed(sim);
                if let Some(hud) = self.hud.as_mut() {
                    hud.update_selection(
                        sim,
                        &film.selection.selected,
                        crate::tfl_hud_selection::Viewer::FILM,
                    );
                }
            }
            if let Some(hud) = self.hud.as_mut()
                && let Some(r) = self.replay.as_ref()
                && let Some(sim) = r.sim()
            {
                let view = crate::world_view::tfl::interface_view(sim, r.tick());
                hud.update_owned(view);
                hud.update_scores(sim);
            }
        }
    }

    fn on_seek_finished(&mut self, _jumped: bool, _stepped: u32) {
        self.reset_speed_buffer();
    }
}

impl GameView {
    pub(super) fn replay_theater_visible(&self) -> bool {
        host::is_visible(self)
    }

    pub(super) fn is_replay_seeking(&self) -> bool {
        host::is_seeking(self)
    }

    pub(super) fn sync_replay_theater_playback(&mut self) {
        host::sync_playback(self);
    }

    pub(super) fn toggle_replay_hud(&mut self) {
        host::toggle_hud(self);
    }

    pub(super) fn handle_replay_hud_action(&mut self, action: ReplayHudAction) {
        host::handle_action(self, action);
    }

    pub(super) fn sync_replay_theater_for_render(&mut self) {
        host::sync_for_render(self);
    }

    pub(super) fn maybe_capture_tfl_checkpoint(&mut self) {
        host::maybe_capture_checkpoint(self);
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn step_replay_seek(&mut self, budget: Duration) -> bool {
        host::step_seek(self, budget)
    }

    pub(super) fn step_replay_seek_budgeted(&mut self) -> bool {
        host::step_seek_budgeted(self)
    }

    pub(super) fn reseed_tfl_alive_monsters(&mut self) {
        if self.live.is_some() || self.replay_theater.is_none() {
            return;
        }
        let Some(sim) = self.replay.as_ref().and_then(TflReplay::sim) else {
            self.replay_tracker.alive.reseed(|_| {});
            return;
        };
        self.replay_tracker.sync_untracked_defs(sim);
        let map = &self.map;
        let untracked = &self.replay_tracker.untracked_defs;
        self.replay_tracker
            .alive
            .reseed(|out| fill_tfl_alive_monsters(map, sim, untracked, out));
    }

    pub(super) fn record_tfl_kills(&mut self) {
        if self.live.is_some() {
            return;
        }
        let Some(theater) = self.replay_theater.as_mut() else {
            return;
        };
        let Some(replay) = self.replay.as_ref() else {
            return;
        };
        let current_tick = replay.tick();
        let Some(sim) = replay.sim() else {
            return;
        };
        self.replay_tracker.sync_untracked_defs(sim);
        let map = &self.map;
        let untracked = &self.replay_tracker.untracked_defs;
        let tracker = &mut self.replay_tracker.alive;
        tracker.begin_tick(|out| fill_tfl_alive_monsters(map, sim, untracked, out));
        tracker.record_disappeared(
            current_tick,
            &mut theater.kill_feed,
            |_| false,
            |id| id as u16 as u32,
            |def| resolve_tfl_monster_name(sim, def),
        );
    }

    fn reset_speed_buffer(&mut self) {
        let idx = self.speed.index();
        self.speed = GameSpeed::new(GameMode::Film, false, idx);
        if let Some(hud) = self.hud.as_mut() {
            hud.clear_speed_popup();
        }
    }

    fn resync_after_jump(&mut self, rewound: bool) {
        self.end = MapEnd::new(false);
        self.end_announced = false;
        self.motion = MotionClock::default();
        self.motion_tick = None;
        self.fraction = FRACTION_ONE;
        self.obmo = ObmoCamera::default();
        if let Some(scene) = self.scene.as_mut() {
            scene.reset_for_jump(&self.map, rewound);
        }
        self.reset_speed_buffer();
        self.reseed_tfl_alive_monsters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_hud::{ReplayHudLayout, ReplayHudRenderer, ReplayHudState};

    #[test]
    fn tfl_hidden_replay_hud_emits_zero_draws_and_ignores_pointer_events() {
        let mut state = ReplayHudState::new(3000);
        let renderer = ReplayHudRenderer::new();
        let stats = ReplayStatsSnapshot::default();
        assert!(!state.visible);
        assert!(renderer.draws(1280, 720, &state, &stats).is_empty());

        let layout = ReplayHudLayout::compute(1280, 720, true);
        let px = (layout.bar.x + 20) as f32;
        let py = (layout.bar.y + 20) as f32;
        assert_eq!(state.on_pointer_down(px, py, 1280, 720), (false, None));
        assert_eq!(state.on_pointer_move(px, py, 1280, 720), None);
    }

    #[test]
    fn tfl_precomputed_untracked_set_filters_monsters_in_o1() {
        let mut untracked = HashSet::new();
        untracked.insert(FourCC(*b"crow"));
        let mut m = mandrake_tfl_sim::monsters::TflMonster::new(7, FourCC(*b"crow"), 0, 0);
        assert!(!is_tracked_tfl_monster(&untracked, &m));
        m.definition = FourCC(*b"warr");
        assert!(is_tracked_tfl_monster(&untracked, &m));
        m.flags |= MONSTER_FLAG_DEAD;
        assert!(!is_tracked_tfl_monster(&untracked, &m));
    }
}
