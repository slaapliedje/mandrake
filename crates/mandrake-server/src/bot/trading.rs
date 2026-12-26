use mandrake_rec::WORLD_UNITS_PER_CELL;

use crate::bot::params::BotDifficulty;
use crate::bot::plan::GameDoctrine;
use crate::bot::rng::BotRng;
use crate::bot::roles::{RoleCache, UnitProfile, UnitRole};
use crate::bot::strategy::{
    GAME_TYPE_ASSASSIN, GAME_TYPE_BODY_COUNT, GAME_TYPE_KING_OF_THE_HILL,
    GAME_TYPE_LAST_MAN_ON_THE_HILL, GAME_TYPE_TERRITORIES,
};
use crate::bot::world::{BotWorldView, UnitTradingView};

const ROLE_COUNT: usize = 5;
const ROLE_MELEE: usize = 0;
const ROLE_RANGED: usize = 1;
const ROLE_ARTILLERY: usize = 2;
const ROLE_DETONATOR: usize = 3;
const ROLE_HEALER: usize = 4;

const LONG_RANGE_THRESHOLD_WU: i32 = 8 * WORLD_UNITS_PER_CELL;
const VERY_LONG_RANGE_THRESHOLD_WU: i32 = 12 * WORLD_UNITS_PER_CELL;
const HEAVY_ARTILLERY_MIN_RANGE_WU: i32 = 4 * WORLD_UNITS_PER_CELL;
const HEAVY_ARTILLERY_RECOVERY_TICKS: i32 = 60;

const MAX_HEALER_COUNT: i32 = 1;
const MAX_SUPER_UNIT_HEALER_COUNT: i32 = 2;
const MAX_LARGE_ARMY_SUPER_UNIT_HEALER_COUNT: i32 = 3;
const MAX_UTILITY_SKIRMISHER_COUNT: i32 = 2;
const MAX_HEAVY_ARTILLERY_COUNT: i32 = 2;
const MAX_TOTAL_ARTILLERY_COUNT: i32 = 3;

const SUPER_UNIT_MIN_COST: i64 = 6;
const HIGH_TIER_SUPER_UNIT_MIN_COST: i64 = 10;
const HEALER_SCALING_SUPER_UNIT_MIN_COST: i64 = 8;
const RARE_ELITE_MAX_COUNT: i16 = 2;
const LARGE_ARMY_HEALER_BUDGET: i64 = 80;
const SUPER_UNIT_HEALER_ROLE_SHARE: i64 = 160;

fn role_index(role: UnitRole) -> usize {
    match role {
        UnitRole::MeleeVanguard => ROLE_MELEE,
        UnitRole::RangedDirect => ROLE_RANGED,
        UnitRole::ExplosiveArtillery => ROLE_ARTILLERY,
        UnitRole::Detonator => ROLE_DETONATOR,
        UnitRole::HealerSupport => ROLE_HEALER,
    }
}

fn base_role_shares(game_type: i16) -> [i64; ROLE_COUNT] {
    match game_type {
        GAME_TYPE_BODY_COUNT
        | GAME_TYPE_KING_OF_THE_HILL
        | GAME_TYPE_LAST_MAN_ON_THE_HILL
        | GAME_TYPE_TERRITORIES
        | GAME_TYPE_ASSASSIN => [400, 260, 180, 70, 90],
        _ => [430, 270, 150, 60, 90],
    }
}

fn is_true_long_range(profile: &UnitProfile) -> bool {
    profile.role == UnitRole::RangedDirect
        && !profile.can_throw_carried
        && profile.max_range >= LONG_RANGE_THRESHOLD_WU
}

fn is_heavy_artillery(profile: &UnitProfile) -> bool {
    profile.role == UnitRole::ExplosiveArtillery
        && (profile.attack_recovery_ticks > HEAVY_ARTILLERY_RECOVERY_TICKS
            || profile.min_range >= HEAVY_ARTILLERY_MIN_RANGE_WU)
}

fn is_super_unit(profile: &UnitProfile, cost: i64, max_count: i16) -> bool {
    if profile.can_throw_carried {
        return false;
    }
    if cost >= SUPER_UNIT_MIN_COST
        && matches!(
            profile.role,
            UnitRole::MeleeVanguard | UnitRole::RangedDirect
        )
    {
        return true;
    }
    cost >= HIGH_TIER_SUPER_UNIT_MIN_COST
        && max_count <= RARE_ELITE_MAX_COUNT
        && !matches!(profile.role, UnitRole::Detonator | UnitRole::HealerSupport)
}

