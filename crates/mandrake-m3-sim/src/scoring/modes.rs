use mandrake_common::game_options;

use super::{
    END_GAME_COUNTDOWN_TICKS, FLAG_REACH_RADIUS, FLAG_SETTLE_TICKS, M3GameType, M3MultiplayerState,
    STAMPEDE_REACH_RADIUS,
};
use crate::M3Sim;
use crate::monsters::{MONS_FLAG_INACTIVE, distance_2d};
use crate::physics::OBJ_FLAG_INACTIVE;
use crate::setup::M3Monster;
use crate::snapshot::{M3GameOutcome, M3GameOutcomeKind};

impl M3MultiplayerState {
    pub fn init_objective_tracking(&mut self, monsters: &[M3Monster]) {
        if !self.enabled {
            return;
        }
        self.prev_prey_alive.clear();
        self.prev_assassin_alive.clear();
        for (mi, m) in monsters.iter().enumerate() {
            if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
                continue;
            }
            if (m.flags2 & 0x800) != 0 {
                self.seen_flagged_monsters = true;
                self.prev_assassin_alive.insert(mi);
            }
            if (m.flags2 & 0x2000) != 0 {
                self.seen_prey_monsters = true;
                self.prev_prey_alive.insert(mi);
            }
        }
    }
}

impl M3Sim {
    pub fn is_network_game(&self) -> bool {
        self.mp_state.enabled
    }

    pub fn game_over(&self) -> bool {
        if let Some(at) = self.mp_state.ended_at {
            return self.tick >= at.saturating_add(END_GAME_COUNTDOWN_TICKS);
        }
        false
    }

    pub fn local_player_team(&self) -> i16 {
        if !self.mp_state.enabled {
            return 0;
        }
        self.mp_state
            .player_team(self.data.film.header.local_player)
    }

    pub fn local_game_outcome(&self) -> Option<M3GameOutcome> {
        if !self.mp_state.enabled {
            return self.map_actions.game_outcome;
        }
        if let Some(winning_team) = self.mp_state.winning_team {
            let local_team = self.local_player_team();
            let kind = if local_team >= 0 && local_team == winning_team {
                M3GameOutcomeKind::Victory
            } else {
                M3GameOutcomeKind::Defeat
            };
            return Some(M3GameOutcome {
                kind,
                end_tick: self.mp_state.ended_at.unwrap_or(self.tick),
                failed_objective: false,
            });
        }
        self.map_actions.game_outcome
    }

    pub fn eliminate_team(&mut self, team: i16) {
        let Ok(ti) = usize::try_from(team) else {
            return;
        };
        let Some(rec) = self.mp_state.teams.get_mut(ti) else {
            return;
        };
        if rec.eliminated || !rec.occupied {
            return;
        }
        rec.eliminated = true;
        for m in &mut self.monsters {
            if m.team == team && m.alive {
                m.controllable = false;
                m.owner_player = -1;
            }
        }
    }

