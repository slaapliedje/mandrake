use std::collections::BTreeSet;

use mandrake_common::{FourCC, game_options};
use mandrake_rec::{CommandPacket, WORLD_UNITS_PER_CELL};
use mandrake_sim::Simulation;
use mandrake_sim::attack_ai::AttackDefinition;
use mandrake_sim::engine_move::trig_tables;
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineWorld, MonsterDefinition, TagSource,
};
use mandrake_sim::flight::DormantObject;
use mandrake_sim::formations::FormationDefinition;
use mandrake_sim::passability::{
    CELL_KILLED, CELL_MEDIA, TERRAIN_FLYING_IMPASSABLE, TERRAIN_WALKING_IMPASSABLE,
    cell_terrain_types,
};
use mandrake_sim::projectile_groups::{ProjectileCatalog, lightning_tag};
use mandrake_sim::projectiles::{FlightProjectile, OBJECT_AT_REST};
use mandrake_tag::object::OBJECT_FLAG_FOLLOWS_GROUND;
use mandrake_tag::projectile::{
    DAMAGE_FLAG_AREA, DAMAGE_FLAG_DELAYED_EXPLOSION, PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
    ProjectileDefinition,
};

use crate::bot::commands;
use crate::bot::roles::{
    DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU, DEFAULT_PROJECTILE_SPEED_WU, HIGH_DAMAGE_LINEAR_THRESHOLD,
    MAX_PROJ_TREE_DEPTH, MELEE_RANGE_THRESHOLD_WU, MIN_SIGNIFICANT_AOE_RADIUS_WU,
    NORMAL_DAMAGE_MODIFIER, UnitProfile, UnitRole, damage_modifier_index, default_melee_profile,
};
use crate::bot::strategy::{GAME_TYPE_BODY_COUNT, GAME_TYPE_HUNTING};
use crate::bot::terrain::MediaDepth;
use crate::bot::world::{
    BotCommandEncoder, BotPlayerInfo, BotWorldView, CellTerrainSample, HealerAction,
    ObjectiveFlagView, PickableItemView, ProjectileFlightView, UnitSpecialAction, UnitTradeRowView,
    UnitTradingView, UnitView,
};

pub const MONSTER_FLAG_UNCONTROLLABLE: u32 = 0x1000_0000;
pub const MONSTER_FLAG_INVISIBLE: u32 = 0x4000_0000;
pub const MONSTER_FLAG8_MAGICAL_INVISIBLE_MASK: u32 = 0x0000_001c;
pub const MONSTER_FLAG8_LOCKED_MASK: u32 = 0x0000_4100;
pub const MONSTER_FLAG8_NONCOMBATANT: u32 = 0x0008_0000;
const MONSTER_FLAG8_NETGAME_TARGET: u32 = 0x0000_0800;
const MONSTER_FLAG8_HUNTING_PREY: u32 = 0x0000_2000;
pub const OBJECT_FLAG_MEDIA_SUBMERGED: u32 = 0x0000_0080;
pub const OBJECT_FLAG_NO_SHAPE: u32 = 0x0000_0200;
pub const PROJECTILE_FLAG_MEDIA_EXTINGUISHED: u32 = 0x0001_0000;
const PROJECTILE_FLAG_HOMING: u32 = 0x0000_0002;
const PROJECTILE_FLAG_LIGHTNING: u32 = 0x0100_0000;
pub const MONSTER_MODE_DYING: u8 = 13;
pub const MONSTER_MODE_DEAD: u8 = 14;

const OBJECT_FLAG_FORCED_PICKUP: u32 = 0x0010_0000;
const ATTACK_FLAG_USES_AMMO: u16 = 0x0010;
const ATTACK_FLAG_USES_CARRIED: u16 = 0x0020;
const ATTACK_FLAG_SELF_UNTARGETED: u16 = 0x0040;
const ATTACK_FLAG_SPECIAL: u16 = 0x0080;
const ATTACK_FLAG3C_FRIENDLY_SPECIAL: u16 = 0x0001;
const MONSTER_DEF_FLAG_UNDEAD: u32 = 0x0000_0400;
const DEEP_MEDIA_THRESHOLD_WU: i32 = 96;
const TERRAIN_DEEP_MEDIA_NIBBLE: usize = 3;

pub struct Myth2WorldView<'a> {
    sim: &'a Simulation,
    has_coverage_spans: bool,
    formation_definition: FormationDefinition,
}

impl<'a> Myth2WorldView<'a> {
    pub fn new(sim: &'a Simulation) -> Self {
        let has_coverage_spans = world_has_coverage_spans(&sim.engine);
        let formation_definition =
            commands::sanitize_formation_definition(sim.engine.formation_definition);
        Self {
            sim,
            has_coverage_spans,
            formation_definition,
        }
    }

    pub fn with_formation_definition(
        sim: &'a Simulation,
        formation_definition: FormationDefinition,
    ) -> Self {
        let has_coverage_spans = world_has_coverage_spans(&sim.engine);
        Self {
            sim,
            has_coverage_spans,
            formation_definition: commands::sanitize_formation_definition(formation_definition),
        }
    }

    pub fn sim(&self) -> &'a Simulation {
        self.sim
    }

    pub fn engine(&self) -> &'a EngineWorld {
        &self.sim.engine
    }

    pub fn formation_definition(&self) -> &FormationDefinition {
        &self.formation_definition
    }
}

pub struct Myth2EngineWorldView<'a> {
    world: &'a EngineWorld,
    has_coverage_spans: bool,
}

impl<'a> Myth2EngineWorldView<'a> {
    pub fn new(world: &'a EngineWorld) -> Self {
        Self {
            world,
            has_coverage_spans: world_has_coverage_spans(world),
        }
    }

    pub fn engine(&self) -> &'a EngineWorld {
        self.world
    }
}

impl BotWorldView for Myth2WorldView<'_> {
    fn current_tick(&self) -> u32 {
        self.sim.current_tick
    }

    fn ticks_per_second(&self) -> u32 {
        Simulation::TICKS_PER_SECOND
    }

    fn planning_time(&self) -> u32 {
        if self.sim.engine.game.state == 0 {
            self.sim.engine.game.timer.max(0) as u32
        } else {
            0
        }
    }

    fn is_game_over(&self) -> bool {
        self.sim.engine.game.game_over || self.sim.engine.game.state == 5
    }

    fn is_pre_game(&self) -> bool {
        self.sim.pre_game || self.sim.engine.game.state == 0
    }

    fn game_type(&self) -> i16 {
        if self.sim.engine.game_type != 0 {
            self.sim.engine.game_type
        } else {
            self.sim.game_type.unwrap_or(GAME_TYPE_BODY_COUNT)
        }
    }

    fn game_state(&self) -> i16 {
        self.sim.engine.game.state
    }

    fn game_timer(&self) -> i32 {
        self.sim.engine.game.timer
    }

    fn game_time(&self) -> i32 {
        self.sim.engine.game.game_time
    }

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
        resolve_engine_player(&self.sim.engine, net_id)
    }

    fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
        engine_team_teammates(&self.sim.engine, bot_player_index, bot_team)
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        engine_is_team_captain(&self.sim.engine, bot_player_index, bot_team)
    }

    fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
        self.sim.engine.teams_are_allied(team_a, team_b)
    }

    fn map_cells(&self) -> (i32, i32) {
        engine_map_cells(&self.sim.engine)
    }

    fn has_terrain_cells(&self) -> bool {
        engine_has_terrain_cells(&self.sim.engine)
    }

    fn has_terrain_heights(&self) -> bool {
        engine_has_terrain_heights(&self.sim.engine)
    }

    fn sample_cell_terrain(&self, cx: i32, cy: i32) -> CellTerrainSample {
        engine_sample_cell_terrain(&self.sim.engine, cx, cy, self.has_coverage_spans)
    }

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32 {
        sample_ground_z(&self.sim.engine, pos)
    }

    fn is_point_wet_for_explosives(&self, pos: (i32, i32)) -> bool {
        engine_is_point_wet_for_explosives(&self.sim.engine, pos, self.has_coverage_spans)
    }

    fn map_center(&self) -> (i32, i32) {
        engine_map_center(&self.sim.engine)
    }

    fn definition_count(&self) -> usize {
        self.sim.engine.monster_definitions.len()
    }

    fn classify_definition(&self, def_idx: usize) -> UnitProfile {
        classify_definition(&self.sim.engine, def_idx)
    }

    fn refine_unit_profile(&self, unit_slot: usize, base: UnitProfile) -> UnitProfile {
        refine_monster_runtime_profile(&self.sim.engine, unit_slot, base)
    }

    fn unit_count(&self) -> usize {
        self.sim.engine.monsters.len()
    }

    fn unit(&self, slot: usize) -> Option<UnitView> {
        engine_unit_view(&self.sim.engine, slot)
    }

    fn unit_damage_modifiers(&self, unit_slot: usize) -> [i16; 9] {
        engine_unit_damage_modifiers(&self.sim.engine, unit_slot)
    }

    fn healer_action(&self, unit_slot: usize) -> Option<HealerAction> {
        resolve_healer_action(&self.sim.engine, unit_slot)
    }

    fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_scavenged_item_action(&self.sim.engine, unit_slot)
    }

    fn satchel_trap_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_satchel_trap_action(&self.sim.engine, unit_slot)
    }

    fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_combat_special_action(&self.sim.engine, unit_slot)
    }

    fn flight_count(&self) -> usize {
        self.sim.combat.flight.flights.len() + self.sim.engine.projectile_records.len()
    }

    fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
        let primary_len = self.sim.combat.flight.flights.len();
        let proj = if index < primary_len {
            self.sim.combat.flight.flights[index].as_ref()
        } else {
            self.sim
                .engine
                .projectile_records
                .get(index - primary_len)?
                .as_ref()
        };
        Some(flight_view(&self.sim.engine, proj, index))
    }

    fn objective_flag_count(&self) -> usize {
        self.sim.engine.flag_data.records.len()
    }

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
        let flag = self.sim.engine.flag_data.records.get(index)?.as_ref()?;
        Some(myth2_objective_flag_view(
            &self.sim.engine,
            flag,
            &self.sim.combat.flight.flights,
            &self.sim.combat.flight.dormant,
        ))
    }

    fn goal_zone_for_team(&self, team: i16) -> Option<[i32; 4]> {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.sim.engine.flag_data.goals.get(t).copied().flatten())
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        collect_myth2_pickable_items(
            &self.sim.engine,
            &self.sim.combat.flight.flights,
            &self.sim.combat.flight.dormant,
        )
    }

    fn can_unit_pick_up(&self, unit_slot: usize, item: &PickableItemView) -> bool {
        if unit_slot >= self.sim.engine.monsters.len() {
            return false;
        }
        let primary = self.sim.engine.monster_could_pick_up_object_in(
            unit_slot,
            (item.object_index, item.object_identifier),
            &self.sim.combat.flight.flights,
            &self.sim.combat.flight.dormant,
        );
        if matches!(primary, Ok(bits) if bits != 0 && bits != 3) {
            return true;
        }
        let fallback = self.sim.engine.monster_could_pick_up_object(
            unit_slot,
            item.object_index,
            item.object_identifier,
        );
        matches!(fallback, Ok(bits) if bits != 0 && bits != 3)
    }

    fn unit_trading_view(&self, bot_team: i16) -> Option<UnitTradingView> {
        engine_unit_trading_view(&self.sim.engine, bot_team)
    }
}

