use std::collections::{BTreeMap, BTreeSet};

use mandrake_common::FourCC;
use mandrake_rec::{CommandPacket, CommandPayload, CommandType, WORLD_UNITS_PER_CELL};
use mandrake_server::bot::roles::default_melee_profile;
use mandrake_server::bot::{
    BotBrain, BotCommandEncoder, BotDifficulty, BotPlayerInfo, BotWorldView, CellTerrainSample,
    GAME_TYPE_BODY_COUNT, GAME_TYPE_KING_OF_THE_HILL, GENERAL_SCATTER, GENERAL_SPECIAL,
    GENERAL_STOP, HealerAction, Myth2EngineWorldView, ObjectiveFlagView, PickableItemView,
    ProjectileFlightView, StrategicPosture, TARGET_FLAG_SPECIAL, UnitProfile, UnitRole,
    UnitSpecialAction, UnitView,
};
use mandrake_sim::attack_ai::MonsterCombat;
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineProjectile, EngineWorld, MonsterDefinition, MonsterFormation,
};
use mandrake_tag::projectile::{
    DAMAGE_FLAG_AREA, PROJECTILE_DEFINITION_SIZE, ProjectileDefinition,
};

struct MockWorld {
    tick: u32,
    game_type: i16,
    units: Vec<UnitView>,
    profiles: Vec<UnitProfile>,
    flags: Vec<ObjectiveFlagView>,
    wet_all: bool,
    high_ground_min_x: Option<i32>,
    scavenged: BTreeMap<usize, UnitSpecialAction>,
    satchels: BTreeMap<usize, UnitSpecialAction>,
    combat_specials: BTreeMap<usize, UnitSpecialAction>,
    healers: BTreeMap<usize, HealerAction>,
    pickable: Vec<PickableItemView>,
    pickup_capable: BTreeSet<usize>,
    flights: Vec<ProjectileFlightView>,
}

impl MockWorld {
    fn new(tick: u32) -> Self {
        Self {
            tick,
            game_type: GAME_TYPE_BODY_COUNT,
            units: Vec::new(),
            profiles: vec![
                UnitProfile {
                    role: UnitRole::MeleeVanguard,
                    unit_weight: 200,
                    ..default_melee_profile()
                },
                UnitProfile {
                    role: UnitRole::ExplosiveArtillery,
                    max_range: 10 * WORLD_UNITS_PER_CELL,
                    blast_radius: 2 * WORLD_UNITS_PER_CELL,
                    unit_weight: 300,
                    duds_in_water: true,
                    ..default_melee_profile()
                },
                UnitProfile {
                    role: UnitRole::RangedDirect,
                    max_range: 12 * WORLD_UNITS_PER_CELL,
                    unit_weight: 400,
                    ..default_melee_profile()
                },
            ],
            flags: Vec::new(),
            wet_all: false,
            high_ground_min_x: None,
            scavenged: BTreeMap::new(),
            satchels: BTreeMap::new(),
            combat_specials: BTreeMap::new(),
            healers: BTreeMap::new(),
            pickable: Vec::new(),
            pickup_capable: BTreeSet::new(),
            flights: Vec::new(),
        }
    }

    fn add_unit(
        &mut self,
        id: u16,
        def: usize,
        player_index: i16,
        team: i16,
        cell: (i32, i32),
        hp: i32,
    ) -> usize {
        let slot = self.units.len();
        self.units.push(UnitView {
            slot,
            id,
            definition: def,
            player_index,
            team,
            position: (cell.0 * WORLD_UNITS_PER_CELL, cell.1 * WORLD_UNITS_PER_CELL),
            z: 0,
            velocity: (0, 0),
            facing: 0,
            health: hp,
            max_health: 200.max(hp),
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
        });
        slot
    }
}

impl BotWorldView for MockWorld {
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
        self.game_type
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

    fn sample_ground_z(&self, pos: (i32, i32)) -> i32 {
        if self.high_ground_min_x.is_some_and(|min_x| pos.0 >= min_x) {
            512
        } else {
            0
        }
    }

    fn is_point_wet_for_explosives(&self, _pos: (i32, i32)) -> bool {
        self.wet_all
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

    fn scavenged_item_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        self.scavenged.get(&unit_slot).copied()
    }

    fn satchel_trap_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        self.satchels.get(&unit_slot).copied()
    }

    fn combat_special_action(&self, unit_slot: usize) -> Option<UnitSpecialAction> {
        self.combat_specials.get(&unit_slot).copied()
    }

    fn healer_action(&self, unit_slot: usize) -> Option<HealerAction> {
        self.healers.get(&unit_slot).copied()
    }

    fn pickable_items(&self) -> Vec<PickableItemView> {
        self.pickable.clone()
    }

    fn can_unit_pick_up(&self, unit_slot: usize, _item: &PickableItemView) -> bool {
        self.pickup_capable.contains(&unit_slot)
    }

    fn flight_count(&self) -> usize {
        self.flights.len()
    }

    fn flight(&self, index: usize) -> Option<ProjectileFlightView> {
        self.flights.get(index).copied()
    }

    fn objective_flag_count(&self) -> usize {
        self.flags.len()
    }

    fn objective_flag(&self, index: usize) -> Option<ObjectiveFlagView> {
        self.flags.get(index).copied()
    }
}

struct MockEncoder;

impl BotCommandEncoder for MockEncoder {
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
        let mut raw = Vec::new();
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&0i16.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
        for &id in unit_ids {
            raw.extend_from_slice(&id.to_be_bytes());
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
        if attacker_ids.is_empty() || target_ids.is_empty() {
            return None;
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&flags.to_be_bytes());
        raw.extend_from_slice(&(attacker_ids.len() as u16).to_be_bytes());
        for &id in attacker_ids {
            raw.extend_from_slice(&id.to_be_bytes());
        }
        raw.extend_from_slice(&(target_ids.len() as u16).to_be_bytes());
        for &id in target_ids {
            raw.extend_from_slice(&id.to_be_bytes());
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
        if unit_ids.is_empty() {
            return None;
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&u16::from(special).to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&point.0.to_be_bytes());
        raw.extend_from_slice(&point.1.to_be_bytes());
        raw.extend_from_slice(&0i32.to_be_bytes());
        raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
        for &id in unit_ids {
            raw.extend_from_slice(&id.to_be_bytes());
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
        mandrake_server::bot::encode_general(bot_net_id, action, unit_ids)
    }

    fn encode_inventory(
        &self,
        bot_net_id: u8,
        projectile_definition: i16,
        slot: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        mandrake_server::bot::encode_inventory(bot_net_id, projectile_definition, slot, unit_ids)
    }

    fn encode_pick_up(
        &self,
        bot_net_id: u8,
        object_index: i16,
        object_identifier: i16,
        unit_ids: &[u16],
    ) -> Option<CommandPacket> {
        if unit_ids.is_empty() || object_index < 0 || object_identifier == 0 {
            return None;
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&0u16.to_be_bytes());
        raw.extend_from_slice(&object_index.to_be_bytes());
        raw.extend_from_slice(&object_identifier.to_be_bytes());
        raw.extend_from_slice(&(unit_ids.len() as u16).to_be_bytes());
        for &id in unit_ids {
            raw.extend_from_slice(&id.to_be_bytes());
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
fn scavenged_item_equips_then_throws_and_respects_wet_and_friendly_fire_gates() {
    let mut world = MockWorld::new(0);
    let unit_slot = world.add_unit(10, 0, 0, 0, (10, 10), 200);
    let _enemy_slot = world.add_unit(20, 0, 1, 1, (15, 10), 200);

    world.scavenged.insert(
        unit_slot,
        UnitSpecialAction::EquipInventorySlot {
            projectile_def_index: 7,
            slot: 1,
            range_wu: 8 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            media_extinguished: true,
            high_arc: true,
            untargeted: false,
        },
    );

    let mut bot = BotBrain::with_difficulty(101, 1, 0, BotDifficulty::Hard);
    let orders = bot.tick_view_at(&world, &MockEncoder, 0);
    assert!(
        orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Inventory(inv)
                if inv.projectile_definition == 7 && inv.slot == 1 && inv.unit_ids == vec![10]
        )),
        "bot must equip scavenged offensive item when enemy is in range: {orders:?}"
    );

    world.scavenged.insert(
        unit_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: 0,
            range_wu: 8 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: true,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    world.wet_all = true;
    let wet_orders = bot.tick_view_at(&world, &MockEncoder, 20);
    assert!(
        !wet_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL
        )),
        "media-extinguished scavenged item must not be thrown onto wet ground: {wet_orders:?}"
    );

    world.wet_all = false;
    world.add_unit(11, 0, 0, 0, (15, 11), 200);
    let ff_orders = bot.tick_view_at(&world, &MockEncoder, 30);
    assert!(
        !ff_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL
        )),
        "explosive scavenged item must not be thrown onto a friendly unit: {ff_orders:?}"
    );

    world.units.pop();
    let throw_orders = bot.tick_view_at(&world, &MockEncoder, 40);
    assert!(
        throw_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL
                    && t.unit_ids == vec![10]
                    && t.target_ids == vec![20]
        )),
        "bot must throw ready scavenged item at safe dry enemy: {throw_orders:?}"
    );
}