    pub(crate) fn update_mp_scoring(&mut self) {
        if !self.mp_state.enabled {
            return;
        }
        if self.mp_state.ended_at.is_some() {
            return;
        }

        if self.map_actions.game_outcome.is_some() && self.mp_state.ended_at.is_none() {
            self.mp_state.ended_at = Some(self.tick);
            if self.mp_state.winning_team.is_none() {
                let wt = match self.map_actions.game_outcome.map(|o| o.kind) {
                    Some(M3GameOutcomeKind::Victory) => 0,
                    _ => 1,
                };
                self.mp_state.winning_team = Some(wt);
            }
            self.rebuild_mp_rankings();
            return;
        }

        let in_planning = self.mp_state.planning_ticks_remaining > 0;
        if in_planning {
            self.mp_state.planning_ticks_remaining -= 1;
            let any_human_active = self.any_active_human_player();
            self.rebuild_mp_rankings();
            if !any_human_active && !self.mp_state.players.is_empty() {
                self.finalize_winning_team(None);
            }
            return;
        }

        let game_type = self.mp_state.game_type;
        let options = self.data.film.header.game_options_flags;
        let cooperative = (options & game_options::COOPERATIVE) != 0;
        let deathmatch = (options & game_options::DEATHMATCH) != 0;
        let is_solo = self.is_solo_game();
        let tick = self.tick;

        self.update_objective_kill_scoring(game_type, tick);

        let settled = self.update_flag_scoring(game_type, tick);

        let team_count = self.mp_state.teams.len().min(16);
        let mut live_units_per_team = [0u32; 16];
        let mut live_flagged_per_team = [0i32; 16];
        let mut survivors_per_team = [0u32; 16];
        let mut live_flagged_total = 0i32;
        let mut live_prey_total = 0i32;

        for m in &self.monsters {
            if !m.alive || m.identifier == 0 {
                continue;
            }
            let mons_def = self.data.monster_defs.get(&m.monster_tag);
            let monster_class = mons_def.map_or(0, crate::data::MonsterDef::monster_class);
            if let Ok(ti) = usize::try_from(m.team)
                && ti < 16
                && !matches!(monster_class, 5 | 6)
                && self.monster_player_owned(m, is_solo)
            {
                survivors_per_team[ti] += 1;
            }
            if (m.flags & MONS_FLAG_INACTIVE) != 0 {
                continue;
            }
            let is_ambient = mons_def.is_some_and(|d| d.is_ambient() || d.monster_class() == 6);
            if (m.flags2 & 0x800) != 0 {
                self.mp_state.seen_flagged_monsters = true;
                live_flagged_total += 1;
                if let Ok(ti) = usize::try_from(m.team)
                    && ti < team_count
                {
                    live_flagged_per_team[ti] += 1;
                }
            }
            if (m.flags2 & 0x2000) != 0 {
                self.mp_state.seen_prey_monsters = true;
                live_prey_total += 1;
            }
            if !is_ambient
                && let Ok(ti) = usize::try_from(m.team)
                && ti < team_count
            {
                live_units_per_team[ti] += 1;
            }
        }

        for ti in 0..team_count {
            let team_i16 = ti as i16;
            let rec = &mut self.mp_state.teams[ti];
            if !rec.occupied {
                continue;
            }
            match game_type {
                M3GameType::BodyCount => {
                    let net = self.statistics.team_net_damage(team_i16);
                    rec.score = net;
                    if net > rec.best_score {
                        rec.best_score = net;
                        rec.best_tick = tick;
                    }
                }
                M3GameType::StealTheBacon | M3GameType::LastManOnTheHill => {
                    if rec.flags_held > 0 {
                        rec.flag_time = rec.flag_time.saturating_add(1);
                    }
                    rec.score = i32::from(rec.flags_held);
                }
                M3GameType::CaptureTheFlag
                | M3GameType::BallsOnParade
                | M3GameType::Territories
                | M3GameType::Captures
                | M3GameType::None => {
                    rec.score = i32::from(rec.flags_held);
                }
                M3GameType::ScavengerHunt | M3GameType::FlagRally => {
                    rec.score = rec.taken_count;
                }
                M3GameType::KingOfTheHill => {
                    if rec.flags_held > 0 {
                        rec.flag_time = rec.flag_time.saturating_add(1);
                    }
                    rec.score = rec.flag_time;
                }
                M3GameType::Stampede | M3GameType::Assassin | M3GameType::Hunting => {}
            }
        }

        if !cooperative {
            for ti in 0..team_count {
                let rec = &self.mp_state.teams[ti];
                if !rec.occupied || rec.eliminated {
                    continue;
                }
                let no_players = rec.active_players == 0;
                let no_units = !deathmatch && live_units_per_team[ti] == 0;
                let lost_ctf_flag = matches!(
                    game_type,
                    M3GameType::CaptureTheFlag | M3GameType::BallsOnParade
                ) && !self.mp_state.flags.records.is_empty()
                    && rec.flags_held == 0;
                let lost_assassin_target = game_type == M3GameType::Assassin
                    && self.mp_state.seen_flagged_monsters
                    && live_flagged_per_team[ti] == 0;

                if no_players || no_units || lost_ctf_flag || lost_assassin_target {
                    self.eliminate_team(ti as i16);
                }
            }
        }

        let mut alive_teams = 0usize;
        let mut last_alive_team: Option<i16> = None;
        for rec in &self.mp_state.teams {
            if rec.occupied && !rec.eliminated {
                alive_teams += 1;
                last_alive_team = Some(rec.team);
            }
        }

        if !cooperative && self.mp_state.occupied_teams >= 2 && alive_teams == 2 {
            let _ = self.data.break_all_alliances();
        }

        let mut should_end = false;
        let mut forced_winner: Option<i16> = None;

        if !cooperative {
            let last_standing = (self.mp_state.occupied_teams >= 2 && alive_teams <= 1)
                || (self.mp_state.occupied_teams == 1 && alive_teams == 0);
            if last_standing {
                if let Some(winner) = last_alive_team {
                    self.apply_last_team_standing_bonus(
                        winner,
                        &live_flagged_per_team[..team_count],
                        live_prey_total,
                    );
                    if !matches!(
                        game_type,
                        M3GameType::BodyCount
                            | M3GameType::KingOfTheHill
                            | M3GameType::Stampede
                            | M3GameType::Hunting
                    ) {
                        forced_winner = Some(winner);
                    }
                }
                should_end = true;
            }
        }

        if !self.mp_state.players.is_empty() && !self.any_active_human_player() {
            should_end = true;
        }

        if !should_end {
            match game_type {
                M3GameType::ScavengerHunt | M3GameType::FlagRally => {
                    let target = i32::from(self.mp_state.flags.numbered);
                    if target > 0
                        && let Some(rec) = self
                            .mp_state
                            .teams
                            .iter()
                            .find(|t| t.occupied && t.taken_count >= target)
                    {
                        forced_winner = Some(rec.team);
                        should_end = true;
                    }
                }
                M3GameType::Territories | M3GameType::Captures => {
                    let target = self.mp_state.flags.unnumbered;
                    if target > 0
                        && let Some(rec) = self
                            .mp_state
                            .teams
                            .iter()
                            .find(|t| t.occupied && t.flags_held >= target)
                    {
                        forced_winner = Some(rec.team);
                        should_end = true;
                    }
                }
                M3GameType::Stampede
                    if self.mp_state.seen_flagged_monsters && live_flagged_total == 0 =>
                {
                    should_end = true;
                }
                M3GameType::Hunting if self.mp_state.seen_prey_monsters && live_prey_total == 0 => {
                    should_end = true;
                }
                _ => {}
            }
        }

        if !should_end && let Some(rem) = self.mp_state.time_remaining.as_mut() {
            if *rem > 0 {
                *rem -= 1;
            }
            if *rem == 0 {
                if game_type.supports_sudden_death() && !settled {
                    self.mp_state.overtime = true;
                } else {
                    self.mp_state.overtime = false;
                    should_end = true;
                }
            }
        }

        self.rebuild_mp_rankings_with_survivors(&survivors_per_team);

        if should_end {
            self.finalize_winning_team(forced_winner);
        }
    }

