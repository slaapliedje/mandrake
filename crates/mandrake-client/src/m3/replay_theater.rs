use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(all(test, feature = "slow-tests"))]
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_m3_sim::{M3DeathVisualEvent, M3Sim, M3SimCheckpoint, M3SimSnapshot};

use crate::game_speed::GAME_SPEEDS;
use crate::replay_hud::host::{self, AliveUnitTracker, ReplayTheaterHost, TrackedUnit};
use crate::replay_hud::{
    KillFeedEntry, ReplayStatsSnapshot, ReplayTheater, TeamArmyRow, fallback_team_color,
    rgb16_to_rgb8,
};

use super::game_scene::{M3SceneJumpReset, M3WindowApp};
use super::hud_sync::{M3CasualtyTracker, subtitle_tracker_from_snapshot};

const MIN_REPLAY_SPEED_INDEX: usize = 3;
const MAX_REPLAY_SPEED_INDEX: usize = 9;

#[derive(Default)]
pub(super) struct M3ReplayTracker {
    pub(super) alive: AliveUnitTracker<i16, (FourCC, FourCC)>,
}

pub(super) fn m3_recording_total_ticks(sim: &M3Sim) -> u32 {
    let last_cmd = sim.data.film.tick_commands.last().map_or(0, |tc| tc.tick);
    sim.data.film.header.end_tick.max(last_cmd)
}

pub(super) fn new_m3_replay_theater(sim: &M3Sim) -> ReplayTheater<M3SimCheckpoint> {
    let mut theater = ReplayTheater::new(m3_recording_total_ticks(sim));
    theater
        .checkpoints
        .capture_if_due(sim.tick, || sim.checkpoint());
    theater
}

fn m3_team_color_rgb8(sim: &M3Sim, team_index: i16) -> [u8; 3] {
    if team_index >= 0 {
        for p in &sim.data.film.header.players {
            if p.team == team_index
                && !p.is_observer()
                && let Some(rgb) = rgb16_to_rgb8(&p.primary_color)
            {
                return rgb;
            }
        }
    }
    fallback_team_color(team_index)
}

fn m3_team_display_label(sim: &M3Sim, team_index: i16) -> String {
    if team_index < 0 {
        return "Enemy".to_owned();
    }
    let mut team_players = sim
        .data
        .film
        .header
        .players
        .iter()
        .filter(|p| p.team == team_index && !p.is_observer());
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
        if first.is_computer() {
            return "Enemy".to_owned();
        }
    }
    if !sim.is_network_game() && sim.data.film.header.mode != 1 && team_index != 0 {
        return "Enemy".to_owned();
    }
    format!("Team {}", team_index + 1)
}

fn is_tracked_m3_sim_monster(sim: &M3Sim, m: &mandrake_m3_sim::setup::M3Monster) -> bool {
    if m.identifier == 0 || !m.alive {
        return false;
    }
    let active = sim
        .objects
        .get(m.object_index)
        .is_some_and(|o| (o.flags & mandrake_m3_sim::physics::OBJ_FLAG_INACTIVE) == 0);
    if !active {
        return false;
    }
    let is_ambient = sim
        .data
        .monster_defs
        .get(&m.monster_tag)
        .is_some_and(|d| d.is_ambient() || d.monster_class() == 6);
    !is_ambient
}

fn resolve_m3_monster_name(
    unit_names: &HashMap<FourCC, super::hud_sync::M3UnitNameEntry>,
    (monster_tag, unit_tag): (FourCC, FourCC),
) -> String {
    unit_names
        .get(&monster_tag)
        .filter(|e| !e.singular.is_empty())
        .map(|e| e.singular.clone())
        .unwrap_or_else(|| unit_tag.as_str().trim().to_owned())
}