#[derive(Debug, Clone, Copy)]
struct EvaluatedRow {
    role_idx: usize,
    cost: i64,
    min_count: i16,
    max_count: i16,
    tradable: bool,
    is_utility_skirmisher: bool,
    is_true_long_range: bool,
    is_heavy_artillery: bool,
    is_super_unit: bool,
    efficiency: i64,
    tie_break: u32,
}

fn apply_doctrine_role_shifts(
    mut shares: [i64; ROLE_COUNT],
    doctrine: Option<GameDoctrine>,
) -> [i64; ROLE_COUNT] {
    match doctrine {
        Some(GameDoctrine::HighGroundAnchor) => {
            shares[ROLE_MELEE] = (shares[ROLE_MELEE] - 60).max(200);
            shares[ROLE_RANGED] += 40;
            shares[ROLE_ARTILLERY] += 20;
        }
        Some(GameDoctrine::TempoPush | GameDoctrine::WideFlankPincer) => {
            shares[ROLE_MELEE] += 50;
            shares[ROLE_RANGED] = (shares[ROLE_RANGED] - 20).max(120);
            shares[ROLE_ARTILLERY] = (shares[ROLE_ARTILLERY] - 30).max(60);
        }
        Some(GameDoctrine::PatientThirdParty) => {
            shares[ROLE_MELEE] = (shares[ROLE_MELEE] - 30).max(220);
            shares[ROLE_RANGED] += 30;
        }
        None => {}
    }
    shares
}

pub fn plan_unit_trade<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    view: &UnitTradingView,
    difficulty: BotDifficulty,
    rng: &mut BotRng,
) -> Option<Vec<i16>> {
    plan_unit_trade_with_doctrine(world, roles, view, difficulty, None, rng)
}