#[test]
fn satchel_trap_places_on_approach_and_steps_away_and_skips_wet_or_friendly_or_easy() {
    let satchel_action = UnitSpecialAction::ReadyTargeted {
        min_range_wu: 0,
        range_wu: 2 * WORLD_UNITS_PER_CELL,
        blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
        projectile_speed: 128,
        media_extinguished: true,
        high_arc: false,
        attack_location_only: true,
        use_special_flag: true,
    };

    let mut wet_world = MockWorld::new(0);
    let dwarf = wet_world.add_unit(10, 1, 0, 0, (10, 10), 200);
    wet_world.add_unit(20, 0, 1, 1, (15, 10), 200);
    wet_world.satchels.insert(dwarf, satchel_action);
    wet_world.wet_all = true;

    let mut bot_wet = BotBrain::with_difficulty(201, 1, 0, BotDifficulty::Normal);
    let wet_orders = bot_wet.tick_view_at(&wet_world, &MockEncoder, 0);
    assert!(
        !wet_orders
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::AttackLocation(_))),
        "satchel trap must not be placed on wet ground: {wet_orders:?}"
    );

    let mut ff_world = MockWorld::new(0);
    let dwarf = ff_world.add_unit(10, 1, 0, 0, (10, 10), 200);
    ff_world.add_unit(11, 0, 0, 0, (11, 10), 200);
    ff_world.add_unit(20, 0, 1, 1, (15, 10), 200);
    ff_world.satchels.insert(dwarf, satchel_action);

    let mut bot_ff = BotBrain::with_difficulty(202, 1, 0, BotDifficulty::Normal);
    let ff_orders = bot_ff.tick_view_at(&ff_world, &MockEncoder, 0);
    assert!(
        !ff_orders
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::AttackLocation(_))),
        "satchel trap must not be placed with a friendly inside blast radius: {ff_orders:?}"
    );

    let mut easy_world = MockWorld::new(0);
    let dwarf = easy_world.add_unit(10, 1, 0, 0, (10, 10), 200);
    easy_world.add_unit(20, 0, 1, 1, (15, 10), 200);
    easy_world.satchels.insert(dwarf, satchel_action);
    let mut bot_easy = BotBrain::with_difficulty(203, 1, 0, BotDifficulty::Easy);
    let easy_orders = bot_easy.tick_view_at(&easy_world, &MockEncoder, 0);
    assert!(
        !easy_orders
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::AttackLocation(_))),
        "satchel trap placement is disabled on Easy difficulty: {easy_orders:?}"
    );

    let mut world = MockWorld::new(0);
    let dwarf = world.add_unit(10, 1, 0, 0, (10, 10), 200);
    world.add_unit(20, 0, 1, 1, (15, 10), 200);
    world.satchels.insert(dwarf, satchel_action);

    let mut bot = BotBrain::with_difficulty(204, 1, 0, BotDifficulty::Normal);
    let drop_orders = bot.tick_view_at(&world, &MockEncoder, 0);
    assert!(
        drop_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::AttackLocation(al) if al.flags == 1 && al.unit_ids == vec![10]
        )),
        "bot must place satchel trap with special AttackLocation when enemy approaches: {drop_orders:?}"
    );

    let mut retreat_orders = bot.tick_view_at(&world, &MockEncoder, 10);
    retreat_orders.extend(bot.tick_view_at(&world, &MockEncoder, 20));
    retreat_orders.extend(bot.tick_view_at(&world, &MockEncoder, 30));
    assert!(
        retreat_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Movement(mv)
                if mv.unit_ids == vec![10]
                    && mv.waypoints.first().is_some_and(|w| w.x < 10 * WORLD_UNITS_PER_CELL)
        )),
        "unit inside its own satchel blast radius must step away on follow-up tick: {retreat_orders:?}"
    );

    let mut obj_world = MockWorld::new(0);
    obj_world.game_type = GAME_TYPE_KING_OF_THE_HILL;
    let dwarf = obj_world.add_unit(10, 1, 0, 0, (10, 10), 200);
    obj_world.add_unit(20, 0, 1, 1, (20, 10), 200);
    obj_world.flags.push(ObjectiveFlagView {
        position: (11 * WORLD_UNITS_PER_CELL, 10 * WORLD_UNITS_PER_CELL),
        holder_team: -1,
        original_team: -1,
        is_movable_ball: false,
        object_index: 1,
        object_identifier: 1,
        touched_mask: 0,
    });
    obj_world.satchels.insert(dwarf, satchel_action);
    let mut bot_obj = BotBrain::with_difficulty(205, 1, 0, BotDifficulty::Hard);
    let obj_orders = bot_obj.tick_view_at(&obj_world, &MockEncoder, 0);
    assert!(
        obj_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::AttackLocation(al) if al.flags == 1 && al.unit_ids == vec![10]
        )),
        "bot must place satchel trap near contested objective with enemies nearby: {obj_orders:?}"
    );
}

#[test]
fn combat_specials_fire_targeted_and_untargeted_with_value_and_ff_gates_and_cooldowns() {
    let targeted = UnitSpecialAction::ReadyTargeted {
        min_range_wu: 0,
        range_wu: 12 * WORLD_UNITS_PER_CELL,
        blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
        projectile_speed: 320,
        media_extinguished: false,
        high_arc: false,
        attack_location_only: false,
        use_special_flag: true,
    };

    let mut weak_world = MockWorld::new(0);
    let mage = weak_world.add_unit(10, 2, 0, 0, (10, 10), 200);
    weak_world.add_unit(20, 0, 1, 1, (16, 10), 40);
    weak_world.combat_specials.insert(mage, targeted);

    let mut bot_weak = BotBrain::with_difficulty(301, 1, 0, BotDifficulty::Normal);
    let weak_orders = bot_weak.tick_view_at(&weak_world, &MockEncoder, 0);
    assert!(
        !weak_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL
        )),
        "targeted combat special must not be wasted on a single dying low-value unit: {weak_orders:?}"
    );

    let mut cluster_world = MockWorld::new(0);
    let mage = cluster_world.add_unit(10, 2, 0, 0, (10, 10), 200);
    cluster_world.add_unit(20, 0, 1, 1, (16, 10), 200);
    cluster_world.add_unit(21, 0, 1, 1, (17, 10), 200);
    cluster_world.combat_specials.insert(mage, targeted);

    let mut bot_cluster = BotBrain::with_difficulty(302, 1, 0, BotDifficulty::Hard);
    let cluster_orders = bot_cluster.tick_view_at(&cluster_world, &MockEncoder, 0);
    assert!(
        cluster_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL && t.unit_ids == vec![10]
        )),
        "targeted combat special must fire at enemy cluster: {cluster_orders:?}"
    );

    let cooldown_orders = bot_cluster.tick_view_at(&cluster_world, &MockEncoder, 10);
    assert!(
        !cooldown_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL
        )),
        "combat special must respect per-unit cooldown: {cooldown_orders:?}"
    );

    let untargeted = UnitSpecialAction::ReadyUntargeted {
        effect_radius_wu: 4 * WORLD_UNITS_PER_CELL,
        friendly_fire_hazard: true,
    };

    let mut ff_untargeted = MockWorld::new(0);
    let hero = ff_untargeted.add_unit(10, 0, 0, 0, (10, 10), 200);
    ff_untargeted.add_unit(11, 2, 0, 0, (11, 10), 200);
    ff_untargeted.add_unit(20, 0, 1, 1, (12, 10), 200);
    ff_untargeted.add_unit(21, 0, 1, 1, (12, 11), 200);
    ff_untargeted.combat_specials.insert(hero, untargeted);

    let mut bot_ff = BotBrain::with_difficulty(303, 1, 0, BotDifficulty::Hard);
    let ff_orders = bot_ff.tick_view_at(&ff_untargeted, &MockEncoder, 0);
    assert!(
        !ff_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_SPECIAL
        )),
        "untargeted combat special with FF hazard must skip when high-value ally is in radius: {ff_orders:?}"
    );

    let mut safe_untargeted = MockWorld::new(0);
    let hero = safe_untargeted.add_unit(10, 0, 0, 0, (10, 10), 200);
    safe_untargeted.add_unit(20, 0, 1, 1, (12, 10), 200);
    safe_untargeted.add_unit(21, 0, 1, 1, (12, 11), 200);
    safe_untargeted.combat_specials.insert(hero, untargeted);

    let mut bot_safe = BotBrain::with_difficulty(304, 1, 0, BotDifficulty::Hard);
    let safe_orders = bot_safe.tick_view_at(&safe_untargeted, &MockEncoder, 0);
    assert!(
        safe_orders.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_SPECIAL && g.unit_ids == vec![10]
        )),
        "untargeted combat special must fire GENERAL_SPECIAL when enemies are in radius and FF is safe: {safe_orders:?}"
    );
}

fn make_myth2_damage_proj(
    tag: FourCC,
    dmg: i16,
    radius: i16,
    flags: u32,
    artifact_tag: Option<FourCC>,
) -> ProjectileDefinition {
    let mut raw = vec![0u8; PROJECTILE_DEFINITION_SIZE];
    raw[0..4].copy_from_slice(&flags.to_be_bytes());
    raw[0x04..0x08].copy_from_slice(b"coll");
    raw[0x10..0x18].fill(0xff);
    raw[0x1c..0x20].copy_from_slice(b"obje");
    raw[0x20..0x22].copy_from_slice(&256i16.to_be_bytes());
    raw[0x34..0x44].fill(0xff);
    raw[0x5c..0x64].fill(0xff);
    raw[0x68..0x6a].copy_from_slice(&1i16.to_be_bytes());
    let dmg_flags: u16 = if radius > 0 { DAMAGE_FLAG_AREA } else { 0 };
    raw[0x6a..0x6c].copy_from_slice(&dmg_flags.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&dmg.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&radius.to_be_bytes());
    raw[0x76..0x78].copy_from_slice(&0x0100i16.to_be_bytes());
    if let Some(arti) = artifact_tag {
        raw[0x78..0x7c].copy_from_slice(&arti.0);
    } else {
        raw[0x78..0x7c].fill(0xff);
    }
    raw[0x7c..0x84].fill(0xff);
    ProjectileDefinition::from_bytes(tag, &raw).expect("valid synthetic proj")
}

