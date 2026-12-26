use std::collections::{BTreeMap, BTreeSet};

use mandrake_rec::{CommandPacket, WORLD_UNITS_PER_CELL};
use mandrake_sim::Simulation;
use mandrake_sim::engine_move::{arctangent, distance2d};
use mandrake_sim::engine_rng::{EngineMonster, EngineWorld};
use mandrake_sim::formations::FormationDefinition;
use mandrake_sim::projectiles::FlightProjectile;

use crate::bot::commands::{
    FORMATION_LOOSE_LINE, GENERAL_SCATTER, GENERAL_SPECIAL, GENERAL_STOP, TARGET_FLAG_SPECIAL,
};
use crate::bot::myth2::{self, Myth2EngineWorldView, Myth2WorldView, estimate_monster_velocity};
use crate::bot::params::BotParams;
use crate::bot::policy::{TacticalPolicyNet, extract_target_features_view};
use crate::bot::rng::BotRng;
use crate::bot::roles::{
    DEFAULT_PROJECTILE_SPEED_WU, NORMAL_DAMAGE_MODIFIER, RoleCache, UnitProfile, UnitRole,
    effective_damage_modifier,
};
use crate::bot::strategy::{
    GAME_TYPE_ASSASSIN, GAME_TYPE_BALLS_ON_PARADE, GAME_TYPE_CAPTURES, GAME_TYPE_HUNTING,
    GAME_TYPE_STEAL_THE_BACON, KOTH_CAPTURE_RADIUS, StrategicPlan, StrategicPosture, WorldSnapshot,
};
use crate::bot::terrain::{MediaDepth, TerrainGrid};
use crate::bot::world::{
    BotCommandEncoder, BotWorldView, HealerAction, PickableItemView, ProjectileFlightView,
    UnitSpecialAction, unit_centerpoint,
};

const DEFAULT_FF_MARGIN_WU: i32 = WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL / 2);
const DETONATOR_EVADE_RADIUS_WU: i32 = 5 * WORLD_UNITS_PER_CELL;
const DETONATOR_SAFETY_MIN_CLEARANCE_WU: i32 = 8 * WORLD_UNITS_PER_CELL;
const DETONATOR_SAFETY_THREAT_RANGE_WU: i32 = 18 * WORLD_UNITS_PER_CELL;
const DETONATOR_SAFETY_FRIENDLY_VALUE_MIN: i32 = 300;
const DETONATOR_SAFETY_COOLDOWN_TICKS: u32 = 36;
const DETONATOR_SAFETY_MOVE_PROTECT_TICKS: u32 = 30;
const URGENT_EXPLOSIVE_THREAT_RANGE_WU: i32 = 12 * WORLD_UNITS_PER_CELL;
const URGENT_EXPLOSIVE_THREAT_BONUS: i32 = 350;
const EVASION_COOLDOWN_TICKS: u32 = 24;
const SCATTER_EVASION_COOLDOWN_TICKS: u32 = 75;
const EVASION_MOVE_PROTECT_TICKS: u32 = 16;
const FAST_UNDODGEABLE_LINEAR_SPEED_WU: i32 = WORLD_UNITS_PER_CELL;
const SCAVENGE_URGENT_HEAL_MAX_DIST_WU: i32 = 3 * WORLD_UNITS_PER_CELL;
const SCAVENGE_URGENT_HEAL_HP_PCT: i32 = 70;
const ENGAGED_MELEE_RANGE_WU: i32 = 2 * WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL / 2);
const RANGED_FOCUS_SAME_TARGET_COOLDOWN_TICKS: u32 = 30;
const RANGED_FOCUS_SWITCH_COOLDOWN_TICKS: u32 = 75;
const RANGED_FOCUS_STICKINESS_BONUS: i32 = 180;
const KITE_MOVE_PROTECT_TICKS: u32 = 14;
const SINGLE_UNIT_KITE_COOLDOWN_TICKS: i32 = 35;
const SPECIAL_COOLDOWN_TICKS: u32 = 25;
const SPECIAL_ORDER_PROTECT_TICKS: u32 = 15;
const HEALER_SPECIAL_COOLDOWN_TICKS: u32 = 60;
const SCAVENGED_EQUIP_COOLDOWN_TICKS: u32 = 12;
const SCAVENGED_USE_COOLDOWN_TICKS: u32 = 45;
const SATCHEL_TRAP_COOLDOWN_TICKS: u32 = 90;
const SATCHEL_RETREAT_DELAY_TICKS: u32 = 10;
const COMBAT_SPECIAL_COOLDOWN_TICKS: u32 = 90;
const HEAL_TARGET_RESERVATION_TICKS: u32 = 135;
const FF_STOP_COOLDOWN_TICKS: u32 = 60;
const CORRIDOR_LEAD_TICKS: i32 = 15;
const ARTILLERY_ATKLOC_COOLDOWN_TICKS: u32 = 25;
const FOCUS_HYSTERESIS_TICKS: u32 = 20;
const MELEE_POUNCE_GLOBAL_COOLDOWN_TICKS: u32 = 45;
const MELEE_POUNCE_SAME_TARGET_COOLDOWN_TICKS: u32 = 90;
const SCAVENGE_MAX_DIST_WU: i32 = 12 * WORLD_UNITS_PER_CELL;
const SCAVENGE_EXPLOSIVE_MAX_DIST_WU: i32 = 20 * WORLD_UNITS_PER_CELL;
const SCAVENGE_EXPLOSIVE_PRIORITY_THRESHOLD: i32 = 700;
const SCAVENGE_ENEMY_CLOSE_RANGE_WU: i32 = 5 * WORLD_UNITS_PER_CELL;
const SCAVENGE_ARMY_COMBAT_SUPPRESS_RANGE_WU: i32 = 12 * WORLD_UNITS_PER_CELL;
const PICKUP_ITEM_RESERVATION_TICKS: u32 = 150;
const PICKUP_ITEM_RETRY_RESERVATION_TICKS: u32 = 360;
const PICKUP_MOVE_PROTECT_TICKS: u32 = 90;
const PICKUP_EXPLOSIVE_MOVE_PROTECT_TICKS: u32 = 150;
const PICKUP_UNIT_COOLDOWN_TICKS: u32 = 180;
const PICKUP_SPATIAL_COOLDOWN_TICKS: u32 = 900;
const PICKUP_SPATIAL_COOLDOWN_RADIUS_WU: i32 = 4 * WORLD_UNITS_PER_CELL;
const MAX_RECENT_PICKUP_SPOTS_PER_UNIT: usize = 8;
const MAX_PICKUP_ATTEMPTS_PER_ITEM: u8 = 2;
const SCAVENGED_CLOSE_IN_MAX_DIST_WU: i32 = 16 * WORLD_UNITS_PER_CELL;
const SCAVENGED_CLOSE_IN_COOLDOWN_TICKS: u32 = 45;
const SCAVENGED_CLOSE_IN_DEST_HYSTERESIS_TICKS: u32 = 90;
const WIGHT_POP_OPENING_SECS: u32 = 30;
const WIGHT_POP_ENEMY_ABORT_DIST_WU: i32 = 18 * WORLD_UNITS_PER_CELL;
const WIGHT_POP_CARRIER_STAGE_DIST_WU: i32 = 5 * WORLD_UNITS_PER_CELL;
const WIGHT_POP_CARRIER_MAX_RECRUIT_DIST_WU: i32 = 20 * WORLD_UNITS_PER_CELL;
const WIGHT_POP_SCOOP_SETTLE_SECS: u32 = 2;
const WIGHT_POP_SCOOP_MAX_SECS: u32 = 6;
const WIGHT_POP_MAX_CARRIERS: usize = 3;

#[derive(Debug, Clone)]
struct ActiveWightPop {
    wight_id: u16,
    healer_id: u16,
    carrier_ids: Vec<u16>,
    pop_pos: (i32, i32),
    popped_at_tick: Option<u32>,
    carriers_staged_until: u32,
}

#[derive(Debug, Clone, Default)]
struct WightPopState {
    rolled: Option<bool>,
    active: Option<ActiveWightPop>,
    completed: bool,
}

#[derive(Debug, Clone, Copy)]
struct PickupReservation {
    until: u32,
    item_key: (i16, i16),
    position: (i32, i32),
}

#[derive(Debug, Clone, Copy)]
struct PickupSpotCooldown {
    position: (i32, i32),
    until: u32,
}

#[derive(Debug, Clone, Copy)]
struct SatchelRetreat {
    execute_at: u32,
    drop_pos: (i32, i32),
    blast_radius: i32,
}

#[derive(Debug, Clone, Default)]
pub struct MicroMemoryState {
    evasion_until: BTreeMap<u16, u32>,
    evasion_move_until: BTreeMap<u16, u32>,
    kite_until: BTreeMap<u16, u32>,
    kite_move_until: BTreeMap<u16, u32>,
    special_until: BTreeMap<u16, u32>,
    special_order_protect_until: BTreeMap<u16, u32>,
    detonator_safety_until: BTreeMap<u16, u32>,
    detonator_safety_move_until: BTreeMap<u16, u32>,
    satchel_cooldown_until: BTreeMap<u16, u32>,
    scavenged_cooldown_until: BTreeMap<u16, u32>,
    scavenged_move_until: BTreeMap<u16, u32>,
    scavenged_move_dest: BTreeMap<u16, ((i32, i32), u32)>,
    combat_special_cooldown_until: BTreeMap<u16, u32>,
    pending_satchel_retreat: BTreeMap<u16, SatchelRetreat>,
    healed_target_until: BTreeMap<u16, u32>,
    ff_stop_until: BTreeMap<u16, u32>,
    artillery_atkloc_until: BTreeMap<u16, u32>,
    pickup_until: BTreeMap<(i16, i16), u32>,
    pickup_move_until: BTreeMap<u16, PickupReservation>,
    pickup_attempts: BTreeMap<(i16, i16), u8>,
    pickup_unit_tried: BTreeSet<(u16, (i16, i16))>,
    pickup_unit_cooldown_until: BTreeMap<u16, u32>,
    pickup_unit_recent_spots: BTreeMap<u16, Vec<PickupSpotCooldown>>,
    last_ranged_target: Option<(u16, u32)>,
    last_melee_target: Option<(u16, u32)>,
    first_seen_flight_tick: BTreeMap<i32, u32>,
    flight_juke_rolls: BTreeMap<(u16, i32), bool>,
    focus_pos: Option<(i32, i32)>,
    focus_updated_tick: u32,
    wight_pop: WightPopState,
}

impl MicroMemoryState {
    pub fn first_seen_flight_ticks(&self) -> &BTreeMap<i32, u32> {
        &self.first_seen_flight_tick
    }

    pub fn has_newly_matured_flight(&self, sim: &Simulation, tick: u32, delay_ticks: i32) -> bool {
        self.has_newly_matured_flight_view(&Myth2WorldView::new(sim), tick, delay_ticks)
    }

    pub fn has_newly_matured_flight_view<W: BotWorldView + ?Sized>(
        &self,
        world: &W,
        tick: u32,
        delay_ticks: i32,
    ) -> bool {
        if delay_ticks < 0 {
            return false;
        }
        let min_age = delay_ticks as u32;
        for idx in 0..world.flight_count() {
            let Some(proj) = world.flight(idx) else {
                continue;
            };
            if proj.explosive_blast_radius.is_none() && !proj.is_high_damage_linear {
                continue;
            }
            if let Some(&seen) = self.first_seen_flight_tick.get(&proj.tracking_key)
                && tick.saturating_sub(seen) == min_age
            {
                return true;
            }
        }
        false
    }

    pub fn focus_pos(&self) -> Option<(i32, i32)> {
        self.focus_pos
    }

    pub fn wight_pop_opening_enabled(&self) -> Option<bool> {
        self.wight_pop.rolled
    }

    pub fn is_unit_held_for_wight_pop(&self, unit_id: u16) -> bool {
        let Some(active) = self.wight_pop.active.as_ref() else {
            return false;
        };
        if active.popped_at_tick.is_none() {
            unit_id == active.wight_id
                || unit_id == active.healer_id
                || active.carrier_ids.contains(&unit_id)
        } else {
            active.carrier_ids.contains(&unit_id)
        }
    }

    pub fn is_unit_micro_moving(&self, unit_id: u16, tick: u32) -> bool {
        tick < self.evasion_move_until.get(&unit_id).copied().unwrap_or(0)
            || tick
                < self
                    .detonator_safety_move_until
                    .get(&unit_id)
                    .copied()
                    .unwrap_or(0)
            || tick < self.kite_move_until.get(&unit_id).copied().unwrap_or(0)
            || tick
                < self
                    .special_order_protect_until
                    .get(&unit_id)
                    .copied()
                    .unwrap_or(0)
            || tick
                < self
                    .scavenged_move_until
                    .get(&unit_id)
                    .copied()
                    .unwrap_or(0)
            || tick < self.pickup_move_until.get(&unit_id).map_or(0, |r| r.until)
            || self
                .pending_satchel_retreat
                .get(&unit_id)
                .is_some_and(|r| tick <= r.execute_at)
    }

    fn is_unit_picking_up_near(&self, unit_id: u16, pos: (i32, i32), tick: u32) -> bool {
        self.pickup_move_until.get(&unit_id).is_some_and(|r| {
            tick < r.until
                && distance2d(pos.0 - r.position.0, pos.1 - r.position.1) <= WORLD_UNITS_PER_CELL
        })
    }

    pub fn sync_active_flights(&mut self, sim: &Simulation, tick: u32) {
        self.sync_active_flights_view(&Myth2WorldView::new(sim), tick);
    }

    pub fn sync_active_flights_view<W: BotWorldView + ?Sized>(&mut self, world: &W, tick: u32) {
        let mut active_keys = BTreeSet::new();
        for idx in 0..world.flight_count() {
            let Some(proj) = world.flight(idx) else {
                continue;
            };
            active_keys.insert(proj.tracking_key);
            self.first_seen_flight_tick
                .entry(proj.tracking_key)
                .or_insert(tick);
        }
        self.first_seen_flight_tick
            .retain(|k, _| active_keys.contains(k));
        self.flight_juke_rolls
            .retain(|&(_, k), _| active_keys.contains(&k));
    }

    pub fn update_attention_focus(
        &mut self,
        sim: &Simulation,
        snapshot: &WorldSnapshot,
        tick: u32,
        attention_radius_wu: i32,
    ) -> (i32, i32) {
        self.update_attention_focus_view(
            &Myth2WorldView::new(sim),
            snapshot,
            tick,
            attention_radius_wu,
        )
    }

    pub fn update_attention_focus_view<W: BotWorldView + ?Sized>(
        &mut self,
        world: &W,
        snapshot: &WorldSnapshot,
        tick: u32,
        attention_radius_wu: i32,
    ) -> (i32, i32) {
        let focus = compute_attention_focus_view(
            world,
            snapshot,
            self.focus_pos,
            self.focus_updated_tick,
            tick,
            attention_radius_wu,
        );
        if self.focus_pos != Some(focus) {
            self.focus_pos = Some(focus);
            self.focus_updated_tick = tick;
        }
        focus
    }
}

pub fn flight_tracking_key(proj: &FlightProjectile, fallback_slot: usize) -> i32 {
    myth2::flight_tracking_key(proj, fallback_slot)
}

pub fn compute_attention_focus(
    sim: &Simulation,
    snapshot: &WorldSnapshot,
    prev_focus: Option<(i32, i32)>,
    prev_tick: u32,
    tick: u32,
    attention_radius_wu: i32,
) -> (i32, i32) {
    compute_attention_focus_view(
        &Myth2WorldView::new(sim),
        snapshot,
        prev_focus,
        prev_tick,
        tick,
        attention_radius_wu,
    )
}

pub fn compute_attention_focus_view<W: BotWorldView + ?Sized>(
    world: &W,
    snapshot: &WorldSnapshot,
    prev_focus: Option<(i32, i32)>,
    prev_tick: u32,
    tick: u32,
    attention_radius_wu: i32,
) -> (i32, i32) {
    if snapshot.friendly_points.is_empty() {
        return snapshot.army_center;
    }

    if let Some(prev) = prev_focus
        && tick.saturating_sub(prev_tick) < FOCUS_HYSTERESIS_TICKS
    {
        let prev_has_ally = snapshot
            .friendly_points
            .iter()
            .any(|&(fp, _)| distance2d(fp.0 - prev.0, fp.1 - prev.1) <= attention_radius_wu);
        let prev_has_contact = snapshot.enemy_points.iter().any(|&(ep, _)| {
            distance2d(ep.0 - prev.0, ep.1 - prev.1)
                <= attention_radius_wu + 6 * WORLD_UNITS_PER_CELL
        });
        if prev_has_ally && prev_has_contact {
            return cluster_centroid_near(&snapshot.friendly_points, prev);
        }
    }

    if !snapshot.enemy_points.is_empty() {
        let mut best_contact: Option<(i32, (i32, i32))> = None;
        for &(fpos, _) in &snapshot.friendly_points {
            let nearest_enemy = snapshot
                .enemy_points
                .iter()
                .map(|&(epos, _)| distance2d(epos.0 - fpos.0, epos.1 - fpos.1))
                .min()
                .unwrap_or(i32::MAX);
            if best_contact.is_none_or(|(bd, _)| nearest_enemy < bd) {
                best_contact = Some((nearest_enemy, fpos));
            }
        }
        if let Some((_, anchor)) = best_contact {
            return cluster_centroid_near(&snapshot.friendly_points, anchor);
        }
    }

    for idx in 0..world.flight_count() {
        let Some(proj) = world.flight(idx) else {
            continue;
        };
        if let Some(h) = inspect_flight_hazard(world, &proj)
            && let Some(&(fpos, _)) = snapshot.friendly_points.iter().find(|&&(fp, _)| {
                point_to_segment_distance(fp, h.start, h.impact)
                    <= h.radius + 2 * WORLD_UNITS_PER_CELL
            })
        {
            return cluster_centroid_near(&snapshot.friendly_points, fpos);
        }
    }

    cluster_centroid_near(&snapshot.friendly_points, snapshot.army_center)
}

fn cluster_centroid_near(points: &[((i32, i32), i32)], anchor: (i32, i32)) -> (i32, i32) {
    let radius = 6 * WORLD_UNITS_PER_CELL;
    let mut sx = 0i64;
    let mut sy = 0i64;
    let mut n = 0i64;
    for &(pos, _) in points {
        if distance2d(pos.0 - anchor.0, pos.1 - anchor.1) <= radius {
            sx += i64::from(pos.0);
            sy += i64::from(pos.1);
            n += 1;
        }
    }
    if n > 0 {
        ((sx / n) as i32, (sy / n) as i32)
    } else {
        anchor
    }
}

pub fn projected_impact_point_view(
    shooter_pos: (i32, i32),
    target_pos: (i32, i32),
    target_vel: (i32, i32),
    projectile_speed: i32,
) -> (i32, i32) {
    let dist = distance2d(target_pos.0 - shooter_pos.0, target_pos.1 - shooter_pos.1);
    let speed = projectile_speed.max(128);
    let tof = (dist / speed).clamp(0, 45);
    (
        target_pos
            .0
            .saturating_add(target_vel.0.saturating_mul(tof)),
        target_pos
            .1
            .saturating_add(target_vel.1.saturating_mul(tof)),
    )
}

pub fn projected_impact_point(
    shooter_pos: (i32, i32),
    target_monster: &EngineMonster,
    projectile_speed: i32,
) -> (i32, i32) {
    projected_impact_point_view(
        shooter_pos,
        target_monster.position,
        estimate_monster_velocity(target_monster),
        projectile_speed,
    )
}

pub fn friendly_fire_score(
    world: &EngineWorld,
    roles: &mut RoleCache,
    bot_team: i16,
    impact_pos: (i32, i32),
    blast_radius: i32,
) -> i32 {
    friendly_fire_score_with_weights(
        world,
        roles,
        bot_team,
        impact_pos,
        blast_radius,
        DEFAULT_FF_MARGIN_WU,
        200,
    )
}

pub fn friendly_fire_score_with_weights(
    world: &EngineWorld,
    roles: &mut RoleCache,
    bot_team: i16,
    impact_pos: (i32, i32),
    blast_radius: i32,
    margin_wu: i32,
    ally_weight_pct: i32,
) -> i32 {
    friendly_fire_score_with_weights_view(
        &Myth2EngineWorldView::new(world),
        roles,
        bot_team,
        impact_pos,
        blast_radius,
        margin_wu,
        ally_weight_pct,
    )
}

pub fn friendly_fire_score_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    impact_pos: (i32, i32),
    blast_radius: i32,
) -> i32 {
    friendly_fire_score_with_weights_view(
        world,
        roles,
        bot_team,
        impact_pos,
        blast_radius,
        DEFAULT_FF_MARGIN_WU,
        200,
    )
}

pub fn friendly_fire_score_with_weights_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    impact_pos: (i32, i32),
    blast_radius: i32,
    margin_wu: i32,
    ally_weight_pct: i32,
) -> i32 {
    let enemy_radius = blast_radius.max(WORLD_UNITS_PER_CELL);
    let ally_radius = enemy_radius + margin_wu.max(256);
    let mut enemy_value = 0i32;
    let mut friendly_value = 0i32;

    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        let d = distance2d(u.position.0 - impact_pos.0, u.position.1 - impact_pos.1);
        if d > ally_radius {
            continue;
        }
        if d <= enemy_radius && u.is_enemy_perceivable(world, bot_team) {
            let profile = roles.unit_profile(world, idx);
            enemy_value = enemy_value.saturating_add(u.combat_value(&profile));
        } else if u.is_friendly_or_allied_present(world, bot_team) {
            let profile = roles.unit_profile(world, idx);
            friendly_value = friendly_value.saturating_add(u.combat_value(&profile));
        }
    }

    let ally_penalty = ((i64::from(friendly_value) * i64::from(ally_weight_pct.max(100))) / 100)
        .clamp(0, i64::from(i32::MAX)) as i32;
    enemy_value.saturating_sub(ally_penalty)
}