impl BotCommandEncoder for Myth2WorldView<'_> {
    fn encode_sync_formation(&self, bot_net_id: u8) -> Option<CommandPacket> {
        Some(commands::encode_sync_formation(
            bot_net_id,
            self.formation_definition,
        ))
    }

    fn encode_movement(
        &self,
        bot_net_id: u8,
        unit_ids: &[u16],
        waypoints: &[(i32, i32)],
        formation: Option<i16>,
        facing: Option<u16>,
    ) -> Option<CommandPacket> {
        commands::encode_movement(
            &self.sim.engine,
            bot_net_id,
            &self.formation_definition,
            unit_ids,
            waypoints,
            formation,
            facing,
        )
    }

    fn encode_target(
        &self,
        bot_net_id: u8,
        flags: u16,
        attacker_ids: &[u16],
        target_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_target(
            &self.sim.engine,
            bot_net_id,
            flags,
            attacker_ids,
            target_ids,
        )
    }

    fn encode_attack_location(
        &self,
        bot_net_id: u8,
        point: (i32, i32),
        special: bool,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_attack_location(&self.sim.engine, bot_net_id, point, special, unit_ids)
    }

    fn encode_general(
        &self,
        bot_net_id: u8,
        action: u16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_general(bot_net_id, action, unit_ids)
    }

    fn encode_inventory(
        &self,
        bot_net_id: u8,
        projectile_definition: i16,
        slot: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_inventory(bot_net_id, projectile_definition, slot, unit_ids)
    }

    fn encode_pick_up(
        &self,
        bot_net_id: u8,
        object_index: i16,
        object_identifier: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_pick_up(
            &self.sim.engine,
            bot_net_id,
            object_index,
            object_identifier,
            unit_ids,
        )
    }

    fn encode_detach(
        &self,
        bot_net_id: u8,
        target_player_index: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        commands::encode_detach(&self.sim.engine, bot_net_id, target_player_index, unit_ids)
    }

    fn encode_unit_adjustment(&self, bot_net_id: u8, counts: &[i16]) -> Option<CommandPacket> {
        commands::encode_unit_adjustment(bot_net_id, counts)
    }
}

impl BotWorldView for Myth2EngineWorldView<'_> {
    fn current_tick(&self) -> u32 {
        0
    }

    fn ticks_per_second(&self) -> u32 {
        Simulation::TICKS_PER_SECOND
    }

    fn is_game_over(&self) -> bool {
        self.world.game.game_over || self.world.game.state == 5
    }

    fn is_pre_game(&self) -> bool {
        self.world.game.state == 0
    }

    fn game_type(&self) -> i16 {
        self.world.game_type
    }

    fn game_state(&self) -> i16 {
        self.world.game.state
    }

    fn game_timer(&self) -> i32 {
        self.world.game.timer
    }

    fn game_time(&self) -> i32 {
        self.world.game.game_time
    }

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
        resolve_engine_player(self.world, net_id)
    }

    fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
        engine_team_teammates(self.world, bot_player_index, bot_team)
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        engine_is_team_captain(self.world, bot_player_index, bot_team)
    }

    fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
        self.world.teams_are_allied(team_a, team_b)
    }

    fn map_cells(&self) -> (i32, i32) {
        engine_map_cells(self.world)
    }

    fn has_terrain_cells(&self) -> bool {
        engine_has_terrain_cells(self.world)
    }

    fn has_terrain_heights(&self) -> bool {
        engine_has_terrain_heights(self.world)
    }

    fn sample_cell_terrain(&self, cx: i32, cy: i32) -> CellTerrainSample {
        engine_sample_cell_terrain(self.world, cx, cy, self.has_coverage_spans)
    }

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32 {
        sample_ground_z(self.world, pos)
    }

    fn is_point_wet_for_explosives(&self, pos: (i32, i32)) -> bool {
        engine_is_point_wet_for_explosives(self.world, pos, self.has_coverage_spans)
    }

    fn map_center(&self) -> (i32, i32) {
        engine_map_center(self.world)
    }

    fn definition_count(&self) -> usize {
        self.world.monster_definitions.len()
    }

    fn classify_definition(&self, def_idx: usize) -> UnitProfile {
        classify_definition(self.world, def_idx)
    }

    fn refine_unit_profile(&self, unit_slot: usize, base: UnitProfile) -> UnitProfile {
        refine_monster_runtime_profile(self.world, unit_slot, base)
    }

    fn unit_count(&self) -> usize {
        self.world.monsters.len()
    }

    fn unit(&self, slot: usize) -> Option<UnitView> {
        engine_unit_view(self.world, slot)
    }

    fn unit_damage_modifiers(&self, unit_slot: usize) -> [i16; 9] {
        engine_unit_damage_modifiers(self.world, unit_slot)
    }

    fn healer_action(&self, unit_slot: usize) -> Option<HealerAction> {
        resolve_healer_action(self.world, unit_slot)
    }

    fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_scavenged_item_action(self.world, unit_slot)
    }

    fn satchel_trap_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_satchel_trap_action(self.world, unit_slot)
    }

    fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        resolve_combat_special_action(self.world, unit_slot)
    }

    fn flight_count(&self) -> usize {
        self.world.projectile_records.len()
    }

    fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
        let proj = self.world.projectile_records.get(index)?.as_ref();
        Some(flight_view(self.world, proj, index))
    }

    fn objective_flag_count(&self) -> usize {
        self.world.flag_data.records.len()
    }

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
        let flag = self.world.flag_data.records.get(index)?.as_ref()?;
        Some(myth2_objective_flag_view(self.world, flag, &[], &[]))
    }

    fn goal_zone_for_team(&self, team: i16) -> Option<[i32; 4]> {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.world.flag_data.goals.get(t).copied().flatten())
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        collect_myth2_pickable_items(self.world, &[], &[])
    }

    fn can_unit_pick_up(&self, unit_slot: usize, item: &PickableItemView) -> bool {
        if unit_slot >= self.world.monsters.len() {
            return false;
        }
        matches!(
            self.world.monster_could_pick_up_object(
                unit_slot,
                item.object_index,
                item.object_identifier,
            ),
            Ok(bits) if bits != 0 && bits != 3
        )
    }

    fn unit_trading_view(&self, bot_team: i16) -> Option<UnitTradingView> {
        engine_unit_trading_view(self.world, bot_team)
    }
}