fn make_myth2_artifact_raw(atk_flags: u16, proj_tag: FourCC, max_range: i16) -> Vec<u8> {
    let mut raw = vec![0u8; 0xa0];
    raw[0..4].copy_from_slice(&1u32.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&1i16.to_be_bytes());
    raw[0x54..0x56].copy_from_slice(&atk_flags.to_be_bytes());
    raw[0x58..0x5c].copy_from_slice(&proj_tag.0);
    raw[0x5e..0x60].copy_from_slice(&max_range.to_be_bytes());
    raw
}

fn make_myth2_monster_def(
    tag: FourCC,
    atk_flags: u16,
    proj_tag: FourCC,
    max_range: i16,
    mana: i16,
) -> MonsterDefinition {
    let mut mons = vec![0u8; 0x224];
    mons[0x00..0x04].copy_from_slice(&0x0020_0000u32.to_be_bytes());
    mons[0x82..0x84].copy_from_slice(&1i16.to_be_bytes());
    mons[0x84..0x88].copy_from_slice(b"obje");
    mons[0x88..0x8a].copy_from_slice(&1i16.to_be_bytes());
    for off in [
        0x3c, 0x18c, 0x194, 0x1a0, 0x1a4, 0x1ac, 0x1e4, 0x1e8, 0x1ec, 0x204, 0x208, 0x20c, 0x210,
        0x220,
    ] {
        mons[off..off + 4].fill(0xff);
    }
    let o = 0x8c;
    mons[o..o + 2].copy_from_slice(&atk_flags.to_be_bytes());
    mons[o + 4..o + 8].copy_from_slice(&proj_tag.0);
    mons[o + 0x0a..o + 0x0c].copy_from_slice(&max_range.to_be_bytes());
    mons[o + 0x2e..o + 0x30].copy_from_slice(&256i16.to_be_bytes());
    mons[o + 0x3a..o + 0x3c].copy_from_slice(&mana.to_be_bytes());
    let mut def = MonsterDefinition::from_bytes(tag, &mons).expect("valid synthetic mons");
    def.object_vitality = 200;
    def.object_modifiers = [0x100; 9];
    def
}

#[test]
fn myth2_world_view_resolves_scavenged_satchel_and_combat_specials_from_tags() {
    let mut world = EngineWorld::default();

    let proj_pus = FourCC(*b"ppus");
    let arti_pus = FourCC(*b"apus");
    let proj_satchel = FourCC(*b"psat");
    let proj_fireball = FourCC(*b"pfbl");
    let proj_nova = FourCC(*b"pnov");

    world.catalog.insert_projectile(
        proj_pus,
        make_myth2_damage_proj(proj_pus, 80, 1024, 0x0001_0000, Some(arti_pus)),
    );
    world.catalog.insert_projectile(
        proj_satchel,
        make_myth2_damage_proj(proj_satchel, 150, 1536, 0x0001_0000, None),
    );
    world.catalog.insert_projectile(
        proj_fireball,
        make_myth2_damage_proj(proj_fireball, 120, 1024, 0, None),
    );
    world.catalog.insert_projectile(
        proj_nova,
        make_myth2_damage_proj(proj_nova, 90, 2048, 0, None),
    );
    world.catalog.artifacts.push((
        arti_pus,
        make_myth2_artifact_raw(0x0080, proj_pus, 6 * WORLD_UNITS_PER_CELL as i16),
    ));

    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"dwrf"),
        0x0090,
        proj_satchel,
        2 * WORLD_UNITS_PER_CELL as i16,
        0,
    ));
    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"wrlk"),
        0x0080,
        proj_fireball,
        10 * WORLD_UNITS_PER_CELL as i16,
        50,
    ));
    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"hero"),
        0x00c0,
        proj_nova,
        4 * WORLD_UNITS_PER_CELL as i16,
        0,
    ));

    let make_mon = |idx: usize, def_idx: usize, id: i16| -> EngineMonster {
        let mut obj = EngineObject::new(i32::from(id), FourCC(*b"coll"));
        obj.vitality = 200;
        obj.max_vitality = 200;
        EngineMonster {
            index: idx,
            identifier: id,
            first_draw: 0,
            definition: def_idx,
            object: obj,
            mode: 6,
            anim_state: 0,
            speed: 12,
            position: (0, 0),
            flags: 0x9002,
            flags_8: 0,
            neighbours: 0,
            impassable: 0,
            ambient: None,
            unmodelled: None,
            mirrored: false,
            team: 0,
            owner: 0,
            facing: 0,
            formation: MonsterFormation::default(),
            cell_link: idx as u64 + 1,
            flying_height: 0,
        }
    };

    world.monsters.push(make_mon(0, 0, 10));
    world.monsters.push(make_mon(1, 1, 11));
    world.monsters.push(make_mon(2, 2, 12));

    let mut pus_obj = EngineObject::new(50, FourCC(*b"coll"));
    pus_obj.identifier = 50;
    pus_obj.charges = 2;
    world.projectiles.push(EngineProjectile {
        marker: 0,
        identifier: 50,
        definition: proj_pus,
        first_draw: 0,
        object: pus_obj,
        position: (0, 0),
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    });

    let mut c0 = MonsterCombat {
        ammunition: 3,
        carried: -1,
        ..Default::default()
    };
    c0.inventory.len = 1;
    c0.inventory.slots[0] = 50;
    let c1 = MonsterCombat {
        mana: 60,
        ..Default::default()
    };
    let c2 = MonsterCombat::default();
    world.combat = vec![c0, c1, c2];

    let view = Myth2EngineWorldView::new(&world);
    assert!(matches!(
        view.satchel_trap_action(0),
        Some(UnitSpecialAction::ReadyTargeted {
            attack_location_only: true,
            use_special_flag: true,
            media_extinguished: true,
            ..
        })
    ));
    assert!(matches!(
        view.scavenged_item_action(0),
        Some(UnitSpecialAction::EquipInventorySlot {
            slot: 0,
            media_extinguished: true,
            untargeted: false,
            ..
        })
    ));
    assert!(matches!(
        view.combat_special_action(1),
        Some(UnitSpecialAction::ReadyTargeted {
            use_special_flag: true,
            ..
        })
    ));
    assert!(matches!(
        view.combat_special_action(2),
        Some(UnitSpecialAction::ReadyUntargeted {
            friendly_fire_hazard: true,
            ..
        })
    ));

    world.combat[0].carried = 50;
    world.combat[0].ammunition = 0;
    world.combat[1].mana = 10;
    let view2 = Myth2EngineWorldView::new(&world);
    assert!(view2.satchel_trap_action(0).is_none());
    assert!(matches!(
        view2.scavenged_item_action(0),
        Some(UnitSpecialAction::ReadyTargeted {
            use_special_flag: true,
            media_extinguished: true,
            ..
        })
    ));
    assert!(view2.combat_special_action(1).is_none());
}

fn build_wight_pop_opening_world(tick: u32, enemy_cell: (i32, i32)) -> MockWorld {
    let mut world = MockWorld::new(tick);
    let healer_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::HealerSupport,
        unit_weight: 350,
        ..default_melee_profile()
    });
    let wight_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::Detonator,
        blast_radius: 3 * WORLD_UNITS_PER_CELL,
        unit_weight: 200,
        is_undead: true,
        ..default_melee_profile()
    });
    let ghol_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::MeleeVanguard,
        unit_weight: 200,
        can_throw_carried: true,
        ..default_melee_profile()
    });

    let healer_slot = world.add_unit(10, healer_def, 0, 0, (4, 16), 200);
    let _wight_slot = world.add_unit(11, wight_def, 0, 0, (6, 16), 100);
    let _ghol_slot = world.add_unit(12, ghol_def, 0, 0, (5, 17), 200);
    world
        .healers
        .insert(healer_slot, HealerAction::Ready { untargeted: false });

    world.add_unit(20, 0, 1, 1, enemy_cell, 200);
    world
}

#[test]
fn wight_pop_opening_roll_is_deterministic_and_roughly_half() {
    let world = build_wight_pop_opening_world(10, (30, 16));
    let mut enabled_count = 0usize;

    for seed in 1u32..=100 {
        let mut brain = BotBrain::with_difficulty(seed, 1, 0, BotDifficulty::Hard);
        let _ = brain.tick_view(&world, &MockEncoder);
        let rolled = brain.micro_memory().wight_pop_opening_enabled();
        assert!(
            rolled.is_some(),
            "seed {seed} should roll wight-pop opening"
        );

        let mut replay_brain = BotBrain::with_difficulty(seed, 1, 0, BotDifficulty::Hard);
        let _ = replay_brain.tick_view(&world, &MockEncoder);
        assert_eq!(
            rolled,
            replay_brain.micro_memory().wight_pop_opening_enabled(),
            "seed {seed} roll must be deterministic"
        );

        if rolled == Some(true) {
            enabled_count += 1;
        }
    }

    assert!(
        (40..=60).contains(&enabled_count),
        "expected ~50% wight-pop roll rate across 100 seeds, got {enabled_count}"
    );
}