#[allow(clippy::too_many_arguments)]
pub fn issue_micro_orders(
    sim: &Simulation,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    bot_formation: &FormationDefinition,
    params: &BotParams,
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    rng: &mut BotRng,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    issue_micro_orders_with_policy(
        sim,
        tick,
        bot_net_id,
        bot_team,
        bot_formation,
        params,
        &TacticalPolicyNet::TRAINED_V3,
        terrain,
        roles,
        snapshot,
        rng,
        memory,
        budget_left,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn issue_micro_orders_with_policy(
    sim: &Simulation,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    bot_formation: &FormationDefinition,
    params: &BotParams,
    policy: &TacticalPolicyNet,
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    rng: &mut BotRng,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    let view = Myth2WorldView::with_formation_definition(sim, *bot_formation);
    issue_micro_orders_view(
        &view,
        &view,
        tick,
        bot_net_id,
        bot_team,
        params,
        policy,
        terrain,
        roles,
        snapshot,
        None,
        rng,
        memory,
        budget_left,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn issue_micro_orders_view<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    policy: &TacticalPolicyNet,
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    strategic_plan: Option<&StrategicPlan>,
    rng: &mut BotRng,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    memory.sync_active_flights_view(world, tick);
    let focus_pos =
        memory.update_attention_focus_view(world, snapshot, tick, params.attention_radius_wu);

    if budget_left == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();

    if out.len() < budget_left {
        out.extend(handle_detonator_specials(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            terrain,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_hazard_evasion(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            terrain,
            roles,
            snapshot,
            rng,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_friendly_fire_gate_and_artillery(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            policy,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if params.enable_kiting && out.len() < budget_left {
        out.extend(handle_ranged_kiting(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            terrain,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if world.game_type() == GAME_TYPE_ASSASSIN
        && !snapshot.friendly_vips.is_empty()
        && out.len() < budget_left
    {
        out.extend(handle_assassin_vip_retreat(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            terrain,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_wight_pop_opening(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            roles,
            snapshot,
            rng,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_healer_specials(
            world,
            encoder,
            tick,
            bot_net_id,
            params,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if params.max_commands_per_second >= 2 && out.len() < budget_left {
        out.extend(handle_satchel_traps(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            terrain,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_scavenged_items(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_combat_specials(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if out.len() < budget_left {
        out.extend(handle_scavenge_pickups(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            focus_pos,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    if params.enable_focus_fire && out.len() < budget_left {
        out.extend(handle_ranged_focus_fire(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            policy,
            focus_pos,
            roles,
            snapshot,
            strategic_plan,
            memory,
            budget_left - out.len(),
        ));
    }

    if params.enable_melee_pounce && out.len() < budget_left {
        out.extend(handle_melee_assault_focus(
            world,
            encoder,
            tick,
            bot_net_id,
            bot_team,
            params,
            policy,
            focus_pos,
            roles,
            snapshot,
            memory,
            budget_left - out.len(),
        ));
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn handle_friendly_fire_gate_and_artillery<
    W: BotWorldView + ?Sized,
    E: BotCommandEncoder + ?Sized,
>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    policy: &TacticalPolicyNet,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_artillery.is_empty() {
        return Vec::new();
    }
    memory
        .artillery_atkloc_until
        .retain(|_, until| tick < *until);
    let mut out = Vec::new();
    let mut stop_units: Vec<u16> = Vec::new();
    let mut atkloc_cmds: Vec<(u16, (i32, i32))> = Vec::new();
    let mut retarget_groups: BTreeMap<u16, Vec<u16>> = BTreeMap::new();

    for &art_idx in &snapshot.friendly_artillery {
        let Some(art) = world.unit(art_idx) else {
            continue;
        };
        let art_id = art.id;
        if memory.is_unit_micro_moving(art_id, tick) {
            continue;
        }
        let profile = roles.unit_profile(world, art_idx);
        let art_pos = art.position;
        let art_z = art.z.max(world.sample_ground_z(art_pos));
        let check_wet = params.enable_wet_dud_gate && profile.duds_in_water;
        let atkloc_ready = tick
            >= memory
                .artillery_atkloc_until
                .get(&art_id)
                .copied()
                .unwrap_or(0);

        let active_aim_unsafe =
            is_active_artillery_aim_unsafe(world, roles, bot_team, art_idx, &profile, params);
        let current_unsafe = active_aim_unsafe
            || is_auto_engage_artillery_unsafe(world, roles, bot_team, art_idx, &profile, params);
        let best_safe_target = find_best_safe_artillery_target_view(
            world, roles, bot_team, art_idx, &profile, params, policy,
        );

        if let Some((safe_target_idx, _score)) = best_safe_target {
            if params.enable_focus_fire || current_unsafe {
                let Some(safe_target) = world.unit(safe_target_idx) else {
                    continue;
                };
                let impact = projected_impact_point_view(
                    art_pos,
                    safe_target.position,
                    safe_target.velocity,
                    profile.projectile_speed,
                );
                let lead_dist = distance2d(
                    impact.0 - safe_target.position.0,
                    impact.1 - safe_target.position.1,
                );
                let impact_dist = distance2d(impact.0 - art_pos.0, impact.1 - art_pos.1);
                let lead_point_valid = lead_dist >= WORLD_UNITS_PER_CELL
                    && impact_dist >= profile.min_range
                    && impact_dist <= profile.max_range
                    && !(check_wet && is_impact_wet_with_roll(world, art_pos, impact))
                    && !(profile.flat_trajectory_explosive
                        && has_friendly_in_firing_corridor_view(
                            world,
                            bot_team,
                            art_idx,
                            art_pos,
                            impact,
                            profile.blast_radius,
                        ))
                    && (!params.enable_ballistic_los
                        || world.has_clear_ballistic_los(
                            art_pos,
                            art_z,
                            impact,
                            safe_target.z.max(world.sample_ground_z(impact)),
                            true,
                        ))
                    && friendly_fire_score_with_weights_view(
                        world,
                        roles,
                        bot_team,
                        impact,
                        profile.blast_radius,
                        params.ff_margin_wu,
                        params.ff_ally_weight_pct,
                    ) > 0;
                if lead_point_valid {
                    if !art.has_attack_location_order && atkloc_ready {
                        atkloc_cmds.push((art_id, impact));
                    } else if current_unsafe {
                        let already_on_safe =
                            art.has_target_order && art.target_slot == Some(safe_target_idx);
                        if !already_on_safe {
                            retarget_groups
                                .entry(safe_target.id)
                                .or_default()
                                .push(art_id);
                        }
                    }
                } else {
                    let already_on_safe =
                        art.has_target_order && art.target_slot == Some(safe_target_idx);
                    if !already_on_safe {
                        retarget_groups
                            .entry(safe_target.id)
                            .or_default()
                            .push(art_id);
                    }
                }
            }
        } else if (params.enable_focus_fire || current_unsafe)
            && atkloc_ready
            && (!art.has_attack_location_order || active_aim_unsafe)
            && let Some(edge_pt) =
                find_best_edge_blast_point_view(world, roles, bot_team, art_idx, &profile, params)
        {
            atkloc_cmds.push((art_id, edge_pt));
        } else if active_aim_unsafe {
            let cooldown_end = memory.ff_stop_until.get(&art_id).copied().unwrap_or(0);
            if tick >= cooldown_end {
                stop_units.push(art_id);
                memory
                    .ff_stop_until
                    .insert(art_id, tick + FF_STOP_COOLDOWN_TICKS);
            }
        }
    }

    if !stop_units.is_empty()
        && out.len() < budget_left
        && let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_STOP, &stop_units)
    {
        out.push(pkt);
    }

    for (art_id, point) in atkloc_cmds {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) = encoder.encode_attack_location(bot_net_id, point, false, &[art_id]) {
            memory
                .artillery_atkloc_until
                .insert(art_id, tick + ARTILLERY_ATKLOC_COOLDOWN_TICKS);
            out.push(pkt);
        }
    }

    for (target_id, attackers) in retarget_groups {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) = encoder.encode_target(bot_net_id, 0, &attackers, &[target_id]) {
            out.push(pkt);
        }
    }

    out
}

fn clamp_point_to_range(origin: (i32, i32), pt: (i32, i32), max_range: i32) -> (i32, i32) {
    let dx = pt.0 - origin.0;
    let dy = pt.1 - origin.1;
    let d = distance2d(dx, dy);
    if d <= max_range || d <= 0 {
        return pt;
    }
    (
        origin.0 + ((i64::from(dx) * i64::from(max_range)) / i64::from(d)) as i32,
        origin.1 + ((i64::from(dy) * i64::from(max_range)) / i64::from(d)) as i32,
    )
}

fn find_best_edge_blast_point_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
) -> Option<(i32, i32)> {
    let blast = profile.blast_radius;
    if blast <= 0 {
        return None;
    }
    let art = world.unit(art_idx)?;
    let art_pos = art.position;
    let art_z = art.z.max(world.sample_ground_z(art_pos));
    let check_wet = params.enable_wet_dud_gate && profile.duds_in_water;

    let friendly_positions: Vec<(i32, i32)> = (0..world.unit_count())
        .filter_map(|idx| world.unit(idx))
        .filter(|u| u.is_friendly_or_allied_present(world, bot_team))
        .map(|u| u.position)
        .collect();
    if friendly_positions.is_empty() {
        return None;
    }

    let mut best: Option<(i32, (i32, i32))> = None;
    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let target_mods = world.unit_damage_modifiers(idx);
        let dmg_mod = effective_damage_modifier(profile.primary_damage_mod_mask, &target_mods);
        if dmg_mod <= 0 {
            continue;
        }
        let dist = distance2d(enemy.position.0 - art_pos.0, enemy.position.1 - art_pos.1);
        if dist + blast < profile.min_range || dist > profile.max_range + blast {
            continue;
        }
        let Some(nearest_friendly) = friendly_positions
            .iter()
            .copied()
            .min_by_key(|&fp| distance2d(fp.0 - enemy.position.0, fp.1 - enemy.position.1))
        else {
            continue;
        };
        let dx = enemy.position.0 - nearest_friendly.0;
        let dy = enemy.position.1 - nearest_friendly.1;
        if distance2d(dx, dy) <= 0 {
            continue;
        }
        let candidate_rays = [
            (dx, dy),
            (dx - dy, dx + dy),
            (dx + dy, dy - dx),
            (-dy, dx),
            (dy, -dx),
        ];
        let offsets = [blast / 2, (blast * 3) / 4, blast.saturating_sub(64)];
        for (rx, ry) in candidate_rays {
            let ray_len = distance2d(rx, ry);
            if ray_len <= 0 {
                continue;
            }
            for offset in offsets {
                if offset <= 0 {
                    continue;
                }
                let raw_pt = (
                    enemy.position.0
                        + ((i64::from(rx) * i64::from(offset)) / i64::from(ray_len)) as i32,
                    enemy.position.1
                        + ((i64::from(ry) * i64::from(offset)) / i64::from(ray_len)) as i32,
                );
                let pt = clamp_point_to_range(art_pos, raw_pt, profile.max_range);
                let pt_dist = distance2d(pt.0 - art_pos.0, pt.1 - art_pos.1);
                if pt_dist < profile.min_range || pt_dist > profile.max_range {
                    continue;
                }
                if check_wet && is_impact_wet_with_roll(world, art_pos, pt) {
                    continue;
                }
                if profile.flat_trajectory_explosive
                    && has_friendly_in_firing_corridor_view(
                        world,
                        bot_team,
                        art_idx,
                        art_pos,
                        pt,
                        profile.blast_radius,
                    )
                {
                    continue;
                }
                if params.enable_ballistic_los {
                    let pt_z = world.sample_ground_z(pt);
                    if !world.has_clear_ballistic_los(art_pos, art_z, pt, pt_z, true) {
                        continue;
                    }
                }
                let ff = friendly_fire_score_with_weights_view(
                    world,
                    roles,
                    bot_team,
                    pt,
                    profile.blast_radius,
                    params.ff_margin_wu,
                    params.ff_ally_weight_pct,
                );
                if ff <= 0 {
                    continue;
                }
                let score = ff - (pt_dist / 32);
                if best.is_none_or(|(b, _)| score > b) {
                    best = Some((score, pt));
                }
            }
        }
    }

    best.map(|(_, pt)| pt)
}

fn is_impact_wet_with_roll<W: BotWorldView + ?Sized>(
    world: &W,
    shooter_pos: (i32, i32),
    impact: (i32, i32),
) -> bool {
    if world.is_point_wet_for_explosives(impact) {
        return true;
    }
    let dx = impact.0 - shooter_pos.0;
    let dy = impact.1 - shooter_pos.1;
    let d = distance2d(dx, dy).max(1);
    let roll = 384i64;
    let ahead = (
        impact.0 + ((i64::from(dx) * roll) / i64::from(d)) as i32,
        impact.1 + ((i64::from(dy) * roll) / i64::from(d)) as i32,
    );
    world.is_point_wet_for_explosives(ahead)
}

fn has_friendly_in_firing_corridor_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    art_idx: usize,
    art_pos: (i32, i32),
    impact: (i32, i32),
    blast_radius: i32,
) -> bool {
    let corridor_radius = blast_radius.clamp(WORLD_UNITS_PER_CELL, 2 * WORLD_UNITS_PER_CELL);
    let min_shooter_dist = WORLD_UNITS_PER_CELL;
    let close_corridor_radius = WORLD_UNITS_PER_CELL / 2;
    let abx = i64::from(impact.0 - art_pos.0);
    let aby = i64::from(impact.1 - art_pos.1);
    let blocks_point = |p: (i32, i32)| -> bool {
        let dot = i64::from(p.0 - art_pos.0) * abx + i64::from(p.1 - art_pos.1) * aby;
        if dot <= 0 {
            return false;
        }
        let d_shooter = distance2d(p.0 - art_pos.0, p.1 - art_pos.1);
        let seg_dist = point_to_segment_distance(p, art_pos, impact);
        if d_shooter <= min_shooter_dist {
            seg_dist <= close_corridor_radius
        } else {
            seg_dist <= corridor_radius
        }
    };

    for idx in 0..world.unit_count() {
        if idx == art_idx {
            continue;
        }
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if !u.is_friendly_or_allied_present(world, bot_team) {
            continue;
        }
        if blocks_point(u.position) {
            return true;
        }
        if u.velocity != (0, 0) {
            let projected = (
                u.position
                    .0
                    .saturating_add(u.velocity.0.saturating_mul(CORRIDOR_LEAD_TICKS)),
                u.position
                    .1
                    .saturating_add(u.velocity.1.saturating_mul(CORRIDOR_LEAD_TICKS)),
            );
            if blocks_point(projected) {
                return true;
            }
        }
    }
    false
}

fn is_active_artillery_aim_unsafe<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
) -> bool {
    let Some(art) = world.unit(art_idx) else {
        return false;
    };
    let check_wet = params.enable_wet_dud_gate && profile.duds_in_water;

    if art.has_attack_location_order {
        if check_wet && is_impact_wet_with_roll(world, art.position, art.attack_location) {
            return true;
        }
        if profile.flat_trajectory_explosive
            && has_friendly_in_firing_corridor_view(
                world,
                bot_team,
                art_idx,
                art.position,
                art.attack_location,
                profile.blast_radius,
            )
        {
            return true;
        }
        let score = friendly_fire_score_with_weights_view(
            world,
            roles,
            bot_team,
            art.attack_location,
            profile.blast_radius,
            params.ff_margin_wu,
            params.ff_ally_weight_pct,
        );
        return score <= 0;
    }

    if (art.has_target_order || art.in_melee_swing)
        && let Some(target_idx) = art.target_slot
        && let Some(target_unit) = world.unit(target_idx)
        && target_unit.id != 0
    {
        let impact = projected_impact_point_view(
            art.position,
            target_unit.position,
            target_unit.velocity,
            profile.projectile_speed,
        );
        if check_wet && is_impact_wet_with_roll(world, art.position, impact) {
            return true;
        }
        if profile.flat_trajectory_explosive
            && has_friendly_in_firing_corridor_view(
                world,
                bot_team,
                art_idx,
                art.position,
                impact,
                profile.blast_radius,
            )
        {
            return true;
        }
        let score = friendly_fire_score_with_weights_view(
            world,
            roles,
            bot_team,
            impact,
            profile.blast_radius,
            params.ff_margin_wu,
            params.ff_ally_weight_pct,
        );
        return score <= 0;
    }

    false
}

fn is_auto_engage_artillery_unsafe<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
) -> bool {
    let Some(art) = world.unit(art_idx) else {
        return false;
    };
    let check_wet = params.enable_wet_dud_gate && profile.duds_in_water;
    let auto_engage_range = art.auto_engage_range.max(profile.max_range);
    let mut nearest_enemy: Option<(i32, usize)> = None;
    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if !u.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let d = distance2d(u.position.0 - art.position.0, u.position.1 - art.position.1);
        if d <= auto_engage_range && nearest_enemy.is_none_or(|(bd, _)| d < bd) {
            nearest_enemy = Some((d, idx));
        }
    }
    if let Some((_, enemy_idx)) = nearest_enemy
        && let Some(enemy) = world.unit(enemy_idx)
    {
        let impact = projected_impact_point_view(
            art.position,
            enemy.position,
            enemy.velocity,
            profile.projectile_speed,
        );
        if check_wet && is_impact_wet_with_roll(world, art.position, impact) {
            return true;
        }
        if profile.flat_trajectory_explosive
            && has_friendly_in_firing_corridor_view(
                world,
                bot_team,
                art_idx,
                art.position,
                impact,
                profile.blast_radius,
            )
        {
            return true;
        }
        return friendly_fire_score_with_weights_view(
            world,
            roles,
            bot_team,
            impact,
            profile.blast_radius,
            params.ff_margin_wu,
            params.ff_ally_weight_pct,
        ) <= 0;
    }

    false
}

pub fn find_best_safe_artillery_target(
    world: &EngineWorld,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
) -> Option<(usize, i32)> {
    find_best_safe_artillery_target_with_policy(
        world,
        roles,
        bot_team,
        art_idx,
        profile,
        params,
        &TacticalPolicyNet::TRAINED_V3,
    )
}

pub fn find_best_safe_artillery_target_with_policy(
    world: &EngineWorld,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
    policy: &TacticalPolicyNet,
) -> Option<(usize, i32)> {
    find_best_safe_artillery_target_view(
        &Myth2EngineWorldView::new(world),
        roles,
        bot_team,
        art_idx,
        profile,
        params,
        policy,
    )
}

fn damage_modifier_score_adjustment(dmg_mod: i16) -> i32 {
    let normal = i32::from(NORMAL_DAMAGE_MODIFIER);
    let m = i32::from(dmg_mod.max(0));
    if m < normal {
        ((m - normal) * 500) / normal
    } else if m > normal {
        (((m - normal) * 300) / normal).min(500)
    } else {
        0
    }
}

pub fn find_best_safe_artillery_target_view<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    art_idx: usize,
    profile: &UnitProfile,
    params: &BotParams,
    policy: &TacticalPolicyNet,
) -> Option<(usize, i32)> {
    let art = world.unit(art_idx)?;
    let art_pos = art.position;
    let art_z = art.z.max(world.sample_ground_z(art_pos));
    let max_reach = profile.max_range + 2 * WORLD_UNITS_PER_CELL;
    let check_wet = params.enable_wet_dud_gate && profile.duds_in_water;
    let mut best: Option<(i32, usize)> = None;

    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let target_mods = world.unit_damage_modifiers(idx);
        let dmg_mod = effective_damage_modifier(profile.primary_damage_mod_mask, &target_mods);
        if dmg_mod <= 0 {
            continue;
        }
        let dist = distance2d(enemy.position.0 - art_pos.0, enemy.position.1 - art_pos.1);
        if dist < profile.min_range || dist > max_reach {
            continue;
        }
        let impact = projected_impact_point_view(
            art_pos,
            enemy.position,
            enemy.velocity,
            profile.projectile_speed,
        );
        let impact_wet = check_wet && is_impact_wet_with_roll(world, art_pos, impact);
        if impact_wet && params.wet_dud_penalty >= 2_000 {
            continue;
        }
        if profile.flat_trajectory_explosive
            && has_friendly_in_firing_corridor_view(
                world,
                bot_team,
                art_idx,
                art_pos,
                impact,
                profile.blast_radius,
            )
        {
            continue;
        }
        if params.enable_ballistic_los {
            let target_z = enemy.z.max(world.sample_ground_z(impact));
            if !world.has_clear_ballistic_los(art_pos, art_z, impact, target_z, true) {
                continue;
            }
        }
        let ff = friendly_fire_score_with_weights_view(
            world,
            roles,
            bot_team,
            impact,
            profile.blast_radius,
            params.ff_margin_wu,
            params.ff_ally_weight_pct,
        );
        if ff <= 0 {
            continue;
        }
        let wet_pen = if impact_wet {
            params.wet_dud_penalty
        } else {
            0
        };
        if ff - wet_pen <= 0 {
            continue;
        }
        let enemy_role = roles.unit_profile(world, idx).role;
        let role_bonus = match enemy_role {
            UnitRole::Detonator => 500,
            UnitRole::ExplosiveArtillery => 350,
            UnitRole::RangedDirect | UnitRole::HealerSupport => 250,
            UnitRole::MeleeVanguard => 0,
        };
        let policy_bonus = if params.use_learned_policy && params.policy_weight_pct > 0 {
            let t_feats = extract_target_features_view(
                world,
                roles,
                art_pos,
                art_z,
                profile.max_range,
                true,
                idx,
            );
            (policy.score_target(&t_feats) * params.policy_weight_pct.clamp(0, 100)) / 100
        } else {
            0
        };
        let prey_bonus = if world.game_type() == GAME_TYPE_HUNTING && enemy.is_prey {
            1_500
        } else {
            0
        };
        let objective_bonus = prey_bonus
            + enemy_vip_bonus(world, enemy.is_vip, 2_000)
            + enemy_ball_carrier_bonus(world, bot_team, enemy.position, 1_000);
        let total_score = ff
            + role_bonus
            + objective_bonus
            + policy_bonus
            + damage_modifier_score_adjustment(dmg_mod)
            - (dist / 32)
            - wet_pen;
        if best.is_none_or(|(b, _)| total_score > b) {
            best = Some((total_score, idx));
        }
    }

    best.map(|(score, idx)| (idx, score))
}

#[allow(clippy::too_many_arguments)]
fn handle_ranged_kiting<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0
        || (snapshot.friendly_ranged.is_empty() && snapshot.friendly_artillery.is_empty())
    {
        return Vec::new();
    }
    let trigger_wu = params.kite_trigger_wu.max(2 * WORLD_UNITS_PER_CELL);
    let mut threatened: Vec<(usize, (i32, i32))> = Vec::new();

    for &f_idx in snapshot
        .friendly_ranged
        .iter()
        .chain(snapshot.friendly_artillery.iter())
    {
        let Some(u) = world.unit(f_idx) else {
            continue;
        };
        if u.in_melee_swing {
            continue;
        }
        let id = u.id;
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        if tick < memory.kite_until.get(&id).copied().unwrap_or(0)
            || memory.is_unit_micro_moving(id, tick)
        {
            continue;
        }
        let my_profile = roles.unit_profile(world, f_idx);
        let unit_trigger = if my_profile.role == UnitRole::ExplosiveArtillery {
            trigger_wu.min(
                (my_profile.min_range + WORLD_UNITS_PER_CELL).max(2 * WORLD_UNITS_PER_CELL + 256),
            )
        } else {
            trigger_wu
        };

        let mut nearest_melee: Option<(i32, (i32, i32))> = None;
        for idx in 0..world.unit_count() {
            let Some(enemy) = world.unit(idx) else {
                continue;
            };
            if !enemy.is_enemy_perceivable(world, bot_team) {
                continue;
            }
            if world.game_type() == GAME_TYPE_HUNTING && enemy.is_prey {
                continue;
            }
            let e_role = roles.unit_profile(world, idx).role;
            if !matches!(e_role, UnitRole::MeleeVanguard | UnitRole::Detonator) {
                continue;
            }
            let epos = enemy.position;
            let d = distance2d(epos.0 - u.position.0, epos.1 - u.position.1);
            if d > unit_trigger {
                continue;
            }
            let screened_by_vanguard = snapshot.friendly_vanguard.iter().any(|&v_idx| {
                world.unit(v_idx).is_some_and(|vu| {
                    let dv = distance2d(vu.position.0 - epos.0, vu.position.1 - epos.1);
                    dv <= 3 * WORLD_UNITS_PER_CELL / 2 && dv < d
                })
            });
            if screened_by_vanguard {
                continue;
            }
            if nearest_melee.is_none_or(|(bd, _)| d < bd) {
                nearest_melee = Some((d, epos));
            }
        }
        if let Some((_, epos)) = nearest_melee {
            threatened.push((f_idx, epos));
        }
    }

    if threatened.is_empty() {
        return Vec::new();
    }

    let unit_indices: Vec<usize> = threatened.iter().map(|&(idx, _)| idx).collect();
    let group_center = unit_centerpoint(world, &unit_indices);
    let threat_pos = threatened[0].1;
    let mut retreat_dx = group_center.0 - threat_pos.0;
    let mut retreat_dy = group_center.1 - threat_pos.1;

    if !snapshot.friendly_vanguard.is_empty() {
        let screen_center = unit_centerpoint(world, &snapshot.friendly_vanguard);
        retreat_dx = retreat_dx.saturating_add((screen_center.0 - threat_pos.0) / 2);
        retreat_dy = retreat_dy.saturating_add((screen_center.1 - threat_pos.1) / 2);
    }

    let rlen = distance2d(retreat_dx, retreat_dy).max(1);
    let step_wu = params.kite_step_wu.max(2 * WORLD_UNITS_PER_CELL);
    let raw_dest = if retreat_dx == 0 && retreat_dy == 0 {
        (group_center.0 + step_wu, group_center.1)
    } else {
        (
            group_center.0
                + ((i64::from(retreat_dx) * i64::from(step_wu)) / i64::from(rlen)) as i32,
            group_center.1
                + ((i64::from(retreat_dy) * i64::from(step_wu)) / i64::from(rlen)) as i32,
        )
    };
    let dest = choose_best_kite_destination(terrain, group_center, raw_dest, threat_pos);
    if distance2d(dest.0 - group_center.0, dest.1 - group_center.1) < WORLD_UNITS_PER_CELL {
        return Vec::new();
    }
    let facing = arctangent(
        threat_pos.0.wrapping_sub(dest.0),
        threat_pos.1.wrapping_sub(dest.1),
    );
    let ids: Vec<u16> = unit_indices
        .iter()
        .filter_map(|&idx| world.unit(idx).map(|u| u.id))
        .collect();
    let form = (ids.len() >= 2).then_some(FORMATION_LOOSE_LINE);

    if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[dest], form, Some(facing)) {
        let min_cooldown = if ids.len() == 1 {
            SINGLE_UNIT_KITE_COOLDOWN_TICKS
        } else {
            20
        };
        let cooldown = params.kite_cooldown_ticks.max(min_cooldown) as u32;
        for &id in &ids {
            memory.kite_until.insert(id, tick + cooldown);
            memory
                .kite_move_until
                .insert(id, tick + KITE_MOVE_PROTECT_TICKS.min(cooldown));
        }
        return vec![pkt];
    }

    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn handle_assassin_vip_retreat<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    terrain: &TerrainGrid,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_vips.is_empty() {
        return Vec::new();
    }
    let trigger_wu = (6 * WORLD_UNITS_PER_CELL).max(params.kite_trigger_wu);
    let mut threatened: Vec<(usize, (i32, i32))> = Vec::new();

    for &vip_idx in &snapshot.friendly_vips {
        let Some(u) = world.unit(vip_idx) else {
            continue;
        };
        if tick < memory.kite_until.get(&u.id).copied().unwrap_or(0)
            || memory.is_unit_micro_moving(u.id, tick)
        {
            continue;
        }
        let mut nearest_enemy: Option<(i32, (i32, i32))> = None;
        for idx in 0..world.unit_count() {
            let Some(enemy) = world.unit(idx) else {
                continue;
            };
            if !enemy.is_enemy_perceivable(world, bot_team) {
                continue;
            }
            let d = distance2d(
                enemy.position.0 - u.position.0,
                enemy.position.1 - u.position.1,
            );
            if d <= trigger_wu && nearest_enemy.is_none_or(|(bd, _)| d < bd) {
                nearest_enemy = Some((d, enemy.position));
            }
        }
        if let Some((_, epos)) = nearest_enemy {
            threatened.push((vip_idx, epos));
        }
    }

    if threatened.is_empty() {
        return Vec::new();
    }

    let unit_indices: Vec<usize> = threatened.iter().map(|&(idx, _)| idx).collect();
    let group_center = unit_centerpoint(world, &unit_indices);
    let threat_pos = threatened[0].1;
    let dx = group_center.0 - threat_pos.0;
    let dy = group_center.1 - threat_pos.1;
    let len = distance2d(dx, dy).max(1);
    let step_wu = (5 * WORLD_UNITS_PER_CELL).max(params.kite_step_wu);
    let raw_dest = if dx == 0 && dy == 0 {
        (group_center.0 + step_wu, group_center.1)
    } else {
        (
            group_center.0 + ((i64::from(dx) * i64::from(step_wu)) / i64::from(len)) as i32,
            group_center.1 + ((i64::from(dy) * i64::from(step_wu)) / i64::from(len)) as i32,
        )
    };
    let dest = choose_best_kite_destination(terrain, group_center, raw_dest, threat_pos);
    let facing = arctangent(
        threat_pos.0.wrapping_sub(dest.0),
        threat_pos.1.wrapping_sub(dest.1),
    );
    let ids: Vec<u16> = unit_indices
        .iter()
        .filter_map(|&idx| world.unit(idx).map(|u| u.id))
        .collect();

    if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[dest], None, Some(facing)) {
        let cooldown = params.kite_cooldown_ticks.max(20) as u32;
        for &id in &ids {
            memory.kite_until.insert(id, tick + cooldown);
            memory
                .kite_move_until
                .insert(id, tick + KITE_MOVE_PROTECT_TICKS.min(cooldown));
        }
        return vec![pkt];
    }

    Vec::new()
}

fn choose_best_kite_destination(
    terrain: &TerrainGrid,
    origin: (i32, i32),
    desired: (i32, i32),
    threat_pos: (i32, i32),
) -> (i32, i32) {
    let mut best: Option<(i64, (i32, i32))> = None;
    for tile in terrain.tiles() {
        if !tile.is_walkable() || tile.media == MediaDepth::Deep {
            continue;
        }
        let d_desired = distance2d(tile.center.0 - desired.0, tile.center.1 - desired.1);
        if d_desired > 4 * WORLD_UNITS_PER_CELL {
            continue;
        }
        let d_threat = distance2d(tile.center.0 - threat_pos.0, tile.center.1 - threat_pos.1);
        let d_origin_threat = distance2d(origin.0 - threat_pos.0, origin.1 - threat_pos.1);
        if d_threat <= d_origin_threat {
            continue;
        }
        let dry_bonus = if tile.media == MediaDepth::Dry {
            800i64
        } else {
            -200
        };
        let score =
            dry_bonus + i64::from(tile.mean_z) * 4 + i64::from(d_threat) / 2 - i64::from(d_desired);
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, tile.center));
        }
    }
    best.map_or(desired, |(_, pos)| pos)
}

fn explosive_carrier_blast_radius(action: UnitSpecialAction) -> i32 {
    match action {
        UnitSpecialAction::EquipInventorySlot {
            blast_radius_wu, ..
        }
        | UnitSpecialAction::ReadyTargeted {
            blast_radius_wu, ..
        } => blast_radius_wu,
        UnitSpecialAction::ReadyUntargeted {
            effect_radius_wu,
            friendly_fire_hazard,
        } => {
            if friendly_fire_hazard {
                effect_radius_wu
            } else {
                0
            }
        }
    }
}

fn is_urgent_explosive_threat<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    unit_idx: usize,
    unit_pos: (i32, i32),
) -> bool {
    let is_explosive = roles.unit_profile(world, unit_idx).role == UnitRole::Detonator
        || world
            .scavenged_item_action(unit_idx)
            .is_some_and(|action| explosive_carrier_blast_radius(action) > 0);
    is_explosive
        && snapshot.friendly_points.iter().any(|&(fp, _)| {
            distance2d(fp.0 - unit_pos.0, fp.1 - unit_pos.1) <= URGENT_EXPLOSIVE_THREAT_RANGE_WU
        })
}

fn objective_advance_goal(plan: Option<&StrategicPlan>) -> Option<((i32, i32), i32)> {
    match plan?.posture {
        StrategicPosture::ControlHill {
            hill_pos,
            capture_radius,
            ..
        }
        | StrategicPosture::CommitHill {
            hill_pos,
            capture_radius,
            ..
        } => Some((hill_pos, capture_radius)),
        StrategicPosture::StageOutsideHill {
            stage_pos,
            capture_radius,
            ..
        } => Some((stage_pos, capture_radius)),
        StrategicPosture::ControlTerritories {
            primary_flag,
            capture_radius,
            ..
        } => Some((primary_flag, capture_radius)),
        StrategicPosture::RallyFlags { primary_flag, .. } => {
            Some((primary_flag, KOTH_CAPTURE_RADIUS))
        }
        StrategicPosture::EscortStampede {
            goal_flag,
            capture_radius,
            ..
        } => Some((goal_flag, capture_radius)),
        _ => None,
    }
}

fn has_friendly_blocking_ranged_shot_view<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    shooter_idx: usize,
    shooter_pos: (i32, i32),
    target_pos: (i32, i32),
) -> bool {
    let abx = i64::from(target_pos.0 - shooter_pos.0);
    let aby = i64::from(target_pos.1 - shooter_pos.1);
    let ab_len = i64::from(distance2d(
        target_pos.0 - shooter_pos.0,
        target_pos.1 - shooter_pos.1,
    ));
    if ab_len <= WORLD_UNITS_PER_CELL as i64 {
        return false;
    }
    let max_ally_dist = (WORLD_UNITS_PER_CELL * 7) / 8;
    let corridor_half_width = 192;

    for idx in 0..world.unit_count() {
        if idx == shooter_idx {
            continue;
        }
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if !u.is_friendly_or_allied_present(world, bot_team) {
            continue;
        }
        let apx = u.position.0 - shooter_pos.0;
        let apy = u.position.1 - shooter_pos.1;
        let d_ally = distance2d(apx, apy);
        if d_ally <= 0 || d_ally > max_ally_dist {
            continue;
        }
        let dot = i64::from(apx) * abx + i64::from(apy) * aby;
        if dot <= 0 {
            continue;
        }
        let fwd = dot / ab_len;
        if fwd > 48
            && fwd < ab_len
            && point_to_segment_distance(u.position, shooter_pos, target_pos) <= corridor_half_width
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn handle_ranged_focus_fire<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    policy: &TacticalPolicyNet,
    focus_pos: (i32, i32),
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    strategic_plan: Option<&StrategicPlan>,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_ranged.is_empty() {
        return Vec::new();
    }
    let focused_ranged: Vec<usize> = snapshot
        .friendly_ranged
        .iter()
        .copied()
        .filter(|&idx| {
            world.unit(idx).is_some_and(|u| {
                !memory.is_unit_micro_moving(u.id, tick)
                    && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                        <= params.attention_radius_wu
            })
        })
        .collect();
    if focused_ranged.is_empty() {
        return Vec::new();
    }

    let ranged_center = unit_centerpoint(world, &focused_ranged);
    let ranged_z = world.sample_ground_z(ranged_center);
    let max_range = focused_ranged
        .iter()
        .map(|&idx| roles.unit_profile(world, idx).max_range)
        .max()
        .unwrap_or(8 * WORLD_UNITS_PER_CELL);
    let engage_window = max_range + 2 * WORLD_UNITS_PER_CELL;

    let prev_ranged_target = memory.last_ranged_target;
    let mut prev_target_alive_in_window = false;
    let mut prev_target_is_urgent = false;
    let mut best_target: Option<(i32, usize, bool)> = None;
    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let target_mods = world.unit_damage_modifiers(idx);
        let mut can_damage_count = 0i32;
        let mut mod_sum = 0i32;
        for &r_idx in &focused_ranged {
            let mask = roles.unit_profile(world, r_idx).primary_damage_mod_mask;
            let m = effective_damage_modifier(mask, &target_mods);
            if m > 0 {
                can_damage_count += 1;
                mod_sum += i32::from(m);
            }
        }
        if can_damage_count == 0 {
            continue;
        }
        let avg_dmg_mod = (mod_sum / focused_ranged.len().max(1) as i32) as i16;
        let dist = distance2d(
            enemy.position.0 - ranged_center.0,
            enemy.position.1 - ranged_center.1,
        );
        if dist > engage_window {
            continue;
        }
        if params.enable_ballistic_los {
            let enemy_z = enemy.z.max(world.sample_ground_z(enemy.position));
            if !world.has_clear_ballistic_los(
                ranged_center,
                ranged_z,
                enemy.position,
                enemy_z,
                false,
            ) {
                continue;
            }
        }
        let is_urgent = is_urgent_explosive_threat(world, roles, snapshot, idx, enemy.position);
        let is_prev_target = prev_ranged_target.is_some_and(|(last_id, _)| last_id == enemy.id);
        if is_prev_target {
            prev_target_alive_in_window = true;
            prev_target_is_urgent = is_urgent;
        }
        let enemy_profile = roles.unit_profile(world, idx);
        let is_explosive_carrier = world
            .scavenged_item_action(idx)
            .is_some_and(|action| explosive_carrier_blast_radius(action) > 0);
        let base_role_priority = match enemy_profile.role {
            UnitRole::Detonator => 2_000,
            UnitRole::ExplosiveArtillery => 1_200,
            UnitRole::HealerSupport => 900,
            UnitRole::RangedDirect => 600,
            UnitRole::MeleeVanguard => 200,
        };
        let role_priority = if is_explosive_carrier {
            base_role_priority.max(1_200)
        } else {
            base_role_priority
        };
        let low_hp_bonus = (100 - enemy.hp_percent()).clamp(0, 100) * 6;
        let in_range_bonus = if dist <= max_range { 400 } else { 0 };
        let prey_bonus = if world.game_type() == GAME_TYPE_HUNTING && enemy.is_prey {
            2_500
        } else {
            0
        };
        let objective_bonus = prey_bonus
            + enemy_vip_bonus(world, enemy.is_vip, 3_000)
            + enemy_ball_carrier_bonus(world, bot_team, enemy.position, 1_500);
        let heuristic_score = role_priority
            + objective_bonus
            + low_hp_bonus
            + in_range_bonus
            + damage_modifier_score_adjustment(avg_dmg_mod)
            - (dist / 8);
        let stickiness_bonus = if is_prev_target {
            RANGED_FOCUS_STICKINESS_BONUS
        } else {
            0
        };
        let urgent_bonus = if is_urgent {
            URGENT_EXPLOSIVE_THREAT_BONUS
        } else {
            0
        };
        let score = if params.use_learned_policy && params.policy_weight_pct > 0 {
            let w = params.policy_weight_pct.clamp(0, 100);
            let t_feats = extract_target_features_view(
                world,
                roles,
                ranged_center,
                ranged_z,
                max_range,
                false,
                idx,
            );
            let learned = policy.score_target(&t_feats);
            ((heuristic_score * (100 - w / 2)) / 100)
                + ((learned * 2 * w) / 100)
                + stickiness_bonus
                + urgent_bonus
        } else {
            heuristic_score + stickiness_bonus + urgent_bonus
        };
        if best_target.is_none_or(|(b, _, _)| score > b) {
            best_target = Some((score, idx, is_urgent));
        }
    }

    let Some((_, target_idx, target_is_urgent)) = best_target else {
        return Vec::new();
    };
    let Some(target) = world.unit(target_idx) else {
        return Vec::new();
    };
    let target_pos = target.position;
    let target_z = target.z.max(world.sample_ground_z(target_pos));
    let target_id = target.id;
    if let Some((last_id, last_tick)) = memory.last_ranged_target {
        let elapsed = tick.saturating_sub(last_tick);
        if last_id == target_id && elapsed < RANGED_FOCUS_SAME_TARGET_COOLDOWN_TICKS {
            return Vec::new();
        }
        let urgent_override = target_is_urgent && !prev_target_is_urgent;
        if last_id != target_id
            && prev_target_alive_in_window
            && elapsed < RANGED_FOCUS_SWITCH_COOLDOWN_TICKS
            && !urgent_override
        {
            return Vec::new();
        }
    }

    let target_mods = world.unit_damage_modifiers(target_idx);
    let obj_goal = objective_advance_goal(strategic_plan);
    let attackers: Vec<u16> = focused_ranged
        .into_iter()
        .filter_map(|idx| {
            let u = world.unit(idx)?;
            if u.in_melee_swing {
                return None;
            }
            let profile = roles.unit_profile(world, idx);
            let mask = profile.primary_damage_mod_mask;
            if effective_damage_modifier(mask, &target_mods) <= 0 {
                return None;
            }
            let unit_dist = distance2d(target_pos.0 - u.position.0, target_pos.1 - u.position.1);
            let allowed_range = if target_is_urgent {
                profile.max_range + WORLD_UNITS_PER_CELL
            } else {
                profile.max_range
            };
            if unit_dist > allowed_range {
                return None;
            }
            if !target_is_urgent && let Some((obj_pos, obj_radius)) = obj_goal {
                let unit_obj_dist = distance2d(u.position.0 - obj_pos.0, u.position.1 - obj_pos.1);
                let target_obj_dist =
                    distance2d(target_pos.0 - obj_pos.0, target_pos.1 - obj_pos.1);
                let comfortable_range =
                    ((profile.max_range * 2) / 3).min(12 * WORLD_UNITS_PER_CELL);
                if unit_obj_dist > obj_radius + 8 * WORLD_UNITS_PER_CELL
                    && target_obj_dist > obj_radius + 6 * WORLD_UNITS_PER_CELL
                    && unit_dist > comfortable_range
                {
                    return None;
                }
            }
            if has_friendly_blocking_ranged_shot_view(world, bot_team, idx, u.position, target_pos)
            {
                return None;
            }
            if u.has_target_order {
                if u.target_slot == Some(target_idx) {
                    return None;
                }
                if let Some(cur_slot) = u.target_slot
                    && let Some(cur_enemy) = world.unit(cur_slot)
                    && cur_enemy.is_enemy_perceivable(world, bot_team)
                    && distance2d(
                        cur_enemy.position.0 - u.position.0,
                        cur_enemy.position.1 - u.position.1,
                    ) <= profile.max_range + WORLD_UNITS_PER_CELL
                    && !(target_is_urgent
                        && !is_urgent_explosive_threat(
                            world,
                            roles,
                            snapshot,
                            cur_slot,
                            cur_enemy.position,
                        ))
                {
                    return None;
                }
            }
            if params.enable_ballistic_los {
                let sz = u.z.max(world.sample_ground_z(u.position));
                if !world.has_clear_ballistic_los(u.position, sz, target_pos, target_z, false) {
                    return None;
                }
            }
            Some(u.id)
        })
        .collect();
    if attackers.is_empty() {
        return Vec::new();
    }

    if let Some(pkt) = encoder.encode_target(bot_net_id, 0, &attackers, &[target_id]) {
        memory.last_ranged_target = Some((target_id, tick));
        return vec![pkt];
    }
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn handle_melee_assault_focus<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    policy: &TacticalPolicyNet,
    focus_pos: (i32, i32),
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_vanguard.is_empty() {
        return Vec::new();
    }
    if let Some((_, last_tick)) = memory.last_melee_target
        && tick.saturating_sub(last_tick) < MELEE_POUNCE_GLOBAL_COOLDOWN_TICKS
    {
        return Vec::new();
    }
    let ready_melee: Vec<usize> = snapshot
        .friendly_vanguard
        .iter()
        .copied()
        .filter(|&idx| {
            let Some(u) = world.unit(idx) else {
                return false;
            };
            if memory.is_unit_micro_moving(u.id, tick)
                || distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                    > params.attention_radius_wu
            {
                return false;
            }
            if u.in_melee_swing || (world.game_type() == GAME_TYPE_ASSASSIN && u.is_vip) {
                return false;
            }
            if u.has_target_order
                && let Some(t) = u.target_slot
                && let Some(tu) = world.unit(t)
                && tu.is_enemy_perceivable(world, bot_team)
            {
                let mask = roles.unit_profile(world, idx).primary_damage_mod_mask;
                let cur_mod = effective_damage_modifier(mask, &world.unit_damage_modifiers(t));
                let d = distance2d(tu.position.0 - u.position.0, tu.position.1 - u.position.1);
                if cur_mod > 0 && d <= 4 * WORLD_UNITS_PER_CELL {
                    return false;
                }
            }
            true
        })
        .collect();
    if ready_melee.is_empty() {
        return Vec::new();
    }

    let melee_center = unit_centerpoint(world, &ready_melee);
    let melee_z = world.sample_ground_z(melee_center);
    let pounce_window = 5 * WORLD_UNITS_PER_CELL + 256;
    let explosive_hazards: Vec<FlightHazard> = (0..world.flight_count())
        .filter_map(|idx| world.flight(idx))
        .filter(|proj| proj.explosive_blast_radius.is_some())
        .filter_map(|proj| inspect_flight_hazard(world, &proj))
        .collect();
    let mut best_target: Option<(i32, usize)> = None;
    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let target_mods = world.unit_damage_modifiers(idx);
        let mut can_damage_count = 0i32;
        let mut mod_sum = 0i32;
        for &m_idx in &ready_melee {
            let mask = roles.unit_profile(world, m_idx).primary_damage_mod_mask;
            let m = effective_damage_modifier(mask, &target_mods);
            if m > 0 {
                can_damage_count += 1;
                mod_sum += i32::from(m);
            }
        }
        if can_damage_count == 0 {
            continue;
        }
        let avg_dmg_mod = (mod_sum / ready_melee.len().max(1) as i32) as i16;
        let ep = roles.unit_profile(world, idx);
        if ep.role == UnitRole::Detonator {
            continue;
        }
        if point_in_any_hazard(enemy.position, &explosive_hazards) {
            continue;
        }
        let dist = distance2d(
            enemy.position.0 - melee_center.0,
            enemy.position.1 - melee_center.1,
        );
        if dist > pounce_window {
            continue;
        }
        let local_enemy_value =
            local_enemy_value_near(snapshot, enemy.position, 8 * WORLD_UNITS_PER_CELL);
        let any_safe_attacker = ready_melee.iter().any(|&m_idx| {
            world.unit(m_idx).is_some_and(|u| {
                !is_isolated_melee_suicide(u.position, enemy.position, local_enemy_value, snapshot)
            })
        });
        if !any_safe_attacker {
            continue;
        }
        let prey_bonus = if world.game_type() == GAME_TYPE_HUNTING && enemy.is_prey {
            2_000
        } else {
            0
        };
        let objective_bonus = prey_bonus
            + enemy_vip_bonus(world, enemy.is_vip, 2_500)
            + enemy_ball_carrier_bonus(world, bot_team, enemy.position, 1_200);
        if ep.role == UnitRole::MeleeVanguard && objective_bonus == 0 {
            if enemy.hp_percent() > 40 {
                continue;
            }
            let in_melee_ball = (0..world.unit_count()).any(|other_idx| {
                other_idx != idx
                    && world.unit(other_idx).is_some_and(|other| {
                        other.is_enemy_perceivable(world, bot_team)
                            && roles.unit_profile(world, other_idx).role == UnitRole::MeleeVanguard
                            && distance2d(
                                other.position.0 - enemy.position.0,
                                other.position.1 - enemy.position.1,
                            ) <= 3 * WORLD_UNITS_PER_CELL
                    })
            });
            if in_melee_ball {
                continue;
            }
        }
        let role_bonus = match ep.role {
            UnitRole::ExplosiveArtillery => 1_400,
            UnitRole::HealerSupport => 1_100,
            UnitRole::RangedDirect => 850,
            UnitRole::MeleeVanguard => 250,
            UnitRole::Detonator => -5_000,
        } + objective_bonus;
        let wounded_bonus = (100 - enemy.hp_percent()).clamp(0, 100) * 5;
        let heuristic_score =
            role_bonus + wounded_bonus + damage_modifier_score_adjustment(avg_dmg_mod) - (dist / 4);
        let score = if params.use_learned_policy && params.policy_weight_pct > 0 {
            let w = params.policy_weight_pct.clamp(0, 100);
            let t_feats = extract_target_features_view(
                world,
                roles,
                melee_center,
                melee_z,
                pounce_window,
                false,
                idx,
            );
            let learned = policy.score_target(&t_feats);
            ((heuristic_score * (100 - w / 2)) / 100) + ((learned * w) / 100)
        } else {
            heuristic_score
        };
        if best_target.is_none_or(|(b, _)| score > b) {
            best_target = Some((score, idx));
        }
    }

    let Some((_, target_idx)) = best_target else {
        return Vec::new();
    };
    let Some(target) = world.unit(target_idx) else {
        return Vec::new();
    };
    let target_id = target.id;
    if let Some((last_id, last_tick)) = memory.last_melee_target
        && last_id == target_id
        && tick.saturating_sub(last_tick) < MELEE_POUNCE_SAME_TARGET_COOLDOWN_TICKS
    {
        return Vec::new();
    }

    let target_pos = target.position;
    let target_role = roles.unit_profile(world, target_idx).role;
    let target_is_high_value = matches!(
        target_role,
        UnitRole::ExplosiveArtillery | UnitRole::HealerSupport
    ) || (world.game_type() == GAME_TYPE_HUNTING && target.is_prey)
        || enemy_vip_bonus(world, target.is_vip, 1) > 0
        || enemy_ball_carrier_bonus(world, bot_team, target_pos, 1) > 0;
    let max_attackers = if target_is_high_value { 3 } else { 2 };
    let target_mods = world.unit_damage_modifiers(target_idx);
    let local_enemy_value = local_enemy_value_near(snapshot, target_pos, 8 * WORLD_UNITS_PER_CELL);
    let mut ranked_attackers: Vec<(i32, u16)> = ready_melee
        .into_iter()
        .filter_map(|idx| {
            let u = world.unit(idx)?;
            let mask = roles.unit_profile(world, idx).primary_damage_mod_mask;
            if effective_damage_modifier(mask, &target_mods) <= 0 {
                return None;
            }
            let d = distance2d(u.position.0 - target_pos.0, u.position.1 - target_pos.1);
            if d > 6 * WORLD_UNITS_PER_CELL {
                return None;
            }
            if is_isolated_melee_suicide(u.position, target_pos, local_enemy_value, snapshot) {
                return None;
            }
            if segment_hits_any_hazard(u.position, target_pos, &explosive_hazards) {
                return None;
            }
            Some((d, u.id))
        })
        .collect();
    ranked_attackers.sort_by_key(|&(d, id)| (d, id));
    let attackers: Vec<u16> = ranked_attackers
        .into_iter()
        .take(max_attackers)
        .map(|(_, id)| id)
        .collect();
    if attackers.is_empty() {
        return Vec::new();
    }

    if let Some(pkt) = encoder.encode_target(bot_net_id, 0, &attackers, &[target_id]) {
        memory.last_melee_target = Some((target_id, tick));
        return vec![pkt];
    }
    Vec::new()
}

fn local_enemy_value_near(snapshot: &WorldSnapshot, pos: (i32, i32), radius_wu: i32) -> i32 {
    snapshot
        .enemy_points
        .iter()
        .filter(|&&(epos, _)| distance2d(epos.0 - pos.0, epos.1 - pos.1) <= radius_wu)
        .map(|&(_, val)| val)
        .fold(0i32, i32::saturating_add)
}

fn is_isolated_melee_suicide(
    unit_pos: (i32, i32),
    target_pos: (i32, i32),
    local_enemy_value: i32,
    snapshot: &WorldSnapshot,
) -> bool {
    const SELF_DEFENSE_RANGE_WU: i32 = 3 * WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL / 2);
    const LOCAL_FORCE_RADIUS_WU: i32 = 8 * WORLD_UNITS_PER_CELL;
    if distance2d(unit_pos.0 - target_pos.0, unit_pos.1 - target_pos.1) <= SELF_DEFENSE_RANGE_WU {
        return false;
    }
    let local_friendly_value: i32 = snapshot
        .friendly_points
        .iter()
        .filter(|&&(fpos, _)| {
            distance2d(fpos.0 - unit_pos.0, fpos.1 - unit_pos.1) <= LOCAL_FORCE_RADIUS_WU
                || distance2d(fpos.0 - target_pos.0, fpos.1 - target_pos.1) <= LOCAL_FORCE_RADIUS_WU
        })
        .map(|&(_, val)| val)
        .fold(0i32, i32::saturating_add);
    local_enemy_value > local_friendly_value.saturating_mul(2)
        && snapshot.our_value > local_friendly_value.saturating_mul(2)
}

#[derive(Debug, Clone, Copy)]
struct FlightHazard {
    key: i32,
    start: (i32, i32),
    low_corridor_start: (i32, i32),
    impact: (i32, i32),
    velocity: (i32, i32),
    radius: i32,
    corridor_radius: i32,
    countdown: i32,
    is_explosive: bool,
    is_stationary_explosive: bool,
    enemy_owned: bool,
}

fn point_in_any_hazard(pos: (i32, i32), hazards: &[FlightHazard]) -> bool {
    hazards.iter().any(|fh| {
        distance2d(pos.0 - fh.impact.0, pos.1 - fh.impact.1) <= fh.radius
            || (fh.corridor_radius > 0
                && point_to_segment_distance(pos, fh.low_corridor_start, fh.impact)
                    <= fh.corridor_radius)
    })
}

fn segment_hits_any_hazard(a: (i32, i32), b: (i32, i32), hazards: &[FlightHazard]) -> bool {
    hazards
        .iter()
        .any(|fh| point_to_segment_distance(fh.impact, a, b) <= fh.radius)
}

#[allow(clippy::too_many_arguments)]
fn handle_hazard_evasion<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    rng: &mut BotRng,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 {
        return Vec::new();
    }
    let mut point_hazards: Vec<((i32, i32), i32)> = Vec::new();
    let mut flight_hazards: Vec<FlightHazard> = Vec::new();

    if params.juke_chance_pct > 0 {
        for idx in 0..world.unit_count() {
            let Some(u) = world.unit(idx) else {
                continue;
            };
            if !u.is_enemy_perceivable(world, bot_team) {
                continue;
            }
            let profile = roles.unit_profile(world, idx);
            if profile.role == UnitRole::Detonator {
                point_hazards.push((u.position, DETONATOR_EVADE_RADIUS_WU));
            } else if let Some(action) = world.scavenged_item_action(idx) {
                let blast_radius_wu = explosive_carrier_blast_radius(action);
                if blast_radius_wu > 0 {
                    point_hazards.push((
                        u.position,
                        (blast_radius_wu + 2 * WORLD_UNITS_PER_CELL).max(DETONATOR_EVADE_RADIUS_WU),
                    ));
                }
            }
        }

        let min_flight_age = params.reaction_delay_ticks.max(0) as u32;
        for idx in 0..world.flight_count() {
            let Some(proj) = world.flight(idx) else {
                continue;
            };
            let Some(mut fh) = inspect_flight_hazard(world, &proj) else {
                continue;
            };
            if !fh.is_stationary_explosive {
                let first_seen = memory
                    .first_seen_flight_tick
                    .get(&proj.tracking_key)
                    .copied()
                    .unwrap_or(tick);
                if tick.saturating_sub(first_seen) < min_flight_age {
                    continue;
                }
            }
            fh.key = proj.tracking_key;
            fh.enemy_owned = proj
                .owner_team
                .is_some_and(|t| t != bot_team && !world.teams_are_allied(bot_team, t));
            flight_hazards.push(fh);
        }
    }

    if point_hazards.is_empty() && flight_hazards.is_empty() {
        return Vec::new();
    }

    let pickable_items = if flight_hazards.iter().any(|fh| fh.is_stationary_explosive) {
        world.pickable_items()
    } else {
        Vec::new()
    };

    let friendly_non_detonators = snapshot
        .friendly_vanguard
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_artillery.iter())
        .chain(snapshot.friendly_healers.iter())
        .chain(snapshot.friendly_vips.iter())
        .copied();

    let mut threatened_by_flight: Vec<usize> = Vec::new();
    let mut primary_flight: Option<FlightHazard> = None;
    let mut threatened_by_point: Vec<usize> = Vec::new();
    let mut primary_point_pos = (0, 0);

    for f_idx in friendly_non_detonators {
        let Some(u) = world.unit(f_idx) else {
            continue;
        };
        let id = u.id;
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        if tick < memory.evasion_until.get(&id).copied().unwrap_or(0) {
            continue;
        }
        let locked_in_swordfight = u.in_melee_swing
            && snapshot.enemy_points.iter().any(|&(ep, _)| {
                distance2d(ep.0 - u.position.0, ep.1 - u.position.1)
                    <= WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL * 3) / 4
            });
        let engaged_melee = snapshot.friendly_vanguard.contains(&f_idx)
            && (u.in_melee_swing
                || snapshot.enemy_points.iter().any(|&(ep, _)| {
                    distance2d(ep.0 - u.position.0, ep.1 - u.position.1) <= ENGAGED_MELEE_RANGE_WU
                }));

        let mut hit_flight = None;
        for fh in &flight_hazards {
            if (u.in_melee_swing || locked_in_swordfight) && !fh.is_explosive {
                continue;
            }
            if engaged_melee && fh.is_explosive {
                continue;
            }
            if fh.is_stationary_explosive && fh.countdown <= 0 && !fh.enemy_owned {
                if memory.is_unit_picking_up_near(id, fh.impact, tick) {
                    continue;
                }
                let is_harmless_pickable = pickable_items.iter().any(|item| {
                    distance2d(item.position.0 - fh.impact.0, item.position.1 - fh.impact.1)
                        <= WORLD_UNITS_PER_CELL / 2
                        && world.can_unit_pick_up(f_idx, item)
                });
                if is_harmless_pickable {
                    continue;
                }
            }
            let in_impact =
                distance2d(u.position.0 - fh.impact.0, u.position.1 - fh.impact.1) <= fh.radius;
            let in_corridor = fh.corridor_radius > 0
                && point_to_segment_distance(u.position, fh.low_corridor_start, fh.impact)
                    <= fh.corridor_radius;
            if in_impact || in_corridor {
                let will_juke = if params.juke_chance_pct >= 100 || fh.is_stationary_explosive {
                    true
                } else {
                    *memory
                        .flight_juke_rolls
                        .entry((id, fh.key))
                        .or_insert_with(|| rng.next_range(0, 100) < params.juke_chance_pct)
                };
                if will_juke {
                    hit_flight = Some(*fh);
                    break;
                }
            }
        }

        if let Some(fh) = hit_flight {
            if primary_flight.is_none() {
                primary_flight = Some(fh);
            }
            threatened_by_flight.push(f_idx);
            continue;
        }

        for &(hpos, hrad) in &point_hazards {
            if distance2d(u.position.0 - hpos.0, u.position.1 - hpos.1) <= hrad {
                if threatened_by_point.is_empty() {
                    primary_point_pos = hpos;
                }
                threatened_by_point.push(f_idx);
                break;
            }
        }
    }

    if let Some(fh) = primary_flight
        && !threatened_by_flight.is_empty()
    {
        let ids: Vec<u16> = threatened_by_flight
            .iter()
            .filter_map(|&idx| world.unit(idx).map(|u| u.id))
            .collect();

        if fh.is_explosive && ids.len() >= 3 {
            if let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SCATTER, &ids) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + SCATTER_EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        } else if fh.velocity.0 != 0 || fh.velocity.1 != 0 {
            let group_center = unit_centerpoint(world, &threatened_by_flight);
            let Some(juke_dest) = choose_perpendicular_juke_point(
                terrain,
                group_center,
                fh.velocity,
                fh.impact,
                fh.is_explosive,
                params.juke_step_wu,
                &threatened_by_flight,
                world,
                snapshot,
            ) else {
                return Vec::new();
            };
            let form = (ids.len() >= 2).then_some(FORMATION_LOOSE_LINE);
            if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[juke_dest], form, None) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        } else if fh.is_stationary_explosive {
            let group_center = unit_centerpoint(world, &threatened_by_flight);
            let step = params.juke_step_wu.max(fh.radius + WORLD_UNITS_PER_CELL);
            let escape = radial_step_away(group_center, fh.impact, step);
            let form = (ids.len() >= 2).then_some(FORMATION_LOOSE_LINE);
            if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[escape], form, None) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        } else if ids.len() >= 2 {
            if let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SCATTER, &ids) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + SCATTER_EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        } else if let Some(u0) = world.unit(threatened_by_flight[0]) {
            let fallback = radial_step_away(u0.position, fh.impact, params.juke_step_wu);
            if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[fallback], None, None) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        }
    }

    if !threatened_by_point.is_empty() {
        let ids: Vec<u16> = threatened_by_point
            .iter()
            .filter_map(|&idx| world.unit(idx).map(|u| u.id))
            .collect();

        if ids.len() >= 2 {
            if let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SCATTER, &ids) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + SCATTER_EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        } else if let Some(u0) = world.unit(threatened_by_point[0]) {
            let fallback =
                radial_step_away(u0.position, primary_point_pos, 4 * WORLD_UNITS_PER_CELL);
            if let Some(pkt) = encoder.encode_movement(bot_net_id, &ids, &[fallback], None, None) {
                for &id in &ids {
                    memory
                        .evasion_until
                        .insert(id, tick + EVASION_COOLDOWN_TICKS);
                    memory
                        .evasion_move_until
                        .insert(id, tick + EVASION_MOVE_PROTECT_TICKS);
                }
                return vec![pkt];
            }
        }
    }

    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn choose_perpendicular_juke_point<W: BotWorldView + ?Sized>(
    terrain: &TerrainGrid,
    origin: (i32, i32),
    velocity: (i32, i32),
    impact: (i32, i32),
    is_explosive: bool,
    step_wu: i32,
    threatened_indices: &[usize],
    world: &W,
    snapshot: &WorldSnapshot,
) -> Option<(i32, i32)> {
    let step = step_wu.max(2 * WORLD_UNITS_PER_CELL);
    let vlen = distance2d(velocity.0, velocity.1).max(1);
    let perp_x = ((-i64::from(velocity.1) * i64::from(step)) / i64::from(vlen)) as i32;
    let perp_y = ((i64::from(velocity.0) * i64::from(step)) / i64::from(vlen)) as i32;

    let left = (origin.0 + perp_x, origin.1 + perp_y);
    let right = (origin.0 - perp_x, origin.1 - perp_y);
    let away = radial_step_away(origin, impact, step);
    let away_dx = away.0 - origin.0;
    let away_dy = away.1 - origin.1;
    let diag_left = (
        origin.0 + ((away_dx + perp_x) * 7) / 10,
        origin.1 + ((away_dy + perp_y) * 7) / 10,
    );
    let diag_right = (
        origin.0 + ((away_dx - perp_x) * 7) / 10,
        origin.1 + ((away_dy - perp_y) * 7) / 10,
    );

    let cur_dist_impact = distance2d(origin.0 - impact.0, origin.1 - impact.1);
    let threatened_positions: Vec<(i32, i32)> = threatened_indices
        .iter()
        .filter_map(|&idx| world.unit(idx).map(|u| u.position))
        .collect();

    let pick_best = |candidates: &[(i32, i32)]| -> Option<(i32, i32)> {
        let mut best: Option<(i64, (i32, i32))> = None;
        for &cand in candidates {
            let cand_dist_impact = distance2d(cand.0 - impact.0, cand.1 - impact.1);
            if is_explosive && cand_dist_impact <= cur_dist_impact {
                continue;
            }
            let tile = terrain.tile_at_world(cand.0, cand.1);
            if is_explosive && (!tile.is_walkable() || tile.media == MediaDepth::Deep) {
                continue;
            }
            let walk_score = if tile.is_walkable() { 0i64 } else { -20_000 };
            let media_score = match tile.media {
                MediaDepth::Dry => 600i64,
                MediaDepth::Shallow => -600,
                MediaDepth::Deep => -10_000,
            };
            let path_clip_penalty = if is_explosive
                && cur_dist_impact > 0
                && point_to_segment_distance(impact, origin, cand)
                    < cur_dist_impact.saturating_sub(WORLD_UNITS_PER_CELL / 4)
            {
                10_000i64
            } else {
                0
            };
            let mut ally_crowd_penalty = 0i64;
            for &(fpos, fval) in &snapshot.friendly_points {
                if threatened_positions.contains(&fpos) {
                    continue;
                }
                let d = distance2d(cand.0 - fpos.0, cand.1 - fpos.1);
                if d < 3 * WORLD_UNITS_PER_CELL {
                    ally_crowd_penalty += i64::from(fval) / 2;
                }
            }
            let score = walk_score + media_score + i64::from(cand_dist_impact)
                - path_clip_penalty
                - ally_crowd_penalty;
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, cand));
            }
        }
        best.map(|(_, pos)| pos)
    };

    if let Some(pos) = pick_best(&[left, right]) {
        return Some(pos);
    }
    if is_explosive {
        return pick_best(&[away, diag_left, diag_right]);
    }
    None
}

