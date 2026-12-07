use std::cmp::Ordering;

use super::{M3GameType, M3TeamRuntime, M3TeamScoreSnapshot};
use crate::M3Sim;
use crate::snapshot::{M3GameOutcome, M3GameOutcomeKind};

impl M3Sim {
    pub(crate) fn compare_team_records(
        game_type: M3GameType,
        forced_winner: Option<i16>,
        a: &M3TeamRuntime,
        b: &M3TeamRuntime,
    ) -> Ordering {
        if let Some(w) = forced_winner {
            if a.team == w && b.team != w {
                return Ordering::Less;
            }
            if b.team == w && a.team != w {
                return Ordering::Greater;
            }
        }
        if a.occupied != b.occupied {
            return b.occupied.cmp(&a.occupied);
        }
        if matches!(
            game_type,
            M3GameType::CaptureTheFlag | M3GameType::BallsOnParade | M3GameType::Assassin
        ) && a.eliminated != b.eliminated
        {
            return a.eliminated.cmp(&b.eliminated);
        }
        b.score
            .cmp(&a.score)
            .then_with(|| match game_type {
                M3GameType::BodyCount | M3GameType::Hunting => a.best_tick.cmp(&b.best_tick),
                M3GameType::StealTheBacon | M3GameType::LastManOnTheHill => {
                    b.flag_time.cmp(&a.flag_time)
                }
                M3GameType::ScavengerHunt | M3GameType::FlagRally => a.best_tick.cmp(&b.best_tick),
                M3GameType::Territories | M3GameType::Captures => b
                    .best_flags
                    .cmp(&a.best_flags)
                    .then_with(|| b.level_tick.cmp(&a.level_tick))
                    .then_with(|| a.best_tick.cmp(&b.best_tick)),
                M3GameType::Stampede | M3GameType::Assassin => a.score_tick.cmp(&b.score_tick),
                _ => Ordering::Equal,
            })
            .then_with(|| a.eliminated.cmp(&b.eliminated))
            .then_with(|| a.team.cmp(&b.team))
    }

    pub(crate) fn compute_survivors_per_team(&self) -> [u32; 16] {
        let mut counts = [0u32; 16];
        let is_solo = self.is_solo_game();
        for m in &self.monsters {
            if m.identifier == 0 || !m.alive {
                continue;
            }
            let Ok(ti) = usize::try_from(m.team) else {
                continue;
            };
            if ti >= 16 {
                continue;
            }
            if self
                .data
                .monster_defs
                .get(&m.monster_tag)
                .is_some_and(|d| matches!(d.monster_class(), 5 | 6))
            {
                continue;
            }
            if self.monster_player_owned(m, is_solo) {
                counts[ti] += 1;
            }
        }
        counts
    }

    pub(crate) fn rebuild_mp_rankings_with_survivors(&mut self, survivors_per_team: &[u32; 16]) {
        let mut order: Vec<usize> = self
            .mp_state
            .teams
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.occupied.then_some(i))
            .collect();
        let game_type = self.mp_state.game_type;
        let forced = self.mp_state.winning_team;
        order.sort_by(|&ai, &bi| {
            Self::compare_team_records(
                game_type,
                forced,
                &self.mp_state.teams[ai],
                &self.mp_state.teams[bi],
            )
        });

        let mut rankings = Vec::with_capacity(order.len());
        let mut current_rank = 0i16;
        for (pos, &ti) in order.iter().enumerate() {
            if pos > 0 {
                let prev = &self.mp_state.teams[order[pos - 1]];
                let cur = &self.mp_state.teams[ti];
                let tied = prev.score == cur.score
                    && prev.eliminated == cur.eliminated
                    && forced != Some(prev.team);
                if !tied {
                    current_rank = pos as i16;
                }
            }
            let rec = &self.mp_state.teams[ti];
            let st = self.team_stats.get(&rec.team).copied().unwrap_or_default();
            let survivors = usize::try_from(rec.team)
                .ok()
                .and_then(|idx| survivors_per_team.get(idx).copied())
                .unwrap_or_else(|| self.non_ambient_survivors(rec.team));
            rankings.push(M3TeamScoreSnapshot {
                team: rec.team,
                rank: current_rank,
                score: rec.score,
                flags_held: rec.flags_held,
                flag_time: rec.flag_time,
                eliminated: rec.eliminated,
                occupied: rec.occupied,
                active_players: rec.active_players,
                kills: st.kills,
                casualties: st.casualties,
                damage_dealt: st.damage_dealt,
                damage_taken: st.damage_taken,
                survivors,
            });
        }
        self.mp_state.team_rankings = rankings;
    }

    pub(crate) fn rebuild_mp_rankings(&mut self) {
        let survivors = self.compute_survivors_per_team();
        self.rebuild_mp_rankings_with_survivors(&survivors);
    }

    pub fn finalize_winning_team(&mut self, forced_winner: Option<i16>) {
        if self.mp_state.ended_at.is_some() {
            return;
        }
        let game_type = self.mp_state.game_type;
        let winner = forced_winner.or_else(|| {
            self.mp_state
                .teams
                .iter()
                .filter(|t| t.occupied)
                .min_by(|a, b| Self::compare_team_records(game_type, None, a, b))
                .map(|t| t.team)
        });
        let winning_team = winner.unwrap_or(0);
        self.mp_state.winning_team = Some(winning_team);
        self.mp_state.ended_at = Some(self.tick);
        self.rebuild_mp_rankings();

        let local_team = self.local_player_team();
        let kind = if local_team >= 0 && local_team == winning_team {
            M3GameOutcomeKind::Victory
        } else {
            M3GameOutcomeKind::Defeat
        };
        self.map_actions.game_outcome = Some(M3GameOutcome {
            kind,
            end_tick: self.tick,
            failed_objective: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stb_and_lmoth_tiebreaker_ranks_higher_flag_time_first() {
        for game_type in [M3GameType::StealTheBacon, M3GameType::LastManOnTheHill] {
            let mut a = M3TeamRuntime::new(0);
            a.occupied = true;
            a.score = 0;
            a.flag_time = 25;

            let mut b = M3TeamRuntime::new(1);
            b.occupied = true;
            b.score = 0;
            b.flag_time = 90;

            assert_eq!(
                M3Sim::compare_team_records(game_type, None, &b, &a),
                Ordering::Less,
                "{game_type:?} must rank team with longer flag_time ahead on tied score"
            );
        }
    }
}