#[test]
fn wight_pop_opening_heals_wight_and_holds_it_from_flanking() {
    let mut world = build_wight_pop_opening_world(20, (30, 16));
    let enabled_seed = (1u32..=100)
        .find(|&seed| {
            let mut check_brain = BotBrain::with_difficulty(seed, 1, 0, BotDifficulty::Hard);
            let _ = check_brain.tick_view(&world, &MockEncoder);
            check_brain.micro_memory().wight_pop_opening_enabled() == Some(true)
        })
        .expect("at least one seed should enable wight-pop opening");

    let mut brain = BotBrain::with_difficulty(enabled_seed, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let healed_wight = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL
                    && t.unit_ids == vec![10]
                    && t.target_ids == vec![11]
        )
    });
    assert!(
        healed_wight,
        "Journeyman should target friendly Wight with special heal, got {pkts:?}"
    );
    assert!(brain.micro_memory().is_unit_held_for_wight_pop(11));

    let wight_moved = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Movement(m) if m.unit_ids.contains(&11)
        )
    });
    assert!(
        !wight_moved,
        "Wight should be held for popping rather than sent flanking"
    );

    world.tick = 40;
    world.units[3].position = (14 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    let _ = brain.tick_view(&world, &MockEncoder);
    assert!(
        !brain.micro_memory().is_unit_held_for_wight_pop(11),
        "opening should abort cleanly once enemy approaches within 18 cells"
    );
}

#[test]
fn pus_carrying_ghol_prioritizes_dwarf_and_archer_over_melee() {
    let mut world = MockWorld::new(60);
    let ghol_slot = world.add_unit(10, 0, 0, 0, (10, 16), 200);
    world.add_unit(20, 0, 1, 1, (14, 16), 200);
    world.add_unit(21, 1, 1, 1, (17, 16), 200);
    world.scavenged.insert(
        ghol_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 10 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let mut brain = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);
    let hit_dwarf = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL
                    && t.unit_ids == vec![10]
                    && t.target_ids == vec![21]
        )
    });
    assert!(
        hit_dwarf,
        "pus-carrying Ghol should prioritize enemy Dwarf over closer melee, got {pkts:?}"
    );

    let mut world2 = MockWorld::new(60);
    let ghol_slot2 = world2.add_unit(10, 0, 0, 0, (10, 16), 200);
    world2.add_unit(20, 0, 1, 1, (14, 16), 200);
    world2.add_unit(22, 2, 1, 1, (17, 16), 200);
    world2.scavenged.insert(
        ghol_slot2,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 10 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let mut brain2 = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let pkts2 = brain2.tick_view(&world2, &MockEncoder);
    let hit_archer = pkts2.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL
                    && t.unit_ids == vec![10]
                    && t.target_ids == vec![22]
        )
    });
    assert!(
        hit_archer,
        "pus-carrying Ghol should prioritize enemy Archer over closer melee, got {pkts2:?}"
    );
}

#[test]
fn pus_carrying_ghol_closes_in_and_widens_explosive_pickup_range() {
    let mut world = MockWorld::new(60);
    let ghol_slot = world.add_unit(10, 0, 0, 0, (8, 16), 200);
    world.add_unit(21, 1, 1, 1, (21, 16), 200);
    world.scavenged.insert(
        ghol_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 10 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let mut brain = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);
    let closed_in = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Movement(m) if m.unit_ids == vec![10]
        )
    });
    assert!(
        closed_in,
        "pus-carrying Ghol just outside throw range should close in on enemy Dwarf, got {pkts:?}"
    );

    let mut pickup_world = MockWorld::new(60);
    let ghol_slot = pickup_world.add_unit(10, 0, 0, 0, (4, 16), 200);
    pickup_world.pickup_capable.insert(ghol_slot);
    pickup_world.pickable.push(PickableItemView {
        object_index: 5,
        object_identifier: 77,
        position: (20 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
        priority: 800,
        is_explosive: true,
        is_healing: false,
    });

    let mut pickup_brain = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let pickup_pkts = pickup_brain.tick_view(&pickup_world, &MockEncoder);
    let picked_up = pickup_pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::PickUp(pu)
                if pu.object_index == 5
                    && pu.object_identifier == 77
                    && pu.unit_ids == vec![10]
        )
    });
    assert!(
        picked_up,
        "Ghol should pick up high-priority explosive pus within widened 20-cell range, got {pickup_pkts:?}"
    );
}

#[test]
fn artillery_prefers_flank_edge_blast_over_stop_and_respects_long_stop_cooldown() {
    let mut world = MockWorld::new(60);
    let art_slot = world.add_unit(10, 1, 0, 0, (10, 20), 200);
    let ally1_slot = world.add_unit(11, 0, 0, 0, (14, 20), 200);
    let ally2_slot = world.add_unit(12, 0, 0, 0, (20, 20), 200);
    world.units[ally1_slot].position.0 = 13 * WORLD_UNITS_PER_CELL + 256;
    world.units[ally2_slot].position.0 = 20 * WORLD_UNITS_PER_CELL + 256;
    let enemy_slot = world.add_unit(20, 0, 1, 1, (17, 20), 200);
    world.units[art_slot].has_target_order = true;
    world.units[art_slot].target_slot = Some(enemy_slot);

    let mut brain = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);
    let issued_atkloc = pkts
        .iter()
        .any(|p| matches!(&p.payload, CommandPayload::AttackLocation(a) if a.unit_ids == vec![10]));
    let issued_stop = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )
    });
    assert!(
        issued_atkloc && !issued_stop,
        "artillery should find a flank edge-blast AttackLocation instead of stopping: {pkts:?}"
    );

    let mut boxed = MockWorld::new(60);
    let art_slot = boxed.add_unit(10, 1, 0, 0, (10, 20), 200);
    boxed.add_unit(11, 0, 0, 0, (16, 20), 200);
    boxed.add_unit(12, 0, 0, 0, (18, 20), 200);
    boxed.add_unit(13, 0, 0, 0, (17, 19), 200);
    boxed.add_unit(14, 0, 0, 0, (17, 21), 200);
    let enemy_slot = boxed.add_unit(20, 0, 1, 1, (17, 20), 200);
    boxed.units[art_slot].has_target_order = true;
    boxed.units[art_slot].target_slot = Some(enemy_slot);

    let mut stop_brain = BotBrain::with_difficulty(43, 1, 0, BotDifficulty::Hard);
    let p60 = stop_brain.tick_view(&boxed, &MockEncoder);
    assert!(
        p60.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "actively aiming artillery with no safe blast point must stop: {p60:?}"
    );

    boxed.tick = 80;
    let p80 = stop_brain.tick_view(&boxed, &MockEncoder);
    assert!(
        !p80.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "artillery STOP cooldown must suppress repeated STOP within 20 ticks: {p80:?}"
    );

    boxed.tick = 120;
    boxed.units[art_slot].has_target_order = false;
    boxed.units[art_slot].target_slot = None;
    let p120 = stop_brain.tick_view(&boxed, &MockEncoder);
    assert!(
        !p120.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "idle artillery without an active target or AttackLocation must not emit STOP: {p120:?}"
    );
}

#[test]
fn mid_combat_suppresses_non_essential_scavenge_pickups() {
    let mut world = MockWorld::new(60);
    let ghol_slot = world.add_unit(10, 0, 0, 0, (10, 20), 200);
    world.add_unit(11, 0, 0, 0, (18, 20), 200);
    let enemy_slot = world.add_unit(20, 0, 1, 1, (24, 20), 200);
    world.pickup_capable.insert(ghol_slot);
    world.pickable.push(PickableItemView {
        object_index: 5,
        object_identifier: 77,
        position: (11 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        priority: 800,
        is_explosive: true,
        is_healing: false,
    });

    let mut brain = BotBrain::with_difficulty(44, 1, 0, BotDifficulty::Hard);
    let during_clash = brain.tick_view(&world, &MockEncoder);
    assert!(
        !during_clash
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::PickUp(_))),
        "scavenge PickUp must be suppressed while friendly army is in close combat: {during_clash:?}"
    );

    world.tick = 90;
    world.units[enemy_slot].position = (40 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL);
    let after_clash = brain.tick_view(&world, &MockEncoder);
    assert!(
        after_clash.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::PickUp(pu)
                if pu.object_index == 5 && pu.object_identifier == 77 && pu.unit_ids == vec![10]
        )),
        "scavenge PickUp should resume once enemies are outside close combat range: {after_clash:?}"
    );
}

#[test]
fn melee_pounce_skips_healthy_frontline_melee_and_caps_attackers_on_high_value_targets() {
    let mut world = MockWorld::new(60);
    for i in 0..6 {
        world.add_unit(
            10 + i,
            0,
            0,
            0,
            (17 + (i as i32 % 2), 19 + (i as i32 / 2)),
            200,
        );
    }
    world.add_unit(20, 0, 1, 1, (20, 19), 200);
    world.add_unit(21, 0, 1, 1, (20, 20), 200);
    world.add_unit(22, 0, 1, 1, (20, 21), 200);

    let mut brain = BotBrain::with_difficulty(45, 1, 0, BotDifficulty::Hard);
    let melee_only = brain.tick_view(&world, &MockEncoder);
    assert!(
        !melee_only
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::Target(_))),
        "melee pounce must not pile onto healthy frontline enemy melee: {melee_only:?}"
    );

    world.tick = 90;
    world.add_unit(25, 1, 1, 1, (21, 20), 200);
    let with_artillery = brain.tick_view(&world, &MockEncoder);
    let pounce_cmd = with_artillery.iter().find_map(|p| match &p.payload {
        CommandPayload::Target(t) if t.target_ids == vec![25] => Some(t),
        _ => None,
    });
    let pounce = pounce_cmd.expect("melee should pounce on nearby enemy artillery");
    assert!(
        !pounce.unit_ids.is_empty() && pounce.unit_ids.len() <= 3,
        "melee pounce must cap attackers to at most 3 units, got {:?}",
        pounce.unit_ids
    );
}