fn radial_step_away(pos: (i32, i32), hazard: (i32, i32), step_wu: i32) -> (i32, i32) {
    let dx = pos.0 - hazard.0;
    let dy = pos.1 - hazard.1;
    let len = distance2d(dx, dy).max(1);
    let dist = step_wu.max(2 * WORLD_UNITS_PER_CELL);
    if dx == 0 && dy == 0 {
        (pos.0 + dist, pos.1)
    } else {
        (
            pos.0 + ((i64::from(dx) * i64::from(dist)) / i64::from(len)) as i32,
            pos.1 + ((i64::from(dy) * i64::from(dist)) / i64::from(len)) as i32,
        )
    }
}

fn point_to_segment_distance(p: (i32, i32), a: (i32, i32), b: (i32, i32)) -> i32 {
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
}

fn inspect_flight_hazard<W: BotWorldView + ?Sized>(
    world: &W,
    proj: &ProjectileFlightView,
) -> Option<FlightHazard> {
    let (danger_radius, corridor_radius, is_explosive) =
        if let Some(blast) = proj.explosive_blast_radius {
            if proj.media_extinguished && world.is_point_wet_for_explosives(proj.position) {
                return None;
            }
            let rad = blast.max(2 * WORLD_UNITS_PER_CELL) + WORLD_UNITS_PER_CELL;
            (rad, blast.max(2 * WORLD_UNITS_PER_CELL), true)
        } else if proj.is_high_damage_linear {
            let rad = WORLD_UNITS_PER_CELL + (WORLD_UNITS_PER_CELL / 2);
            (rad, WORLD_UNITS_PER_CELL + 128, false)
        } else {
            return None;
        };

    let (vx, vy, mut vz) = proj.velocity;
    let stationary = vx == 0 && vy == 0 && vz == 0;
    if !is_explosive && distance2d(vx, vy) >= FAST_UNDODGEABLE_LINEAR_SPEED_WU {
        return None;
    }
    if proj.at_rest || stationary {
        if !is_explosive && proj.countdown <= 0 {
            return None;
        }
        let start = proj.position;
        return Some(FlightHazard {
            key: 0,
            start,
            low_corridor_start: start,
            impact: start,
            velocity: (0, 0),
            radius: danger_radius,
            corridor_radius: 0,
            countdown: proj.countdown,
            is_explosive,
            is_stationary_explosive: is_explosive,
            enemy_owned: false,
        });
    }

    let start = proj.position;
    let mut x = start.0;
    let mut y = start.1;
    let mut z = proj.z;
    let gravity = if proj.gravity == 0 { -2 } else { proj.gravity };
    let mut low_corridor_start: Option<(i32, i32)> = None;
    if z - world.sample_ground_z(start) <= 260 {
        low_corridor_start = Some(start);
    }

    let mut hit_ground = false;
    for _ in 0..50 {
        x = x.saturating_add(vx);
        y = y.saturating_add(vy);
        vz = vz.saturating_add(gravity);
        z = z.saturating_add(vz);
        let gz = world.sample_ground_z((x, y));
        if low_corridor_start.is_none() && z - gz <= 260 {
            low_corridor_start = Some((x, y));
        }
        if z <= gz {
            hit_ground = true;
            break;
        }
    }

    if is_explosive && hit_ground && (vx != 0 || vy != 0) {
        let mut rvx = vx;
        let mut rvy = vy;
        let roll_ticks = if proj.countdown > 0 {
            proj.countdown.min(24)
        } else {
            8
        };
        for _ in 0..roll_ticks {
            rvx = (rvx * 7) / 8;
            rvy = (rvy * 7) / 8;
            if rvx == 0 && rvy == 0 {
                break;
            }
            x = x.saturating_add(rvx);
            y = y.saturating_add(rvy);
            if proj.media_extinguished && world.is_point_wet_for_explosives((x, y)) {
                break;
            }
        }
    }

    let impact = (x, y);
    Some(FlightHazard {
        key: 0,
        start,
        low_corridor_start: low_corridor_start.unwrap_or(impact),
        impact,
        velocity: (vx, vy),
        radius: danger_radius,
        corridor_radius,
        countdown: proj.countdown,
        is_explosive,
        is_stationary_explosive: false,
        enemy_owned: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_wight_pop_opening<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    rng: &mut BotRng,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if memory.wight_pop.completed || memory.wight_pop.rolled == Some(false) {
        return Vec::new();
    }

    let tps = world.ticks_per_second().max(1);
    let opening_elapsed = tick.saturating_sub(world.planning_time());
    if opening_elapsed > WIGHT_POP_OPENING_SECS * tps {
        memory.wight_pop.active = None;
        memory.wight_pop.completed = true;
        return Vec::new();
    }

    let enemy_near =
        |pos: (i32, i32)| -> bool {
            snapshot.enemy_points.iter().any(|&(ep, _)| {
                distance2d(ep.0 - pos.0, ep.1 - pos.1) <= WIGHT_POP_ENEMY_ABORT_DIST_WU
            }) || (0..world.unit_count()).any(|idx| {
                world.unit(idx).is_some_and(|u| {
                    u.is_enemy_perceivable(world, bot_team)
                        && distance2d(u.position.0 - pos.0, u.position.1 - pos.1)
                            <= WIGHT_POP_ENEMY_ABORT_DIST_WU
                })
            })
        };

    if memory.wight_pop.active.is_none() {
        if snapshot.friendly_detonators.is_empty() || snapshot.friendly_healers.is_empty() {
            return Vec::new();
        }

        let ready_healers: Vec<(usize, u16, (i32, i32))> = snapshot
            .friendly_healers
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                let action = world.healer_action(idx)?;
                match action {
                    HealerAction::Ready { untargeted: false }
                    | HealerAction::EquipInventorySlot { .. } => Some((idx, u.id, u.position)),
                    HealerAction::Ready { untargeted: true } => None,
                }
            })
            .collect();
        if ready_healers.is_empty() {
            return Vec::new();
        }

        let undead_wights: Vec<(usize, u16, (i32, i32))> = snapshot
            .friendly_detonators
            .iter()
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                let p = roles.unit_profile(world, idx);
                (p.role == UnitRole::Detonator && p.is_undead).then_some((idx, u.id, u.position))
            })
            .collect();
        if undead_wights.is_empty() {
            return Vec::new();
        }

        let all_carriers: Vec<(usize, u16, (i32, i32))> = snapshot
            .friendly_vanguard
            .iter()
            .chain(snapshot.friendly_ranged.iter())
            .copied()
            .filter_map(|idx| {
                let u = world.unit(idx)?;
                let p = roles.unit_profile(world, idx);
                p.can_throw_carried.then_some((idx, u.id, u.position))
            })
            .collect();
        if all_carriers.is_empty() {
            return Vec::new();
        }

        let Some(&(wight_idx, wight_id, wight_pos)) =
            undead_wights.iter().min_by_key(|&&(_, wid, wpos)| {
                let min_h = ready_healers
                    .iter()
                    .map(|&(_, _, hpos)| distance2d(wpos.0 - hpos.0, wpos.1 - hpos.1))
                    .min()
                    .unwrap_or(i32::MAX);
                (min_h, wid)
            })
        else {
            return Vec::new();
        };
        let _ = wight_idx;

        if enemy_near(wight_pos) {
            memory.wight_pop.completed = true;
            return Vec::new();
        }

        let rolled = match memory.wight_pop.rolled {
            Some(v) => v,
            None => {
                let v = rng.next_range(0, 100) < 50;
                memory.wight_pop.rolled = Some(v);
                v
            }
        };
        if !rolled {
            memory.wight_pop.completed = true;
            return Vec::new();
        }

        let Some(&(_, healer_id, _)) = ready_healers.iter().min_by_key(|&&(_, hid, hpos)| {
            (distance2d(wight_pos.0 - hpos.0, wight_pos.1 - hpos.1), hid)
        }) else {
            return Vec::new();
        };

        let mut nearby_carriers: Vec<(i32, u16)> = all_carriers
            .iter()
            .filter_map(|&(_, cid, cpos)| {
                let d = distance2d(wight_pos.0 - cpos.0, wight_pos.1 - cpos.1);
                (d <= WIGHT_POP_CARRIER_MAX_RECRUIT_DIST_WU).then_some((d, cid))
            })
            .collect();
        if nearby_carriers.is_empty() {
            nearby_carriers = all_carriers
                .iter()
                .map(|&(_, cid, cpos)| {
                    (distance2d(wight_pos.0 - cpos.0, wight_pos.1 - cpos.1), cid)
                })
                .collect();
        }
        nearby_carriers.sort_unstable();
        let carrier_ids: Vec<u16> = nearby_carriers
            .into_iter()
            .take(WIGHT_POP_MAX_CARRIERS)
            .map(|(_, cid)| cid)
            .collect();

        memory.wight_pop.active = Some(ActiveWightPop {
            wight_id,
            healer_id,
            carrier_ids,
            pop_pos: wight_pos,
            popped_at_tick: None,
            carriers_staged_until: 0,
        });
    }

    let Some(mut state) = memory.wight_pop.active.clone() else {
        return Vec::new();
    };

    let live_wight = snapshot
        .friendly_detonators
        .iter()
        .copied()
        .find_map(|idx| {
            let u = world.unit(idx)?;
            (u.id == state.wight_id).then_some((idx, u))
        });

    if let Some((_, wight)) = live_wight {
        state.pop_pos = wight.position;
    }

    if enemy_near(state.pop_pos) {
        memory.wight_pop.active = None;
        memory.wight_pop.completed = true;
        return Vec::new();
    }

    let mut out = Vec::new();

    if let Some((wight_idx, wight)) = live_wight {
        let live_healer = snapshot.friendly_healers.iter().copied().find_map(|idx| {
            let u = world.unit(idx)?;
            (u.id == state.healer_id).then_some((idx, u))
        });
        let Some((healer_idx, healer)) = live_healer else {
            memory.wight_pop.active = None;
            memory.wight_pop.completed = true;
            return Vec::new();
        };

        let Some(action) = world.healer_action(healer_idx) else {
            memory.wight_pop.active = None;
            memory.wight_pop.completed = true;
            return Vec::new();
        };

        if out.len() < budget_left
            && tick >= memory.special_until.get(&healer.id).copied().unwrap_or(0)
            && !(healer.has_target_order && healer.target_slot == Some(wight_idx))
        {
            match action {
                HealerAction::EquipInventorySlot {
                    projectile_def_index,
                    slot,
                } => {
                    if projectile_def_index >= 0
                        && let Some(pkt) = encoder.encode_inventory(
                            bot_net_id,
                            projectile_def_index,
                            slot,
                            &[healer.id],
                        )
                    {
                        memory.special_until.insert(healer.id, tick + 10);
                        out.push(pkt);
                    }
                }
                HealerAction::Ready { untargeted: false } => {
                    if let Some(pkt) = encoder.encode_target(
                        bot_net_id,
                        TARGET_FLAG_SPECIAL,
                        &[healer.id],
                        &[wight.id],
                    ) {
                        memory
                            .special_until
                            .insert(healer.id, tick + SPECIAL_COOLDOWN_TICKS);
                        memory
                            .special_order_protect_until
                            .insert(healer.id, tick + SPECIAL_ORDER_PROTECT_TICKS);
                        out.push(pkt);
                    }
                }
                HealerAction::Ready { untargeted: true } => {
                    memory.wight_pop.active = None;
                    memory.wight_pop.completed = true;
                    return Vec::new();
                }
            }
        }

        if out.len() < budget_left && tick >= state.carriers_staged_until {
            let far_carriers: Vec<u16> = snapshot
                .friendly_vanguard
                .iter()
                .chain(snapshot.friendly_ranged.iter())
                .copied()
                .filter_map(|idx| {
                    let u = world.unit(idx)?;
                    if !state.carrier_ids.contains(&u.id) || memory.is_unit_micro_moving(u.id, tick)
                    {
                        return None;
                    }
                    let d = distance2d(
                        u.position.0 - wight.position.0,
                        u.position.1 - wight.position.1,
                    );
                    (d > WIGHT_POP_CARRIER_STAGE_DIST_WU).then_some(u.id)
                })
                .collect();
            if !far_carriers.is_empty()
                && let Some(pkt) = encoder.encode_movement(
                    bot_net_id,
                    &far_carriers,
                    &[wight.position],
                    None,
                    None,
                )
            {
                state.carriers_staged_until = tick + 60;
                out.push(pkt);
            }
        }

        memory.wight_pop.active = Some(state);
    } else {
        let popped_at = *state.popped_at_tick.get_or_insert(tick);
        let since_pop = tick.saturating_sub(popped_at);
        if since_pop >= WIGHT_POP_SCOOP_MAX_SECS * tps {
            memory.wight_pop.active = None;
            memory.wight_pop.completed = true;
        } else if since_pop >= WIGHT_POP_SCOOP_SETTLE_SECS * tps {
            let pus_nearby = world.pickable_items().iter().any(|item| {
                (item.is_explosive || item.priority >= SCAVENGE_EXPLOSIVE_PRIORITY_THRESHOLD)
                    && distance2d(
                        item.position.0 - state.pop_pos.0,
                        item.position.1 - state.pop_pos.1,
                    ) <= 10 * WORLD_UNITS_PER_CELL
            });
            let carrier_picking_up = state.carrier_ids.iter().any(|&cid| {
                memory
                    .pickup_move_until
                    .get(&cid)
                    .is_some_and(|r| tick < r.until)
            });
            if !pus_nearby && !carrier_picking_up {
                memory.wight_pop.active = None;
                memory.wight_pop.completed = true;
            } else {
                memory.wight_pop.active = Some(state);
            }
        } else {
            memory.wight_pop.active = Some(state);
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn handle_healer_specials<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    params: &BotParams,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_healers.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let hp_threshold = params.heal_hp_threshold_pct.clamp(25, 90);
    memory.healed_target_until.retain(|_, until| tick < *until);

    let candidates: Vec<(usize, u16, i32)> = snapshot
        .friendly_vanguard
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_artillery.iter())
        .chain(snapshot.friendly_healers.iter())
        .chain(snapshot.friendly_vips.iter())
        .copied()
        .filter_map(|idx| {
            let u = world.unit(idx)?;
            let pct = u.hp_percent();
            let is_assassin_vip = world.game_type() == GAME_TYPE_ASSASSIN && u.is_vip;
            let unit_threshold = if is_assassin_vip {
                hp_threshold.max(90)
            } else {
                hp_threshold
            };
            if pct >= unit_threshold {
                return None;
            }
            let profile = roles.unit_profile(world, idx);
            if profile.is_undead {
                return None;
            }
            if tick < memory.healed_target_until.get(&u.id).copied().unwrap_or(0) {
                return None;
            }
            let vip_bonus = if is_assassin_vip { 10_000 } else { 0 };
            let missing_priority = (100 - pct) * (profile.unit_weight / 10).max(10) + vip_bonus;
            Some((idx, u.id, missing_priority))
        })
        .collect();

    if candidates.is_empty() {
        return Vec::new();
    }

    for &healer_idx in &snapshot.friendly_healers {
        if out.len() >= budget_left {
            break;
        }
        let Some(healer) = world.unit(healer_idx) else {
            continue;
        };
        let healer_id = healer.id;
        if tick < memory.special_until.get(&healer_id).copied().unwrap_or(0) {
            continue;
        }
        if healer.has_target_order {
            continue;
        }

        let Some(&(wounded_idx, wounded_id, _)) = candidates
            .iter()
            .filter(|&&(idx, uid, _)| {
                tick >= memory.healed_target_until.get(&uid).copied().unwrap_or(0)
                    && world.unit(idx).is_some_and(|u| {
                        distance2d(
                            u.position.0 - healer.position.0,
                            u.position.1 - healer.position.1,
                        ) <= 14 * WORLD_UNITS_PER_CELL
                    })
            })
            .max_by_key(|&&(idx, _, prio)| {
                let pos = world.unit(idx).map_or(healer.position, |u| u.position);
                let dist = distance2d(pos.0 - healer.position.0, pos.1 - healer.position.1);
                prio - dist / 16
            })
        else {
            continue;
        };

        match world.healer_action(healer_idx) {
            Some(HealerAction::EquipInventorySlot {
                projectile_def_index,
                slot,
            }) => {
                if projectile_def_index >= 0
                    && let Some(pkt) = encoder.encode_inventory(
                        bot_net_id,
                        projectile_def_index,
                        slot,
                        &[healer_id],
                    )
                {
                    memory.special_until.insert(healer_id, tick + 10);
                    out.push(pkt);
                }
            }
            Some(HealerAction::Ready { untargeted }) => {
                let pkt = if untargeted {
                    encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &[healer_id])
                } else if let Some(wounded) = world.unit(wounded_idx) {
                    encoder.encode_target(
                        bot_net_id,
                        TARGET_FLAG_SPECIAL,
                        &[healer_id],
                        &[wounded.id],
                    )
                } else {
                    None
                };
                if let Some(pkt) = pkt {
                    memory
                        .special_until
                        .insert(healer_id, tick + HEALER_SPECIAL_COOLDOWN_TICKS);
                    memory
                        .special_order_protect_until
                        .insert(healer_id, tick + SPECIAL_ORDER_PROTECT_TICKS);
                    if !untargeted {
                        memory
                            .healed_target_until
                            .insert(wounded_id, tick + HEAL_TARGET_RESERVATION_TICKS);
                    }
                    out.push(pkt);
                }
            }
            None => {}
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn handle_satchel_traps<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    terrain: &TerrainGrid,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();

    let due_retreats: Vec<(u16, SatchelRetreat)> = memory
        .pending_satchel_retreat
        .iter()
        .filter(|&(_, r)| tick >= r.execute_at)
        .map(|(&id, &r)| (id, r))
        .collect();
    for (unit_id, retreat) in due_retreats {
        if out.len() >= budget_left {
            break;
        }
        if tick >= retreat.execute_at + 40 {
            memory.pending_satchel_retreat.remove(&unit_id);
            continue;
        }
        let unit = (0..world.unit_count())
            .filter_map(|idx| world.unit(idx))
            .find(|u| u.id == unit_id && u.alive);
        let Some(u) = unit else {
            memory.pending_satchel_retreat.remove(&unit_id);
            continue;
        };
        let dist = distance2d(
            u.position.0 - retreat.drop_pos.0,
            u.position.1 - retreat.drop_pos.1,
        );
        if dist > retreat.blast_radius + WORLD_UNITS_PER_CELL {
            memory.pending_satchel_retreat.remove(&unit_id);
            continue;
        }
        if u.in_melee_swing {
            continue;
        }
        let step = (retreat.blast_radius + 2 * WORLD_UNITS_PER_CELL).max(params.kite_step_wu);
        let raw_dest = radial_step_away(u.position, retreat.drop_pos, step);
        let dest = choose_best_kite_destination(terrain, u.position, raw_dest, retreat.drop_pos);
        if let Some(pkt) = encoder.encode_movement(bot_net_id, &[unit_id], &[dest], None, None) {
            memory
                .kite_move_until
                .insert(unit_id, tick + KITE_MOVE_PROTECT_TICKS);
            memory.pending_satchel_retreat.remove(&unit_id);
            out.push(pkt);
        }
    }

    if out.len() >= budget_left {
        return out;
    }

    let objective_positions: Vec<(i32, i32)> = (0..world.objective_flag_count())
        .filter_map(|idx| world.objective_flag(idx))
        .map(|f| f.position)
        .collect();

    let candidates = snapshot
        .friendly_artillery
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_vanguard.iter())
        .copied();

    for u_idx in candidates {
        if out.len() >= budget_left {
            break;
        }
        let Some(u) = world.unit(u_idx) else {
            continue;
        };
        if u.in_melee_swing
            || memory.is_unit_micro_moving(u.id, tick)
            || tick
                < memory
                    .satchel_cooldown_until
                    .get(&u.id)
                    .copied()
                    .unwrap_or(0)
        {
            continue;
        }
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        let Some(action) = world.satchel_trap_action(u_idx) else {
            continue;
        };

        let (deploy_range, blast_radius) = match action {
            UnitSpecialAction::EquipInventorySlot {
                range_wu,
                blast_radius_wu,
                ..
            }
            | UnitSpecialAction::ReadyTargeted {
                range_wu,
                blast_radius_wu,
                ..
            } => (
                range_wu.max(WORLD_UNITS_PER_CELL),
                blast_radius_wu.max(2 * WORLD_UNITS_PER_CELL),
            ),
            UnitSpecialAction::ReadyUntargeted {
                effect_radius_wu, ..
            } => (
                WORLD_UNITS_PER_CELL,
                effect_radius_wu.max(2 * WORLD_UNITS_PER_CELL),
            ),
        };

        let mut nearest_enemy: Option<(i32, (i32, i32))> = None;
        for idx in 0..world.unit_count() {
            let Some(enemy) = world.unit(idx) else {
                continue;
            };
            if !enemy.is_enemy_perceivable(world, bot_team) {
                continue;
            }
            let d = distance2d(
                enemy.position.0 - u.position.0,
                enemy.position.1 - u.position.1,
            );
            if nearest_enemy.is_none_or(|(bd, _)| d < bd) {
                nearest_enemy = Some((d, enemy.position));
            }
        }

        let enemy_approaching = nearest_enemy.is_some_and(|(d, _)| {
            (2 * WORLD_UNITS_PER_CELL..=7 * WORLD_UNITS_PER_CELL).contains(&d)
        });
        let near_contested_objective = objective_positions.iter().any(|&obj_pos| {
            distance2d(u.position.0 - obj_pos.0, u.position.1 - obj_pos.1)
                <= 4 * WORLD_UNITS_PER_CELL
                && nearest_enemy.is_some_and(|(_, epos)| {
                    distance2d(epos.0 - obj_pos.0, epos.1 - obj_pos.1) <= 12 * WORLD_UNITS_PER_CELL
                })
        });

        if !enemy_approaching && !near_contested_objective {
            continue;
        }

        let drop_pos = if let Some((edist, epos)) = nearest_enemy
            && deploy_range >= WORLD_UNITS_PER_CELL
            && edist > WORLD_UNITS_PER_CELL
        {
            let step = deploy_range.min(2 * WORLD_UNITS_PER_CELL).min(edist / 2);
            let dx = epos.0 - u.position.0;
            let dy = epos.1 - u.position.1;
            let len = distance2d(dx, dy).max(1);
            (
                u.position.0 + ((i64::from(dx) * i64::from(step)) / i64::from(len)) as i32,
                u.position.1 + ((i64::from(dy) * i64::from(step)) / i64::from(len)) as i32,
            )
        } else {
            u.position
        };

        if world.is_point_wet_for_explosives(drop_pos) {
            continue;
        }

        let safe_radius = blast_radius + WORLD_UNITS_PER_CELL;
        let friendly_in_blast = (0..world.unit_count()).any(|idx| {
            idx != u_idx
                && world.unit(idx).is_some_and(|other| {
                    other.is_friendly_or_allied_present(world, bot_team)
                        && distance2d(other.position.0 - drop_pos.0, other.position.1 - drop_pos.1)
                            <= safe_radius
                })
        });
        if friendly_in_blast {
            continue;
        }

        match action {
            UnitSpecialAction::EquipInventorySlot {
                projectile_def_index,
                slot,
                ..
            } => {
                if projectile_def_index >= 0
                    && let Some(pkt) =
                        encoder.encode_inventory(bot_net_id, projectile_def_index, slot, &[u.id])
                {
                    memory
                        .satchel_cooldown_until
                        .insert(u.id, tick + SCAVENGED_EQUIP_COOLDOWN_TICKS);
                    out.push(pkt);
                }
            }
            UnitSpecialAction::ReadyTargeted {
                use_special_flag, ..
            } => {
                if let Some(pkt) =
                    encoder.encode_attack_location(bot_net_id, drop_pos, use_special_flag, &[u.id])
                {
                    memory
                        .satchel_cooldown_until
                        .insert(u.id, tick + SATCHEL_TRAP_COOLDOWN_TICKS);
                    if distance2d(u.position.0 - drop_pos.0, u.position.1 - drop_pos.1)
                        <= blast_radius + WORLD_UNITS_PER_CELL / 2
                    {
                        memory.pending_satchel_retreat.insert(
                            u.id,
                            SatchelRetreat {
                                execute_at: tick + SATCHEL_RETREAT_DELAY_TICKS,
                                drop_pos,
                                blast_radius,
                            },
                        );
                    }
                    out.push(pkt);
                }
            }
            UnitSpecialAction::ReadyUntargeted { .. } => {
                if let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &[u.id]) {
                    memory
                        .satchel_cooldown_until
                        .insert(u.id, tick + SATCHEL_TRAP_COOLDOWN_TICKS);
                    memory.pending_satchel_retreat.insert(
                        u.id,
                        SatchelRetreat {
                            execute_at: tick + SATCHEL_RETREAT_DELAY_TICKS,
                            drop_pos: u.position,
                            blast_radius,
                        },
                    );
                    out.push(pkt);
                }
            }
        }
    }

    out
}