    fn any_active_human_player(&self) -> bool {
        self.mp_state
            .players
            .iter()
            .any(|p| !p.is_computer && !p.is_observer && !p.dropped && p.team >= 0)
    }

    fn update_objective_kill_scoring(&mut self, game_type: M3GameType, tick: u32) {
        match game_type {
            M3GameType::Hunting => {
                for (mi, m) in self.monsters.iter().enumerate() {
                    if (m.flags2 & 0x2000) == 0 {
                        self.mp_state.prev_prey_alive.remove(&mi);
                        continue;
                    }
                    let alive = m.alive && m.identifier != 0 && (m.flags & MONS_FLAG_INACTIVE) == 0;
                    if alive {
                        self.mp_state.seen_prey_monsters = true;
                        self.mp_state.prev_prey_alive.insert(mi);
                    } else if self.mp_state.prev_prey_alive.remove(&mi)
                        && let Some((_, killer_team)) = m.last_attacker
                        && let Ok(ti) = usize::try_from(killer_team)
                        && let Some(rec) = self.mp_state.teams.get_mut(ti)
                    {
                        rec.score = rec.score.saturating_add(1);
                        rec.best_score = rec.score;
                        rec.best_tick = tick;
                        rec.score_tick = tick;
                    }
                }
            }
            M3GameType::Assassin => {
                for (mi, m) in self.monsters.iter().enumerate() {
                    if (m.flags2 & 0x800) == 0 {
                        self.mp_state.prev_assassin_alive.remove(&mi);
                        continue;
                    }
                    let alive = m.alive && m.identifier != 0 && (m.flags & MONS_FLAG_INACTIVE) == 0;
                    if alive {
                        self.mp_state.seen_flagged_monsters = true;
                        self.mp_state.prev_assassin_alive.insert(mi);
                    } else if self.mp_state.prev_assassin_alive.remove(&mi)
                        && let Some((_, killer_team)) = m.last_attacker
                        && killer_team != m.team
                        && let Ok(ti) = usize::try_from(killer_team)
                        && let Some(rec) = self.mp_state.teams.get_mut(ti)
                    {
                        rec.score = rec.score.saturating_add(1);
                        rec.best_score = rec.score;
                        rec.best_tick = tick;
                        rec.score_tick = tick;
                    }
                }
            }
            _ => {}
        }
    }