fn engine_unit_trading_view(world: &EngineWorld, bot_team: i16) -> Option<UnitTradingView> {
    if world.game_options & game_options::UNIT_TRADING == 0 || world.game.state != 0 || bot_team < 0
    {
        return None;
    }
    let team_rec = world.players.teams.get(bot_team as usize)?;
    let already_applied = team_rec.flags & 4 != 0;
    let creation = world.marker_creation.as_ref()?;
    let version = world.formation_globals.gameplay_version;
    let difficulty = world.difficulty;
    let captain = team_rec.player;

    #[derive(Clone, Copy)]
    struct PlacementRow {
        palette: i16,
        row: (u32, i16),
        monster_def_index: usize,
        cost: i32,
        adjustable: bool,
        placed: i16,
        minimum: i16,
        maximum: i16,
    }

    let palettes: Vec<_> = creation
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .collect();
    let mut list: Vec<PlacementRow> = Vec::new();

    for (index, p) in palettes.iter().enumerate() {
        let p_flags = p.flags as u16;
        let tag = u32::from_be_bytes(p.tag_id.0);
        let (entry_team, entry_owner) = if p_flags & 0x10 != 0 {
            let t = world
                .players
                .players
                .first()
                .map_or(-1, |pl| i16::from(pl.team));
            (t, -1)
        } else {
            let t = p.team_index();
            if t == -1 {
                continue;
            }
            let owner = if p_flags & 1 != 0 && world.game_type == 13 {
                -1
            } else {
                world.unit_rows.get(&(tag, captain)).map_or(-1, |r| r.owner)
            };
            (t, owner)
        };
        if entry_team != bot_team || p_flags & 8 != 0 {
            continue;
        }
        let Some(unit_bytes) = creation.tag(*b"unit", p.tag_id).filter(|u| u.len() >= 8) else {
            continue;
        };
        let mons_tag = FourCC([unit_bytes[0], unit_bytes[1], unit_bytes[2], unit_bytes[3]]);
        let (monster_def_index, cost) =
            if let Some(&def_idx) = world.monster_def_index.get(&mons_tag) {
                let c = i32::from(world.monster_definitions[def_idx].ai.word(0x1f6).max(0));
                (def_idx, c)
            } else {
                let c = creation
                    .tag(*b"mons", mons_tag)
                    .and_then(|raw| {
                        raw.get(0x1f6..0x1f8)
                            .map(|b| i16::from_be_bytes([b[0], b[1]]))
                    })
                    .map_or(0, |v| i32::from(v.max(0)));
                (world.monster_definitions.len(), c)
            };

        let row_key = (tag, entry_owner);
        let at = match list.iter().position(|e| e.row == row_key) {
            Some(at) => at,
            None if list.len() > 0xf => continue,
            None => {
                list.push(PlacementRow {
                    palette: index as i16,
                    row: row_key,
                    monster_def_index,
                    cost,
                    adjustable: false,
                    placed: 0,
                    minimum: 0,
                    maximum: 0,
                });
                list.len() - 1
            }
        };

        let compatible = if world.mode == 1 && world.game_options & game_options::COOPERATIVE == 0 {
            let mask = match world.game_type {
                14 => 0x200,
                15 => 0x80,
                t => 1u32.checked_shl(t as u32).unwrap_or(0),
            };
            let types = u32::from_be_bytes([
                p.user_data[4],
                p.user_data[5],
                p.user_data[6],
                p.user_data[7],
            ]);
            types & mask != 0
        } else {
            true
        };

        for m in creation
            .mesh
            .markers
            .iter()
            .filter(|m| m.marker_type == 3 && m.palette_index == index as i16)
        {
            let e = &mut list[at];
            if p_flags & 2 != 0 {
                e.adjustable = true;
            }
            if (version < 0x515 || m.difficulty_flags <= difficulty) && compatible {
                e.maximum = e.maximum.saturating_add(1);
                let unplaced = world
                    .marker_unplaced
                    .get(&m.marker_id)
                    .copied()
                    .unwrap_or(m.flags & 1 != 0);
                if !unplaced {
                    e.placed = e.placed.saturating_add(1);
                    if p_flags & 0x12 != 2 {
                        e.minimum = e.minimum.saturating_add(1);
                    }
                }
            }
            if e.maximum == e.minimum {
                e.adjustable = false;
            }
        }
        if version > 0x6ad
            && (list[at].maximum == 0
                || (version != game_options::GAMEPLAY_1_7_1 && !list[at].adjustable))
        {
            list.pop();
        }
    }

    list.sort_by(|a, b| {
        b.adjustable
            .cmp(&a.adjustable)
            .then(b.cost.cmp(&a.cost))
            .then(b.maximum.cmp(&a.maximum))
            .then(if version > game_options::GAMEPLAY_1_6 {
                b.palette.cmp(&a.palette)
            } else {
                std::cmp::Ordering::Equal
            })
    });
    list.truncate(8);

    if list.is_empty() {
        return None;
    }

    let rows = list
        .into_iter()
        .map(|e| UnitTradeRowView {
            monster_def_index: e.monster_def_index,
            cost: e.cost,
            initial_count: e.placed,
            min_count: e.minimum,
            max_count: e.maximum,
            tradable: e.adjustable,
        })
        .collect();

    Some(UnitTradingView {
        available_points: 0,
        rows,
        already_applied,
    })
}

fn world_has_coverage_spans(world: &EngineWorld) -> bool {
    world.media.width > 0 && world.media.rows.iter().any(|row| row.len() > 1)
}

fn resolve_engine_player(world: &EngineWorld, net_id: u8) -> Option<BotPlayerInfo> {
    let target_id = i32::from(net_id);
    let player_index = world
        .players
        .players
        .iter()
        .position(|pl| pl.id == target_id)?;
    let team = i16::from(world.players.players[player_index].team);
    Some(BotPlayerInfo {
        player_index: player_index as i16,
        team,
    })
}

fn engine_team_teammates(world: &EngineWorld, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
    if bot_team < 0 {
        return Vec::new();
    }
    world
        .players
        .players
        .iter()
        .enumerate()
        .filter_map(|(i, pl)| {
            let idx = i as i16;
            (pl.flags & 4 == 0 && i16::from(pl.team) == bot_team && idx != bot_player_index)
                .then_some(idx)
        })
        .collect()
}

fn engine_is_team_captain(world: &EngineWorld, bot_player_index: i16, bot_team: i16) -> bool {
    if bot_team < 0 {
        return false;
    }
    if let Some(team) = world.players.teams.get(bot_team as usize)
        && team.player >= 0
    {
        return team.player == bot_player_index;
    }
    let teammates = engine_team_teammates(world, bot_player_index, bot_team);
    teammates.iter().all(|&other| bot_player_index < other)
}

fn engine_map_cells(world: &EngineWorld) -> (i32, i32) {
    let cw = if world.cells.width > 0 {
        world.cells.width
    } else if world.mesh_cells.0 > 0 {
        world.mesh_cells.0
    } else {
        32
    };
    let ch = if world.cells.height > 0 {
        world.cells.height
    } else if world.mesh_cells.1 > 0 {
        world.mesh_cells.1
    } else {
        32
    };
    (cw, ch)
}

fn engine_map_center(world: &EngineWorld) -> (i32, i32) {
    let cw = world.cells.width.max(world.mesh_cells.0).max(32);
    let ch = world.cells.height.max(world.mesh_cells.1).max(32);
    (
        (cw * WORLD_UNITS_PER_CELL) / 2,
        (ch * WORLD_UNITS_PER_CELL) / 2,
    )
}

fn engine_has_terrain_cells(world: &EngineWorld) -> bool {
    world.cells.width > 0 && world.cells.height > 0 && !world.cells.flags.is_empty()
}

fn engine_has_terrain_heights(world: &EngineWorld) -> bool {
    world.cells.width > 0 && world.cells.height > 0 && !world.heights.is_empty()
}

fn engine_sample_cell_terrain(
    world: &EngineWorld,
    cx: i32,
    cy: i32,
    has_coverage_spans: bool,
) -> CellTerrainSample {
    let idx = world.cells.cell_index(cx, cy);
    let flags = world.cells.flags.get(idx).copied().unwrap_or(0);
    let (phys_h, media_h) = world
        .heights
        .get(idx)
        .map_or((0i32, 0i32), |&(p, m)| (i32::from(p), i32::from(m)));

    if flags & CELL_KILLED != 0 {
        return CellTerrainSample {
            ground_z: phys_h,
            walkable_halves: 0,
            media: MediaDepth::Dry,
            killed: true,
        };
    }

    let (hi, lo) = cell_terrain_types(flags);
    let walkable_halves = u8::from(is_nibble_walkable(hi)) + u8::from(is_nibble_walkable(lo));
    let media = classify_cell_media(world, cx, cy, flags, phys_h, media_h, has_coverage_spans);

    CellTerrainSample {
        ground_z: phys_h,
        walkable_halves,
        media,
        killed: false,
    }
}

pub fn sample_ground_z(world: &EngineWorld, pos: (i32, i32)) -> i32 {
    if world.cells.width <= 0 || world.cells.height <= 0 || world.heights.is_empty() {
        return 0;
    }
    let cx = (pos.0 >> 9).clamp(0, world.cells.width - 1);
    let cy = (pos.1 >> 9).clamp(0, world.cells.height - 1);
    let idx = world.cells.cell_index(cx, cy);
    world.heights.get(idx).map_or(0, |&(p, _)| i32::from(p))
}

pub fn is_point_wet_for_explosives(world: &EngineWorld, pos: (i32, i32)) -> bool {
    engine_is_point_wet_for_explosives(world, pos, world_has_coverage_spans(world))
}

fn engine_is_point_wet_for_explosives(
    world: &EngineWorld,
    pos: (i32, i32),
    has_coverage_spans: bool,
) -> bool {
    if world.cells.width <= 0 || world.cells.height <= 0 || world.cells.flags.is_empty() {
        return false;
    }
    let cx = pos.0 >> 9;
    let cy = pos.1 >> 9;
    if cx < 0 || cy < 0 || cx >= world.cells.width || cy >= world.cells.height {
        return false;
    }
    let idx = world.cells.cell_index(cx, cy);
    let flags = world.cells.flags.get(idx).copied().unwrap_or(0);
    let (phys_h, media_h) = world
        .heights
        .get(idx)
        .map_or((0i32, 0i32), |&(p, m)| (i32::from(p), i32::from(m)));
    if has_coverage_spans && !world.media.point_is_media(pos.0, pos.1) && media_h <= phys_h {
        return false;
    }
    classify_cell_media(world, cx, cy, flags, phys_h, media_h, has_coverage_spans)
        != MediaDepth::Dry
}