struct SpecialTargetBatch {
    unit_ids: Vec<u16>,
    impact_pos: (i32, i32),
    use_special_flag: bool,
    has_ranged: bool,
}

struct SpecialAttackLocBatch {
    impact_pos: (i32, i32),
    unit_ids: Vec<u16>,
}

#[allow(clippy::too_many_arguments)]
fn handle_scavenged_items<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let candidates = snapshot
        .friendly_vanguard
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_artillery.iter())
        .copied();

    let mut equip_batches: BTreeMap<(i16, i16), Vec<u16>> = BTreeMap::new();
    let mut target_batches: BTreeMap<(u16, u16), SpecialTargetBatch> = BTreeMap::new();
    let mut attack_loc_batches: BTreeMap<(u16, bool), SpecialAttackLocBatch> = BTreeMap::new();
    let mut untargeted_units: Vec<u16> = Vec::new();

    for u_idx in candidates {
        let Some(u) = world.unit(u_idx) else {
            continue;
        };
        if u.in_melee_swing
            || memory.is_unit_micro_moving(u.id, tick)
            || tick
                < memory
                    .scavenged_cooldown_until
                    .get(&u.id)
                    .copied()
                    .unwrap_or(0)
        {
            continue;
        }
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        let Some(action) = world.scavenged_item_action(u_idx) else {
            continue;
        };

        match action {
            UnitSpecialAction::EquipInventorySlot {
                projectile_def_index,
                slot,
                range_wu,
                blast_radius_wu,
                media_extinguished,
                high_arc,
                untargeted,
            } => {
                if projectile_def_index < 0 {
                    continue;
                }
                let has_target = if untargeted {
                    evaluate_untargeted_special(
                        world,
                        roles,
                        bot_team,
                        u_idx,
                        u.position,
                        range_wu.max(blast_radius_wu).max(2 * WORLD_UNITS_PER_CELL),
                        blast_radius_wu > 0,
                        params,
                    )
                    .is_some_and(|(val, _)| val > 0)
                } else {
                    find_best_safe_special_target(
                        world,
                        roles,
                        bot_team,
                        u_idx,
                        0,
                        range_wu,
                        blast_radius_wu,
                        DEFAULT_PROJECTILE_SPEED_WU,
                        media_extinguished,
                        high_arc,
                        params,
                        false,
                        0,
                        blast_radius_wu > 0,
                        None,
                    )
                    .is_some()
                };
                if has_target {
                    equip_batches
                        .entry((projectile_def_index, slot))
                        .or_default()
                        .push(u.id);
                }
            }
            UnitSpecialAction::ReadyTargeted {
                min_range_wu,
                range_wu,
                blast_radius_wu,
                projectile_speed,
                media_extinguished,
                high_arc,
                attack_location_only,
                use_special_flag,
            } => {
                let prefer_ranged = blast_radius_wu > 0;
                let Some((target_idx, target_id, impact_pos)) = find_best_safe_special_target(
                    world,
                    roles,
                    bot_team,
                    u_idx,
                    min_range_wu,
                    range_wu,
                    blast_radius_wu,
                    projectile_speed,
                    media_extinguished,
                    high_arc,
                    params,
                    false,
                    0,
                    prefer_ranged,
                    None,
                ) else {
                    if out.len() < budget_left
                        && prefer_ranged
                        && let Some(move_pos) = find_scavenged_close_in_position(
                            world,
                            roles,
                            bot_team,
                            u_idx,
                            range_wu,
                            blast_radius_wu,
                            media_extinguished,
                            params,
                        )
                    {
                        let same_dest_recent = memory.scavenged_move_dest.get(&u.id).is_some_and(
                            |&(prev_pos, until)| {
                                tick < until
                                    && distance2d(move_pos.0 - prev_pos.0, move_pos.1 - prev_pos.1)
                                        < 2 * WORLD_UNITS_PER_CELL
                            },
                        );
                        if !same_dest_recent
                            && let Some(pkt) = encoder.encode_movement(
                                bot_net_id,
                                &[u.id],
                                &[move_pos],
                                None,
                                None,
                            )
                        {
                            memory
                                .scavenged_move_until
                                .insert(u.id, tick + SCAVENGED_CLOSE_IN_COOLDOWN_TICKS);
                            memory
                                .scavenged_cooldown_until
                                .insert(u.id, tick + SCAVENGED_CLOSE_IN_COOLDOWN_TICKS);
                            memory.scavenged_move_dest.insert(
                                u.id,
                                (move_pos, tick + SCAVENGED_CLOSE_IN_DEST_HYSTERESIS_TICKS),
                            );
                            out.push(pkt);
                        }
                    }
                    continue;
                };
                if attack_location_only {
                    if u.has_attack_location_order
                        && distance2d(
                            u.attack_location.0 - impact_pos.0,
                            u.attack_location.1 - impact_pos.1,
                        ) <= WORLD_UNITS_PER_CELL
                    {
                        continue;
                    }
                    attack_loc_batches
                        .entry((target_id, use_special_flag))
                        .or_insert_with(|| SpecialAttackLocBatch {
                            impact_pos,
                            unit_ids: Vec::new(),
                        })
                        .unit_ids
                        .push(u.id);
                } else {
                    if u.has_target_order && u.target_slot == Some(target_idx) {
                        continue;
                    }
                    let flags = if use_special_flag {
                        TARGET_FLAG_SPECIAL
                    } else {
                        0
                    };
                    target_batches
                        .entry((target_id, flags))
                        .or_insert_with(|| SpecialTargetBatch {
                            unit_ids: Vec::new(),
                            impact_pos,
                            use_special_flag,
                            has_ranged: false,
                        })
                        .unit_ids
                        .push(u.id);
                }
            }
            UnitSpecialAction::ReadyUntargeted {
                effect_radius_wu,
                friendly_fire_hazard,
            } => {
                if evaluate_untargeted_special(
                    world,
                    roles,
                    bot_team,
                    u_idx,
                    u.position,
                    effect_radius_wu,
                    friendly_fire_hazard,
                    params,
                )
                .is_some_and(|(val, _)| val > 0)
                {
                    untargeted_units.push(u.id);
                }
            }
        }
    }

    let mut target_list: Vec<_> = target_batches.into_iter().collect();
    target_list.sort_by(|a, b| {
        b.1.unit_ids
            .len()
            .cmp(&a.1.unit_ids.len())
            .then_with(|| a.0.cmp(&b.0))
    });
    for ((target_id, flags), batch) in target_list {
        if out.len() >= budget_left {
            break;
        }
        let pkt = encoder
            .encode_target(bot_net_id, flags, &batch.unit_ids, &[target_id])
            .or_else(|| {
                encoder.encode_attack_location(
                    bot_net_id,
                    batch.impact_pos,
                    batch.use_special_flag,
                    &batch.unit_ids,
                )
            });
        if let Some(pkt) = pkt {
            for uid in batch.unit_ids {
                memory
                    .scavenged_cooldown_until
                    .insert(uid, tick + SCAVENGED_USE_COOLDOWN_TICKS);
                memory
                    .special_until
                    .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
            }
            out.push(pkt);
        }
    }

    let mut attack_loc_list: Vec<_> = attack_loc_batches.into_iter().collect();
    attack_loc_list.sort_by(|a, b| {
        b.1.unit_ids
            .len()
            .cmp(&a.1.unit_ids.len())
            .then_with(|| a.0.cmp(&b.0))
    });
    for ((_, use_special_flag), batch) in attack_loc_list {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) = encoder.encode_attack_location(
            bot_net_id,
            batch.impact_pos,
            use_special_flag,
            &batch.unit_ids,
        ) {
            for uid in batch.unit_ids {
                memory
                    .scavenged_cooldown_until
                    .insert(uid, tick + SCAVENGED_USE_COOLDOWN_TICKS);
                memory
                    .special_until
                    .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
            }
            out.push(pkt);
        }
    }

    if out.len() < budget_left
        && !untargeted_units.is_empty()
        && let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &untargeted_units)
    {
        for uid in untargeted_units {
            memory
                .scavenged_cooldown_until
                .insert(uid, tick + SCAVENGED_USE_COOLDOWN_TICKS);
            memory
                .special_until
                .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
            memory
                .special_order_protect_until
                .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
        }
        out.push(pkt);
    }

    let mut equip_list: Vec<_> = equip_batches.into_iter().collect();
    equip_list.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    for ((projectile_def_index, slot), unit_ids) in equip_list {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) =
            encoder.encode_inventory(bot_net_id, projectile_def_index, slot, &unit_ids)
        {
            for uid in unit_ids {
                memory
                    .scavenged_cooldown_until
                    .insert(uid, tick + SCAVENGED_EQUIP_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SCAVENGED_EQUIP_COOLDOWN_TICKS);
            }
            out.push(pkt);
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn handle_combat_specials<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let conservative = params.max_commands_per_second < 2;
    let min_value_threshold = if conservative { 500 } else { 300 };
    let min_cluster_count = if conservative { 3 } else { 2 };

    let candidates = snapshot
        .friendly_vanguard
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_artillery.iter())
        .copied();

    let mut equip_batches: BTreeMap<(i16, i16), Vec<u16>> = BTreeMap::new();
    let mut target_batches: BTreeMap<(u16, u16), SpecialTargetBatch> = BTreeMap::new();
    let mut attack_loc_batches: BTreeMap<(u16, bool), SpecialAttackLocBatch> = BTreeMap::new();
    let mut untargeted_units: Vec<u16> = Vec::new();

    let fresh_ranged_target_id = memory
        .last_ranged_target
        .filter(|&(_, last_tick)| {
            tick.saturating_sub(last_tick) < RANGED_FOCUS_SWITCH_COOLDOWN_TICKS
        })
        .map(|(last_id, _)| last_id);

    for u_idx in candidates {
        let Some(u) = world.unit(u_idx) else {
            continue;
        };
        if u.in_melee_swing
            || memory.is_unit_micro_moving(u.id, tick)
            || tick < memory.special_until.get(&u.id).copied().unwrap_or(0)
            || tick
                < memory
                    .combat_special_cooldown_until
                    .get(&u.id)
                    .copied()
                    .unwrap_or(0)
        {
            continue;
        }
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        let Some(action) = world.combat_special_action(u_idx) else {
            continue;
        };
        let is_ranged = roles.unit_profile(world, u_idx).role == UnitRole::RangedDirect;
        let preferred_target_id = if is_ranged {
            fresh_ranged_target_id
        } else {
            None
        };

        match action {
            UnitSpecialAction::EquipInventorySlot {
                projectile_def_index,
                slot,
                range_wu,
                blast_radius_wu,
                media_extinguished,
                high_arc,
                untargeted,
            } => {
                if projectile_def_index < 0 {
                    continue;
                }
                let worthy = if untargeted {
                    evaluate_untargeted_special(
                        world,
                        roles,
                        bot_team,
                        u_idx,
                        u.position,
                        range_wu.max(blast_radius_wu).max(2 * WORLD_UNITS_PER_CELL),
                        blast_radius_wu > 0,
                        params,
                    )
                    .is_some_and(|(val, cnt)| {
                        val >= min_value_threshold || cnt >= min_cluster_count
                    })
                } else {
                    find_best_safe_special_target(
                        world,
                        roles,
                        bot_team,
                        u_idx,
                        0,
                        range_wu,
                        blast_radius_wu,
                        DEFAULT_PROJECTILE_SPEED_WU,
                        media_extinguished,
                        high_arc,
                        params,
                        true,
                        min_value_threshold,
                        false,
                        preferred_target_id,
                    )
                    .is_some()
                };
                if worthy {
                    equip_batches
                        .entry((projectile_def_index, slot))
                        .or_default()
                        .push(u.id);
                }
            }
            UnitSpecialAction::ReadyTargeted {
                min_range_wu,
                range_wu,
                blast_radius_wu,
                projectile_speed,
                media_extinguished,
                high_arc,
                attack_location_only,
                use_special_flag,
            } => {
                let Some((target_idx, target_id, impact_pos)) = find_best_safe_special_target(
                    world,
                    roles,
                    bot_team,
                    u_idx,
                    min_range_wu,
                    range_wu,
                    blast_radius_wu,
                    projectile_speed,
                    media_extinguished,
                    high_arc,
                    params,
                    true,
                    min_value_threshold,
                    false,
                    preferred_target_id,
                ) else {
                    continue;
                };
                if attack_location_only {
                    if u.has_attack_location_order
                        && distance2d(
                            u.attack_location.0 - impact_pos.0,
                            u.attack_location.1 - impact_pos.1,
                        ) <= WORLD_UNITS_PER_CELL
                    {
                        continue;
                    }
                    attack_loc_batches
                        .entry((target_id, use_special_flag))
                        .or_insert_with(|| SpecialAttackLocBatch {
                            impact_pos,
                            unit_ids: Vec::new(),
                        })
                        .unit_ids
                        .push(u.id);
                } else {
                    if u.has_target_order && u.target_slot == Some(target_idx) {
                        continue;
                    }
                    let flags = if use_special_flag {
                        TARGET_FLAG_SPECIAL
                    } else {
                        0
                    };
                    let batch = target_batches.entry((target_id, flags)).or_insert_with(|| {
                        SpecialTargetBatch {
                            unit_ids: Vec::new(),
                            impact_pos,
                            use_special_flag,
                            has_ranged: false,
                        }
                    });
                    batch.has_ranged |= is_ranged;
                    batch.unit_ids.push(u.id);
                }
            }
            UnitSpecialAction::ReadyUntargeted {
                effect_radius_wu,
                friendly_fire_hazard,
            } => {
                if evaluate_untargeted_special(
                    world,
                    roles,
                    bot_team,
                    u_idx,
                    u.position,
                    effect_radius_wu,
                    friendly_fire_hazard,
                    params,
                )
                .is_some_and(|(val, cnt)| val >= min_value_threshold || cnt >= min_cluster_count)
                {
                    untargeted_units.push(u.id);
                }
            }
        }
    }

    let mut target_list: Vec<_> = target_batches.into_iter().collect();
    target_list.sort_by(|a, b| {
        b.1.unit_ids
            .len()
            .cmp(&a.1.unit_ids.len())
            .then_with(|| a.0.cmp(&b.0))
    });
    for ((target_id, flags), batch) in target_list {
        if out.len() >= budget_left {
            break;
        }
        let pkt = encoder
            .encode_target(bot_net_id, flags, &batch.unit_ids, &[target_id])
            .or_else(|| {
                encoder.encode_attack_location(
                    bot_net_id,
                    batch.impact_pos,
                    batch.use_special_flag,
                    &batch.unit_ids,
                )
            });
        if let Some(pkt) = pkt {
            if batch.has_ranged
                && !memory
                    .last_ranged_target
                    .is_some_and(|(last_id, last_tick)| {
                        last_id == target_id
                            && tick.saturating_sub(last_tick) < RANGED_FOCUS_SWITCH_COOLDOWN_TICKS
                    })
            {
                memory.last_ranged_target = Some((target_id, tick));
            }
            for uid in batch.unit_ids {
                memory
                    .combat_special_cooldown_until
                    .insert(uid, tick + COMBAT_SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_until
                    .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
            }
            out.push(pkt);
        }
    }

    let mut attack_loc_list: Vec<_> = attack_loc_batches.into_iter().collect();
    attack_loc_list.sort_by(|a, b| {
        b.1.unit_ids
            .len()
            .cmp(&a.1.unit_ids.len())
            .then_with(|| a.0.cmp(&b.0))
    });
    for ((_, use_special_flag), batch) in attack_loc_list {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) = encoder.encode_attack_location(
            bot_net_id,
            batch.impact_pos,
            use_special_flag,
            &batch.unit_ids,
        ) {
            for uid in batch.unit_ids {
                memory
                    .combat_special_cooldown_until
                    .insert(uid, tick + COMBAT_SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_until
                    .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
            }
            out.push(pkt);
        }
    }

    if out.len() < budget_left
        && !untargeted_units.is_empty()
        && let Some(pkt) = encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &untargeted_units)
    {
        for uid in untargeted_units {
            memory
                .combat_special_cooldown_until
                .insert(uid, tick + COMBAT_SPECIAL_COOLDOWN_TICKS);
            memory
                .special_until
                .insert(uid, tick + SPECIAL_COOLDOWN_TICKS);
            memory
                .special_order_protect_until
                .insert(uid, tick + SPECIAL_ORDER_PROTECT_TICKS);
        }
        out.push(pkt);
    }

    let mut equip_list: Vec<_> = equip_batches.into_iter().collect();
    equip_list.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    for ((projectile_def_index, slot), unit_ids) in equip_list {
        if out.len() >= budget_left {
            break;
        }
        if let Some(pkt) =
            encoder.encode_inventory(bot_net_id, projectile_def_index, slot, &unit_ids)
        {
            for uid in unit_ids {
                memory
                    .combat_special_cooldown_until
                    .insert(uid, tick + SCAVENGED_EQUIP_COOLDOWN_TICKS);
                memory
                    .special_order_protect_until
                    .insert(uid, tick + SCAVENGED_EQUIP_COOLDOWN_TICKS);
            }
            out.push(pkt);
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn find_scavenged_close_in_position<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    shooter_idx: usize,
    range_wu: i32,
    blast_radius_wu: i32,
    media_extinguished: bool,
    params: &BotParams,
) -> Option<(i32, i32)> {
    let shooter = world.unit(shooter_idx)?;
    let shooter_pos = shooter.position;
    let max_reach = range_wu.max(WORLD_UNITS_PER_CELL);
    if max_reach >= SCAVENGED_CLOSE_IN_MAX_DIST_WU {
        return None;
    }
    let check_wet = media_extinguished && params.enable_wet_dud_gate;
    let mut best: Option<(i32, (i32, i32))> = None;

    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let ep = roles.unit_profile(world, idx);
        let role_bonus = match ep.role {
            UnitRole::ExplosiveArtillery => 1_200,
            UnitRole::RangedDirect => 900,
            _ => continue,
        };
        let dist = distance2d(
            enemy.position.0 - shooter_pos.0,
            enemy.position.1 - shooter_pos.1,
        );
        if dist <= max_reach || dist > SCAVENGED_CLOSE_IN_MAX_DIST_WU {
            continue;
        }
        if check_wet && world.is_point_wet_for_explosives(enemy.position) {
            continue;
        }
        let ff = friendly_fire_score_with_weights_view(
            world,
            roles,
            bot_team,
            enemy.position,
            blast_radius_wu,
            params.ff_margin_wu,
            params.ff_ally_weight_pct,
        );
        if ff <= 0 {
            continue;
        }
        let score = role_bonus + ff - dist / 16;
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, enemy.position));
        }
    }

    let (_, target_pos) = best?;
    let dx = target_pos.0 - shooter_pos.0;
    let dy = target_pos.1 - shooter_pos.1;
    let dist = distance2d(dx, dy).max(1);
    let desired_standoff = (max_reach - WORLD_UNITS_PER_CELL).max(WORLD_UNITS_PER_CELL);
    let step = (dist - desired_standoff).max(WORLD_UNITS_PER_CELL);
    let move_x = shooter_pos.0 + ((i64::from(dx) * i64::from(step)) / i64::from(dist)) as i32;
    let move_y = shooter_pos.1 + ((i64::from(dy) * i64::from(step)) / i64::from(dist)) as i32;
    Some((move_x, move_y))
}