fn fill_m3_alive_monsters(sim: &M3Sim, out: &mut HashMap<i16, TrackedUnit<(FourCC, FourCC)>>) {
    for (mi, m) in sim.monsters.iter().enumerate() {
        if !is_tracked_m3_sim_monster(sim, m) {
            continue;
        }
        let world_pos = sim.objects.get(m.object_index).map_or([0.0; 3], |o| {
            [o.x as f32 / 512.0, o.z as f32 / 512.0, o.y as f32 / 512.0]
        });
        out.insert(
            m.identifier,
            TrackedUnit {
                def_key: (m.monster_tag, m.unit_tag),
                extra_index: mi as u32,
                team: m.team,
                color: m3_team_color_rgb8(sim, m.team),
                world_pos,
            },
        );
    }
}

pub(super) fn build_m3_stats_snapshot(
    sim: &M3Sim,
    latest_snapshot: Option<&M3SimSnapshot>,
) -> ReplayStatsSnapshot {
    let report = sim.carnage_report();
    let mut live_by_team: BTreeMap<i16, u32> = BTreeMap::new();
    if let Some(snap) = latest_snapshot {
        for m in &snap.monsters {
            if m.active && m.alive && !m.is_ambient {
                *live_by_team.entry(m.team_index).or_insert(0) += 1;
            }
        }
    } else {
        for m in &sim.monsters {
            if is_tracked_m3_sim_monster(sim, m) {
                *live_by_team.entry(m.team).or_insert(0) += 1;
            }
        }
    }

    let mut rows = Vec::new();
    let mut seen_teams = HashSet::new();

    for t in &report.teams {
        let live = live_by_team
            .get(&t.team_index)
            .copied()
            .unwrap_or(t.units_alive);
        let losses = t.casualties;
        let total_units = (live + losses).max(t.units_total);
        if total_units == 0 && t.kills == 0 && losses == 0 {
            continue;
        }
        seen_teams.insert(t.team_index);
        rows.push(TeamArmyRow {
            team_index: t.team_index,
            team_name: m3_team_display_label(sim, t.team_index),
            color: m3_team_color_rgb8(sim, t.team_index),
            alive_units: live,
            total_units,
            kills: t.kills,
            losses,
            damage_dealt: t.damage_dealt,
            damage_taken: t.damage_taken,
        });
    }

    for (team_index, live) in live_by_team {
        if seen_teams.contains(&team_index) || live == 0 {
            continue;
        }
        let st = sim.team_stats.get(&team_index).copied().unwrap_or_default();
        let total_units = live + st.casualties;
        rows.push(TeamArmyRow {
            team_index,
            team_name: m3_team_display_label(sim, team_index),
            color: m3_team_color_rgb8(sim, team_index),
            alive_units: live,
            total_units,
            kills: st.kills,
            losses: st.casualties,
            damage_dealt: st.damage_dealt,
            damage_taken: st.damage_taken,
        });
    }

    ReplayStatsSnapshot {
        current_tick: sim.tick,
        teams: rows,
    }
}

impl ReplayTheaterHost for M3WindowApp {
    type Checkpoint = M3SimCheckpoint;
    type SeekGuard = ();

