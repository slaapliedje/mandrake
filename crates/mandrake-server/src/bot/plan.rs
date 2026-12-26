use std::collections::BTreeMap;

use mandrake_rec::WORLD_UNITS_PER_CELL;
use mandrake_sim::engine_move::distance2d;

use crate::bot::policy::{is_lmoth_endgame_override_view, select_primary_objective_flag_view};
use crate::bot::rng::BotRng;
use crate::bot::strategy::{
    GAME_TYPE_ASSASSIN, GAME_TYPE_BODY_COUNT, GAME_TYPE_HUNTING, GAME_TYPE_KING_OF_THE_HILL,
    GAME_TYPE_LAST_MAN_ON_THE_HILL, GAME_TYPE_TERRITORIES, WorldSnapshot,
};
use crate::bot::terrain::{InfluenceGrid, TerrainGrid};
use crate::bot::world::BotWorldView;

pub const DEFAULT_MIN_COMMIT_TICKS: u32 = 480;
pub const OPENING_FORM_UP_TICKS: u32 = 210;
pub const OPENING_SKIP_ENEMY_DIST_WU: i32 = 16 * WORLD_UNITS_PER_CELL;
pub const EMERGENCY_CONTACT_DIST_WU: i32 = 10 * WORLD_UNITS_PER_CELL;
pub const CLAIM_ARRIVAL_DIST_WU: i32 = 6 * WORLD_UNITS_PER_CELL;
pub const FFA_CLASH_PAIR_DIST_WU: i32 = 10 * WORLD_UNITS_PER_CELL;
pub const FFA_CLASH_VALUE_LOSS_MIN: i32 = 150;
pub const FFA_MULTI_CLASH_VALUE_LOSS_MIN: i32 = 300;
const MAJOR_ARMY_LOSS_PCT: i32 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GameDoctrine {
    HighGroundAnchor,
    WideFlankPincer,
    PatientThirdParty,
    TempoPush,
}

impl GameDoctrine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighGroundAnchor => "HighGroundAnchor",
            Self::WideFlankPincer => "WideFlankPincer",
            Self::PatientThirdParty => "PatientThirdParty",
            Self::TempoPush => "TempoPush",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GamePhase {
    OpeningFormUp,
    ClaimPosition { anchor: (i32, i32) },
    SkirmishAndTrade,
    DecisiveCommit { target_team: Option<i16> },
    ProtectLead,
}

