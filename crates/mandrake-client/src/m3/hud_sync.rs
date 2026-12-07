use std::collections::HashMap;
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_m3_sim::{
    M3FadeState, M3GameOutcome, M3GameOutcomeKind, M3MonsterSnapshot, M3SimSnapshot,
};
use mandrake_tag::TagArchive;
use mandrake_tag::m3::M3UnitTag;

use crate::clock::Instant;
use crate::m3_audio::{M3_GAME_SOUND_CASUALTIES, M3_GAME_SOUND_CASUALTY};
use crate::m3_hud::{
    M3HudState, M3HudUnit, M3ScreenFade, M3SelectedUnitInfo, M3SelectedUnitSummary,
    M3SubtitleTracker, compute_team_vitality_pct, format_selected_unit_summary,
    load_m3_mission_title_lines,
};

use super::map::{M3Map, MARKER_FLAG_INVISIBLE, MARKER_TYPE_UNIT, tag_data};
use super::picking::monster_is_hidden_submerged_enemy;
use super::skmd::interpolate_fixed_pos;

pub(super) const END_CELEBRATION_TICKS: u32 = 300;
pub(super) const END_FADE_TICKS: u32 = 60;
pub(super) const SCRIPT_FADE_OPAQUE_THRESHOLD: f32 = 0.99;
pub(super) const MONSTER_ACTION_DYING: u8 = 13;
pub(super) const MONSTER_ACTION_DEAD: u8 = 14;
pub(super) fn compute_script_fade(fade: M3FadeState, sim_tick: u32) -> Option<M3ScreenFade> {
    let in_t = fade.fade_in_ticks.max(0) as f32;
    let out_t = fade.fade_out_ticks.max(0) as f32;
    if in_t <= 0.0 && out_t <= 0.0 {
        return None;
    }
    let elapsed = sim_tick.saturating_sub(fade.start_tick) as f32;
    let alpha = if in_t > 0.0 && elapsed < in_t {
        (elapsed / in_t) * fade.alpha
    } else if out_t > 0.0 {
        let out_elapsed = elapsed - in_t;
        if out_elapsed >= out_t {
            return None;
        }
        (1.0 - out_elapsed / out_t) * fade.alpha
    } else {
        fade.alpha
    };
    (alpha > 0.001).then_some(M3ScreenFade::world(fade.color, alpha.clamp(0.0, 1.0)))
}