#[allow(clippy::too_many_arguments)]
fn find_best_safe_special_target<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    shooter_idx: usize,
    min_range_wu: i32,
    range_wu: i32,
    blast_radius_wu: i32,
    projectile_speed: i32,
    media_extinguished: bool,
    high_arc: bool,
    params: &BotParams,
    require_high_value_or_cluster: bool,
    min_value_threshold: i32,
    prefer_ranged_artillery: bool,
    preferred_target_id: Option<u16>,
) -> Option<(usize, u16, (i32, i32))> {
    let shooter = world.unit(shooter_idx)?;
    let shooter_pos = shooter.position;
    let shooter_z = shooter.z.max(world.sample_ground_z(shooter_pos));
    let max_reach = range_wu.max(WORLD_UNITS_PER_CELL);
    let check_wet = media_extinguished && params.enable_wet_dud_gate;
    let cluster_radius = blast_radius_wu.max(2 * WORLD_UNITS_PER_CELL);
    let mut best: Option<(i32, usize, u16, (i32, i32))> = None;
    let mut preferred_hit: Option<(usize, u16, (i32, i32))> = None;

    for idx in 0..world.unit_count() {
        let Some(enemy) = world.unit(idx) else {
            continue;
        };
        if !enemy.is_enemy_perceivable(world, bot_team) {
            continue;
        }
        let dist = distance2d(
            enemy.position.0 - shooter_pos.0,
            enemy.position.1 - shooter_pos.1,
        );
        if dist < min_range_wu || dist > max_reach {
            continue;
        }
        let impact = projected_impact_point_view(
            shooter_pos,
            enemy.position,
            enemy.velocity,
            projectile_speed.max(DEFAULT_PROJECTILE_SPEED_WU),
        );
        if check_wet && is_impact_wet_with_roll(world, shooter_pos, impact) {
            continue;
        }
        if params.enable_ballistic_los {
            let target_z = enemy.z.max(world.sample_ground_z(impact));
            if !world.has_clear_ballistic_los(shooter_pos, shooter_z, impact, target_z, high_arc) {
                continue;
            }
        }

        let ff = if blast_radius_wu > 0 {
            let self_clearance =
                blast_radius_wu + params.ff_margin_wu.max(WORLD_UNITS_PER_CELL / 2);
            if distance2d(shooter_pos.0 - impact.0, shooter_pos.1 - impact.1) <= self_clearance {
                continue;
            }
            if !high_arc
                && has_friendly_in_firing_corridor_view(
                    world,
                    bot_team,
                    shooter_idx,
                    shooter_pos,
                    impact,
                    blast_radius_wu,
                )
            {
                continue;
            }
            let score = friendly_fire_score_with_weights_view(
                world,
                roles,
                bot_team,
                impact,
                blast_radius_wu,
                params.ff_margin_wu,
                params.ff_ally_weight_pct,
            );
            if score <= 0 {
                continue;
            }
            score
        } else {
            let ep = roles.unit_profile(world, idx);
            enemy.combat_value(&ep)
        };

        let mut cluster_count = 0i32;
        let mut cluster_value = 0i32;
        let mut role_priority_bonus = 0i32;
        if prefer_ranged_artillery {
            let ep = roles.unit_profile(world, idx);
            role_priority_bonus += match ep.role {
                UnitRole::ExplosiveArtillery => 1_200,
                UnitRole::RangedDirect => 900,
                _ => 0,
            };
        }
        for other_idx in 0..world.unit_count() {
            let Some(other) = world.unit(other_idx) else {
                continue;
            };
            if !other.is_enemy_perceivable(world, bot_team) {
                continue;
            }
            if distance2d(other.position.0 - impact.0, other.position.1 - impact.1)
                <= cluster_radius
            {
                let op = roles.unit_profile(world, other_idx);
                cluster_count += 1;
                cluster_value = cluster_value.saturating_add(other.combat_value(&op));
                if prefer_ranged_artillery && other_idx != idx {
                    role_priority_bonus += match op.role {
                        UnitRole::ExplosiveArtillery => 400,
                        UnitRole::RangedDirect => 300,
                        _ => 0,
                    };
                }
            }
        }

        let objective_bonus = enemy_vip_bonus(world, enemy.is_vip, 2_000)
            + enemy_ball_carrier_bonus(world, bot_team, enemy.position, 1_000);
        if require_high_value_or_cluster
            && cluster_count < 2
            && cluster_value < min_value_threshold
            && objective_bonus == 0
        {
            continue;
        }

        if preferred_target_id == Some(enemy.id) {
            preferred_hit = Some((idx, enemy.id, impact));
        }

        let total_score = ff + cluster_value + objective_bonus + role_priority_bonus - (dist / 16);
        if best.is_none_or(|(b, _, _, _)| total_score > b) {
            best = Some((total_score, idx, enemy.id, impact));
        }
    }

    preferred_hit.or_else(|| best.map(|(_, idx, id, impact)| (idx, id, impact)))
}

