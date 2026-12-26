use mandrake_rec::{CommandPacket, WORLD_UNITS_PER_CELL};
use mandrake_sim::engine_move::distance2d;

use crate::bot::roles::{NORMAL_DAMAGE_MODIFIER, UnitProfile, effective_damage_modifier};
use crate::bot::strategy::GAME_TYPE_HUNTING;
use crate::bot::terrain::MediaDepth;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPlayerInfo {
    pub player_index: i16,
    pub team: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellTerrainSample {
    pub ground_z: i32,
    pub walkable_halves: u8,
    pub media: MediaDepth,
    pub killed: bool,
}

impl Default for CellTerrainSample {
    fn default() -> Self {
        Self {
            ground_z: 0,
            walkable_halves: 2,
            media: MediaDepth::Dry,
            killed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitView {
    pub slot: usize,
    pub id: u16,
    pub definition: usize,
    pub player_index: i16,
    pub team: i16,
    pub position: (i32, i32),
    pub z: i32,
    pub velocity: (i32, i32),
    pub facing: u16,
    pub health: i32,
    pub max_health: i32,
    pub alive: bool,
    pub controllable: bool,
    pub invisible: bool,
    pub perceivable_by_enemy: bool,
    pub submerged: bool,
    pub in_melee_swing: bool,
    pub has_target_order: bool,
    pub target_slot: Option<usize>,
    pub has_attack_location_order: bool,
    pub attack_location: (i32, i32),
    pub skip_ranged_squad_move: bool,
    pub auto_engage_range: i32,
    pub is_vip: bool,
    pub is_prey: bool,
}

impl UnitView {
    pub fn hp_percent(&self) -> i32 {
        let hp = self.health.max(0);
        let max_hp = self.max_health.max(hp).max(1);
        ((i64::from(hp) * 100) / i64::from(max_hp)) as i32
    }

    pub fn combat_value(&self, profile: &UnitProfile) -> i32 {
        let hp = self.health.max(0);
        let max_hp = self.max_health.max(hp).max(1);
        ((i64::from(hp) * i64::from(profile.unit_weight)) / i64::from(max_hp)).max(1) as i32
    }

    pub fn is_friendly_controllable(&self, bot_player_index: i16, bot_team: i16) -> bool {
        self.controllable && (self.player_index == bot_player_index || self.team == bot_team)
    }

    pub fn is_controllable_by(
        &self,
        bot_player_index: i16,
        bot_team: i16,
        teamed: bool,
        is_captain: bool,
    ) -> bool {
        if !self.controllable {
            return false;
        }
        if teamed {
            self.player_index == bot_player_index
                || (is_captain && self.player_index < 0 && self.team == bot_team)
        } else {
            self.player_index == bot_player_index || self.team == bot_team
        }
    }

    pub fn is_friendly_or_allied_present<W: BotWorldView + ?Sized>(
        &self,
        world: &W,
        bot_team: i16,
    ) -> bool {
        self.alive
            && !self.invisible
            && self.team >= 0
            && (self.team == bot_team || world.teams_are_allied(bot_team, self.team))
    }

    pub fn is_enemy_perceivable<W: BotWorldView + ?Sized>(&self, world: &W, bot_team: i16) -> bool {
        if !self.perceivable_by_enemy {
            return false;
        }
        if self.is_prey && world.game_type() == GAME_TYPE_HUNTING {
            return self.team != bot_team
                && (self.team < 0 || !world.teams_are_allied(bot_team, self.team));
        }
        self.team >= 0 && self.team != bot_team && !world.teams_are_allied(bot_team, self.team)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectileFlightView {
    pub tracking_key: i32,
    pub position: (i32, i32),
    pub z: i32,
    pub velocity: (i32, i32, i32),
    pub gravity: i32,
    pub countdown: i32,
    pub at_rest: bool,
    pub explosive_blast_radius: Option<i32>,
    pub is_high_damage_linear: bool,
    pub media_extinguished: bool,
    pub owner_team: Option<i16>,
    pub target_slot: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectiveFlagView {
    pub position: (i32, i32),
    pub holder_team: i16,
    pub original_team: i16,
    pub is_movable_ball: bool,
    pub object_index: i16,
    pub object_identifier: i16,
    pub touched_mask: u32,
}

impl ObjectiveFlagView {
    pub fn touched_by_team(&self, team: i16) -> bool {
        usize::try_from(team)
            .ok()
            .filter(|&t| t < 32)
            .is_some_and(|t| (self.touched_mask & (1u32 << (t as u32))) != 0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickableItemView {
    pub object_index: i16,
    pub object_identifier: i16,
    pub position: (i32, i32),
    pub priority: i32,
    pub is_explosive: bool,
    pub is_healing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitTradeRowView {
    pub monster_def_index: usize,
    pub cost: i32,
    pub initial_count: i16,
    pub min_count: i16,
    pub max_count: i16,
    pub tradable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitTradingView {
    pub available_points: i32,
    pub rows: Vec<UnitTradeRowView>,
    pub already_applied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealerAction {
    Ready {
        untargeted: bool,
    },
    EquipInventorySlot {
        projectile_def_index: i16,
        slot: i16,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitSpecialAction {
    EquipInventorySlot {
        projectile_def_index: i16,
        slot: i16,
        range_wu: i32,
        blast_radius_wu: i32,
        media_extinguished: bool,
        high_arc: bool,
        untargeted: bool,
    },
    ReadyTargeted {
        min_range_wu: i32,
        range_wu: i32,
        blast_radius_wu: i32,
        projectile_speed: i32,
        media_extinguished: bool,
        high_arc: bool,
        attack_location_only: bool,
        use_special_flag: bool,
    },
    ReadyUntargeted {
        effect_radius_wu: i32,
        friendly_fire_hazard: bool,
    },
}

pub trait BotWorldView {
    fn current_tick(&self) -> u32;

    fn ticks_per_second(&self) -> u32 {
        30
    }

    fn planning_time(&self) -> u32 {
        0
    }

    fn is_game_over(&self) -> bool;

    fn is_pre_game(&self) -> bool;

    fn game_type(&self) -> i16;

    fn game_state(&self) -> i16;

    fn game_timer(&self) -> i32;

    fn game_time(&self) -> i32;

    fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo>;

    fn team_teammates(&self, _bot_player_index: i16, _bot_team: i16) -> Vec<i16> {
        Vec::new()
    }

    fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
        let teammates = self.team_teammates(bot_player_index, bot_team);
        teammates.iter().all(|&other| bot_player_index < other)
    }

    fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool;

    fn map_cells(&self) -> (i32, i32);

    fn has_terrain_cells(&self) -> bool;

    fn has_terrain_heights(&self) -> bool;

    fn sample_cell_terrain(&self, cx: i32, cy: i32) -> CellTerrainSample;

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32;

    fn is_point_wet_for_explosives(&self, pos: (i32, i32)) -> bool;

    fn has_clear_ballistic_los(
        &self,
        shooter_pos: (i32, i32),
        shooter_z: i32,
        target_pos: (i32, i32),
        target_z: i32,
        high_arc: bool,
    ) -> bool {
        if !self.has_terrain_heights() {
            return true;
        }
        let dx = target_pos.0 - shooter_pos.0;
        let dy = target_pos.1 - shooter_pos.1;
        let total_dist = distance2d(dx, dy);
        if total_dist <= WORLD_UNITS_PER_CELL {
            return true;
        }

        let z0 = shooter_z + 192;
        let z1 = target_z + 192;
        let apex = if high_arc {
            (total_dist / 4).clamp(160, 4 * WORLD_UNITS_PER_CELL)
        } else {
            (((i64::from(total_dist) * i64::from(total_dist)) / 330_000) as i32).clamp(16, 220)
        };
        let steps = (total_dist / WORLD_UNITS_PER_CELL).max(2);
        let steps_i64 = i64::from(steps);
        let steps_sq = steps_i64 * steps_i64;

        for i in 1..steps {
            let i_i64 = i64::from(i);
            let sx = shooter_pos.0 + ((i64::from(dx) * i_i64) / steps_i64) as i32;
            let sy = shooter_pos.1 + ((i64::from(dy) * i_i64) / steps_i64) as i32;
            let ground_z = self.sample_ground_z((sx, sy));
            let z_lin = z0 + ((i64::from(z1 - z0) * i_i64) / steps_i64) as i32;
            let arch = ((4 * i64::from(apex) * i_i64 * (steps_i64 - i_i64)) / steps_sq) as i32;
            if ground_z > z_lin + arch {
                return false;
            }
        }

        true
    }

    fn map_center(&self) -> (i32, i32) {
        let (cw, ch) = self.map_cells();
        (
            (cw.max(32) * WORLD_UNITS_PER_CELL) / 2,
            (ch.max(32) * WORLD_UNITS_PER_CELL) / 2,
        )
    }

    fn definition_count(&self) -> usize;

    fn classify_definition(&self, def_idx: usize) -> UnitProfile;

    fn refine_unit_profile(&self, _unit_slot: usize, base: UnitProfile) -> UnitProfile {
        base
    }

    fn unit_count(&self) -> usize;

    fn unit(&self, slot: usize) -> Option<UnitView>;

    fn unit_damage_modifiers(&self, _unit_slot: usize) -> [i16; 9] {
        [NORMAL_DAMAGE_MODIFIER; 9]
    }

    fn attack_damage_modifier(&self, attacker_slot: usize, target_slot: usize) -> i16 {
        let Some(attacker) = self.unit(attacker_slot) else {
            return NORMAL_DAMAGE_MODIFIER;
        };
        let profile =
            self.refine_unit_profile(attacker_slot, self.classify_definition(attacker.definition));
        effective_damage_modifier(
            profile.primary_damage_mod_mask,
            &self.unit_damage_modifiers(target_slot),
        )
    }

    fn healer_action(&self, _unit_slot: usize) -> Option<HealerAction> {
        None
    }

    fn scavenged_item_action(&self, _unit_slot: usize) -> Option<UnitSpecialAction> {
        None
    }

    fn satchel_trap_action(&self, _unit_slot: usize) -> Option<UnitSpecialAction> {
        None
    }

    fn combat_special_action(&self, _unit_slot: usize) -> Option<UnitSpecialAction> {
        None
    }

    fn flight_count(&self) -> usize;

    fn flight(&self, index: usize) -> Option<ProjectileFlightView>;

    fn objective_flag_count(&self) -> usize;

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView>;

    fn goal_zone_for_team(&self, _team: i16) -> Option<[i32; 4]> {
        None
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        Vec::new()
    }

    fn can_unit_pick_up(&self, _unit_slot: usize, _item: &PickableItemView) -> bool {
        false
    }

    fn unit_trading_view(&self, _bot_team: i16) -> Option<UnitTradingView> {
        None
    }
}

pub trait BotCommandEncoder {
    fn encode_sync_formation(&self, _bot_net_id: u8) -> Option<CommandPacket> {
        None
    }

    fn encode_movement(
        &self,
        bot_net_id: u8,
        unit_ids: &[u16],
        waypoints: &[(i32, i32)],
        formation: Option<i16>,
        facing: Option<u16>,
    ) -> Option<CommandPacket>;

    fn encode_target(
        &self,
        bot_net_id: u8,
        flags: u16,
        attacker_ids: &[u16],
        target_ids: &[u16],
    ) -> Option<CommandPacket>;

    fn encode_attack_location(
        &self,
        bot_net_id: u8,
        point: (i32, i32),
        special: bool,
        unit_ids: &[u16],
    ) -> Option<CommandPacket>;

    fn encode_general(
        &self,
        bot_net_id: u8,
        action: u16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket>;

    fn encode_inventory(
        &self,
        bot_net_id: u8,
        projectile_definition: i16,
        slot: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket>;

    fn encode_pick_up(
        &self,
        _bot_net_id: u8,
        _object_index: i16,
        _object_identifier: i16,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_detach(
        &self,
        _bot_net_id: u8,
        _target_player_index: i16,
        _unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        None
    }

    fn encode_unit_adjustment(&self, _bot_net_id: u8, _counts: &[i16]) -> Option<CommandPacket> {
        None
    }
}

pub fn unit_centerpoint<W: BotWorldView + ?Sized>(world: &W, slots: &[usize]) -> (i32, i32) {
    if slots.is_empty() {
        return (-1, -1);
    }
    let n = slots.len() as i32;
    let (sx, sy) = slots.iter().fold((0i32, 0i32), |(x, y), &slot| {
        let p = world.unit(slot).map_or((0, 0), |u| u.position);
        (x.wrapping_add(p.0), y.wrapping_add(p.1))
    });
    (sx / n, sy / n)
}

#[cfg(test)]
mod tests {
    use mandrake_rec::CommandType;

    use super::*;
    use crate::bot::roles::{UnitRole, default_melee_profile};
    use crate::bot::{BotMatchRoster, GAME_TYPE_BODY_COUNT};

    struct SyntheticWorld {
        tick: u32,
        units: Vec<UnitView>,
    }

    impl BotWorldView for SyntheticWorld {
        fn current_tick(&self) -> u32 {
            self.tick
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
            2
        }

        fn game_timer(&self) -> i32 {
            9_000
        }

        fn game_time(&self) -> i32 {
            9_000
        }

        fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
            match net_id {
                1 => Some(BotPlayerInfo {
                    player_index: 0,
                    team: 0,
                }),
                2 => Some(BotPlayerInfo {
                    player_index: 1,
                    team: 1,
                }),
                _ => None,
            }
        }

        fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
            team_a == team_b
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
            0
        }

        fn objective_flag(&self, _index: usize) -> Option<ObjectiveFlagView> {
            None
        }
    }

    struct NoSyncFormationEncoder;

    impl BotCommandEncoder for NoSyncFormationEncoder {
        fn encode_movement(
            &self,
            bot_net_id: u8,
            unit_ids: &[u16],
            waypoints: &[(i32, i32)],
            _formation: Option<i16>,
            _facing: Option<u16>,
        ) -> Option<CommandPacket> {
            if unit_ids.is_empty() || waypoints.is_empty() {
                return None;
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Movement.to_u8(),
                &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ))
        }

        fn encode_target(
            &self,
            bot_net_id: u8,
            _flags: u16,
            attacker_ids: &[u16],
            target_ids: &[u16],
        ) -> Option<CommandPacket> {
            if attacker_ids.is_empty() || target_ids.is_empty() {
                return None;
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Target.to_u8(),
                &[0, 0, 0, 0, 0, 0],
            ))
        }

        fn encode_attack_location(
            &self,
            _bot_net_id: u8,
            _point: (i32, i32),
            _special: bool,
            _unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            None
        }

        fn encode_general(
            &self,
            _bot_net_id: u8,
            _action: u16,
            _unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            None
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
    }

    #[test]
    fn bot_roster_runs_against_synthetic_world_without_sync_formation() {
        let make_unit =
            |slot: usize, id: u16, player_index: i16, team: i16, position: (i32, i32)| UnitView {
                slot,
                id,
                definition: 0,
                player_index,
                team,
                position,
                z: 0,
                velocity: (0, 0),
                facing: 0,
                health: 200,
                max_health: 200,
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
                auto_engage_range: 2 * WORLD_UNITS_PER_CELL,
                is_vip: false,
                is_prey: false,
            };

        let world = SyntheticWorld {
            tick: 60,
            units: vec![
                make_unit(
                    0,
                    10,
                    0,
                    0,
                    (4 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL),
                ),
                make_unit(
                    1,
                    11,
                    0,
                    0,
                    (5 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL),
                ),
                make_unit(
                    2,
                    20,
                    1,
                    1,
                    (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
                ),
            ],
        };

        let mut roster = BotMatchRoster::from_world_view(&world, 1234, &[1]);
        let cmds = roster.tick_view(&world, &NoSyncFormationEncoder);
        assert!(
            cmds.iter()
                .all(|c| c.packet.command_type != CommandType::SyncFormation),
            "encoder with default encode_sync_formation must not emit SyncFormation"
        );
        assert!(
            cmds.iter()
                .any(|c| c.packet.command_type == CommandType::Movement),
            "bot should issue a movement order toward the enemy cluster"
        );
    }

    #[test]
    fn plan_team_delegation_splits_roles_for_two_bots_and_round_robins_for_three_plus() {
        use crate::bot::plan_team_delegation;

        let mixed = vec![
            (10, UnitRole::MeleeVanguard, 100),
            (11, UnitRole::MeleeVanguard, 100),
            (12, UnitRole::Detonator, 80),
            (20, UnitRole::RangedDirect, 90),
            (21, UnitRole::ExplosiveArtillery, 120),
            (22, UnitRole::HealerSupport, 70),
        ];
        let split2 = plan_team_delegation(&mixed, &[3]);
        assert_eq!(split2.len(), 1);
        assert_eq!(split2[0].0, 3);
        assert_eq!(split2[0].1, vec![20, 21, 22]);

        let all_melee = vec![
            (10, UnitRole::MeleeVanguard, 120),
            (11, UnitRole::MeleeVanguard, 110),
            (12, UnitRole::MeleeVanguard, 100),
            (13, UnitRole::MeleeVanguard, 90),
        ];
        let fallback2 = plan_team_delegation(&all_melee, &[3]);
        assert_eq!(fallback2, vec![(3, vec![11, 13])]);

        let split3 = plan_team_delegation(&mixed, &[2, 3]);
        assert_eq!(split3.len(), 2);
        assert_eq!(split3[0].0, 2);
        assert_eq!(split3[1].0, 3);
        assert_eq!(split3[0].1.len(), 2);
        assert_eq!(split3[1].1.len(), 2);
        let mut all_detached: Vec<u16> = split3
            .iter()
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        all_detached.sort_unstable();
        all_detached.dedup();
        assert_eq!(all_detached.len(), 4);
    }

    struct TeamedSyntheticWorld {
        tick: u32,
        units: Vec<UnitView>,
    }

    impl BotWorldView for TeamedSyntheticWorld {
        fn current_tick(&self) -> u32 {
            self.tick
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
            2
        }

        fn game_timer(&self) -> i32 {
            9_000
        }

        fn game_time(&self) -> i32 {
            9_000
        }

        fn resolve_player(&self, net_id: u8) -> Option<BotPlayerInfo> {
            match net_id {
                1 => Some(BotPlayerInfo {
                    player_index: 0,
                    team: 0,
                }),
                2 => Some(BotPlayerInfo {
                    player_index: 1,
                    team: 0,
                }),
                3 => Some(BotPlayerInfo {
                    player_index: 2,
                    team: 1,
                }),
                _ => None,
            }
        }

        fn team_teammates(&self, bot_player_index: i16, bot_team: i16) -> Vec<i16> {
            if bot_team == 0 {
                [0i16, 1]
                    .into_iter()
                    .filter(|&p| p != bot_player_index)
                    .collect()
            } else {
                Vec::new()
            }
        }

        fn is_team_captain(&self, bot_player_index: i16, bot_team: i16) -> bool {
            bot_team == 0 && bot_player_index == 0
        }

        fn teams_are_allied(&self, team_a: i16, team_b: i16) -> bool {
            team_a == team_b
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
            2
        }

        fn classify_definition(&self, def_idx: usize) -> UnitProfile {
            if def_idx == 0 {
                UnitProfile {
                    role: UnitRole::MeleeVanguard,
                    ..default_melee_profile()
                }
            } else {
                UnitProfile {
                    role: UnitRole::RangedDirect,
                    min_range: 0,
                    max_range: 10 * WORLD_UNITS_PER_CELL,
                    ..default_melee_profile()
                }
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
            0
        }

        fn objective_flag(&self, _index: usize) -> Option<ObjectiveFlagView> {
            None
        }
    }

    struct DetachRecordingEncoder;

    impl BotCommandEncoder for DetachRecordingEncoder {
        fn encode_movement(
            &self,
            bot_net_id: u8,
            unit_ids: &[u16],
            waypoints: &[(i32, i32)],
            _formation: Option<i16>,
            _facing: Option<u16>,
        ) -> Option<CommandPacket> {
            if unit_ids.is_empty() || waypoints.is_empty() {
                return None;
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Movement.to_u8(),
                &[0; 12],
            ))
        }

        fn encode_target(
            &self,
            bot_net_id: u8,
            _flags: u16,
            attacker_ids: &[u16],
            target_ids: &[u16],
        ) -> Option<CommandPacket> {
            if attacker_ids.is_empty() || target_ids.is_empty() {
                return None;
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Target.to_u8(),
                &[0; 6],
            ))
        }

        fn encode_attack_location(
            &self,
            _bot_net_id: u8,
            _point: (i32, i32),
            _special: bool,
            _unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            None
        }

        fn encode_general(
            &self,
            _bot_net_id: u8,
            _action: u16,
            _unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            None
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

        fn encode_detach(
            &self,
            bot_net_id: u8,
            target_player_index: i16,
            unit_ids: &[u16],
        ) -> Option<CommandPacket> {
            let mut raw = Vec::with_capacity(6 + 2 * unit_ids.len());
            raw.extend_from_slice(&0u16.to_be_bytes());
            raw.extend_from_slice(&target_player_index.to_be_bytes());
            raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
            for &id in unit_ids {
                raw.extend_from_slice(&id.to_be_bytes());
            }
            Some(CommandPacket::parse(
                0,
                bot_net_id,
                CommandType::Detach.to_u8(),
                &raw,
            ))
        }
    }

    #[test]
    fn teamed_bot_strictly_controls_own_player_index_and_captain_delegates_with_detach() {
        use crate::bot::roles::RoleCache;
        use crate::bot::strategy::build_world_snapshot_view;

        let make_unit = |slot: usize,
                         id: u16,
                         def: usize,
                         player_index: i16,
                         team: i16,
                         position: (i32, i32)| UnitView {
            slot,
            id,
            definition: def,
            player_index,
            team,
            position,
            z: 0,
            velocity: (0, 0),
            facing: 0,
            health: 200,
            max_health: 200,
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
            auto_engage_range: 2 * WORLD_UNITS_PER_CELL,
            is_vip: false,
            is_prey: false,
        };

        let world = TeamedSyntheticWorld {
            tick: 0,
            units: vec![
                make_unit(
                    0,
                    10,
                    0,
                    0,
                    0,
                    (4 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL),
                ),
                make_unit(
                    1,
                    11,
                    1,
                    0,
                    0,
                    (5 * WORLD_UNITS_PER_CELL, 4 * WORLD_UNITS_PER_CELL),
                ),
                make_unit(
                    2,
                    20,
                    0,
                    2,
                    1,
                    (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
                ),
            ],
        };

        // Strict ownership: teammate (player_index 1) has no controllable units yet,
        // while captain's units still appear in friendly_points.
        let mut roles = RoleCache::default();
        let snap_teammate = build_world_snapshot_view(&world, &mut roles, 1, 0);
        assert!(snap_teammate.friendly_vanguard.is_empty());
        assert!(snap_teammate.friendly_ranged.is_empty());
        assert_eq!(snap_teammate.friendly_points.len(), 2);

        let snap_captain = build_world_snapshot_view(&world, &mut roles, 0, 0);
        assert_eq!(snap_captain.friendly_vanguard, vec![0]);
        assert_eq!(snap_captain.friendly_ranged, vec![1]);

        let mut roster = BotMatchRoster::from_world_view(&world, 777, &[1, 2]);
        let cmds = roster.tick_view(&world, &DetachRecordingEncoder);
        let detach_cmds: Vec<_> = cmds
            .iter()
            .filter(|c| c.packet.command_type == CommandType::Detach)
            .collect();
        assert_eq!(
            detach_cmds.len(),
            1,
            "only captain emits Detach once at match start"
        );
        assert_eq!(detach_cmds[0].bot_net_id, 1);
        let payload = &detach_cmds[0].packet.raw_payload;
        assert_eq!(i16::from_be_bytes([payload[2], payload[3]]), 1);
        assert_eq!(u16::from_be_bytes([payload[4], payload[5]]), 1);
        assert_eq!(u16::from_be_bytes([payload[6], payload[7]]), 11);

        // Subsequent ticks do not re-emit Detach.
        let world_later = TeamedSyntheticWorld {
            tick: 60,
            units: world.units,
        };
        let cmds_later = roster.tick_view(&world_later, &DetachRecordingEncoder);
        assert!(
            cmds_later
                .iter()
                .all(|c| c.packet.command_type != CommandType::Detach)
        );
    }
}