fn is_nibble_walkable(t: usize) -> bool {
    t != TERRAIN_WALKING_IMPASSABLE
        && t != TERRAIN_FLYING_IMPASSABLE
        && t != TERRAIN_DEEP_MEDIA_NIBBLE
}

fn classify_cell_media(
    world: &EngineWorld,
    cx: i32,
    cy: i32,
    flags: u16,
    phys_h: i32,
    media_h: i32,
    has_coverage_spans: bool,
) -> MediaDepth {
    let depth = media_h - phys_h;
    let flag_media = flags & CELL_MEDIA != 0;
    if !flag_media && depth <= 0 {
        return MediaDepth::Dry;
    }
    if has_coverage_spans && depth <= 0 {
        let wx = cx * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2;
        let wy = cy * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2;
        if !world.media.point_is_media(wx, wy) {
            return MediaDepth::Dry;
        }
    }
    if depth >= DEEP_MEDIA_THRESHOLD_WU {
        return MediaDepth::Deep;
    }
    if depth <= 0 && flag_media {
        let (hi, lo) = cell_terrain_types(flags);
        if (1..=3).contains(&hi) || (1..=3).contains(&lo) {
            return MediaDepth::Deep;
        }
    }
    MediaDepth::Shallow
}

fn engine_unit_view(world: &EngineWorld, slot: usize) -> Option<UnitView> {
    let m = world.monsters.get(slot)?;
    let def = world.monster_definitions.get(m.definition);
    let alive = def.is_some_and(|d| is_monster_alive_and_present(m, d));
    let invisible = m.flags & MONSTER_FLAG_INVISIBLE != 0;
    let controllable = alive
        && !invisible
        && (m.flags & MONSTER_FLAG_UNCONTROLLABLE == 0)
        && (m.flags_8 & MONSTER_FLAG8_LOCKED_MASK == 0);
    let submerged = m.object.flags & OBJECT_FLAG_MEDIA_SUBMERGED != 0;
    let submerged_hidden = submerged && is_monster_submerged_hidden(world, m);
    let perceivable_by_enemy = alive
        && !invisible
        && (m.flags_8 & MONSTER_FLAG8_MAGICAL_INVISIBLE_MASK == 0)
        && !submerged_hidden;

    let c = world.combat(slot);
    let target_slot = usize::try_from(c.target).ok();
    let health = i32::from(m.object.vitality as i16).max(0);
    let max_health = i32::from(m.object.max_vitality as i16).max(health).max(1);
    let auto_engage_range = def.map_or(0, |d| {
        i32::from(d.ai.engage_distance).max(i32::from(d.ai.alert_radius))
    });

    let active_special_order = (m.flags & 0x0080_0000 != 0)
        && match target_slot {
            Some(ts) => {
                ts != slot
                    && world
                        .monsters
                        .get(ts)
                        .and_then(|tm| {
                            world
                                .monster_definitions
                                .get(tm.definition)
                                .map(|td| is_monster_alive_and_present(tm, td))
                        })
                        .unwrap_or(false)
            }
            None => matches!(m.mode, 2..=5 | 7 | 8),
        };

    Some(UnitView {
        slot,
        id: m.identifier as u16,
        definition: m.definition,
        player_index: m.owner,
        team: m.team,
        position: m.position,
        z: m.object.z,
        velocity: estimate_monster_velocity(m),
        facing: m.facing,
        health,
        max_health,
        alive,
        controllable,
        invisible,
        perceivable_by_enemy,
        submerged,
        in_melee_swing: matches!(m.mode, 7 | 8),
        has_target_order: m.flags & 0x08 != 0,
        target_slot,
        has_attack_location_order: m.flags & 0x10 != 0,
        attack_location: c.location,
        skip_ranged_squad_move: active_special_order,
        auto_engage_range,
        is_vip: m.flags_8 & MONSTER_FLAG8_NETGAME_TARGET != 0,
        is_prey: m.flags_8 & MONSTER_FLAG8_HUNTING_PREY != 0,
    })
}

fn myth2_objective_flag_view(
    world: &EngineWorld,
    flag: &mandrake_sim::flags::Flag,
    extra_flights: &[Box<FlightProjectile>],
    extra_dormant: &[DormantObject],
) -> ObjectiveFlagView {
    let object_index = i16::try_from(flag.object).unwrap_or(-1);
    let object_identifier =
        find_myth2_object_identifier(world, flag.object, extra_flights, extra_dormant);
    let touched_mask = if flag.number >= 0 {
        let bit = 1u32 << (flag.number as u32 & 0x1f);
        let mut mask = 0u32;
        for (t, s) in world.statistics.team_scores.iter().enumerate().take(32) {
            if s.numbers_taken & bit != 0 {
                mask |= 1u32 << (t as u32);
            }
        }
        mask
    } else {
        0
    };
    ObjectiveFlagView {
        position: flag.position,
        holder_team: flag.team,
        original_team: flag.original_team,
        is_movable_ball: flag.kind != 0,
        object_index,
        object_identifier,
        touched_mask,
    }
}

fn find_myth2_object_identifier(
    world: &EngineWorld,
    object_index: i32,
    extra_flights: &[Box<FlightProjectile>],
    extra_dormant: &[DormantObject],
) -> i16 {
    if let Some(sc) = world
        .scenery
        .iter()
        .find(|s| !s.deleted && s.object.index == object_index)
    {
        return sc.object.identifier;
    }
    if let Some(d) = extra_dormant
        .iter()
        .chain(world.dormant_objects.iter())
        .find(|d| d.object.index == object_index)
    {
        return d.object.identifier;
    }
    if let Some(f) = extra_flights
        .iter()
        .chain(world.projectile_records.iter())
        .find(|f| f.shape.as_ref().is_some_and(|o| o.index == object_index))
        && let Some(shape) = f.shape.as_ref()
    {
        return shape.identifier;
    }
    if let Some(p) = world
        .projectiles
        .iter()
        .find(|p| p.object.index == object_index)
    {
        return p.object.identifier;
    }
    0
}

fn is_monster_submerged_hidden(world: &EngineWorld, m: &EngineMonster) -> bool {
    let (cx, cy) = (m.position.0 >> 9, m.position.1 >> 9);
    if world.cells.width > 0
        && world.cells.height > 0
        && cx >= 0
        && cy >= 0
        && cx < world.cells.width
        && cy < world.cells.height
    {
        let media_h = world
            .heights
            .get(world.cells.cell_index(cx, cy))
            .map_or(0, |h| i32::from(h.1));
        let top_bound = world
            .collections
            .get(&m.object.collection)
            .and_then(|hdrs| m.object.bounds(hdrs))
            .map_or(WORLD_UNITS_PER_CELL, |(_, _, top)| {
                i32::from(top).max(WORLD_UNITS_PER_CELL / 2)
            });
        return media_h > m.object.z + top_bound;
    }
    false
}

pub fn estimate_monster_velocity(m: &EngineMonster) -> (i32, i32) {
    let vx = i32::from(m.object.velocity[0]);
    let vy = i32::from(m.object.velocity[1]);
    if vx != 0 || vy != 0 {
        return (vx, vy);
    }
    if matches!(m.mode, 2..=5) && m.speed > 0 {
        let t = trig_tables();
        let idx = ((m.facing.wrapping_add(0x20)) >> 6) as usize & 0x3ff;
        let wx = (i32::from(t.cosine[idx]) * i32::from(m.speed)) >> 14;
        let wy = (i32::from(t.sine[idx]) * i32::from(m.speed)) >> 14;
        return (wx, wy);
    }
    (0, 0)
}

pub fn flight_tracking_key(proj: &FlightProjectile, fallback_slot: usize) -> i32 {
    if let Some(shape) = proj.shape.as_ref()
        && shape.index != -1
    {
        shape.index
    } else if proj.index != 0 {
        proj.index
    } else if proj.id != 0 {
        (proj.id as i32) ^ 0x4000_0000
    } else {
        (fallback_slot as i32) ^ 0x2000_0000
    }
}

fn flight_view(
    world: &EngineWorld,
    proj: &FlightProjectile,
    fallback_slot: usize,
) -> ProjectileFlightView {
    let o = &proj.object;
    let gravity = world
        .catalog
        .flights
        .get(&proj.definition)
        .map_or(-2, |fd| {
            let g = i32::from(fd.physics.gravity);
            if g == 0 { -2 } else { g }
        });
    let owner_team = usize::try_from(proj.owner)
        .ok()
        .and_then(|idx| world.monsters.get(idx))
        .map(|m| m.team);
    let target_slot = proj.target.and_then(|t| usize::try_from(t).ok());

    ProjectileFlightView {
        tracking_key: flight_tracking_key(proj, fallback_slot),
        position: (o.x, o.y),
        z: o.z,
        velocity: (i32::from(o.vx), i32::from(o.vy), i32::from(o.vz)),
        gravity,
        countdown: i32::from(proj.countdown),
        at_rest: o.shape_flags & OBJECT_AT_REST != 0,
        explosive_blast_radius: is_explosive_projectile(&world.catalog, proj.definition),
        is_high_damage_linear: is_high_damage_linear_projectile(&world.catalog, proj.definition),
        media_extinguished: is_projectile_extinguished_by_media(&world.catalog, proj.definition),
        owner_team,
        target_slot,
    }
}