    fn hud_log_label(&self) -> &'static str {
        "Myth III film theater HUD"
    }

    fn replay_active(&self) -> bool {
        self.is_replay && self.net.is_none()
    }

    fn theater(&self) -> Option<&ReplayTheater<M3SimCheckpoint>> {
        self.replay_theater.as_ref()
    }

    fn theater_mut(&mut self) -> Option<&mut ReplayTheater<M3SimCheckpoint>> {
        self.replay_theater.as_mut()
    }

    fn current_tick(&self) -> Option<u32> {
        self.sim.as_ref().map(|s| s.tick)
    }

    fn is_paused(&self) -> bool {
        self.hud_state.paused
    }

    fn set_paused(&mut self, paused: bool) {
        self.hud_state.paused = paused;
        if paused {
            self.hud_state.hints_open = false;
        }
    }

    fn speed_index(&self) -> i16 {
        self.speed_index as i16
    }

    fn set_speed_index(&mut self, index: i16) {
        let clamped = (index as usize).clamp(
            MIN_REPLAY_SPEED_INDEX,
            MAX_REPLAY_SPEED_INDEX.min(GAME_SPEEDS.len().saturating_sub(1)),
        );
        self.speed_index = clamped;
        self.speed_accum = 0;
    }

    fn speed_scale(&self) -> f32 {
        f32::from(GAME_SPEEDS[self.speed_index]) / 256.0
    }

    fn build_stats(&self) -> Option<ReplayStatsSnapshot> {
        self.sim
            .as_ref()
            .map(|sim| build_m3_stats_snapshot(sim, self.latest_snapshot.as_ref()))
    }

    fn capture_checkpoint(&self) -> Option<M3SimCheckpoint> {
        self.sim.as_ref().map(M3Sim::checkpoint)
    }

    fn restore_checkpoint_and_resync(&mut self, checkpoint: &M3SimCheckpoint, rewound: bool) {
        self.audio.stop_all();
        if let Some(sim) = self.sim.as_mut() {
            sim.restore_checkpoint(checkpoint);
            let _ = sim.drain_sound_events();
            let _ = sim.drain_narration_events();
            let _ = sim.drain_blood_marks();
            let _ = sim.drain_ground_stains();
            let _ = sim.drain_death_events();
            let _ = sim.drain_explosion_events();
        }
        self.resync_after_jump(rewound);
    }

    fn begin_seek_slice(&mut self) {}

    fn is_seek_stopped(&self) -> bool {
        self.sim
            .as_ref()
            .is_none_or(|s| s.tick >= m3_recording_total_ticks(s))
    }

    fn step_seek_tick(&mut self) -> bool {
        let deaths = match self.sim.as_mut() {
            Some(sim) => match sim.step() {
                Ok(()) => {
                    let _ = sim.drain_sound_events();
                    let _ = sim.drain_narration_events();
                    self.pending_blood_marks.extend(sim.drain_blood_marks());
                    self.pending_ground_stains.extend(sim.drain_ground_stains());
                    let deaths = sim.drain_death_events();
                    let _ = sim.drain_explosion_events();
                    self.sim_tick = sim.tick;
                    deaths
                }
                Err(_) => return false,
            },
            None => return false,
        };
        self.record_m3_kills(&deaths);
        self.maybe_capture_m3_checkpoint();
        true
    }

    fn finish_seek_slice(&mut self, _guard: (), _jumped: bool, stepped: u32) {
        if stepped > 0
            && let Some(sim) = self.sim.as_ref()
        {
            let snap = sim.snapshot();
            self.sim_tick = snap.tick;
            self.casualty_tracker.observe_snapshot(&snap, 0);
            self.prev_snapshot = None;
            self.latest_snapshot = Some(snap);
            self.snapshot_rev = self.snapshot_rev.wrapping_add(1).max(1);
        }
    }

    fn on_seek_finished(&mut self, jumped: bool, stepped: u32) {
        self.speed_accum = 0;
        if jumped || stepped > 0 {
            self.sync_hud_from_snapshot();
        }
    }
}

impl M3WindowApp {
    pub(super) fn is_replay_seeking(&self) -> bool {
        host::is_seeking(self)
    }

    pub(super) fn sync_replay_theater_playback(&mut self) {
        host::sync_playback(self);
    }

    pub(super) fn toggle_replay_hud(&mut self) {
        host::toggle_hud(self);
    }

    pub(super) fn replay_hud_on_move(&mut self, x: f32, y: f32, size: (u32, u32)) -> bool {
        let ui = self.ui_for_size(size);
        let (lx, ly) = ui.to_logical(x, y);
        host::on_pointer_move(
            self,
            lx as f32,
            ly as f32,
            ui.logical.0 as i32,
            ui.logical.1 as i32,
        )
    }

    pub(super) fn replay_hud_on_left_down(&mut self, x: f32, y: f32, size: (u32, u32)) -> bool {
        let ui = self.ui_for_size(size);
        let (lx, ly) = ui.to_logical(x, y);
        host::on_pointer_down(
            self,
            lx as f32,
            ly as f32,
            ui.logical.0 as i32,
            ui.logical.1 as i32,
        )
    }

    pub(super) fn replay_hud_on_left_up(&mut self) -> bool {
        host::on_pointer_up(self)
    }