pub fn plan_unit_trade_with_doctrine<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    view: &UnitTradingView,
    difficulty: BotDifficulty,
    doctrine: Option<GameDoctrine>,
    rng: &mut BotRng,
) -> Option<Vec<i16>> {
    if view.already_applied || view.rows.is_empty() || difficulty == BotDifficulty::Easy {
        return None;
    }

    let has_tradable = view
        .rows
        .iter()
        .any(|r| r.tradable && r.min_count < r.max_count);
    if !has_tradable {
        return None;
    }

    let jitter_span = match difficulty {
        BotDifficulty::Easy => return None,
        BotDifficulty::Normal => 5,
        BotDifficulty::Hard => 3,
    };

    let mut initial_spent = 0i64;
    let mut profiles = Vec::with_capacity(view.rows.len());
    let mut role_present = [false; ROLE_COUNT];
    let mut role_max_speed = [0i32; ROLE_COUNT];
    let mut role_any_max_speed = [0i32; ROLE_COUNT];
    let mut has_true_long_range = false;
    let mut has_durable_melee = false;
    let mut has_non_utility_melee = false;
    let mut has_non_utility_combat = false;
    let mut has_frontline = false;
    let mut has_healer_scaling_super_unit = false;

    for row in &view.rows {
        let cost = i64::from(row.cost.max(0));
        initial_spent = initial_spent.saturating_add(i64::from(row.initial_count.max(0)) * cost);
        let profile = roles.definition_profile_for(world, row.monster_def_index);
        let r_idx = role_index(profile.role);
        let can_trade = row.tradable && row.min_count < row.max_count;
        let active = row.max_count > 0 && (can_trade || row.initial_count > 0);
        if active {
            role_present[r_idx] = true;
            role_any_max_speed[r_idx] = role_any_max_speed[r_idx].max(profile.base_speed);
            if !profile.can_throw_carried {
                role_max_speed[r_idx] = role_max_speed[r_idx].max(profile.base_speed);
            }
            if is_true_long_range(&profile) {
                has_true_long_range = true;
            }
            if is_super_unit(&profile, cost, row.max_count)
                && cost >= HEALER_SCALING_SUPER_UNIT_MIN_COST
            {
                has_healer_scaling_super_unit = true;
            }
        }
        if can_trade && !profile.can_throw_carried {
            match profile.role {
                UnitRole::MeleeVanguard => {
                    has_non_utility_melee = true;
                    has_non_utility_combat = true;
                    has_frontline = true;
                    if cost >= 2 {
                        has_durable_melee = true;
                    }
                }
                UnitRole::RangedDirect => {
                    has_non_utility_combat = true;
                    has_frontline = true;
                }
                UnitRole::ExplosiveArtillery => {
                    has_non_utility_combat = true;
                }
                UnitRole::Detonator | UnitRole::HealerSupport => {}
            }
        }
        profiles.push(profile);
    }

    for r in 0..ROLE_COUNT {
        if role_max_speed[r] == 0 {
            role_max_speed[r] = role_any_max_speed[r];
        }
    }

    let mut evaluated = Vec::with_capacity(view.rows.len());
    for (row, profile) in view.rows.iter().zip(&profiles) {
        let cost = i64::from(row.cost.max(0));
        let r_idx = role_index(profile.role);
        let can_trade = row.tradable && row.min_count < row.max_count;
        let jitter = i64::from(rng.next_range(-jitter_span, jitter_span));
        // Floor by mesh cost so custom elite units with low monster-tag weights are still drafted.
        let base_val = i64::from(profile.unit_weight).max(cost * 100).max(100);
        let adjusted_val = ((base_val * (100 + jitter)) / 100).max(1);
        let base_eff = if cost > 0 {
            (adjusted_val * 100) / cost
        } else {
            adjusted_val * 100
        };

        let super_unit = is_super_unit(profile, cost, row.max_count);
        let mut quality_mult = 100i64;
        match profile.role {
            UnitRole::MeleeVanguard => {
                if role_max_speed[ROLE_MELEE] > 0 && profile.base_speed > 0 {
                    let speed_ratio = ((i64::from(profile.base_speed) * 100)
                        / i64::from(role_max_speed[ROLE_MELEE]))
                    .clamp(25, 100);
                    let mut speed_mult = 40 + (speed_ratio * 80) / 100;
                    if super_unit {
                        speed_mult = speed_mult.max(100);
                    }
                    quality_mult = (quality_mult * speed_mult) / 100;
                }
                if profile.attack_recovery_ticks > 0 {
                    let rec_mult = if profile.attack_recovery_ticks <= 25 {
                        108
                    } else if super_unit || profile.attack_recovery_ticks <= 45 {
                        100
                    } else if profile.attack_recovery_ticks <= 75 {
                        85
                    } else {
                        75
                    };
                    quality_mult = (quality_mult * rec_mult) / 100;
                }
                if cost == 1 && has_durable_melee && !profile.can_throw_carried {
                    quality_mult = (quality_mult * 82) / 100;
                }
                if profile.can_throw_carried && has_non_utility_melee {
                    quality_mult = (quality_mult * 72) / 100;
                }
            }
            UnitRole::RangedDirect => {
                if profile.can_throw_carried {
                    quality_mult = (quality_mult * 45) / 100;
                }
                let range_mult = if profile.max_range >= VERY_LONG_RANGE_THRESHOLD_WU {
                    115
                } else if profile.max_range >= LONG_RANGE_THRESHOLD_WU {
                    100
                } else if has_true_long_range {
                    55
                } else {
                    85
                };
                quality_mult = (quality_mult * range_mult) / 100;
                if profile.attack_recovery_ticks > 0 {
                    let rec_mult = if profile.attack_recovery_ticks <= 35 {
                        105
                    } else if super_unit || profile.attack_recovery_ticks <= 60 {
                        100
                    } else {
                        85
                    };
                    quality_mult = (quality_mult * rec_mult) / 100;
                }
            }
            UnitRole::ExplosiveArtillery => {
                if !super_unit {
                    if profile.attack_recovery_ticks > HEAVY_ARTILLERY_RECOVERY_TICKS {
                        quality_mult = (quality_mult * 82) / 100;
                    }
                    if profile.min_range >= HEAVY_ARTILLERY_MIN_RANGE_WU {
                        quality_mult = (quality_mult * 88) / 100;
                    }
                }
                if role_max_speed[ROLE_ARTILLERY] > 0 && profile.base_speed > 0 {
                    let speed_ratio = ((i64::from(profile.base_speed) * 100)
                        / i64::from(role_max_speed[ROLE_ARTILLERY]))
                    .clamp(40, 100);
                    let mut speed_mult = 80 + (speed_ratio * 25) / 100;
                    if super_unit {
                        speed_mult = speed_mult.max(100);
                    }
                    quality_mult = (quality_mult * speed_mult) / 100;
                }
            }
            UnitRole::Detonator | UnitRole::HealerSupport => {}
        }

        if super_unit {
            let elite_mult = if cost >= HIGH_TIER_SUPER_UNIT_MIN_COST {
                130
            } else {
                118
            };
            quality_mult = (quality_mult * elite_mult) / 100;
        }

        let efficiency = ((base_eff * quality_mult) / 100).max(1);
        evaluated.push(EvaluatedRow {
            role_idx: r_idx,
            cost,
            min_count: row.min_count,
            max_count: row.max_count,
            tradable: can_trade,
            is_utility_skirmisher: profile.can_throw_carried,
            is_true_long_range: is_true_long_range(profile),
            is_heavy_artillery: is_heavy_artillery(profile),
            is_super_unit: super_unit,
            efficiency,
            tie_break: rng.next_u32(),
        });
    }

    let total_budget = initial_spent.saturating_add(i64::from(view.available_points.max(0)));

    let mut counts = Vec::with_capacity(view.rows.len());
    let mut spent = 0i64;
    let mut role_spend = [0i64; ROLE_COUNT];
    let mut role_count = [0i32; ROLE_COUNT];
    let mut utility_skirmisher_count = 0i32;
    let mut heavy_artillery_count = 0i32;
    let mut healer_scaling_super_unit_count = 0i32;

    for (row, eval) in view.rows.iter().zip(&evaluated) {
        let start = if eval.tradable {
            if eval.cost == 0 {
                eval.max_count
            } else {
                eval.min_count
            }
        } else {
            row.initial_count
        };
        if start < row.min_count || start > row.max_count {
            return None;
        }
        let start_i32 = i32::from(start.max(0));
        let row_spend = i64::from(start_i32) * eval.cost;
        spent = spent.saturating_add(row_spend);
        role_spend[eval.role_idx] = role_spend[eval.role_idx].saturating_add(row_spend);
        role_count[eval.role_idx] = role_count[eval.role_idx].saturating_add(start_i32);
        if eval.is_utility_skirmisher {
            utility_skirmisher_count = utility_skirmisher_count.saturating_add(start_i32);
        }
        if eval.is_heavy_artillery {
            heavy_artillery_count = heavy_artillery_count.saturating_add(start_i32);
        }
        if eval.is_super_unit && eval.cost >= HEALER_SCALING_SUPER_UNIT_MIN_COST {
            healer_scaling_super_unit_count =
                healer_scaling_super_unit_count.saturating_add(start_i32);
        }
        counts.push(start);
    }

    if spent > total_budget {
        return None;
    }

    for (i, (row, eval)) in view.rows.iter().zip(&evaluated).enumerate() {
        if eval.tradable
            && eval.is_super_unit
            && row.initial_count > 0
            && counts[i] == 0
            && counts[i] < eval.max_count
            && eval.cost <= total_budget - spent
        {
            counts[i] = 1;
            spent = spent.saturating_add(eval.cost);
            role_spend[eval.role_idx] = role_spend[eval.role_idx].saturating_add(eval.cost);
            role_count[eval.role_idx] = role_count[eval.role_idx].saturating_add(1);
            if eval.cost >= HEALER_SCALING_SUPER_UNIT_MIN_COST {
                healer_scaling_super_unit_count = healer_scaling_super_unit_count.saturating_add(1);
            }
        }
    }

    let mut base_shares = apply_doctrine_role_shifts(base_role_shares(world.game_type()), doctrine);
    if has_healer_scaling_super_unit {
        base_shares[ROLE_HEALER] = base_shares[ROLE_HEALER].max(SUPER_UNIT_HEALER_ROLE_SHARE);
    }
    let present_sum: i64 = (0..ROLE_COUNT)
        .filter(|&r| role_present[r])
        .map(|r| base_shares[r])
        .sum();
    let mut target_spend = [0i64; ROLE_COUNT];
    if present_sum > 0 {
        for r in 0..ROLE_COUNT {
            if role_present[r] {
                let share = (base_shares[r] * 1000) / present_sum;
                target_spend[r] = (total_budget * share) / 1000;
            }
        }
    }

    let missing_role_bonus = match difficulty {
        BotDifficulty::Hard => 220i64,
        BotDifficulty::Normal | BotDifficulty::Easy => 190i64,
    };

    let mut remaining = total_budget - spent;
    let max_iterations: usize = evaluated
        .iter()
        .filter(|e| e.tradable)
        .map(|e| usize::try_from((e.max_count - e.min_count).max(0)).unwrap_or(0))
        .sum();

    for _ in 0..max_iterations {
        let mut best_idx: Option<usize> = None;
        let mut best_score = i64::MIN;
        let mut best_tie = 0u32;

        let healer_cap = if healer_scaling_super_unit_count > 0 {
            if total_budget >= LARGE_ARMY_HEALER_BUDGET {
                MAX_LARGE_ARMY_SUPER_UNIT_HEALER_COUNT
            } else {
                MAX_SUPER_UNIT_HEALER_COUNT
            }
        } else {
            MAX_HEALER_COUNT
        };

        for (i, eval) in evaluated.iter().enumerate() {
            if !eval.tradable || counts[i] >= eval.max_count || eval.cost > remaining {
                continue;
            }
            let r = eval.role_idx;
            if r == ROLE_HEALER && role_count[ROLE_HEALER] >= healer_cap {
                continue;
            }
            if eval.is_utility_skirmisher
                && has_non_utility_combat
                && utility_skirmisher_count >= MAX_UTILITY_SKIRMISHER_COUNT
            {
                continue;
            }
            if r == ROLE_ARTILLERY
                && has_frontline
                && role_count[ROLE_ARTILLERY] >= MAX_TOTAL_ARTILLERY_COUNT
            {
                continue;
            }
            if eval.is_heavy_artillery
                && has_frontline
                && heavy_artillery_count >= MAX_HEAVY_ARTILLERY_COUNT
            {
                continue;
            }

            let cur_r = role_spend[r];
            let tgt_r = target_spend[r];
            let allow_missing_bonus =
                !(r == ROLE_RANGED && has_true_long_range && !eval.is_true_long_range);
            let mult = if cur_r == 0 && tgt_r > 0 && allow_missing_bonus {
                missing_role_bonus
            } else if cur_r < tgt_r {
                let deficit_pct = ((tgt_r - cur_r) * 100) / tgt_r.max(1);
                100 + (deficit_pct * 80) / 100
            } else if r == ROLE_ARTILLERY || r == ROLE_DETONATOR || r == ROLE_HEALER {
                20
            } else {
                let excess_pct = ((cur_r - tgt_r) * 100) / tgt_r.max(1);
                (100 - (excess_pct * 45) / 100).max(35)
            };

            let mut score = (eval.efficiency * mult) / 100;
            if counts[i] == 0 && eval.cost > 0 && allow_missing_bonus {
                score = (score * 108) / 100;
            } else if counts[i] > 0 {
                let dim = (100 - i64::from(counts[i]).saturating_mul(2).min(15)).max(85);
                score = (score * dim) / 100;
            }

            let better = match best_idx {
                None => true,
                Some(_) => score > best_score || (score == best_score && eval.tie_break > best_tie),
            };
            if better {
                best_idx = Some(i);
                best_score = score;
                best_tie = eval.tie_break;
            }
        }

        let Some(chosen) = best_idx else {
            break;
        };
        counts[chosen] = counts[chosen].saturating_add(1);
        let eval = evaluated[chosen];
        remaining -= eval.cost;
        role_spend[eval.role_idx] += eval.cost;
        role_count[eval.role_idx] = role_count[eval.role_idx].saturating_add(1);
        if eval.is_utility_skirmisher {
            utility_skirmisher_count = utility_skirmisher_count.saturating_add(1);
        }
        if eval.is_heavy_artillery {
            heavy_artillery_count = heavy_artillery_count.saturating_add(1);
        }
        if eval.is_super_unit && eval.cost >= HEALER_SCALING_SUPER_UNIT_MIN_COST {
            healer_scaling_super_unit_count = healer_scaling_super_unit_count.saturating_add(1);
        }
    }

    if !verify_trade_invariants(view, &counts, total_budget) {
        return None;
    }
    let changed = counts
        .iter()
        .zip(&view.rows)
        .any(|(&c, r)| c != r.initial_count);
    changed.then_some(counts)
}