fn resolve_healer_action(world: &EngineWorld, healer_idx: usize) -> Option<HealerAction> {
    let c = world.combat(healer_idx);
    if c.carried != -1
        && let Some(held) = world
            .projectiles
            .iter()
            .find(|p| p.object.index == i32::from(c.carried))
        && (held.object.charges > 0 || held.object.charges == -1)
        && let Some(atk) = projectile_heals_or_artifact_heals(&world.catalog, held.definition)
    {
        return Some(HealerAction::Ready {
            untargeted: atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0,
        });
    }

    for (slot_idx, &obj_idx) in c.inventory.objects().iter().enumerate() {
        if obj_idx == -1 {
            continue;
        }
        let Some(held) = world
            .projectiles
            .iter()
            .find(|p| p.object.index == i32::from(obj_idx))
        else {
            continue;
        };
        if (held.object.charges > 0 || held.object.charges == -1)
            && projectile_heals_or_artifact_heals(&world.catalog, held.definition).is_some()
        {
            let def_index = world.projectile_definition_index(held.definition);
            if def_index >= 0 {
                return Some(HealerAction::EquipInventorySlot {
                    projectile_def_index: def_index,
                    slot: slot_idx as i16,
                });
            }
        }
    }

    let def = world
        .monsters
        .get(healer_idx)
        .and_then(|m| world.monster_definitions.get(m.definition))?;
    for atk in &def.ai.attacks {
        if attack_is_healing(&world.catalog, atk) && c.mana >= atk.mana {
            return Some(HealerAction::Ready {
                untargeted: atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0,
            });
        }
    }

    None
}

fn myth2_attack_usable(world: &EngineWorld, unit_slot: usize, atk: &AttackDefinition) -> bool {
    let c = world.combat(unit_slot);
    if atk.flags & ATTACK_FLAG_USES_CARRIED != 0 && c.carried == -1 {
        return false;
    }
    if atk.flags & ATTACK_FLAG_USES_AMMO != 0 {
        if atk.repetitions >= 0 {
            if c.ammunition == 0 {
                return false;
            }
        } else if c.ammunition > 0 && atk.flags & ATTACK_FLAG_SPECIAL == 0 {
            return false;
        }
    }
    if atk.mana > 0 && c.mana < atk.mana {
        return false;
    }
    if atk.mana < 0 {
        let Some(def) = world
            .monsters
            .get(unit_slot)
            .and_then(|m| world.monster_definitions.get(m.definition))
        else {
            return false;
        };
        return i32::from(c.mana) <= i32::from(atk.mana) + i32::from(def.ai.word(0x214));
    }
    true
}

fn myth2_is_satchel_trap_attack(
    catalog: &ProjectileCatalog,
    atk: &AttackDefinition,
    traits: ProjectileTraits,
) -> bool {
    atk.flags & ATTACK_FLAG_SPECIAL != 0
        && atk.flags & ATTACK_FLAG_SELF_UNTARGETED == 0
        && atk.flags & ATTACK_FLAG_USES_AMMO != 0
        && i32::from(atk.maximum_range) <= 3 * WORLD_UNITS_PER_CELL
        && !attack_is_healing(catalog, atk)
        && traits.is_explosive()
}

fn myth2_attack_to_action(
    catalog: &ProjectileCatalog,
    atk: &AttackDefinition,
    attack_location_only: bool,
) -> Option<UnitSpecialAction> {
    if attack_is_healing(catalog, atk) {
        return None;
    }
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = atk
        .projectile
        .map(|p| inspect_projectile_tree(catalog, p, 0, &mut visited))
        .unwrap_or_default();
    if !traits.deals_positive_damage && !traits.is_explosive() {
        return None;
    }
    let media_extinguished = atk
        .projectile
        .is_some_and(|p| is_projectile_extinguished_by_media(catalog, p));
    let blast_radius_wu = if traits.is_explosive() {
        traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU)
    } else {
        traits.blast_radius.max(0)
    };
    if atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0 {
        return Some(UnitSpecialAction::ReadyUntargeted {
            effect_radius_wu: blast_radius_wu
                .max(i32::from(atk.maximum_range))
                .max(2 * WORLD_UNITS_PER_CELL),
            friendly_fire_hazard: traits.is_explosive() || blast_radius_wu > 0,
        });
    }
    let projectile_speed = i32::from(atk.velocity)
        .max(traits.speed)
        .max(DEFAULT_PROJECTILE_SPEED_WU);
    Some(UnitSpecialAction::ReadyTargeted {
        min_range_wu: i32::from(atk.minimum_range).max(0),
        range_wu: i32::from(atk.maximum_range).max(WORLD_UNITS_PER_CELL),
        blast_radius_wu,
        projectile_speed,
        media_extinguished,
        high_arc: traits.is_explosive() && !traits.has_chain_lightning && !attack_location_only,
        attack_location_only,
        use_special_flag: atk.flags & ATTACK_FLAG_SPECIAL != 0,
    })
}

fn myth2_action_to_equip(
    action: UnitSpecialAction,
    projectile_def_index: i16,
    slot: i16,
) -> Option<UnitSpecialAction> {
    match action {
        UnitSpecialAction::ReadyTargeted {
            range_wu,
            blast_radius_wu,
            media_extinguished,
            high_arc,
            ..
        } => Some(UnitSpecialAction::EquipInventorySlot {
            projectile_def_index,
            slot,
            range_wu,
            blast_radius_wu,
            media_extinguished,
            high_arc,
            untargeted: false,
        }),
        UnitSpecialAction::ReadyUntargeted {
            effect_radius_wu, ..
        } => Some(UnitSpecialAction::EquipInventorySlot {
            projectile_def_index,
            slot,
            range_wu: effect_radius_wu,
            blast_radius_wu: effect_radius_wu,
            media_extinguished: false,
            high_arc: false,
            untargeted: true,
        }),
        UnitSpecialAction::EquipInventorySlot { .. } => None,
    }
}

fn resolve_scavenged_item_action(
    world: &EngineWorld,
    unit_slot: usize,
) -> Option<UnitSpecialAction> {
    let m = world.monsters.get(unit_slot)?;
    let def = world.monster_definitions.get(m.definition)?;
    let c = world.combat(unit_slot);

    if c.carried != -1
        && let Some(held) = world
            .projectiles
            .iter()
            .find(|p| p.object.index == i32::from(c.carried))
        && (held.object.charges > 0 || held.object.charges == -1)
    {
        if let Some(atk) = artifact_attack_for_projectile(&world.catalog, held.definition)
            && !attack_is_healing(&world.catalog, &atk)
            && (atk.mana <= 0 || c.mana >= atk.mana)
            && let Some(action) = myth2_attack_to_action(&world.catalog, &atk, false)
        {
            return Some(action);
        }
        for atk in &def.ai.attacks {
            if atk.flags & ATTACK_FLAG_USES_CARRIED != 0
                && !attack_is_healing(&world.catalog, atk)
                && myth2_attack_usable(world, unit_slot, atk)
                && let Some(action) = myth2_attack_to_action(&world.catalog, atk, false)
            {
                return Some(action);
            }
        }
    }

    for (slot_idx, &obj_idx) in c.inventory.objects().iter().enumerate() {
        if obj_idx == -1 || obj_idx == c.carried {
            continue;
        }
        let Some(held) = world
            .projectiles
            .iter()
            .find(|p| p.object.index == i32::from(obj_idx))
        else {
            continue;
        };
        if held.object.charges <= 0 && held.object.charges != -1 {
            continue;
        }
        let def_index = world.projectile_definition_index(held.definition);
        if def_index < 0 {
            continue;
        }
        if let Some(atk) = artifact_attack_for_projectile(&world.catalog, held.definition)
            && !attack_is_healing(&world.catalog, &atk)
            && (atk.mana <= 0 || c.mana >= atk.mana)
            && let Some(action) = myth2_attack_to_action(&world.catalog, &atk, false)
        {
            return myth2_action_to_equip(action, def_index, slot_idx as i16);
        }
    }

    None
}

fn resolve_satchel_trap_action(world: &EngineWorld, unit_slot: usize) -> Option<UnitSpecialAction> {
    let m = world.monsters.get(unit_slot)?;
    let def = world.monster_definitions.get(m.definition)?;
    for atk in &def.ai.attacks {
        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = atk
            .projectile
            .map(|p| inspect_projectile_tree(&world.catalog, p, 0, &mut visited))
            .unwrap_or_default();
        if myth2_is_satchel_trap_attack(&world.catalog, atk, traits)
            && myth2_attack_usable(world, unit_slot, atk)
        {
            return myth2_attack_to_action(&world.catalog, atk, true);
        }
    }
    None
}

fn resolve_combat_special_action(
    world: &EngineWorld,
    unit_slot: usize,
) -> Option<UnitSpecialAction> {
    let m = world.monsters.get(unit_slot)?;
    let def = world.monster_definitions.get(m.definition)?;
    let c = world.combat(unit_slot);

    if c.special >= 0
        && c.carried == -1
        && let Some((_, arti_raw)) = world.catalog.artifacts.get(c.special as usize)
        && arti_raw.len() >= 0x94
        && i32::from_be_bytes([arti_raw[0], arti_raw[1], arti_raw[2], arti_raw[3]]) & 1 != 0
        && i16::from_be_bytes([arti_raw[0x0a], arti_raw[0x0b]]) == 0
    {
        let atk = AttackDefinition::at(arti_raw, 0x54);
        if (atk.mana <= 0 || c.mana >= atk.mana)
            && let Some(action) = myth2_attack_to_action(&world.catalog, &atk, false)
        {
            return Some(action);
        }
    }

    for atk in &def.ai.attacks {
        if atk.flags & ATTACK_FLAG_SPECIAL == 0 || atk.flags & ATTACK_FLAG_USES_CARRIED != 0 {
            continue;
        }
        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = atk
            .projectile
            .map(|p| inspect_projectile_tree(&world.catalog, p, 0, &mut visited))
            .unwrap_or_default();
        if myth2_is_satchel_trap_attack(&world.catalog, atk, traits) {
            continue;
        }
        if !myth2_attack_usable(world, unit_slot, atk) {
            continue;
        }
        if let Some(action) = myth2_attack_to_action(&world.catalog, atk, false) {
            return Some(action);
        }
    }

    None
}