    pub(super) fn replay_hud_contains(&self, x: f32, y: f32, size: (u32, u32)) -> bool {
        let ui = self.ui_for_size(size);
        let (lx, ly) = ui.to_logical(x, y);
        host::contains_point(
            self,
            lx as f32,
            ly as f32,
            ui.logical.0 as i32,
            ui.logical.1 as i32,
        )
    }

    pub(super) fn sync_replay_theater_for_render(&mut self) {
        host::sync_for_render(self);
    }

    pub(super) fn maybe_capture_m3_checkpoint(&mut self) {
        host::maybe_capture_checkpoint(self);
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn step_replay_seek(&mut self, budget: Duration) -> bool {
        host::step_seek(self, budget)
    }

    pub(super) fn step_replay_seek_budgeted(&mut self) -> bool {
        host::step_seek_budgeted(self)
    }

    pub(super) fn reseed_m3_alive_monsters(&mut self) {
        if !self.is_replay || self.net.is_some() || self.replay_theater.is_none() {
            return;
        }
        let Some(sim) = self.sim.as_ref() else {
            self.replay_tracker.alive.reseed(|_| {});
            return;
        };
        self.replay_tracker
            .alive
            .reseed(|out| fill_m3_alive_monsters(sim, out));
    }

    pub(super) fn record_m3_kills(&mut self, deaths: &[M3DeathVisualEvent]) {
        if !self.is_replay || self.net.is_some() {
            return;
        }
        let Some(theater) = self.replay_theater.as_mut() else {
            return;
        };
        let Some(sim) = self.sim.as_ref() else {
            return;
        };
        let unit_names = &self.unit_names;
        let tracker = &mut self.replay_tracker.alive;
        tracker.begin_tick(|out| fill_m3_alive_monsters(sim, out));

        for ev in deaths {
            let Some((victim_id, info)) = tracker.lookup_by_extra_index(ev.monster_index as u32)
            else {
                continue;
            };
            tracker.mark_recorded(victim_id);
            let victim_name =
                tracker.resolve_name(info.def_key, |key| resolve_m3_monster_name(unit_names, key));
            theater.kill_feed.record(KillFeedEntry {
                tick: ev.tick,
                victim_id: victim_id as u16 as u32,
                victim_name,
                victim_team: info.team,
                victim_color: info.color,
                killer_name: None,
                killer_team: None,
                killer_color: None,
                world_pos: Some(info.world_pos),
            });
        }

        tracker.record_disappeared(
            sim.tick,
            &mut theater.kill_feed,
            |_| false,
            |id| id as u16 as u32,
            |key| resolve_m3_monster_name(unit_names, key),
        );
    }

    fn resync_after_jump(&mut self, rewound: bool) {
        self.pending_blood_marks.clear();
        self.pending_ground_stains.clear();
        if let Some(rm) = self.ragdolls.as_mut() {
            rm.clear();
        }
        self.ground_markers.clear_timed();
        self.ground_markers.clear_preview();
        self.end_game = None;
        self.exit = false;
        self.speed_accum = 0;
        self.selected_unit_ids.clear();
        self.hovered_monster_id = None;
        if let Some(sim) = self.sim.as_ref() {
            self.sim_tick = sim.tick;
            let snap = sim.snapshot();
            self.subtitle_tracker = subtitle_tracker_from_snapshot(&self.map.archive, &snap);
            self.casualty_tracker = M3CasualtyTracker::default();
            self.casualty_tracker.observe_snapshot(&snap, 0);
            self.prev_snapshot = None;
            self.latest_snapshot = Some(snap);
            self.snapshot_rev = self.snapshot_rev.wrapping_add(1).max(1);
        }
        self.pending_scene_jump_reset = Some(if rewound {
            M3SceneJumpReset::RewindAll
        } else {
            match self.pending_scene_jump_reset {
                Some(M3SceneJumpReset::RewindAll) => M3SceneJumpReset::RewindAll,
                _ => M3SceneJumpReset::ForwardVfx,
            }
        });
        self.reseed_m3_alive_monsters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replay_hud::{ReplayHudLayout, ReplayHudRenderer, ReplayHudState};

    #[test]
    fn m3_hidden_replay_hud_emits_zero_draws_and_ignores_pointer_events() {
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
}
