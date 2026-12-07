use mandrake_common::game_options;
use mandrake_tag::mesh::MarkerPaletteEntry;

use super::{M3MultiplayerState, M3UnitTradeRow, M3UnitTradingState};
use crate::data::M3Data;

pub const UNIT_TRADE_GRACE_TICKS: u32 = 30;

pub(crate) fn indexed_unit_palettes(data: &M3Data) -> Vec<(usize, &MarkerPaletteEntry)> {
    data.mesh
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .enumerate()
        .collect()
}

pub(crate) fn is_eligible_team_unit_palette(pal: &MarkerPaletteEntry, team: i16) -> bool {
    (pal.flags & 0x38) == 0 && pal.team_index() == team
}

pub(crate) fn is_ambient_unit_palette(data: &M3Data, pal: &MarkerPaletteEntry) -> bool {
    data.unit_defs
        .get(&pal.tag_id)
        .and_then(|u| data.monster_defs.get(&u.monster_tag))
        .is_some_and(|d| d.is_ambient() || d.monster_class() == 6)
}

pub(crate) struct RowTradeMarkers {
    pub(crate) fixed_active: usize,
    pub(crate) tradable_pals: Vec<(usize, MarkerPaletteEntry)>,
    pub(crate) marker_indices: Vec<(usize, usize)>,
}

pub(crate) fn collect_row_trade_markers(
    data: &M3Data,
    unit_palettes: &[(usize, MarkerPaletteEntry)],
    team: i16,
    row: &M3UnitTradeRow,
) -> RowTradeMarkers {
    let difficulty = data.film.header.difficulty;
    let matches_row = |p: &MarkerPaletteEntry| {
        is_eligible_team_unit_palette(p, team)
            && p.tag_id == row.unit_tag
            && ((p.flags & 0x1) != 0) == row.uncontrollable
    };

    let fixed_pal_indices: Vec<usize> = unit_palettes
        .iter()
        .filter(|(_, p)| matches_row(p) && (p.flags & 0x2) == 0)
        .map(|&(pal_idx, _)| pal_idx)
        .collect();

    let fixed_active = data
        .mesh
        .mesh
        .markers
        .iter()
        .filter(|marker| {
            marker.marker_type == 3
                && difficulty >= marker.difficulty_flags
                && (marker.flags & 1) == 0
                && fixed_pal_indices.contains(&(marker.palette_index as usize))
        })
        .count();

    let tradable_pals: Vec<(usize, MarkerPaletteEntry)> = unit_palettes
        .iter()
        .filter(|(_, p)| matches_row(p) && (p.flags & 0x2) != 0)
        .cloned()
        .collect();

    let mut marker_indices = Vec::new();
    for (marker_idx, marker) in data.mesh.mesh.markers.iter().enumerate() {
        if marker.marker_type != 3 || difficulty < marker.difficulty_flags {
            continue;
        }
        if let Some((pos, _)) = tradable_pals
            .iter()
            .enumerate()
            .find(|(_, (pal_idx, _))| marker.palette_index as usize == *pal_idx)
        {
            marker_indices.push((marker_idx, pos));
        }
    }

    RowTradeMarkers {
        fixed_active,
        tradable_pals,
        marker_indices,
    }
}

pub(crate) fn build_unit_trade_rows(data: &M3Data, team: i16) -> Vec<M3UnitTradeRow> {
    let difficulty = data.film.header.difficulty;
    let mut rows: Vec<M3UnitTradeRow> = Vec::new();
    let mut has_tradable: Vec<bool> = Vec::new();

    for (pal_idx, pal) in indexed_unit_palettes(data) {
        if !is_eligible_team_unit_palette(pal, team) || is_ambient_unit_palette(data, pal) {
            continue;
        }
        let uncontrollable = (pal.flags & 0x1) != 0;
        let pal_tradable = (pal.flags & 0x2) != 0;
        let at = match rows
            .iter()
            .position(|r| r.unit_tag == pal.tag_id && r.uncontrollable == uncontrollable)
        {
            Some(i) => i,
            None if rows.len() < 16 => {
                let cost = data
                    .unit_defs
                    .get(&pal.tag_id)
                    .and_then(|u| data.monster_defs.get(&u.monster_tag))
                    .map_or(1, |d| d.i16_at(0x1f6).max(0));
                rows.push(M3UnitTradeRow {
                    team,
                    unit_tag: pal.tag_id,
                    uncontrollable,
                    adjustable: false,
                    placed: 0,
                    current: 0,
                    minimum: 0,
                    maximum: 0,
                    cost,
                });
                has_tradable.push(false);
                rows.len() - 1
            }
            None => continue,
        };
        if pal_tradable {
            has_tradable[at] = true;
        }
        for m in &data.mesh.mesh.markers {
            if m.marker_type != 3 || m.palette_index as usize != pal_idx {
                continue;
            }
            if difficulty < m.difficulty_flags {
                continue;
            }
            let r = &mut rows[at];
            if (m.flags & 1) == 0 {
                r.maximum = r.maximum.saturating_add(1);
                r.placed = r.placed.saturating_add(1);
                r.current = r.current.saturating_add(1);
                if !pal_tradable {
                    r.minimum = r.minimum.saturating_add(1);
                }
            } else if pal_tradable {
                r.maximum = r.maximum.saturating_add(1);
            }
        }
    }

    for (row, tradable) in rows.iter_mut().zip(has_tradable) {
        row.adjustable = !row.uncontrollable && tradable && row.minimum < row.maximum;
    }

    rows.sort_by(|a, b| {
        b.adjustable
            .cmp(&a.adjustable)
            .then_with(|| b.cost.cmp(&a.cost))
            .then_with(|| b.maximum.cmp(&a.maximum))
            .then_with(|| a.unit_tag.0.cmp(&b.unit_tag.0))
    });
    rows
}

impl M3MultiplayerState {
    pub fn init_unit_trading(&mut self, data: &M3Data) {
        if !self.enabled {
            return;
        }
        for team_rec in &mut self.teams {
            if !team_rec.occupied {
                continue;
            }
            let rows = build_unit_trade_rows(data, team_rec.team);
            let budget: i32 = rows
                .iter()
                .map(|r| i32::from(r.placed).saturating_mul(i32::from(r.cost)))
                .sum();
            team_rec.trade_budget = budget;
            team_rec.trade_rows = rows;
        }
    }

    pub fn unit_trading_state(&self, team: i16, options: u32) -> Option<M3UnitTradingState> {
        if !self.enabled {
            return None;
        }
        let ti = usize::try_from(team).ok()?;
        let team_rec = self.teams.get(ti)?;
        if !team_rec.occupied {
            return None;
        }
        let spent: i32 = team_rec
            .trade_rows
            .iter()
            .map(|r| i32::from(r.current).saturating_mul(i32::from(r.cost)))
            .sum();
        Some(M3UnitTradingState {
            team,
            allowed: (options & game_options::UNIT_TRADING) != 0
                && self.planning_ticks_remaining > 0
                && !team_rec.eliminated
                && !team_rec.unit_trading_applied,
            unit_trading_applied: team_rec.unit_trading_applied,
            budget: team_rec.trade_budget,
            spent,
            rows: team_rec.trade_rows.clone(),
        })
    }
}