pub fn is_monster_alive_and_present(m: &EngineMonster, def: &MonsterDefinition) -> bool {
    if m.identifier == 0
        || m.object.no_shape
        || m.object.flags & OBJECT_FLAG_NO_SHAPE != 0
        || matches!(m.mode, MONSTER_MODE_DYING | MONSTER_MODE_DEAD)
    {
        return false;
    }
    if (m.object.vitality as i16) <= 0 {
        return false;
    }
    if m.flags_8 & MONSTER_FLAG8_NONCOMBATANT != 0 {
        return false;
    }
    if def.ai.untargetable()
        || (matches!(def.field_1b6, 5 | 6) && m.flags_8 & MONSTER_FLAG8_HUNTING_PREY == 0)
    {
        return false;
    }
    if def.speed <= 0
        && m.speed <= 0
        && def.ai.attacks.is_empty()
        && def.inventory.is_none()
        && m.flags_8 & (MONSTER_FLAG8_NETGAME_TARGET | MONSTER_FLAG8_HUNTING_PREY) == 0
    {
        return false;
    }
    true
}

pub fn is_friendly_controllable(
    world: &EngineWorld,
    monster_idx: usize,
    bot_player_index: i16,
    bot_team: i16,
) -> bool {
    let Some(m) = world.monsters.get(monster_idx) else {
        return false;
    };
    let Some(def) = world.monster_definitions.get(m.definition) else {
        return false;
    };
    if !is_monster_alive_and_present(m, def) {
        return false;
    }
    if m.owner != bot_player_index && m.team != bot_team {
        return false;
    }
    if m.flags & (MONSTER_FLAG_UNCONTROLLABLE | MONSTER_FLAG_INVISIBLE) != 0 {
        return false;
    }
    if m.flags_8 & MONSTER_FLAG8_LOCKED_MASK != 0 {
        return false;
    }
    true
}

pub fn is_friendly_or_allied_present(
    world: &EngineWorld,
    monster_idx: usize,
    bot_team: i16,
) -> bool {
    let Some(m) = world.monsters.get(monster_idx) else {
        return false;
    };
    let Some(def) = world.monster_definitions.get(m.definition) else {
        return false;
    };
    if !is_monster_alive_and_present(m, def) {
        return false;
    }
    if m.flags & MONSTER_FLAG_INVISIBLE != 0 {
        return false;
    }
    m.team >= 0 && (m.team == bot_team || world.teams_are_allied(bot_team, m.team))
}

pub fn is_enemy_perceivable(world: &EngineWorld, monster_idx: usize, bot_team: i16) -> bool {
    let Some(m) = world.monsters.get(monster_idx) else {
        return false;
    };
    let Some(def) = world.monster_definitions.get(m.definition) else {
        return false;
    };
    if !is_monster_alive_and_present(m, def) {
        return false;
    }
    if m.flags_8 & MONSTER_FLAG8_HUNTING_PREY != 0 && world.game_type == GAME_TYPE_HUNTING {
        if m.team == bot_team || (m.team >= 0 && world.teams_are_allied(bot_team, m.team)) {
            return false;
        }
    } else if m.team < 0 || m.team == bot_team || world.teams_are_allied(bot_team, m.team) {
        return false;
    }
    if m.flags & MONSTER_FLAG_INVISIBLE != 0 {
        return false;
    }
    if m.flags_8 & MONSTER_FLAG8_MAGICAL_INVISIBLE_MASK != 0 {
        return false;
    }
    if m.object.flags & OBJECT_FLAG_MEDIA_SUBMERGED != 0 && is_monster_submerged_hidden(world, m) {
        return false;
    }
    true
}

pub fn monster_combat_value(m: &EngineMonster, profile: &UnitProfile) -> i32 {
    let hp = i32::from(m.object.vitality as i16).max(0);
    let max_hp = i32::from(m.object.max_vitality as i16).max(hp).max(1);
    ((i64::from(hp) * i64::from(profile.unit_weight)) / i64::from(max_hp)).max(1) as i32
}

pub fn monster_hp_percent(m: &EngineMonster) -> i32 {
    let hp = i32::from(m.object.vitality as i16).max(0);
    let max_hp = i32::from(m.object.max_vitality as i16).max(hp).max(1);
    ((i64::from(hp) * 100) / i64::from(max_hp)) as i32
}

pub fn classify_monster(world: &EngineWorld, monster_idx: usize) -> UnitProfile {
    let Some(m) = world.monsters.get(monster_idx) else {
        return default_melee_profile();
    };
    let base = classify_definition(world, m.definition);
    refine_monster_runtime_profile(world, monster_idx, base)
}

pub fn classify_definition(world: &EngineWorld, def_idx: usize) -> UnitProfile {
    let Some(def) = world.monster_definitions.get(def_idx) else {
        return default_melee_profile();
    };

    let mut attacks: Vec<AttackDefinition> = def.ai.attacks.clone();
    if let Some(inv_group) = def.inventory
        && let Some(group) = world.catalog.groups.get(&inv_group)
    {
        for part in &group.parts {
            for proj_tag in [part.projectile, part.projectile_18].into_iter().flatten() {
                if let Some(arti_atk) = artifact_attack_for_projectile(&world.catalog, proj_tag) {
                    attacks.push(arti_atk);
                }
            }
        }
    }

    classify_from_attacks(def, &attacks, &world.catalog)
}

pub fn is_explosive_projectile(catalog: &ProjectileCatalog, proj_tag: FourCC) -> Option<i32> {
    let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
    let traits = inspect_projectile_tree(catalog, proj_tag, 0, &mut visited);
    if traits.is_explosive() {
        Some(traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU))
    } else {
        None
    }
}

pub fn is_projectile_extinguished_by_media(catalog: &ProjectileCatalog, proj_tag: FourCC) -> bool {
    catalog
        .projectiles
        .get(&proj_tag)
        .is_some_and(|p| p.flags & PROJECTILE_FLAG_MEDIA_EXTINGUISHED != 0)
}

fn is_projectile_flat_trajectory(catalog: &ProjectileCatalog, proj_tag: FourCC) -> bool {
    if let Some(proj) = catalog.projectiles.get(&proj_tag) {
        if proj.flags & (PROJECTILE_FLAG_HOMING | PROJECTILE_FLAG_LIGHTNING) != 0
            || lightning_tag(proj).is_some()
            || catalog.lightnings.contains_key(&proj.tag_id)
        {
            return true;
        }
        if proj
            .object
            .and_then(|o| catalog.objects.get(&o))
            .is_some_and(|obj| obj.flags & OBJECT_FLAG_FOLLOWS_GROUND != 0)
        {
            return true;
        }
    }
    if let Some(fd) = catalog.flights.get(&proj_tag)
        && (fd.physics.gravity >= 0 || fd.physics.flags & OBJECT_FLAG_FOLLOWS_GROUND != 0)
    {
        return true;
    }
    false
}

pub fn is_high_damage_linear_projectile(catalog: &ProjectileCatalog, proj_tag: FourCC) -> bool {
    let Some(proj) = catalog.projectiles.get(&proj_tag) else {
        return false;
    };
    if proj.detonates_at_creation() || !proj.damage.deals_damage() {
        return false;
    }
    let max_dmg =
        i32::from(proj.damage.damage_lower_bound) + i32::from(proj.damage.damage_delta).max(0);
    max_dmg >= HIGH_DAMAGE_LINEAR_THRESHOLD
}

pub fn projectile_heals_or_artifact_heals(
    catalog: &ProjectileCatalog,
    proj_tag: FourCC,
) -> Option<AttackDefinition> {
    if let Some(atk) = artifact_attack_for_projectile(catalog, proj_tag)
        && attack_is_healing(catalog, &atk)
    {
        return Some(atk);
    }
    if let Some(proj) = catalog.projectiles.get(&proj_tag)
        && proj.damage.deals_damage()
        && proj.damage.damage_lower_bound < 0
    {
        let mut synth = AttackDefinition {
            flags: ATTACK_FLAG_SPECIAL,
            miss_fraction: 0,
            projectile: Some(proj_tag),
            minimum_range: 0,
            maximum_range: WORLD_UNITS_PER_CELL as i16,
            sequences: [(0, -1); 4],
            repetitions: 0,
            velocity: 0,
            velocity_delta: 0,
            error: 0,
            error_experience: 0,
            recovery: 0,
            recovery_experience: 0,
            flags_3c: ATTACK_FLAG3C_FRIENDLY_SPECIAL,
            mana: 0,
        };
        if proj.flags & PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET != 0 {
            synth.flags |= ATTACK_FLAG_SELF_UNTARGETED;
        }
        return Some(synth);
    }
    None
}