#[test]
fn single_unit_scavenged_close_in_respects_cooldown_and_dest_hysteresis() {
    let mut world = MockWorld::new(60);
    let ghol_slot = world.add_unit(10, 0, 0, 0, (8, 16), 200);
    world.add_unit(21, 1, 1, 1, (21, 16), 200);
    world.scavenged.insert(
        ghol_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 10 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let mut brain = BotBrain::with_difficulty(46, 1, 0, BotDifficulty::Hard);
    let first = brain.tick_view(&world, &MockEncoder);
    assert!(
        first
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids == vec![10])),
        "initial scavenged close-in move should be emitted: {first:?}"
    );

    world.tick = 85;
    let second = brain.tick_view(&world, &MockEncoder);
    assert!(
        !second
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids == vec![10])),
        "single-unit scavenged close-in must not re-issue Move within cooldown/hysteresis: {second:?}"
    );
}

#[test]
fn detonator_moves_clear_of_friendly_blob_when_enemy_approaches_and_respects_cooldown() {
    let mut world = MockWorld::new(60);
    let wight_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::Detonator,
        blast_radius: 3 * WORLD_UNITS_PER_CELL,
        unit_weight: 200,
        is_undead: true,
        self_detonation_untargeted: true,
        ..default_melee_profile()
    });

    world.add_unit(10, wight_def, 0, 0, (12, 16), 100);
    world.add_unit(11, 0, 0, 0, (11, 16), 200);
    world.add_unit(12, 2, 0, 0, (11, 15), 200);
    let enemy_slot = world.add_unit(20, 2, 1, 1, (20, 16), 200);

    let mut brain = BotBrain::with_difficulty(501, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let det_move = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if m.unit_ids == vec![10] => m.waypoints.last().copied(),
        _ => None,
    });
    let dest = det_move.expect("detonator near valuable friendlies under threat must relocate");
    let friendly_center = (11 * WORLD_UNITS_PER_CELL, 15 * WORLD_UNITS_PER_CELL + 256);
    let dx = (dest.x - friendly_center.0) as i64;
    let dy = (dest.y - friendly_center.1) as i64;
    let dist_sq = dx * dx + dy * dy;
    let min_clear = i64::from(5 * WORLD_UNITS_PER_CELL);
    assert!(
        dist_sq >= min_clear * min_clear,
        "detonator escape waypoint ({}, {}) must clear friendly cluster by at least 5 cells",
        dest.x,
        dest.y
    );

    world.tick = 70;
    let during_cooldown = brain.tick_view(&world, &MockEncoder);
    assert!(
        !during_cooldown
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids.contains(&10))),
        "detonator safety move must respect cooldown and not thrash: {during_cooldown:?}"
    );

    world.tick = 120;
    world.units[enemy_slot].position = (13 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    let near_allies = brain.tick_view(&world, &MockEncoder);
    assert!(
        !near_allies.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_SPECIAL && g.unit_ids.contains(&10)
        )),
        "detonator must not self-detonate when friendly value in blast exceeds enemy value: {near_allies:?}"
    );
}

#[test]
fn strategy_squad_orders_keep_detonator_offset_clear_of_friendly_clusters() {
    let mut world = MockWorld::new(60);
    let wight_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::Detonator,
        blast_radius: 3 * WORLD_UNITS_PER_CELL,
        unit_weight: 200,
        is_undead: true,
        self_detonation_untargeted: true,
        ..default_melee_profile()
    });

    world.add_unit(10, wight_def, 0, 0, (10, 12), 100);
    world.add_unit(11, 0, 0, 0, (10, 16), 200);
    world.add_unit(12, 0, 0, 0, (11, 16), 200);
    world.add_unit(13, 2, 0, 0, (9, 16), 200);
    world.add_unit(20, 0, 1, 1, (26, 16), 200);
    world.add_unit(21, 2, 1, 1, (27, 16), 200);

    let mut brain = BotBrain::with_difficulty(502, 1, 0, BotDifficulty::Hard);
    let mut pkts = brain.tick_view(&world, &MockEncoder);
    world.tick = 120;
    pkts.extend(brain.tick_view(&world, &MockEncoder));

    let det_goal = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if m.unit_ids == vec![10] => m.waypoints.last().copied(),
        _ => None,
    });
    let goal = det_goal.unwrap_or_else(|| {
        panic!("strategy should issue a staging/approach move for live detonator: {pkts:?}")
    });

    let friendly_positions = [
        (10 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
        (11 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
        (9 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
    ];
    let min_sep = i64::from(6 * WORLD_UNITS_PER_CELL);
    for &(fx, fy) in &friendly_positions {
        let dx = i64::from(goal.x - fx);
        let dy = i64::from(goal.y - fy);
        assert!(
            dx * dx + dy * dy >= min_sep * min_sep,
            "detonator strategy goal ({}, {}) must stay at least 6 cells clear of friendly unit ({fx}, {fy})",
            goal.x,
            goal.y
        );
    }
}

#[test]
fn fast_melee_stretched_ahead_of_slower_melee_rallies_near_main_body() {
    let mut world = MockWorld::new(60);
    let slow_melee_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::MeleeVanguard,
        base_speed: 24,
        unit_weight: 200,
        ..default_melee_profile()
    });
    let fast_melee_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::MeleeVanguard,
        base_speed: 52,
        unit_weight: 220,
        ..default_melee_profile()
    });

    for i in 0..6 {
        world.add_unit(10 + i, slow_melee_def, 0, 0, (8, 13 + i as i32), 200);
    }
    for i in 0..4 {
        world.add_unit(20 + i, fast_melee_def, 0, 0, (15, 14 + i as i32), 200);
    }
    for i in 0..10 {
        world.add_unit(
            30 + i,
            slow_melee_def,
            1,
            1,
            (25 + (i as i32 % 2), 13 + (i as i32 / 2)),
            200,
        );
    }

    let mut brain = BotBrain::with_difficulty(601, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let fast_rally = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if (20..24).all(|id| m.unit_ids.contains(&id)) => {
            m.waypoints.last().copied()
        }
        _ => None,
    });
    let rally_wp = fast_rally.unwrap_or_else(|| {
        panic!("stretched fast melee should receive a rally movement order: {pkts:?}")
    });
    assert!(
        rally_wp.x <= 12 * WORLD_UNITS_PER_CELL,
        "fast melee stretched 7 cells ahead must rally near slower main body (x <= 12 cells), got x={}",
        rally_wp.x / WORLD_UNITS_PER_CELL
    );

    let slow_advance = pkts.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            (10..16).all(|id| m.unit_ids.contains(&id))
                && m.waypoints
                    .last()
                    .is_some_and(|wp| wp.x >= 14 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        slow_advance,
        "slower melee main body should continue advancing forward to catch up: {pkts:?}"
    );
}

#[test]
fn medium_melee_group_stays_unified_instead_of_splitting_flank_wing() {
    let mut world = MockWorld::new(60);
    for i in 0..8 {
        world.add_unit(10 + i, 0, 0, 0, (8, 12 + i as i32), 200);
    }
    for i in 0..7 {
        world.add_unit(20 + i, 0, 1, 1, (24, 12 + i as i32), 200);
    }
    world.add_unit(27, 1, 1, 1, (25, 16), 200);

    for seed in [701u32, 702, 703, 704, 705] {
        let mut brain = BotBrain::with_difficulty(seed, 1, 0, BotDifficulty::Hard);
        let pkts = brain.tick_view(&world, &MockEncoder);
        let plan = brain.strategic_plan().expect("strategic plan computed");
        assert!(
            !matches!(plan.posture, StrategicPosture::FlankAttack { .. }),
            "8 melee against equal-strength enemy must not split into FlankAttack (seed={seed}): {:?}",
            plan.posture
        );
        let unified_move = pkts.iter().any(|p| match &p.payload {
            CommandPayload::Movement(m) => m.unit_ids.len() == 8,
            _ => false,
        });
        assert!(
            unified_move,
            "all 8 melee units must advance together in one unified front (seed={seed}): {pkts:?}"
        );
    }

    let mut uphill_world = MockWorld::new(300);
    uphill_world.high_ground_min_x = Some(20 * WORLD_UNITS_PER_CELL);
    for i in 0..10 {
        uphill_world.add_unit(10 + i, 0, 0, 0, (8, 11 + i as i32), 200);
    }
    for i in 0..4 {
        uphill_world.add_unit(30 + i, 2, 0, 0, (6, 13 + i as i32), 200);
    }
    for i in 0..10 {
        uphill_world.add_unit(
            40 + i,
            0,
            1,
            1,
            (24 + (i as i32 % 2), 11 + (i as i32 / 2)),
            200,
        );
    }
    for i in 0..4 {
        uphill_world.add_unit(50 + i, 2, 1, 1, (26, 13 + i as i32), 200);
    }
    let mut uphill_brain = BotBrain::with_difficulty(706, 1, 0, BotDifficulty::Hard);
    let _ = uphill_brain.tick_view(&uphill_world, &MockEncoder);
    uphill_world.tick = 600;
    let _ = uphill_brain.tick_view(&uphill_world, &MockEncoder);
    let uphill_plan = uphill_brain.strategic_plan().expect("uphill plan computed");
    assert!(
        matches!(uphill_plan.posture, StrategicPosture::PokeAndScreen { .. }),
        "army with ranged facing compact enemy ball on high ground must prefer PokeAndScreen, got {:?}",
        uphill_plan.posture
    );
}