#[allow(clippy::too_many_arguments)]
fn evaluate_untargeted_special<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    caster_idx: usize,
    origin: (i32, i32),
    effect_radius_wu: i32,
    friendly_fire_hazard: bool,
    params: &BotParams,
) -> Option<(i32, i32)> {
    let radius = effect_radius_wu.max(WORLD_UNITS_PER_CELL);
    let ally_radius = radius + params.ff_margin_wu.max(256);
    let mut enemy_value = 0i32;
    let mut enemy_count = 0i32;
    let mut friendly_value = 0i32;

    for idx in 0..world.unit_count() {
        if idx == caster_idx {
            continue;
        }
        let Some(u) = world.unit(idx) else {
            continue;
        };
        let d = distance2d(u.position.0 - origin.0, u.position.1 - origin.1);
        if d <= radius && u.is_enemy_perceivable(world, bot_team) {
            let p = roles.unit_profile(world, idx);
            enemy_value = enemy_value.saturating_add(u.combat_value(&p));
            enemy_count += 1;
        } else if friendly_fire_hazard
            && d <= ally_radius
            && u.is_friendly_or_allied_present(world, bot_team)
        {
            let p = roles.unit_profile(world, idx);
            friendly_value = friendly_value.saturating_add(u.combat_value(&p));
        }
    }

    if friendly_fire_hazard {
        let ally_penalty =
            ((i64::from(friendly_value) * i64::from(params.ff_ally_weight_pct.max(100))) / 100)
                .clamp(0, i64::from(i32::MAX)) as i32;
        if enemy_value <= ally_penalty {
            return None;
        }
    }

    (enemy_count > 0).then_some((enemy_value, enemy_count))
}

fn pickup_reservation_ticks(attempt: u8) -> u32 {
    if attempt <= 1 {
        PICKUP_ITEM_RESERVATION_TICKS
    } else {
        PICKUP_ITEM_RETRY_RESERVATION_TICKS
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_scavenge_pickups<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    focus_pos: (i32, i32),
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    let items = world.pickable_items();
    let active_item_keys: BTreeSet<(i16, i16)> = items
        .iter()
        .map(|it| (it.object_index, it.object_identifier))
        .collect();
    memory
        .pickup_until
        .retain(|key, until| tick < *until && active_item_keys.contains(key));
    memory
        .pickup_move_until
        .retain(|_, r| tick < r.until && active_item_keys.contains(&r.item_key));
    memory
        .pickup_attempts
        .retain(|key, _| active_item_keys.contains(key));
    memory
        .pickup_unit_tried
        .retain(|(_, key)| active_item_keys.contains(key));
    memory
        .pickup_unit_cooldown_until
        .retain(|_, until| tick < *until);
    memory.pickup_unit_recent_spots.retain(|_, spots| {
        spots.retain(|spot| tick < spot.until);
        !spots.is_empty()
    });

    if budget_left == 0 || items.is_empty() {
        return Vec::new();
    }

    let mut active_hazards: Vec<FlightHazard> = Vec::new();
    for idx in 0..world.flight_count() {
        let Some(proj) = world.flight(idx) else {
            continue;
        };
        let Some(mut fh) = inspect_flight_hazard(world, &proj) else {
            continue;
        };
        fh.enemy_owned = proj
            .owner_team
            .is_some_and(|t| t != bot_team && !world.teams_are_allied(bot_team, t));
        if !fh.is_stationary_explosive || fh.countdown > 0 || fh.enemy_owned {
            active_hazards.push(fh);
        }
    }

    let mut enemy_detonators: Vec<(i32, i32)> = Vec::new();
    let mut enemy_positions: Vec<(i32, i32)> = Vec::new();
    let mut enemy_threats: Vec<((i32, i32), i32)> = Vec::new();
    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        if u.is_enemy_perceivable(world, bot_team) {
            enemy_positions.push(u.position);
            let prof = roles.unit_profile(world, idx);
            let threat_range = prof.max_range.max(SCAVENGE_ENEMY_CLOSE_RANGE_WU);
            enemy_threats.push((u.position, threat_range));
            if prof.role == UnitRole::Detonator {
                enemy_detonators.push(u.position);
            }
        }
    }

    let army_in_close_combat = !enemy_positions.is_empty()
        && snapshot
            .friendly_vanguard
            .iter()
            .chain(snapshot.friendly_ranged.iter())
            .chain(snapshot.friendly_artillery.iter())
            .chain(snapshot.friendly_healers.iter())
            .any(|&f_idx| {
                world.unit(f_idx).is_some_and(|u| {
                    enemy_positions.iter().any(|&epos| {
                        distance2d(u.position.0 - epos.0, u.position.1 - epos.1)
                            <= SCAVENGE_ARMY_COMBAT_SUPPRESS_RANGE_WU
                    })
                })
            });

    let mut candidate_units: Vec<(usize, bool, bool)> = Vec::new();
    for &f_idx in snapshot
        .friendly_vanguard
        .iter()
        .chain(snapshot.friendly_ranged.iter())
        .chain(snapshot.friendly_artillery.iter())
        .chain(snapshot.friendly_healers.iter())
    {
        let Some(u) = world.unit(f_idx) else {
            continue;
        };
        if u.in_melee_swing
            || u.has_target_order
            || u.has_attack_location_order
            || memory.is_unit_micro_moving(u.id, tick)
            || tick < memory.evasion_until.get(&u.id).copied().unwrap_or(0)
            || tick
                < memory
                    .pickup_unit_cooldown_until
                    .get(&u.id)
                    .copied()
                    .unwrap_or(0)
        {
            continue;
        }
        let under_ranged_or_close_threat = enemy_threats.iter().any(|&(epos, erange)| {
            distance2d(u.position.0 - epos.0, u.position.1 - epos.1) <= erange
        });
        let under_combat_threat = !memory.is_unit_held_for_wight_pop(u.id)
            && (army_in_close_combat
                || under_ranged_or_close_threat
                || point_in_any_hazard(u.position, &active_hazards));
        if !memory.is_unit_held_for_wight_pop(u.id)
            && distance2d(u.position.0 - focus_pos.0, u.position.1 - focus_pos.1)
                > params.attention_radius_wu
        {
            continue;
        }
        let carries_scavenged_special = world.scavenged_item_action(f_idx).is_some();
        candidate_units.push((f_idx, under_combat_threat, carries_scavenged_special));
    }

    if candidate_units.is_empty() {
        return Vec::new();
    }

    let mut safe_items: Vec<PickableItemView> = items
        .into_iter()
        .filter(|item| {
            if item.object_index < 0 || item.object_identifier == 0 {
                return false;
            }
            let key = (item.object_index, item.object_identifier);
            if memory.pickup_attempts.get(&key).copied().unwrap_or(0)
                >= MAX_PICKUP_ATTEMPTS_PER_ITEM
            {
                return false;
            }
            if tick < memory.pickup_until.get(&key).copied().unwrap_or(0) {
                return false;
            }
            if point_in_any_hazard(item.position, &active_hazards) {
                return false;
            }
            if enemy_detonators.iter().any(|&dpos| {
                distance2d(dpos.0 - item.position.0, dpos.1 - item.position.1)
                    <= DETONATOR_EVADE_RADIUS_WU
            }) {
                return false;
            }
            !is_pickup_surrounded_by_enemies(world, roles, bot_team, item.position)
        })
        .collect();

    if safe_items.is_empty() {
        return Vec::new();
    }

    safe_items.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.object_index.cmp(&b.object_index))
    });

    let mut out = Vec::new();
    let mut assigned_units = BTreeSet::new();

    for item in &safe_items {
        if out.len() >= budget_left {
            break;
        }
        let key = (item.object_index, item.object_identifier);
        let is_high_prio_explosive =
            item.is_explosive || item.priority >= SCAVENGE_EXPLOSIVE_PRIORITY_THRESHOLD;
        let max_dist = if is_high_prio_explosive {
            SCAVENGE_EXPLOSIVE_MAX_DIST_WU
        } else {
            SCAVENGE_MAX_DIST_WU
        };
        let mut best_unit: Option<(i32, usize, u16)> = None;
        for &(u_idx, under_combat_threat, carries_scavenged_special) in &candidate_units {
            if assigned_units.contains(&u_idx) {
                continue;
            }
            let Some(u) = world.unit(u_idx) else {
                continue;
            };
            if memory.pickup_unit_tried.contains(&(u.id, key)) {
                continue;
            }
            let dist = distance2d(
                u.position.0 - item.position.0,
                u.position.1 - item.position.1,
            );
            let urgent_heal = item.is_healing && u.hp_percent() < SCAVENGE_URGENT_HEAL_HP_PCT;
            if !urgent_heal {
                if carries_scavenged_special {
                    continue;
                }
                if memory
                    .pickup_unit_recent_spots
                    .get(&u.id)
                    .is_some_and(|spots| {
                        spots.iter().any(|spot| {
                            tick < spot.until
                                && distance2d(
                                    spot.position.0 - item.position.0,
                                    spot.position.1 - item.position.1,
                                ) <= PICKUP_SPATIAL_COOLDOWN_RADIUS_WU
                        })
                    })
                {
                    continue;
                }
            }
            if under_combat_threat && !(urgent_heal && dist <= SCAVENGE_URGENT_HEAL_MAX_DIST_WU) {
                continue;
            }
            if dist > max_dist {
                continue;
            }
            if segment_hits_any_hazard(u.position, item.position, &active_hazards) {
                continue;
            }
            if !world.can_unit_pick_up(u_idx, item) {
                continue;
            }
            let score = item.priority - dist / 8;
            if best_unit.is_none_or(|(bs, _, _)| score > bs) {
                best_unit = Some((score, u_idx, u.id));
            }
        }

        if let Some((_, u_idx, u_id)) = best_unit
            && let Some(pkt) = encoder.encode_pick_up(
                bot_net_id,
                item.object_index,
                item.object_identifier,
                &[u_id],
            )
        {
            let attempts = memory
                .pickup_attempts
                .get(&key)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            memory.pickup_attempts.insert(key, attempts);
            memory.pickup_unit_tried.insert((u_id, key));
            memory
                .pickup_until
                .insert(key, tick + pickup_reservation_ticks(attempts));
            memory
                .pickup_unit_cooldown_until
                .insert(u_id, tick + PICKUP_UNIT_COOLDOWN_TICKS);
            if !item.is_healing {
                let spots = memory.pickup_unit_recent_spots.entry(u_id).or_default();
                spots.push(PickupSpotCooldown {
                    position: item.position,
                    until: tick + PICKUP_SPATIAL_COOLDOWN_TICKS,
                });
                if spots.len() > MAX_RECENT_PICKUP_SPOTS_PER_UNIT {
                    spots.remove(0);
                }
            }
            let protect_ticks = if is_high_prio_explosive {
                PICKUP_EXPLOSIVE_MOVE_PROTECT_TICKS
            } else {
                PICKUP_MOVE_PROTECT_TICKS
            };
            memory.pickup_move_until.insert(
                u_id,
                PickupReservation {
                    until: tick + protect_ticks,
                    item_key: key,
                    position: item.position,
                },
            );
            assigned_units.insert(u_idx);
            out.push(pkt);
        }
    }

    out
}

