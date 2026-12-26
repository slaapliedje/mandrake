use std::collections::BTreeMap;

use mandrake_rec::{CommandPacket, MAX_WAYPOINTS, WORLD_UNITS_PER_CELL};
use mandrake_sim::Simulation;
use mandrake_sim::engine_move::{arctangent, distance2d};
use mandrake_sim::formations::FormationDefinition;

use crate::bot::commands::{
    FORMATION_LONG_LINE, FORMATION_LOOSE_LINE, FORMATION_SHORT_LINE, FORMATION_STAGGERED_LINE,
};
use crate::bot::micro::MicroMemoryState;
use crate::bot::myth2::Myth2WorldView;
use crate::bot::params::BotParams;
use crate::bot::plan::{EMERGENCY_CONTACT_DIST_WU, GameDoctrine, GamePhase, GamePlan};
use crate::bot::policy::{
    MacroAction, PolicyEvaluation, TacticalPolicyNet, extract_policy_features_view,
    has_active_objective_flag_view,
};
use crate::bot::rng::BotRng;
use crate::bot::roles::{RoleCache, UnitRole};
use crate::bot::terrain::{InfluenceGrid, MediaDepth, PathOptions, TerrainGrid};
use crate::bot::world::{BotCommandEncoder, BotWorldView};

pub const GAME_TYPE_BODY_COUNT: i16 = 0;
pub const GAME_TYPE_STEAL_THE_BACON: i16 = 1;
pub const GAME_TYPE_LAST_MAN_ON_THE_HILL: i16 = 2;
pub const GAME_TYPE_SCAVENGER_HUNT: i16 = 3;
pub const GAME_TYPE_FLAG_RALLY: i16 = 4;
pub const GAME_TYPE_CAPTURE_THE_FLAG: i16 = 5;
pub const GAME_TYPE_BALLS_ON_PARADE: i16 = 6;
pub const GAME_TYPE_TERRITORIES: i16 = 7;
pub const GAME_TYPE_CAPTURES: i16 = 8;
pub const GAME_TYPE_KING_OF_THE_HILL: i16 = 9;
pub const GAME_TYPE_STAMPEDE: i16 = 10;
pub const GAME_TYPE_ASSASSIN: i16 = 11;
pub const GAME_TYPE_HUNTING: i16 = 12;

pub const KOTH_CAPTURE_RADIUS: i32 = 0x0800;
pub const LMOTH_CAPTURE_RADIUS: i32 = 0x0a00;
pub const STAMPEDE_CAPTURE_RADIUS: i32 = 0x0800;
pub const LMOTH_ENDGAME_TICKS: i32 = 2_250;
const LMOTH_OPENING_STAGE_TICKS: u32 = 1_200;
pub const MOVE_HYSTERESIS_WU: i32 = 2 * WORLD_UNITS_PER_CELL;