#[test]
fn flat_trajectory_explosive_guards_firing_corridor_and_redirects_or_stops() {
    let mut world = MockWorld::new(60);
    let warlock_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::ExplosiveArtillery,
        max_range: 12 * WORLD_UNITS_PER_CELL,
        blast_radius: 2 * WORLD_UNITS_PER_CELL,
        unit_weight: 400,
        flat_trajectory_explosive: true,
        ..default_melee_profile()
    });

    let art_slot = world.add_unit(10, warlock_def, 0, 0, (10, 16), 200);
    world.add_unit(11, 0, 0, 0, (14, 16), 200);
    let blocked_enemy = world.add_unit(20, 0, 1, 1, (19, 16), 200);
    world.units[art_slot].has_target_order = true;
    world.units[art_slot].target_slot = Some(blocked_enemy);

    let mut stop_brain = BotBrain::with_difficulty(801, 1, 0, BotDifficulty::Hard);
    let stop_pkts = stop_brain.tick_view(&world, &MockEncoder);
    assert!(
        !stop_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.unit_ids.contains(&10) && t.target_ids == vec![20]
        )),
        "flat-trajectory artillery must not target enemy through friendly in firing corridor: {stop_pkts:?}"
    );
    assert!(
        stop_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "flat-trajectory artillery aiming through friendly with no safe target must stop: {stop_pkts:?}"
    );

    let mut redirect_world = MockWorld::new(60);
    let warlock_def = redirect_world.profiles.len();
    redirect_world.profiles.push(UnitProfile {
        role: UnitRole::ExplosiveArtillery,
        max_range: 12 * WORLD_UNITS_PER_CELL,
        blast_radius: 2 * WORLD_UNITS_PER_CELL,
        unit_weight: 400,
        flat_trajectory_explosive: true,
        ..default_melee_profile()
    });
    let art_slot = redirect_world.add_unit(10, warlock_def, 0, 0, (10, 16), 200);
    redirect_world.add_unit(11, 0, 0, 0, (14, 16), 200);
    let blocked_enemy = redirect_world.add_unit(20, 0, 1, 1, (19, 16), 200);
    let _clear_enemy = redirect_world.add_unit(21, 0, 1, 1, (15, 22), 200);
    redirect_world.units[art_slot].has_target_order = true;
    redirect_world.units[art_slot].target_slot = Some(blocked_enemy);

    let mut redirect_brain = BotBrain::with_difficulty(802, 1, 0, BotDifficulty::Hard);
    let redirect_pkts = redirect_brain.tick_view(&redirect_world, &MockEncoder);
    assert!(
        redirect_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.unit_ids == vec![10] && t.target_ids == vec![21]
        )),
        "flat-trajectory artillery should redirect to enemy with a clear corridor: {redirect_pkts:?}"
    );
}

#[test]
fn idle_artillery_with_passive_target_slot_does_not_spam_stop() {
    let mut boxed = MockWorld::new(60);
    let art_slot = boxed.add_unit(10, 1, 0, 0, (10, 20), 200);
    boxed.add_unit(11, 0, 0, 0, (16, 20), 200);
    boxed.add_unit(12, 0, 0, 0, (18, 20), 200);
    boxed.add_unit(13, 0, 0, 0, (17, 19), 200);
    boxed.add_unit(14, 0, 0, 0, (17, 21), 200);
    let enemy_slot = boxed.add_unit(20, 0, 1, 1, (17, 20), 200);

    boxed.units[art_slot].has_target_order = false;
    boxed.units[art_slot].has_attack_location_order = false;
    boxed.units[art_slot].in_melee_swing = false;
    boxed.units[art_slot].target_slot = Some(enemy_slot);

    let mut brain = BotBrain::with_difficulty(803, 1, 0, BotDifficulty::Hard);
    for tick in [60u32, 120, 180, 240] {
        boxed.tick = tick;
        let pkts = brain.tick_view(&boxed, &MockEncoder);
        assert!(
            !pkts.iter().any(|p| matches!(
                &p.payload,
                CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
            )),
            "idle artillery with passive target_slot must not emit GENERAL_STOP at tick {tick}: {pkts:?}"
        );
    }

    boxed.tick = 300;
    boxed.units[art_slot].in_melee_swing = true;
    let active_pkts = brain.tick_view(&boxed, &MockEncoder);
    assert!(
        active_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "actively attacking artillery aiming into friendlies must emit GENERAL_STOP: {active_pkts:?}"
    );

    boxed.tick = 350;
    let cooldown_pkts = brain.tick_view(&boxed, &MockEncoder);
    assert!(
        !cooldown_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::General(g) if g.action == GENERAL_STOP && g.unit_ids.contains(&10)
        )),
        "GENERAL_STOP cooldown must remain active for 60 ticks: {cooldown_pkts:?}"
    );
}

#[test]
fn melee_aoe_classifies_as_vanguard_and_homing_ranged_aoe_sets_flat_trajectory() {
    let mut world = EngineWorld::default();

    let proj_slam = FourCC(*b"pslm");
    let proj_fireball = FourCC(*b"pfbl");
    let proj_mortar = FourCC(*b"pmrt");

    world.catalog.insert_projectile(
        proj_slam,
        make_myth2_damage_proj(proj_slam, 120, 1024, 0, None),
    );
    world.catalog.insert_projectile(
        proj_fireball,
        make_myth2_damage_proj(proj_fireball, 120, 1024, 0x0000_0002, None),
    );
    world.catalog.insert_projectile(
        proj_mortar,
        make_myth2_damage_proj(proj_mortar, 150, 1536, 0x0001_0000, None),
    );

    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"trow"),
        0,
        proj_slam,
        (2 * WORLD_UNITS_PER_CELL) as i16,
        0,
    ));
    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"wrlk"),
        0,
        proj_fireball,
        (10 * WORLD_UNITS_PER_CELL) as i16,
        0,
    ));
    world.monster_definitions.push(make_myth2_monster_def(
        FourCC(*b"mrtr"),
        0,
        proj_mortar,
        (12 * WORLD_UNITS_PER_CELL) as i16,
        0,
    ));

    let view = Myth2EngineWorldView::new(&world);

    let trow = view.classify_definition(0);
    assert_eq!(trow.role, UnitRole::MeleeVanguard);
    assert!(!trow.flat_trajectory_explosive);

    let warlock = view.classify_definition(1);
    assert_eq!(warlock.role, UnitRole::ExplosiveArtillery);
    assert!(warlock.flat_trajectory_explosive);

    let mortar = view.classify_definition(2);
    assert_eq!(mortar.role, UnitRole::ExplosiveArtillery);
    assert!(!mortar.flat_trajectory_explosive);
}

#[test]
fn friendly_units_evade_approaching_explosive_carrier() {
    let mut world = MockWorld::new(60);
    world.add_unit(10, 1, 0, 0, (12, 16), 200);
    world.add_unit(11, 2, 0, 0, (12, 17), 200);
    let carrier_slot = world.add_unit(20, 0, 1, 1, (15, 16), 200);
    world.scavenged.insert(
        carrier_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 8 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let mut brain = BotBrain::with_difficulty(901, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);
    let evaded = pkts.iter().any(|p| match &p.payload {
        CommandPayload::General(g) => {
            g.action == GENERAL_SCATTER && g.unit_ids.contains(&10) && g.unit_ids.contains(&11)
        }
        CommandPayload::Movement(m) => {
            (m.unit_ids.contains(&10) || m.unit_ids.contains(&11))
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 12 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        evaded,
        "friendly units must evade approaching MeleeVanguard carrying an explosive item: {pkts:?}"
    );
}

#[test]
fn ranged_focus_fire_prioritizes_approaching_explosive_carrier_and_overrides_cooldown() {
    let mut world = MockWorld::new(60);
    let archer1 = world.add_unit(10, 2, 0, 0, (8, 16), 200);
    let archer2 = world.add_unit(11, 2, 0, 0, (8, 17), 200);
    let closer_melee = world.add_unit(20, 0, 1, 1, (13, 16), 200);

    let mut brain = BotBrain::with_difficulty(902, 1, 0, BotDifficulty::Hard);
    let first = brain.tick_view(&world, &MockEncoder);
    assert!(
        first.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t) if t.target_ids == vec![20]
        )),
        "ranged units should initially focus-fire the closer melee unit: {first:?}"
    );

    world.tick = 80;
    world.units[archer1].has_target_order = true;
    world.units[archer1].target_slot = Some(closer_melee);
    world.units[archer2].has_target_order = true;
    world.units[archer2].target_slot = Some(closer_melee);
    let carrier_slot = world.add_unit(21, 0, 1, 1, (15, 16), 200);
    world.scavenged.insert(
        carrier_slot,
        UnitSpecialAction::ReadyTargeted {
            min_range_wu: WORLD_UNITS_PER_CELL,
            range_wu: 8 * WORLD_UNITS_PER_CELL,
            blast_radius_wu: 2 * WORLD_UNITS_PER_CELL,
            projectile_speed: 256,
            media_extinguished: false,
            high_arc: true,
            attack_location_only: false,
            use_special_flag: true,
        },
    );

    let second = brain.tick_view(&world, &MockEncoder);
    assert!(
        second.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::Target(t)
                if t.target_ids == vec![21] && (t.unit_ids.contains(&10) || t.unit_ids.contains(&11))
        )),
        "ranged focus-fire must switch onto approaching explosive carrier within 12 cells even during switch cooldown: {second:?}"
    );
}