    fn update_flag_scoring(&mut self, game_type: M3GameType, tick: u32) -> bool {
        let mode = game_type.flag_count_mode();
        let radius = if game_type == M3GameType::Stampede {
            STAMPEDE_REACH_RADIUS
        } else {
            FLAG_REACH_RADIUS
        };
        let team_count = self.mp_state.teams.len().min(16);
        let mut held = [0i16; 16];
        let mut settled = true;
        let mut scored_runners: Vec<(usize, i16)> = Vec::new();
        let mw = i32::from(self.data.mesh.mesh.cell_width);
        let mh = i32::from(self.data.mesh.mesh.cell_height);
        let use_grid = self.map_actions.datum_ids.object_grid.is_initialized() && mw > 0 && mh > 0;

        for flag in &mut self.mp_state.flags.records {
            if let Some(obj) = self.objects.get(flag.object_index)
                && (obj.flags & OBJ_FLAG_INACTIVE) == 0
            {
                flag.x = obj.x;
                flag.y = obj.y;
            }

            let mut present_mask = 0u32;
            let mut present_count = 0u32;
            let mut sole_team = -1i16;

            let flag_x = flag.x;
            let flag_y = flag.y;
            let flag_team = flag.team;

            let mut inspect_monster = |mi: usize| {
                let Some(m) = self.monsters.get(mi) else {
                    return;
                };
                if !m.alive || m.identifier == 0 || (m.flags & MONS_FLAG_INACTIVE) != 0 {
                    return;
                }
                let is_ambient = self
                    .data
                    .monster_defs
                    .get(&m.monster_tag)
                    .is_some_and(|d| d.is_ambient() || d.monster_class() == 6);
                if is_ambient {
                    return;
                }
                let obj = &self.objects[m.object_index];
                if (obj.flags & OBJ_FLAG_INACTIVE) != 0 {
                    return;
                }
                let dist = distance_2d(obj.x, obj.y, flag_x, flag_y);
                if dist >= radius {
                    return;
                }
                if (mode & 1) != 0
                    && (flag_team == -1 || flag_team == m.team)
                    && (m.flags2 & 0x800) != 0
                    && m.team >= 0
                {
                    scored_runners.push((mi, m.team));
                    return;
                }
                if let Ok(ti) = usize::try_from(m.team)
                    && ti < 32
                {
                    let bit = 1u32 << (ti as u32);
                    if (present_mask & bit) == 0 {
                        present_mask |= bit;
                        present_count += 1;
                        sole_team = m.team;
                    }
                }
            };

            if use_grid {
                let grid = &self.map_actions.datum_ids.object_grid;
                let lo_x = flag_x.saturating_sub(radius);
                let hi_x = flag_x.saturating_add(radius);
                let lo_y = flag_y.saturating_sub(radius);
                let hi_y = flag_y.saturating_add(radius);
                let min_cx = (lo_x >> 9).max(0);
                let max_cx = (hi_x >> 9).min(mw - 1);
                let min_cy = (lo_y >> 9).max(0);
                let max_cy = (hi_y >> 9).min(mh - 1);
                if min_cx <= max_cx && min_cy <= max_cy {
                    for cy in min_cy..=max_cy {
                        for cx in min_cx..=max_cx {
                            for oidx in grid.iter_cell(cx, cy) {
                                let obj = &self.objects[oidx];
                                if obj.owner_type == 2
                                    && let Some(mi) = obj.owner_index
                                {
                                    inspect_monster(mi);
                                }
                            }
                        }
                    }
                }
                if lo_x < 0 || lo_y < 0 || (hi_x >> 9) >= mw || (hi_y >> 9) >= mh {
                    for &oidx in grid.oob_objects() {
                        let obj = &self.objects[oidx];
                        if obj.owner_type == 2
                            && let Some(mi) = obj.owner_index
                        {
                            inspect_monster(mi);
                        }
                    }
                }
            } else {
                for mi in 0..self.monsters.len() {
                    inspect_monster(mi);
                }
            }

            if flag.number >= 0 {
                if present_count == 1 && sole_team >= 0 {
                    let bit = 1u32 << ((flag.number as u32) & 0x1f);
                    if let Ok(ti) = usize::try_from(sole_team)
                        && let Some(rec) = self.mp_state.teams.get_mut(ti)
                        && (rec.numbers_taken & bit) == 0
                    {
                        rec.numbers_taken |= bit;
                        rec.taken_count = rec.numbers_taken.count_ones() as i32;
                        rec.best_tick = tick;
                        rec.score_tick = tick;
                    }
                    if flag.team != sole_team {
                        flag.team = sole_team;
                        flag.previous_team = sole_team;
                        flag.time = 0;
                    } else {
                        flag.time = flag.time.saturating_add(1);
                    }
                } else if present_count > 1 {
                    settled = false;
                } else {
                    flag.time = flag.time.saturating_add(1);
                }
            } else {
                match present_count {
                    1 => {
                        if flag.team != sole_team {
                            flag.team = sole_team;
                            flag.previous_team = sole_team;
                            flag.time = 0;
                        } else {
                            flag.time = flag.time.saturating_add(1);
                        }
                    }
                    0 => {
                        if (mode & 4) != 0 {
                            flag.team = flag.previous_team;
                        } else if (mode & 2) != 0 {
                            flag.team = -1;
                        }
                        flag.time = flag.time.saturating_add(1);
                    }
                    _ => {
                        settled = false;
                        if (mode & 4) == 0 {
                            flag.team = -1;
                        }
                        flag.time = 0;
                    }
                }

                if (mode & 0x10) != 0 && flag.team < 0 {
                    settled = false;
                }
                if (mode & 0x08) != 0 && flag.team >= 0 && flag.time < FLAG_SETTLE_TICKS {
                    settled = false;
                }
            }

            if let Ok(ti) = usize::try_from(flag.team)
                && ti < team_count
            {
                held[ti] = held[ti].saturating_add(1);
            }
        }

        for (mi, team) in scored_runners {
            if let Some(m) = self.monsters.get_mut(mi)
                && m.alive
            {
                m.alive = false;
                m.flags |= MONS_FLAG_INACTIVE;
                if let Some(obj) = self.objects.get_mut(m.object_index) {
                    obj.flags |= OBJ_FLAG_INACTIVE;
                }
                if let Ok(ti) = usize::try_from(team)
                    && let Some(rec) = self.mp_state.teams.get_mut(ti)
                {
                    rec.score = rec.score.saturating_add(1);
                    rec.best_score = rec.score;
                    rec.score_tick = tick;
                    rec.best_tick = tick;
                }
            }
        }

        for (ti, &h) in held.iter().enumerate().take(team_count) {
            let rec = &mut self.mp_state.teams[ti];
            rec.flags_held = h;
            if h > rec.best_flags {
                rec.best_flags = h;
                rec.best_tick = tick;
            }
            if h >= rec.best_flags {
                rec.level_tick = tick;
            }
        }

        settled
    }

    fn apply_last_team_standing_bonus(
        &mut self,
        winner: i16,
        live_flagged_per_team: &[i32],
        live_prey_total: i32,
    ) {
        let Ok(ti) = usize::try_from(winner) else {
            return;
        };
        let Some(rec) = self.mp_state.teams.get_mut(ti) else {
            return;
        };
        match self.mp_state.game_type {
            M3GameType::KingOfTheHill => {
                if let Some(rem) = self.mp_state.time_remaining {
                    rec.flag_time = rec.flag_time.saturating_add(rem as i32);
                    rec.score = rec.flag_time;
                }
            }
            M3GameType::Stampede => {
                let n = live_flagged_per_team.get(ti).copied().unwrap_or(0);
                rec.score = rec.score.saturating_add(n);
                rec.score_tick = self.tick;
            }
            M3GameType::Hunting => {
                rec.score = rec.score.saturating_add(live_prey_total);
                rec.score_tick = self.tick;
                rec.best_tick = self.tick;
            }
            _ => {}
        }
    }
}