pub fn refine_monster_runtime_profile(
    world: &EngineWorld,
    monster_idx: usize,
    mut base: UnitProfile,
) -> UnitProfile {
    if let Some(m) = world.monsters.get(monster_idx)
        && base.base_speed <= 0
    {
        base.base_speed = i32::from(m.speed).max(0);
    }
    let c = world.combat(monster_idx);
    if c.special >= 0
        && let Some((_, arti_raw)) = world.catalog.artifacts.get(c.special as usize)
        && arti_raw.len() >= 0x94
        && i32::from_be_bytes([arti_raw[0], arti_raw[1], arti_raw[2], arti_raw[3]]) & 1 != 0
    {
        let atk = AttackDefinition::at(arti_raw, 0x54);
        if attack_is_healing(&world.catalog, &atk) {
            base.role = UnitRole::HealerSupport;
            base.heal_untargeted = atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0;
            base.unit_weight = base.unit_weight.max(350);
            return base;
        }
    }

    for &obj_idx in std::iter::once(&c.carried).chain(c.inventory.objects().iter()) {
        if obj_idx == -1 {
            continue;
        }
        let Some(held) = world
            .projectiles
            .iter()
            .find(|p| p.object.index == i32::from(obj_idx))
        else {
            continue;
        };
        if let Some(heal_atk) = projectile_heals_or_artifact_heals(&world.catalog, held.definition)
        {
            base.role = UnitRole::HealerSupport;
            base.heal_untargeted = heal_atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0;
            base.unit_weight = base.unit_weight.max(350);
            return base;
        }
    }

    base
}

fn classify_from_attacks(
    def: &MonsterDefinition,
    attacks: &[AttackDefinition],
    catalog: &ProjectileCatalog,
) -> UnitProfile {
    let mut has_detonator = false;
    let mut det_untargeted = false;
    let mut det_blast = 0i32;

    let mut has_healer = false;
    let mut heal_untargeted = false;
    let mut can_throw_carried = false;

    let mut has_primary_explosive = false;
    let mut has_special_explosive = false;
    let mut explosive_duds_in_water = false;
    let mut explosive_flat_trajectory = false;
    let mut max_blast = 0i32;

    let mut best_combat_max_range = 0i32;
    let mut best_combat_min_range = 0i32;
    let mut best_primary_max_range = 0i32;
    let mut best_proj_speed = 0i32;
    let mut best_recovery_ticks = 0i32;
    let mut has_non_suicide_ranged = false;
    let mut has_primary_ranged = false;
    let mut primary_damage_mod_mask = 0u16;
    let mut fallback_damage_mod_mask = 0u16;

    for atk in attacks {
        if atk.flags & ATTACK_FLAG_USES_CARRIED != 0 {
            can_throw_carried = true;
            continue;
        }
        if attack_is_healing(catalog, atk) {
            has_healer = true;
            heal_untargeted |= atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0;
            continue;
        }

        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = atk
            .projectile
            .map(|p| inspect_projectile_tree(catalog, p, 0, &mut visited))
            .unwrap_or_default();
        let media_extinguished = atk
            .projectile
            .is_some_and(|p| is_projectile_extinguished_by_media(catalog, p));

        let atk_max = i32::from(atk.maximum_range).max(0);
        let atk_min = i32::from(atk.minimum_range).max(0);
        let untargeted_self = atk.flags & ATTACK_FLAG_SELF_UNTARGETED != 0;

        let is_suicide_atk = (untargeted_self
            && (traits.deals_positive_damage
                || traits.detonates_without_target
                || traits.blast_radius > 0))
            || (traits.detonates_without_target
                && atk_max <= 3 * WORLD_UNITS_PER_CELL
                && (traits.blast_radius >= MIN_SIGNIFICANT_AOE_RADIUS_WU
                    || traits.has_bouncing_submunitions));

        if is_suicide_atk {
            has_detonator = true;
            det_untargeted |= untargeted_self;
            det_blast = det_blast.max(traits.blast_radius.max(3 * WORLD_UNITS_PER_CELL));
            continue;
        }

        let is_special_atk = atk.flags & ATTACK_FLAG_SPECIAL != 0;
        if atk_max > MELEE_RANGE_THRESHOLD_WU {
            has_non_suicide_ranged = true;
            if !is_special_atk {
                has_primary_ranged = true;
            }
        }
        if !is_special_atk {
            best_primary_max_range = best_primary_max_range.max(atk_max);
        }
        if atk_max > best_combat_max_range {
            best_combat_max_range = atk_max;
            best_combat_min_range = atk_min;
            best_recovery_ticks = i32::from(atk.recovery).max(0);
            if !is_special_atk {
                primary_damage_mod_mask = traits.damage_mod_mask;
            }
            fallback_damage_mod_mask = traits.damage_mod_mask;
        } else if atk_max == best_combat_max_range {
            best_combat_min_range = atk_min;
            best_recovery_ticks = i32::from(atk.recovery).max(0);
            if !is_special_atk {
                primary_damage_mod_mask |= traits.damage_mod_mask;
            }
            fallback_damage_mod_mask |= traits.damage_mod_mask;
        }

        let speed = i32::from(atk.velocity)
            .max(traits.speed)
            .max(DEFAULT_PROJECTILE_SPEED_WU);
        best_proj_speed = best_proj_speed.max(speed);

        if traits.is_explosive() && atk_max > MELEE_RANGE_THRESHOLD_WU {
            if is_special_atk {
                has_special_explosive = true;
            } else {
                has_primary_explosive = true;
            }
            explosive_duds_in_water |= media_extinguished;
            explosive_flat_trajectory |= atk
                .projectile
                .is_some_and(|p| is_projectile_flat_trajectory(catalog, p));
            max_blast = max_blast.max(traits.blast_radius.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU));
        }
    }

    let role = if has_detonator && !has_non_suicide_ranged {
        UnitRole::Detonator
    } else if has_healer && !has_primary_ranged {
        UnitRole::HealerSupport
    } else if has_primary_explosive
        || (has_special_explosive && !has_primary_ranged && best_primary_max_range == 0)
    {
        UnitRole::ExplosiveArtillery
    } else if best_combat_max_range > MELEE_RANGE_THRESHOLD_WU {
        UnitRole::RangedDirect
    } else {
        UnitRole::MeleeVanguard
    };

    let max_range = match role {
        UnitRole::Detonator => WORLD_UNITS_PER_CELL,
        _ if best_combat_max_range > 0 => best_combat_max_range,
        _ => WORLD_UNITS_PER_CELL,
    };
    let blast_radius = match role {
        UnitRole::Detonator => det_blast.max(3 * WORLD_UNITS_PER_CELL),
        UnitRole::ExplosiveArtillery => max_blast.max(DEFAULT_EXPLOSIVE_BLAST_RADIUS_WU),
        _ => 0,
    };
    let unit_weight = compute_unit_weight(def, role);

    UnitProfile {
        role,
        min_range: best_combat_min_range,
        max_range,
        blast_radius,
        projectile_speed: best_proj_speed.max(DEFAULT_PROJECTILE_SPEED_WU),
        unit_weight,
        base_speed: i32::from(def.speed).max(0),
        attack_recovery_ticks: best_recovery_ticks,
        duds_in_water: role == UnitRole::ExplosiveArtillery && explosive_duds_in_water,
        flat_trajectory_explosive: role == UnitRole::ExplosiveArtillery
            && explosive_flat_trajectory,
        self_detonation_untargeted: det_untargeted,
        heal_untargeted,
        is_undead: def.flags & MONSTER_DEF_FLAG_UNDEAD != 0,
        can_throw_carried,
        primary_damage_mod_mask: if primary_damage_mod_mask != 0 {
            primary_damage_mod_mask
        } else {
            fallback_damage_mod_mask
        },
    }
}

fn engine_unit_damage_modifiers(world: &EngineWorld, unit_slot: usize) -> [i16; 9] {
    if unit_slot >= world.monsters.len() {
        return [NORMAL_DAMAGE_MODIFIER; 9];
    }
    world
        .effect_modifiers(unit_slot)
        .unwrap_or([NORMAL_DAMAGE_MODIFIER; 9])
}

fn compute_unit_weight(def: &MonsterDefinition, role: UnitRole) -> i32 {
    let tag_cost = i32::from(def.ai.word(0x1f6));
    if tag_cost > 0 {
        return tag_cost * 100;
    }
    let base_hp = i32::from(def.object_vitality).max(200);
    let role_bonus = match role {
        UnitRole::MeleeVanguard => 100,
        UnitRole::RangedDirect => 150,
        UnitRole::ExplosiveArtillery => 250,
        UnitRole::Detonator => 150,
        UnitRole::HealerSupport => 200,
    };
    (base_hp / 2 + role_bonus).clamp(150, 2500)
}

fn attack_is_healing(catalog: &ProjectileCatalog, atk: &AttackDefinition) -> bool {
    if atk.flags & ATTACK_FLAG_USES_CARRIED != 0 {
        return false;
    }
    if let Some(proj_tag) = atk.projectile
        && let Some(proj) = catalog.projectiles.get(&proj_tag)
    {
        if proj.damage.deals_damage() && proj.damage.damage_lower_bound < 0 {
            return true;
        }
        let mut visited = [FourCC([0; 4]); MAX_PROJ_TREE_DEPTH + 1];
        let traits = inspect_projectile_tree(catalog, proj_tag, 0, &mut visited);
        if traits.deals_positive_damage || traits.is_explosive() {
            return false;
        }
    }
    atk.flags & ATTACK_FLAG_SPECIAL != 0 && atk.flags_3c & ATTACK_FLAG3C_FRIENDLY_SPECIAL != 0
}