#[test]
fn live_detonator_relocates_at_bow_range_and_enforces_eight_cell_clearance() {
    let mut world = MockWorld::new(60);
    let wight_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::Detonator,
        blast_radius: 3 * WORLD_UNITS_PER_CELL,
        unit_weight: 200,
        is_undead: true,
        self_detonation_untargeted: true,
        ..default_melee_profile()
    });

    world.add_unit(10, wight_def, 0, 0, (12, 16), 100);
    world.add_unit(11, 2, 0, 0, (10, 16), 200);
    world.add_unit(12, 2, 0, 0, (10, 15), 200);
    world.add_unit(20, 2, 1, 1, (26, 16), 200);

    let mut brain = BotBrain::with_difficulty(903, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let det_move = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if m.unit_ids == vec![10] => m.waypoints.last().copied(),
        _ => None,
    });
    let dest = det_move.expect(
        "live detonator near friendly archers must relocate when enemy archer is 14 cells away",
    );
    let friendly_center = (10 * WORLD_UNITS_PER_CELL, 15 * WORLD_UNITS_PER_CELL + 256);
    let dx = i64::from(dest.x - friendly_center.0);
    let dy = i64::from(dest.y - friendly_center.1);
    let min_clear = i64::from(8 * WORLD_UNITS_PER_CELL);
    assert!(
        dx * dx + dy * dy >= min_clear * min_clear,
        "detonator escape waypoint ({}, {}) must enforce at least 8 cells clearance from friendly archers",
        dest.x,
        dest.y
    );
}

#[test]
fn fast_melee_three_cells_ahead_still_rallies_at_close_approach() {
    let mut world = MockWorld::new(60);
    let slow_melee_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::MeleeVanguard,
        base_speed: 24,
        unit_weight: 200,
        ..default_melee_profile()
    });
    let fast_melee_def = world.profiles.len();
    world.profiles.push(UnitProfile {
        role: UnitRole::MeleeVanguard,
        base_speed: 52,
        unit_weight: 220,
        ..default_melee_profile()
    });

    for i in 0..6 {
        world.add_unit(10 + i, slow_melee_def, 0, 0, (12, 13 + i as i32), 200);
    }
    for i in 0..4 {
        world.add_unit(20 + i, fast_melee_def, 0, 0, (15, 14 + i as i32), 200);
    }
    for i in 0..10 {
        let slot = world.add_unit(
            30 + i,
            slow_melee_def,
            1,
            1,
            (18 + (i as i32 % 2), 13 + (i as i32 / 2)),
            200,
        );
        world.units[slot].position.0 += WORLD_UNITS_PER_CELL / 2;
    }

    let mut brain = BotBrain::with_difficulty(602, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let fast_rally = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if (20..24).all(|id| m.unit_ids.contains(&id)) => {
            m.waypoints.last().copied()
        }
        _ => None,
    });
    let rally_wp = fast_rally.unwrap_or_else(|| {
        panic!(
            "fast melee 3 cells ahead and 3.5 cells from enemy should rally to slow bulk: {pkts:?}"
        )
    });
    assert!(
        rally_wp.x <= 13 * WORLD_UNITS_PER_CELL,
        "fast melee must rally alongside slow melee bulk (x <= 13 cells), got x={}",
        rally_wp.x / WORLD_UNITS_PER_CELL
    );
}

#[test]
fn vanguard_far_ahead_of_friendly_ranged_paces_to_stage_together() {
    let mut world = MockWorld::new(60);
    for i in 0..6 {
        world.add_unit(10 + i, 0, 0, 0, (19, 13 + i as i32), 200);
    }
    for i in 0..2 {
        world.add_unit(20 + i, 2, 0, 0, (6, 15 + i as i32), 200);
    }
    for i in 0..8 {
        world.add_unit(
            30 + i,
            0,
            1,
            1,
            (25 + (i as i32 % 2), 13 + (i as i32 / 2)),
            200,
        );
    }

    let mut brain = BotBrain::with_difficulty(603, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);

    let vanguard_rally = pkts.iter().find_map(|p| match &p.payload {
        CommandPayload::Movement(m) if (10..16).all(|id| m.unit_ids.contains(&id)) => {
            m.waypoints.last().copied()
        }
        _ => None,
    });
    let rally_wp = vanguard_rally.unwrap_or_else(|| {
        panic!("vanguard >10 cells ahead of friendly ranged should receive a pacing rally order: {pkts:?}")
    });
    assert!(
        rally_wp.x < 16 * WORLD_UNITS_PER_CELL,
        "vanguard 13 cells ahead of ranged must pull back to stage closer to archers (x < 16 cells), got x={}",
        rally_wp.x / WORLD_UNITS_PER_CELL
    );
}

#[test]
fn ranged_soldier_with_carried_and_special_attacks_classifies_as_ranged_direct() {
    use mandrake_sim::attack_ai::AttackDefinition;

    let mut world = EngineWorld::default();
    let bullet_tag = FourCC::new(*b"rbul");
    let grenade_tag = FourCC::new(*b"rgrn");

    let mut bullet = make_myth2_damage_proj(bullet_tag, 80, 0, 0, None);
    bullet.speed = 768;
    world.catalog.projectiles.insert(bullet_tag, bullet);

    let mut grenade =
        make_myth2_damage_proj(grenade_tag, 180, 2 * WORLD_UNITS_PER_CELL as i16, 0, None);
    grenade.speed = 123;
    world.catalog.projectiles.insert(grenade_tag, grenade);

    let mut def = make_myth2_monster_def(FourCC::new(*b"sono"), 0, bullet_tag, 640, 0);
    def.speed = 25;
    def.object_vitality = 614;
    def.ai.attacks = vec![
        AttackDefinition {
            flags: 0,
            miss_fraction: 0,
            projectile: None,
            minimum_range: 0,
            maximum_range: 640,
            sequences: [(0, -1); 4],
            repetitions: 1,
            velocity: 0,
            velocity_delta: 0,
            error: 0,
            error_experience: 0,
            recovery: 15,
            recovery_experience: 0,
            flags_3c: 0,
            mana: 0,
        },
        AttackDefinition {
            flags: 0x00a0,
            miss_fraction: 0,
            projectile: None,
            minimum_range: 0,
            maximum_range: 8192,
            sequences: [(0, -1); 4],
            repetitions: 1,
            velocity: 123,
            velocity_delta: 0,
            error: 0,
            error_experience: 0,
            recovery: 90,
            recovery_experience: 0,
            flags_3c: 1,
            mana: 0,
        },
        AttackDefinition {
            flags: 0x0608,
            miss_fraction: 0,
            projectile: Some(bullet_tag),
            minimum_range: 1536,
            maximum_range: 12800,
            sequences: [(0, -1); 4],
            repetitions: 1,
            velocity: 768,
            velocity_delta: 0,
            error: 0,
            error_experience: 0,
            recovery: 26,
            recovery_experience: 0,
            flags_3c: 1,
            mana: 0,
        },
        AttackDefinition {
            flags: 0x0090,
            miss_fraction: 0,
            projectile: Some(grenade_tag),
            minimum_range: 1024,
            maximum_range: 7168,
            sequences: [(0, -1); 4],
            repetitions: 1,
            velocity: 123,
            velocity_delta: 0,
            error: 0,
            error_experience: 0,
            recovery: 90,
            recovery_experience: 0,
            flags_3c: 1,
            mana: 0,
        },
    ];
    world.monster_definitions.push(def);

    let profile = mandrake_server::bot::myth2::classify_definition(&world, 0);
    assert_eq!(profile.role, UnitRole::RangedDirect);
    assert!(profile.can_throw_carried);
    assert_eq!(profile.max_range, 12800);
}

