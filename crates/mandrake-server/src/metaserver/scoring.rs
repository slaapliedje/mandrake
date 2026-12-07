use std::collections::{BTreeMap, BTreeSet};

use mandrake_net::metaserver::wire::{GameScorePacket, PlayerScoreDatum};

use super::config::FIRST_GUEST_USER_ID;
use super::state::MetaserverState;

impl MetaserverState {
    pub(super) fn apply_game_score(
        &mut self,
        room_type: i16,
        roster: &BTreeSet<u32>,
        score: &GameScorePacket,
    ) {
        let count = usize::from(score.player_count).min(score.players.len());
        let is_ranked = room_type != 0;
        let type_slot = 2 + usize::from(score.game_type).min(15);

        struct OrderTeamAggregate {
            damage_given: i32,
            damage_taken: i32,
            dropped: u16,
            place: i16,
            place_tie: i16,
        }
        let mut order_team_agg: BTreeMap<(u16, i16), OrderTeamAggregate> = BTreeMap::new();
        let mut seen_uids: BTreeSet<u32> = BTreeSet::new();

        for p in &score.players[..count] {
            let uid = if p.metaserver_id > 0 {
                p.metaserver_id as u32
            } else if p.player_id > 0 {
                p.player_id
            } else {
                continue;
            };
            if uid >= FIRST_GUEST_USER_ID || !roster.contains(&uid) || !seen_uids.insert(uid) {
                continue;
            }
            let (place, place_tie) = if p.team_index >= 0 {
                score
                    .teams
                    .get(p.team_index as usize)
                    .map_or((1, 0), |t| (t.place, t.place_tie))
            } else {
                (1, 0)
            };
            let Some(acc) = self.accounts_by_id.get_mut(&uid) else {
                continue;
            };
            record_score_datum(
                &mut acc.scores[0],
                place,
                place_tie,
                p.damage_given,
                p.damage_taken,
                p.dropped != 0,
            );
            if is_ranked {
                record_score_datum(
                    &mut acc.scores[1],
                    place,
                    place_tie,
                    p.damage_given,
                    p.damage_taken,
                    p.dropped != 0,
                );
            }
            record_score_datum(
                &mut acc.scores[type_slot],
                place,
                place_tie,
                p.damage_given,
                p.damage_taken,
                p.dropped != 0,
            );

            if acc.order_id != 0 {
                let entry = order_team_agg
                    .entry((acc.order_id, p.team_index))
                    .or_insert(OrderTeamAggregate {
                        damage_given: 0,
                        damage_taken: 0,
                        dropped: 0,
                        place,
                        place_tie,
                    });
                entry.damage_given = entry.damage_given.saturating_add(p.damage_given);
                entry.damage_taken = entry.damage_taken.saturating_add(p.damage_taken);
                entry.dropped = entry.dropped.saturating_add(u16::from(p.dropped != 0));
            }
        }

        for ((order_id, _), agg) in order_team_agg {
            let scores = self
                .order_scores
                .entry(order_id)
                .or_insert([PlayerScoreDatum::default(); 18]);
            record_score_datum(
                &mut scores[0],
                agg.place,
                agg.place_tie,
                agg.damage_given,
                agg.damage_taken,
                agg.dropped > 0,
            );
            if is_ranked {
                record_score_datum(
                    &mut scores[1],
                    agg.place,
                    agg.place_tie,
                    agg.damage_given,
                    agg.damage_taken,
                    agg.dropped > 0,
                );
            }
            record_score_datum(
                &mut scores[type_slot],
                agg.place,
                agg.place_tie,
                agg.damage_given,
                agg.damage_taken,
                agg.dropped > 0,
            );
        }

        self.recompute_ranks();
    }

    pub(super) fn recompute_ranks(&mut self) {
        for slot in 0..2 {
            let mut ranked: Vec<(u32, i16)> = self
                .accounts_by_id
                .values()
                .filter(|a| a.scores[slot].games_played > 0)
                .map(|a| (a.user_id, a.scores[slot].points))
                .collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (idx, (uid, _)) in ranked.into_iter().enumerate() {
                if let Some(acc) = self.accounts_by_id.get_mut(&uid) {
                    let rank = (idx + 1).min(u16::MAX as usize) as u16;
                    acc.scores[slot].numerical_rank = rank;
                    acc.scores[slot].rank = rank.min(i16::MAX as u16) as i16;
                    if acc.scores[slot].highest_rank == 0
                        || acc.scores[slot].rank < acc.scores[slot].highest_rank
                    {
                        acc.scores[slot].highest_rank = acc.scores[slot].rank;
                    }
                }
            }
        }
    }
}

fn record_score_datum(
    datum: &mut PlayerScoreDatum,
    place: i16,
    place_tie: i16,
    damage_given: i32,
    damage_taken: i32,
    dropped: bool,
) {
    datum.games_played = datum.games_played.saturating_add(1);
    if place == 0 && place_tie == 0 {
        datum.wins = datum.wins.saturating_add(1);
        datum.points = datum.points.saturating_add(10);
    } else if place == 0 {
        datum.ties = datum.ties.saturating_add(1);
        datum.points = datum.points.saturating_add(2);
    } else {
        datum.losses = datum.losses.saturating_add(1);
        datum.points = datum.points.saturating_sub(5);
    }
    datum.damage_inflicted = datum.damage_inflicted.saturating_add(damage_given);
    datum.damage_received = datum.damage_received.saturating_add(damage_taken);
    if dropped {
        datum.disconnects = datum.disconnects.saturating_add(1);
    }
    if datum.points > datum.highest_points {
        datum.highest_points = datum.points;
    }
}