fn is_pickup_surrounded_by_enemies<W: BotWorldView + ?Sized>(
    world: &W,
    roles: &mut RoleCache,
    bot_team: i16,
    item_pos: (i32, i32),
) -> bool {
    let mut enemy_count = 0i32;
    let mut close_enemy_count = 0i32;
    let mut enemy_value = 0i32;
    let mut ally_value = 0i32;

    for idx in 0..world.unit_count() {
        let Some(u) = world.unit(idx) else {
            continue;
        };
        let d = distance2d(u.position.0 - item_pos.0, u.position.1 - item_pos.1);
        if d > 5 * WORLD_UNITS_PER_CELL {
            continue;
        }
        if d <= 4 * WORLD_UNITS_PER_CELL && u.is_enemy_perceivable(world, bot_team) {
            let p = roles.unit_profile(world, idx);
            enemy_count += 1;
            if d <= 2 * WORLD_UNITS_PER_CELL {
                close_enemy_count += 1;
            }
            enemy_value = enemy_value.saturating_add(u.combat_value(&p));
        } else if u.is_friendly_or_allied_present(world, bot_team) {
            let p = roles.unit_profile(world, idx);
            ally_value = ally_value.saturating_add(u.combat_value(&p));
        }
    }

    (enemy_count >= 2 && enemy_value > ally_value.saturating_mul(2))
        || (enemy_count >= 3 && enemy_value > ally_value)
        || (close_enemy_count >= 1 && enemy_value > ally_value)
}

fn enemy_vip_bonus<W: BotWorldView + ?Sized>(world: &W, is_vip: bool, bonus: i32) -> i32 {
    if world.game_type() == GAME_TYPE_ASSASSIN && is_vip {
        bonus
    } else {
        0
    }
}

fn enemy_ball_carrier_bonus<W: BotWorldView + ?Sized>(
    world: &W,
    bot_team: i16,
    enemy_pos: (i32, i32),
    bonus: i32,
) -> i32 {
    if !matches!(
        world.game_type(),
        GAME_TYPE_STEAL_THE_BACON | GAME_TYPE_BALLS_ON_PARADE | GAME_TYPE_CAPTURES
    ) {
        return 0;
    }
    for idx in 0..world.objective_flag_count() {
        let Some(flag) = world.objective_flag(idx) else {
            continue;
        };
        if !flag.is_movable_ball {
            continue;
        }
        let enemy_held = flag.holder_team >= 0
            && flag.holder_team != bot_team
            && !world.teams_are_allied(bot_team, flag.holder_team);
        if enemy_held
            && distance2d(enemy_pos.0 - flag.position.0, enemy_pos.1 - flag.position.1)
                <= 2 * WORLD_UNITS_PER_CELL
        {
            return bonus;
        }
    }
    0
}

#[allow(clippy::too_many_arguments)]
fn handle_detonator_specials<W: BotWorldView + ?Sized, E: BotCommandEncoder + ?Sized>(
    world: &W,
    encoder: &E,
    tick: u32,
    bot_net_id: u8,
    bot_team: i16,
    params: &BotParams,
    terrain: &TerrainGrid,
    roles: &mut RoleCache,
    snapshot: &WorldSnapshot,
    memory: &mut MicroMemoryState,
    budget_left: usize,
) -> Vec<CommandPacket> {
    if budget_left == 0 || snapshot.friendly_detonators.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let worth_ratio = i64::from(params.detonator_worth_ratio_pct.max(80));

    for &det_idx in &snapshot.friendly_detonators {
        if out.len() >= budget_left {
            break;
        }
        let Some(det) = world.unit(det_idx) else {
            continue;
        };
        let det_id = det.id;
        let det_profile = roles.unit_profile(world, det_idx);
        let blast = det_profile.blast_radius.max(3 * WORLD_UNITS_PER_CELL);
        let safe_clearance = (det_profile.blast_radius + 2 * WORLD_UNITS_PER_CELL)
            .max(DETONATOR_SAFETY_MIN_CLEARANCE_WU);

        let mut adj_enemy_value = 0i32;
        let mut nearest_enemy_in_blast: Option<(i32, u16)> = None;
        let mut nearest_enemy: Option<(i32, (i32, i32))> = None;
        let mut adj_friendly_value = 0i32;
        let mut nearby_friendly_value = 0i32;
        let mut friendly_sum_x = 0i64;
        let mut friendly_sum_y = 0i64;
        let mut friendly_weight_sum = 0i64;
        let mut nearby_friendly_positions: Vec<(i32, i32)> = Vec::new();

        for idx in 0..world.unit_count() {
            if idx == det_idx {
                continue;
            }
            let Some(u) = world.unit(idx) else {
                continue;
            };
            let d = distance2d(u.position.0 - det.position.0, u.position.1 - det.position.1);
            if u.is_enemy_perceivable(world, bot_team) {
                if nearest_enemy.is_none_or(|(bd, _)| d < bd) {
                    nearest_enemy = Some((d, u.position));
                }
                if d <= blast {
                    let p = roles.unit_profile(world, idx);
                    adj_enemy_value = adj_enemy_value.saturating_add(u.combat_value(&p));
                    if nearest_enemy_in_blast.is_none_or(|(bd, _)| d < bd) {
                        nearest_enemy_in_blast = Some((d, u.id));
                    }
                }
            } else if u.is_friendly_or_allied_present(world, bot_team) {
                let p = roles.unit_profile(world, idx);
                let val = u.combat_value(&p);
                if d <= blast + WORLD_UNITS_PER_CELL {
                    adj_friendly_value = adj_friendly_value.saturating_add(val);
                }
                if p.role != UnitRole::Detonator {
                    if d <= safe_clearance {
                        let w = i64::from(val.max(1));
                        nearby_friendly_value = nearby_friendly_value.saturating_add(val);
                        friendly_sum_x += i64::from(u.position.0) * w;
                        friendly_sum_y += i64::from(u.position.1) * w;
                        friendly_weight_sum += w;
                    }
                    if d <= safe_clearance + 6 * WORLD_UNITS_PER_CELL {
                        nearby_friendly_positions.push(u.position);
                    }
                }
            }
        }

        let can_detonate = tick >= memory.special_until.get(&det_id).copied().unwrap_or(0);
        if can_detonate {
            let cost = i64::from(det_profile.unit_weight.max(100));
            let worth_cost = i64::from(adj_enemy_value) * 100 >= cost * worth_ratio;
            let minimal_friendly_splash = i64::from(adj_friendly_value) * 4
                <= i64::from(adj_enemy_value)
                && adj_friendly_value <= adj_enemy_value;

            if worth_cost && minimal_friendly_splash {
                let pkt = if det_profile.self_detonation_untargeted {
                    encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &[det_id])
                } else if let Some((_, eid)) = nearest_enemy_in_blast {
                    encoder.encode_target(bot_net_id, 0, &[det_id], &[eid])
                } else {
                    encoder.encode_general(bot_net_id, GENERAL_SPECIAL, &[det_id])
                };
                if let Some(pkt) = pkt {
                    memory
                        .special_until
                        .insert(det_id, tick + SPECIAL_COOLDOWN_TICKS);
                    memory
                        .special_order_protect_until
                        .insert(det_id, tick + SPECIAL_ORDER_PROTECT_TICKS);
                    out.push(pkt);
                    continue;
                }
            }
        }

        if memory.is_unit_held_for_wight_pop(det_id)
            || tick
                < memory
                    .detonator_safety_until
                    .get(&det_id)
                    .copied()
                    .unwrap_or(0)
        {
            continue;
        }

        if nearby_friendly_value >= DETONATOR_SAFETY_FRIENDLY_VALUE_MIN
            && friendly_weight_sum > 0
            && let Some((enemy_dist, enemy_pos)) = nearest_enemy
            && enemy_dist <= DETONATOR_SAFETY_THREAT_RANGE_WU
        {
            let friendly_center = (
                (friendly_sum_x / friendly_weight_sum) as i32,
                (friendly_sum_y / friendly_weight_sum) as i32,
            );
            let escape_pos = choose_detonator_escape_point(
                world,
                terrain,
                det.position,
                friendly_center,
                enemy_pos,
                &nearby_friendly_positions,
                safe_clearance,
            );
            if let Some(pkt) =
                encoder.encode_movement(bot_net_id, &[det_id], &[escape_pos], None, None)
            {
                memory
                    .detonator_safety_until
                    .insert(det_id, tick + DETONATOR_SAFETY_COOLDOWN_TICKS);
                memory
                    .detonator_safety_move_until
                    .insert(det_id, tick + DETONATOR_SAFETY_MOVE_PROTECT_TICKS);
                out.push(pkt);
            }
        }
    }

    out
}