#[test]
fn bullet_dodge_preserves_attack_windup_and_skips_supersonic_linear_shots_but_dodges_explosives() {
    let mut windup_world = MockWorld::new(56);
    let shooter = windup_world.add_unit(10, 2, 0, 0, (12, 20), 200);
    windup_world.units[shooter].in_melee_swing = true;
    windup_world.add_unit(20, 2, 1, 1, (22, 20), 200);
    windup_world.flights.push(ProjectileFlightView {
        tracking_key: 1,
        position: (15 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        z: 128,
        velocity: (-240, 0, 0),
        gravity: 0,
        countdown: 0,
        at_rest: false,
        explosive_blast_radius: None,
        is_high_damage_linear: true,
        media_extinguished: false,
        owner_team: Some(1),
        target_slot: Some(shooter),
    });

    let is_perp_juke = |pkts: &[CommandPacket]| {
        pkts.iter().any(|p| {
            matches!(
                &p.payload,
                CommandPayload::Movement(m)
                    if m.unit_ids.contains(&10)
                        && m.waypoints.last().is_some_and(|wp| {
                            (wp.x - 12 * WORLD_UNITS_PER_CELL).abs() <= WORLD_UNITS_PER_CELL
                                && (wp.y - 20 * WORLD_UNITS_PER_CELL).abs()
                                    >= 2 * WORLD_UNITS_PER_CELL
                        })
            )
        })
    };

    let mut brain = BotBrain::with_difficulty(701, 1, 0, BotDifficulty::Hard);
    let mut pkts = Vec::new();
    for t in 50..=70 {
        windup_world.tick = t;
        pkts.extend(brain.tick_view(&windup_world, &MockEncoder));
    }
    assert!(
        !is_perp_juke(&pkts),
        "linear projectile must not cancel an active attack windup: {pkts:?}"
    );

    let mut bullet_world = MockWorld::new(56);
    let idle_ranged = bullet_world.add_unit(10, 2, 0, 0, (12, 20), 200);
    bullet_world.add_unit(20, 2, 1, 1, (24, 20), 200);
    bullet_world.flights.push(ProjectileFlightView {
        tracking_key: 2,
        position: (15 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        z: 128,
        velocity: (-768, 0, 0),
        gravity: 0,
        countdown: 0,
        at_rest: false,
        explosive_blast_radius: None,
        is_high_damage_linear: true,
        media_extinguished: false,
        owner_team: Some(1),
        target_slot: Some(idle_ranged),
    });
    let mut bullet_brain = BotBrain::with_difficulty(702, 1, 0, BotDifficulty::Hard);
    let mut bullet_pkts = Vec::new();
    for t in 50..=70 {
        bullet_world.tick = t;
        bullet_pkts.extend(bullet_brain.tick_view(&bullet_world, &MockEncoder));
    }
    assert!(
        !is_perp_juke(&bullet_pkts),
        "supersonic linear bullet must not trigger juke movement: {bullet_pkts:?}"
    );

    let mut grenade_world = MockWorld::new(56);
    let ranged_slot = grenade_world.add_unit(10, 2, 0, 0, (12, 20), 200);
    grenade_world.units[ranged_slot].in_melee_swing = true;
    grenade_world.add_unit(20, 2, 1, 1, (20, 20), 200);
    grenade_world.flights.push(ProjectileFlightView {
        tracking_key: 3,
        position: (13 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        z: 128,
        velocity: (-64, 0, 0),
        gravity: -4,
        countdown: 20,
        at_rest: false,
        explosive_blast_radius: Some(2 * WORLD_UNITS_PER_CELL),
        is_high_damage_linear: false,
        media_extinguished: false,
        owner_team: Some(1),
        target_slot: Some(ranged_slot),
    });
    let mut grenade_brain = BotBrain::with_difficulty(42, 1, 0, BotDifficulty::Hard);
    let mut grenade_pkts = Vec::new();
    for t in 50..=70 {
        grenade_world.tick = t;
        grenade_pkts.extend(grenade_brain.tick_view(&grenade_world, &MockEncoder));
    }
    assert!(
        is_perp_juke(&grenade_pkts),
        "incoming explosive grenade must still trigger perpendicular evasion during windup: {grenade_pkts:?}"
    );
}

#[test]
fn stale_idle_special_flag_does_not_freeze_unit_and_all_ranged_commits_hill() {
    let mut eng = EngineWorld::default();
    let mut def = make_myth2_monster_def(FourCC::new(*b"idle"), 0, FourCC::new(*b"proj"), 512, 0);
    def.speed = 20;
    def.object_vitality = 400;
    eng.monster_definitions.push(def);

    let mut obj = EngineObject::new(101, FourCC(*b"coll"));
    obj.vitality = 200;
    obj.max_vitality = 400;
    eng.monsters.push(EngineMonster {
        index: 0,
        identifier: 101,
        first_draw: 0,
        definition: 0,
        object: obj,
        mode: 6,
        anim_state: 0,
        speed: 20,
        position: (0, 0),
        flags: 0x0080_0000 | 0x08,
        flags_8: 0,
        neighbours: 0,
        impassable: 0,
        ambient: None,
        unmodelled: None,
        mirrored: false,
        team: 0,
        owner: 0,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: 1,
        flying_height: 0,
    });

    let view = Myth2EngineWorldView::new(&eng);
    let u = view.unit(0).expect("unit 0");
    assert!(
        !u.skip_ranged_squad_move,
        "idle monster (mode=6) with stale special-order flag must not block squad movement"
    );

    let mut hill_world = MockWorld::new(60);
    hill_world.game_type = 9;
    hill_world.add_unit(10, 2, 0, 0, (4, 20), 200);
    hill_world.add_unit(20, 2, 1, 1, (36, 20), 200);
    hill_world.flags.push(ObjectiveFlagView {
        position: (20 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        holder_team: -1,
        original_team: -1,
        is_movable_ball: false,
        object_index: -1,
        object_identifier: 0,
        touched_mask: 0,
    });

    let mut brain = BotBrain::with_difficulty(704, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&hill_world, &MockEncoder);
    let moved_toward_hill = pkts.iter().any(|p| {
        matches!(
            &p.payload,
            CommandPayload::Movement(m)
                if m.unit_ids.contains(&10)
                    && m.waypoints
                        .last()
                        .is_some_and(|wp| wp.x >= 16 * WORLD_UNITS_PER_CELL)
        )
    });
    assert!(
        moved_toward_hill,
        "all-ranged army with no vanguard must march toward the KOTH hill objective: {pkts:?}"
    );
}

#[test]
fn ranged_combat_threat_blocks_normal_pickups_but_allows_urgent_close_healing() {
    let mut world = MockWorld::new(60);
    let soldier = world.add_unit(10, 2, 0, 0, (10, 20), 200);
    world.units[soldier].health = 100;
    world.add_unit(20, 2, 1, 1, (22, 20), 200);
    world.pickup_capable.insert(soldier);
    world.pickable.push(PickableItemView {
        object_index: 5,
        object_identifier: 77,
        position: (11 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        priority: 800,
        is_explosive: true,
        is_healing: false,
    });

    let mut brain = BotBrain::with_difficulty(705, 1, 0, BotDifficulty::Hard);
    let pkts = brain.tick_view(&world, &MockEncoder);
    assert!(
        !pkts
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::PickUp(_))),
        "unit under enemy ranged threat must not scavenge non-healing ground items: {pkts:?}"
    );

    let mut heal_world = MockWorld::new(60);
    let wounded = heal_world.add_unit(10, 2, 0, 0, (10, 20), 200);
    heal_world.units[wounded].health = 100;
    heal_world.add_unit(20, 2, 1, 1, (22, 20), 200);
    heal_world.pickup_capable.insert(wounded);
    heal_world.pickable.push(PickableItemView {
        object_index: 6,
        object_identifier: 88,
        position: (11 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL),
        priority: 950,
        is_explosive: false,
        is_healing: true,
    });

    let mut heal_brain = BotBrain::with_difficulty(706, 1, 0, BotDifficulty::Hard);
    let heal_pkts = heal_brain.tick_view(&heal_world, &MockEncoder);
    assert!(
        heal_pkts.iter().any(|p| matches!(
            &p.payload,
            CommandPayload::PickUp(pu) if pu.object_index == 6 && pu.unit_ids == vec![10]
        )),
        "wounded unit under ranged threat should still grab an urgent close healing item: {heal_pkts:?}"
    );
}

#[test]
fn immovable_zero_attack_script_markers_are_excluded_from_enemy_perception() {
    let mut eng = EngineWorld::default();

    let mut marker_def =
        make_myth2_monster_def(FourCC::new(*b"mrkr"), 0, FourCC::new(*b"none"), 0, 0);
    marker_def.speed = 0;
    marker_def.object_vitality = 64;
    marker_def.ai.attacks.clear();
    marker_def.inventory = None;
    eng.monster_definitions.push(marker_def);

    let mut soldier_def =
        make_myth2_monster_def(FourCC::new(*b"sldr"), 0, FourCC::new(*b"shot"), 512, 0);
    soldier_def.speed = 25;
    soldier_def.object_vitality = 400;
    eng.monster_definitions.push(soldier_def);

    let mut marker_obj = EngineObject::new(201, FourCC(*b"coll"));
    marker_obj.vitality = 64;
    marker_obj.max_vitality = 64;
    eng.monsters.push(EngineMonster {
        index: 0,
        identifier: 201,
        first_draw: 0,
        definition: 0,
        object: marker_obj,
        mode: 6,
        anim_state: 0,
        speed: 0,
        position: (50 * WORLD_UNITS_PER_CELL, 50 * WORLD_UNITS_PER_CELL),
        flags: 0x9002,
        flags_8: 0,
        neighbours: 0,
        impassable: 0,
        ambient: None,
        unmodelled: None,
        mirrored: false,
        team: 1,
        owner: 1,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: 1,
        flying_height: 0,
    });

    let mut soldier_obj = EngineObject::new(202, FourCC(*b"coll"));
    soldier_obj.vitality = 400;
    soldier_obj.max_vitality = 400;
    eng.monsters.push(EngineMonster {
        index: 1,
        identifier: 202,
        first_draw: 0,
        definition: 1,
        object: soldier_obj,
        mode: 6,
        anim_state: 0,
        speed: 25,
        position: (10 * WORLD_UNITS_PER_CELL, 10 * WORLD_UNITS_PER_CELL),
        flags: 0x9002,
        flags_8: 0,
        neighbours: 0,
        impassable: 0,
        ambient: None,
        unmodelled: None,
        mirrored: false,
        team: 1,
        owner: 1,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: 2,
        flying_height: 0,
    });

    assert!(
        !mandrake_server::bot::myth2::is_enemy_perceivable(&eng, 0, 0),
        "immovable zero-attack script marker must not be perceivable as an enemy"
    );
    assert!(
        mandrake_server::bot::myth2::is_enemy_perceivable(&eng, 1, 0),
        "normal combat soldier must remain perceivable as an enemy"
    );
}