pub fn verify_trade_invariants(view: &UnitTradingView, counts: &[i16], total_budget: i64) -> bool {
    if counts.len() != view.rows.len() {
        return false;
    }
    let mut spent = 0i64;
    for (&count, row) in counts.iter().zip(&view.rows) {
        if !row.tradable {
            if count != row.initial_count {
                return false;
            }
        } else if count < row.min_count || count > row.max_count {
            return false;
        }
        spent = spent.saturating_add(i64::from(count.max(0)) * i64::from(row.cost.max(0)));
    }
    spent <= total_budget
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::roles::{UnitProfile, default_melee_profile};
    use crate::bot::strategy::{GAME_TYPE_BODY_COUNT, GAME_TYPE_CAPTURE_THE_FLAG};
    use crate::bot::world::{
        BotPlayerInfo, CellTerrainSample, ObjectiveFlagView, ProjectileFlightView,
        UnitTradeRowView, UnitView,
    };

    struct TradeTestWorld {
        game_type: i16,
        profiles: Vec<UnitProfile>,
    }

    impl BotWorldView for TradeTestWorld {
        fn current_tick(&self) -> u32 {
            0
        }
        fn is_game_over(&self) -> bool {
            false
        }
        fn is_pre_game(&self) -> bool {
            true
        }
        fn game_type(&self) -> i16 {
            self.game_type
        }
        fn game_state(&self) -> i16 {
            0
        }
        fn game_timer(&self) -> i32 {
            600
        }
        fn game_time(&self) -> i32 {
            9000
        }
        fn resolve_player(&self, _net_id: u8) -> Option<BotPlayerInfo> {
            None
        }
        fn teams_are_allied(&self, a: i16, b: i16) -> bool {
            a == b
        }
        fn map_cells(&self) -> (i32, i32) {
            (32, 32)
        }
        fn has_terrain_cells(&self) -> bool {
            false
        }
        fn has_terrain_heights(&self) -> bool {
            false
        }
        fn sample_cell_terrain(&self, _cx: i32, _cy: i32) -> CellTerrainSample {
            CellTerrainSample::default()
        }
        fn sample_ground_z(&self, _pos: (i32, i32)) -> i32 {
            0
        }
        fn is_point_wet_for_explosives(&self, _pos: (i32, i32)) -> bool {
            false
        }
        fn definition_count(&self) -> usize {
            self.profiles.len()
        }
        fn classify_definition(&self, def_idx: usize) -> UnitProfile {
            self.profiles
                .get(def_idx)
                .copied()
                .unwrap_or_else(default_melee_profile)
        }
        fn unit_count(&self) -> usize {
            0
        }
        fn unit(&self, _slot: usize) -> Option<UnitView> {
            None
        }
        fn flight_count(&self) -> usize {
            0
        }
        fn flight(&self, _index: usize) -> Option<ProjectileFlightView> {
            None
        }
        fn objective_flag_count(&self) -> usize {
            0
        }
        fn objective_flag(&self, _index: usize) -> Option<ObjectiveFlagView> {
            None
        }
    }

    fn profile(role: UnitRole, weight: i32) -> UnitProfile {
        UnitProfile {
            role,
            unit_weight: weight,
            ..default_melee_profile()
        }
    }

    #[test]
    fn trades_excess_melee_for_missing_artillery_and_healers() {
        let world = TradeTestWorld {
            game_type: GAME_TYPE_BODY_COUNT,
            profiles: vec![
                profile(UnitRole::MeleeVanguard, 200),
                profile(UnitRole::ExplosiveArtillery, 500),
                profile(UnitRole::HealerSupport, 380),
                profile(UnitRole::RangedDirect, 240),
            ],
        };
        let view = UnitTradingView {
            available_points: 0,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 2,
                    initial_count: 15,
                    min_count: 2,
                    max_count: 18,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 5,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 2,
                    cost: 4,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 2,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 3,
                    cost: 2,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 8,
                    tradable: true,
                },
            ],
        };

        let mut roles = RoleCache::default();
        let mut rng = BotRng::new(42, 1);
        let counts = plan_unit_trade(&world, &mut roles, &view, BotDifficulty::Hard, &mut rng)
            .expect("hard bot should trade excess melee for missing roles");
        assert!(counts[0] < 15, "should sell some melee");
        assert!(counts[1] >= 1, "should buy artillery");
        assert!(counts[2] >= 1, "should buy healer");
        assert!(counts[3] >= 1, "should buy ranged");
        assert!(verify_trade_invariants(&view, &counts, 30));
    }

    #[test]
    fn easy_difficulty_and_already_applied_skip_trades() {
        let world = TradeTestWorld {
            game_type: GAME_TYPE_BODY_COUNT,
            profiles: vec![
                profile(UnitRole::MeleeVanguard, 200),
                profile(UnitRole::ExplosiveArtillery, 500),
            ],
        };
        let mut view = UnitTradingView {
            available_points: 10,
            already_applied: false,
            rows: vec![
                UnitTradeRowView {
                    monster_def_index: 0,
                    cost: 2,
                    initial_count: 5,
                    min_count: 0,
                    max_count: 10,
                    tradable: true,
                },
                UnitTradeRowView {
                    monster_def_index: 1,
                    cost: 5,
                    initial_count: 0,
                    min_count: 0,
                    max_count: 4,
                    tradable: true,
                },
            ],
        };
        let mut roles = RoleCache::default();
        let mut rng = BotRng::new(7, 1);
        assert!(
            plan_unit_trade(&world, &mut roles, &view, BotDifficulty::Easy, &mut rng).is_none()
        );
        view.already_applied = true;
        assert!(
            plan_unit_trade(&world, &mut roles, &view, BotDifficulty::Hard, &mut rng).is_none()
        );
    }

    #[test]
    fn fuzz_budget_and_bounds_invariants_across_varied_trade_tables() {
        let all_roles = [
            UnitRole::MeleeVanguard,
            UnitRole::RangedDirect,
            UnitRole::ExplosiveArtillery,
            UnitRole::Detonator,
            UnitRole::HealerSupport,
        ];
        let mut fuzz_rng = BotRng::new(0x5eed_cafe, 9);
        for case in 0..120 {
            let n_rows = fuzz_rng.next_range(1, 8) as usize;
            let mut profiles = Vec::with_capacity(n_rows);
            let mut rows = Vec::with_capacity(n_rows);
            let mut initial_spent = 0i64;
            for i in 0..n_rows {
                let role = all_roles[fuzz_rng.next_range(0, 4) as usize];
                let weight = fuzz_rng.next_range(120, 600);
                profiles.push(profile(role, weight));
                let cost = fuzz_rng.next_range(0, 8);
                let min_c = fuzz_rng.next_range(0, 3) as i16;
                let max_c = min_c + fuzz_rng.next_range(0, 10) as i16;
                let init_c = fuzz_rng.next_range(i32::from(min_c), i32::from(max_c)) as i16;
                let tradable = min_c < max_c && fuzz_rng.next_range(0, 4) > 0;
                initial_spent += i64::from(init_c) * i64::from(cost);
                rows.push(UnitTradeRowView {
                    monster_def_index: i,
                    cost,
                    initial_count: init_c,
                    min_count: min_c,
                    max_count: max_c,
                    tradable,
                });
            }
            let available_points = fuzz_rng.next_range(0, 12);
            let total_budget = initial_spent + i64::from(available_points);
            let view = UnitTradingView {
                available_points,
                rows,
                already_applied: false,
            };
            let world = TradeTestWorld {
                game_type: if case % 2 == 0 {
                    GAME_TYPE_BODY_COUNT
                } else {
                    GAME_TYPE_CAPTURE_THE_FLAG
                },
                profiles,
            };
            let diff = if case % 3 == 0 {
                BotDifficulty::Hard
            } else {
                BotDifficulty::Normal
            };
            let mut roles = RoleCache::default();
            let mut bot_rng = BotRng::new(case as u32 + 1, 2);
            if let Some(counts) = plan_unit_trade(&world, &mut roles, &view, diff, &mut bot_rng) {
                assert!(
                    verify_trade_invariants(&view, &counts, total_budget),
                    "invariants violated on case {case}"
                );
                assert!(
                    counts
                        .iter()
                        .zip(&view.rows)
                        .any(|(&c, r)| c != r.initial_count),
                    "returned counts must differ from initial on case {case}"
                );
            }
        }
    }
}