fn choose_detonator_escape_point<W: BotWorldView + ?Sized>(
    world: &W,
    terrain: &TerrainGrid,
    det_pos: (i32, i32),
    friendly_center: (i32, i32),
    enemy_pos: (i32, i32),
    friendly_positions: &[(i32, i32)],
    safe_clearance: i32,
) -> (i32, i32) {
    let (map_w, map_h) = world.map_cells();
    let min_bound = WORLD_UNITS_PER_CELL;
    let max_x = ((map_w - 1).max(1) * WORLD_UNITS_PER_CELL).max(min_bound);
    let max_y = ((map_h - 1).max(1) * WORLD_UNITS_PER_CELL).max(min_bound);
    let clamp_to_map = |pt: (i32, i32)| -> (i32, i32) {
        (pt.0.clamp(min_bound, max_x), pt.1.clamp(min_bound, max_y))
    };

    let step = safe_clearance.max(6 * WORLD_UNITS_PER_CELL);
    let mut candidates: Vec<(i32, i32)> = Vec::with_capacity(14);

    let ax = det_pos.0 - friendly_center.0;
    let ay = det_pos.1 - friendly_center.1;
    let (ux, uy) = if ax != 0 || ay != 0 {
        let len = distance2d(ax, ay).max(1);
        (
            ((i64::from(ax) * i64::from(step)) / i64::from(len)) as i32,
            ((i64::from(ay) * i64::from(step)) / i64::from(len)) as i32,
        )
    } else {
        let ex = enemy_pos.0 - det_pos.0;
        let ey = enemy_pos.1 - det_pos.1;
        let len = distance2d(ex, ey).max(1);
        if ex != 0 || ey != 0 {
            (
                ((-i64::from(ey) * i64::from(step)) / i64::from(len)) as i32,
                ((i64::from(ex) * i64::from(step)) / i64::from(len)) as i32,
            )
        } else {
            (step, 0)
        }
    };
    let px = -uy;
    let py = ux;

    for &(dx, dy) in &[
        (ux, uy),
        ((ux * 7 + px * 7) / 10, (uy * 7 + py * 7) / 10),
        ((ux * 7 - px * 7) / 10, (uy * 7 - py * 7) / 10),
        (px, py),
        (-px, -py),
        (step, 0),
        (-step, 0),
        (0, step),
        (0, -step),
        ((step * 7) / 10, (step * 7) / 10),
        ((step * 7) / 10, -(step * 7) / 10),
        (-(step * 7) / 10, (step * 7) / 10),
        (-(step * 7) / 10, -(step * 7) / 10),
    ] {
        candidates.push(clamp_to_map((
            det_pos.0.saturating_add(dx),
            det_pos.1.saturating_add(dy),
        )));
    }

    let mut best: Option<(i64, (i32, i32))> = None;
    let cur_enemy_dist = distance2d(enemy_pos.0 - det_pos.0, enemy_pos.1 - det_pos.1);

    for cand in candidates {
        let tile = terrain.tile_at_world(cand.0, cand.1);
        let mid = ((det_pos.0 + cand.0) / 2, (det_pos.1 + cand.1) / 2);
        let mid_tile = terrain.tile_at_world(mid.0, mid.1);
        let walk_score = if tile.is_walkable() && mid_tile.is_walkable() {
            0i64
        } else if tile.is_walkable() {
            -12_000
        } else {
            -50_000
        };
        let media_score = match tile.media {
            MediaDepth::Dry => 800i64,
            MediaDepth::Shallow => -500,
            MediaDepth::Deep => -20_000,
        } + if mid_tile.media == MediaDepth::Deep {
            -12_000
        } else {
            0
        };

        let min_friendly_dist = friendly_positions
            .iter()
            .map(|&fp| distance2d(cand.0 - fp.0, cand.1 - fp.1))
            .min()
            .unwrap_or(step);
        let clear_bonus = if min_friendly_dist >= safe_clearance {
            10_000i64
                + i64::from(min_friendly_dist.min(safe_clearance + 3 * WORLD_UNITS_PER_CELL)) * 2
        } else {
            i64::from(min_friendly_dist) * 3 - 8_000
        };

        let mut closer_penalty = 0i64;
        for &fp in friendly_positions {
            let d_now = distance2d(det_pos.0 - fp.0, det_pos.1 - fp.1);
            let d_cand = distance2d(cand.0 - fp.0, cand.1 - fp.1);
            if d_cand < d_now && d_cand < safe_clearance {
                closer_penalty += i64::from(safe_clearance - d_cand) * 2;
            }
        }

        let center_dist = distance2d(cand.0 - friendly_center.0, cand.1 - friendly_center.1);
        let cand_enemy_dist = distance2d(enemy_pos.0 - cand.0, enemy_pos.1 - cand.1);
        let flank_bias = if cand_enemy_dist <= cur_enemy_dist + 2 * WORLD_UNITS_PER_CELL {
            600i64
        } else {
            0
        };

        let score = walk_score + media_score + clear_bonus + i64::from(center_dist) + flank_bias
            - closer_penalty;
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, cand));
        }
    }

    best.map_or_else(
        || clamp_to_map(radial_step_away(det_pos, friendly_center, step)),
        |(_, pos)| pos,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::roles::default_melee_profile;
    use crate::bot::strategy::{GAME_TYPE_BODY_COUNT, build_world_snapshot_view};
    use crate::bot::world::{BotPlayerInfo, CellTerrainSample, ObjectiveFlagView, UnitView};
    use mandrake_rec::{CommandPayload, CommandType};

    struct PickupTestWorld {
        units: Vec<UnitView>,
        items: Vec<PickableItemView>,
        flights: Vec<ProjectileFlightView>,
        profiles: Vec<UnitProfile>,
        scavenged_actions: BTreeMap<usize, UnitSpecialAction>,
        combat_special_actions: BTreeMap<usize, UnitSpecialAction>,
    }

    impl PickupTestWorld {
        fn new(units: Vec<UnitView>, items: Vec<PickableItemView>) -> Self {
            Self {
                units,
                items,
                flights: Vec::new(),
                profiles: vec![default_melee_profile()],
                scavenged_actions: BTreeMap::new(),
                combat_special_actions: BTreeMap::new(),
            }
        }

        fn ranged_profile(max_range_cells: i32) -> UnitProfile {
            UnitProfile {
                role: UnitRole::RangedDirect,
                min_range: 0,
                max_range: max_range_cells * WORLD_UNITS_PER_CELL,
                blast_radius: 0,
                projectile_speed: 512,
                unit_weight: 300,
                base_speed: 10,
                attack_recovery_ticks: 20,
                duds_in_water: false,
                flat_trajectory_explosive: false,
                self_detonation_untargeted: false,
                heal_untargeted: false,
                is_undead: false,
                can_throw_carried: false,
                primary_damage_mod_mask: 0,
            }
        }

        fn artillery_profile() -> UnitProfile {
            UnitProfile {
                role: UnitRole::ExplosiveArtillery,
                min_range: 2 * WORLD_UNITS_PER_CELL,
                max_range: 10 * WORLD_UNITS_PER_CELL,
                blast_radius: 2 * WORLD_UNITS_PER_CELL,
                projectile_speed: 256,
                unit_weight: 400,
                base_speed: 10,
                attack_recovery_ticks: 30,
                duds_in_water: true,
                flat_trajectory_explosive: false,
                self_detonation_untargeted: false,
                heal_untargeted: false,
                is_undead: false,
                can_throw_carried: false,
                primary_damage_mod_mask: 0,
            }
        }

        fn unit(slot: usize, id: u16, team: i16, cell: (i32, i32)) -> UnitView {
            UnitView {
                slot,
                id,
                definition: 0,
                player_index: team,
                team,
                position: (
                    cell.0 * WORLD_UNITS_PER_CELL + 256,
                    cell.1 * WORLD_UNITS_PER_CELL + 256,
                ),
                z: 0,
                velocity: (0, 0),
                facing: 0,
                health: 220,
                max_health: 220,
                alive: true,
                controllable: true,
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
            }
        }

        fn item(object_index: i16, object_identifier: i16, cell: (i32, i32)) -> PickableItemView {
            PickableItemView {
                object_index,
                object_identifier,
                position: (
                    cell.0 * WORLD_UNITS_PER_CELL + 256,
                    cell.1 * WORLD_UNITS_PER_CELL + 256,
                ),
                priority: 800,
                is_explosive: true,
                is_healing: false,
            }
        }
    }

    impl BotWorldView for PickupTestWorld {
        fn current_tick(&self) -> u32 {
            0
        }
        fn is_game_over(&self) -> bool {
            false
        }
        fn is_pre_game(&self) -> bool {
            false
        }
        fn game_type(&self) -> i16 {
            GAME_TYPE_BODY_COUNT
        }
        fn game_state(&self) -> i16 {
            0
        }
        fn game_timer(&self) -> i32 {
            0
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
            self.profiles.len()
        }
        fn classify_definition(&self, def_idx: usize) -> UnitProfile {
            self.profiles
                .get(def_idx)
                .copied()
                .unwrap_or_else(default_melee_profile)
        }
        fn unit_count(&self) -> usize {
            self.units.len()
        }
        fn unit(&self, slot: usize) -> Option<UnitView> {
            self.units.get(slot).copied()
        }
        fn flight_count(&self) -> usize {
            self.flights.len()
        }
        fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
            self.flights.get(index).copied()
        }
        fn objective_flag_count(&self) -> usize {
            0
        }
        fn objective_flag(&self, _index: usize) -> Option<ObjectiveFlagView> {
            None
        }
        fn pickable_items(&self) -> Vec<PickableItemView> {
            self.items.clone()
        }
        fn can_unit_pick_up(&self, _unit_slot: usize, _item: &PickableItemView) -> bool {
            true
        }
        fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
            self.scavenged_actions.get(&unit_slot).copied()
        }
        fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
            self.combat_special_actions.get(&unit_slot).copied()
        }
    }

    impl BotCommandEncoder for PickupTestWorld {
        fn encode_movement(
            &self,
            bot_net_id: u8,
            unit_ids: &[u16],
            waypoints: &[(i32, i32)],
            formation: Option<i16>,
            facing: Option<u16>,
        ) -> Option<CommandPacket> {
            let mut flags = 0u16;
            let form = if let Some(f) = formation {
                flags |= 0x0008;
                f
            } else {
                0
            };
            let face = if let Some(f) = facing {
                flags |= 0x0010;
                f as i16
            } else {
                0
            };
            let mut raw = Vec::new();
            raw.extend_from_slice(&flags.to_be_bytes());
            raw.extend_from_slice(&form.to_be_bytes());
            raw.extend_from_slice(&face.to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
            for &uid in unit_ids {
                raw.extend_from_slice(&uid.to_be_bytes());
            }
            raw.extend_from_slice(&(waypoints.len() as u16).to_be_bytes());
            for &(x, y) in waypoints {
                raw.extend_from_slice(&x.to_be_bytes());
                raw.extend_from_slice(&y.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Movement.to_u8(),
                &raw,
            ))
        }
        fn encode_target(
            &self,
            bot_net_id: u8,
            flags: u16,
            attacker_ids: &[u16],
            target_ids: &[u16],
        ) -> Option<CommandPacket> {
            let mut raw = Vec::new();
            raw.extend_from_slice(&flags.to_be_bytes());
            raw.extend_from_slice(&(attacker_ids.len() as u16).to_be_bytes());
            for &uid in attacker_ids {
                raw.extend_from_slice(&uid.to_be_bytes());
            }
            raw.extend_from_slice(&(target_ids.len() as u16).to_be_bytes());
            for &tid in target_ids {
                raw.extend_from_slice(&tid.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Target.to_u8(),
                &raw,
            ))
        }
        fn encode_attack_location(
            &self,
            bot_net_id: u8,
            point: (i32, i32),
            special: bool,
            unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            let mut raw = Vec::new();
            raw.extend_from_slice(&u16::from(special).to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&point.0.to_be_bytes());
            raw.extend_from_slice(&point.1.to_be_bytes());
            raw.extend_from_slice(&0i32.to_be_bytes());
            raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
            for &uid in unit_ids {
                raw.extend_from_slice(&uid.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::AttackLocation.to_u8(),
                &raw,
            ))
        }
        fn encode_general(
            &self,
            bot_net_id: u8,
            action: u16,
            unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            let mut raw = Vec::new();
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&action.to_be_bytes());
            raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
            for &uid in unit_ids {
                raw.extend_from_slice(&uid.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::General.to_u8(),
                &raw,
            ))
        }
        fn encode_inventory(
            &self,
            _bot_net_id: u8,
            _projectile_definition: i16,
            _slot: i16,
            _unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            None
        }
        fn encode_pick_up(
            &self,
            bot_net_id: u8,
            object_index: i16,
            object_identifier: i16,
            unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            let mut raw = Vec::with_capacity(10 + 2 * unit_ids.len());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&object_index.to_be_bytes());
            raw.extend_from_slice(&object_identifier.to_be_bytes());
            raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
            for &uid in unit_ids {
                raw.extend_from_slice(&uid.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::PickUp.to_u8(),
                &raw,
            ))
        }
    }

    #[test]
    fn unit_does_not_retry_same_persistent_ground_item_after_reservation_expires() {
        let world = PickupTestWorld::new(
            vec![
                PickupTestWorld::unit(0, 101, 0, (18, 20)),
                PickupTestWorld::unit(1, 201, 1, (40, 20)),
            ],
            vec![PickupTestWorld::item(55, 321, (20, 20))],
        );
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let focus = world.units[0].position;

        let first = handle_scavenge_pickups(
            &world,
            &world,
            0,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert_eq!(first.len(), 1);
        assert!(matches!(
            first[0].payload,
            CommandPayload::PickUp(ref p)
                if p.object_index == 55 && p.object_identifier == 321 && p.unit_ids == vec![101]
        ));

        for tick in [
            PICKUP_MOVE_PROTECT_TICKS,
            PICKUP_ITEM_RESERVATION_TICKS,
            PICKUP_UNIT_COOLDOWN_TICKS,
            600,
            1200,
        ] {
            let retry = handle_scavenge_pickups(
                &world,
                &world,
                tick,
                1,
                0,
                &BotParams::HARD,
                focus,
                &mut roles,
                &snapshot,
                &mut memory,
                4,
            );
            assert!(
                retry.is_empty(),
                "unit 101 must not retry persistent item (55, 321) at tick {tick}: {retry:?}"
            );
        }
    }

    #[test]
    fn multiple_units_stop_after_attempt_cap_on_persistent_ground_items() {
        let world = PickupTestWorld::new(
            vec![
                PickupTestWorld::unit(0, 101, 0, (18, 20)),
                PickupTestWorld::unit(1, 102, 0, (19, 20)),
                PickupTestWorld::unit(2, 103, 0, (17, 20)),
                PickupTestWorld::unit(3, 201, 1, (42, 20)),
            ],
            vec![
                PickupTestWorld::item(55, 321, (21, 20)),
                PickupTestWorld::item(56, 322, (21, 21)),
                PickupTestWorld::item(57, 323, (21, 19)),
            ],
        );
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let focus = world.units[0].position;

        let mut total_orders_per_item: BTreeMap<(i16, i16), usize> = BTreeMap::new();
        let mut seen_unit_item_pairs: BTreeSet<(u16, (i16, i16))> = BTreeSet::new();

        for tick in (0..=2400).step_by(30) {
            let cmds = handle_scavenge_pickups(
                &world,
                &world,
                tick,
                1,
                0,
                &BotParams::HARD,
                focus,
                &mut roles,
                &snapshot,
                &mut memory,
                4,
            );
            for pkt in cmds {
                let CommandPayload::PickUp(pu) = pkt.payload else {
                    panic!("expected PickUp packet, got {pkt:?}");
                };
                let key = (pu.object_index, pu.object_identifier);
                let uid = pu.unit_ids[0];
                assert!(
                    seen_unit_item_pairs.insert((uid, key)),
                    "unit {uid} was ordered to pick up {key:?} more than once (tick {tick})"
                );
                *total_orders_per_item.entry(key).or_default() += 1;
            }
        }

        assert_eq!(total_orders_per_item.len(), 3);
        for (key, count) in total_orders_per_item {
            assert_eq!(
                count,
                usize::from(MAX_PICKUP_ATTEMPTS_PER_ITEM),
                "persistent item {key:?} must stop at MAX_PICKUP_ATTEMPTS_PER_ITEM"
            );
        }
    }

    #[test]
    fn unit_with_enemy_in_close_combat_range_skips_scavenging() {
        let world = PickupTestWorld::new(
            vec![
                PickupTestWorld::unit(0, 101, 0, (18, 20)),
                PickupTestWorld::unit(1, 201, 1, (22, 20)),
            ],
            vec![PickupTestWorld::item(55, 321, (16, 20))],
        );
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let focus = world.units[0].position;

        let cmds = handle_scavenge_pickups(
            &world,
            &world,
            0,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert!(
            cmds.is_empty(),
            "unit with perceivable enemy within close combat range must not scavenge: {cmds:?}"
        );
    }

    fn incoming_explosive_flight() -> ProjectileFlightView {
        ProjectileFlightView {
            tracking_key: 77,
            position: (16 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL + 256),
            z: 240,
            velocity: (220, 0, -20),
            gravity: -2,
            countdown: 16,
            at_rest: false,
            explosive_blast_radius: Some(2 * WORLD_UNITS_PER_CELL),
            is_high_damage_linear: false,
            media_extinguished: false,
            owner_team: Some(1),
            target_slot: None,
        }
    }

    #[test]
    fn three_or_more_units_threatened_by_explosive_flight_emit_scatter() {
        let world = PickupTestWorld {
            units: vec![
                PickupTestWorld::unit(0, 101, 0, (20, 20)),
                PickupTestWorld::unit(1, 102, 0, (20, 21)),
                PickupTestWorld::unit(2, 103, 0, (21, 20)),
                PickupTestWorld::unit(3, 201, 1, (40, 20)),
            ],
            items: Vec::new(),
            flights: vec![incoming_explosive_flight()],
            profiles: vec![default_melee_profile()],
            scavenged_actions: BTreeMap::new(),
            combat_special_actions: BTreeMap::new(),
        };
        let terrain = TerrainGrid::from_world_view(&world);
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let mut rng = BotRng::new(7, 1);
        let params = BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        };
        let focus = world.units[0].position;

        memory.sync_active_flights_view(&world, 10);
        let cmds = handle_hazard_evasion(
            &world,
            &world,
            20,
            1,
            0,
            &params,
            focus,
            &terrain,
            &mut roles,
            &snapshot,
            &mut rng,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(
                cmds[0].payload,
                CommandPayload::General(ref g)
                    if g.action == GENERAL_SCATTER && g.unit_ids == vec![101, 102, 103]
            ),
            "3+ units threatened by explosive flight must scatter instead of clumping: {cmds:?}"
        );
    }

    #[test]
    fn two_units_threatened_by_moving_flight_juke_with_loose_line() {
        let world = PickupTestWorld {
            units: vec![
                PickupTestWorld::unit(0, 101, 0, (20, 20)),
                PickupTestWorld::unit(1, 102, 0, (20, 21)),
                PickupTestWorld::unit(2, 201, 1, (40, 20)),
            ],
            items: Vec::new(),
            flights: vec![incoming_explosive_flight()],
            profiles: vec![default_melee_profile()],
            scavenged_actions: BTreeMap::new(),
            combat_special_actions: BTreeMap::new(),
        };
        let terrain = TerrainGrid::from_world_view(&world);
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let mut rng = BotRng::new(9, 1);
        let params = BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        };
        let focus = world.units[0].position;

        memory.sync_active_flights_view(&world, 10);
        let cmds = handle_hazard_evasion(
            &world,
            &world,
            20,
            1,
            0,
            &params,
            focus,
            &terrain,
            &mut roles,
            &snapshot,
            &mut rng,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(
                cmds[0].payload,
                CommandPayload::Movement(ref m)
                    if m.formation == FORMATION_LOOSE_LINE && m.unit_ids == vec![101, 102]
            ),
            "2 units threatened by moving flight must juke in FORMATION_LOOSE_LINE: {cmds:?}"
        );
    }

    #[test]
    fn artillery_emits_attack_location_to_lead_fast_moving_enemy() {
        let mut art = PickupTestWorld::unit(0, 101, 0, (12, 20));
        art.definition = 1;
        let mut enemy = PickupTestWorld::unit(1, 201, 1, (18, 20));
        enemy.velocity = (0, 60);

        let expected_impact =
            projected_impact_point_view(art.position, enemy.position, enemy.velocity, 256);
        assert!(
            distance2d(
                expected_impact.0 - enemy.position.0,
                expected_impact.1 - enemy.position.1,
            ) >= WORLD_UNITS_PER_CELL
        );

        let world = PickupTestWorld {
            units: vec![art, enemy],
            items: Vec::new(),
            flights: Vec::new(),
            profiles: vec![
                default_melee_profile(),
                PickupTestWorld::artillery_profile(),
            ],
            scavenged_actions: BTreeMap::new(),
            combat_special_actions: BTreeMap::new(),
        };
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();

        let cmds = handle_friendly_fire_gate_and_artillery(
            &world,
            &world,
            10,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(
                cmds[0].payload,
                CommandPayload::AttackLocation(ref a)
                    if a.unit_ids == vec![101]
                        && a.target_x == expected_impact.0
                        && a.target_y == expected_impact.1
            ),
            "artillery must emit AttackLocation to lead fast-moving enemy: {cmds:?}"
        );

        let during_cooldown = handle_friendly_fire_gate_and_artillery(
            &world,
            &world,
            15,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert!(
            during_cooldown.is_empty(),
            "artillery must respect ATKLOC cooldown and not spam or clobber with TGT: {during_cooldown:?}"
        );
    }

    #[test]
    fn artillery_emits_attack_location_to_edge_blast_behind_melee_clash() {
        let mut art = PickupTestWorld::unit(0, 101, 0, (12, 20));
        art.definition = 1;
        art.has_target_order = true;
        art.target_slot = Some(2);

        let mut ally = PickupTestWorld::unit(1, 102, 0, (17, 20));
        ally.position = (17 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL + 256);

        let enemy = PickupTestWorld::unit(2, 201, 1, (19, 20));

        let world = PickupTestWorld {
            units: vec![art, ally, enemy],
            items: Vec::new(),
            flights: Vec::new(),
            profiles: vec![
                default_melee_profile(),
                PickupTestWorld::artillery_profile(),
            ],
            scavenged_actions: BTreeMap::new(),
            combat_special_actions: BTreeMap::new(),
        };
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();

        let best_direct = find_best_safe_artillery_target_view(
            &world,
            &mut roles,
            0,
            0,
            &PickupTestWorld::artillery_profile(),
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
        );
        assert!(
            best_direct.is_none(),
            "direct target must be blocked by nearby friendly unit"
        );

        let cmds = handle_friendly_fire_gate_and_artillery(
            &world,
            &world,
            10,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(
                cmds[0].payload,
                CommandPayload::AttackLocation(ref a)
                    if a.unit_ids == vec![101] && a.target_x > enemy.position.0
            ),
            "artillery must edge-blast behind melee clash via AttackLocation instead of stopping: {cmds:?}"
        );
    }

    #[test]
    fn unit_carrying_scavenged_special_skips_non_healing_pickups_and_spatial_cooldown_blocks_loop()
    {
        let mut world = PickupTestWorld::new(
            vec![
                PickupTestWorld::unit(0, 101, 0, (18, 20)),
                PickupTestWorld::unit(1, 201, 1, (44, 20)),
            ],
            vec![PickupTestWorld::item(55, 321, (20, 20))],
        );
        world.scavenged_actions.insert(
            0,
            UnitSpecialAction::ReadyTargeted {
                min_range_wu: 0,
                range_wu: 8 * WORLD_UNITS_PER_CELL,
                blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
                projectile_speed: 256,
                media_extinguished: false,
                high_arc: true,
                attack_location_only: false,
                use_special_flag: true,
            },
        );
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();
        let focus = world.units[0].position;

        let skipped = handle_scavenge_pickups(
            &world,
            &world,
            0,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert!(
            skipped.is_empty(),
            "unit already carrying a usable scavenged combat special must skip non-healing pickups"
        );

        world.units[0].health = 100;
        world.items = vec![PickableItemView {
            object_index: 56,
            object_identifier: 322,
            position: (
                20 * WORLD_UNITS_PER_CELL + 256,
                20 * WORLD_UNITS_PER_CELL + 256,
            ),
            priority: 950,
            is_explosive: false,
            is_healing: true,
        }];
        let heal_cmds = handle_scavenge_pickups(
            &world,
            &world,
            10,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory,
            4,
        );
        assert_eq!(
            heal_cmds.len(),
            1,
            "wounded unit carrying a combat special must still pick up urgent healing items"
        );

        world.scavenged_actions.clear();
        world.units[0].health = 220;
        world.items = vec![PickupTestWorld::item(60, 400, (20, 20))];
        let mut memory2 = MicroMemoryState::default();
        let first = handle_scavenge_pickups(
            &world,
            &world,
            0,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory2,
            4,
        );
        assert_eq!(first.len(), 1);

        world.items = vec![PickupTestWorld::item(61, 401, (21, 20))];
        let dropped_swap = handle_scavenge_pickups(
            &world,
            &world,
            PICKUP_UNIT_COOLDOWN_TICKS,
            1,
            0,
            &BotParams::HARD,
            focus,
            &mut roles,
            &snapshot,
            &mut memory2,
            4,
        );
        assert!(
            dropped_swap.is_empty(),
            "spatial cooldown must prevent weapon-swap pickup loop within 4 cells: {dropped_swap:?}"
        );
    }

    #[test]
    fn scavenged_and_combat_specials_never_emit_duplicate_target_spec_on_same_tick() {
        let mut u0 = PickupTestWorld::unit(0, 101, 0, (18, 20));
        u0.definition = 1;
        let e0 = PickupTestWorld::unit(1, 201, 1, (24, 20));
        let e1 = PickupTestWorld::unit(2, 202, 1, (24, 21));
        let mut world = PickupTestWorld::new(vec![u0, e0, e1], Vec::new());
        world.profiles = vec![default_melee_profile(), PickupTestWorld::ranged_profile(12)];
        let action = UnitSpecialAction::ReadyTargeted {
            min_range_wu: 2 * WORLD_UNITS_PER_CELL,
            range_wu: 10 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        };
        world.scavenged_actions.insert(0, action);
        world.combat_special_actions.insert(0, action);

        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let terrain = TerrainGrid::from_world_view(&world);
        let mut rng = BotRng::new(1, 1);
        let mut memory = MicroMemoryState::default();

        let cmds = issue_micro_orders_view(
            &world,
            &world,
            100,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            &terrain,
            &mut roles,
            &snapshot,
            None,
            &mut rng,
            &mut memory,
            4,
        );
        let target_spec_count = cmds
            .iter()
            .filter(|pkt| {
                matches!(
                    pkt.payload,
                    CommandPayload::Target(ref t) if (t.flags & TARGET_FLAG_SPECIAL) != 0
                )
            })
            .count();
        assert_eq!(
            target_spec_count, 1,
            "must emit exactly one TargetSpec on the same tick, got: {cmds:?}"
        );
        assert!(
            memory.is_unit_micro_moving(101, 100),
            "unit given TargetSpec on tick 100 must be protected from conflicting same-tick Move"
        );
    }

    #[test]
    fn special_target_guards_self_blast_and_flat_trajectory_corridor() {
        let shooter = PickupTestWorld::unit(0, 101, 0, (20, 20));
        let close_enemy = PickupTestWorld::unit(1, 201, 1, (21, 20));
        let world_self = PickupTestWorld::new(vec![shooter, close_enemy], Vec::new());
        let mut roles = RoleCache::default();
        let self_hit = find_best_safe_special_target(
            &world_self,
            &mut roles,
            0,
            0,
            0,
            10 * WORLD_UNITS_PER_CELL,
            2 * WORLD_UNITS_PER_CELL,
            256,
            false,
            true,
            &BotParams::HARD,
            false,
            0,
            false,
            None,
        );
        assert!(
            self_hit.is_none(),
            "explosive special must not target within self-blast clearance"
        );

        let ally_in_front = PickupTestWorld::unit(1, 102, 0, (21, 20));
        let far_enemy = PickupTestWorld::unit(2, 201, 1, (28, 20));
        let world_corridor =
            PickupTestWorld::new(vec![shooter, ally_in_front, far_enemy], Vec::new());
        let flat_hit = find_best_safe_special_target(
            &world_corridor,
            &mut roles,
            0,
            0,
            0,
            10 * WORLD_UNITS_PER_CELL,
            2 * WORLD_UNITS_PER_CELL,
            256,
            false,
            false,
            &BotParams::HARD,
            false,
            0,
            false,
            None,
        );
        assert!(
            flat_hit.is_none(),
            "flat-trajectory explosive special must not fire through a friendly in front"
        );
    }

    #[test]
    fn ranged_focus_fire_blocks_back_rank_shooting_through_front_teammate() {
        let mut back = PickupTestWorld::unit(0, 101, 0, (20, 20));
        back.definition = 1;
        let mut front = PickupTestWorld::unit(1, 102, 0, (20, 20));
        front.definition = 1;
        front.position.0 += 200;
        let enemy = PickupTestWorld::unit(2, 201, 1, (28, 20));

        let mut world = PickupTestWorld::new(vec![back, front, enemy], Vec::new());
        world.profiles = vec![default_melee_profile(), PickupTestWorld::ranged_profile(12)];
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();

        let cmds = handle_ranged_focus_fire(
            &world,
            &world,
            60,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            front.position,
            &mut roles,
            &snapshot,
            None,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(
                cmds[0].payload,
                CommandPayload::Target(ref t) if t.unit_ids == vec![102]
            ),
            "only front-rank unit 102 should fire when back-rank unit 101 is blocked: {cmds:?}"
        );
    }

    #[test]
    fn explosive_evasion_never_walks_closer_to_bouncing_grenade() {
        let unit = PickupTestWorld::unit(0, 101, 0, (20, 20));
        let enemy = PickupTestWorld::unit(1, 201, 1, (30, 30));
        let mut world = PickupTestWorld::new(vec![unit, enemy], Vec::new());
        let impact_pos = (unit.position.0 - 544, unit.position.1 + 2017);
        world.flights.push(ProjectileFlightView {
            tracking_key: 77,
            position: impact_pos,
            z: 100,
            velocity: (8, -4, 10),
            gravity: -2,
            countdown: 0,
            at_rest: false,
            explosive_blast_radius: Some(1639),
            is_high_damage_linear: false,
            media_extinguished: false,
            owner_team: Some(0),
            target_slot: None,
        });

        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let terrain = TerrainGrid::from_world_view(&world);
        let mut rng = BotRng::new(7, 1);
        let mut memory = MicroMemoryState::default();
        memory.sync_active_flights_view(&world, 0);

        let cmds = handle_hazard_evasion(
            &world,
            &world,
            20,
            1,
            0,
            &BotParams::HARD,
            unit.position,
            &terrain,
            &mut roles,
            &snapshot,
            &mut rng,
            &mut memory,
            4,
        );
        assert_eq!(cmds.len(), 1);
        let CommandPayload::Movement(ref mv) = cmds[0].payload else {
            panic!("expected Movement packet, got {cmds:?}");
        };
        let dest = mv.waypoints[0];
        let cur_dist = distance2d(
            unit.position.0 - impact_pos.0,
            unit.position.1 - impact_pos.1,
        );
        let dest_dist = distance2d(dest.x - impact_pos.0, dest.y - impact_pos.1);
        assert!(
            dest_dist > cur_dist,
            "evasion must move farther from explosive ({dest_dist} <= {cur_dist}): dest={dest:?}"
        );
    }

    #[test]
    fn ranged_focus_fire_respects_max_range_and_control_hill_advance() {
        let mut shooter = PickupTestWorld::unit(0, 101, 0, (10, 10));
        shooter.definition = 1;
        let enemy_far = PickupTestWorld::unit(1, 201, 1, (34, 10));
        let mut world = PickupTestWorld::new(vec![shooter, enemy_far], Vec::new());
        world.profiles = vec![default_melee_profile(), PickupTestWorld::ranged_profile(25)];
        let mut roles = RoleCache::default();
        let snapshot = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let mut memory = MicroMemoryState::default();

        let hill_plan = StrategicPlan {
            mode: crate::bot::strategy::GameModeKind::KingOfTheHill,
            posture: StrategicPosture::ControlHill {
                hill_pos: (25 * WORLD_UNITS_PER_CELL, 40 * WORLD_UNITS_PER_CELL),
                capture_radius: KOTH_CAPTURE_RADIUS,
                threat_pos: enemy_far.position,
            },
            our_value: 300,
            total_enemy_value: 300,
            active_enemy_teams: 1,
            learned_macro: None,
            recommended_formation: None,
            doctrine: None,
            phase: None,
            updated_tick: 0,
        };

        let suppressed = handle_ranged_focus_fire(
            &world,
            &world,
            60,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            shooter.position,
            &mut roles,
            &snapshot,
            Some(&hill_plan),
            &mut memory,
            4,
        );
        assert!(
            suppressed.is_empty(),
            "distant target must not override ControlHill advance: {suppressed:?}"
        );

        world.units[1] = PickupTestWorld::unit(1, 201, 1, (20, 10));
        let snapshot_close = build_world_snapshot_view(&world, &mut roles, 0, 0);
        let engaged = handle_ranged_focus_fire(
            &world,
            &world,
            120,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            shooter.position,
            &mut roles,
            &snapshot_close,
            Some(&hill_plan),
            &mut memory,
            4,
        );
        assert_eq!(
            engaged.len(),
            1,
            "enemy within comfortable weapon range must still be engaged during ControlHill"
        );

        world.profiles[1] = PickupTestWorld::ranged_profile(8);
        let mut roles_short = RoleCache::default();
        let snapshot_short = build_world_snapshot_view(&world, &mut roles_short, 0, 0);
        let mut memory_short = MicroMemoryState::default();
        let out_of_range = handle_ranged_focus_fire(
            &world,
            &world,
            180,
            1,
            0,
            &BotParams::HARD,
            &TacticalPolicyNet::TRAINED_V3,
            shooter.position,
            &mut roles_short,
            &snapshot_short,
            None,
            &mut memory_short,
            4,
        );
        assert!(
            out_of_range.is_empty(),
            "target beyond unit max_range must not trigger ranged focus fire: {out_of_range:?}"
        );
    }
}