impl GamePhase {
    pub fn variant_name(self) -> &'static str {
        match self {
            Self::OpeningFormUp => "OpeningFormUp",
            Self::ClaimPosition { .. } => "ClaimPosition",
            Self::SkirmishAndTrade => "SkirmishAndTrade",
            Self::DecisiveCommit { .. } => "DecisiveCommit",
            Self::ProtectLead => "ProtectLead",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThirdPartyOpportunity {
    pub target_team: i16,
    pub value_lost: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePlan {
    pub doctrine: GameDoctrine,
    pub phase: GamePhase,
    pub phase_entered_tick: u32,
    pub min_commit_ticks: u32,
    pub prev_enemy_by_team: BTreeMap<i16, i32>,
    pub prev_our_value: i32,
    pub active_play_start_tick: Option<u32>,
}

impl GamePlan {
    pub fn new(doctrine: GameDoctrine, tick: u32, min_commit_ticks: u32) -> Self {
        Self {
            doctrine,
            phase: GamePhase::OpeningFormUp,
            phase_entered_tick: tick,
            min_commit_ticks,
            prev_enemy_by_team: BTreeMap::new(),
            prev_our_value: 0,
            active_play_start_tick: None,
        }
    }

    pub fn is_committed(&self, tick: u32) -> bool {
        tick.saturating_sub(self.phase_entered_tick) < self.min_commit_ticks
    }

    fn transition(&mut self, next: GamePhase, tick: u32) {
        if self.phase != next {
            self.phase = next;
            self.phase_entered_tick = tick;
        }
    }
}

pub fn select_doctrine(rng: &mut BotRng, game_type: i16, enemy_teams: usize) -> GameDoctrine {
    let roll = rng.next_range(0, 100);
    if enemy_teams >= 3 {
        if roll < 55 {
            GameDoctrine::PatientThirdParty
        } else if roll < 82 {
            GameDoctrine::HighGroundAnchor
        } else if roll < 93 {
            GameDoctrine::WideFlankPincer
        } else {
            GameDoctrine::TempoPush
        }
    } else if enemy_teams >= 2 {
        if roll < 50 {
            GameDoctrine::PatientThirdParty
        } else if roll < 75 {
            GameDoctrine::HighGroundAnchor
        } else if roll < 90 {
            GameDoctrine::WideFlankPincer
        } else {
            GameDoctrine::TempoPush
        }
    } else {
        match game_type {
            GAME_TYPE_BODY_COUNT
            | GAME_TYPE_KING_OF_THE_HILL
            | GAME_TYPE_LAST_MAN_ON_THE_HILL
            | GAME_TYPE_TERRITORIES
            | GAME_TYPE_ASSASSIN
            | GAME_TYPE_HUNTING => {
                if roll < 35 {
                    GameDoctrine::HighGroundAnchor
                } else if roll < 70 {
                    GameDoctrine::WideFlankPincer
                } else if roll < 95 {
                    GameDoctrine::TempoPush
                } else {
                    GameDoctrine::PatientThirdParty
                }
            }
            _ => {
                if roll < 40 {
                    GameDoctrine::TempoPush
                } else if roll < 75 {
                    GameDoctrine::WideFlankPincer
                } else if roll < 95 {
                    GameDoctrine::HighGroundAnchor
                } else {
                    GameDoctrine::PatientThirdParty
                }
            }
        }
    }
}

pub fn detect_third_party_opportunity(
    snapshot: &WorldSnapshot,
    prev_enemy_by_team: &BTreeMap<i16, i32>,
) -> Option<ThirdPartyOpportunity> {
    if snapshot.enemy_by_team.len() < 2 {
        return None;
    }
    let mut best: Option<ThirdPartyOpportunity> = None;
    for (i, a) in snapshot.enemy_clusters.iter().enumerate() {
        for b in snapshot.enemy_clusters.iter().skip(i + 1) {
            if a.team == b.team {
                continue;
            }
            let dist = distance2d(a.center.0 - b.center.0, a.center.1 - b.center.1);
            if dist > FFA_CLASH_PAIR_DIST_WU {
                continue;
            }
            for team in [a.team, b.team] {
                let prev = prev_enemy_by_team.get(&team).copied().unwrap_or(0);
                let cur = snapshot.enemy_by_team.get(&team).copied().unwrap_or(0);
                let lost = prev.saturating_sub(cur);
                if lost >= FFA_CLASH_VALUE_LOSS_MIN {
                    let better = match best {
                        None => true,
                        Some(prev_best) => {
                            let prev_best_val = snapshot
                                .enemy_by_team
                                .get(&prev_best.target_team)
                                .copied()
                                .unwrap_or(i32::MAX);
                            lost > prev_best.value_lost
                                || (lost == prev_best.value_lost && cur < prev_best_val)
                                || (lost == prev_best.value_lost
                                    && cur == prev_best_val
                                    && team < prev_best.target_team)
                        }
                    };
                    if better {
                        best = Some(ThirdPartyOpportunity {
                            target_team: team,
                            value_lost: lost,
                        });
                    }
                }
            }
        }
    }
    best
}

fn nearest_enemy_dist_and_team(snapshot: &WorldSnapshot) -> (i32, Option<i16>, Option<(i32, i32)>) {
    let mut best_dist = i32::MAX;
    let mut best_pos = None;
    for &(pos, _) in &snapshot.enemy_points {
        let d = distance2d(
            pos.0 - snapshot.army_center.0,
            pos.1 - snapshot.army_center.1,
        );
        if d < best_dist {
            best_dist = d;
            best_pos = Some(pos);
        }
    }
    let best_team = snapshot
        .enemy_clusters
        .iter()
        .min_by_key(|c| {
            distance2d(
                c.center.0 - snapshot.army_center.0,
                c.center.1 - snapshot.army_center.1,
            )
        })
        .map(|c| c.team);
    (best_dist, best_team, best_pos)
}

fn friendly_composition_stats(snapshot: &WorldSnapshot) -> (usize, usize) {
    let counts = [
        snapshot.friendly_vanguard.len(),
        snapshot.friendly_ranged.len(),
        snapshot.friendly_artillery.len(),
        snapshot.friendly_healers.len(),
        snapshot.friendly_detonators.len(),
    ];
    let total: usize = counts.iter().sum();
    let roles = counts.iter().filter(|&&c| c > 0).count();
    (total, roles)
}

fn choose_doctrine_anchor<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    nearest_enemy_pos: Option<(i32, i32)>,
) -> (i32, i32) {
    let focus = select_primary_objective_flag_view(world, bot_team, snapshot.army_center)
        .map(|(pos, _)| pos)
        .or(nearest_enemy_pos)
        .unwrap_or_else(|| world.map_center());
    terrain.choose_high_ground_staging(
        snapshot.army_center,
        focus,
        6 * WORLD_UNITS_PER_CELL,
        15 * WORLD_UNITS_PER_CELL,
        influence,
    )
}

fn is_protect_lead_eligible<W: BotWorldView + ?Sized>(
    world: &W,
    snapshot: &WorldSnapshot,
    strongest_enemy: i32,
) -> bool {
    let mode_ok = matches!(
        world.game_type(),
        GAME_TYPE_BODY_COUNT | GAME_TYPE_KING_OF_THE_HILL | GAME_TYPE_TERRITORIES
    );
    if !mode_ok || strongest_enemy <= 0 {
        return false;
    }
    let late_clock = world.game_state() == 2
        && world.game_time() > 0
        && world.game_timer() > 0
        && (world.game_timer() <= world.game_time() / 3 || world.game_timer() <= 3_600);
    let clear_lead = i64::from(snapshot.our_value) * 100 >= i64::from(strongest_enemy) * 120;
    late_clock && clear_lead
}

pub(crate) fn healthy_enemy_team_count(snapshot: &WorldSnapshot) -> usize {
    let threshold = (i64::from(snapshot.our_value.max(1)) * 80) / 100;
    snapshot
        .enemy_by_team
        .values()
        .filter(|&&val| i64::from(val) >= threshold)
        .count()
}

fn should_play_defensive_hold(
    doctrine: GameDoctrine,
    snapshot: &WorldSnapshot,
    strongest_enemy: i32,
    active_enemy_teams: usize,
) -> bool {
    let outnumbered = strongest_enemy > 0
        && i64::from(snapshot.our_value) * 100 < i64::from(strongest_enemy) * 90;
    let multi_ffa_crowded = active_enemy_teams >= 3 && healthy_enemy_team_count(snapshot) >= 3;
    let ranged_leverage =
        snapshot.our_ranged_value > 0 && snapshot.our_ranged_value >= snapshot.enemy_ranged_value;
    match doctrine {
        GameDoctrine::HighGroundAnchor => {
            snapshot.our_ranged_value > 0 || outnumbered || multi_ffa_crowded
        }
        GameDoctrine::PatientThirdParty => {
            (active_enemy_teams >= 2 && (snapshot.our_ranged_value > 0 || outnumbered))
                || multi_ffa_crowded
                || ranged_leverage
        }
        GameDoctrine::WideFlankPincer => {
            outnumbered
                || (multi_ffa_crowded
                    && strongest_enemy > 0
                    && i64::from(snapshot.our_value) * 100 < i64::from(strongest_enemy) * 115)
        }
        GameDoctrine::TempoPush => outnumbered,
    }
}

pub fn update_game_plan<W: BotWorldView + ?Sized>(
    plan: &mut GamePlan,
    world: &W,
    tick: u32,
    bot_team: i16,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
) -> Option<ThirdPartyOpportunity> {
    let start_tick = match plan.active_play_start_tick {
        Some(t) => t,
        None => {
            plan.active_play_start_tick = Some(tick);
            plan.phase_entered_tick = tick;
            tick
        }
    };

    let third_party = detect_third_party_opportunity(snapshot, &plan.prev_enemy_by_team);
    let our_drop = plan.prev_our_value.saturating_sub(snapshot.our_value);
    let major_army_drop = plan.prev_our_value > 0
        && i64::from(our_drop) * 100
            >= i64::from(plan.prev_our_value) * i64::from(MAJOR_ARMY_LOSS_PCT);

    plan.prev_enemy_by_team = snapshot.enemy_by_team.clone();
    plan.prev_our_value = snapshot.our_value;

    let active_enemy_teams = snapshot.enemy_by_team.len();
    let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
    let (nearest_enemy_dist, nearest_enemy_team, nearest_enemy_pos) =
        nearest_enemy_dist_and_team(snapshot);
    let (friendly_count, distinct_roles) = friendly_composition_stats(snapshot);
    let close_contact = nearest_enemy_dist <= EMERGENCY_CONTACT_DIST_WU;
    let enemy_on_high_ground = nearest_enemy_pos.is_some_and(|epos| {
        let sample_dz = world.sample_ground_z(epos) - world.sample_ground_z(snapshot.army_center);
        let terrain_dz = terrain.tile_at_world(epos.0, epos.1).mean_z
            - terrain
                .tile_at_world(snapshot.army_center.0, snapshot.army_center.1)
                .mean_z;
        let dz = if sample_dz != 0 {
            sample_dz
        } else {
            terrain_dz
        };
        dz >= 256
    });
    let enemy_uphill_hold = enemy_on_high_ground
        && snapshot.our_ranged_value > 0
        && !close_contact
        && strongest_enemy > 0
        && i64::from(snapshot.our_value) * 100 < i64::from(strongest_enemy) * 140;
    let lmoth_endgame = is_lmoth_endgame_override_view(world, bot_team, snapshot.army_center);
    let protect_lead = is_protect_lead_eligible(world, snapshot, strongest_enemy);

    if lmoth_endgame {
        plan.transition(GamePhase::DecisiveCommit { target_team: None }, tick);
        return third_party;
    }

    if let Some(opp) = third_party {
        let target_val = snapshot
            .enemy_by_team
            .get(&opp.target_team)
            .copied()
            .unwrap_or(0);
        let commit_third_party =
            if active_enemy_teams >= 3 && healthy_enemy_team_count(snapshot) >= 3 {
                opp.value_lost >= FFA_MULTI_CLASH_VALUE_LOSS_MIN
                    && i64::from(snapshot.our_value) * 100 >= i64::from(target_val) * 115
            } else {
                i64::from(snapshot.our_value) * 100 >= i64::from(target_val) * 75
            };
        if commit_third_party {
            plan.transition(
                GamePhase::DecisiveCommit {
                    target_team: Some(opp.target_team),
                },
                tick,
            );
            return third_party;
        }
    }

    if major_army_drop
        && snapshot.our_value < strongest_enemy
        && matches!(plan.phase, GamePhase::DecisiveCommit { .. })
    {
        let next = if snapshot.our_ranged_value > 0 {
            GamePhase::SkirmishAndTrade
        } else {
            let anchor = choose_doctrine_anchor(
                world,
                bot_team,
                snapshot,
                terrain,
                influence,
                nearest_enemy_pos,
            );
            GamePhase::ClaimPosition { anchor }
        };
        plan.transition(next, tick);
        return third_party;
    }

    if close_contact
        && matches!(
            plan.phase,
            GamePhase::OpeningFormUp | GamePhase::ClaimPosition { .. }
        )
    {
        let next = if snapshot.our_ranged_value > 0
            && matches!(
                plan.doctrine,
                GameDoctrine::HighGroundAnchor | GameDoctrine::PatientThirdParty
            )
            && snapshot.our_ranged_value >= snapshot.enemy_ranged_value
        {
            GamePhase::SkirmishAndTrade
        } else {
            GamePhase::DecisiveCommit {
                target_team: nearest_enemy_team,
            }
        };
        plan.transition(next, tick);
        return third_party;
    }

    if matches!(plan.phase, GamePhase::OpeningFormUp) {
        let skip_opening = nearest_enemy_dist <= OPENING_SKIP_ENEMY_DIST_WU
            || friendly_count < 4
            || distinct_roles < 2
            || tick.saturating_sub(start_tick) >= OPENING_FORM_UP_TICKS;
        if !skip_opening {
            return third_party;
        }
        let next = if enemy_uphill_hold {
            GamePhase::SkirmishAndTrade
        } else if should_play_defensive_hold(
            plan.doctrine,
            snapshot,
            strongest_enemy,
            active_enemy_teams,
        ) {
            let anchor = choose_doctrine_anchor(
                world,
                bot_team,
                snapshot,
                terrain,
                influence,
                nearest_enemy_pos,
            );
            GamePhase::ClaimPosition { anchor }
        } else {
            GamePhase::DecisiveCommit {
                target_team: nearest_enemy_team,
            }
        };
        plan.transition(next, tick);
        return third_party;
    }

    let committed = plan.is_committed(tick);

    match plan.phase {
        GamePhase::OpeningFormUp => {}
        GamePhase::ClaimPosition { anchor } => {
            let dist_to_anchor = distance2d(
                snapshot.army_center.0 - anchor.0,
                snapshot.army_center.1 - anchor.1,
            );
            if dist_to_anchor <= CLAIM_ARRIVAL_DIST_WU && !committed {
                let next = if protect_lead {
                    GamePhase::ProtectLead
                } else if matches!(
                    plan.doctrine,
                    GameDoctrine::HighGroundAnchor | GameDoctrine::PatientThirdParty
                ) {
                    GamePhase::SkirmishAndTrade
                } else {
                    GamePhase::DecisiveCommit {
                        target_team: nearest_enemy_team,
                    }
                };
                plan.transition(next, tick);
            } else if !committed && protect_lead {
                plan.transition(GamePhase::ProtectLead, tick);
            }
        }
        GamePhase::SkirmishAndTrade => {
            if !committed {
                if protect_lead {
                    plan.transition(GamePhase::ProtectLead, tick);
                } else {
                    let strong_advantage = strongest_enemy > 0
                        && i64::from(snapshot.our_value) * 100 >= i64::from(strongest_enemy) * 115;
                    let multi_ffa_crowded =
                        active_enemy_teams >= 3 && healthy_enemy_team_count(snapshot) >= 3;
                    let push_doctrine = if multi_ffa_crowded {
                        plan.doctrine == GameDoctrine::TempoPush
                    } else {
                        matches!(
                            plan.doctrine,
                            GameDoctrine::TempoPush | GameDoctrine::WideFlankPincer
                        )
                    };
                    if !enemy_uphill_hold
                        && ((strong_advantage && active_enemy_teams <= 1) || push_doctrine)
                    {
                        plan.transition(
                            GamePhase::DecisiveCommit {
                                target_team: nearest_enemy_team,
                            },
                            tick,
                        );
                    }
                }
            }
        }
        GamePhase::DecisiveCommit { target_team } => {
            if let Some(team) = target_team
                && !snapshot.enemy_by_team.contains_key(&team)
            {
                if committed {
                    plan.phase = GamePhase::DecisiveCommit { target_team: None };
                } else {
                    let next = if protect_lead && plan.doctrine != GameDoctrine::TempoPush {
                        GamePhase::ProtectLead
                    } else if should_play_defensive_hold(
                        plan.doctrine,
                        snapshot,
                        strongest_enemy,
                        active_enemy_teams,
                    ) {
                        GamePhase::SkirmishAndTrade
                    } else {
                        GamePhase::DecisiveCommit {
                            target_team: nearest_enemy_team,
                        }
                    };
                    plan.transition(next, tick);
                }
            } else if !committed {
                if protect_lead && plan.doctrine != GameDoctrine::TempoPush {
                    plan.transition(GamePhase::ProtectLead, tick);
                } else if enemy_uphill_hold
                    || (strongest_enemy > 0
                        && i64::from(snapshot.our_value) * 100 < i64::from(strongest_enemy) * 85
                        && !close_contact)
                {
                    plan.transition(GamePhase::SkirmishAndTrade, tick);
                }
            }
        }
        GamePhase::ProtectLead => {
            if !committed && !protect_lead {
                let next = if should_play_defensive_hold(
                    plan.doctrine,
                    snapshot,
                    strongest_enemy,
                    active_enemy_teams,
                ) {
                    GamePhase::SkirmishAndTrade
                } else {
                    GamePhase::DecisiveCommit {
                        target_team: nearest_enemy_team,
                    }
                };
                plan.transition(next, tick);
            }
        }
    }

    third_party
}