fn artifact_attack_for_projectile(
    catalog: &ProjectileCatalog,
    proj_tag: FourCC,
) -> Option<AttackDefinition> {
    let proj = catalog.projectiles.get(&proj_tag)?;
    let arti_bytes: [u8; 4] = proj.raw.get(0x78..0x7c)?.try_into().ok()?;
    let raw_val = u32::from_be_bytes(arti_bytes);
    if raw_val == 0 || raw_val == u32::MAX {
        return None;
    }
    let arti_tag = FourCC::new(arti_bytes);
    let (_, arti_raw) = catalog.artifacts.iter().find(|(t, _)| *t == arti_tag)?;
    if arti_raw.len() < 0x94 {
        return None;
    }
    let arti_flags = u32::from_be_bytes([arti_raw[0], arti_raw[1], arti_raw[2], arti_raw[3]]);
    if arti_flags & 1 == 0 {
        return None;
    }
    Some(AttackDefinition::at(arti_raw, 0x54))
}

#[derive(Debug, Clone, Copy, Default)]
struct ProjectileTraits {
    deals_positive_damage: bool,
    blast_radius: i32,
    area_flag: bool,
    has_chain_lightning: bool,
    has_bouncing_submunitions: bool,
    detonates_without_target: bool,
    speed: i32,
    damage_mod_mask: u16,
}

impl ProjectileTraits {
    fn is_explosive(&self) -> bool {
        self.blast_radius >= MIN_SIGNIFICANT_AOE_RADIUS_WU
            || (self.area_flag && self.blast_radius > 0)
            || self.has_chain_lightning
            || self.has_bouncing_submunitions
    }
}

fn inspect_projectile_tree(
    catalog: &ProjectileCatalog,
    proj_tag: FourCC,
    depth: usize,
    visited: &mut [FourCC; MAX_PROJ_TREE_DEPTH + 1],
) -> ProjectileTraits {
    if depth > MAX_PROJ_TREE_DEPTH || visited[..depth].contains(&proj_tag) {
        return ProjectileTraits::default();
    }
    let Some(proj) = catalog.projectiles.get(&proj_tag) else {
        return ProjectileTraits::default();
    };
    visited[depth] = proj_tag;

    let mut out = direct_projectile_traits(catalog, proj);

    for child_proj in [proj.projectile_14, proj.projectile_5c]
        .into_iter()
        .flatten()
    {
        let sub = inspect_projectile_tree(catalog, child_proj, depth + 1, visited);
        merge_sub_traits(&mut out, &sub, 1, false);
    }

    for group_tag in [proj.detonation_group]
        .into_iter()
        .chain(proj.groups)
        .flatten()
    {
        let Some(group) = catalog.groups.get(&group_tag) else {
            continue;
        };
        for part in &group.parts {
            let count = i32::from(part.count().0).max(1) + i32::from(part.count().1).max(0);
            for sub_tag in [part.projectile, part.projectile_18].into_iter().flatten() {
                let is_mobile_sub = catalog
                    .projectiles
                    .get(&sub_tag)
                    .is_some_and(|sp| !sp.detonates_at_creation());
                let sub = inspect_projectile_tree(catalog, sub_tag, depth + 1, visited);
                merge_sub_traits(&mut out, &sub, count, is_mobile_sub);
            }
        }
    }

    out
}

fn direct_projectile_traits(
    catalog: &ProjectileCatalog,
    proj: &ProjectileDefinition,
) -> ProjectileTraits {
    let dmg = proj.damage;
    let positive_dmg = dmg.deals_damage()
        && (dmg.damage_lower_bound > 0 || dmg.damage_delta > 0)
        && dmg.damage_lower_bound >= 0;
    let area_flag = dmg.flags & (DAMAGE_FLAG_AREA | DAMAGE_FLAG_DELAYED_EXPLOSION) != 0;
    let radius = if dmg.deals_damage() && dmg.damage_lower_bound >= 0 {
        i32::from(dmg.radius_lower_bound).max(0) + i32::from(dmg.radius_delta).max(0)
    } else {
        0
    };
    let has_lightning = lightning_tag(proj).is_some()
        || catalog.lightnings.contains_key(&proj.tag_id)
        || (proj.flags & 0x0100_0000 != 0);
    let mut damage_mod_mask = 0u16;
    if positive_dmg && let Some(idx) = damage_modifier_index(dmg.damage_type, dmg.flags) {
        damage_mod_mask |= 1u16 << idx;
    }
    if has_lightning {
        damage_mod_mask |= 1u16 << 3;
    }

    ProjectileTraits {
        deals_positive_damage: positive_dmg,
        blast_radius: radius,
        area_flag,
        has_chain_lightning: has_lightning,
        has_bouncing_submunitions: false,
        detonates_without_target: proj.flags & PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET != 0,
        speed: i32::from(proj.speed).max(0),
        damage_mod_mask,
    }
}

fn merge_sub_traits(
    dst: &mut ProjectileTraits,
    sub: &ProjectileTraits,
    spawn_count: i32,
    is_mobile_sub: bool,
) {
    dst.deals_positive_damage |= sub.deals_positive_damage;
    dst.blast_radius = dst.blast_radius.max(sub.blast_radius);
    dst.area_flag |= sub.area_flag;
    dst.has_chain_lightning |= sub.has_chain_lightning;
    dst.detonates_without_target |= sub.detonates_without_target;
    dst.damage_mod_mask |= sub.damage_mod_mask;
    if is_mobile_sub
        && sub.deals_positive_damage
        && (spawn_count > 1 || sub.blast_radius > 0 || sub.area_flag)
    {
        dst.has_bouncing_submunitions = true;
    }
    dst.has_bouncing_submunitions |= sub.has_bouncing_submunitions;
}

fn collect_myth2_pickable_items(
    world: &EngineWorld,
    extra_flights: &[Box<FlightProjectile>],
    extra_dormant: &[DormantObject],
) -> Vec<PickableItemView> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push_item =
        |obj: &EngineObject, pos: (i32, i32), def_tag: FourCC, active_countdown: i16| {
            if let Some(item) =
                build_myth2_pickable_item(world, obj, pos, def_tag, active_countdown)
                && seen.insert((item.object_index, item.object_identifier))
            {
                out.push(item);
            }
        };

    for p in &world.projectiles {
        push_item(&p.object, p.position, p.definition, 0);
    }
    for d in extra_dormant.iter().chain(world.dormant_objects.iter()) {
        push_item(&d.object, (d.position[0], d.position[1]), d.definition, 0);
    }
    for f in extra_flights.iter().chain(world.projectile_records.iter()) {
        let at_rest = (f.object.shape_flags & OBJECT_AT_REST != 0)
            || (f.object.vx == 0 && f.object.vy == 0 && f.object.vz == 0);
        if !at_rest {
            continue;
        }
        if let Some(shape) = f.shape.as_ref() {
            push_item(shape, (f.object.x, f.object.y), f.definition, f.countdown);
        }
    }
    for s in &world.scenery {
        if !s.deleted
            && let Some(def_tag) = s.projectile
        {
            push_item(&s.object, s.position, def_tag, 0);
        }
    }

    out
}

fn build_myth2_pickable_item(
    world: &EngineWorld,
    obj: &EngineObject,
    position: (i32, i32),
    def_tag: FourCC,
    active_countdown: i16,
) -> Option<PickableItemView> {
    if obj.identifier == 0
        || obj.no_shape
        || obj.flags & OBJECT_FLAG_NO_SHAPE != 0
        || obj.flags & OBJECT_FLAG_FORCED_PICKUP != 0
        || !matches!(obj.kind, 3 | 4)
    {
        return None;
    }
    let object_index = i16::try_from(obj.index).ok().filter(|&i| i >= 0)?;
    let (priority, is_explosive, is_healing) =
        score_myth2_pickable_projectile(&world.catalog, def_tag)?;
    if is_explosive && active_countdown > 0 {
        return None;
    }
    Some(PickableItemView {
        object_index,
        object_identifier: obj.identifier,
        position,
        priority,
        is_explosive,
        is_healing,
    })
}

fn score_myth2_pickable_projectile(
    catalog: &ProjectileCatalog,
    proj_tag: FourCC,
) -> Option<(i32, bool, bool)> {
    let proj = catalog.projectiles.get(&proj_tag)?;
    let explosive_blast = is_explosive_projectile(catalog, proj_tag);
    let mut has_artifact = false;
    let mut has_healing_artifact = false;
    for tag in [Some(proj_tag), proj.projectile_5c].into_iter().flatten() {
        if projectile_heals_or_artifact_heals(catalog, tag).is_some() {
            has_healing_artifact = true;
            has_artifact = true;
        } else if let Some(p) = catalog.projectiles.get(&tag)
            && let Some(arti_bytes) = p.raw.get(0x78..0x7c)
        {
            let raw_val =
                u32::from_be_bytes([arti_bytes[0], arti_bytes[1], arti_bytes[2], arti_bytes[3]]);
            if raw_val != 0 && raw_val != u32::MAX {
                let arti_tag =
                    FourCC::new([arti_bytes[0], arti_bytes[1], arti_bytes[2], arti_bytes[3]]);
                if catalog.artifacts.iter().any(|(t, _)| *t == arti_tag) {
                    has_artifact = true;
                }
            }
        }
    }

    let priority = if has_artifact {
        if explosive_blast.is_some() {
            1_000
        } else if has_healing_artifact {
            950
        } else {
            850
        }
    } else if let Some(blast) = explosive_blast {
        700 + (blast / WORLD_UNITS_PER_CELL).clamp(0, 6) * 50
    } else if is_high_damage_linear_projectile(catalog, proj_tag) || proj.damage.deals_damage() {
        400
    } else {
        250
    };

    Some((priority, explosive_blast.is_some(), has_healing_artifact))
}