pub(super) const M3_ENTRY_FADE_IN_DURATION: Duration =
    Duration::from_millis(mandrake_dialogs::fade::MYTH_II.load_fade_in_ms as u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct M3EntryFade {
    pub(super) first_frame_drawn: Option<Instant>,
    pub(super) duration: Duration,
}

impl M3EntryFade {
    pub(super) fn new() -> Self {
        Self {
            first_frame_drawn: None,
            duration: M3_ENTRY_FADE_IN_DURATION,
        }
    }

    pub(super) fn alpha(&self, now: Instant) -> f32 {
        let Some(since) = self.first_frame_drawn else {
            return 1.0;
        };
        let duration_secs = self.duration.as_secs_f64();
        if duration_secs <= 0.0 {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(since).as_secs_f64();
        (1.0 - (elapsed / duration_secs) as f32).clamp(0.0, 1.0)
    }

    pub(super) fn mark_first_frame_drawn(&mut self, now: Instant) {
        if self.first_frame_drawn.is_none() {
            self.first_frame_drawn = Some(now);
        }
    }

    pub(super) fn is_done(&self, now: Instant) -> bool {
        self.first_frame_drawn
            .is_some_and(|since| now.saturating_duration_since(since) >= self.duration)
    }
}

pub(super) fn compose_entry_fade(
    base: Option<M3ScreenFade>,
    entry_alpha: f32,
) -> Option<M3ScreenFade> {
    let entry_alpha = entry_alpha.clamp(0.0, 1.0);
    if entry_alpha <= 0.0 {
        return base;
    }
    let Some(other) = base.filter(|f| f.alpha > 0.0) else {
        return Some(M3ScreenFade::to_black(entry_alpha));
    };
    let other_alpha = other.alpha.clamp(0.0, 1.0);
    let remaining = 1.0 - entry_alpha;
    let out_alpha = (entry_alpha + other_alpha * remaining).clamp(0.0, 1.0);
    if out_alpha <= 0.0 {
        return None;
    }
    let weight = (other_alpha * remaining) / out_alpha;
    Some(M3ScreenFade {
        color: [
            other.color[0] * weight,
            other.color[1] * weight,
            other.color[2] * weight,
        ],
        alpha: out_alpha,
        under_hud: false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct M3EndGame {
    pub(super) outcome: M3GameOutcome,
    pub(super) delay_ticks_remaining: u32,
    pub(super) fade_ticks: u32,
    pub(super) min_fade_alpha: f32,
    pub(super) printed_report: bool,
}

impl M3EndGame {
    pub(super) fn with_delay(outcome: M3GameOutcome, delay_ticks_remaining: u32) -> Self {
        Self {
            outcome,
            delay_ticks_remaining,
            fade_ticks: 0,
            min_fade_alpha: 0.0,
            printed_report: false,
        }
    }

    pub(super) fn is_fading(&self) -> bool {
        self.delay_ticks_remaining == 0
    }

    pub(super) fn seed_fade_alpha(&mut self, alpha: f32) {
        let clamped = alpha.clamp(0.0, 1.0);
        if clamped > self.min_fade_alpha {
            self.min_fade_alpha = clamped;
            let seeded_ticks = (clamped * END_FADE_TICKS as f32).ceil() as u32;
            self.fade_ticks = self.fade_ticks.max(seeded_ticks.min(END_FADE_TICKS));
        }
    }

    pub(super) fn finish_delay_if_opaque(&mut self, alpha: f32) -> bool {
        if alpha >= SCRIPT_FADE_OPAQUE_THRESHOLD && self.delay_ticks_remaining > 0 {
            self.delay_ticks_remaining = 0;
            self.min_fade_alpha = 1.0;
            self.fade_ticks = END_FADE_TICKS;
            return true;
        }
        false
    }

    pub(super) fn fade_at_ticks(&self) -> M3ScreenFade {
        let alpha = (self.fade_ticks as f32 / END_FADE_TICKS as f32)
            .max(self.min_fade_alpha)
            .clamp(0.0, 1.0);
        match self.outcome.kind {
            M3GameOutcomeKind::Victory => M3ScreenFade::to_white(alpha),
            M3GameOutcomeKind::Defeat => M3ScreenFade::to_black(alpha),
        }
    }

    pub(super) fn current_fade(&self) -> Option<M3ScreenFade> {
        self.is_fading().then(|| self.fade_at_ticks())
    }

    pub(super) fn step_delay(&mut self) -> bool {
        self.delay_ticks_remaining = self.delay_ticks_remaining.saturating_sub(1);
        self.is_fading()
    }

    pub(super) fn step(&mut self) -> (M3ScreenFade, bool) {
        self.fade_ticks = self.fade_ticks.saturating_add(1);
        let done = self.fade_ticks >= END_FADE_TICKS;
        (self.fade_at_ticks(), done)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_hud_units_interpolated_with_set(
    out: &mut Vec<M3HudUnit>,
    mesh: &mandrake_tag::mesh::MeshTag,
    prev_snapshot: Option<&M3SimSnapshot>,
    snapshot: &M3SimSnapshot,
    alpha: f32,
    selected: &[i16],
    selected_scratch: &mut std::collections::HashSet<i16>,
    hovered: Option<i16>,
    local_team: i16,
) {
    out.clear();
    let use_set = selected.len() > 8;
    if use_set {
        selected_scratch.clear();
        selected_scratch.extend(selected.iter().copied());
    }
    let interp_prev = if alpha < 0.9999 { prev_snapshot } else { None };
    let a = alpha.clamp(0.0, 1.0);
    for m in snapshot
        .monsters
        .iter()
        .filter(|m| m.active && !monster_is_hidden_submerged_enemy(m, local_team))
    {
        let prev_m = interp_prev.and_then(|ps| {
            ps.monsters
                .get(m.monster_index)
                .filter(|pm| pm.monster_id == m.monster_id && pm.object_index == m.object_index)
        });
        let (world_pos, smooth) = interpolate_fixed_pos(
            mesh,
            prev_m.map(|p| (p.x, p.y, p.z)),
            (m.x, m.y, m.z),
            alpha,
        );
        let cell_pos = if smooth && let Some(pm) = prev_m {
            let ix = pm.x as f32 + m.x.saturating_sub(pm.x) as f32 * a;
            let iy = pm.y as f32 + m.y.saturating_sub(pm.y) as f32 * a;
            (ix / 512.0, iy / 512.0)
        } else {
            (m.x as f32 / 512.0, m.y as f32 / 512.0)
        };
        let health_fraction = if m.max_vitality > 0 {
            (f32::from(m.vitality) / f32::from(m.max_vitality)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let is_selected = if use_set {
            selected_scratch.contains(&m.monster_id)
        } else {
            selected.contains(&m.monster_id)
        };
        let hidden_on_minimap = local_team >= 0
            && m.team_index != local_team
            && snapshot.minimap_hidden_mons_tags.contains(&m.mons_tag);
        out.push(M3HudUnit {
            world_pos,
            cell_pos,
            mons_tag: m.mons_tag,
            team: m.team_index,
            controllable: m.controllable,
            is_ambient: m.is_ambient || hidden_on_minimap,
            submerged: m.submerged,
            selected: is_selected,
            hovered: hovered == Some(m.monster_id),
            health_fraction,
            radius_cells: 0.65,
        });
    }
}

#[cfg(test)]
pub(super) fn update_hud_units_interpolated(
    out: &mut Vec<M3HudUnit>,
    mesh: &mandrake_tag::mesh::MeshTag,
    prev_snapshot: Option<&M3SimSnapshot>,
    snapshot: &M3SimSnapshot,
    alpha: f32,
    selected: &[i16],
    hovered: Option<i16>,
) {
    let mut scratch = std::collections::HashSet::new();
    update_hud_units_interpolated_with_set(
        out,
        mesh,
        prev_snapshot,
        snapshot,
        alpha,
        selected,
        &mut scratch,
        hovered,
        0,
    );
}

fn update_hud_unit_ring_positions(
    units: &mut [M3HudUnit],
    mesh: &mandrake_tag::mesh::MeshTag,
    prev_snapshot: Option<&M3SimSnapshot>,
    snapshot: &M3SimSnapshot,
    alpha: f32,
    show_all_status_bars: bool,
    local_team: i16,
) {
    let interp_prev = if alpha < 0.9999 { prev_snapshot } else { None };
    let a = alpha.clamp(0.0, 1.0);
    for (u, m) in units.iter_mut().zip(
        snapshot
            .monsters
            .iter()
            .filter(|m| m.active && !monster_is_hidden_submerged_enemy(m, local_team)),
    ) {
        let show_status = show_all_status_bars
            && local_team >= 0
            && u.team == local_team
            && u.health_fraction > 0.0;
        if !(u.selected || u.hovered || show_status) {
            continue;
        }
        let prev_m = interp_prev.and_then(|ps| {
            ps.monsters
                .get(m.monster_index)
                .filter(|pm| pm.monster_id == m.monster_id && pm.object_index == m.object_index)
        });
        let (world_pos, smooth) = interpolate_fixed_pos(
            mesh,
            prev_m.map(|p| (p.x, p.y, p.z)),
            (m.x, m.y, m.z),
            alpha,
        );
        u.world_pos = world_pos;
        u.cell_pos = if smooth && let Some(pm) = prev_m {
            let ix = pm.x as f32 + m.x.saturating_sub(pm.x) as f32 * a;
            let iy = pm.y as f32 + m.y.saturating_sub(pm.y) as f32 * a;
            (ix / 512.0, iy / 512.0)
        } else {
            (m.x as f32 / 512.0, m.y as f32 / 512.0)
        };
    }
}

#[derive(Default)]
pub(super) struct M3HudUnitsSyncCache {
    snapshot_key: Option<(u64, u32, usize, usize, Option<u32>, i16)>,
    status_bar_active_alive: Option<(usize, usize)>,
    selected: Vec<i16>,
    hovered: Option<i16>,
    ring_alpha_bits: Option<u32>,
    show_all_status_bars: bool,
    #[cfg(test)]
    pub(super) full_rebuilds: u64,
    #[cfg(test)]
    pub(super) ring_interp_updates: u64,
}

impl M3HudUnitsSyncCache {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync(
        &mut self,
        hud_state: &mut M3HudState,
        mesh: &mandrake_tag::mesh::MeshTag,
        snapshot_rev: u64,
        prev_snapshot: Option<&M3SimSnapshot>,
        snapshot: &M3SimSnapshot,
        alpha: f32,
        selected: &[i16],
        selected_scratch: &mut std::collections::HashSet<i16>,
        hovered: Option<i16>,
        show_all_status_bars: bool,
    ) {
        let local_team = hud_state.local_team;
        let snap_key = (
            snapshot_rev,
            snapshot.tick,
            snapshot.monsters.as_ptr() as usize,
            snapshot.monsters.len(),
            prev_snapshot.map(|ps| ps.tick),
            local_team,
        );
        let status_bar_active_alive = show_all_status_bars.then(|| {
            snapshot
                .monsters
                .iter()
                .fold((0usize, 0usize), |(a, l), m| {
                    (a + usize::from(m.active), l + usize::from(m.alive))
                })
        });
        let needs_ring_interp = prev_snapshot.is_some()
            && alpha < 0.9999
            && (!selected.is_empty() || hovered.is_some() || show_all_status_bars);
        let base_changed = self.snapshot_key != Some(snap_key)
            || (show_all_status_bars && self.status_bar_active_alive != status_bar_active_alive)
            || self.selected.as_slice() != selected
            || self.hovered != hovered;

        if base_changed {
            update_hud_units_interpolated_with_set(
                &mut hud_state.units,
                mesh,
                None,
                snapshot,
                1.0,
                selected,
                selected_scratch,
                hovered,
                local_team,
            );
            if needs_ring_interp {
                update_hud_unit_ring_positions(
                    &mut hud_state.units,
                    mesh,
                    prev_snapshot,
                    snapshot,
                    alpha,
                    show_all_status_bars,
                    local_team,
                );
            }
            hud_state.units_rev = hud_state.units_rev.wrapping_add(1).max(1);
            self.snapshot_key = Some(snap_key);
            self.status_bar_active_alive = status_bar_active_alive;
            self.selected.clear();
            self.selected.extend_from_slice(selected);
            self.hovered = hovered;
            self.ring_alpha_bits = needs_ring_interp.then(|| alpha.to_bits());
            self.show_all_status_bars = show_all_status_bars;
            #[cfg(test)]
            {
                self.full_rebuilds = self.full_rebuilds.wrapping_add(1);
            }
        } else if needs_ring_interp {
            let alpha_bits = alpha.to_bits();
            if self.ring_alpha_bits != Some(alpha_bits)
                || self.show_all_status_bars != show_all_status_bars
            {
                if self.show_all_status_bars && !show_all_status_bars {
                    update_hud_unit_ring_positions(
                        &mut hud_state.units,
                        mesh,
                        None,
                        snapshot,
                        1.0,
                        true,
                        local_team,
                    );
                }
                update_hud_unit_ring_positions(
                    &mut hud_state.units,
                    mesh,
                    prev_snapshot,
                    snapshot,
                    alpha,
                    show_all_status_bars,
                    local_team,
                );
                self.ring_alpha_bits = Some(alpha_bits);
                self.show_all_status_bars = show_all_status_bars;
                #[cfg(test)]
                {
                    self.ring_interp_updates = self.ring_interp_updates.wrapping_add(1);
                }
            }
        } else if self.ring_alpha_bits.is_some() {
            update_hud_unit_ring_positions(
                &mut hud_state.units,
                mesh,
                None,
                snapshot,
                1.0,
                show_all_status_bars || self.show_all_status_bars,
                local_team,
            );
            self.ring_alpha_bits = None;
            self.show_all_status_bars = show_all_status_bars;
            #[cfg(test)]
            {
                self.ring_interp_updates = self.ring_interp_updates.wrapping_add(1);
            }
        }
    }
}

pub(super) fn hud_units_from_snapshot_for_team(
    mesh: &mandrake_tag::mesh::MeshTag,
    snapshot: &M3SimSnapshot,
    selected: &[i16],
    hovered: Option<i16>,
    local_team: i16,
) -> Vec<M3HudUnit> {
    let mut units = Vec::with_capacity(snapshot.monsters.len());
    let mut scratch = std::collections::HashSet::new();
    update_hud_units_interpolated_with_set(
        &mut units,
        mesh,
        None,
        snapshot,
        1.0,
        selected,
        &mut scratch,
        hovered,
        local_team,
    );
    units
}

#[cfg(test)]
pub(super) fn hud_units_from_snapshot(
    mesh: &mandrake_tag::mesh::MeshTag,
    snapshot: &M3SimSnapshot,
    selected: &[i16],
    hovered: Option<i16>,
) -> Vec<M3HudUnit> {
    hud_units_from_snapshot_for_team(mesh, snapshot, selected, hovered, 0)
}

pub(super) struct M3UnitNameEntry {
    pub(super) singular: String,
    pub(super) plural: String,
    pub(super) individual_names: Vec<String>,
    pub(super) flavors: Vec<String>,
    pub(super) portrait_tag: Option<FourCC>,
    pub(super) ammo_icon_tag: Option<FourCC>,
}

pub(super) fn read_stli_strings(archive: &TagArchive, id: FourCC) -> Vec<String> {
    let Some(raw) = tag_data(archive, b"stli", id) else {
        return Vec::new();
    };
    let Ok(list) = mandrake_tag::StringListTag::from_bytes(&raw) else {
        return Vec::new();
    };
    list.strings
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn read_stli_raw_lines(archive: &TagArchive, id: FourCC) -> Vec<String> {
    let Some(raw) = tag_data(archive, b"stli", id) else {
        return Vec::new();
    };
    let Ok(list) = mandrake_tag::StringListTag::from_bytes(&raw) else {
        return Vec::new();
    };
    list.strings
        .into_iter()
        .map(|s| s.trim().to_owned())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct M3NotificationStrings {
    pub(super) speed_title: String,
    pub(super) speed_labels: Vec<String>,
    pub(super) game_paused: String,
    pub(super) resume: String,
    pub(super) on_label: String,
    pub(super) off_label: String,
    pub(super) fps_title: String,
    pub(super) created_preset: String,
    pub(super) preset_units_fmt: String,
}

impl Default for M3NotificationStrings {
    fn default() -> Self {
        Self {
            speed_title: "Game Speed".to_owned(),
            speed_labels: [
                "Stopped", "1/16th", "1/8th", "1/4th", "Half", "Normal", "Double", "4x", "8x",
                "16x",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            game_paused: "GAME PAUSED".to_owned(),
            resume: "Resume".to_owned(),
            on_label: "ON".to_owned(),
            off_label: "OFF".to_owned(),
            fps_title: "Frame Rate Debug".to_owned(),
            created_preset: "Created Preset".to_owned(),
            preset_units_fmt: "%d Units".to_owned(),
        }
    }
}

impl M3NotificationStrings {
    pub(super) fn from_archive(archive: &TagArchive) -> Self {
        let mut out = Self::default();
        let inrs = read_stli_raw_lines(archive, FourCC(*b"inrs"));
        if let Some(title) = inrs.first().filter(|s| !s.is_empty()) {
            out.speed_title = title.clone();
        }
        if inrs.len() > 1 {
            let labels: Vec<String> = inrs[1..]
                .iter()
                .take_while(|s| !s.is_empty())
                .cloned()
                .collect();
            if !labels.is_empty() {
                out.speed_labels = labels;
            }
        }
        let inga = read_stli_raw_lines(archive, FourCC(*b"inga"));
        if let Some(paused) = inga.get(3).filter(|s| !s.is_empty()) {
            out.game_paused = paused.clone();
        }
        if let Some(resume) = inga.get(11).filter(|s| !s.is_empty()) {
            out.resume = resume.clone();
        }
        let inct = read_stli_raw_lines(archive, FourCC(*b"inct"));
        if let Some(on) = inct.get(1).filter(|s| !s.is_empty()) {
            out.on_label = on.clone();
        }
        if let Some(off) = inct.get(2).filter(|s| !s.is_empty()) {
            out.off_label = off.clone();
        }
        let infk = read_stli_raw_lines(archive, FourCC(*b"infk"));
        if let Some(fps) = infk.get(8).filter(|s| !s.is_empty()) {
            out.fps_title = fps.clone();
        }
        let insp = read_stli_raw_lines(archive, FourCC(*b"insp"));
        if let Some(created) = insp.first().filter(|s| !s.is_empty()) {
            out.created_preset = created.clone();
        }
        if let Some(units_fmt) = insp.get(1).filter(|s| !s.is_empty()) {
            out.preset_units_fmt = units_fmt.clone();
        }
        out
    }

    pub(super) fn speed_notification(&self, speed_index: usize) -> (String, String) {
        let value = self
            .speed_labels
            .get(speed_index)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| {
                let mult = crate::game_speed::GAME_SPEEDS
                    .get(speed_index)
                    .copied()
                    .unwrap_or(0x100)
                    >> 8;
                format!("{mult}x")
            });
        (self.speed_title.clone(), value)
    }

    pub(super) fn pause_notification(&self, paused: bool) -> (String, Option<String>) {
        if paused {
            (self.game_paused.clone(), None)
        } else {
            (self.resume.clone(), None)
        }
    }

    pub(super) fn quicksave_notification(&self, succeeded: bool) -> (String, String) {
        let status = if succeeded { "Saved" } else { "Failed" };
        ("Quicksave".to_owned(), status.to_owned())
    }

    pub(super) fn screenshot_notification(&self) -> (String, Option<String>) {
        ("Screenshot Saved".to_owned(), None)
    }

    pub(super) fn toggle_notification(&self, label: &str, enabled: bool) -> (String, String) {
        let value = if enabled {
            self.on_label.clone()
        } else {
            self.off_label.clone()
        };
        (label.to_owned(), value)
    }

    pub(super) fn fps_notification(&self, enabled: bool) -> (String, String) {
        self.toggle_notification(&self.fps_title, enabled)
    }

    pub(super) fn preset_created_notification(
        &self,
        group_idx: usize,
        unit_count: usize,
    ) -> (String, String) {
        let slot = (group_idx + 1) % 10;
        let title = format!("{} {}", self.created_preset, slot);
        let value = if self.preset_units_fmt.contains("%d") {
            self.preset_units_fmt
                .replacen("%d", &unit_count.to_string(), 1)
        } else {
            format!("{unit_count} Units")
        };
        (title, value)
    }
}

pub(super) fn load_m3_unit_names(archive: &TagArchive) -> HashMap<FourCC, M3UnitNameEntry> {
    let mut out = HashMap::new();
    for entry in archive.find_tags_by_type(FourCC::new(*b"mons")) {
        let Ok(raw) = archive.get_tag_data(entry) else {
            continue;
        };
        let read_id = |off: usize| -> Option<FourCC> {
            let b = raw.get(off..off + 4)?;
            let id = FourCC::new([b[0], b[1], b[2], b[3]]);
            (id.0 != [0, 0, 0, 0] && id.0 != [0xff, 0xff, 0xff, 0xff]).then_some(id)
        };
        let class_strings = read_id(0x1a8)
            .map(|id| read_stli_strings(archive, id))
            .unwrap_or_default();
        let singular = class_strings
            .first()
            .cloned()
            .unwrap_or_else(|| entry.name.clone());
        let plural = class_strings
            .get(1)
            .cloned()
            .unwrap_or_else(|| format!("{singular}s"));
        let individual_names = read_id(0x1ac)
            .map(|id| read_stli_strings(archive, id))
            .unwrap_or_default();
        let flavors = read_id(0x1b0)
            .map(|id| read_stli_strings(archive, id))
            .unwrap_or_default();
        let portrait_tag = read_id(0x21c);
        let ammo_icon_tag = read_id(0x228);
        out.insert(
            entry.tag_id,
            M3UnitNameEntry {
                singular,
                plural,
                individual_names,
                flavors,
                portrait_tag,
                ammo_icon_tag,
            },
        );
    }
    out
}

pub(super) fn team_vitality_pct_from_snapshot(snapshot: &M3SimSnapshot, team: i16) -> u8 {
    let entries: Vec<(i16, bool, i16, i16)> = snapshot
        .monsters
        .iter()
        .filter(|m| {
            !m.is_ambient
                && (m.active
                    || (!m.alive
                        && (m.action == MONSTER_ACTION_DYING || m.action == MONSTER_ACTION_DEAD)))
        })
        .map(|m| (m.team_index, m.alive, m.vitality, m.max_vitality))
        .collect();
    compute_team_vitality_pct(&entries, team)
}

pub(super) const M3_CASUALTY_BANNER_TICKS: u32 = 180;
pub(super) const M3_CASUALTY_COALESCE_TICKS: u32 = 22;
pub(super) const M3_CASUALTY_VOICE_COOLDOWN_TICKS: u32 = 90;

#[derive(Default)]
pub(super) struct M3CasualtyTracker {
    pub(super) alive_friendly: std::collections::HashSet<i32>,
    pub(super) initialized: bool,
    pub(super) banner_until_tick: Option<u32>,
    pub(super) banner_plural: bool,
    pub(super) pending_voice: Option<(u32, usize)>,
    pub(super) last_voice_tick: Option<u32>,
}

impl M3CasualtyTracker {
    fn observe_alive_keys(&mut self, tick: u32, alive_keys: impl Iterator<Item = i32>) {
        let current_alive: std::collections::HashSet<i32> = alive_keys.collect();
        if !self.initialized {
            self.alive_friendly = current_alive;
            self.initialized = true;
            return;
        }
        let deaths = self
            .alive_friendly
            .iter()
            .filter(|id| !current_alive.contains(id))
            .count();
        self.alive_friendly = current_alive;
        if deaths > 0 {
            self.banner_until_tick = Some(tick.saturating_add(M3_CASUALTY_BANNER_TICKS));
            let plural = deaths > 1;
            if let Some((_, sound_idx)) = self.pending_voice.as_mut() {
                *sound_idx = M3_GAME_SOUND_CASUALTIES;
                self.banner_plural = true;
            } else {
                self.banner_plural = plural;
                let ready = self.last_voice_tick.is_none_or(|last| {
                    tick.saturating_sub(last) >= M3_CASUALTY_VOICE_COOLDOWN_TICKS
                });
                if ready {
                    let sound_idx = if plural {
                        M3_GAME_SOUND_CASUALTIES
                    } else {
                        M3_GAME_SOUND_CASUALTY
                    };
                    // Match the original game sound queue's 22-tick coalescing window so rapid
                    // deaths upgrade "Casualty." to "Casualties!" instead of overlapping.
                    self.pending_voice =
                        Some((tick.saturating_add(M3_CASUALTY_COALESCE_TICKS), sound_idx));
                }
            }
        }
    }

    pub(super) fn observe_team_units(
        &mut self,
        tick: u32,
        friendly_units: impl Iterator<Item = (i16, bool)>,
    ) {
        self.observe_alive_keys(
            tick,
            friendly_units.filter_map(|(id, alive)| alive.then_some(i32::from(id))),
        );
    }

    pub(super) fn observe_snapshot(&mut self, snapshot: &M3SimSnapshot, team: i16) {
        // Key by stable slot index because killed monsters clear their datum identifier to 0
        // and shocked living monsters can have their datum identifier reassigned.
        self.observe_alive_keys(
            snapshot.tick,
            snapshot
                .monsters
                .iter()
                .filter(|m| m.team_index == team && !m.is_ambient && m.alive)
                .map(|m| m.monster_index as i32),
        );
    }

    pub(super) fn sync_baseline_snapshot(&mut self, snapshot: &M3SimSnapshot, team: i16) {
        self.alive_friendly = snapshot
            .monsters
            .iter()
            .filter(|m| m.team_index == team && !m.is_ambient && m.alive)
            .map(|m| m.monster_index as i32)
            .collect();
        self.initialized = true;
    }

    pub(super) fn poll_voice(&mut self, tick: u32) -> Option<usize> {
        let (fire_tick, sound_idx) = self.pending_voice?;
        if tick < fire_tick {
            return None;
        }
        self.pending_voice = None;
        self.last_voice_tick = Some(tick);
        Some(sound_idx)
    }

    pub(super) fn current(&self, tick: u32) -> Option<String> {
        let until = self.banner_until_tick?;
        (tick <= until).then(|| {
            if self.banner_plural {
                "Casualties!".to_string()
            } else {
                "Casualty.".to_string()
            }
        })
    }
}

pub(super) fn selected_summary_from_snapshot(
    snapshot: &M3SimSnapshot,
    selected: &[i16],
    unit_names: &HashMap<FourCC, M3UnitNameEntry>,
    local_team: i16,
) -> Option<M3SelectedUnitSummary> {
    if selected.is_empty() {
        return None;
    }
    let mut fallbacks: Vec<String> = Vec::with_capacity(selected.len());
    let mut matched: Vec<&M3MonsterSnapshot> = Vec::with_capacity(selected.len());
    for &id in selected {
        if let Some(m) = snapshot
            .monsters
            .iter()
            .find(|m| m.monster_id == id && m.active && m.alive)
        {
            matched.push(m);
            fallbacks.push(m.unit_tag.to_string());
        }
    }
    let infos: Vec<M3SelectedUnitInfo<'_>> = matched
        .iter()
        .enumerate()
        .map(|(idx, m)| {
            let is_local_team = local_team >= 0 && m.team_index == local_team;
            if let Some(entry) = unit_names.get(&m.mons_tag) {
                let individual_name = if entry.individual_names.is_empty() {
                    None
                } else {
                    let i = (m.monster_id.unsigned_abs() as usize) % entry.individual_names.len();
                    Some(entry.individual_names[i].as_str())
                };
                let flavor = if entry.flavors.is_empty() {
                    None
                } else {
                    let i = (m.monster_id.unsigned_abs() as usize) % entry.flavors.len();
                    Some(entry.flavors[i].as_str())
                };
                M3SelectedUnitInfo {
                    singular_name: entry.singular.as_str(),
                    plural_name: entry.plural.as_str(),
                    individual_name,
                    flavor,
                    portrait_tag: entry.portrait_tag,
                    ammo_icon_tag: entry.ammo_icon_tag,
                    ammo_remaining: m.ammo_remaining,
                    is_local_team,
                    vitality: m.vitality,
                    max_vitality: m.max_vitality,
                    kills: m.kills,
                    experience: m.experience,
                    levels_survived: m.levels_survived,
                }
            } else {
                let fallback = fallbacks[idx].as_str();
                M3SelectedUnitInfo {
                    singular_name: fallback,
                    plural_name: fallback,
                    individual_name: None,
                    flavor: None,
                    portrait_tag: None,
                    ammo_icon_tag: None,
                    ammo_remaining: m.ammo_remaining,
                    is_local_team,
                    vitality: m.vitality,
                    max_vitality: m.max_vitality,
                    kills: m.kills,
                    experience: m.experience,
                    levels_survived: m.levels_survived,
                }
            }
        })
        .collect();
    format_selected_unit_summary(&infos)
}

pub(super) fn initial_m3_hud_state_for_team(
    map: &M3Map,
    snapshot: Option<&M3SimSnapshot>,
    local_team: i16,
    is_multiplayer: bool,
    alliances: [u16; 16],
) -> M3HudState {
    let units = if let Some(snap) = snapshot {
        hud_units_from_snapshot_for_team(&map.mesh.mesh, snap, &[], None, local_team)
    } else {
        let half_w = f32::from(map.mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(map.mesh.mesh.cell_height) * 0.5;
        let unit_palettes: Vec<_> = map
            .mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == MARKER_TYPE_UNIT)
            .collect();
        map.mesh
            .mesh
            .markers
            .iter()
            .filter(|m| m.marker_type == MARKER_TYPE_UNIT && m.flags & MARKER_FLAG_INVISIBLE == 0)
            .map(|m| {
                let col = m.x as f32 / 512.0;
                let row = m.y as f32 / 512.0;
                let y = m.z as f32 / 512.0;
                let pal = unit_palettes.get(m.palette_index as usize);
                let team = pal.map_or(0, |p| p.team_index());
                let (mons_tag, is_ambient) = pal.map_or((FourCC::new([0; 4]), false), |p| {
                    let Some(u_raw) = tag_data(&map.archive, b"unit", p.tag_id) else {
                        return (FourCC::new([0; 4]), false);
                    };
                    let Ok(unit) = M3UnitTag::from_bytes(&u_raw) else {
                        return (FourCC::new([0; 4]), false);
                    };
                    let Some(m_raw) = tag_data(&map.archive, b"mons", unit.monster_tag) else {
                        return (unit.monster_tag, false);
                    };
                    let has_amb_tag = m_raw.len() >= 0x190
                        && m_raw[0x18c..0x190] != [0xff, 0xff, 0xff, 0xff]
                        && m_raw[0x18c..0x190] != [0, 0, 0, 0];
                    let mons_flags = m_raw
                        .get(0..4)
                        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
                    let hidden_on_minimap = local_team >= 0
                        && team != local_team
                        && (mons_flags
                            & mandrake_m3_sim::data::MONS_DEF_FLAG_INVISIBLE_ON_OVERHEAD_MAP)
                            != 0;
                    let mclass = m_raw
                        .get(0x1b6..0x1b8)
                        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
                    (
                        unit.monster_tag,
                        has_amb_tag || mclass == 5 || mclass == 6 || hidden_on_minimap,
                    )
                });
                let controllable = local_team >= 0
                    && team == local_team
                    && !is_ambient
                    && pal.is_none_or(|p| (p.flags & 0x1) == 0);
                M3HudUnit {
                    world_pos: [half_w - col, y, row - half_d],
                    cell_pos: (col, row),
                    mons_tag,
                    team,
                    controllable,
                    is_ambient,
                    submerged: false,
                    selected: false,
                    hovered: false,
                    health_fraction: 1.0,
                    radius_cells: 0.65,
                }
            })
            .collect()
    };
    let (subtitle, subtitle_alpha, dialogue_history) = snapshot
        .map(|s| {
            let tracker = subtitle_tracker_from_snapshot(&map.archive, s);
            let history = tracker.history().to_vec();
            let (text, alpha) = tracker
                .current(s.tick)
                .map_or((None, 0), |(t, a)| (Some(t.to_owned()), a));
            (text, alpha, history)
        })
        .unwrap_or_else(|| (None, 0, Vec::new()));
    M3HudState {
        title_lines: load_m3_mission_title_lines(&map.archive, &map.mesh),
        subtitle,
        subtitle_alpha,
        dialogue_history,
        local_team,
        is_multiplayer,
        alliances,
        team_vitality_pct: snapshot.map_or(100, |s| team_vitality_pct_from_snapshot(s, local_team)),
        units,
        ..M3HudState::default()
    }
}

pub(super) fn subtitle_tracker_from_snapshot(
    archive: &TagArchive,
    snapshot: &M3SimSnapshot,
) -> M3SubtitleTracker {
    let mut tracker = M3SubtitleTracker::default();
    for ev in &snapshot.narration_events {
        if let Some(sub) = ev
            .subtitle
            .clone()
            .or_else(|| mandrake_m3_sim::data::resolve_sound_subtitle(archive, ev.sound_tag))
        {
            tracker.push(ev.tick, sub);
        }
    }
    if tracker.current(snapshot.tick).is_none()
        && let Some(sub) = snapshot.subtitle.as_deref().filter(|s| !s.is_empty())
    {
        tracker.push(snapshot.tick, sub);
    }
    tracker
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::app::game_scene::FrameScene;
    use crate::args::Args;
    use crate::controls::Controls;

    use super::super::hud_sync::*;

    use super::super::skmd::*;
    use super::super::test_support::*;

    use super::super::game_scene::*;

    #[test]
    fn end_game_victory_white_and_defeat_black_fades_exit_cleanly() {
        let mut victory = M3EndGame::with_delay(
            M3GameOutcome {
                kind: M3GameOutcomeKind::Victory,
                end_tick: 100,
                failed_objective: false,
            },
            0,
        );
        assert_eq!(victory.current_fade(), Some(M3ScreenFade::to_white(0.0)));
        let mut done = false;
        let mut last_fade = victory.current_fade().expect("fading");
        for _ in 0..END_FADE_TICKS {
            let (f, d) = victory.step();
            last_fade = f;
            done = d;
        }
        assert!(done);
        assert_eq!(last_fade, M3ScreenFade::to_white(1.0));

        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
        app.trigger_end_game_with_delay(
            M3GameOutcome {
                kind: M3GameOutcomeKind::Defeat,
                end_tick: 200,
                failed_objective: true,
            },
            0,
        );
        assert_eq!(app.hud_state.fade, Some(M3ScreenFade::to_black(0.0)));
        assert!(!app.wants_exit());
        for _ in 0..END_FADE_TICKS {
            app.step_observer();
        }
        assert!(app.wants_exit());
        assert_eq!(app.hud_state.fade, Some(M3ScreenFade::to_black(1.0)));
    }

    #[test]
    fn end_game_celebration_delay_steps_sim_before_fading_and_exiting() {
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
        let start_tick = app.sim_tick;
        app.trigger_end_game_with_delay(
            M3GameOutcome {
                kind: M3GameOutcomeKind::Victory,
                end_tick: start_tick,
                failed_objective: false,
            },
            END_CELEBRATION_TICKS,
        );
        assert_eq!(app.hud_state.fade, None);
        assert!(!app.wants_exit());
        assert!(
            !app.emitted_narrator_sounds.iter().any(|&(_, idx, tag)| {
                idx == crate::m3_audio::M3_GAME_SOUND_GAME_OVER || tag == FourCC(*b"gaov")
            }),
            "single-player end_game should not emit Game Over narrator sound"
        );

        for _ in 0..(END_CELEBRATION_TICKS - 1) {
            app.step_observer();
        }
        assert_eq!(app.sim_tick, start_tick + END_CELEBRATION_TICKS - 1);
        assert_eq!(app.hud_state.fade, None);
        assert!(!app.wants_exit());

        app.step_observer();
        assert_eq!(app.sim_tick, start_tick + END_CELEBRATION_TICKS);
        assert_eq!(app.hud_state.fade, Some(M3ScreenFade::to_white(0.0)));
        assert!(!app.wants_exit());

        for _ in 0..END_FADE_TICKS {
            app.step_observer();
        }
        assert_eq!(app.sim_tick, start_tick + END_CELEBRATION_TICKS);
        assert!(app.wants_exit());
        assert_eq!(app.hud_state.fade, Some(M3ScreenFade::to_white(1.0)));
    }

    #[test]
    fn end_game_script_fade_to_white_is_monotonic_and_skips_double_fade() {
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
        let mut snap = test_snapshot(Vec::new());
        snap.tick = 100;
        snap.fade = Some(M3FadeState {
            color: [1.0, 1.0, 1.0],
            alpha: 1.0,
            fade_in_ticks: 60,
            fade_out_ticks: 0,
            start_tick: 100,
        });
        app.latest_snapshot = Some(snap);
        app.trigger_end_game_with_delay(
            M3GameOutcome {
                kind: M3GameOutcomeKind::Victory,
                end_tick: 100,
                failed_objective: false,
            },
            END_CELEBRATION_TICKS,
        );

        let mut prev_alpha = 0.0_f32;
        let mut steps = 0_u32;
        while !app.wants_exit() && steps < END_CELEBRATION_TICKS {
            if let Some(s) = app.latest_snapshot.as_mut() {
                s.tick += 1;
            }
            app.step_observer();
            steps += 1;
            let alpha = app.hud_state.fade.map_or(0.0, |f| f.alpha);
            assert!(
                alpha >= prev_alpha - 1e-6,
                "fade alpha dropped from {prev_alpha} to {alpha} at step {steps}"
            );
            prev_alpha = alpha;
        }
        assert!(app.wants_exit());
        assert!(
            steps <= 65,
            "should exit promptly once scripted fade reaches full white, took {steps} steps"
        );
        assert_eq!(app.hud_state.fade, Some(M3ScreenFade::to_white(1.0)));

        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut partial_app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
        let mut partial_snap = test_snapshot(Vec::new());
        partial_snap.tick = 200;
        partial_snap.fade = Some(M3FadeState {
            color: [1.0, 1.0, 1.0],
            alpha: 1.0,
            fade_in_ticks: 60,
            fade_out_ticks: 0,
            start_tick: 170,
        });
        partial_app.latest_snapshot = Some(partial_snap);
        partial_app.trigger_end_game_with_delay(
            M3GameOutcome {
                kind: M3GameOutcomeKind::Victory,
                end_tick: 200,
                failed_objective: false,
            },
            1,
        );

        partial_app.step_observer();
        let handoff_alpha = partial_app.hud_state.fade.expect("fading").alpha;
        assert!(
            handoff_alpha >= 0.5 - 1e-6,
            "handoff alpha should carry forward scripted fade (0.5), got {handoff_alpha}"
        );
        let mut prev = handoff_alpha;
        let mut fade_steps = 0_u32;
        while !partial_app.wants_exit() && fade_steps < END_FADE_TICKS {
            partial_app.step_observer();
            fade_steps += 1;
            let alpha = partial_app.hud_state.fade.expect("fading").alpha;
            assert!(
                alpha >= prev - 1e-6,
                "partial handoff alpha dropped from {prev} to {alpha} at step {fade_steps}"
            );
            prev = alpha;
        }
        assert!(partial_app.wants_exit());
        assert_eq!(fade_steps, 30);
        assert_eq!(
            partial_app.hud_state.fade,
            Some(M3ScreenFade::to_white(1.0))
        );
    }

    #[test]
    fn team_vitality_excludes_inactive_reinforcements_but_counts_dead_casualties() {
        let active_full = make_monster(1, 0, 0, 0, true, *b"warr");
        let mut inactive_unspawned = make_monster(2, 0, 0, 0, false, *b"02kv");
        inactive_unspawned.active = false;
        inactive_unspawned.alive = false;
        inactive_unspawned.action = 0;

        let snap_before = test_snapshot(vec![active_full.clone(), inactive_unspawned.clone()]);
        assert_eq!(team_vitality_pct_from_snapshot(&snap_before, 0), 100);

        let mut dead_casualty = make_monster(3, 0, 0, 0, true, *b"warr");
        dead_casualty.active = false;
        dead_casualty.alive = false;
        dead_casualty.vitality = 0;
        dead_casualty.action = MONSTER_ACTION_DEAD;

        let snap_after = test_snapshot(vec![active_full, inactive_unspawned, dead_casualty]);
        assert_eq!(team_vitality_pct_from_snapshot(&snap_after, 0), 50);
    }

    #[test]
    fn casualty_tracker_triggers_on_friendly_death_and_expires() {
        let mut tracker = M3CasualtyTracker::default();
        tracker.observe_team_units(10, [(1, true), (2, true)].into_iter());
        assert_eq!(tracker.current(10), None);
        assert_eq!(tracker.poll_voice(10), None);

        tracker.observe_team_units(50, [(1, true), (2, false)].into_iter());
        assert_eq!(tracker.current(50).as_deref(), Some("Casualty."));
        assert_eq!(
            tracker.poll_voice(50 + M3_CASUALTY_COALESCE_TICKS - 1),
            None
        );
        assert_eq!(
            tracker.poll_voice(50 + M3_CASUALTY_COALESCE_TICKS),
            Some(M3_GAME_SOUND_CASUALTY)
        );
        assert_eq!(
            tracker.current(50 + M3_CASUALTY_BANNER_TICKS).as_deref(),
            Some("Casualty.")
        );
        assert_eq!(tracker.current(50 + M3_CASUALTY_BANNER_TICKS + 1), None);
    }

    #[test]
    fn casualty_tracker_coalesces_plural_and_throttles_cooldown() {
        let mut tracker = M3CasualtyTracker::default();
        tracker.observe_team_units(10, [(1, true), (2, true), (3, true), (4, true)].into_iter());

        tracker.observe_team_units(
            50,
            [(1, false), (2, true), (3, true), (4, true)].into_iter(),
        );
        assert_eq!(tracker.current(50).as_deref(), Some("Casualty."));
        tracker.observe_team_units(
            60,
            [(1, false), (2, false), (3, true), (4, true)].into_iter(),
        );
        assert_eq!(tracker.current(60).as_deref(), Some("Casualties!"));
        assert_eq!(
            tracker.poll_voice(50 + M3_CASUALTY_COALESCE_TICKS),
            Some(M3_GAME_SOUND_CASUALTIES)
        );

        let fired_at = 50 + M3_CASUALTY_COALESCE_TICKS;
        tracker.observe_team_units(
            fired_at + 10,
            [(1, false), (2, false), (3, false), (4, true)].into_iter(),
        );
        assert_eq!(
            tracker.poll_voice(fired_at + 10 + M3_CASUALTY_COALESCE_TICKS),
            None
        );

        let after_cooldown = fired_at + M3_CASUALTY_VOICE_COOLDOWN_TICKS;
        tracker.observe_team_units(
            after_cooldown,
            [(1, false), (2, false), (3, false), (4, false)].into_iter(),
        );
        assert_eq!(
            tracker.poll_voice(after_cooldown + M3_CASUALTY_COALESCE_TICKS),
            Some(M3_GAME_SOUND_CASUALTY)
        );

        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
        app.casualty_tracker
            .observe_team_units(0, [(1, true), (2, true)].into_iter());
        app.casualty_tracker
            .observe_team_units(1, [(1, false), (2, true)].into_iter());
        for _ in 0..=M3_CASUALTY_COALESCE_TICKS {
            app.step_sim_once();
        }
        assert!(
            app.emitted_narrator_sounds
                .iter()
                .any(|&(_, idx, tag)| idx == M3_GAME_SOUND_CASUALTY && tag == FourCC(*b"casu")),
            "expected casualty narrator sound on friendly death"
        );
    }

    #[test]
    fn casualty_tracker_detects_death_with_cleared_id_and_ignores_reassigned_id() {
        let mut unit_a = make_monster(10, 0, 0, 0, true, *b"warr");
        let unit_b = make_monster(20, 0, 0, 0, true, *b"warr");
        let mut snap = test_snapshot(vec![unit_a.clone(), unit_b.clone()]);
        snap.tick = 10;

        let mut tracker = M3CasualtyTracker::default();
        tracker.observe_snapshot(&snap, 0);
        assert_eq!(tracker.current(10), None);

        unit_a.monster_id = 99;
        let mut shocked = test_snapshot(vec![unit_a.clone(), unit_b.clone()]);
        shocked.tick = 20;
        tracker.observe_snapshot(&shocked, 0);
        assert_eq!(
            tracker.current(20),
            None,
            "reassigning a living unit's datum identifier must not trigger a false casualty"
        );
        assert_eq!(tracker.poll_voice(20 + M3_CASUALTY_COALESCE_TICKS), None);

        unit_a.alive = false;
        unit_a.active = false;
        unit_a.monster_id = 0;
        let mut killed = test_snapshot(vec![unit_a, unit_b]);
        killed.tick = 30;
        tracker.observe_snapshot(&killed, 0);
        assert_eq!(tracker.current(30).as_deref(), Some("Casualty."));
        assert_eq!(
            tracker.poll_voice(30 + M3_CASUALTY_COALESCE_TICKS),
            Some(M3_GAME_SOUND_CASUALTY)
        );

        let mut team_tracker = M3CasualtyTracker::default();
        team_tracker.observe_team_units(0, [(10, true), (20, true)].into_iter());
        team_tracker.observe_team_units(5, [(0, false), (20, true)].into_iter());
        assert_eq!(team_tracker.current(5).as_deref(), Some("Casualty."));
        assert_eq!(
            team_tracker.poll_voice(5 + M3_CASUALTY_COALESCE_TICKS),
            Some(M3_GAME_SOUND_CASUALTY)
        );
    }

    #[test]
    fn hud_units_sync_cache_gates_sub_tick_rebuilds_and_interpolates_active_rings() {
        let map = test_map();
        let mesh = map.mesh.mesh;
        let mut prev_a = make_monster(1, 10 * 512, 20 * 512, 0, true, *b"warr");
        prev_a.monster_index = 0;
        prev_a.object_index = 0;
        let mut prev_b = make_monster(2, 30 * 512, 40 * 512, 0, true, *b"arch");
        prev_b.monster_index = 1;
        prev_b.object_index = 1;
        let mut prev_snap = test_snapshot(vec![prev_a, prev_b]);
        prev_snap.tick = 10;

        let mut cur_a = make_monster(1, 12 * 512, 20 * 512, 0, true, *b"warr");
        cur_a.monster_index = 0;
        cur_a.object_index = 0;
        let mut cur_b = make_monster(2, 32 * 512, 40 * 512, 0, true, *b"arch");
        cur_b.monster_index = 1;
        cur_b.object_index = 1;
        let mut cur_snap = test_snapshot(vec![cur_a, cur_b]);
        cur_snap.tick = 11;

        let mut hud_state = M3HudState::default();
        let mut cache = M3HudUnitsSyncCache::default();
        let mut scratch = std::collections::HashSet::new();

        cache.sync(
            &mut hud_state,
            &mesh,
            1,
            Some(&prev_snap),
            &cur_snap,
            0.25,
            &[],
            &mut scratch,
            None,
            false,
        );
        assert_eq!(cache.full_rebuilds, 1);
        assert_eq!(cache.ring_interp_updates, 0);
        assert_eq!(hud_state.units_rev, 1);
        assert!((hud_state.units[0].cell_pos.0 - 12.0).abs() < 1e-4);

        for alpha in [0.5, 0.75, 0.9] {
            cache.sync(
                &mut hud_state,
                &mesh,
                1,
                Some(&prev_snap),
                &cur_snap,
                alpha,
                &[],
                &mut scratch,
                None,
                false,
            );
        }
        assert_eq!(cache.full_rebuilds, 1);
        assert_eq!(cache.ring_interp_updates, 0);
        assert_eq!(hud_state.units_rev, 1);

        cache.sync(
            &mut hud_state,
            &mesh,
            1,
            Some(&prev_snap),
            &cur_snap,
            0.25,
            &[1],
            &mut scratch,
            None,
            false,
        );
        assert_eq!(cache.full_rebuilds, 2);
        assert_eq!(hud_state.units_rev, 2);
        assert!(hud_state.units[0].selected);
        assert!((hud_state.units[0].cell_pos.0 - 10.5).abs() < 1e-4);
        assert!((hud_state.units[1].cell_pos.0 - 32.0).abs() < 1e-4);

        cache.sync(
            &mut hud_state,
            &mesh,
            1,
            Some(&prev_snap),
            &cur_snap,
            0.75,
            &[1],
            &mut scratch,
            None,
            false,
        );
        assert_eq!(cache.full_rebuilds, 2);
        assert_eq!(cache.ring_interp_updates, 1);
        assert_eq!(hud_state.units_rev, 2);
        assert!((hud_state.units[0].cell_pos.0 - 11.5).abs() < 1e-4);
        assert!((hud_state.units[1].cell_pos.0 - 32.0).abs() < 1e-4);

        cache.sync(
            &mut hud_state,
            &mesh,
            1,
            Some(&prev_snap),
            &cur_snap,
            1.0,
            &[1],
            &mut scratch,
            None,
            false,
        );
        assert_eq!(cache.full_rebuilds, 2);
        assert_eq!(cache.ring_interp_updates, 2);
        assert!((hud_state.units[0].cell_pos.0 - 12.0).abs() < 1e-4);

        cur_snap.tick = 12;
        cache.sync(
            &mut hud_state,
            &mesh,
            2,
            Some(&prev_snap),
            &cur_snap,
            0.5,
            &[1],
            &mut scratch,
            None,
            false,
        );
        assert_eq!(cache.full_rebuilds, 3);
        assert_eq!(hud_state.units_rev, 3);
    }

    #[test]
    fn hud_unit_indicators_interpolate_between_prev_and_cur_snapshots() {
        let map = test_map();
        let mut prev_m = make_monster(7, 4096, 6144, 0, true, *b"bers");
        prev_m.monster_index = 0;
        prev_m.object_index = 3;
        prev_m.z = 512;
        let mut cur_m = make_monster(7, 4608, 6656, 0, true, *b"bers");
        cur_m.monster_index = 0;
        cur_m.object_index = 3;
        cur_m.z = 1024;

        let prev_snap = test_snapshot(vec![prev_m.clone()]);
        let cur_snap = test_snapshot(vec![cur_m.clone()]);
        let mut units = Vec::new();

        update_hud_units_interpolated(
            &mut units,
            &map.mesh.mesh,
            Some(&prev_snap),
            &cur_snap,
            0.0,
            &[7],
            None,
        );
        assert_eq!(units.len(), 1);
        let p0 = units[0].world_pos;
        let c0 = units[0].cell_pos;

        update_hud_units_interpolated(
            &mut units,
            &map.mesh.mesh,
            Some(&prev_snap),
            &cur_snap,
            0.5,
            &[7],
            None,
        );
        let pm = units[0].world_pos;
        let cm = units[0].cell_pos;

        update_hud_units_interpolated(
            &mut units,
            &map.mesh.mesh,
            Some(&prev_snap),
            &cur_snap,
            1.0,
            &[7],
            None,
        );
        let p1 = units[0].world_pos;
        let c1 = units[0].cell_pos;

        for axis in 0..3 {
            let expected = (p0[axis] + p1[axis]) * 0.5;
            assert!((pm[axis] - expected).abs() < 1e-5);
        }
        assert!((cm.0 - (c0.0 + c1.0) * 0.5).abs() < 1e-5);
        assert!((cm.1 - (c0.1 + c1.1) * 0.5).abs() < 1e-5);

        let (mesh_pm, _) =
            interpolate_monster_transform(&map.mesh.mesh, Some(&prev_m), &cur_m, 0.5);
        for axis in 0..3 {
            assert!((pm[axis] - mesh_pm[axis]).abs() < 1e-5);
        }
    }

    #[test]
    fn m3_entry_fade_timing_and_composition() {
        let t0 = Instant::now();
        let mut fade = M3EntryFade::new();
        assert_eq!(fade.duration, Duration::from_millis(500));
        assert_eq!(fade.alpha(t0), 1.0);
        assert!(!fade.is_done(t0));
        assert_eq!(fade.alpha(t0 + Duration::from_secs(5)), 1.0);
        assert!(!fade.is_done(t0 + Duration::from_secs(5)));

        let t1 = t0 + Duration::from_millis(400);
        fade.mark_first_frame_drawn(t1);
        assert_eq!(fade.alpha(t1), 1.0);
        assert!(!fade.is_done(t1));

        let mid = t1 + M3_ENTRY_FADE_IN_DURATION / 2;
        assert!((fade.alpha(mid) - 0.5).abs() < 0.01);
        assert!(!fade.is_done(mid));

        let end = t1 + M3_ENTRY_FADE_IN_DURATION;
        assert_eq!(fade.alpha(end), 0.0);
        assert!(fade.is_done(end));

        assert_eq!(compose_entry_fade(None, 0.0), None);
        assert_eq!(
            compose_entry_fade(None, 0.5),
            Some(M3ScreenFade::to_black(0.5))
        );
        assert_eq!(
            compose_entry_fade(Some(M3ScreenFade::to_black(1.0)), 0.5),
            Some(M3ScreenFade::to_black(1.0))
        );
        let white_under_half_black =
            compose_entry_fade(Some(M3ScreenFade::to_white(1.0)), 0.5).expect("composed fade");
        assert!((white_under_half_black.alpha - 1.0).abs() < 1e-5);
        for c in white_under_half_black.color {
            assert!((c - 0.5).abs() < 1e-5);
        }
        assert_eq!(
            compose_entry_fade(Some(M3ScreenFade::to_white(0.75)), 1.0),
            Some(M3ScreenFade::to_black(1.0))
        );
        assert_eq!(
            compose_entry_fade(Some(M3ScreenFade::to_white(0.75)), 0.0),
            Some(M3ScreenFade::to_white(0.75))
        );
    }

    #[test]
    fn script_fade_with_zero_fade_in_starts_opaque_and_fades_out() {
        let fade = M3FadeState {
            color: [0.0, 0.0, 0.0],
            alpha: 1.0,
            fade_in_ticks: 0,
            fade_out_ticks: 60,
            start_tick: 0,
        };
        assert_eq!(
            compute_script_fade(fade, 0),
            Some(M3ScreenFade::world([0.0, 0.0, 0.0], 1.0))
        );
        let mid = compute_script_fade(fade, 30).expect("midway through fade-out");
        assert!(mid.under_hud);
        assert!((mid.alpha - 0.5).abs() < 0.01);
        assert_eq!(compute_script_fade(fade, 60), None);

        let mut prev_alpha = 1.0_f32;
        for tick in 0..=60 {
            let entry_alpha = (1.0 - (tick as f32 / 15.0)).clamp(0.0, 1.0);
            let combined = compose_entry_fade(compute_script_fade(fade, tick), entry_alpha)
                .map_or(0.0, |f| f.alpha);
            assert!(
                combined <= prev_alpha + 1e-4,
                "fade alpha increased from {prev_alpha} to {combined} at tick {tick}"
            );
            prev_alpha = combined;
        }
        assert_eq!(prev_alpha, 0.0);
    }

    #[test]
    fn minimap_hidden_mons_flag_hides_non_allied_only() {
        let map = test_map();
        let hidden_tag = FourCC(*b"12wp");
        let enemy_tag = FourCC(*b"thmy");

        let ally_with_flag = make_monster(1, 4096, 4096, 0, true, hidden_tag.0);
        let gate_obj = make_monster(2, 6144, 6144, 2, false, hidden_tag.0);
        let real_enemy = make_monster(3, 8192, 8192, 1, false, enemy_tag.0);

        let mut snap = test_snapshot(vec![ally_with_flag, gate_obj, real_enemy]);
        snap.minimap_hidden_mons_tags = vec![hidden_tag];

        let units = hud_units_from_snapshot(&map.mesh.mesh, &snap, &[], None);
        assert_eq!(units.len(), 3);
        assert!(
            !units[0].is_ambient,
            "allied team-0 unit must keep its minimap blip"
        );
        assert!(
            units[1].is_ambient,
            "non-allied unit with invisible-on-overhead-map flag must be hidden from minimap blips"
        );
        assert!(
            !units[2].is_ambient,
            "normal enemy unit must remain visible as a red minimap blip"
        );
    }

    #[test]
    fn selected_summary_uses_local_team_for_ammo_icon_visibility() {
        let mut unit_names = HashMap::new();
        let mons = FourCC(*b"dwrf");
        unit_names.insert(
            mons,
            M3UnitNameEntry {
                singular: "Dwarf".to_owned(),
                plural: "Dwarves".to_owned(),
                individual_names: Vec::new(),
                flavors: Vec::new(),
                portrait_tag: None,
                ammo_icon_tag: Some(FourCC(*b"CI06")),
            },
        );

        let mut team3_unit = make_monster(10, 0, 0, 3, true, *b"dwrf");
        team3_unit.mons_tag = mons;
        team3_unit.ammo_remaining = 4;

        let mut team0_unit = make_monster(20, 1024, 0, 0, false, *b"dwrf");
        team0_unit.mons_tag = mons;
        team0_unit.ammo_remaining = 4;

        let snap = test_snapshot(vec![team3_unit, team0_unit]);

        let own = selected_summary_from_snapshot(&snap, &[10], &unit_names, 3)
            .expect("team 3 unit summary");
        assert_eq!(own.ammo_icon, Some((FourCC(*b"CI06"), 4)));

        let enemy = selected_summary_from_snapshot(&snap, &[20], &unit_names, 3)
            .expect("team 0 enemy summary");
        assert_eq!(enemy.ammo_icon, None);

        let observer_view = selected_summary_from_snapshot(&snap, &[10], &unit_names, -1)
            .expect("observer unit summary");
        assert_eq!(observer_view.ammo_icon, None);
    }

    #[test]
    fn hud_units_submerged_and_minimap_hidden_respect_non_zero_local_team() {
        let map = test_map();
        let hidden_tag = FourCC(*b"gate");

        let mut own_sub = make_monster(1, 0, 0, 3, true, *b"wigh");
        own_sub.submerged = true;
        let mut own_hidden = make_monster(2, 512, 0, 3, true, *b"gate");
        own_hidden.mons_tag = hidden_tag;
        let mut enemy_sub = make_monster(3, 1024, 0, 0, false, *b"wigh");
        enemy_sub.submerged = true;
        let mut enemy_hidden = make_monster(4, 1536, 0, 0, false, *b"gate");
        enemy_hidden.mons_tag = hidden_tag;

        let mut snap = test_snapshot(vec![own_sub, own_hidden, enemy_sub, enemy_hidden]);
        snap.minimap_hidden_mons_tags.push(hidden_tag);

        let units_team3 = hud_units_from_snapshot_for_team(&map.mesh.mesh, &snap, &[], None, 3);
        assert_eq!(units_team3.len(), 3);
        assert!(units_team3.iter().any(|u| u.team == 3 && u.submerged));
        assert!(
            !units_team3.iter().any(|u| u.team == 0 && u.submerged),
            "submerged team 0 enemy must be hidden from team 3"
        );
        assert!(
            units_team3
                .iter()
                .any(|u| u.team == 3 && u.mons_tag == hidden_tag && !u.is_ambient),
            "own team's minimap-hidden unit stays visible"
        );
        assert!(
            units_team3
                .iter()
                .any(|u| u.team == 0 && u.mons_tag == hidden_tag && u.is_ambient),
            "enemy team's minimap-hidden unit is masked"
        );

        let units_observer = hud_units_from_snapshot_for_team(&map.mesh.mesh, &snap, &[], None, -1);
        assert_eq!(
            units_observer.len(),
            4,
            "observer must see submerged units on all teams"
        );
    }
}