const CLUSTER_MERGE_RADIUS_WU: i32 = 8 * WORLD_UNITS_PER_CELL;
const MAX_ADVANCE_STEP_WU: i32 = 16 * WORLD_UNITS_PER_CELL;
const FLANK_THREAT_WEIGHT: i32 = 16;
const CARRIER_THREAT_WEIGHT: i32 = 20;
const DETONATOR_THREAT_WEIGHT: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameModeKind {
    BodyCount,
    StealTheBacon,
    KingOfTheHill,
    LastManOnTheHill,
    Territories,
    Captures,
    ScavengerHunt,
    FlagRally,
    CaptureTheFlag,
    BallsOnParade,
    Stampede,
    Assassin,
    Hunting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategicPosture {
    Advance {
        target_pos: (i32, i32),
    },
    FlankAttack {
        center_goal: (i32, i32),
        flank_goal: (i32, i32),
        scout_goal: Option<(i32, i32)>,
        threat_pos: (i32, i32),
    },
    PokeAndScreen {
        perch_pos: (i32, i32),
        screen_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    HoldHighGround {
        anchor_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    ControlHill {
        hill_pos: (i32, i32),
        capture_radius: i32,
        threat_pos: (i32, i32),
    },
    StageOutsideHill {
        hill_pos: (i32, i32),
        stage_pos: (i32, i32),
        capture_radius: i32,
    },
    CommitHill {
        hill_pos: (i32, i32),
        capture_radius: i32,
        threat_pos: (i32, i32),
    },
    ControlTerritories {
        primary_flag: (i32, i32),
        secondary_flag: Option<(i32, i32)>,
        capture_radius: i32,
        defending_majority: bool,
        threat_pos: (i32, i32),
    },
    RallyFlags {
        primary_flag: (i32, i32),
        secondary_flag: Option<(i32, i32)>,
        screen_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    EscortStampede {
        goal_flag: (i32, i32),
        escort_pos: (i32, i32),
        capture_radius: i32,
        threat_pos: (i32, i32),
    },
    HuntPrey {
        prey_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    StealTheBacon {
        ball_pos: (i32, i32),
        ball_object: Option<(i16, i16)>,
        holder_team: i16,
        we_hold: bool,
        escort_pos: (i32, i32),
        keep_away_pos: (i32, i32),
        endgame: bool,
        threat_pos: (i32, i32),
    },
    CaptureBalls {
        goal_center: (i32, i32),
        pickup_ball_pos: Option<(i32, i32)>,
        pickup_ball_object: Option<(i16, i16)>,
        carried_ball_pos: Option<(i32, i32)>,
        defend_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    AssassinHunt {
        enemy_vip_pos: (i32, i32),
        vip_safe_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    CaptureTheFlag {
        home_flag: Option<(i32, i32)>,
        attack_flag: Option<(i32, i32)>,
        home_under_threat: bool,
        defense_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
    BallsOnParade {
        home_center: (i32, i32),
        home_recovery_pos: Option<(i32, i32)>,
        home_recovery_object: Option<(i16, i16)>,
        carried_home_ball_pos: Option<(i32, i32)>,
        raid_ball_pos: Option<(i32, i32)>,
        raid_ball_object: Option<(i16, i16)>,
        carried_enemy_ball_pos: Option<(i32, i32)>,
        carry_away_pos: (i32, i32),
        home_under_threat: bool,
        defense_pos: (i32, i32),
        threat_pos: (i32, i32),
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngagementTrade {
    pub army_delta: i32,
    pub ranged_delta: i32,
    pub uphill_penalty: i32,
    pub wet_penalty: i32,
    pub choke_penalty: i32,
    pub net_score: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnemyCluster {
    pub team: i16,
    pub center: (i32, i32),
    pub combat_value: i32,
    pub members: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategicPlan {
    pub mode: GameModeKind,
    pub posture: StrategicPosture,
    pub our_value: i32,
    pub total_enemy_value: i32,
    pub active_enemy_teams: usize,
    pub learned_macro: Option<MacroAction>,
    pub recommended_formation: Option<i16>,
    pub doctrine: Option<GameDoctrine>,
    pub phase: Option<GamePhase>,
    pub updated_tick: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SquadOrderMemory {
    pub last_goal: Option<(i32, i32)>,
    pub last_facing: u16,
    pub last_tick: u32,
    pub unit_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct SquadMemoryState {
    pub vanguard: SquadOrderMemory,
    pub vanguard_flank: SquadOrderMemory,
    pub vanguard_scout: SquadOrderMemory,
    pub vanguard_regroup: SquadOrderMemory,
    pub ranged: SquadOrderMemory,
    pub artillery: SquadOrderMemory,
    pub healer: SquadOrderMemory,
    pub detonator: SquadOrderMemory,
    pub vip: SquadOrderMemory,
}

pub struct WorldSnapshot {
    pub army_center: (i32, i32),
    pub our_value: i32,
    pub our_ranged_value: i32,
    pub our_max_range_wu: i32,
    pub enemy_ranged_value: i32,
    pub enemy_max_range_wu: i32,
    pub enemy_ranged_units: Vec<((i32, i32), i32)>,
    pub enemy_aoe_positions: Vec<(i32, i32)>,
    pub friendly_vanguard: Vec<usize>,
    pub friendly_ranged: Vec<usize>,
    pub friendly_artillery: Vec<usize>,
    pub friendly_healers: Vec<usize>,
    pub friendly_detonators: Vec<usize>,
    pub friendly_vips: Vec<usize>,
    pub enemy_vips: Vec<(usize, (i32, i32))>,
    pub friendly_points: Vec<((i32, i32), i32)>,
    pub enemy_points: Vec<((i32, i32), i32)>,
    pub prey_points: Vec<((i32, i32), i32)>,
    pub enemy_by_team: BTreeMap<i16, i32>,
    pub enemy_clusters: Vec<EnemyCluster>,
    pub prey_clusters: Vec<EnemyCluster>,
}

pub fn build_world_snapshot(
    sim: &Simulation,
    roles: &mut RoleCache,
    bot_player_index: i16,
    bot_team: i16,
) -> WorldSnapshot {
    build_world_snapshot_view(&Myth2WorldView::new(sim), roles, bot_player_index, bot_team)
}

pub fn build_world_snapshot_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_player_index: i16,
    bot_team: i16,
) -> WorldSnapshot {
    let mut friendly_vanguard = Vec::new();
    let mut friendly_ranged = Vec::new();
    let mut friendly_artillery = Vec::new();
    let mut friendly_healers = Vec::new();
    let mut friendly_detonators = Vec::new();
    let mut friendly_vips = Vec::new();
    let mut enemy_vips = Vec::new();
    let mut friendly_points = Vec::new();
    let mut enemy_points = Vec::new();
    let mut prey_points = Vec::new();
    let mut enemy_ranged_units = Vec::new();
    let mut enemy_aoe_positions = Vec::new();
    let mut enemy_by_team: BTreeMap<i16, i32> = BTreeMap::new();
    let mut raw_enemies: Vec<(usize, i16, (i32, i32), i32)> = Vec::new();
    let mut raw_prey: Vec<(usize, i16, (i32, i32), i32)> = Vec::new();
    let is_hunting = world.game_type() == GAME_TYPE_HUNTING;
    let is_assassin = world.game_type() == GAME_TYPE_ASSASSIN;

    let mut sum_x = 0i64;
    let mut sum_y = 0i64;
    let mut count_core = 0i64;
    let mut all_sum_x = 0i64;
    let mut all_sum_y = 0i64;
    let mut all_count = 0i64;
    let mut our_value = 0i32;
    let mut our_ranged_value = 0i32;
    let mut our_max_range_wu = 0i32;
    let mut enemy_ranged_value = 0i32;
    let mut enemy_max_range_wu = 0i32;

    let teamed = !world.team_teammates(bot_player_index, bot_team).is_empty();
    let is_captain = world.is_team_captain(bot_player_index, bot_team);

    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if u.is_controllable_by(bot_player_index, bot_team, teamed, is_captain) {
            let profile = roles.unit_profile(world, idx);
            let val = u.combat_value(&profile);
            our_value = our_value.saturating_add(val);
            friendly_points.push((u.position, val));
            all_sum_x += i64::from(u.position.0);
            all_sum_y += i64::from(u.position.1);
            all_count += 1;

            if is_assassin && u.is_vip {
                friendly_vips.push(idx);
            } else {
                if profile.role != UnitRole::Detonator {
                    sum_x += i64::from(u.position.0);
                    sum_y += i64::from(u.position.1);
                    count_core += 1;
                }
                if matches!(
                    profile.role,
                    UnitRole::RangedDirect | UnitRole::ExplosiveArtillery
                ) {
                    our_ranged_value = our_ranged_value.saturating_add(val);
                    our_max_range_wu = our_max_range_wu.max(profile.max_range);
                }

                match profile.role {
                    UnitRole::MeleeVanguard => friendly_vanguard.push(idx),
                    UnitRole::RangedDirect => friendly_ranged.push(idx),
                    UnitRole::ExplosiveArtillery => friendly_artillery.push(idx),
                    UnitRole::HealerSupport => friendly_healers.push(idx),
                    UnitRole::Detonator => friendly_detonators.push(idx),
                }
            }
        } else if u.is_friendly_or_allied_present(world, bot_team) {
            let profile = roles.unit_profile(world, idx);
            let val = u.combat_value(&profile);
            friendly_points.push((u.position, val));
        } else if u.is_enemy_perceivable(world, bot_team) {
            let profile = roles.unit_profile(world, idx);
            let val = u.combat_value(&profile);
            enemy_points.push((u.position, val));
            if is_assassin && u.is_vip {
                enemy_vips.push((idx, u.position));
            }
            if matches!(
                profile.role,
                UnitRole::RangedDirect | UnitRole::ExplosiveArtillery
            ) {
                enemy_ranged_value = enemy_ranged_value.saturating_add(val);
                enemy_max_range_wu = enemy_max_range_wu.max(profile.max_range);
                enemy_ranged_units.push((u.position, profile.max_range));
            }
            if matches!(
                profile.role,
                UnitRole::ExplosiveArtillery | UnitRole::Detonator
            ) {
                enemy_aoe_positions.push(u.position);
            }
            if is_hunting && u.is_prey {
                prey_points.push((u.position, val));
                raw_prey.push((idx, u.team, u.position, val));
            } else if u.team >= 0 {
                *enemy_by_team.entry(u.team).or_insert(0) += val;
            }
            raw_enemies.push((idx, u.team, u.position, val));
        }
    }

    let army_center = if count_core > 0 {
        ((sum_x / count_core) as i32, (sum_y / count_core) as i32)
    } else if all_count > 0 {
        (
            (all_sum_x / all_count) as i32,
            (all_sum_y / all_count) as i32,
        )
    } else {
        world.map_center()
    };

    let enemy_clusters = cluster_enemies(&raw_enemies);
    let prey_clusters = cluster_enemies(&raw_prey);

    WorldSnapshot {
        army_center,
        our_value,
        our_ranged_value,
        our_max_range_wu,
        enemy_ranged_value,
        enemy_max_range_wu,
        enemy_ranged_units,
        enemy_aoe_positions,
        friendly_vanguard,
        friendly_ranged,
        friendly_artillery,
        friendly_healers,
        friendly_detonators,
        friendly_vips,
        enemy_vips,
        friendly_points,
        enemy_points,
        prey_points,
        enemy_by_team,
        enemy_clusters,
        prey_clusters,
    }
}

pub fn estimate_engagement_trade(
    our_center: (i32, i32),
    target_pos: (i32, i32),
    target_enemy_value: i32,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    params: &BotParams,
) -> EngagementTrade {
    let army_delta = snapshot.our_value.saturating_sub(target_enemy_value);
    let base_ranged_delta = ((i64::from(snapshot.our_ranged_value - snapshot.enemy_ranged_value)
        * i64::from(params.trade_ranged_advantage_weight))
        / 100) as i32;
    let range_bonus = if snapshot.our_ranged_value > 0
        && snapshot.our_max_range_wu > snapshot.enemy_max_range_wu + WORLD_UNITS_PER_CELL
    {
        params.trade_ranged_advantage_weight
    } else {
        0
    };
    let ranged_delta = base_ranged_delta.saturating_add(range_bonus);

    let (climb_z, min_passable) = terrain.corridor_approach_penalty(our_center, target_pos);
    let uphill_penalty = ((i64::from(climb_z.max(0))
        * i64::from(params.trade_uphill_penalty_per_100z))
        / 100) as i32;
    let wet_penalty = if terrain.corridor_has_wet_crossing(our_center, target_pos)
        && (snapshot.enemy_ranged_value > 0 || !snapshot.enemy_aoe_positions.is_empty())
    {
        params.trade_wet_crossing_penalty
    } else {
        0
    };
    let choke_penalty = if !snapshot.enemy_aoe_positions.is_empty() && min_passable < 750 {
        ((750 - i32::from(min_passable)) * params.trade_choke_aoe_penalty) / 400
    } else {
        0
    };

    let net_score = army_delta
        .saturating_add(ranged_delta)
        .saturating_sub(uphill_penalty)
        .saturating_sub(wet_penalty)
        .saturating_sub(choke_penalty);

    EngagementTrade {
        army_delta,
        ranged_delta,
        uphill_penalty,
        wet_penalty,
        choke_penalty,
        net_score,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_strategic_plan(
    sim: &Simulation,
    tick: u32,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    rng: &mut BotRng,
) -> StrategicPlan {
    let mut roles = RoleCache::default();
    evaluate_strategic_plan_with_policy(
        sim,
        tick,
        bot_team,
        params,
        snapshot,
        terrain,
        influence,
        &mut roles,
        &TacticalPolicyNet::TRAINED_V3,
        rng,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_strategic_plan_with_policy(
    sim: &Simulation,
    tick: u32,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    roles: &mut RoleCache,
    policy: &TacticalPolicyNet,
    rng: &mut BotRng,
) -> StrategicPlan {
    evaluate_strategic_plan_view(
        &Myth2WorldView::new(sim),
        tick,
        bot_team,
        params,
        snapshot,
        terrain,
        influence,
        roles,
        policy,
        rng,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_strategic_plan_view<W: BotWorldView + ?Sized>(
    world: &W,
    tick: u32,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    roles: &mut RoleCache,
    policy: &TacticalPolicyNet,
    rng: &mut BotRng,
) -> StrategicPlan {
    evaluate_strategic_plan_view_with_plan(
        world, tick, bot_team, params, snapshot, terrain, influence, roles, policy, None, rng,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_strategic_plan_view_with_plan<W: BotWorldView + ?Sized>(
    world: &W,
    tick: u32,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    roles: &mut RoleCache,
    policy: &TacticalPolicyNet,
    game_plan: Option<&GamePlan>,
    rng: &mut BotRng,
) -> StrategicPlan {
    let raw_game_type = world.game_type();
    let mode = match raw_game_type {
        GAME_TYPE_STEAL_THE_BACON => GameModeKind::StealTheBacon,
        GAME_TYPE_KING_OF_THE_HILL => GameModeKind::KingOfTheHill,
        GAME_TYPE_LAST_MAN_ON_THE_HILL => GameModeKind::LastManOnTheHill,
        GAME_TYPE_TERRITORIES => GameModeKind::Territories,
        GAME_TYPE_CAPTURES => GameModeKind::Captures,
        GAME_TYPE_SCAVENGER_HUNT => GameModeKind::ScavengerHunt,
        GAME_TYPE_FLAG_RALLY => GameModeKind::FlagRally,
        GAME_TYPE_CAPTURE_THE_FLAG => GameModeKind::CaptureTheFlag,
        GAME_TYPE_BALLS_ON_PARADE => GameModeKind::BallsOnParade,
        GAME_TYPE_STAMPEDE => GameModeKind::Stampede,
        GAME_TYPE_ASSASSIN => GameModeKind::Assassin,
        GAME_TYPE_HUNTING => GameModeKind::Hunting,
        _ => GameModeKind::BodyCount,
    };

    let policy_eval = if params.use_learned_policy && params.policy_weight_pct > 0 {
        let feats =
            extract_policy_features_view(world, bot_team, snapshot, terrain, influence, roles);
        let has_obj = !matches!(
            mode,
            GameModeKind::BodyCount | GameModeKind::Hunting | GameModeKind::Assassin
        ) && has_active_objective_flag_view(world, bot_team, snapshot.army_center);
        Some(policy.evaluate(&feats, has_obj))
    } else {
        None
    };

    let total_enemy_value: i32 = snapshot.enemy_by_team.values().copied().sum();
    let active_enemy_teams = snapshot.enemy_by_team.len();
    let primary_threat = nearest_enemy_position(snapshot, snapshot.army_center)
        .unwrap_or_else(|| world.map_center());

    let posture = match mode {
        GameModeKind::BodyCount => evaluate_body_count_posture_with_plan(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            game_plan,
            rng,
        ),
        GameModeKind::StealTheBacon => evaluate_steal_the_bacon_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::KingOfTheHill => evaluate_koth_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            game_plan,
            rng,
        ),
        GameModeKind::LastManOnTheHill => evaluate_lmoth_posture(
            world,
            tick,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            game_plan,
            rng,
        ),
        GameModeKind::Territories => evaluate_territories_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::Captures => evaluate_captures_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::ScavengerHunt | GameModeKind::FlagRally => evaluate_rally_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::CaptureTheFlag => evaluate_ctf_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::BallsOnParade => evaluate_balls_on_parade_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::Stampede => evaluate_stampede_posture(
            world,
            bot_team,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
        GameModeKind::Assassin => evaluate_assassin_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            rng,
        ),
        GameModeKind::Hunting => evaluate_hunting_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval.as_ref(),
            rng,
        ),
    };

    StrategicPlan {
        mode,
        posture,
        our_value: snapshot.our_value,
        total_enemy_value,
        active_enemy_teams,
        learned_macro: policy_eval.map(|e| e.best_macro),
        recommended_formation: policy_eval.map(|e| e.best_formation.to_formation_id()),
        doctrine: game_plan.map(|gp| gp.doctrine),
        phase: game_plan.map(|gp| gp.phase),
        updated_tick: tick,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn issue_squad_tactical_orders(
    sim: &Simulation,
    tick: u32,
    bot_net_id: u8,
    bot_formation: &FormationDefinition,
    params: &BotParams,
    roles: &mut RoleCache,
    plan: &StrategicPlan,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    micro_memory: &MicroMemoryState,
    memory: &mut SquadMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    let view = Myth2WorldView::with_formation_definition(sim, *bot_formation);
    issue_squad_tactical_orders_view(
        &view,
        &view,
        tick,
        bot_net_id,
        params,
        roles,
        plan,
        snapshot,
        terrain,
        influence,
        micro_memory,
        memory,
        budget_left,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn issue_squad_tactical_orders_view<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    params: &BotParams,
    roles: &mut RoleCache,
    plan: &StrategicPlan,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    micro_memory: &MicroMemoryState,
    memory: &mut SquadMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let hysteresis_wu = params.move_hysteresis_wu.max(WORLD_UNITS_PER_CELL);
    let los_world = params.enable_ballistic_los.then_some(world);

    let (vanguard_goal, threat_pos, tight_ring, explicit_perch) = match plan.posture {
        StrategicPosture::Advance { target_pos } => {
            let anchor = terrain.choose_vanguard_anchor(
                snapshot.army_center,
                target_pos,
                MAX_ADVANCE_STEP_WU,
                influence,
            );
            (anchor, target_pos, false, None)
        }
        StrategicPosture::FlankAttack {
            center_goal,
            threat_pos,
            ..
        } => (center_goal, threat_pos, false, None),
        StrategicPosture::PokeAndScreen {
            perch_pos,
            screen_pos,
            threat_pos,
        } => (screen_pos, threat_pos, false, Some(perch_pos)),
        StrategicPosture::HoldHighGround {
            anchor_pos,
            threat_pos,
        } => (anchor_pos, threat_pos, false, None),
        StrategicPosture::ControlHill {
            hill_pos,
            capture_radius,
            threat_pos,
        }
        | StrategicPosture::CommitHill {
            hill_pos,
            capture_radius,
            threat_pos,
        } => {
            let dx = threat_pos.0 - hill_pos.0;
            let dy = threat_pos.1 - hill_pos.1;
            let d = distance2d(dx, dy).max(1);
            let ring_offset = (capture_radius / 3).min(WORLD_UNITS_PER_CELL + 256);
            let rim = (
                hill_pos.0 + ((i64::from(dx) * i64::from(ring_offset)) / i64::from(d)) as i32,
                hill_pos.1 + ((i64::from(dy) * i64::from(ring_offset)) / i64::from(d)) as i32,
            );
            (rim, threat_pos, true, None)
        }
        StrategicPosture::StageOutsideHill {
            hill_pos,
            stage_pos,
            ..
        } => {
            let threat = nearest_enemy_position(snapshot, snapshot.army_center)
                .or_else(|| nearest_enemy_position(snapshot, stage_pos))
                .unwrap_or(hill_pos);
            (stage_pos, threat, false, None)
        }
        StrategicPosture::ControlTerritories {
            primary_flag,
            capture_radius,
            threat_pos,
            ..
        } => {
            let dx = threat_pos.0 - primary_flag.0;
            let dy = threat_pos.1 - primary_flag.1;
            let d = distance2d(dx, dy).max(1);
            let ring_offset = (capture_radius / 3).min(WORLD_UNITS_PER_CELL + 256);
            let rim = (
                primary_flag.0 + ((i64::from(dx) * i64::from(ring_offset)) / i64::from(d)) as i32,
                primary_flag.1 + ((i64::from(dy) * i64::from(ring_offset)) / i64::from(d)) as i32,
            );
            (rim, threat_pos, true, None)
        }
        StrategicPosture::RallyFlags {
            primary_flag,
            screen_pos,
            threat_pos,
            ..
        } => {
            let anchor = if snapshot.friendly_vanguard.is_empty() {
                primary_flag
            } else {
                screen_pos
            };
            (anchor, threat_pos, true, None)
        }
        StrategicPosture::EscortStampede {
            goal_flag,
            threat_pos,
            ..
        } => (goal_flag, threat_pos, true, None),
        StrategicPosture::HuntPrey {
            prey_pos,
            threat_pos,
        } => {
            let anchor = terrain.choose_vanguard_anchor(
                snapshot.army_center,
                prey_pos,
                MAX_ADVANCE_STEP_WU,
                influence,
            );
            (anchor, threat_pos, false, None)
        }
        StrategicPosture::StealTheBacon {
            we_hold,
            escort_pos,
            endgame,
            threat_pos,
            ..
        } => (escort_pos, threat_pos, endgame || !we_hold, None),
        StrategicPosture::CaptureBalls {
            defend_pos,
            threat_pos,
            ..
        } => (defend_pos, threat_pos, true, None),
        StrategicPosture::AssassinHunt { enemy_vip_pos, .. } => {
            let anchor = terrain.choose_vanguard_anchor(
                snapshot.army_center,
                enemy_vip_pos,
                MAX_ADVANCE_STEP_WU,
                influence,
            );
            (anchor, enemy_vip_pos, false, None)
        }
        StrategicPosture::CaptureTheFlag {
            attack_flag,
            home_under_threat,
            defense_pos,
            threat_pos,
            ..
        } => {
            let anchor = if !home_under_threat && let Some(target) = attack_flag {
                terrain.choose_vanguard_anchor(
                    snapshot.army_center,
                    target,
                    MAX_ADVANCE_STEP_WU,
                    influence,
                )
            } else {
                defense_pos
            };
            (anchor, threat_pos, true, None)
        }
        StrategicPosture::BallsOnParade {
            defense_pos,
            threat_pos,
            ..
        } => (defense_pos, threat_pos, true, None),
    };

    if let StrategicPosture::AssassinHunt {
        vip_safe_pos,
        threat_pos: vip_threat,
        ..
    } = plan.posture
        && !snapshot.friendly_vips.is_empty()
        && out.len() < budget_left
    {
        let vip_ids: Vec<u16> = snapshot
            .friendly_vips
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                (!micro_memory.is_unit_micro_moving(u.id, tick)).then_some(u.id)
            })
            .collect();
        if !vip_ids.is_empty() {
            let vip_facing = arctangent(
                vip_threat.0.wrapping_sub(vip_safe_pos.0),
                vip_threat.1.wrapping_sub(vip_safe_pos.1),
            );
            if should_send_squad_move(
                &memory.vip,
                vip_safe_pos,
                vip_facing,
                vip_ids.len(),
                tick,
                hysteresis_wu,
            ) {
                let start = squad_center_for_ids(
                    world,
                    &snapshot.friendly_vips,
                    &vip_ids,
                    snapshot.army_center,
                );
                let waypoints = terrain.plan_waypoints(
                    start,
                    vip_safe_pos,
                    Some(influence),
                    PathOptions {
                        avoid_wet: false,
                        enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                        max_waypoints: MAX_WAYPOINTS,
                    },
                );
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &vip_ids,
                    &waypoints,
                    None,
                    Some(vip_facing),
                ) {
                    record_squad_move(
                        &mut memory.vip,
                        vip_safe_pos,
                        vip_facing,
                        vip_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }
        }
    }

    let aoe_nearby = is_enemy_aoe_nearby(
        snapshot,
        vanguard_goal,
        params.aoe_loose_formation_radius_wu,
    );

    if !snapshot.friendly_vanguard.is_empty() && out.len() < budget_left {
        let mut free_indices: Vec<usize> = snapshot
            .friendly_vanguard
            .iter()
            .copied()
            .filter(|&idx| {
                world.unit(idx).is_some_and(|u| {
                    !micro_memory.is_unit_micro_moving(u.id, tick)
                        && !micro_memory.is_unit_held_for_wight_pop(u.id)
                        && !is_melee_locked_in_close_combat(
                            world,
                            roles,
                            idx,
                            plan,
                            snapshot,
                            vanguard_goal,
                        )
                })
            })
            .collect();

        let mut handled_regroup = false;
        if !matches!(plan.posture, StrategicPosture::CommitHill { .. })
            && !snapshot.enemy_clusters.is_empty()
            && snapshot.friendly_points.len() >= 4
        {
            let mut overextended_indices = Vec::new();
            free_indices.retain(|&idx| {
                if is_overextended_vanguard_unit(world, idx, snapshot) {
                    overextended_indices.push(idx);
                    false
                } else {
                    true
                }
            });
            if !overextended_indices.is_empty() && out.len() < budget_left {
                handled_regroup = true;
                let overextended_ids: Vec<u16> = overextended_indices
                    .iter()
                    .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                    .collect();
                if !overextended_ids.is_empty() {
                    let regroup_goal = snapshot.army_center;
                    let regroup_facing = arctangent(
                        threat_pos.0.wrapping_sub(regroup_goal.0),
                        threat_pos.1.wrapping_sub(regroup_goal.1),
                    );
                    if should_send_squad_move(
                        &memory.vanguard_regroup,
                        regroup_goal,
                        regroup_facing,
                        overextended_ids.len(),
                        tick,
                        hysteresis_wu,
                    ) {
                        let start = squad_center_for_ids(
                            world,
                            &overextended_indices,
                            &overextended_ids,
                            snapshot.army_center,
                        );
                        let waypoints = terrain.plan_waypoints(
                            start,
                            regroup_goal,
                            Some(influence),
                            PathOptions {
                                avoid_wet: false,
                                enemy_threat_weight: FLANK_THREAT_WEIGHT,
                                max_waypoints: MAX_WAYPOINTS,
                            },
                        );
                        if let Some(pkt) = encoder.encode_movement(
                            bot_net_id,
                            &overextended_ids,
                            &waypoints,
                            Some(FORMATION_SHORT_LINE),
                            Some(regroup_facing),
                        ) {
                            record_squad_move(
                                &mut memory.vanguard_regroup,
                                regroup_goal,
                                regroup_facing,
                                overextended_ids.len(),
                                tick,
                            );
                            out.push(pkt);
                        }
                    }
                }
            }
        }

        let cohesive_march_posture = matches!(
            plan.posture,
            StrategicPosture::Advance { .. }
                | StrategicPosture::FlankAttack { .. }
                | StrategicPosture::ControlHill { .. }
                | StrategicPosture::ControlTerritories { .. }
                | StrategicPosture::HuntPrey { .. }
                | StrategicPosture::AssassinHunt { .. }
                | StrategicPosture::CaptureTheFlag { .. }
        );
        if !handled_regroup
            && cohesive_march_posture
            && !snapshot.enemy_clusters.is_empty()
            && free_indices.len() >= 2
            && out.len() < budget_left
            && let Some((paced_indices, rally_goal)) = partition_stretched_vanguard(
                world,
                roles,
                &free_indices,
                snapshot,
                terrain,
                influence,
                threat_pos,
            )
        {
            free_indices.retain(|idx| !paced_indices.contains(idx));
            let paced_ids: Vec<u16> = paced_indices
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            if !paced_ids.is_empty() {
                let rally_facing = arctangent(
                    threat_pos.0.wrapping_sub(rally_goal.0),
                    threat_pos.1.wrapping_sub(rally_goal.1),
                );
                let pace_form = if aoe_nearby {
                    FORMATION_LOOSE_LINE
                } else if paced_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard_regroup,
                    rally_goal,
                    rally_facing,
                    paced_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start = squad_center_for_ids(
                        world,
                        &paced_indices,
                        &paced_ids,
                        snapshot.army_center,
                    );
                    let waypoints =
                        terrain.plan_waypoints(start, rally_goal, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &paced_ids,
                        &waypoints,
                        Some(pace_form),
                        Some(rally_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard_regroup,
                            rally_goal,
                            rally_facing,
                            paced_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        }

        if let StrategicPosture::FlankAttack {
            center_goal,
            flank_goal,
            scout_goal,
            threat_pos,
        } = plan.posture
            && free_indices.len() >= 2
        {
            let (mut center_ids, mut flank_ids, mut scout_id) =
                partition_vanguard_wings(world, roles, &free_indices, params, scout_goal.is_some());

            if !flank_ids.is_empty() && flank_ids.len() <= 2 {
                let flank_val = unit_ids_combat_value(world, roles, &free_indices, &flank_ids);
                let (enemy_val, enemy_count) =
                    enemy_strength_near(snapshot, flank_goal, 7 * WORLD_UNITS_PER_CELL);
                if enemy_count >= 3
                    && enemy_val > flank_val.saturating_mul(2)
                    && snapshot.our_value > flank_val.saturating_mul(2)
                {
                    center_ids.append(&mut flank_ids);
                }
            }
            if let (Some(sid), Some(s_goal)) = (scout_id, scout_goal) {
                let scout_val = unit_ids_combat_value(world, roles, &free_indices, &[sid]);
                let (enemy_val, enemy_count) =
                    enemy_strength_near(snapshot, s_goal, 7 * WORLD_UNITS_PER_CELL);
                if enemy_count >= 4
                    && enemy_val > scout_val.saturating_mul(3)
                    && snapshot.our_value > scout_val.saturating_mul(2)
                {
                    center_ids.push(sid);
                    scout_id = None;
                }
            }

            let center_facing = arctangent(
                threat_pos.0.wrapping_sub(center_goal.0),
                threat_pos.1.wrapping_sub(center_goal.1),
            );
            let center_form = if aoe_nearby {
                if plan.recommended_formation == Some(FORMATION_STAGGERED_LINE) {
                    FORMATION_STAGGERED_LINE
                } else {
                    FORMATION_LOOSE_LINE
                }
            } else if let Some(rec) = plan.recommended_formation
                && center_ids.len() >= 3
            {
                rec
            } else if center_ids.len() <= 5 {
                FORMATION_SHORT_LINE
            } else {
                FORMATION_LONG_LINE
            };
            if !center_ids.is_empty()
                && out.len() < budget_left
                && should_send_squad_move(
                    &memory.vanguard,
                    center_goal,
                    center_facing,
                    center_ids.len(),
                    tick,
                    hysteresis_wu,
                )
            {
                let start =
                    squad_center_for_ids(world, &free_indices, &center_ids, snapshot.army_center);
                let waypoints =
                    terrain.plan_waypoints(start, center_goal, None, PathOptions::default());
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &center_ids,
                    &waypoints,
                    Some(center_form),
                    Some(center_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard,
                        center_goal,
                        center_facing,
                        center_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }

            let flank_facing = arctangent(
                threat_pos.0.wrapping_sub(flank_goal.0),
                threat_pos.1.wrapping_sub(flank_goal.1),
            );
            let flank_form = if aoe_nearby {
                if plan.recommended_formation == Some(FORMATION_LOOSE_LINE) {
                    FORMATION_LOOSE_LINE
                } else {
                    FORMATION_STAGGERED_LINE
                }
            } else if plan.recommended_formation == Some(FORMATION_STAGGERED_LINE) {
                FORMATION_STAGGERED_LINE
            } else {
                FORMATION_SHORT_LINE
            };
            if !flank_ids.is_empty()
                && out.len() < budget_left
                && should_send_squad_move(
                    &memory.vanguard_flank,
                    flank_goal,
                    flank_facing,
                    flank_ids.len(),
                    tick,
                    hysteresis_wu,
                )
            {
                let start =
                    squad_center_for_ids(world, &free_indices, &flank_ids, snapshot.army_center);
                let waypoints = terrain.plan_waypoints(
                    start,
                    flank_goal,
                    Some(influence),
                    PathOptions {
                        avoid_wet: false,
                        enemy_threat_weight: FLANK_THREAT_WEIGHT,
                        max_waypoints: MAX_WAYPOINTS,
                    },
                );
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &flank_ids,
                    &waypoints,
                    Some(flank_form),
                    Some(flank_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard_flank,
                        flank_goal,
                        flank_facing,
                        flank_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }

            if let (Some(sid), Some(s_goal)) = (scout_id, scout_goal)
                && out.len() < budget_left
            {
                let s_facing = arctangent(
                    threat_pos.0.wrapping_sub(s_goal.0),
                    threat_pos.1.wrapping_sub(s_goal.1),
                );
                if should_send_squad_move(
                    &memory.vanguard_scout,
                    s_goal,
                    s_facing,
                    1,
                    tick,
                    hysteresis_wu,
                ) {
                    let start =
                        squad_center_for_ids(world, &free_indices, &[sid], snapshot.army_center);
                    let waypoints = terrain.plan_waypoints(
                        start,
                        s_goal,
                        Some(influence),
                        PathOptions {
                            avoid_wet: false,
                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                            max_waypoints: MAX_WAYPOINTS,
                        },
                    );
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &[sid],
                        &waypoints,
                        None,
                        Some(s_facing),
                    ) {
                        record_squad_move(&mut memory.vanguard_scout, s_goal, s_facing, 1, tick);
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::ControlTerritories {
            secondary_flag: Some(sec_flag),
            threat_pos,
            ..
        } = plan.posture
            && free_indices.len() >= 2
        {
            let (main_ids, sec_ids, _) =
                partition_vanguard_wings(world, roles, &free_indices, params, false);
            let main_facing = arctangent(
                threat_pos.0.wrapping_sub(vanguard_goal.0),
                threat_pos.1.wrapping_sub(vanguard_goal.1),
            );
            if !main_ids.is_empty()
                && out.len() < budget_left
                && should_send_squad_move(
                    &memory.vanguard,
                    vanguard_goal,
                    main_facing,
                    main_ids.len(),
                    tick,
                    hysteresis_wu,
                )
            {
                let start =
                    squad_center_for_ids(world, &free_indices, &main_ids, snapshot.army_center);
                let waypoints =
                    terrain.plan_waypoints(start, vanguard_goal, None, PathOptions::default());
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &main_ids,
                    &waypoints,
                    Some(FORMATION_SHORT_LINE),
                    Some(main_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard,
                        vanguard_goal,
                        main_facing,
                        main_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }
            let sec_facing = arctangent(
                threat_pos.0.wrapping_sub(sec_flag.0),
                threat_pos.1.wrapping_sub(sec_flag.1),
            );
            if !sec_ids.is_empty()
                && out.len() < budget_left
                && should_send_squad_move(
                    &memory.vanguard_flank,
                    sec_flag,
                    sec_facing,
                    sec_ids.len(),
                    tick,
                    hysteresis_wu,
                )
            {
                let start =
                    squad_center_for_ids(world, &free_indices, &sec_ids, snapshot.army_center);
                let waypoints = terrain.plan_waypoints(
                    start,
                    sec_flag,
                    Some(influence),
                    PathOptions {
                        avoid_wet: false,
                        enemy_threat_weight: FLANK_THREAT_WEIGHT,
                        max_waypoints: MAX_WAYPOINTS,
                    },
                );
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &sec_ids,
                    &waypoints,
                    Some(FORMATION_SHORT_LINE),
                    Some(sec_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard_flank,
                        sec_flag,
                        sec_facing,
                        sec_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }
        } else if let StrategicPosture::RallyFlags {
            primary_flag,
            secondary_flag,
            screen_pos,
            threat_pos,
        } = plan.posture
            && !free_indices.is_empty()
        {
            let mut by_speed = free_indices.clone();
            by_speed.sort_by_key(|&idx| {
                let p = roles.unit_profile(world, idx);
                let dist = world.unit(idx).map_or(i32::MAX, |u| {
                    distance2d(u.position.0 - primary_flag.0, u.position.1 - primary_flag.1)
                });
                (-p.base_speed, dist)
            });
            let runner1 = by_speed.remove(0);
            if let Some(u) = world.unit(runner1)
                && out.len() < budget_left
            {
                let r1_facing = arctangent(
                    primary_flag.0.wrapping_sub(u.position.0),
                    primary_flag.1.wrapping_sub(u.position.1),
                );
                if should_send_squad_move(
                    &memory.vanguard_scout,
                    primary_flag,
                    r1_facing,
                    1,
                    tick,
                    hysteresis_wu,
                ) {
                    let waypoints = terrain.plan_waypoints(
                        u.position,
                        primary_flag,
                        Some(influence),
                        PathOptions {
                            avoid_wet: false,
                            enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                            max_waypoints: MAX_WAYPOINTS,
                        },
                    );
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &[u.id],
                        &waypoints,
                        None,
                        Some(r1_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard_scout,
                            primary_flag,
                            r1_facing,
                            1,
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
            if let Some(sec_flag) = secondary_flag
                && !by_speed.is_empty()
                && out.len() < budget_left
            {
                by_speed.sort_by_key(|&idx| {
                    let p = roles.unit_profile(world, idx);
                    let dist = world.unit(idx).map_or(i32::MAX, |u| {
                        distance2d(u.position.0 - sec_flag.0, u.position.1 - sec_flag.1)
                    });
                    (-p.base_speed, dist)
                });
                let runner2 = by_speed.remove(0);
                if let Some(u) = world.unit(runner2) {
                    let r2_facing = arctangent(
                        sec_flag.0.wrapping_sub(u.position.0),
                        sec_flag.1.wrapping_sub(u.position.1),
                    );
                    if should_send_squad_move(
                        &memory.vanguard_flank,
                        sec_flag,
                        r2_facing,
                        1,
                        tick,
                        hysteresis_wu,
                    ) {
                        let waypoints = terrain.plan_waypoints(
                            u.position,
                            sec_flag,
                            Some(influence),
                            PathOptions {
                                avoid_wet: false,
                                enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                                max_waypoints: MAX_WAYPOINTS,
                            },
                        );
                        if let Some(pkt) = encoder.encode_movement(
                            bot_net_id,
                            &[u.id],
                            &waypoints,
                            None,
                            Some(r2_facing),
                        ) {
                            record_squad_move(
                                &mut memory.vanguard_flank,
                                sec_flag,
                                r2_facing,
                                1,
                                tick,
                            );
                            out.push(pkt);
                        }
                    }
                }
            }
            let screen_ids: Vec<u16> = by_speed
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            if !screen_ids.is_empty() && out.len() < budget_left {
                let screen_facing = arctangent(
                    threat_pos.0.wrapping_sub(screen_pos.0),
                    threat_pos.1.wrapping_sub(screen_pos.1),
                );
                let form = if screen_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard,
                    screen_pos,
                    screen_facing,
                    screen_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start =
                        squad_center_for_ids(world, &by_speed, &screen_ids, snapshot.army_center);
                    let waypoints =
                        terrain.plan_waypoints(start, screen_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &screen_ids,
                        &waypoints,
                        Some(form),
                        Some(screen_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            screen_pos,
                            screen_facing,
                            screen_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::EscortStampede {
            goal_flag,
            escort_pos,
            threat_pos,
            ..
        } = plan.posture
            && !free_indices.is_empty()
        {
            let mut runner_ids = Vec::new();
            let mut escort_ids = Vec::new();
            for &idx in &free_indices {
                if let Some(u) = world.unit(idx) {
                    if u.is_vip {
                        runner_ids.push(u.id);
                    } else {
                        escort_ids.push(u.id);
                    }
                }
            }
            if runner_ids.is_empty() {
                runner_ids = escort_ids;
                escort_ids = Vec::new();
            }
            let run_facing = arctangent(
                goal_flag.0.wrapping_sub(snapshot.army_center.0),
                goal_flag.1.wrapping_sub(snapshot.army_center.1),
            );
            if !runner_ids.is_empty()
                && out.len() < budget_left
                && should_send_squad_move(
                    &memory.vanguard_flank,
                    goal_flag,
                    run_facing,
                    runner_ids.len(),
                    tick,
                    hysteresis_wu,
                )
            {
                let start =
                    squad_center_for_ids(world, &free_indices, &runner_ids, snapshot.army_center);
                let waypoints = terrain.plan_waypoints(
                    start,
                    goal_flag,
                    Some(influence),
                    PathOptions {
                        avoid_wet: false,
                        enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                        max_waypoints: MAX_WAYPOINTS,
                    },
                );
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &runner_ids,
                    &waypoints,
                    Some(FORMATION_SHORT_LINE),
                    Some(run_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard_flank,
                        goal_flag,
                        run_facing,
                        runner_ids.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }
            if !escort_ids.is_empty() && out.len() < budget_left {
                let escort_facing = arctangent(
                    threat_pos.0.wrapping_sub(escort_pos.0),
                    threat_pos.1.wrapping_sub(escort_pos.1),
                );
                if should_send_squad_move(
                    &memory.vanguard,
                    escort_pos,
                    escort_facing,
                    escort_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start = squad_center_for_ids(
                        world,
                        &free_indices,
                        &escort_ids,
                        snapshot.army_center,
                    );
                    let waypoints =
                        terrain.plan_waypoints(start, escort_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &escort_ids,
                        &waypoints,
                        Some(FORMATION_SHORT_LINE),
                        Some(escort_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            escort_pos,
                            escort_facing,
                            escort_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::StealTheBacon {
            ball_pos,
            ball_object,
            holder_team,
            we_hold,
            escort_pos,
            keep_away_pos,
            threat_pos,
            ..
        } = plan.posture
            && !free_indices.is_empty()
        {
            let mut remaining = free_indices;
            if holder_team < 0 {
                let best_pos = remaining
                    .iter()
                    .enumerate()
                    .max_by_key(|&(_, &idx)| {
                        let p = roles.unit_profile(world, idx);
                        let (hp, dist) = world.unit(idx).map_or((0, i32::MAX), |u| {
                            (
                                u.health,
                                distance2d(u.position.0 - ball_pos.0, u.position.1 - ball_pos.1),
                            )
                        });
                        p.base_speed * 2 + hp / 4 - dist / 16
                    })
                    .map(|(pos, _)| pos);
                if let Some(pos) = best_pos {
                    let carrier_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(carrier_idx)
                        && out.len() < budget_left
                    {
                        let facing = arctangent(
                            ball_pos.0.wrapping_sub(u.position.0),
                            ball_pos.1.wrapping_sub(u.position.1),
                        );
                        if should_send_squad_move(
                            &memory.vanguard_scout,
                            ball_pos,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let pkt = ball_object
                                .and_then(|(obj_idx, obj_id)| {
                                    encoder.encode_pick_up(bot_net_id, obj_idx, obj_id, &[u.id])
                                })
                                .or_else(|| {
                                    let waypoints = terrain.plan_waypoints(
                                        u.position,
                                        ball_pos,
                                        Some(influence),
                                        PathOptions {
                                            avoid_wet: false,
                                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                                            max_waypoints: MAX_WAYPOINTS,
                                        },
                                    );
                                    encoder.encode_movement(
                                        bot_net_id,
                                        &[u.id],
                                        &waypoints,
                                        None,
                                        Some(facing),
                                    )
                                });
                            if let Some(pkt) = pkt {
                                record_squad_move(
                                    &mut memory.vanguard_scout,
                                    ball_pos,
                                    facing,
                                    1,
                                    tick,
                                );
                                out.push(pkt);
                            }
                        }
                    }
                }
            } else if we_hold {
                let carrier_pos = remaining
                    .iter()
                    .enumerate()
                    .filter_map(|(pos, &idx)| {
                        let u = world.unit(idx)?;
                        let d = distance2d(u.position.0 - ball_pos.0, u.position.1 - ball_pos.1);
                        (d <= 2 * WORLD_UNITS_PER_CELL).then_some((d, pos))
                    })
                    .min_by_key(|&(d, _)| d)
                    .map(|(_, pos)| pos);
                if let Some(pos) = carrier_pos {
                    let carrier_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(carrier_idx)
                        && out.len() < budget_left
                    {
                        let facing = arctangent(
                            threat_pos.0.wrapping_sub(keep_away_pos.0),
                            threat_pos.1.wrapping_sub(keep_away_pos.1),
                        );
                        if should_send_squad_move(
                            &memory.vanguard_scout,
                            keep_away_pos,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let waypoints = terrain.plan_waypoints(
                                u.position,
                                keep_away_pos,
                                Some(influence),
                                PathOptions {
                                    avoid_wet: false,
                                    enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                                    max_waypoints: MAX_WAYPOINTS,
                                },
                            );
                            if let Some(pkt) = encoder.encode_movement(
                                bot_net_id,
                                &[u.id],
                                &waypoints,
                                None,
                                Some(facing),
                            ) {
                                record_squad_move(
                                    &mut memory.vanguard_scout,
                                    keep_away_pos,
                                    facing,
                                    1,
                                    tick,
                                );
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            let escort_ids: Vec<u16> = remaining
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            if !escort_ids.is_empty() && out.len() < budget_left {
                let escort_facing = arctangent(
                    threat_pos.0.wrapping_sub(escort_pos.0),
                    threat_pos.1.wrapping_sub(escort_pos.1),
                );
                let form = if escort_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard,
                    escort_pos,
                    escort_facing,
                    escort_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start =
                        squad_center_for_ids(world, &remaining, &escort_ids, snapshot.army_center);
                    let waypoints =
                        terrain.plan_waypoints(start, escort_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &escort_ids,
                        &waypoints,
                        Some(form),
                        Some(escort_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            escort_pos,
                            escort_facing,
                            escort_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::CaptureBalls {
            goal_center,
            pickup_ball_pos,
            pickup_ball_object,
            carried_ball_pos,
            defend_pos,
            threat_pos,
        } = plan.posture
            && !free_indices.is_empty()
        {
            let mut remaining = free_indices;
            if let Some(cpos) = carried_ball_pos {
                let carrier_pos = remaining
                    .iter()
                    .enumerate()
                    .filter_map(|(pos, &idx)| {
                        let u = world.unit(idx)?;
                        let d = distance2d(u.position.0 - cpos.0, u.position.1 - cpos.1);
                        (d <= 2 * WORLD_UNITS_PER_CELL).then_some((d, pos))
                    })
                    .min_by_key(|&(d, _)| d)
                    .map(|(_, pos)| pos);
                if let Some(pos) = carrier_pos {
                    let carrier_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(carrier_idx)
                        && out.len() < budget_left
                    {
                        let facing = arctangent(
                            goal_center.0.wrapping_sub(u.position.0),
                            goal_center.1.wrapping_sub(u.position.1),
                        );
                        if should_send_squad_move(
                            &memory.vanguard_flank,
                            goal_center,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let waypoints = terrain.plan_waypoints(
                                u.position,
                                goal_center,
                                Some(influence),
                                PathOptions {
                                    avoid_wet: false,
                                    enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                                    max_waypoints: MAX_WAYPOINTS,
                                },
                            );
                            if let Some(pkt) = encoder.encode_movement(
                                bot_net_id,
                                &[u.id],
                                &waypoints,
                                None,
                                Some(facing),
                            ) {
                                record_squad_move(
                                    &mut memory.vanguard_flank,
                                    goal_center,
                                    facing,
                                    1,
                                    tick,
                                );
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            if let Some(ppos) = pickup_ball_pos
                && !remaining.is_empty()
                && out.len() < budget_left
            {
                let runner_pos = remaining
                    .iter()
                    .enumerate()
                    .max_by_key(|&(_, &idx)| {
                        let p = roles.unit_profile(world, idx);
                        let dist = world.unit(idx).map_or(i32::MAX, |u| {
                            distance2d(u.position.0 - ppos.0, u.position.1 - ppos.1)
                        });
                        p.base_speed * 2 - dist / 16
                    })
                    .map(|(pos, _)| pos);
                if let Some(pos) = runner_pos {
                    let runner_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(runner_idx) {
                        let facing = arctangent(
                            ppos.0.wrapping_sub(u.position.0),
                            ppos.1.wrapping_sub(u.position.1),
                        );
                        if should_send_squad_move(
                            &memory.vanguard_scout,
                            ppos,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let pkt = pickup_ball_object
                                .and_then(|(obj_idx, obj_id)| {
                                    encoder.encode_pick_up(bot_net_id, obj_idx, obj_id, &[u.id])
                                })
                                .or_else(|| {
                                    let waypoints = terrain.plan_waypoints(
                                        u.position,
                                        ppos,
                                        Some(influence),
                                        PathOptions {
                                            avoid_wet: false,
                                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                                            max_waypoints: MAX_WAYPOINTS,
                                        },
                                    );
                                    encoder.encode_movement(
                                        bot_net_id,
                                        &[u.id],
                                        &waypoints,
                                        None,
                                        Some(facing),
                                    )
                                });
                            if let Some(pkt) = pkt {
                                record_squad_move(
                                    &mut memory.vanguard_scout,
                                    ppos,
                                    facing,
                                    1,
                                    tick,
                                );
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            let defend_ids: Vec<u16> = remaining
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            if !defend_ids.is_empty() && out.len() < budget_left {
                let defend_facing = arctangent(
                    threat_pos.0.wrapping_sub(defend_pos.0),
                    threat_pos.1.wrapping_sub(defend_pos.1),
                );
                let form = if defend_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard,
                    defend_pos,
                    defend_facing,
                    defend_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start =
                        squad_center_for_ids(world, &remaining, &defend_ids, snapshot.army_center);
                    let waypoints =
                        terrain.plan_waypoints(start, defend_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &defend_ids,
                        &waypoints,
                        Some(form),
                        Some(defend_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            defend_pos,
                            defend_facing,
                            defend_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::CaptureTheFlag {
            home_flag: Some(hf),
            attack_flag: Some(af),
            home_under_threat,
            defense_pos,
            threat_pos,
        } = plan.posture
            && free_indices.len() >= 2
        {
            let mut by_home_dist = free_indices;
            by_home_dist.sort_by_key(|&idx| {
                world.unit(idx).map_or(i32::MAX, |u| {
                    distance2d(u.position.0 - hf.0, u.position.1 - hf.1)
                })
            });
            let defense_count = if home_under_threat {
                ((by_home_dist.len() * 3 + 2) / 4).max(1)
            } else {
                (by_home_dist.len() / 3)
                    .max(1)
                    .min(by_home_dist.len().saturating_sub(1))
            };
            let defense_ids: Vec<u16> = by_home_dist[..defense_count]
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            let attack_slots = &by_home_dist[defense_count..];
            let attack_ids: Vec<u16> = attack_slots
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();

            if !defense_ids.is_empty() && out.len() < budget_left {
                let def_threat = nearest_enemy_position(snapshot, hf).unwrap_or(threat_pos);
                let def_facing = arctangent(
                    def_threat.0.wrapping_sub(defense_pos.0),
                    def_threat.1.wrapping_sub(defense_pos.1),
                );
                let form = if defense_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard,
                    defense_pos,
                    def_facing,
                    defense_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start = squad_center_for_ids(
                        world,
                        &by_home_dist[..defense_count],
                        &defense_ids,
                        snapshot.army_center,
                    );
                    let waypoints =
                        terrain.plan_waypoints(start, defense_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &defense_ids,
                        &waypoints,
                        Some(form),
                        Some(def_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            defense_pos,
                            def_facing,
                            defense_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }

            if !attack_ids.is_empty() && out.len() < budget_left {
                let atk_center = crate::bot::world::unit_centerpoint(world, attack_slots);
                let attack_goal =
                    terrain.choose_vanguard_anchor(atk_center, af, MAX_ADVANCE_STEP_WU, influence);
                let atk_facing = arctangent(
                    af.0.wrapping_sub(attack_goal.0),
                    af.1.wrapping_sub(attack_goal.1),
                );
                let form = if attack_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard_flank,
                    attack_goal,
                    atk_facing,
                    attack_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let waypoints = terrain.plan_waypoints(
                        atk_center,
                        attack_goal,
                        Some(influence),
                        PathOptions {
                            avoid_wet: false,
                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                            max_waypoints: MAX_WAYPOINTS,
                        },
                    );
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &attack_ids,
                        &waypoints,
                        Some(form),
                        Some(atk_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard_flank,
                            attack_goal,
                            atk_facing,
                            attack_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if let StrategicPosture::BallsOnParade {
            home_center,
            home_recovery_pos,
            home_recovery_object,
            carried_home_ball_pos,
            raid_ball_pos,
            raid_ball_object,
            carried_enemy_ball_pos,
            carry_away_pos,
            home_under_threat,
            defense_pos,
            threat_pos,
        } = plan.posture
            && !free_indices.is_empty()
        {
            let mut remaining = free_indices;
            let mut used_flank_mem = false;
            let mut used_scout_mem = false;

            if let Some(cpos) = carried_home_ball_pos {
                let carrier_pos = remaining
                    .iter()
                    .enumerate()
                    .filter_map(|(pos, &idx)| {
                        let u = world.unit(idx)?;
                        let d = distance2d(u.position.0 - cpos.0, u.position.1 - cpos.1);
                        (d <= 2 * WORLD_UNITS_PER_CELL).then_some((d, pos))
                    })
                    .min_by_key(|&(d, _)| d)
                    .map(|(_, pos)| pos);
                if let Some(pos) = carrier_pos {
                    let carrier_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(carrier_idx)
                        && out.len() < budget_left
                    {
                        let facing = arctangent(
                            home_center.0.wrapping_sub(u.position.0),
                            home_center.1.wrapping_sub(u.position.1),
                        );
                        if should_send_squad_move(
                            &memory.vanguard_flank,
                            home_center,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let waypoints = terrain.plan_waypoints(
                                u.position,
                                home_center,
                                Some(influence),
                                PathOptions {
                                    avoid_wet: false,
                                    enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                                    max_waypoints: MAX_WAYPOINTS,
                                },
                            );
                            if let Some(pkt) = encoder.encode_movement(
                                bot_net_id,
                                &[u.id],
                                &waypoints,
                                None,
                                Some(facing),
                            ) {
                                record_squad_move(
                                    &mut memory.vanguard_flank,
                                    home_center,
                                    facing,
                                    1,
                                    tick,
                                );
                                used_flank_mem = true;
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            if let Some(cpos) = carried_enemy_ball_pos
                && !remaining.is_empty()
                && out.len() < budget_left
            {
                let carrier_pos = remaining
                    .iter()
                    .enumerate()
                    .filter_map(|(pos, &idx)| {
                        let u = world.unit(idx)?;
                        let d = distance2d(u.position.0 - cpos.0, u.position.1 - cpos.1);
                        (d <= 2 * WORLD_UNITS_PER_CELL).then_some((d, pos))
                    })
                    .min_by_key(|&(d, _)| d)
                    .map(|(_, pos)| pos);
                if let Some(pos) = carrier_pos {
                    let carrier_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(carrier_idx) {
                        let facing = arctangent(
                            carry_away_pos.0.wrapping_sub(u.position.0),
                            carry_away_pos.1.wrapping_sub(u.position.1),
                        );
                        let mem = if used_flank_mem {
                            used_scout_mem = true;
                            &mut memory.vanguard_scout
                        } else {
                            used_flank_mem = true;
                            &mut memory.vanguard_flank
                        };
                        if should_send_squad_move(
                            mem,
                            carry_away_pos,
                            facing,
                            1,
                            tick,
                            hysteresis_wu,
                        ) {
                            let waypoints = terrain.plan_waypoints(
                                u.position,
                                carry_away_pos,
                                Some(influence),
                                PathOptions {
                                    avoid_wet: false,
                                    enemy_threat_weight: CARRIER_THREAT_WEIGHT,
                                    max_waypoints: MAX_WAYPOINTS,
                                },
                            );
                            if let Some(pkt) = encoder.encode_movement(
                                bot_net_id,
                                &[u.id],
                                &waypoints,
                                None,
                                Some(facing),
                            ) {
                                record_squad_move(mem, carry_away_pos, facing, 1, tick);
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            if let Some(rpos) = home_recovery_pos
                && !remaining.is_empty()
                && out.len() < budget_left
            {
                let runner_pos = remaining
                    .iter()
                    .enumerate()
                    .max_by_key(|&(_, &idx)| {
                        let p = roles.unit_profile(world, idx);
                        let dist = world.unit(idx).map_or(i32::MAX, |u| {
                            distance2d(u.position.0 - rpos.0, u.position.1 - rpos.1)
                        });
                        p.base_speed * 2 - dist / 16
                    })
                    .map(|(pos, _)| pos);
                if let Some(pos) = runner_pos {
                    let runner_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(runner_idx) {
                        let facing = arctangent(
                            rpos.0.wrapping_sub(u.position.0),
                            rpos.1.wrapping_sub(u.position.1),
                        );
                        let mem = if !used_scout_mem {
                            &mut memory.vanguard_scout
                        } else {
                            &mut memory.vanguard_flank
                        };
                        if should_send_squad_move(mem, rpos, facing, 1, tick, hysteresis_wu) {
                            let pkt = home_recovery_object
                                .and_then(|(obj_idx, obj_id)| {
                                    encoder.encode_pick_up(bot_net_id, obj_idx, obj_id, &[u.id])
                                })
                                .or_else(|| {
                                    let waypoints = terrain.plan_waypoints(
                                        u.position,
                                        rpos,
                                        Some(influence),
                                        PathOptions {
                                            avoid_wet: false,
                                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                                            max_waypoints: MAX_WAYPOINTS,
                                        },
                                    );
                                    encoder.encode_movement(
                                        bot_net_id,
                                        &[u.id],
                                        &waypoints,
                                        None,
                                        Some(facing),
                                    )
                                });
                            if let Some(pkt) = pkt {
                                record_squad_move(mem, rpos, facing, 1, tick);
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            if let Some(bpos) = raid_ball_pos
                && (!home_under_threat || remaining.len() >= 2)
                && !remaining.is_empty()
                && out.len() < budget_left
            {
                let raider_pos = remaining
                    .iter()
                    .enumerate()
                    .max_by_key(|&(_, &idx)| {
                        let p = roles.unit_profile(world, idx);
                        let dist = world.unit(idx).map_or(i32::MAX, |u| {
                            distance2d(u.position.0 - bpos.0, u.position.1 - bpos.1)
                        });
                        p.base_speed * 2 - dist / 16
                    })
                    .map(|(pos, _)| pos);
                if let Some(pos) = raider_pos {
                    let raider_idx = remaining.remove(pos);
                    if let Some(u) = world.unit(raider_idx) {
                        let facing = arctangent(
                            bpos.0.wrapping_sub(u.position.0),
                            bpos.1.wrapping_sub(u.position.1),
                        );
                        let mem = if !used_flank_mem {
                            &mut memory.vanguard_flank
                        } else {
                            &mut memory.vanguard_scout
                        };
                        if should_send_squad_move(mem, bpos, facing, 1, tick, hysteresis_wu) {
                            let pkt = raid_ball_object
                                .and_then(|(obj_idx, obj_id)| {
                                    encoder.encode_pick_up(bot_net_id, obj_idx, obj_id, &[u.id])
                                })
                                .or_else(|| {
                                    let waypoints = terrain.plan_waypoints(
                                        u.position,
                                        bpos,
                                        Some(influence),
                                        PathOptions {
                                            avoid_wet: false,
                                            enemy_threat_weight: FLANK_THREAT_WEIGHT,
                                            max_waypoints: MAX_WAYPOINTS,
                                        },
                                    );
                                    encoder.encode_movement(
                                        bot_net_id,
                                        &[u.id],
                                        &waypoints,
                                        None,
                                        Some(facing),
                                    )
                                });
                            if let Some(pkt) = pkt {
                                record_squad_move(mem, bpos, facing, 1, tick);
                                out.push(pkt);
                            }
                        }
                    }
                }
            }

            let defend_ids: Vec<u16> = remaining
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            if !defend_ids.is_empty() && out.len() < budget_left {
                let defend_facing = arctangent(
                    threat_pos.0.wrapping_sub(defense_pos.0),
                    threat_pos.1.wrapping_sub(defense_pos.1),
                );
                let form = if defend_ids.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                if should_send_squad_move(
                    &memory.vanguard,
                    defense_pos,
                    defend_facing,
                    defend_ids.len(),
                    tick,
                    hysteresis_wu,
                ) {
                    let start =
                        squad_center_for_ids(world, &remaining, &defend_ids, snapshot.army_center);
                    let waypoints =
                        terrain.plan_waypoints(start, defense_pos, None, PathOptions::default());
                    if let Some(pkt) = encoder.encode_movement(
                        bot_net_id,
                        &defend_ids,
                        &waypoints,
                        Some(form),
                        Some(defend_facing),
                    ) {
                        record_squad_move(
                            &mut memory.vanguard,
                            defense_pos,
                            defend_facing,
                            defend_ids.len(),
                            tick,
                        );
                        out.push(pkt);
                    }
                }
            }
        } else if !free_indices.is_empty() {
            let free_vanguard: Vec<u16> = free_indices
                .iter()
                .filter_map(|&idx| world.unit(idx).map(|u| u.id))
                .collect();
            let vanguard_facing = arctangent(
                threat_pos.0.wrapping_sub(vanguard_goal.0),
                threat_pos.1.wrapping_sub(vanguard_goal.1),
            );
            if should_send_squad_move(
                &memory.vanguard,
                vanguard_goal,
                vanguard_facing,
                free_vanguard.len(),
                tick,
                hysteresis_wu,
            ) {
                let formation = if aoe_nearby && !tight_ring {
                    if plan.recommended_formation == Some(FORMATION_STAGGERED_LINE) {
                        FORMATION_STAGGERED_LINE
                    } else {
                        FORMATION_LOOSE_LINE
                    }
                } else if tight_ring || free_vanguard.len() <= 2 {
                    FORMATION_SHORT_LINE
                } else if let Some(rec) = plan.recommended_formation {
                    rec
                } else if free_vanguard.len() <= 5 {
                    FORMATION_SHORT_LINE
                } else {
                    FORMATION_LONG_LINE
                };
                let start = squad_center_for_ids(
                    world,
                    &free_indices,
                    &free_vanguard,
                    snapshot.army_center,
                );
                let waypoints =
                    terrain.plan_waypoints(start, vanguard_goal, None, PathOptions::default());
                if let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &free_vanguard,
                    &waypoints,
                    Some(formation),
                    Some(vanguard_facing),
                ) {
                    record_squad_move(
                        &mut memory.vanguard,
                        vanguard_goal,
                        vanguard_facing,
                        free_vanguard.len(),
                        tick,
                    );
                    out.push(pkt);
                }
            }
        }
    }

    let mut friendly_anchors: Vec<(i32, i32)> = Vec::new();
    if !snapshot.friendly_vanguard.is_empty() {
        friendly_anchors.push(vanguard_goal);
        if let StrategicPosture::FlankAttack { flank_goal, .. } = plan.posture {
            friendly_anchors.push(flank_goal);
        }
    }

    let front_anchor = if !snapshot.friendly_vanguard.is_empty() {
        vanguard_goal
    } else if let Some(perch) = explicit_perch {
        perch
    } else if tight_ring
        || matches!(
            plan.posture,
            StrategicPosture::StageOutsideHill { .. }
                | StrategicPosture::HoldHighGround { .. }
                | StrategicPosture::HuntPrey { .. }
                | StrategicPosture::AssassinHunt { .. }
        )
    {
        vanguard_goal
    } else {
        terrain.choose_high_ground_staging(
            snapshot.army_center,
            threat_pos,
            5 * WORLD_UNITS_PER_CELL,
            10 * WORLD_UNITS_PER_CELL,
            influence,
        )
    };
    let urgent_hill_commit = matches!(plan.posture, StrategicPosture::CommitHill { .. });

    let has_ranged_and_artillery =
        !snapshot.friendly_ranged.is_empty() && !snapshot.friendly_artillery.is_empty();
    let mut ranged_goal: Option<(i32, i32)> = None;
    let mut artillery_goal: Option<(i32, i32)> = None;

    if !snapshot.friendly_ranged.is_empty() && out.len() < budget_left {
        let max_range = snapshot
            .friendly_ranged
            .iter()
            .map(|&idx| roles.unit_profile(world, idx).max_range)
            .max()
            .unwrap_or(8 * WORLD_UNITS_PER_CELL);
        let ranged_anchor = if has_ranged_and_artillery {
            offset_relative_to_axis(front_anchor, threat_pos, 0, 3 * WORLD_UNITS_PER_CELL)
        } else {
            front_anchor
        };
        let ranged_standoff = params.support_standoff_wu.max(4 * WORLD_UNITS_PER_CELL);
        let raw_perch = if let Some(perch) = explicit_perch {
            if has_ranged_and_artillery {
                offset_relative_to_axis(perch, threat_pos, 0, 2 * WORLD_UNITS_PER_CELL + 256)
            } else {
                perch
            }
        } else if !snapshot.friendly_vanguard.is_empty() {
            terrain.choose_support_perch_with_los_view(
                los_world,
                ranged_anchor,
                threat_pos,
                false,
                max_range,
                false,
                ranged_standoff,
                params.perch_elevation_weight,
                influence,
            )
        } else {
            ranged_anchor
        };
        let perch = separate_squad_goal(
            raw_perch,
            front_anchor,
            threat_pos,
            &friendly_anchors,
            3 * WORLD_UNITS_PER_CELL,
            1,
            false,
            terrain,
        );
        ranged_goal = Some(perch);
        friendly_anchors.push(perch);
        let facing = arctangent(
            threat_pos.0.wrapping_sub(perch.0),
            threat_pos.1.wrapping_sub(perch.1),
        );
        let ids: Vec<u16> = snapshot
            .friendly_ranged
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                ((urgent_hill_commit || !u.skip_ranged_squad_move)
                    && !micro_memory.is_unit_micro_moving(u.id, tick))
                .then_some(u.id)
            })
            .collect();
        let ranged_form = if aoe_nearby {
            FORMATION_LOOSE_LINE
        } else if let Some(rec) = plan.recommended_formation
            && matches!(
                rec,
                FORMATION_LOOSE_LINE | FORMATION_STAGGERED_LINE | FORMATION_LONG_LINE
            )
        {
            rec
        } else {
            FORMATION_STAGGERED_LINE
        };
        if !ids.is_empty()
            && should_send_squad_move(
                &memory.ranged,
                perch,
                facing,
                ids.len(),
                tick,
                hysteresis_wu,
            )
        {
            let start =
                squad_center_for_ids(world, &snapshot.friendly_ranged, &ids, snapshot.army_center);
            let waypoints = terrain.plan_waypoints(start, perch, None, PathOptions::default());
            if let Some(pkt) = encoder.encode_movement(
                bot_net_id,
                &ids,
                &waypoints,
                Some(ranged_form),
                Some(facing),
            ) {
                record_squad_move(&mut memory.ranged, perch, facing, ids.len(), tick);
                out.push(pkt);
            }
        }
    }

    if !snapshot.friendly_artillery.is_empty() && out.len() < budget_left {
        let max_range = snapshot
            .friendly_artillery
            .iter()
            .map(|&idx| roles.unit_profile(world, idx).max_range)
            .max()
            .unwrap_or(7 * WORLD_UNITS_PER_CELL);
        let art_anchor = if has_ranged_and_artillery {
            offset_relative_to_axis(front_anchor, threat_pos, 0, -3 * WORLD_UNITS_PER_CELL)
        } else {
            front_anchor
        };
        let art_standoff = (params.support_standoff_wu + 2 * WORLD_UNITS_PER_CELL)
            .clamp(6 * WORLD_UNITS_PER_CELL, 9 * WORLD_UNITS_PER_CELL);
        let raw_perch = explicit_perch
            .map(|p| {
                if has_ranged_and_artillery {
                    offset_relative_to_axis(
                        p,
                        threat_pos,
                        WORLD_UNITS_PER_CELL,
                        -(2 * WORLD_UNITS_PER_CELL + 256),
                    )
                } else {
                    p
                }
            })
            .unwrap_or_else(|| {
                terrain.choose_support_perch_with_los_view(
                    los_world,
                    art_anchor,
                    threat_pos,
                    true,
                    max_range,
                    true,
                    art_standoff,
                    params.perch_elevation_weight,
                    influence,
                )
            });
        let perch = separate_squad_goal(
            raw_perch,
            front_anchor,
            threat_pos,
            &friendly_anchors,
            3 * WORLD_UNITS_PER_CELL,
            -1,
            true,
            terrain,
        );
        artillery_goal = Some(perch);
        friendly_anchors.push(perch);
        let facing = arctangent(
            threat_pos.0.wrapping_sub(perch.0),
            threat_pos.1.wrapping_sub(perch.1),
        );
        let ids: Vec<u16> = snapshot
            .friendly_artillery
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                (!micro_memory.is_unit_micro_moving(u.id, tick)).then_some(u.id)
            })
            .collect();
        let in_deep_water = snapshot.friendly_artillery.iter().any(|&idx| {
            world.unit(idx).is_some_and(|u| {
                terrain.tile_at_world(u.position.0, u.position.1).media == MediaDepth::Deep
            })
        });
        if !ids.is_empty()
            && (in_deep_water
                || should_send_squad_move(
                    &memory.artillery,
                    perch,
                    facing,
                    ids.len(),
                    tick,
                    hysteresis_wu,
                ))
        {
            let start = squad_center_for_ids(
                world,
                &snapshot.friendly_artillery,
                &ids,
                snapshot.army_center,
            );
            let waypoints = terrain.plan_waypoints(
                start,
                perch,
                None,
                PathOptions {
                    avoid_wet: true,
                    enemy_threat_weight: 0,
                    max_waypoints: MAX_WAYPOINTS,
                },
            );
            if let Some(pkt) = encoder.encode_movement(
                bot_net_id,
                &ids,
                &waypoints,
                Some(FORMATION_LOOSE_LINE),
                Some(facing),
            ) {
                record_squad_move(&mut memory.artillery, perch, facing, ids.len(), tick);
                out.push(pkt);
            }
        }
    }

    if !snapshot.friendly_healers.is_empty() && out.len() < budget_left {
        let healer_standoff = (params.support_standoff_wu - WORLD_UNITS_PER_CELL)
            .clamp(3 * WORLD_UNITS_PER_CELL, 5 * WORLD_UNITS_PER_CELL);
        let healer_lateral = if ranged_goal.is_some() && artillery_goal.is_none() {
            -(2 * WORLD_UNITS_PER_CELL + 256)
        } else if artillery_goal.is_some() && ranged_goal.is_none() {
            2 * WORLD_UNITS_PER_CELL + 256
        } else {
            0
        };
        let raw_healer_goal = if let StrategicPosture::AssassinHunt { vip_safe_pos, .. } =
            plan.posture
            && !snapshot.friendly_vips.is_empty()
        {
            offset_relative_to_axis(
                vip_safe_pos,
                threat_pos,
                -WORLD_UNITS_PER_CELL,
                healer_lateral,
            )
        } else {
            offset_relative_to_axis(front_anchor, threat_pos, healer_standoff, healer_lateral)
        };
        let healer_goal = separate_squad_goal(
            raw_healer_goal,
            front_anchor,
            threat_pos,
            &friendly_anchors,
            2 * WORLD_UNITS_PER_CELL + 256,
            if healer_lateral < 0 { -1 } else { 1 },
            false,
            terrain,
        );
        friendly_anchors.push(healer_goal);
        let facing = arctangent(
            threat_pos.0.wrapping_sub(healer_goal.0),
            threat_pos.1.wrapping_sub(healer_goal.1),
        );
        let ids: Vec<u16> = snapshot
            .friendly_healers
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                ((urgent_hill_commit || (!u.skip_ranged_squad_move && !u.has_target_order))
                    && !micro_memory.is_unit_micro_moving(u.id, tick)
                    && !micro_memory.is_unit_held_for_wight_pop(u.id))
                .then_some(u.id)
            })
            .collect();
        if !ids.is_empty()
            && should_send_squad_move(
                &memory.healer,
                healer_goal,
                facing,
                ids.len(),
                tick,
                hysteresis_wu,
            )
        {
            let start = squad_center_for_ids(
                world,
                &snapshot.friendly_healers,
                &ids,
                snapshot.army_center,
            );
            let waypoints = terrain.plan_waypoints(
                start,
                healer_goal,
                Some(influence),
                PathOptions {
                    avoid_wet: false,
                    enemy_threat_weight: FLANK_THREAT_WEIGHT / 2,
                    max_waypoints: MAX_WAYPOINTS,
                },
            );
            if let Some(pkt) = encoder.encode_movement(
                bot_net_id,
                &ids,
                &waypoints,
                Some(FORMATION_LOOSE_LINE),
                Some(facing),
            ) {
                record_squad_move(&mut memory.healer, healer_goal, facing, ids.len(), tick);
                out.push(pkt);
            }
        }
    }

    if !snapshot.friendly_detonators.is_empty()
        && !snapshot.enemy_clusters.is_empty()
        && out.len() < budget_left
    {
        let hold_detonators = matches!(
            plan.posture,
            StrategicPosture::HoldHighGround { .. }
                | StrategicPosture::StageOutsideHill { .. }
                | StrategicPosture::PokeAndScreen { .. }
        );
        let det_goal = choose_detonator_goal(
            world,
            roles,
            snapshot,
            terrain,
            front_anchor,
            threat_pos,
            &friendly_anchors,
            hold_detonators,
        );
        let det_facing = arctangent(
            threat_pos.0.wrapping_sub(det_goal.0),
            threat_pos.1.wrapping_sub(det_goal.1),
        );
        let ids: Vec<u16> = snapshot
            .friendly_detonators
            .iter()
            .filter_map(|&idx| {
                let u = world.unit(idx)?;
                (!micro_memory.is_unit_micro_moving(u.id, tick)
                    && !micro_memory.is_unit_held_for_wight_pop(u.id))
                .then_some(u.id)
            })
            .collect();
        if !ids.is_empty()
            && should_send_squad_move(
                &memory.detonator,
                det_goal,
                det_facing,
                ids.len(),
                tick,
                hysteresis_wu,
            )
        {
            let start = squad_center_for_ids(
                world,
                &snapshot.friendly_detonators,
                &ids,
                snapshot.army_center,
            );
            let waypoints = terrain.plan_waypoints(
                start,
                det_goal,
                Some(influence),
                PathOptions {
                    avoid_wet: false,
                    enemy_threat_weight: DETONATOR_THREAT_WEIGHT,
                    max_waypoints: MAX_WAYPOINTS,
                },
            );
            if let Some(pkt) = encoder.encode_movement(
                bot_net_id,
                &ids,
                &waypoints,
                Some(FORMATION_LOOSE_LINE),
                Some(det_facing),
            ) {
                record_squad_move(&mut memory.detonator, det_goal, det_facing, ids.len(), tick);
                out.push(pkt);
            }
        }
    }

    out
}

fn squad_center_for_ids<W: BotWorldView + ?Sized>(
    world: &W,
    slots: &[usize],
    unit_ids: &[u16],
    fallback: (i32, i32),
) -> (i32, i32) {
    let mut sx = 0i64;
    let mut sy = 0i64;
    let mut count = 0i64;
    for &idx in slots {
        if let Some(u) = world.unit(idx)
            && unit_ids.contains(&u.id)
        {
            sx += i64::from(u.position.0);
            sy += i64::from(u.position.1);
            count += 1;
        }
    }
    if count > 0 {
        ((sx / count) as i32, (sy / count) as i32)
    } else {
        fallback
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_body_count_posture<W: BotWorldView + ?Sized>(
    world: &W,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    evaluate_body_count_posture_with_plan(
        world,
        params,
        snapshot,
        terrain,
        influence,
        primary_threat,
        active_enemy_teams,
        policy_eval,
        None,
        rng,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_body_count_posture_with_plan<W: BotWorldView + ?Sized>(
    world: &W,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    game_plan: Option<&GamePlan>,
    rng: &mut BotRng,
) -> StrategicPosture {
    if snapshot.enemy_clusters.is_empty() {
        let roam = roam_waypoint(world, snapshot.army_center, rng);
        return StrategicPosture::Advance { target_pos: roam };
    }

    let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
    let nearest_enemy_dist = distance2d(
        primary_threat.0 - snapshot.army_center.0,
        primary_threat.1 - snapshot.army_center.1,
    );
    let outnumbered_ffa = active_enemy_teams >= 2
        && i64::from(snapshot.our_value) * 100
            < i64::from(strongest_enemy) * i64::from(params.ffa_hold_value_ratio_pct)
        && rivals_closer_to_each_other_than_us(snapshot);
    let sandwiched_ffa = active_enemy_teams >= 2 && is_sandwiched_in_ffa(snapshot);
    let healthy_enemy_teams = crate::bot::plan::healthy_enemy_team_count(snapshot);
    let non_aggressor = game_plan.is_none_or(|gp| gp.doctrine != GameDoctrine::TempoPush);
    let third_party_commit = game_plan.is_some_and(|gp| {
        matches!(
            gp.phase,
            GamePhase::DecisiveCommit {
                target_team: Some(_)
            }
        )
    });
    let multi_ffa_hold_ratio_pct = (params.ffa_hold_value_ratio_pct + 25).clamp(105, 120);
    let multi_ffa_patient_hold = active_enemy_teams >= 3
        && healthy_enemy_teams >= 3
        && non_aggressor
        && !third_party_commit
        && i64::from(snapshot.our_value) * 100
            < i64::from(strongest_enemy) * i64::from(multi_ffa_hold_ratio_pct);
    let hold_ffa = outnumbered_ffa || sandwiched_ffa || multi_ffa_patient_hold;

    let preferred_team = game_plan.and_then(|gp| match gp.phase {
        GamePhase::DecisiveCommit { target_team } => target_team,
        _ => None,
    });
    let (target_pos, target_val) =
        select_target_enemy_cluster_for_team(snapshot, params, preferred_team);
    let trade = estimate_engagement_trade(
        snapshot.army_center,
        target_pos,
        target_val,
        snapshot,
        terrain,
        params,
    );
    let dist_to_target = distance2d(
        target_pos.0 - snapshot.army_center.0,
        target_pos.1 - snapshot.army_center.1,
    );
    let terrain_pen = trade.uphill_penalty + trade.wet_penalty + trade.choke_penalty;
    let sample_dz = world.sample_ground_z(target_pos) - world.sample_ground_z(snapshot.army_center);
    let terrain_dz = terrain.tile_at_world(target_pos.0, target_pos.1).mean_z
        - terrain
            .tile_at_world(snapshot.army_center.0, snapshot.army_center.1)
            .mean_z;
    let enemy_elevation_advantage = if sample_dz != 0 {
        sample_dz
    } else {
        terrain_dz
    };
    let enemy_on_high_ground = enemy_elevation_advantage >= 256;
    let (_, compact_enemy_count) =
        enemy_strength_near(snapshot, target_pos, 8 * WORLD_UNITS_PER_CELL);
    let enemy_is_compact_ball = compact_enemy_count >= 6;
    let clear_value_advantage =
        i64::from(snapshot.our_value) * 100 >= i64::from(target_val.max(1)) * 125;
    let overwhelming_advantage =
        i64::from(snapshot.our_value) * 100 >= i64::from(target_val.max(1)) * 150;
    let uphill_poke_preferred = enemy_on_high_ground
        && nearest_enemy_dist >= 7 * WORLD_UNITS_PER_CELL
        && i64::from(snapshot.our_value) * 100 < i64::from(target_val.max(1)) * 140;
    let unfavorable_approach = (nearest_enemy_dist >= 8 * WORLD_UNITS_PER_CELL
        && dist_to_target >= 8 * WORLD_UNITS_PER_CELL
        && terrain_pen >= 420
        && trade.net_score < -150)
        || uphill_poke_preferred;
    let big_vanguard_flank = snapshot.friendly_vanguard.len() >= 10
        && (clear_value_advantage || !(enemy_is_compact_ball && enemy_on_high_ground));
    let anti_aoe_overwhelming_flank = !snapshot.enemy_aoe_positions.is_empty()
        && snapshot.friendly_vanguard.len() >= params.flank_min_vanguard.max(4) as usize
        && overwhelming_advantage
        && !(enemy_is_compact_ball && enemy_on_high_ground);
    let can_flank = params.enable_flanking && (big_vanguard_flank || anti_aoe_overwhelming_flank);

    let make_poke = || {
        let desired_standoff = (snapshot.our_max_range_wu - WORLD_UNITS_PER_CELL)
            .clamp(6 * WORLD_UNITS_PER_CELL, 13 * WORLD_UNITS_PER_CELL);
        let perch_pos = terrain.choose_high_ground_staging(
            snapshot.army_center,
            target_pos,
            (desired_standoff - 2 * WORLD_UNITS_PER_CELL).max(5 * WORLD_UNITS_PER_CELL),
            desired_standoff + params.poke_standoff_margin_wu,
            influence,
        );
        let screen_pos = compute_screen_position(perch_pos, target_pos, terrain);
        StrategicPosture::PokeAndScreen {
            perch_pos,
            screen_pos,
            threat_pos: target_pos,
        }
    };
    let make_hold = || {
        if let Some((ranged_pos, ranged_dist, ranged_range)) =
            melee_under_ranged_threat(snapshot, snapshot.army_center)
        {
            let (local_enemy_val, _) =
                enemy_strength_near(snapshot, ranged_pos, 10 * WORLD_UNITS_PER_CELL);
            if snapshot.our_value >= local_enemy_val || ranged_dist <= 9 * WORLD_UNITS_PER_CELL {
                return StrategicPosture::Advance {
                    target_pos: ranged_pos,
                };
            }
            let min_safe =
                safe_ranged_standoff_wu(ranged_range).max(ranged_dist + 3 * WORLD_UNITS_PER_CELL);
            if let Some(safe_anchor) = terrain.choose_safe_high_ground_staging(
                snapshot.army_center,
                ranged_pos,
                min_safe,
                min_safe + 8 * WORLD_UNITS_PER_CELL,
                ranged_pos,
                min_safe,
                influence,
            ) && melee_under_ranged_threat(snapshot, safe_anchor).is_none()
            {
                return StrategicPosture::HoldHighGround {
                    anchor_pos: safe_anchor,
                    threat_pos: ranged_pos,
                };
            }
            return StrategicPosture::Advance {
                target_pos: ranged_pos,
            };
        }
        let anchor_pos = terrain.choose_high_ground_staging(
            snapshot.army_center,
            primary_threat,
            7 * WORLD_UNITS_PER_CELL,
            16 * WORLD_UNITS_PER_CELL,
            influence,
        );
        StrategicPosture::HoldHighGround {
            anchor_pos,
            threat_pos: primary_threat,
        }
    };

    if let Some(gp) = game_plan {
        if hold_ffa && nearest_enemy_dist > 7 * WORLD_UNITS_PER_CELL {
            return make_hold();
        }
        if params.enable_poke_and_screen && snapshot.our_ranged_value > 0 && unfavorable_approach {
            return make_poke();
        }
        if nearest_enemy_dist > EMERGENCY_CONTACT_DIST_WU {
            match gp.phase {
                GamePhase::OpeningFormUp => {
                    if melee_under_ranged_threat(snapshot, snapshot.army_center).is_some() {
                        return make_hold();
                    }
                    return StrategicPosture::HoldHighGround {
                        anchor_pos: snapshot.army_center,
                        threat_pos: primary_threat,
                    };
                }
                GamePhase::ClaimPosition { anchor } => {
                    if params.enable_poke_and_screen
                        && snapshot.our_ranged_value > 0
                        && dist_to_target <= snapshot.our_max_range_wu + 4 * WORLD_UNITS_PER_CELL
                    {
                        let screen_pos = compute_screen_position(anchor, target_pos, terrain);
                        return StrategicPosture::PokeAndScreen {
                            perch_pos: anchor,
                            screen_pos,
                            threat_pos: target_pos,
                        };
                    }
                    if melee_under_ranged_threat(snapshot, snapshot.army_center).is_some()
                        || melee_under_ranged_threat(snapshot, anchor).is_some()
                    {
                        return make_hold();
                    }
                    return StrategicPosture::HoldHighGround {
                        anchor_pos: anchor,
                        threat_pos: primary_threat,
                    };
                }
                GamePhase::SkirmishAndTrade | GamePhase::ProtectLead => {
                    if params.enable_poke_and_screen && snapshot.our_ranged_value > 0 {
                        return make_poke();
                    }
                    return make_hold();
                }
                GamePhase::DecisiveCommit { .. } => {
                    if can_flank
                        && (gp.doctrine == GameDoctrine::WideFlankPincer
                            || !snapshot.enemy_aoe_positions.is_empty())
                    {
                        return build_flank_posture(
                            snapshot, terrain, influence, target_pos, params,
                        );
                    }
                    return StrategicPosture::Advance { target_pos };
                }
            }
        }
    }

    if let Some(eval) = policy_eval {
        let w = params.policy_weight_pct.clamp(0, 100);
        let mut priors = [0i32; 4];
        if hold_ffa && nearest_enemy_dist > 7 * WORLD_UNITS_PER_CELL {
            priors[MacroAction::HoldOrCrestPerch.index()] += 950;
            priors[MacroAction::RetreatOrDisengage.index()] += 700;
        }
        if params.enable_poke_and_screen && snapshot.our_ranged_value > 0 && unfavorable_approach {
            priors[MacroAction::HoldOrCrestPerch.index()] += 900;
        }
        if can_flank {
            if !snapshot.enemy_aoe_positions.is_empty() {
                priors[MacroAction::FlankMove.index()] += 700;
            } else {
                priors[MacroAction::FlankMove.index()] += 120;
            }
        } else {
            priors[MacroAction::FlankMove.index()] -= 1_400;
        }
        if active_enemy_teams == 1
            && trade.net_score >= 150
            && snapshot.enemy_aoe_positions.is_empty()
        {
            priors[MacroAction::DirectAdvance.index()] += 550;
        }

        let mut best_action = MacroAction::DirectAdvance;
        let mut best_score = i32::MIN;
        for action in [
            MacroAction::DirectAdvance,
            MacroAction::FlankMove,
            MacroAction::HoldOrCrestPerch,
            MacroAction::RetreatOrDisengage,
        ] {
            let idx = action.index();
            let s = ((eval.macro_logits[idx] * w) / 100).saturating_add(priors[idx]);
            if s > best_score {
                best_score = s;
                best_action = action;
            }
        }

        return match best_action {
            MacroAction::DirectAdvance => StrategicPosture::Advance { target_pos },
            MacroAction::FlankMove => {
                if can_flank {
                    build_flank_posture(snapshot, terrain, influence, target_pos, params)
                } else {
                    StrategicPosture::Advance { target_pos }
                }
            }
            MacroAction::HoldOrCrestPerch => {
                if params.enable_poke_and_screen
                    && snapshot.our_ranged_value > 0
                    && (uphill_poke_preferred
                        || (nearest_enemy_dist >= 7 * WORLD_UNITS_PER_CELL
                            && terrain_pen >= 340
                            && trade.net_score < -100))
                {
                    make_poke()
                } else if (hold_ffa || trade.net_score < -450)
                    && nearest_enemy_dist > 7 * WORLD_UNITS_PER_CELL
                {
                    make_hold()
                } else if can_flank && !snapshot.enemy_aoe_positions.is_empty() {
                    build_flank_posture(snapshot, terrain, influence, target_pos, params)
                } else {
                    StrategicPosture::Advance { target_pos }
                }
            }
            MacroAction::RetreatOrDisengage => {
                if (hold_ffa || trade.net_score < -450)
                    && nearest_enemy_dist > 7 * WORLD_UNITS_PER_CELL
                {
                    make_hold()
                } else if params.enable_poke_and_screen
                    && snapshot.our_ranged_value > 0
                    && (uphill_poke_preferred
                        || (nearest_enemy_dist >= 7 * WORLD_UNITS_PER_CELL
                            && terrain_pen >= 340
                            && trade.net_score < -100))
                {
                    make_poke()
                } else if can_flank && !snapshot.enemy_aoe_positions.is_empty() {
                    build_flank_posture(snapshot, terrain, influence, target_pos, params)
                } else {
                    StrategicPosture::Advance { target_pos }
                }
            }
            MacroAction::ContestObjective | MacroAction::StageNearObjective => {
                StrategicPosture::Advance { target_pos }
            }
        };
    }

    if hold_ffa && nearest_enemy_dist > 7 * WORLD_UNITS_PER_CELL {
        return make_hold();
    }

    if params.enable_poke_and_screen && snapshot.our_ranged_value > 0 && unfavorable_approach {
        let desired_standoff = (snapshot.our_max_range_wu - WORLD_UNITS_PER_CELL)
            .clamp(6 * WORLD_UNITS_PER_CELL, 13 * WORLD_UNITS_PER_CELL);
        let perch_pos = terrain.choose_high_ground_staging(
            snapshot.army_center,
            target_pos,
            (desired_standoff - 2 * WORLD_UNITS_PER_CELL).max(5 * WORLD_UNITS_PER_CELL),
            desired_standoff + params.poke_standoff_margin_wu,
            influence,
        );
        let screen_pos = compute_screen_position(perch_pos, target_pos, terrain);
        return StrategicPosture::PokeAndScreen {
            perch_pos,
            screen_pos,
            threat_pos: target_pos,
        };
    }

    if can_flank && !snapshot.enemy_aoe_positions.is_empty() {
        return build_flank_posture(snapshot, terrain, influence, target_pos, params);
    }

    StrategicPosture::Advance { target_pos }
}

fn compute_screen_position(
    perch_pos: (i32, i32),
    threat_pos: (i32, i32),
    terrain: &TerrainGrid,
) -> (i32, i32) {
    let dx = threat_pos.0 - perch_pos.0;
    let dy = threat_pos.1 - perch_pos.1;
    let d = distance2d(dx, dy).max(1);
    let screen_lead = (3 * WORLD_UNITS_PER_CELL).min(d / 2);
    let raw = (
        perch_pos.0 + ((i64::from(dx) * i64::from(screen_lead)) / i64::from(d)) as i32,
        perch_pos.1 + ((i64::from(dy) * i64::from(screen_lead)) / i64::from(d)) as i32,
    );
    if terrain.tile_at_world(raw.0, raw.1).is_walkable() {
        raw
    } else {
        perch_pos
    }
}

fn build_flank_posture(
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    target_pos: (i32, i32),
    params: &BotParams,
) -> StrategicPosture {
    let center_goal = terrain.choose_vanguard_anchor(
        snapshot.army_center,
        target_pos,
        MAX_ADVANCE_STEP_WU,
        influence,
    );
    let dx = target_pos.0 - snapshot.army_center.0;
    let dy = target_pos.1 - snapshot.army_center.1;
    let len = distance2d(dx, dy).max(1);
    let base_lateral = params
        .flank_lateral_offset_wu
        .clamp(3 * WORLD_UNITS_PER_CELL, 10 * WORLD_UNITS_PER_CELL);
    let closing_in = len <= 8 * WORLD_UNITS_PER_CELL;
    let lateral = if closing_in {
        2 * WORLD_UNITS_PER_CELL + 256
    } else {
        base_lateral
    };
    let flank_base = if closing_in {
        if let Some(&aoe_pos) = snapshot
            .enemy_aoe_positions
            .iter()
            .min_by_key(|&&p| distance2d(p.0 - target_pos.0, p.1 - target_pos.1))
            .filter(|&&p| {
                distance2d(p.0 - target_pos.0, p.1 - target_pos.1) <= 8 * WORLD_UNITS_PER_CELL
            })
        {
            aoe_pos
        } else {
            target_pos
        }
    } else {
        center_goal
    };
    let perp_x = ((-i64::from(dy) * i64::from(lateral)) / i64::from(len)) as i32;
    let perp_y = ((i64::from(dx) * i64::from(lateral)) / i64::from(len)) as i32;

    let left_raw = (flank_base.0 + perp_x, flank_base.1 + perp_y);
    let right_raw = (flank_base.0 - perp_x, flank_base.1 - perp_y);
    let left_anchor = terrain.choose_vanguard_anchor(left_raw, left_raw, 0, influence);
    let right_anchor = terrain.choose_vanguard_anchor(right_raw, right_raw, 0, influence);

    let score_flank = |pt: (i32, i32)| -> i64 {
        let tile = terrain.tile_at_world(pt.0, pt.1);
        let walk = if tile.is_walkable() { 0i64 } else { -20_000 };
        let media = match tile.media {
            MediaDepth::Dry => 800i64,
            MediaDepth::Shallow => -400,
            MediaDepth::Deep => -8_000,
        };
        walk + media + i64::from(tile.mean_z) * 4
    };

    let (flank_goal, opp_perp) = if score_flank(left_anchor) >= score_flank(right_anchor) {
        (left_anchor, (-perp_x, -perp_y))
    } else {
        (right_anchor, (perp_x, perp_y))
    };

    let want_scout = params.enable_scout_decoy
        && !closing_in
        && snapshot.friendly_vanguard.len() >= (params.flank_min_vanguard.max(3) + 1) as usize
        && !snapshot.enemy_aoe_positions.is_empty();
    let scout_goal = if want_scout {
        let lead = params
            .scout_lead_offset_wu
            .clamp(3 * WORLD_UNITS_PER_CELL, 8 * WORLD_UNITS_PER_CELL)
            .min(
                len.saturating_sub(2 * WORLD_UNITS_PER_CELL)
                    .max(2 * WORLD_UNITS_PER_CELL),
            );
        let fwd_x = ((i64::from(dx) * i64::from(lead)) / i64::from(len)) as i32;
        let fwd_y = ((i64::from(dy) * i64::from(lead)) / i64::from(len)) as i32;
        let raw_scout = (
            center_goal.0 + fwd_x + opp_perp.0 / 2,
            center_goal.1 + fwd_y + opp_perp.1 / 2,
        );
        Some(terrain.choose_vanguard_anchor(raw_scout, raw_scout, 0, influence))
    } else {
        None
    };

    StrategicPosture::FlankAttack {
        center_goal,
        flank_goal,
        scout_goal,
        threat_pos: target_pos,
    }
}

fn partition_vanguard_wings<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    free_indices: &[usize],
    params: &BotParams,
    want_scout: bool,
) -> (Vec<u16>, Vec<u16>, Option<u16>) {
    let mut ordered = free_indices.to_vec();
    let mut scout_id = None;

    if want_scout && ordered.len() >= 4 {
        let best_scout_pos = ordered
            .iter()
            .enumerate()
            .max_by_key(|&(_, &idx)| {
                let p = roles.unit_profile(world, idx);
                let id = world.unit(idx).map_or(0, |u| u.id);
                (p.base_speed, -p.unit_weight, -i32::from(id as i16))
            })
            .map(|(pos, _)| pos);
        if let Some(pos) = best_scout_pos {
            let s_idx = ordered.remove(pos);
            scout_id = world.unit(s_idx).map(|u| u.id);
        }
    }

    ordered.sort_by_key(|&idx| world.unit(idx).map_or(0, |u| u.position.0 + u.position.1));
    let flank_pct = params.flank_wing_pct.clamp(20, 50) as usize;
    let flank_count = ((ordered.len() * flank_pct) / 100)
        .max(1)
        .min(ordered.len().saturating_sub(1));
    let center_count = ordered.len() - flank_count;

    let center_ids = ordered[..center_count]
        .iter()
        .filter_map(|&idx| world.unit(idx).map(|u| u.id))
        .collect();
    let flank_ids = ordered[center_count..]
        .iter()
        .filter_map(|&idx| world.unit(idx).map(|u| u.id))
        .collect();
    (center_ids, flank_ids, scout_id)
}

fn is_enemy_aoe_nearby(snapshot: &WorldSnapshot, pos: (i32, i32), radius_wu: i32) -> bool {
    let check = radius_wu.max(4 * WORLD_UNITS_PER_CELL);
    snapshot.enemy_aoe_positions.iter().any(|&epos| {
        distance2d(epos.0 - pos.0, epos.1 - pos.1) <= check
            || distance2d(
                epos.0 - snapshot.army_center.0,
                epos.1 - snapshot.army_center.1,
            ) <= check
    })
}

#[allow(clippy::too_many_arguments)]
fn evaluate_koth_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    game_plan: Option<&GamePlan>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let Some(hill_pos) = select_hill_flag(world, bot_team, snapshot.army_center) else {
        return evaluate_body_count_posture_with_plan(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            game_plan,
            rng,
        );
    };
    let threat_pos = nearest_enemy_position(snapshot, hill_pos).unwrap_or(primary_threat);

    if active_enemy_teams >= 2 {
        let we_hold_hill = (0..world.objective_flag_count())
            .filter_map(|i| world.objective_flag(i))
            .any(|f| f.position == hill_pos && f.holder_team == bot_team);
        let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
        let watch_rad = KOTH_CAPTURE_RADIUS + 4 * WORLD_UNITS_PER_CELL;
        let mut rival_teams_on_hill = Vec::new();
        for cluster in &snapshot.enemy_clusters {
            if distance2d(cluster.center.0 - hill_pos.0, cluster.center.1 - hill_pos.1) <= watch_rad
                && !rival_teams_on_hill.contains(&cluster.team)
            {
                rival_teams_on_hill.push(cluster.team);
            }
        }
        if !we_hold_hill && rival_teams_on_hill.len() >= 2 {
            if active_enemy_teams >= 3
                && crate::bot::plan::healthy_enemy_team_count(snapshot) >= 3
                && game_plan.is_none_or(|gp| gp.doctrine != GameDoctrine::TempoPush)
            {
                return resolve_stage_outside_hill_posture(
                    hill_pos,
                    KOTH_CAPTURE_RADIUS,
                    params,
                    snapshot,
                    terrain,
                    influence,
                );
            }
            if let Some(gp) = game_plan
                && gp.doctrine == GameDoctrine::PatientThirdParty
                && matches!(
                    gp.phase,
                    GamePhase::ClaimPosition { .. } | GamePhase::SkirmishAndTrade
                )
            {
                return resolve_stage_outside_hill_posture(
                    hill_pos,
                    KOTH_CAPTURE_RADIUS,
                    params,
                    snapshot,
                    terrain,
                    influence,
                );
            }
            let outnumbered = i64::from(snapshot.our_value) * 100
                < i64::from(strongest_enemy) * i64::from(params.ffa_hold_value_ratio_pct);
            if outnumbered && let Some(eval) = policy_eval {
                let w = params.policy_weight_pct.clamp(0, 100);
                let contest_s =
                    ((eval.macro_logits[MacroAction::ContestObjective.index()] * w) / 100) + 250;
                let stage_s =
                    ((eval.macro_logits[MacroAction::StageNearObjective.index()] * w) / 100) + 200;
                if stage_s > contest_s {
                    return resolve_stage_outside_hill_posture(
                        hill_pos,
                        KOTH_CAPTURE_RADIUS,
                        params,
                        snapshot,
                        terrain,
                        influence,
                    );
                }
            }
        }
    }

    StrategicPosture::ControlHill {
        hill_pos,
        capture_radius: KOTH_CAPTURE_RADIUS,
        threat_pos,
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_stage_outside_hill_posture(
    hill_pos: (i32, i32),
    capture_radius: i32,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
) -> StrategicPosture {
    let min_standoff = capture_radius + 2 * WORLD_UNITS_PER_CELL;
    let max_standoff = capture_radius + 7 * WORLD_UNITS_PER_CELL;
    let stage_pos = terrain.choose_high_ground_staging(
        snapshot.army_center,
        hill_pos,
        min_standoff,
        max_standoff,
        influence,
    );

    let Some(nearest_enemy_pos) = nearest_enemy_position(snapshot, snapshot.army_center) else {
        return StrategicPosture::StageOutsideHill {
            hill_pos,
            stage_pos,
            capture_radius,
        };
    };

    let d_enemy_army = distance2d(
        nearest_enemy_pos.0 - snapshot.army_center.0,
        nearest_enemy_pos.1 - snapshot.army_center.1,
    );
    let d_army_stage = distance2d(
        stage_pos.0 - snapshot.army_center.0,
        stage_pos.1 - snapshot.army_center.1,
    );
    let nearest_to_stage = nearest_enemy_position(snapshot, stage_pos).unwrap_or(nearest_enemy_pos);
    let d_enemy_stage = distance2d(
        nearest_to_stage.0 - stage_pos.0,
        nearest_to_stage.1 - stage_pos.1,
    );

    let enemy_closing_on_army = d_enemy_army <= 10 * WORLD_UNITS_PER_CELL;
    let enemy_closing_on_occupied_stage = d_army_stage <= 6 * WORLD_UNITS_PER_CELL
        && d_enemy_stage <= 10 * WORLD_UNITS_PER_CELL
        && d_enemy_army <= 12 * WORLD_UNITS_PER_CELL;
    let ranged_threat = melee_under_ranged_threat(snapshot, snapshot.army_center).or_else(|| {
        (d_army_stage <= 6 * WORLD_UNITS_PER_CELL)
            .then(|| melee_under_ranged_threat(snapshot, stage_pos))
            .flatten()
    });

    if !enemy_closing_on_army && !enemy_closing_on_occupied_stage && ranged_threat.is_none() {
        return StrategicPosture::StageOutsideHill {
            hill_pos,
            stage_pos,
            capture_radius,
        };
    }

    let threat_pos = if enemy_closing_on_army {
        nearest_enemy_pos
    } else if enemy_closing_on_occupied_stage {
        nearest_to_stage
    } else {
        ranged_threat.map_or(nearest_enemy_pos, |(pos, _, _)| pos)
    };
    let d_threat_army = distance2d(
        threat_pos.0 - snapshot.army_center.0,
        threat_pos.1 - snapshot.army_center.1,
    );
    let (local_enemy_val, _) = enemy_strength_near(snapshot, threat_pos, 10 * WORLD_UNITS_PER_CELL);
    let friendly_units = friendly_unit_count(snapshot);

    let fight_back = || {
        if params.enable_poke_and_screen
            && snapshot.our_ranged_value > 0
            && d_threat_army >= 5 * WORLD_UNITS_PER_CELL
        {
            let desired_standoff = (snapshot.our_max_range_wu - WORLD_UNITS_PER_CELL)
                .clamp(6 * WORLD_UNITS_PER_CELL, 13 * WORLD_UNITS_PER_CELL);
            let perch_pos = terrain.choose_high_ground_staging(
                snapshot.army_center,
                threat_pos,
                (desired_standoff - 2 * WORLD_UNITS_PER_CELL).max(5 * WORLD_UNITS_PER_CELL),
                desired_standoff + params.poke_standoff_margin_wu,
                influence,
            );
            let screen_pos = compute_screen_position(perch_pos, threat_pos, terrain);
            StrategicPosture::PokeAndScreen {
                perch_pos,
                screen_pos,
                threat_pos,
            }
        } else {
            StrategicPosture::Advance {
                target_pos: threat_pos,
            }
        }
    };

    let has_local_advantage = snapshot.our_value >= local_enemy_val;

    if let Some((_, _, ranged_range)) = ranged_threat {
        if has_local_advantage || d_threat_army <= 9 * WORLD_UNITS_PER_CELL {
            return fight_back();
        }
        let min_safe_dist =
            safe_ranged_standoff_wu(ranged_range).max(d_threat_army + 3 * WORLD_UNITS_PER_CELL);
        let safe_max_standoff = max_standoff.max(capture_radius + 12 * WORLD_UNITS_PER_CELL);
        if let Some(safe_stage_pos) = terrain.choose_safe_high_ground_staging(
            snapshot.army_center,
            hill_pos,
            min_standoff,
            safe_max_standoff,
            threat_pos,
            min_safe_dist,
            influence,
        ) && melee_under_ranged_threat(snapshot, safe_stage_pos).is_none()
        {
            return StrategicPosture::StageOutsideHill {
                hill_pos,
                stage_pos: safe_stage_pos,
                capture_radius,
            };
        }
        return fight_back();
    }

    let cornered_or_remnant = d_threat_army <= 7 * WORLD_UNITS_PER_CELL || friendly_units <= 6;

    if has_local_advantage || cornered_or_remnant {
        return fight_back();
    }

    let min_safe_dist = (d_threat_army + 3 * WORLD_UNITS_PER_CELL).max(11 * WORLD_UNITS_PER_CELL);
    if let Some(safe_stage_pos) = terrain.choose_safe_high_ground_staging(
        snapshot.army_center,
        hill_pos,
        min_standoff,
        max_standoff,
        threat_pos,
        min_safe_dist,
        influence,
    ) {
        return StrategicPosture::StageOutsideHill {
            hill_pos,
            stage_pos: safe_stage_pos,
            capture_radius,
        };
    }

    fight_back()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_lmoth_posture<W: BotWorldView + ?Sized>(
    world: &W,
    tick: u32,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    game_plan: Option<&GamePlan>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let Some(hill_pos) = select_hill_flag(world, bot_team, snapshot.army_center) else {
        return evaluate_body_count_posture_with_plan(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            game_plan,
            rng,
        );
    };

    let is_endgame = match world.game_state() {
        2 => world.game_timer() <= LMOTH_ENDGAME_TICKS,
        3 | 4 | 1 => true,
        _ => false,
    };
    let threat_pos = nearest_enemy_position(snapshot, hill_pos).unwrap_or(primary_threat);

    if is_endgame {
        return StrategicPosture::CommitHill {
            hill_pos,
            capture_radius: LMOTH_CAPTURE_RADIUS,
            threat_pos,
        };
    }

    let we_hold_hill = (0..world.objective_flag_count())
        .filter_map(|i| world.objective_flag(i))
        .any(|f| f.position == hill_pos && f.holder_team == bot_team);
    if we_hold_hill {
        let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
        let vulnerable_melee_under_fire = !is_endgame
            && melee_under_ranged_threat(snapshot, snapshot.army_center).is_some()
            && (snapshot.our_value < strongest_enemy || friendly_unit_count(snapshot) <= 6);
        if vulnerable_melee_under_fire {
            return resolve_stage_outside_hill_posture(
                hill_pos,
                LMOTH_CAPTURE_RADIUS,
                params,
                snapshot,
                terrain,
                influence,
            );
        }
        return StrategicPosture::ControlHill {
            hill_pos,
            capture_radius: LMOTH_CAPTURE_RADIUS,
            threat_pos,
        };
    }

    let hill_watch_radius = LMOTH_CAPTURE_RADIUS + 5 * WORLD_UNITS_PER_CELL;
    let mut rival_teams_on_hill = Vec::new();
    let mut enemy_value_on_hill = 0i32;
    for cluster in &snapshot.enemy_clusters {
        let d = distance2d(cluster.center.0 - hill_pos.0, cluster.center.1 - hill_pos.1);
        if d <= hill_watch_radius {
            enemy_value_on_hill = enemy_value_on_hill.saturating_add(cluster.combat_value);
            if !rival_teams_on_hill.contains(&cluster.team) {
                rival_teams_on_hill.push(cluster.team);
            }
        }
    }

    let make_stage_outside_hill = || {
        resolve_stage_outside_hill_posture(
            hill_pos,
            LMOTH_CAPTURE_RADIUS,
            params,
            snapshot,
            terrain,
            influence,
        )
    };

    if active_enemy_teams >= 2 && rival_teams_on_hill.len() >= 2 {
        return make_stage_outside_hill();
    }

    let multi_ffa_early_stage = !rival_teams_on_hill.is_empty()
        && active_enemy_teams >= 3
        && crate::bot::plan::healthy_enemy_team_count(snapshot) >= 3
        && world.game_state() == 2
        && world.game_timer() > LMOTH_ENDGAME_TICKS * 2
        && game_plan.is_none_or(|gp| {
            gp.doctrine != GameDoctrine::TempoPush
                && !matches!(gp.phase, GamePhase::DecisiveCommit { .. })
        });
    if multi_ffa_early_stage {
        return make_stage_outside_hill();
    }

    let weak_holder = rival_teams_on_hill.len() == 1
        && i64::from(enemy_value_on_hill) * 100
            <= i64::from(snapshot.our_value) * i64::from(params.lmoth_early_push_ratio_pct);

    if weak_holder || (active_enemy_teams <= 1 && rival_teams_on_hill.is_empty()) {
        return StrategicPosture::ControlHill {
            hill_pos,
            capture_radius: LMOTH_CAPTURE_RADIUS,
            threat_pos,
        };
    }

    if rival_teams_on_hill.is_empty() {
        let opening_stage_active = active_enemy_teams >= 2
            && world.game_state() == 2
            && world.game_timer() > LMOTH_ENDGAME_TICKS * 2
            && game_plan.is_some_and(|gp| {
                let start = gp.active_play_start_tick.unwrap_or(tick);
                tick.saturating_sub(start) < LMOTH_OPENING_STAGE_TICKS
            });
        if opening_stage_active {
            return make_stage_outside_hill();
        }
        let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
        let strong_or_equal = snapshot.our_value >= strongest_enemy;
        let outnumbered = i64::from(snapshot.our_value) * 100
            < i64::from(strongest_enemy) * i64::from(params.ffa_hold_value_ratio_pct);
        let decisive_commit =
            game_plan.is_some_and(|gp| matches!(gp.phase, GamePhase::DecisiveCommit { .. }));
        let patient_doctrine =
            game_plan.is_none_or(|gp| gp.doctrine == GameDoctrine::PatientThirdParty);
        let policy_prefers_stage = policy_eval.is_some_and(|eval| {
            let w = params.policy_weight_pct.clamp(0, 100);
            let stage_s = (eval.macro_logits[MacroAction::StageNearObjective.index()] * w) / 100;
            let contest_s = (eval.macro_logits[MacroAction::ContestObjective.index()] * w) / 100;
            stage_s > contest_s + 150
        });
        if !decisive_commit
            && !strong_or_equal
            && patient_doctrine
            && (outnumbered || policy_prefers_stage)
        {
            return make_stage_outside_hill();
        }
        return StrategicPosture::ControlHill {
            hill_pos,
            capture_radius: LMOTH_CAPTURE_RADIUS,
            threat_pos,
        };
    }

    if active_enemy_teams >= 2 {
        if let Some(gp) = game_plan {
            match gp.phase {
                GamePhase::ClaimPosition { .. }
                | GamePhase::SkirmishAndTrade
                | GamePhase::OpeningFormUp => return make_stage_outside_hill(),
                GamePhase::DecisiveCommit { .. } => {
                    return StrategicPosture::ControlHill {
                        hill_pos,
                        capture_radius: LMOTH_CAPTURE_RADIUS,
                        threat_pos,
                    };
                }
                GamePhase::ProtectLead => {}
            }
        }
        if let Some(eval) = policy_eval {
            let w = params.policy_weight_pct.clamp(0, 100);
            let contest_s = (eval.macro_logits[MacroAction::ContestObjective.index()] * w) / 100;
            let stage_s = (eval.macro_logits[MacroAction::StageNearObjective.index()] * w) / 100;
            if contest_s > stage_s {
                return StrategicPosture::ControlHill {
                    hill_pos,
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    threat_pos,
                };
            }
        }
        return make_stage_outside_hill();
    }

    if let Some(eval) = policy_eval {
        let w = params.policy_weight_pct.clamp(0, 100);
        let contest_s = (eval.macro_logits[MacroAction::ContestObjective.index()] * w) / 100;
        let engage_logit = eval.macro_logits[MacroAction::DirectAdvance.index()]
            .max(eval.macro_logits[MacroAction::FlankMove.index()]);
        let engage_s = (engage_logit * w) / 100;
        if contest_s > engage_s {
            return StrategicPosture::ControlHill {
                hill_pos,
                capture_radius: LMOTH_CAPTURE_RADIUS,
                threat_pos,
            };
        }
    }

    evaluate_body_count_posture(
        world,
        params,
        snapshot,
        terrain,
        influence,
        primary_threat,
        active_enemy_teams,
        policy_eval,
        rng,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_territories_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut held_flags = Vec::new();
    let mut unheld_flags = Vec::new();
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if flag.holder_team == bot_team {
            held_flags.push(flag.position);
        } else {
            unheld_flags.push(flag.position);
        }
    }
    let total_flags = held_flags.len() + unheld_flags.len();
    if total_flags == 0 {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let majority = total_flags / 2 + 1;
    let defending_majority = held_flags.len() >= majority || unheld_flags.is_empty();
    let (primary_flag, secondary_flag) = if defending_majority {
        held_flags.sort_by_key(|&pos| {
            nearest_enemy_position(snapshot, pos).map_or_else(
                || {
                    distance2d(
                        pos.0 - snapshot.army_center.0,
                        pos.1 - snapshot.army_center.1,
                    )
                },
                |ep| distance2d(pos.0 - ep.0, pos.1 - ep.1),
            )
        });
        let primary = held_flags[0];
        let secondary =
            (held_flags.len() >= 2 && snapshot.friendly_vanguard.len() >= 4).then(|| held_flags[1]);
        (primary, secondary)
    } else {
        unheld_flags.sort_by_key(|&pos| {
            distance2d(
                pos.0 - snapshot.army_center.0,
                pos.1 - snapshot.army_center.1,
            )
        });
        let primary = unheld_flags[0];
        let secondary = (unheld_flags.len() >= 2 && snapshot.friendly_vanguard.len() >= 4)
            .then(|| unheld_flags[1]);
        (primary, secondary)
    };
    let threat_pos = nearest_enemy_position(snapshot, primary_flag).unwrap_or(primary_threat);

    StrategicPosture::ControlTerritories {
        primary_flag,
        secondary_flag,
        capture_radius: LMOTH_CAPTURE_RADIUS,
        defending_majority,
        threat_pos,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_rally_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut untouched = Vec::new();
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if !flag.touched_by_team(bot_team) {
            untouched.push(flag.position);
        }
    }
    if untouched.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    untouched.sort_by_key(|&pos| {
        distance2d(
            pos.0 - snapshot.army_center.0,
            pos.1 - snapshot.army_center.1,
        )
    });
    let primary_flag = untouched[0];
    let secondary_flag = untouched.get(1).copied();
    let threat_pos = nearest_enemy_position(snapshot, primary_flag).unwrap_or(primary_threat);
    let screen_pos = if snapshot.enemy_points.is_empty() {
        primary_flag
    } else {
        let mid = (
            (primary_flag.0 + threat_pos.0) / 2,
            (primary_flag.1 + threat_pos.1) / 2,
        );
        terrain.choose_vanguard_anchor(snapshot.army_center, mid, MAX_ADVANCE_STEP_WU, influence)
    };

    StrategicPosture::RallyFlags {
        primary_flag,
        secondary_flag,
        screen_pos,
        threat_pos,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_stampede_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut scoring_flags = Vec::new();
    let mut all_flags = Vec::new();
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        all_flags.push(flag.position);
        if flag.holder_team == -1 || flag.holder_team == bot_team {
            scoring_flags.push(flag.position);
        }
    }
    let candidates = if scoring_flags.is_empty() {
        all_flags
    } else {
        scoring_flags
    };
    if candidates.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let mut runner_sum_x = 0i64;
    let mut runner_sum_y = 0i64;
    let mut runner_count = 0i64;
    for &idx in &snapshot.friendly_vanguard {
        if let Some(u) = world.unit(idx)
            && u.is_vip
        {
            runner_sum_x += i64::from(u.position.0);
            runner_sum_y += i64::from(u.position.1);
            runner_count += 1;
        }
    }
    let origin = if runner_count > 0 {
        (
            (runner_sum_x / runner_count) as i32,
            (runner_sum_y / runner_count) as i32,
        )
    } else {
        snapshot.army_center
    };

    let goal_flag = candidates
        .into_iter()
        .min_by_key(|&pos| distance2d(pos.0 - origin.0, pos.1 - origin.1))
        .unwrap_or(origin);

    let mut nearest_enemy_runner: Option<(i32, (i32, i32))> = None;
    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if u.is_vip && u.is_enemy_perceivable(world, bot_team) {
            let d = distance2d(u.position.0 - goal_flag.0, u.position.1 - goal_flag.1);
            if nearest_enemy_runner.is_none_or(|(bd, _)| d < bd) {
                nearest_enemy_runner = Some((d, u.position));
            }
        }
    }
    let threat_pos = nearest_enemy_runner
        .map(|(_, pos)| pos)
        .or_else(|| nearest_enemy_position(snapshot, goal_flag))
        .unwrap_or(primary_threat);

    let escort_pos = if snapshot.enemy_points.is_empty() {
        goal_flag
    } else {
        let dx = threat_pos.0 - goal_flag.0;
        let dy = threat_pos.1 - goal_flag.1;
        let d = distance2d(dx, dy).max(1);
        let lead = (2 * WORLD_UNITS_PER_CELL).min(d / 2);
        let raw = (
            goal_flag.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
            goal_flag.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
        );
        terrain.choose_vanguard_anchor(snapshot.army_center, raw, MAX_ADVANCE_STEP_WU, influence)
    };

    StrategicPosture::EscortStampede {
        goal_flag,
        escort_pos,
        capture_radius: STAMPEDE_CAPTURE_RADIUS,
        threat_pos,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_hunting_posture<W: BotWorldView + ?Sized>(
    world: &W,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    if snapshot.prey_clusters.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let best_prey = snapshot
        .prey_clusters
        .iter()
        .max_by_key(|c| {
            let dist = distance2d(
                c.center.0 - snapshot.army_center.0,
                c.center.1 - snapshot.army_center.1,
            );
            i64::from(c.members.len() as i32) * 1_200 + i64::from(c.combat_value)
                - i64::from(dist) / 2
        })
        .expect("non-empty prey_clusters");
    let prey_pos = best_prey.center;

    let close_hunter = snapshot
        .enemy_clusters
        .iter()
        .filter(|c| c.team >= 0)
        .filter_map(|c| {
            let d = distance2d(
                c.center.0 - snapshot.army_center.0,
                c.center.1 - snapshot.army_center.1,
            );
            (d <= 6 * WORLD_UNITS_PER_CELL).then_some((d, c.center))
        })
        .min_by_key(|&(d, _)| d)
        .map(|(_, pos)| pos);

    StrategicPosture::HuntPrey {
        prey_pos,
        threat_pos: close_hunter.unwrap_or(prey_pos),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_steal_the_bacon_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut best_ball = None;
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        let ball_bonus = if flag.is_movable_ball { 100_000i64 } else { 0 };
        let held_bonus = if flag.holder_team == bot_team {
            2_000i64
        } else {
            0
        };
        let dist = distance2d(
            flag.position.0 - snapshot.army_center.0,
            flag.position.1 - snapshot.army_center.1,
        );
        let score = ball_bonus + held_bonus - i64::from(dist);
        if best_ball.is_none_or(|(b, _)| score > b) {
            best_ball = Some((score, flag));
        }
    }
    let Some((_, ball)) = best_ball else {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    };

    let ball_pos = ball.position;
    let ball_object = (ball.object_index >= 0 && ball.object_identifier != 0)
        .then_some((ball.object_index, ball.object_identifier));
    let we_hold = ball.holder_team == bot_team
        || (ball.holder_team >= 0 && world.teams_are_allied(bot_team, ball.holder_team));
    let endgame = match world.game_state() {
        2 => world.game_timer() <= LMOTH_ENDGAME_TICKS,
        1 | 3 | 4 => true,
        _ => false,
    };
    let threat_pos = nearest_enemy_position(snapshot, ball_pos).unwrap_or(primary_threat);

    let keep_away_pos = if we_hold && !snapshot.enemy_points.is_empty() {
        let raw = offset_relative_to_axis(ball_pos, threat_pos, 6 * WORLD_UNITS_PER_CELL, 0);
        let tile = terrain.tile_at_world(raw.0, raw.1);
        if tile.is_walkable() && tile.media != MediaDepth::Deep {
            raw
        } else {
            terrain.choose_high_ground_staging(
                ball_pos,
                threat_pos,
                6 * WORLD_UNITS_PER_CELL,
                14 * WORLD_UNITS_PER_CELL,
                influence,
            )
        }
    } else {
        ball_pos
    };

    let escort_pos = if we_hold {
        if snapshot.enemy_points.is_empty() {
            ball_pos
        } else {
            let dx = threat_pos.0 - ball_pos.0;
            let dy = threat_pos.1 - ball_pos.1;
            let d = distance2d(dx, dy).max(1);
            let lead = (3 * WORLD_UNITS_PER_CELL).min(d / 2);
            let raw = (
                ball_pos.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
                ball_pos.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
            );
            terrain.choose_vanguard_anchor(
                snapshot.army_center,
                raw,
                MAX_ADVANCE_STEP_WU,
                influence,
            )
        }
    } else if ball.holder_team < 0 {
        if snapshot.enemy_points.is_empty() {
            ball_pos
        } else {
            let dx = threat_pos.0 - ball_pos.0;
            let dy = threat_pos.1 - ball_pos.1;
            let d = distance2d(dx, dy).max(1);
            let lead = (2 * WORLD_UNITS_PER_CELL).min(d / 2);
            let raw = (
                ball_pos.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
                ball_pos.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
            );
            terrain.choose_vanguard_anchor(
                snapshot.army_center,
                raw,
                MAX_ADVANCE_STEP_WU,
                influence,
            )
        }
    } else if endgame || active_enemy_teams <= 1 {
        ball_pos
    } else {
        let strongest_enemy = snapshot.enemy_by_team.values().copied().max().unwrap_or(0);
        let outnumbered = i64::from(snapshot.our_value) * 100
            < i64::from(strongest_enemy) * i64::from(params.ffa_hold_value_ratio_pct);
        if outnumbered {
            terrain.choose_high_ground_staging(
                snapshot.army_center,
                ball_pos,
                LMOTH_CAPTURE_RADIUS + 2 * WORLD_UNITS_PER_CELL,
                LMOTH_CAPTURE_RADIUS + 6 * WORLD_UNITS_PER_CELL,
                influence,
            )
        } else {
            ball_pos
        }
    };

    StrategicPosture::StealTheBacon {
        ball_pos,
        ball_object,
        holder_team: ball.holder_team,
        we_hold,
        escort_pos,
        keep_away_pos,
        endgame,
        threat_pos,
    }
}

fn point_in_goal_zone(pos: (i32, i32), zone: [i32; 4]) -> bool {
    let min_x = zone[0].min(zone[2]);
    let max_x = zone[0].max(zone[2]);
    let min_y = zone[1].min(zone[3]);
    let max_y = zone[1].max(zone[3]);
    pos.0 >= min_x && pos.0 <= max_x && pos.1 >= min_y && pos.1 <= max_y
}

fn goal_zone_center(zone: [i32; 4]) -> (i32, i32) {
    (
        ((i64::from(zone[0]) + i64::from(zone[2])) / 2) as i32,
        ((i64::from(zone[1]) + i64::from(zone[3])) / 2) as i32,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_captures_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut balls = Vec::new();
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if flag.is_movable_ball {
            balls.push(flag);
        }
    }
    if balls.is_empty() {
        for idx in 0..world.objective_flag_count() {
            if let Some(flag) = world.objective_flag(idx) {
                balls.push(flag);
            }
        }
    }
    if balls.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let our_goal_zone = world.goal_zone_for_team(bot_team);
    let goal_center = our_goal_zone.map_or_else(
        || {
            terrain.choose_high_ground_staging(
                snapshot.army_center,
                primary_threat,
                5 * WORLD_UNITS_PER_CELL,
                10 * WORLD_UNITS_PER_CELL,
                influence,
            )
        },
        goal_zone_center,
    );

    let mut carried_ball_pos: Option<(i32, i32)> = None;
    let mut best_pickup: Option<(i64, usize)> = None;
    let mut nearest_enemy_carrier: Option<(i32, (i32, i32))> = None;

    for (ball_idx, ball) in balls.iter().enumerate() {
        if our_goal_zone.is_some_and(|z| point_in_goal_zone(ball.position, z)) {
            continue;
        }
        let held_by_us = ball.holder_team == bot_team
            || (ball.holder_team >= 0 && world.teams_are_allied(bot_team, ball.holder_team));
        let friendly_adjacent = snapshot.friendly_points.iter().any(|&(fp, _)| {
            distance2d(fp.0 - ball.position.0, fp.1 - ball.position.1) <= 2 * WORLD_UNITS_PER_CELL
        });

        if held_by_us && friendly_adjacent {
            if carried_ball_pos.is_none() {
                carried_ball_pos = Some(ball.position);
            }
            continue;
        }

        let enemy_held = ball.holder_team >= 0
            && ball.holder_team != bot_team
            && !world.teams_are_allied(bot_team, ball.holder_team);
        if enemy_held {
            let d_goal = distance2d(
                ball.position.0 - goal_center.0,
                ball.position.1 - goal_center.1,
            );
            if nearest_enemy_carrier.is_none_or(|(bd, _)| d_goal < bd) {
                nearest_enemy_carrier = Some((d_goal, ball.position));
            }
        }

        let neutral_bonus = if ball.holder_team < 0 { 2_000i64 } else { 0 };
        let dist = distance2d(
            ball.position.0 - snapshot.army_center.0,
            ball.position.1 - snapshot.army_center.1,
        );
        let score = neutral_bonus - i64::from(dist);
        if best_pickup.is_none_or(|(b, _)| score > b) {
            best_pickup = Some((score, ball_idx));
        }
    }

    let (pickup_ball_pos, pickup_ball_object) = match best_pickup {
        Some((_, idx)) => {
            let b = balls[idx];
            let obj = (b.object_index >= 0 && b.object_identifier != 0)
                .then_some((b.object_index, b.object_identifier));
            (Some(b.position), obj)
        }
        None => (None, None),
    };

    let threat_pos = nearest_enemy_carrier
        .map(|(_, pos)| pos)
        .or_else(|| nearest_enemy_position(snapshot, goal_center))
        .unwrap_or(primary_threat);

    let defend_pos = if let Some((_, carrier_pos)) = nearest_enemy_carrier
        && distance2d(carrier_pos.0 - goal_center.0, carrier_pos.1 - goal_center.1)
            <= 12 * WORLD_UNITS_PER_CELL
    {
        terrain.choose_vanguard_anchor(
            snapshot.army_center,
            carrier_pos,
            MAX_ADVANCE_STEP_WU,
            influence,
        )
    } else if snapshot.enemy_points.is_empty() {
        goal_center
    } else {
        let dx = threat_pos.0 - goal_center.0;
        let dy = threat_pos.1 - goal_center.1;
        let d = distance2d(dx, dy).max(1);
        let lead = (3 * WORLD_UNITS_PER_CELL).min(d / 2);
        let raw = (
            goal_center.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
            goal_center.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
        );
        terrain.choose_vanguard_anchor(snapshot.army_center, raw, MAX_ADVANCE_STEP_WU, influence)
    };

    StrategicPosture::CaptureBalls {
        goal_center,
        pickup_ball_pos,
        pickup_ball_object,
        carried_ball_pos,
        defend_pos,
        threat_pos,
    }
}

fn evaluate_assassin_posture<W: BotWorldView + ?Sized>(
    world: &W,
    _params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    rng: &mut BotRng,
) -> StrategicPosture {
    let enemy_vip_pos = snapshot
        .enemy_vips
        .iter()
        .min_by_key(|&&(_, pos)| {
            distance2d(
                pos.0 - snapshot.army_center.0,
                pos.1 - snapshot.army_center.1,
            )
        })
        .map(|&(_, pos)| pos)
        .unwrap_or_else(|| {
            if snapshot.enemy_points.is_empty() {
                roam_waypoint(world, snapshot.army_center, rng)
            } else {
                primary_threat
            }
        });

    let vip_threat = snapshot
        .friendly_vips
        .first()
        .and_then(|&slot| world.unit(slot))
        .and_then(|u| nearest_enemy_position(snapshot, u.position))
        .unwrap_or(enemy_vip_pos);

    let raw_vip_safe = offset_relative_to_axis(
        snapshot.army_center,
        vip_threat,
        6 * WORLD_UNITS_PER_CELL,
        0,
    );
    let safe_tile = terrain.tile_at_world(raw_vip_safe.0, raw_vip_safe.1);
    let vip_safe_pos = if safe_tile.is_walkable() && safe_tile.media != MediaDepth::Deep {
        raw_vip_safe
    } else {
        terrain.choose_high_ground_staging(
            snapshot.army_center,
            vip_threat,
            6 * WORLD_UNITS_PER_CELL,
            12 * WORLD_UNITS_PER_CELL,
            influence,
        )
    };

    StrategicPosture::AssassinHunt {
        enemy_vip_pos,
        vip_safe_pos,
        threat_pos: vip_threat,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_ctf_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut home_flags = Vec::new();
    let mut enemy_flags = Vec::new();
    let mut fallback_flags = Vec::new();

    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        fallback_flags.push(flag);
        let orig_ours = flag.original_team == bot_team
            || (flag.original_team >= 0 && world.teams_are_allied(bot_team, flag.original_team));
        let held_ours = flag.holder_team == bot_team
            || (flag.holder_team >= 0 && world.teams_are_allied(bot_team, flag.holder_team));
        if orig_ours || (flag.original_team < 0 && held_ours) {
            home_flags.push(flag);
        } else if !held_ours {
            enemy_flags.push(flag);
        }
    }

    if fallback_flags.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let home_flag_rec = home_flags.iter().copied().min_by_key(|f| {
        nearest_enemy_position(snapshot, f.position).map_or_else(
            || {
                distance2d(
                    f.position.0 - snapshot.army_center.0,
                    f.position.1 - snapshot.army_center.1,
                )
            },
            |ep| distance2d(f.position.0 - ep.0, f.position.1 - ep.1),
        )
    });
    let home_flag = home_flag_rec.map(|f| f.position);

    let threat_radius_wu = 12 * WORLD_UNITS_PER_CELL;
    let home_under_threat = home_flag_rec.is_some_and(|hf| {
        let enemy_holds_home = hf.holder_team >= 0
            && hf.holder_team != bot_team
            && !world.teams_are_allied(bot_team, hf.holder_team);
        let enemy_near_home = snapshot.enemy_points.iter().any(|&(ep, _)| {
            distance2d(ep.0 - hf.position.0, ep.1 - hf.position.1) <= threat_radius_wu
        });
        enemy_holds_home || enemy_near_home
    });

    let attack_flag = enemy_flags
        .iter()
        .max_by_key(|f| {
            let defender_val: i32 = snapshot
                .enemy_points
                .iter()
                .filter(|&&(ep, _)| {
                    distance2d(ep.0 - f.position.0, ep.1 - f.position.1) <= 8 * WORLD_UNITS_PER_CELL
                })
                .map(|&(_, v)| v)
                .sum();
            let dist = distance2d(
                f.position.0 - snapshot.army_center.0,
                f.position.1 - snapshot.army_center.1,
            );
            -(i64::from(dist) + i64::from(defender_val) * 3)
        })
        .map(|f| f.position);

    let threat_pos = if home_under_threat && let Some(hf) = home_flag {
        nearest_enemy_position(snapshot, hf).unwrap_or(primary_threat)
    } else if let Some(af) = attack_flag {
        nearest_enemy_position(snapshot, af).unwrap_or(primary_threat)
    } else {
        primary_threat
    };

    let defense_pos = if let Some(hf) = home_flag {
        if let Some(ep) = nearest_enemy_position(snapshot, hf) {
            let dx = ep.0 - hf.0;
            let dy = ep.1 - hf.1;
            let d = distance2d(dx, dy).max(1);
            let lead = (2 * WORLD_UNITS_PER_CELL).min(d / 2);
            let raw = (
                hf.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
                hf.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
            );
            terrain.choose_vanguard_anchor(hf, raw, MAX_ADVANCE_STEP_WU, influence)
        } else {
            hf
        }
    } else {
        attack_flag.unwrap_or(primary_threat)
    };

    StrategicPosture::CaptureTheFlag {
        home_flag,
        attack_flag,
        home_under_threat,
        defense_pos,
        threat_pos,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_balls_on_parade_posture<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    params: &BotParams,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    primary_threat: (i32, i32),
    active_enemy_teams: usize,
    policy_eval: Option<&PolicyEvaluation>,
    rng: &mut BotRng,
) -> StrategicPosture {
    let mut balls = Vec::new();
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if flag.is_movable_ball {
            balls.push(flag);
        }
    }
    if balls.is_empty() {
        for idx in 0..world.objective_flag_count() {
            if let Some(flag) = world.objective_flag(idx) {
                balls.push(flag);
            }
        }
    }
    if balls.is_empty() {
        return evaluate_body_count_posture(
            world,
            params,
            snapshot,
            terrain,
            influence,
            primary_threat,
            active_enemy_teams,
            policy_eval,
            rng,
        );
    }

    let our_goal_zone = world.goal_zone_for_team(bot_team);
    let any_orig_team = balls.iter().any(|b| b.original_team >= 0);

    let mut our_balls = Vec::new();
    let mut enemy_balls = Vec::new();
    for &ball in &balls {
        let is_ours = if any_orig_team {
            ball.original_team == bot_team
                || (ball.original_team >= 0 && world.teams_are_allied(bot_team, ball.original_team))
        } else {
            our_goal_zone.is_some_and(|z| point_in_goal_zone(ball.position, z))
                || ball.holder_team == bot_team
        };
        if is_ours {
            our_balls.push(ball);
        } else {
            enemy_balls.push(ball);
        }
    }

    let home_center = our_goal_zone.map_or_else(
        || {
            our_balls
                .first()
                .map_or(snapshot.army_center, |b| b.position)
        },
        goal_zone_center,
    );

    let mut carried_home_ball_pos: Option<(i32, i32)> = None;
    let mut best_recovery: Option<(i64, usize)> = None;
    let mut nearest_enemy_carrier: Option<(i32, (i32, i32))> = None;
    let mut any_home_ball_displaced = false;

    for (idx, ball) in our_balls.iter().enumerate() {
        let in_home = our_goal_zone.map_or_else(
            || {
                distance2d(
                    ball.position.0 - home_center.0,
                    ball.position.1 - home_center.1,
                ) <= 3 * WORLD_UNITS_PER_CELL
                    && !(ball.holder_team >= 0
                        && ball.holder_team != bot_team
                        && !world.teams_are_allied(bot_team, ball.holder_team))
            },
            |z| point_in_goal_zone(ball.position, z),
        );
        if in_home {
            continue;
        }
        any_home_ball_displaced = true;

        let held_by_us = ball.holder_team == bot_team
            || (ball.holder_team >= 0 && world.teams_are_allied(bot_team, ball.holder_team));
        let friendly_adjacent = snapshot.friendly_points.iter().any(|&(fp, _)| {
            distance2d(fp.0 - ball.position.0, fp.1 - ball.position.1) <= 2 * WORLD_UNITS_PER_CELL
        });
        if held_by_us && friendly_adjacent {
            if carried_home_ball_pos.is_none() {
                carried_home_ball_pos = Some(ball.position);
            }
            continue;
        }

        let enemy_held = ball.holder_team >= 0
            && ball.holder_team != bot_team
            && !world.teams_are_allied(bot_team, ball.holder_team);
        if enemy_held {
            let d = distance2d(
                ball.position.0 - home_center.0,
                ball.position.1 - home_center.1,
            );
            if nearest_enemy_carrier.is_none_or(|(bd, _)| d < bd) {
                nearest_enemy_carrier = Some((d, ball.position));
            }
        }

        let loose_bonus = if ball.holder_team < 0 { 4_000i64 } else { 0 };
        let dist = distance2d(
            ball.position.0 - snapshot.army_center.0,
            ball.position.1 - snapshot.army_center.1,
        );
        let score = loose_bonus - i64::from(dist);
        if best_recovery.is_none_or(|(b, _)| score > b) {
            best_recovery = Some((score, idx));
        }
    }

    let (home_recovery_pos, home_recovery_object) = match best_recovery {
        Some((_, idx)) => {
            let b = our_balls[idx];
            let enemy_held = b.holder_team >= 0
                && b.holder_team != bot_team
                && !world.teams_are_allied(bot_team, b.holder_team);
            let obj = (!enemy_held && b.object_index >= 0 && b.object_identifier != 0)
                .then_some((b.object_index, b.object_identifier));
            (Some(b.position), obj)
        }
        None => (None, None),
    };

    let mut carried_enemy_ball_pos: Option<(i32, i32)> = None;
    let mut best_raid: Option<(i64, usize)> = None;

    for (idx, ball) in enemy_balls.iter().enumerate() {
        let held_by_us = ball.holder_team == bot_team
            || (ball.holder_team >= 0 && world.teams_are_allied(bot_team, ball.holder_team));
        let friendly_adjacent = snapshot.friendly_points.iter().any(|&(fp, _)| {
            distance2d(fp.0 - ball.position.0, fp.1 - ball.position.1) <= 2 * WORLD_UNITS_PER_CELL
        });
        if held_by_us && friendly_adjacent {
            if carried_enemy_ball_pos.is_none() {
                carried_enemy_ball_pos = Some(ball.position);
            }
            continue;
        }
        if our_goal_zone.is_some_and(|z| point_in_goal_zone(ball.position, z)) {
            continue;
        }

        let enemy_held = ball.holder_team >= 0
            && ball.holder_team != bot_team
            && !world.teams_are_allied(bot_team, ball.holder_team);
        if enemy_held {
            let d = distance2d(
                ball.position.0 - home_center.0,
                ball.position.1 - home_center.1,
            );
            if nearest_enemy_carrier.is_none_or(|(bd, _)| d < bd) {
                nearest_enemy_carrier = Some((d, ball.position));
            }
        }

        let defender_val: i32 = snapshot
            .enemy_points
            .iter()
            .filter(|&&(ep, _)| {
                distance2d(ep.0 - ball.position.0, ep.1 - ball.position.1)
                    <= 8 * WORLD_UNITS_PER_CELL
            })
            .map(|&(_, v)| v)
            .sum();
        let dist = distance2d(
            ball.position.0 - snapshot.army_center.0,
            ball.position.1 - snapshot.army_center.1,
        );
        let score = -(i64::from(dist) + i64::from(defender_val) * 2);
        if best_raid.is_none_or(|(b, _)| score > b) {
            best_raid = Some((score, idx));
        }
    }

    let (raid_ball_pos, raid_ball_object) = match best_raid {
        Some((_, idx)) => {
            let b = enemy_balls[idx];
            let obj = (b.object_index >= 0 && b.object_identifier != 0)
                .then_some((b.object_index, b.object_identifier));
            (Some(b.position), obj)
        }
        None => (None, None),
    };

    let threat_radius_wu = 12 * WORLD_UNITS_PER_CELL;
    let enemy_near_home = snapshot
        .enemy_points
        .iter()
        .any(|&(ep, _)| distance2d(ep.0 - home_center.0, ep.1 - home_center.1) <= threat_radius_wu);
    let home_under_threat =
        enemy_near_home || any_home_ball_displaced || nearest_enemy_carrier.is_some();

    let threat_pos = nearest_enemy_carrier
        .map(|(_, pos)| pos)
        .or_else(|| nearest_enemy_position(snapshot, home_center))
        .unwrap_or(primary_threat);

    let defense_pos = if let Some((_, carrier_pos)) = nearest_enemy_carrier
        && distance2d(carrier_pos.0 - home_center.0, carrier_pos.1 - home_center.1)
            <= 14 * WORLD_UNITS_PER_CELL
    {
        terrain.choose_vanguard_anchor(
            snapshot.army_center,
            carrier_pos,
            MAX_ADVANCE_STEP_WU,
            influence,
        )
    } else if snapshot.enemy_points.is_empty() {
        home_center
    } else {
        let dx = threat_pos.0 - home_center.0;
        let dy = threat_pos.1 - home_center.1;
        let d = distance2d(dx, dy).max(1);
        let lead = (3 * WORLD_UNITS_PER_CELL).min(d / 2);
        let raw = (
            home_center.0 + ((i64::from(dx) * i64::from(lead)) / i64::from(d)) as i32,
            home_center.1 + ((i64::from(dy) * i64::from(lead)) / i64::from(d)) as i32,
        );
        terrain.choose_vanguard_anchor(home_center, raw, MAX_ADVANCE_STEP_WU, influence)
    };

    StrategicPosture::BallsOnParade {
        home_center,
        home_recovery_pos,
        home_recovery_object,
        carried_home_ball_pos,
        raid_ball_pos,
        raid_ball_object,
        carried_enemy_ball_pos,
        carry_away_pos: home_center,
        home_under_threat,
        defense_pos,
        threat_pos,
    }
}

fn select_hill_flag<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    army_center: (i32, i32),
) -> Option<(i32, i32)> {
    let mut best: Option<(i64, (i32, i32))> = None;
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        let d = distance2d(
            flag.position.0 - army_center.0,
            flag.position.1 - army_center.1,
        );
        let held_bonus = if flag.holder_team == bot_team {
            1_500i64
        } else {
            0
        };
        let score = held_bonus - i64::from(d);
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, flag.position));
        }
    }
    best.map(|(_, pos)| pos)
}

fn cluster_enemies(raw: &[(usize, i16, (i32, i32), i32)]) -> Vec<EnemyCluster> {
    let mut clusters: Vec<EnemyCluster> = Vec::new();
    for &(idx, team, pos, val) in raw {
        let found = clusters.iter_mut().find(|c| {
            c.team == team
                && distance2d(c.center.0 - pos.0, c.center.1 - pos.1) <= CLUSTER_MERGE_RADIUS_WU
        });
        if let Some(c) = found {
            let old_n = c.members.len() as i64;
            let new_n = old_n + 1;
            c.center = (
                ((i64::from(c.center.0) * old_n + i64::from(pos.0)) / new_n) as i32,
                ((i64::from(c.center.1) * old_n + i64::from(pos.1)) / new_n) as i32,
            );
            c.combat_value = c.combat_value.saturating_add(val);
            c.members.push(idx);
        } else {
            clusters.push(EnemyCluster {
                team,
                center: pos,
                combat_value: val,
                members: vec![idx],
            });
        }
    }
    clusters
}

fn is_sandwiched_in_ffa(snapshot: &WorldSnapshot) -> bool {
    if snapshot.enemy_by_team.len() < 2 {
        return false;
    }
    let threat_radius = 14 * WORLD_UNITS_PER_CELL;
    let nearby: Vec<&EnemyCluster> = snapshot
        .enemy_clusters
        .iter()
        .filter(|c| {
            distance2d(
                c.center.0 - snapshot.army_center.0,
                c.center.1 - snapshot.army_center.1,
            ) <= threat_radius
        })
        .collect();
    for (i, a) in nearby.iter().enumerate() {
        let ax = i64::from(a.center.0 - snapshot.army_center.0);
        let ay = i64::from(a.center.1 - snapshot.army_center.1);
        for b in nearby.iter().skip(i + 1) {
            if a.team == b.team {
                continue;
            }
            let bx = i64::from(b.center.0 - snapshot.army_center.0);
            let by = i64::from(b.center.1 - snapshot.army_center.1);
            if ax * bx + ay * by <= 0 {
                return true;
            }
        }
    }
    false
}

fn rivals_closer_to_each_other_than_us(snapshot: &WorldSnapshot) -> bool {
    let mut best_rival_pair: Option<i32> = None;
    for (i, a) in snapshot.enemy_clusters.iter().enumerate() {
        for b in snapshot.enemy_clusters.iter().skip(i + 1) {
            if a.team == b.team {
                continue;
            }
            let d = distance2d(a.center.0 - b.center.0, a.center.1 - b.center.1);
            best_rival_pair = Some(best_rival_pair.map_or(d, |prev| prev.min(d)));
        }
    }
    let Some(rival_dist) = best_rival_pair else {
        return false;
    };
    let our_nearest = snapshot
        .enemy_clusters
        .iter()
        .map(|c| {
            distance2d(
                c.center.0 - snapshot.army_center.0,
                c.center.1 - snapshot.army_center.1,
            )
        })
        .min()
        .unwrap_or(i32::MAX);
    rival_dist <= our_nearest + 4 * WORLD_UNITS_PER_CELL
}

fn select_target_enemy_cluster_for_team(
    snapshot: &WorldSnapshot,
    params: &BotParams,
    preferred_team: Option<i16>,
) -> ((i32, i32), i32) {
    let has_preferred =
        preferred_team.is_some_and(|team| snapshot.enemy_clusters.iter().any(|c| c.team == team));
    let dist_w = i64::from(params.cluster_distance_weight.max(1));
    let mut best: Option<(i64, (i32, i32), i32)> = None;
    for c in &snapshot.enemy_clusters {
        if has_preferred && Some(c.team) != preferred_team {
            continue;
        }
        let dist = distance2d(
            c.center.0 - snapshot.army_center.0,
            c.center.1 - snapshot.army_center.1,
        );
        let other_enemy_support: i32 = snapshot
            .enemy_clusters
            .iter()
            .filter(|other| other.center != c.center)
            .filter(|other| {
                distance2d(other.center.0 - c.center.0, other.center.1 - c.center.1)
                    < 10 * WORLD_UNITS_PER_CELL
            })
            .map(|other| other.combat_value)
            .sum();
        let cost = (i64::from(dist) * dist_w) / 2
            + i64::from(c.combat_value) * 3
            + i64::from(other_enemy_support) * 2;
        let score = -cost;
        if best.is_none_or(|(b, _, _)| score > b) {
            best = Some((score, c.center, c.combat_value));
        }
    }
    best.map_or((snapshot.army_center, 0), |(_, pos, val)| (pos, val))
}

fn nearest_enemy_position(snapshot: &WorldSnapshot, from: (i32, i32)) -> Option<(i32, i32)> {
    snapshot
        .enemy_points
        .iter()
        .min_by_key(|&&(pos, _)| distance2d(pos.0 - from.0, pos.1 - from.1))
        .map(|&(pos, _)| pos)
}

fn friendly_unit_count(snapshot: &WorldSnapshot) -> usize {
    snapshot.friendly_vanguard.len()
        + snapshot.friendly_ranged.len()
        + snapshot.friendly_artillery.len()
        + snapshot.friendly_healers.len()
        + snapshot.friendly_detonators.len()
}

fn safe_ranged_standoff_wu(ranged_max_range: i32) -> i32 {
    (ranged_max_range + 3 * WORLD_UNITS_PER_CELL)
        .clamp(14 * WORLD_UNITS_PER_CELL, 22 * WORLD_UNITS_PER_CELL)
}

fn nearest_enemy_ranged_threat(
    snapshot: &WorldSnapshot,
    from: (i32, i32),
) -> Option<((i32, i32), i32, i32)> {
    let mut best: Option<((i32, i32), i32, i32)> = None;
    for &(pos, max_range) in &snapshot.enemy_ranged_units {
        let effective_range = max_range.max(10 * WORLD_UNITS_PER_CELL);
        let dist = distance2d(pos.0 - from.0, pos.1 - from.1);
        if dist <= effective_range + 2 * WORLD_UNITS_PER_CELL
            && best.is_none_or(|(_, bd, _)| dist < bd)
        {
            best = Some((pos, dist, effective_range));
        }
    }
    best
}

fn melee_under_ranged_threat(
    snapshot: &WorldSnapshot,
    pos: (i32, i32),
) -> Option<((i32, i32), i32, i32)> {
    if snapshot.our_ranged_value > 0 || snapshot.friendly_vanguard.is_empty() {
        return None;
    }
    nearest_enemy_ranged_threat(snapshot, pos)
}

fn should_send_squad_move(
    mem: &SquadOrderMemory,
    goal: (i32, i32),
    facing: u16,
    unit_count: usize,
    tick: u32,
    hysteresis_wu: i32,
) -> bool {
    let Some(last_goal) = mem.last_goal else {
        return true;
    };
    let shifted = distance2d(goal.0 - last_goal.0, goal.1 - last_goal.1);
    let elapsed = tick.saturating_sub(mem.last_tick);
    if unit_count == 1 {
        let single_hysteresis = hysteresis_wu.max(3 * WORLD_UNITS_PER_CELL);
        if shifted >= single_hysteresis.saturating_mul(2) {
            return true;
        }
        if shifted >= single_hysteresis && elapsed >= 45 {
            return true;
        }
        let facing_diff = mandrake_sim::engine_rng::angular_difference(facing, mem.last_facing);
        return facing_diff >= 0x2000 && elapsed >= 60;
    }
    if shifted >= hysteresis_wu {
        return true;
    }
    let facing_diff = mandrake_sim::engine_rng::angular_difference(facing, mem.last_facing);
    if facing_diff >= 0x2000 && elapsed >= 40 {
        return true;
    }
    unit_count > mem.unit_count && elapsed >= 40
}

fn record_squad_move(
    mem: &mut SquadOrderMemory,
    goal: (i32, i32),
    facing: u16,
    unit_count: usize,
    tick: u32,
) {
    mem.last_goal = Some(goal);
    mem.last_facing = facing;
    mem.last_tick = tick;
    mem.unit_count = unit_count;
}

fn is_melee_locked_in_close_combat<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    idx: usize,
    plan: &StrategicPlan,
    snapshot: &WorldSnapshot,
    move_goal: (i32, i32),
) -> bool {
    let Some(u) = world.unit(idx) else {
        return false;
    };
    if u.in_melee_swing {
        return true;
    }
    if let StrategicPosture::CommitHill {
        hill_pos,
        capture_radius,
        ..
    } = plan.posture
        && distance2d(u.position.0 - hill_pos.0, u.position.1 - hill_pos.1)
            > capture_radius + WORLD_UNITS_PER_CELL
    {
        return false;
    }
    if u.has_target_order
        && let Some(t) = u.target_slot
        && let Some(tm) = world.unit(t)
        && distance2d(tm.position.0 - u.position.0, tm.position.1 - u.position.1)
            <= 2 * WORLD_UNITS_PER_CELL
    {
        return true;
    }
    let profile = roles.unit_profile(world, idx);
    let threat_range = if profile.base_speed <= 35 {
        5 * WORLD_UNITS_PER_CELL
    } else {
        4 * WORLD_UNITS_PER_CELL
    };
    let goal_dist = distance2d(move_goal.0 - u.position.0, move_goal.1 - u.position.1);
    if goal_dist > WORLD_UNITS_PER_CELL / 2 {
        let gx = i64::from(move_goal.0 - u.position.0);
        let gy = i64::from(move_goal.1 - u.position.1);
        for &(epos, _) in &snapshot.enemy_points {
            if distance2d(epos.0 - u.position.0, epos.1 - u.position.1) <= threat_range {
                let ex = i64::from(epos.0 - u.position.0);
                let ey = i64::from(epos.1 - u.position.1);
                if ex * gx + ey * gy <= 0 {
                    return true;
                }
            }
        }
    }
    false
}

fn partition_stretched_vanguard<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    free_indices: &[usize],
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    influence: &InfluenceGrid,
    threat_pos: (i32, i32),
) -> Option<(Vec<usize>, (i32, i32))> {
    const PACE_LEAD_TRIGGER_WU: i32 = 2 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2;
    const PACE_LEAD_PULL_WU: i32 = 2 * WORLD_UNITS_PER_CELL;
    const PACE_MIN_ENEMY_DIST_WU: i32 = 2 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2;
    const PACE_RALLY_AHEAD_WU: i32 = WORLD_UNITS_PER_CELL / 2;
    const RANGED_GAP_TRIGGER_WU: i32 = 10 * WORLD_UNITS_PER_CELL;
    const RANGED_GAP_MIN_ENEMY_DIST_WU: i32 = 3 * WORLD_UNITS_PER_CELL;
    const RANGED_STAGING_AHEAD_WU: i32 = 6 * WORLD_UNITS_PER_CELL;

    let mut units: Vec<(usize, (i32, i32), i32)> = Vec::with_capacity(free_indices.len());
    for &idx in free_indices {
        if let Some(u) = world.unit(idx) {
            let speed = roles.unit_profile(world, idx).base_speed;
            units.push((idx, u.position, speed));
        }
    }
    if units.len() < 2 {
        return None;
    }

    let min_speed = units.iter().map(|&(_, _, s)| s).min().unwrap_or(0);
    let max_speed = units.iter().map(|&(_, _, s)| s).max().unwrap_or(0);
    let bulk_center = if max_speed - min_speed >= 4 {
        let slow_thresh = min_speed + (max_speed - min_speed) / 3;
        let mut sx = 0i64;
        let mut sy = 0i64;
        let mut count = 0i64;
        for &(_, pos, speed) in &units {
            if speed <= slow_thresh {
                sx += i64::from(pos.0);
                sy += i64::from(pos.1);
                count += 1;
            }
        }
        if count > 0 {
            ((sx / count) as i32, (sy / count) as i32)
        } else {
            snapshot.army_center
        }
    } else {
        snapshot.army_center
    };

    let adx = threat_pos.0 - bulk_center.0;
    let ady = threat_pos.1 - bulk_center.1;
    let alen = distance2d(adx, ady);
    if alen < 2 * WORLD_UNITS_PER_CELL {
        return None;
    }

    let ranged_axis = if !snapshot.friendly_ranged.is_empty() {
        let mut rx = 0i64;
        let mut ry = 0i64;
        let mut rcount = 0i64;
        for &idx in &snapshot.friendly_ranged {
            if let Some(u) = world.unit(idx)
                && u.alive
            {
                rx += i64::from(u.position.0);
                ry += i64::from(u.position.1);
                rcount += 1;
            }
        }
        if rcount > 0 {
            let rc = ((rx / rcount) as i32, (ry / rcount) as i32);
            let rdx = threat_pos.0 - rc.0;
            let rdy = threat_pos.1 - rc.1;
            let rlen = distance2d(rdx, rdy);
            if rlen > alen && rlen >= 2 * WORLD_UNITS_PER_CELL {
                Some((rc, rdx, rdy, rlen))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut speed_triggered = false;
    let mut ranged_triggered = false;
    let mut paced = Vec::new();
    for &(idx, pos, _) in &units {
        let ux = pos.0 - bulk_center.0;
        let uy = pos.1 - bulk_center.1;
        let proj = ((i64::from(ux) * i64::from(adx) + i64::from(uy) * i64::from(ady))
            / i64::from(alen)) as i32;
        let enemy_dist = nearest_enemy_position(snapshot, pos)
            .map_or(i32::MAX, |ep| distance2d(ep.0 - pos.0, ep.1 - pos.1));

        let mut pull = false;
        if enemy_dist > PACE_MIN_ENEMY_DIST_WU {
            if proj > PACE_LEAD_TRIGGER_WU {
                speed_triggered = true;
            }
            if proj > PACE_LEAD_PULL_WU {
                pull = true;
            }
        }
        if let Some((rc, rdx, rdy, rlen)) = ranged_axis
            && enemy_dist > RANGED_GAP_MIN_ENEMY_DIST_WU
        {
            let rux = pos.0 - rc.0;
            let ruy = pos.1 - rc.1;
            let rproj = ((i64::from(rux) * i64::from(rdx) + i64::from(ruy) * i64::from(rdy))
                / i64::from(rlen)) as i32;
            if rproj > RANGED_GAP_TRIGGER_WU {
                ranged_triggered = true;
                pull = true;
            }
        }
        if pull {
            paced.push(idx);
        }
    }

    if (!speed_triggered && !ranged_triggered) || paced.is_empty() {
        return None;
    }

    let bulk_rally = (
        bulk_center.0
            + ((i64::from(adx) * i64::from(PACE_RALLY_AHEAD_WU)) / i64::from(alen)) as i32,
        bulk_center.1
            + ((i64::from(ady) * i64::from(PACE_RALLY_AHEAD_WU)) / i64::from(alen)) as i32,
    );
    let (anchor_center, raw_rally, rally_offset) = if ranged_triggered
        && let Some((rc, rdx, rdy, rlen)) = ranged_axis
    {
        let ranged_rally = (
            rc.0 + ((i64::from(rdx) * i64::from(RANGED_STAGING_AHEAD_WU)) / i64::from(rlen)) as i32,
            rc.1 + ((i64::from(rdy) * i64::from(RANGED_STAGING_AHEAD_WU)) / i64::from(rlen)) as i32,
        );
        let bulk_to_threat = distance2d(threat_pos.0 - bulk_rally.0, threat_pos.1 - bulk_rally.1);
        let ranged_to_threat =
            distance2d(threat_pos.0 - ranged_rally.0, threat_pos.1 - ranged_rally.1);
        if ranged_to_threat > bulk_to_threat {
            (rc, ranged_rally, RANGED_STAGING_AHEAD_WU)
        } else {
            (bulk_center, bulk_rally, PACE_RALLY_AHEAD_WU)
        }
    } else {
        (bulk_center, bulk_rally, PACE_RALLY_AHEAD_WU)
    };
    let rally_goal = if terrain
        .tile_at_world(raw_rally.0, raw_rally.1)
        .is_walkable()
    {
        raw_rally
    } else {
        terrain.choose_vanguard_anchor(anchor_center, raw_rally, rally_offset, influence)
    };

    Some((paced, rally_goal))
}

fn is_overextended_vanguard_unit<W: BotWorldView + ?Sized>(
    world: &W,
    idx: usize,
    snapshot: &WorldSnapshot,
) -> bool {
    const OVEREXTEND_FROM_ARMY_WU: i32 = 9 * WORLD_UNITS_PER_CELL;
    const LOCAL_SUPPORT_RADIUS_WU: i32 = 8 * WORLD_UNITS_PER_CELL;
    const ENEMY_APPROACH_RADIUS_WU: i32 = 14 * WORLD_UNITS_PER_CELL;

    let Some(u) = world.unit(idx) else {
        return false;
    };
    let dist_from_army = distance2d(
        u.position.0 - snapshot.army_center.0,
        u.position.1 - snapshot.army_center.1,
    );
    if dist_from_army <= OVEREXTEND_FROM_ARMY_WU {
        return false;
    }

    let local_friendly_val: i32 = snapshot
        .friendly_points
        .iter()
        .filter(|&&(fpos, _)| {
            distance2d(fpos.0 - u.position.0, fpos.1 - u.position.1) <= LOCAL_SUPPORT_RADIUS_WU
        })
        .map(|&(_, val)| val)
        .fold(0i32, i32::saturating_add);
    if snapshot.our_value <= local_friendly_val.saturating_mul(2) {
        return false;
    }

    snapshot.enemy_clusters.iter().any(|cluster| {
        let unit_to_enemy = distance2d(
            cluster.center.0 - u.position.0,
            cluster.center.1 - u.position.1,
        );
        let army_to_enemy = distance2d(
            cluster.center.0 - snapshot.army_center.0,
            cluster.center.1 - snapshot.army_center.1,
        );
        unit_to_enemy <= ENEMY_APPROACH_RADIUS_WU
            && unit_to_enemy + 4 * WORLD_UNITS_PER_CELL < army_to_enemy
            && cluster.combat_value > local_friendly_val.saturating_mul(2)
    })
}

fn enemy_strength_near(snapshot: &WorldSnapshot, pos: (i32, i32), radius_wu: i32) -> (i32, usize) {
    let mut val = 0i32;
    let mut count = 0usize;
    for &(epos, eval) in &snapshot.enemy_points {
        if distance2d(epos.0 - pos.0, epos.1 - pos.1) <= radius_wu {
            val = val.saturating_add(eval);
            count += 1;
        }
    }
    (val, count)
}

fn unit_ids_combat_value<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    indices: &[usize],
    ids: &[u16],
) -> i32 {
    let mut total = 0i32;
    for &idx in indices {
        if let Some(u) = world.unit(idx)
            && ids.contains(&u.id)
        {
            let profile = roles.unit_profile(world, idx);
            total = total.saturating_add(u.combat_value(&profile));
        }
    }
    total
}

fn offset_relative_to_axis(
    anchor: (i32, i32),
    threat: (i32, i32),
    back_wu: i32,
    lateral_wu: i32,
) -> (i32, i32) {
    let bx = anchor.0 - threat.0;
    let by = anchor.1 - threat.1;
    let len = distance2d(bx, by).max(1);
    let back_x = ((i64::from(bx) * i64::from(back_wu)) / i64::from(len)) as i32;
    let back_y = ((i64::from(by) * i64::from(back_wu)) / i64::from(len)) as i32;
    let lat_x = ((-i64::from(by) * i64::from(lateral_wu)) / i64::from(len)) as i32;
    let lat_y = ((i64::from(bx) * i64::from(lateral_wu)) / i64::from(len)) as i32;
    (anchor.0 + back_x + lat_x, anchor.1 + back_y + lat_y)
}

#[allow(clippy::too_many_arguments)]
fn separate_squad_goal(
    goal: (i32, i32),
    anchor: (i32, i32),
    threat: (i32, i32),
    avoid: &[(i32, i32)],
    min_sep_wu: i32,
    preferred_lateral_sign: i32,
    forbid_deep_media: bool,
    terrain: &TerrainGrid,
) -> (i32, i32) {
    let is_clear = |pt: (i32, i32)| -> bool {
        avoid
            .iter()
            .all(|&a| distance2d(pt.0 - a.0, pt.1 - a.1) >= min_sep_wu)
    };
    let tile_ok = |pt: (i32, i32)| -> bool {
        let tile = terrain.tile_at_world(pt.0, pt.1);
        tile.is_walkable() && (!forbid_deep_media || tile.media != MediaDepth::Deep)
    };
    if is_clear(goal) && tile_ok(goal) {
        return goal;
    }

    let sign = if preferred_lateral_sign < 0 { -1 } else { 1 };
    let step = min_sep_wu.max(2 * WORLD_UNITS_PER_CELL);
    let wide = step + 2 * WORLD_UNITS_PER_CELL;
    let offsets = [
        (0, sign * step),
        (step, sign * step),
        (0, -sign * step),
        (step, -sign * step),
        (step, 0),
        (0, sign * wide),
        (wide, sign * step),
        (0, -sign * wide),
        (wide, 0),
    ];

    let mut best: Option<(i64, (i32, i32))> = None;
    for &(back, lat) in &offsets {
        let cand = offset_relative_to_axis(goal, threat, back, lat);
        let tile = terrain.tile_at_world(cand.0, cand.1);
        if !tile.is_walkable() || (forbid_deep_media && tile.media == MediaDepth::Deep) {
            continue;
        }
        let min_d = avoid
            .iter()
            .map(|&a| distance2d(cand.0 - a.0, cand.1 - a.1))
            .min()
            .unwrap_or(min_sep_wu);
        let clear_bonus = if min_d >= min_sep_wu {
            10_000i64
        } else {
            i64::from(min_d) * 2
        };
        let media_bonus = match tile.media {
            MediaDepth::Dry => 800i64,
            MediaDepth::Shallow => -300,
            MediaDepth::Deep => -8_000,
        };
        let dist_anchor = distance2d(cand.0 - anchor.0, cand.1 - anchor.1);
        let score =
            clear_bonus + media_bonus + i64::from(tile.mean_z) * 2 - i64::from(dist_anchor) / 4;
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, cand));
        }
    }

    best.map_or(goal, |(_, pos)| pos)
}

#[allow(clippy::too_many_arguments)]
fn choose_detonator_goal<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    terrain: &TerrainGrid,
    front_anchor: (i32, i32),
    threat_pos: (i32, i32),
    friendly_anchors: &[(i32, i32)],
    hold_detonators: bool,
) -> (i32, i32) {
    let max_blast = snapshot
        .friendly_detonators
        .iter()
        .map(|&idx| roles.unit_profile(world, idx).blast_radius)
        .max()
        .unwrap_or(3 * WORLD_UNITS_PER_CELL)
        .max(3 * WORLD_UNITS_PER_CELL);
    let safe_sep = (max_blast + 3 * WORLD_UNITS_PER_CELL).max(9 * WORLD_UNITS_PER_CELL);

    let mut repel_points: Vec<(i32, i32)> = friendly_anchors.to_vec();
    let mut friendly_unit_positions: Vec<(i32, i32)> = Vec::new();
    for squad in [
        &snapshot.friendly_vanguard,
        &snapshot.friendly_ranged,
        &snapshot.friendly_artillery,
        &snapshot.friendly_healers,
        &snapshot.friendly_vips,
    ] {
        if !squad.is_empty() {
            repel_points.push(crate::bot::world::unit_centerpoint(world, squad));
            for &idx in squad {
                if let Some(u) = world.unit(idx) {
                    friendly_unit_positions.push(u.position);
                }
            }
        }
    }
    if !friendly_unit_positions.is_empty() {
        repel_points.push(snapshot.army_center);
    }

    let det_center = crate::bot::world::unit_centerpoint(world, &snapshot.friendly_detonators);
    let target_cluster = best_detonator_target_point(snapshot, front_anchor);
    let dist_to_target = distance2d(
        det_center.0 - target_cluster.0,
        det_center.1 - target_cluster.1,
    );
    let min_clearance = |pt: (i32, i32)| -> i32 {
        repel_points
            .iter()
            .chain(friendly_unit_positions.iter())
            .map(|&fp| distance2d(pt.0 - fp.0, pt.1 - fp.1))
            .min()
            .unwrap_or(i32::MAX)
    };

    if !hold_detonators
        && dist_to_target <= 6 * WORLD_UNITS_PER_CELL
        && min_clearance(target_cluster) >= safe_sep
    {
        return target_cluster;
    }

    let (map_w, map_h) = world.map_cells();
    let min_bound = WORLD_UNITS_PER_CELL;
    let max_x = ((map_w - 1).max(1) * WORLD_UNITS_PER_CELL).max(min_bound);
    let max_y = ((map_h - 1).max(1) * WORLD_UNITS_PER_CELL).max(min_bound);
    let clamp_to_map = |pt: (i32, i32)| -> (i32, i32) {
        (pt.0.clamp(min_bound, max_x), pt.1.clamp(min_bound, max_y))
    };

    let flank_lat = safe_sep + 2 * WORLD_UNITS_PER_CELL;
    let wide_lat = flank_lat + 2 * WORLD_UNITS_PER_CELL;
    let forward_off = if hold_detonators {
        0
    } else {
        2 * WORLD_UNITS_PER_CELL
    };
    let base_point = if hold_detonators {
        front_anchor
    } else {
        (
            (front_anchor.0 + target_cluster.0) / 2,
            (front_anchor.1 + target_cluster.1) / 2,
        )
    };
    let axis_threat = if distance2d(base_point.0 - threat_pos.0, base_point.1 - threat_pos.1)
        >= WORLD_UNITS_PER_CELL
    {
        threat_pos
    } else {
        (base_point.0 + WORLD_UNITS_PER_CELL, base_point.1)
    };

    let point_to_seg_dist = |p: (i32, i32), a: (i32, i32), b: (i32, i32)| -> i32 {
        let abx = i64::from(b.0 - a.0);
        let aby = i64::from(b.1 - a.1);
        let len_sq = abx * abx + aby * aby;
        if len_sq <= 0 {
            return distance2d(p.0 - a.0, p.1 - a.1);
        }
        let apx = i64::from(p.0 - a.0);
        let apy = i64::from(p.1 - a.1);
        let dot = (apx * abx + apy * aby).clamp(0, len_sq);
        let proj_x = a.0 + ((abx * dot) / len_sq) as i32;
        let proj_y = a.1 + ((aby * dot) / len_sq) as i32;
        distance2d(p.0 - proj_x, p.1 - proj_y)
    };

    let score_flank = |pt: (i32, i32)| -> i64 {
        let tile = terrain.tile_at_world(pt.0, pt.1);
        let walk = if tile.is_walkable() { 0i64 } else { -20_000 };
        let media = match tile.media {
            MediaDepth::Dry => 800i64,
            MediaDepth::Shallow => -400,
            MediaDepth::Deep => -12_000,
        };
        let clr = min_clearance(pt);
        let clearance = if clr >= safe_sep {
            6_000i64 + i64::from(clr.min(safe_sep + 4 * WORLD_UNITS_PER_CELL)) * 2
        } else {
            i64::from(clr) * 3 - 6_000
        };
        let crosses_friendly = repel_points.iter().any(|&fp| {
            let start_d = distance2d(det_center.0 - fp.0, det_center.1 - fp.1);
            start_d >= safe_sep && point_to_seg_dist(fp, det_center, pt) < safe_sep
        });
        let crossing_penalty = if crosses_friendly { 12_000i64 } else { 0 };
        let dist_det = i64::from(distance2d(pt.0 - det_center.0, pt.1 - det_center.1));
        walk + media + clearance - crossing_penalty - dist_det / 2
    };

    let candidates = [
        (0, flank_lat, 1),
        (0, -flank_lat, -1),
        (-forward_off, flank_lat, 1),
        (-forward_off, -flank_lat, -1),
        (0, wide_lat, 1),
        (0, -wide_lat, -1),
    ];
    let mut best_cand: Option<(i64, (i32, i32), i32)> = None;
    for &(back, lat, sign) in &candidates {
        let pt = clamp_to_map(offset_relative_to_axis(base_point, axis_threat, back, lat));
        let score = score_flank(pt);
        if best_cand.is_none_or(|(b, _, _)| score > b) {
            best_cand = Some((score, pt, sign));
        }
    }
    let (mut goal, preferred_sign) = best_cand.map_or_else(
        || {
            (
                clamp_to_map(offset_relative_to_axis(
                    base_point,
                    axis_threat,
                    0,
                    flank_lat,
                )),
                1,
            )
        },
        |(_, pt, sign)| (pt, sign),
    );

    for _ in 0..3 {
        let mut push_x = 0i64;
        let mut push_y = 0i64;
        let mut pushed = false;
        for &fp in &repel_points {
            let dx = goal.0 - fp.0;
            let dy = goal.1 - fp.1;
            let d = distance2d(dx, dy);
            if d < safe_sep {
                let deficit = safe_sep - d + WORLD_UNITS_PER_CELL / 2;
                if d > 0 {
                    push_x += (i64::from(dx) * i64::from(deficit)) / i64::from(d);
                    push_y += (i64::from(dy) * i64::from(deficit)) / i64::from(d);
                } else {
                    let fallback =
                        offset_relative_to_axis(fp, axis_threat, 0, preferred_sign * safe_sep);
                    push_x += i64::from(fallback.0 - fp.0);
                    push_y += i64::from(fallback.1 - fp.1);
                }
                pushed = true;
            }
        }
        if !pushed {
            break;
        }
        goal = clamp_to_map((
            goal.0.saturating_add(push_x as i32),
            goal.1.saturating_add(push_y as i32),
        ));
    }

    if !terrain.tile_at_world(goal.0, goal.1).is_walkable()
        || terrain.tile_at_world(goal.0, goal.1).media == MediaDepth::Deep
        || min_clearance(goal) < safe_sep
    {
        goal = clamp_to_map(separate_squad_goal(
            goal,
            base_point,
            axis_threat,
            &repel_points,
            safe_sep,
            preferred_sign,
            true,
            terrain,
        ));
    }

    goal
}

fn best_detonator_target_point(
    snapshot: &WorldSnapshot,
    friendly_anchor: (i32, i32),
) -> (i32, i32) {
    let mut best: Option<(i64, (i32, i32))> = None;
    for c in &snapshot.enemy_clusters {
        let friendly_splash: i32 = snapshot
            .friendly_points
            .iter()
            .filter(|&&(fp, _)| {
                distance2d(fp.0 - c.center.0, fp.1 - c.center.1) < 4 * WORLD_UNITS_PER_CELL
            })
            .map(|&(_, fv)| fv)
            .sum();
        let d = distance2d(
            c.center.0 - friendly_anchor.0,
            c.center.1 - friendly_anchor.1,
        );
        let score =
            i64::from(c.combat_value) * 3 - i64::from(friendly_splash) * 4 - i64::from(d) / 2;
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, c.center));
        }
    }
    best.map_or(friendly_anchor, |(_, pos)| pos)
}

fn roam_waypoint<W: BotWorldView + ?Sized>(
    world: &W,
    origin: (i32, i32),
    rng: &mut BotRng,
) -> (i32, i32) {
    let center = world.map_center();
    let jitter_x = rng.next_range(-4 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL);
    let jitter_y = rng.next_range(-4 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL);
    if distance2d(center.0 - origin.0, center.1 - origin.1) < 5 * WORLD_UNITS_PER_CELL {
        (center.0 + jitter_x, center.1 + jitter_y)
    } else {
        center
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::roles::{UnitProfile, default_melee_profile};
    use crate::bot::world::{
        BotPlayerInfo, CellTerrainSample, ObjectiveFlagView, ProjectileFlightView, UnitView,
    };

    struct LmothTestWorld {
        game_timer: i32,
        units: Vec<UnitView>,
        flags: Vec<ObjectiveFlagView>,
    }

    impl LmothTestWorld {
        fn new(game_timer: i32, hill_pos: (i32, i32), holder_team: i16) -> Self {
            Self {
                game_timer,
                units: Vec::new(),
                flags: vec![ObjectiveFlagView {
                    position: hill_pos,
                    holder_team,
                    original_team: -1,
                    is_movable_ball: false,
                    object_index: -1,
                    object_identifier: 0,
                    touched_mask: 0,
                }],
            }
        }

        fn add_unit(&mut self, team: i16, cell_pos: (i32, i32), health: i32) {
            let slot = self.units.len();
            let pos = (
                cell_pos.0 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2,
                cell_pos.1 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2,
            );
            self.units.push(UnitView {
                slot,
                id: (slot + 1) as u16,
                definition: 0,
                player_index: team,
                team,
                position: pos,
                z: 0,
                velocity: (0, 0),
                facing: 0,
                health,
                max_health: 400,
                alive: true,
                controllable: team == 0,
                invisible: false,
                perceivable_by_enemy: true,
                submerged: false,
                in_melee_swing: false,
                has_target_order: false,
                target_slot: None,
                has_attack_location_order: false,
                attack_location: (0, 0),
                skip_ranged_squad_move: false,
                auto_engage_range: 0,
                is_vip: false,
                is_prey: false,
            });
        }
    }

    impl BotWorldView for LmothTestWorld {
        fn current_tick(&self) -> u32 {
            100
        }

        fn is_game_over(&self) -> bool {
            false
        }

        fn is_pre_game(&self) -> bool {
            false
        }

        fn game_type(&self) -> i16 {
            GAME_TYPE_LAST_MAN_ON_THE_HILL
        }

        fn game_state(&self) -> i16 {
            2
        }

        fn game_timer(&self) -> i32 {
            self.game_timer
        }

        fn game_time(&self) -> i32 {
            self.game_timer
        }

        fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
            let team = i16::from(net_id.checked_sub(1)?);
            Some(BotPlayerInfo {
                player_index: team,
                team,
            })
        }

        fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
            team_a == team_b
        }

        fn map_cells(&self) -> (i32, i32) {
            (48, 48)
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
            1
        }

        fn classify_definition(&self, _def_idx: usize) -> UnitProfile {
            UnitProfile {
                role: UnitRole::MeleeVanguard,
                ..default_melee_profile()
            }
        }

        fn unit_count(&self) -> usize {
            self.units.len()
        }

        fn unit(&self, slot: usize) -> Option<UnitView> {
            self.units.get(slot).copied()
        }

        fn flight_count(&self) -> usize {
            0
        }

        fn flight(&self, _index: usize) -> Option<ProjectileFlightView> {
            None
        }

        fn objective_flag_count(&self) -> usize {
            self.flags.len()
        }

        fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
            self.flags.get(index).copied()
        }
    }

    fn eval_lmoth(world: &LmothTestWorld, params: &BotParams) -> StrategicPosture {
        let mut roles = RoleCache::default();
        let terrain = TerrainGrid::from_world_view(world);
        let snapshot = build_world_snapshot_view(world, &mut roles, 0, 0);
        let influence = terrain.build_influence(&snapshot.friendly_points, &snapshot.enemy_points);
        let mut rng = BotRng::new(42, 1);
        let plan = evaluate_strategic_plan_view(
            world,
            100,
            0,
            params,
            &snapshot,
            &terrain,
            &influence,
            &mut roles,
            &TacticalPolicyNet::TRAINED_V3,
            &mut rng,
        );
        plan.posture
    }

    fn hill_center() -> (i32, i32) {
        (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL)
    }

    #[test]
    fn lmoth_multi_team_two_rivals_on_hill_stages_outside() {
        let mut world = LmothTestWorld::new(LMOTH_ENDGAME_TICKS + 4_000, hill_center(), -1);
        world.add_unit(0, (8, 24), 400);
        world.add_unit(0, (9, 24), 400);
        world.add_unit(1, (24, 24), 400);
        world.add_unit(1, (24, 25), 400);
        world.add_unit(2, (25, 24), 400);
        world.add_unit(2, (25, 25), 400);

        let posture = eval_lmoth(&world, &BotParams::NORMAL);
        assert!(
            matches!(
                posture,
                StrategicPosture::StageOutsideHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "expected StageOutsideHill when 2+ rivals brawl on hill, got {posture:?}"
        );
    }

    #[test]
    fn lmoth_multi_team_holding_hill_defends_with_control_hill() {
        let mut world = LmothTestWorld::new(LMOTH_ENDGAME_TICKS + 4_000, hill_center(), 0);
        world.add_unit(0, (24, 24), 400);
        world.add_unit(1, (23, 24), 400);
        world.add_unit(2, (25, 24), 400);

        let posture = eval_lmoth(&world, &BotParams::NORMAL);
        assert!(
            matches!(
                posture,
                StrategicPosture::ControlHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "expected ControlHill when we already hold the hill, got {posture:?}"
        );
    }

    #[test]
    fn lmoth_multi_team_zero_rivals_on_hill_never_stalls_outside() {
        let mut world = LmothTestWorld::new(LMOTH_ENDGAME_TICKS + 1_000, hill_center(), -1);
        world.add_unit(0, (8, 24), 400);
        world.add_unit(0, (9, 24), 400);
        world.add_unit(1, (40, 8), 400);
        world.add_unit(1, (41, 8), 400);
        world.add_unit(2, (40, 40), 400);
        world.add_unit(2, (41, 40), 400);

        for use_policy in [true, false] {
            let mut params = BotParams::NORMAL;
            params.use_learned_policy = use_policy;
            let posture = eval_lmoth(&world, &params);
            assert!(
                matches!(
                    posture,
                    StrategicPosture::ControlHill { .. }
                        | StrategicPosture::Advance { .. }
                        | StrategicPosture::FlankAttack { .. }
                        | StrategicPosture::PokeAndScreen { .. }
                ),
                "expected active posture with 0 rivals on hill (use_policy={use_policy}), got {posture:?}"
            );
        }
    }

    #[test]
    fn lmoth_one_v_one_before_endgame_never_stages_outside() {
        let mut off_hill = LmothTestWorld::new(LMOTH_ENDGAME_TICKS + 4_000, hill_center(), -1);
        off_hill.add_unit(0, (8, 24), 400);
        off_hill.add_unit(1, (40, 24), 400);
        off_hill.add_unit(1, (41, 24), 400);
        let posture_off = eval_lmoth(&off_hill, &BotParams::NORMAL);
        assert!(
            matches!(
                posture_off,
                StrategicPosture::ControlHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "expected ControlHill in 1v1 when enemy is off-hill, got {posture_off:?}"
        );

        let mut stronger_on_hill =
            LmothTestWorld::new(LMOTH_ENDGAME_TICKS + 4_000, hill_center(), 1);
        stronger_on_hill.add_unit(0, (8, 24), 400);
        stronger_on_hill.add_unit(1, (24, 24), 400);
        stronger_on_hill.add_unit(1, (25, 24), 400);
        stronger_on_hill.add_unit(1, (24, 25), 400);
        for use_policy in [true, false] {
            let mut params = BotParams::NORMAL;
            params.use_learned_policy = use_policy;
            let posture_strong = eval_lmoth(&stronger_on_hill, &params);
            assert!(
                !matches!(posture_strong, StrategicPosture::StageOutsideHill { .. }),
                "1v1 LMOTH must not stall in StageOutsideHill (use_policy={use_policy}), got {posture_strong:?}"
            );
        }
    }

    #[test]
    fn lmoth_endgame_commits_hill() {
        let mut world = LmothTestWorld::new(LMOTH_ENDGAME_TICKS - 100, hill_center(), -1);
        world.add_unit(0, (8, 24), 400);
        world.add_unit(1, (24, 24), 400);
        world.add_unit(2, (25, 24), 400);

        let posture = eval_lmoth(&world, &BotParams::NORMAL);
        assert!(
            matches!(
                posture,
                StrategicPosture::CommitHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "expected CommitHill in LMOTH endgame, got {posture:?}"
        );
    }

    #[test]
    fn lmoth_multi_team_empty_hill_early_game_does_not_deadlock() {
        let mut equal_world =
            LmothTestWorld::new(LMOTH_ENDGAME_TICKS * 2 + 6_000, hill_center(), -1);
        equal_world.add_unit(0, (8, 24), 400);
        equal_world.add_unit(0, (9, 24), 400);
        equal_world.add_unit(1, (40, 8), 400);
        equal_world.add_unit(1, (41, 8), 400);
        equal_world.add_unit(2, (40, 40), 400);
        equal_world.add_unit(2, (41, 40), 400);
        equal_world.add_unit(3, (24, 42), 400);
        equal_world.add_unit(3, (25, 42), 400);

        let eval_with_plan = |world: &LmothTestWorld, doctrine: GameDoctrine, phase: GamePhase| {
            let mut roles = RoleCache::default();
            let terrain = TerrainGrid::from_world_view(world);
            let snapshot = build_world_snapshot_view(world, &mut roles, 0, 0);
            let influence =
                terrain.build_influence(&snapshot.friendly_points, &snapshot.enemy_points);
            let mut rng = BotRng::new(11, 1);
            let mut game_plan = GamePlan::new(doctrine, 0, 480);
            game_plan.active_play_start_tick = Some(0);
            game_plan.phase = phase;
            evaluate_strategic_plan_view_with_plan(
                world,
                LMOTH_OPENING_STAGE_TICKS,
                0,
                &BotParams::HARD,
                &snapshot,
                &terrain,
                &influence,
                &mut roles,
                &TacticalPolicyNet::TRAINED_V3,
                Some(&game_plan),
                &mut rng,
            )
            .posture
        };

        for doctrine in [
            GameDoctrine::HighGroundAnchor,
            GameDoctrine::WideFlankPincer,
            GameDoctrine::TempoPush,
            GameDoctrine::PatientThirdParty,
        ] {
            let posture = eval_with_plan(&equal_world, doctrine, GamePhase::SkirmishAndTrade);
            assert!(
                matches!(
                    posture,
                    StrategicPosture::ControlHill {
                        capture_radius: LMOTH_CAPTURE_RADIUS,
                        ..
                    }
                ),
                "equal-value {doctrine:?} should contest empty hill early, got {posture:?}"
            );
        }

        let mut outnumbered_world =
            LmothTestWorld::new(LMOTH_ENDGAME_TICKS * 2 + 6_000, hill_center(), -1);
        outnumbered_world.add_unit(0, (8, 24), 400);
        outnumbered_world.add_unit(1, (40, 8), 400);
        outnumbered_world.add_unit(1, (41, 8), 400);
        outnumbered_world.add_unit(1, (42, 8), 400);
        outnumbered_world.add_unit(2, (40, 40), 400);
        outnumbered_world.add_unit(2, (41, 40), 400);
        outnumbered_world.add_unit(3, (24, 42), 400);
        outnumbered_world.add_unit(3, (25, 42), 400);

        let decisive_posture = eval_with_plan(
            &outnumbered_world,
            GameDoctrine::WideFlankPincer,
            GamePhase::DecisiveCommit { target_team: None },
        );
        assert!(
            matches!(
                decisive_posture,
                StrategicPosture::ControlHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "DecisiveCommit should contest empty hill even when outnumbered, got {decisive_posture:?}"
        );

        let patient_posture = eval_with_plan(
            &outnumbered_world,
            GameDoctrine::PatientThirdParty,
            GamePhase::SkirmishAndTrade,
        );
        assert!(
            matches!(
                patient_posture,
                StrategicPosture::StageOutsideHill {
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                }
            ),
            "outnumbered PatientThirdParty should still stage carefully, got {patient_posture:?}"
        );
    }
}
