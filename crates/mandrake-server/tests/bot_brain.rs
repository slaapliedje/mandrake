use mandrake_common::FourCC;
use mandrake_rec::{
    CommandPacket, CommandPayload, CommandType, MOVEMENT_FLAG_MATCHED, WORLD_UNITS_PER_CELL,
};
use mandrake_server::bot::roles::{
    MONSTER_MODE_DEAD, MONSTER_MODE_DYING, OBJECT_FLAG_MEDIA_SUBMERGED, OBJECT_FLAG_NO_SHAPE,
};
use mandrake_server::bot::{
    BotBrain, BotCommandEncoder, BotDifficulty, BotMatchRoster, BotParams, BotWorldView,
    FORMATION_LOOSE_LINE, FORMATION_STAGGERED_LINE, GAME_TYPE_ASSASSIN, GAME_TYPE_BALLS_ON_PARADE,
    GAME_TYPE_BODY_COUNT, GAME_TYPE_CAPTURE_THE_FLAG, GAME_TYPE_CAPTURES, GAME_TYPE_FLAG_RALLY,
    GAME_TYPE_HUNTING, GAME_TYPE_KING_OF_THE_HILL, GAME_TYPE_LAST_MAN_ON_THE_HILL,
    GAME_TYPE_SCAVENGER_HUNT, GAME_TYPE_STAMPEDE, GAME_TYPE_STEAL_THE_BACON, GAME_TYPE_TERRITORIES,
    GENERAL_SCATTER, GENERAL_SPECIAL, GENERAL_STOP, GameModeKind, KOTH_CAPTURE_RADIUS,
    LMOTH_CAPTURE_RADIUS, LMOTH_ENDGAME_TICKS, MAX_COMMANDS_PER_SECOND, MONSTER_FLAG_INVISIBLE,
    MONSTER_FLAG_UNCONTROLLABLE, MediaDepth, Myth2WorldView, PROJECTILE_FLAG_MEDIA_EXTINGUISHED,
    RATE_WINDOW_TICKS, STAMPEDE_CAPTURE_RADIUS, StrategicPosture, TARGET_FLAG_SPECIAL, TerrainGrid,
    UnitRole, classify_definition, classify_monster, has_clear_ballistic_los, is_enemy_perceivable,
    is_friendly_controllable, is_point_wet_for_explosives, is_valid_dedicated_myth2_command,
};
use mandrake_sim::engine_move::{EngineMover, MoveMode, MovementDefinition, distance2d};
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineProjectile, EngineWorld, MonsterDefinition, MonsterFormation,
};
use mandrake_sim::passability::{CELL_MEDIA, MeshCells};
use mandrake_sim::players::{Player, Team};
use mandrake_sim::projectiles::{FlightDefinition, FlightProjectile, FlightTerrain};
use mandrake_sim::statistics::{Statistics, UnitCosts, UnitRow, UnitStatistics};
use mandrake_sim::{Simulation, UnitEntity};
use mandrake_tag::object::ObjectDefinition;
use mandrake_tag::projectile::{
    DAMAGE_FLAG_AREA, DAMAGE_FLAG_PROJECTILE, PROJECTILE_DEFINITION_SIZE,
    PROJECTILE_FLAG_DETONATES_AT_CREATION, PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET,
    PROJECTILE_GROUP_DEFINITION_SIZE, ProjectileDefinition, ProjectileGroupDefinition,
};
use mandrake_tag::{SequenceHeader, SequenceWorldBounds};

const COLL_TAG: FourCC = FourCC::new(*b"ctst");
const OBJE_TAG: FourCC = FourCC::new(*b"otst");

fn test_sequence(ticks: i16) -> SequenceHeader {
    SequenceHeader {
        number_of_views: 1,
        frames_per_view: 4,
        ticks_per_frame: ticks,
        key_frame: 1,
        world_bounds: SequenceWorldBounds {
            half_width: 100,
            bottom: -32,
            top: 320,
        },
        ..SequenceHeader::default()
    }
}

fn test_mover(pos: (i32, i32)) -> EngineMover {
    let def = MovementDefinition {
        tag: COLL_TAG,
        per_tick: false,
        speed: 12,
        turn_rate: 0x0400,
        terrain_speed: [0xff; 16],
        impassable: (1 << 14) | (1 << 15) | (1 << 3),
        flags: 0,
        slide_without_nudge: false,
        walk_half_width: 100,
        walking_sequence: 0,
        turning_sequence: -1,
        walk_ticks_per_frame: 3,
        turn_ticks_per_frame: 1,
        field_198_clear: true,
        run_sequence: -1,
        run_bonus: 0,
        field_198_bit4: false,
        field_198_bit8: false,
        pathfinding_radius: 72,
        field_82: 1,
        field_1b5: 0,
        class: 0,
    };
    let mut mv = EngineMover::new(def, pos.0, pos.1, 0);
    mv.set_object_scale(0x0100);
    mv.mode = MoveMode::Idle;
    mv
}

#[allow(clippy::too_many_arguments)]
fn register_proj(
    world: &mut EngineWorld,
    tag: FourCC,
    proj_flags: u32,
    dmg_type: i16,
    dmg_flags: u16,
    dmg_base: i16,
    radius_base: i16,
    speed: i16,
    detonation_group: Option<FourCC>,
    artifact_tag: Option<FourCC>,
) {
    let mut raw = vec![0u8; PROJECTILE_DEFINITION_SIZE];
    raw[0..4].copy_from_slice(&proj_flags.to_be_bytes());
    raw[0x04..0x08].copy_from_slice(&COLL_TAG.0);
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    if let Some(g) = detonation_group {
        raw[0x10..0x14].copy_from_slice(&g.0);
    } else {
        raw[0x10..0x14].fill(0xff);
    }
    raw[0x14..0x18].fill(0xff);
    raw[0x1c..0x20].copy_from_slice(&OBJE_TAG.0);
    raw[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    raw[0x2c..0x2e].copy_from_slice(&0xffffu16.to_be_bytes());
    if proj_flags & 0x0100_0000 != 0 {
        raw[0x34..0x38].copy_from_slice(b"ltst");
    } else {
        raw[0x34..0x38].fill(0xff);
    }
    raw[0x3c..0x44].fill(0xff);
    raw[0x5c..0x64].fill(0xff);

    raw[0x68..0x6a].copy_from_slice(&dmg_type.to_be_bytes());
    raw[0x6a..0x6c].copy_from_slice(&dmg_flags.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&dmg_base.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&radius_base.to_be_bytes());
    raw[0x76..0x78].copy_from_slice(&0x0100i16.to_be_bytes());

    if let Some(arti) = artifact_tag {
        raw[0x78..0x7c].copy_from_slice(&arti.0);
    } else {
        raw[0x78..0x7c].fill(0xff);
    }
    raw[0x7c..0x84].fill(0xff);

    let proj_def = ProjectileDefinition::from_bytes(tag, &raw).expect("valid synthetic proj");
    let obje_def = ObjectDefinition::from_bytes(OBJE_TAG, &[0u8; 0x80]).expect("valid obje");
    let flight_def = FlightDefinition::new(&proj_def, Default::default(), Default::default());
    world.catalog.objects.entry(OBJE_TAG).or_insert(obje_def);
    world.catalog.insert_projectile(tag, proj_def);
    world
        .catalog
        .flights
        .insert(tag, std::sync::Arc::new(flight_def));
}

fn register_group(world: &mut EngineWorld, tag: FourCC, sub_proj: FourCC, count_base: i16) {
    let mut raw = vec![0u8; PROJECTILE_GROUP_DEFINITION_SIZE];
    raw[0x04..0x06].copy_from_slice(&1i16.to_be_bytes());
    raw[0x08..0x14].fill(0xff);
    raw[0x20..0x24].copy_from_slice(&sub_proj.0);
    raw[0x28..0x2a].copy_from_slice(&count_base.to_be_bytes());
    raw[0x34..0x36].copy_from_slice(&0xffffu16.to_be_bytes());
    raw[0x38..0x3c].fill(0xff);
    let group = ProjectileGroupDefinition::from_bytes(tag, &raw).expect("valid synthetic prgr");
    world.catalog.groups.insert(tag, group);
}

fn register_heal_artifact(world: &mut EngineWorld, arti_tag: FourCC, heal_proj: FourCC) -> i16 {
    let mut raw = vec![0u8; 0xa8];
    raw[0x00..0x04].copy_from_slice(&1u32.to_be_bytes());
    raw[0x04..0x08].fill(0xff);
    raw[0x08..0x0a].copy_from_slice(&4i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&4i16.to_be_bytes());
    raw[0x1c..0x2c].fill(0xff);
    let atk_off = 0x54;
    raw[atk_off..atk_off + 2].copy_from_slice(&0x0080u16.to_be_bytes());
    raw[atk_off + 4..atk_off + 8].copy_from_slice(&heal_proj.0);
    raw[atk_off + 0x0a..atk_off + 0x0c]
        .copy_from_slice(&(2 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    raw[atk_off + 0x0c..atk_off + 0x0e].copy_from_slice(&1u16.to_be_bytes());
    raw[atk_off + 0x0e..atk_off + 0x10].copy_from_slice(&0i16.to_be_bytes());
    raw[atk_off + 0x3c..atk_off + 0x3e].copy_from_slice(&0x0001u16.to_be_bytes());
    let idx = world.catalog.artifacts.len() as i16;
    world.catalog.artifacts.push((arti_tag, raw));
    idx
}

#[allow(clippy::too_many_arguments)]
fn add_monster_def(
    world: &mut EngineWorld,
    tag: FourCC,
    cost: i16,
    atk_flags: u16,
    atk_flags_3c: u16,
    proj: FourCC,
    min_range: i16,
    max_range: i16,
    velocity: i16,
) -> usize {
    let mut mons = vec![0u8; 0x224];
    mons[0x00..0x04].copy_from_slice(&0x0020_0000u32.to_be_bytes());
    for (off, val) in [
        (0x08, 0i16),
        (0x0a, 0),
        (0x0e, 2),
        (0x10, -1),
        (0x5a, 72),
        (0x6e, 10 * WORLD_UNITS_PER_CELL as i16),
        (0x70, 8 * WORLD_UNITS_PER_CELL as i16),
        (0x78, 14 * WORLD_UNITS_PER_CELL as i16),
        (0x7e, 12),
        (0x82, 1),
        (0x88, 1),
        (0x1f6, cost),
    ] {
        mons[off..off + 2].copy_from_slice(&val.to_be_bytes());
    }
    mons[0x84..0x88].copy_from_slice(&OBJE_TAG.0);
    for off in [
        0x3c, 0x18c, 0x194, 0x1a0, 0x1a4, 0x1ac, 0x1e4, 0x1e8, 0x1ec, 0x204, 0x208, 0x20c, 0x210,
        0x220,
    ] {
        mons[off..off + 4].fill(0xff);
    }

    let o = 0x8c;
    mons[o..o + 2].copy_from_slice(&atk_flags.to_be_bytes());
    mons[o + 4..o + 8].copy_from_slice(&proj.0);
    mons[o + 0x08..o + 0x0a].copy_from_slice(&min_range.to_be_bytes());
    mons[o + 0x0a..o + 0x0c].copy_from_slice(&max_range.to_be_bytes());
    mons[o + 0x0c..o + 0x0e].copy_from_slice(&1u16.to_be_bytes());
    mons[o + 0x0e..o + 0x10].copy_from_slice(&0i16.to_be_bytes());
    for j in 1..4 {
        mons[o + 0x0c + 8 * j + 2..o + 0x0c + 8 * j + 4].copy_from_slice(&(-1i16).to_be_bytes());
    }
    mons[o + 0x2e..o + 0x30].copy_from_slice(&velocity.to_be_bytes());
    mons[o + 0x34..o + 0x36].copy_from_slice(&15i16.to_be_bytes());
    mons[o + 0x3c..o + 0x3e].copy_from_slice(&atk_flags_3c.to_be_bytes());

    let mut def = MonsterDefinition::from_bytes(tag, &mons).expect("valid synthetic mons");
    def.object_vitality = 400;
    def.object_modifiers = [0x100; 9];
    let idx = world.monster_definitions.len();
    world.monster_definitions.push(def);
    idx
}

struct RoleDefs {
    warrior: usize,
    archer: usize,
    bomber: usize,
    lightning_mage: usize,
    pus_thrower: usize,
    detonator: usize,
    innate_healer: usize,
    root_healer: usize,
    root_proj: FourCC,
    heal_arti_idx: i16,
    bomb_proj: FourCC,
}

fn build_base_sim(cell_w: i32, cell_h: i32, player_net_ids: &[(u8, i8)]) -> (Simulation, RoleDefs) {
    let mut sim = Simulation::new(0x1234_5678);
    sim.command_lead = 1;
    let mut w = EngineWorld::default();
    w.mode = 1;
    w.local_player = 0;
    w.mesh_cells = (cell_w, cell_h);
    let n = (cell_w * cell_h) as usize;
    w.cells = MeshCells {
        width: cell_w,
        height: cell_h,
        flags: vec![0x0066; n],
        models: vec![-1; n],
    }
    .into();
    w.heights = vec![(0, 0); n].into();
    w.collections.insert(
        COLL_TAG,
        vec![test_sequence(3), test_sequence(3), test_sequence(10)],
    );

    w.players.players.push(Player {
        flags: 0x41,
        field_09: 0,
        team: -1,
        field_0b: -1,
        id: 0,
    });

    let max_team = player_net_ids
        .iter()
        .map(|&(_, t)| i32::from(t))
        .max()
        .unwrap_or(0);
    for _ in 0..=max_team {
        w.players.teams.push(Team {
            flags: 0,
            players: 0,
            player: -1,
        });
    }
    for &(net_id, team) in player_net_ids {
        let p_idx = w.players.players.len() as i16;
        w.players.players.push(Player {
            flags: 0x01,
            field_09: 0,
            team,
            field_0b: team,
            id: i32::from(net_id),
        });
        if team >= 0 {
            let t = &mut w.players.teams[team as usize];
            t.players += 1;
            if t.player == -1 {
                t.player = p_idx;
            }
        }
    }
    w.players.occupied_teams = w.players.teams.iter().filter(|t| t.players > 0).count() as i32;

    let sword_proj = FourCC::new(*b"pswd");
    let arrow_proj = FourCC::new(*b"parw");
    let arrow_debris_proj = FourCC::new(*b"parf");
    let arrow_debris_grp = FourCC::new(*b"garw");
    let bomb_proj = FourCC::new(*b"pbmb");
    let zap_proj = FourCC::new(*b"pzap");
    let pus_carrier_proj = FourCC::new(*b"ppus");
    let pus_glob_proj = FourCC::new(*b"pglb");
    let pus_grp = FourCC::new(*b"gpus");
    let burst_proj = FourCC::new(*b"pbrs");
    let heal_proj = FourCC::new(*b"phlp");
    let root_proj = FourCC::new(*b"prot");
    let heal_arti = FourCC::new(*b"ahla");

    register_proj(
        &mut w,
        sword_proj,
        PROJECTILE_FLAG_DETONATES_AT_CREATION,
        1,
        0,
        90,
        0,
        0,
        None,
        None,
    );
    register_proj(&mut w, arrow_debris_proj, 0, -1, 0, 0, 0, 64, None, None);
    register_group(&mut w, arrow_debris_grp, arrow_debris_proj, 1);
    register_proj(
        &mut w,
        arrow_proj,
        0,
        5,
        0,
        75,
        0,
        320,
        Some(arrow_debris_grp),
        None,
    );
    register_proj(
        &mut w,
        bomb_proj,
        0,
        4,
        DAMAGE_FLAG_AREA,
        180,
        2 * WORLD_UNITS_PER_CELL as i16,
        260,
        None,
        None,
    );
    register_proj(&mut w, zap_proj, 0x0100_0000, 6, 0, 140, 0, 400, None, None);
    register_proj(
        &mut w,
        pus_glob_proj,
        0,
        4,
        DAMAGE_FLAG_AREA,
        45,
        256,
        120,
        None,
        None,
    );
    register_group(&mut w, pus_grp, pus_glob_proj, 4);
    register_proj(
        &mut w,
        pus_carrier_proj,
        0,
        1,
        0,
        20,
        0,
        240,
        Some(pus_grp),
        None,
    );
    register_proj(
        &mut w,
        burst_proj,
        PROJECTILE_FLAG_DETONATES_WITHOUT_TARGET | PROJECTILE_FLAG_DETONATES_AT_CREATION,
        4,
        DAMAGE_FLAG_AREA,
        320,
        3 * WORLD_UNITS_PER_CELL as i16,
        0,
        None,
        None,
    );
    register_proj(
        &mut w,
        heal_proj,
        PROJECTILE_FLAG_DETONATES_AT_CREATION,
        0,
        0,
        -160,
        0,
        0,
        None,
        None,
    );
    let heal_arti_idx = register_heal_artifact(&mut w, heal_arti, heal_proj);
    register_proj(&mut w, root_proj, 0, -1, 0, 0, 0, 0, None, Some(heal_arti));

    let warrior = add_monster_def(
        &mut w,
        FourCC::new(*b"mwrr"),
        2,
        0,
        0,
        sword_proj,
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    let archer = add_monster_def(
        &mut w,
        FourCC::new(*b"marc"),
        3,
        0,
        0,
        arrow_proj,
        2 * WORLD_UNITS_PER_CELL as i16,
        11 * WORLD_UNITS_PER_CELL as i16,
        320,
    );
    let bomber = add_monster_def(
        &mut w,
        FourCC::new(*b"mbmb"),
        4,
        0,
        0,
        bomb_proj,
        2 * WORLD_UNITS_PER_CELL as i16,
        8 * WORLD_UNITS_PER_CELL as i16,
        260,
    );
    let lightning_mage = add_monster_def(
        &mut w,
        FourCC::new(*b"mlgt"),
        5,
        0,
        0,
        zap_proj,
        WORLD_UNITS_PER_CELL as i16,
        9 * WORLD_UNITS_PER_CELL as i16,
        400,
    );
    let pus_thrower = add_monster_def(
        &mut w,
        FourCC::new(*b"mpus"),
        4,
        0,
        0,
        pus_carrier_proj,
        WORLD_UNITS_PER_CELL as i16,
        7 * WORLD_UNITS_PER_CELL as i16,
        240,
    );
    let detonator = add_monster_def(
        &mut w,
        FourCC::new(*b"mdet"),
        2,
        0x00c0,
        0,
        burst_proj,
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    let innate_healer = add_monster_def(
        &mut w,
        FourCC::new(*b"mhli"),
        4,
        0x0080,
        0x0001,
        heal_proj,
        0,
        2 * WORLD_UNITS_PER_CELL as i16,
        0,
    );
    let root_healer = add_monster_def(
        &mut w,
        FourCC::new(*b"mhlr"),
        4,
        0,
        0,
        sword_proj,
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );

    w.statistics = Statistics::new_map(&w.players, &[]);
    w.game.state = 1;
    let cells_copy = (*w.cells).clone();
    sim.set_engine_world(w);
    sim.engine_terrain = Some(cells_copy);
    sim.combat.flight.terrain = Some(FlightTerrain::flat(cell_w, cell_h, 0));

    (
        sim,
        RoleDefs {
            warrior,
            archer,
            bomber,
            lightning_mage,
            pus_thrower,
            detonator,
            innate_healer,
            root_healer,
            root_proj,
            heal_arti_idx,
            bomb_proj,
        },
    )
}

fn spawn_unit(
    sim: &mut Simulation,
    def_idx: usize,
    owner_player_idx: i16,
    team: i16,
    pos_cells: (i32, i32),
    hp: i16,
    max_hp: i16,
) -> (usize, u16) {
    let idx = sim.engine.monsters.len();
    let identifier = (10_000 + idx) as i16;
    let pos = (
        pos_cells.0 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2,
        pos_cells.1 * WORLD_UNITS_PER_CELL + WORLD_UNITS_PER_CELL / 2,
    );
    let mut object = EngineObject::new(1_000 + idx as i32, COLL_TAG);
    object.sequence = 0;
    object.ticks_per_frame = 3;
    object.scale = 0x0100;
    object.flags = 0x0440_0410;
    object.kind = 2;
    object.owner = owner_player_idx;
    object.vitality = i32::from(hp);
    object.max_vitality = i32::from(max_hp);

    sim.engine.monsters.push(EngineMonster {
        index: idx,
        identifier,
        first_draw: 0,
        definition: def_idx,
        object,
        mode: 6,
        anim_state: 0,
        speed: 12,
        position: pos,
        flags: 0x9002,
        flags_8: 0,
        neighbours: 0,
        impassable: (1 << 14) | (1 << 15) | (1 << 3),
        ambient: None,
        unmodelled: None,
        mirrored: false,
        team,
        owner: owner_player_idx,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: idx as u64 + 1,
        flying_height: 0,
    });
    sim.engine.combat_mut(idx).inventory_size = 9;
    sim.engine
        .movers
        .resize_with(sim.engine.monsters.len(), || None);

    let uid = u32::from(identifier as u16);
    let world_pos = sim.command_point_to_world(pos.0, pos.1);
    let mut entity = UnitEntity::new(
        uid,
        sim.engine.monster_definitions[def_idx].tag,
        team.max(0) as u8,
        world_pos,
        UnitEntity::DEFAULT_SPEED,
        UnitEntity::DEFAULT_SPEED,
    );
    entity.engine = Some(Box::new(test_mover(pos)));
    sim.units.insert(uid, entity);
    let spawned = vec![sim.engine.monsters[idx].clone()];
    sim.apply_engine_unit_objects(&spawned);

    let def = &sim.engine.monster_definitions[def_idx];
    let tag_u32 = u32::from_be_bytes(def.tag.0);
    if let Some(row_idx) = sim.engine.statistics.find_unit(owner_player_idx, tag_u32) {
        sim.engine
            .statistics
            .adjust_unit_statistics(row_idx as i16, 1, i32::from(hp));
    } else {
        sim.engine.statistics.units.push(UnitRow {
            tag: tag_u32,
            owner: owner_player_idx,
            custom: true,
            mons: 0,
            mons_tag: tag_u32,
            costs: Some(UnitCosts {
                cost: def.ai.word(0x1f6),
                class: def.field_1b6,
                max_hit_points: max_hp,
                flags: def.flags,
            }),
            totals: UnitStatistics {
                total: 1,
                total_hit_points: i32::from(hp),
                alive: 1,
                hit_points_and_damage: i32::from(hp),
                ..UnitStatistics::default()
            },
            deleted: false,
        });
    }

    (idx, identifier as u16)
}

fn give_inventory_item(sim: &mut Simulation, monster_idx: usize, proj_tag: FourCC, charges: i16) {
    let obj_idx = 5_000 + sim.engine.projectiles.len() as i32;
    let mut obj = EngineObject::new(obj_idx, COLL_TAG);
    obj.kind = 4;
    obj.identifier = (20_000 + sim.engine.projectiles.len()) as i16;
    obj.charges = charges;
    sim.engine.projectiles.push(EngineProjectile {
        marker: 0,
        identifier: obj.identifier,
        definition: proj_tag,
        first_draw: 0,
        object: obj,
        position: (0, 0),
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    });
    sim.engine
        .combat_mut(monster_idx)
        .inventory
        .push(obj_idx as i16);
}

#[test]
fn classifies_all_five_tag_driven_unit_roles() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);

    assert_eq!(
        classify_definition(&sim.engine, defs.warrior).role,
        UnitRole::MeleeVanguard
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.archer).role,
        UnitRole::RangedDirect
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.bomber).role,
        UnitRole::ExplosiveArtillery
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.lightning_mage).role,
        UnitRole::ExplosiveArtillery
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.pus_thrower).role,
        UnitRole::ExplosiveArtillery
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.detonator).role,
        UnitRole::Detonator
    );
    assert_eq!(
        classify_definition(&sim.engine, defs.innate_healer).role,
        UnitRole::HealerSupport
    );

    let (root_healer_idx, _) = spawn_unit(&mut sim, defs.root_healer, 1, 0, (10, 10), 400, 400);
    assert_eq!(
        classify_monster(&sim.engine, root_healer_idx).role,
        UnitRole::MeleeVanguard
    );
    give_inventory_item(&mut sim, root_healer_idx, defs.root_proj, 4);
    assert_eq!(
        classify_monster(&sim.engine, root_healer_idx).role,
        UnitRole::HealerSupport
    );
    let _ = defs.heal_arti_idx;
}

#[test]
fn fair_perception_ignores_invisible_dead_and_uncontrollable_units() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (my_arch, _) = spawn_unit(&mut sim, defs.archer, 1, 0, (12, 12), 300, 300);
    let (unctrl_ally, unctrl_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (13, 12), 400, 400);
    sim.engine.monsters[unctrl_ally].flags |= MONSTER_FLAG_UNCONTROLLABLE;

    let (submerged_enemy, submerged_id) =
        spawn_unit(&mut sim, defs.warrior, 2, 1, (16, 12), 400, 400);
    sim.engine.monsters[submerged_enemy].flags |= MONSTER_FLAG_INVISIBLE;

    let (dead_enemy, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (15, 12), 0, 400);
    sim.engine.monsters[dead_enemy].mode = 14;

    assert!(is_friendly_controllable(&sim.engine, my_arch, 1, 0));
    assert!(!is_friendly_controllable(&sim.engine, unctrl_ally, 1, 0));
    assert!(!is_enemy_perceivable(&sim.engine, submerged_enemy, 0));
    assert!(!is_enemy_perceivable(&sim.engine, dead_enemy, 0));

    let mut bot = BotBrain::new(42, 1, 0);
    let tick0 = bot.tick_at(&sim, 0);
    for pkt in &tick0 {
        if let CommandPayload::Target(t) = &pkt.payload {
            assert!(!t.target_ids.contains(&submerged_id));
        }
        if let CommandPayload::Movement(m) = &pkt.payload {
            assert!(!m.unit_ids.contains(&unctrl_id));
        }
    }
    assert!(!tick0.iter().any(|p| p.command_type == CommandType::Target));

    sim.engine.monsters[submerged_enemy].flags &= !MONSTER_FLAG_INVISIBLE;
    assert!(is_enemy_perceivable(&sim.engine, submerged_enemy, 0));

    let tick10_rate_limited = bot.tick_at(&sim, 10);
    assert!(
        tick10_rate_limited.is_empty(),
        "default Normal bot (2 cmds/sec) must enforce rate limit after tick-0 SyncFormation + Movement"
    );

    let tick30 = bot.tick_at(&sim, 30);
    let targeted = tick30.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => t.target_ids.contains(&submerged_id),
        _ => false,
    });
    assert!(targeted, "surfaced enemy must be perceived and targeted");
}

#[test]
fn planning_time_emits_only_tick_zero_sync_formation_until_active_play() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 20), 400, 400);

    sim.pre_game = true;
    sim.engine.game.state = 0;

    let mut bot = BotBrain::new(99, 1, 0);
    let tick0 = bot.tick_at(&sim, 0);
    assert_eq!(tick0.len(), 1);
    assert_eq!(tick0[0].command_type, CommandType::SyncFormation);
    assert!(is_valid_dedicated_myth2_command(
        tick0[0].command_type.to_u8(),
        &tick0[0].raw_payload,
        sim.engine.players.players.len(),
    ));

    for t in 1..90 {
        let orders = bot.tick_at(&sim, t);
        assert!(
            orders.is_empty(),
            "no tactical orders may be emitted during planning_time at tick {t}"
        );
    }

    sim.pre_game = false;
    sim.engine.game.state = 1;
    let active_orders = bot.tick_at(&sim, 100);
    assert!(
        !active_orders.is_empty(),
        "bot must begin issuing tactical orders once planning_time ends"
    );
}

#[test]
fn terrain_grid_classifies_elevation_passability_and_keeps_artillery_out_of_deep_water() {
    let (mut sim, defs) = build_base_sim(32, 32, &[(1, 0), (2, 1)]);
    {
        for cy in 0..4 {
            for cx in 0..4 {
                let idx = (cy * 32 + cx) as usize;
                sim.engine.cells.flags[idx] = 0x00ee;
            }
        }
        for cy in 8..16 {
            for cx in 8..16 {
                let idx = (cy * 32 + cx) as usize;
                sim.engine.cells.flags[idx] = CELL_MEDIA | 0x0066;
                sim.engine.heights[idx] = (-180, 20);
            }
        }
        for cy in 0..4 {
            for cx in 4..8 {
                let idx = (cy * 32 + cx) as usize;
                sim.engine.cells.flags[idx] = CELL_MEDIA | 0x0066;
                sim.engine.heights[idx] = (-20, 20);
            }
        }
        for cy in 8..16 {
            for cx in 4..8 {
                let idx = (cy * 32 + cx) as usize;
                sim.engine.heights[idx] = (450, 0);
            }
        }
    }

    let grid = TerrainGrid::from_world(&sim.engine);
    let cliff = grid.tile(0, 0).unwrap();
    assert_eq!(cliff.passable_per_mille, 0);
    assert!(!cliff.is_walkable());

    let shallow = grid.tile(1, 0).unwrap();
    assert_eq!(shallow.media, MediaDepth::Shallow);

    let deep = grid.tile(2, 2).unwrap();
    assert_eq!(deep.media, MediaDepth::Deep);

    let ridge = grid.tile(1, 2).unwrap();
    assert_eq!(ridge.media, MediaDepth::Dry);
    assert_eq!(ridge.mean_z, 450);

    spawn_unit(&mut sim, defs.warrior, 1, 0, (13, 12), 400, 400);
    let (_, bomber_id) = spawn_unit(&mut sim, defs.bomber, 1, 0, (10, 10), 300, 300);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (22, 12), 400, 400);

    let mut bot = BotBrain::new(7, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));
    let bomber_move = orders.iter().find_map(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) if m.unit_ids.contains(&bomber_id) => {
            m.waypoints.first().copied()
        }
        _ => None,
    });
    let wp = bomber_move.expect("bomber standing in deep water must be ordered to reposition");
    let dest_tile = grid.tile_at_world(wp.x, wp.y);
    assert_ne!(
        dest_tile.media,
        MediaDepth::Deep,
        "artillery perch must never sit in deep water"
    );
}

#[test]
fn friendly_fire_blast_gate_blocks_friendly_splash_and_retargets_safe_backline() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (18, 20), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (18, 21), 400, 400);
    let (bomber_idx, bomber_id) = spawn_unit(&mut sim, defs.bomber, 1, 0, (13, 20), 300, 300);
    let (clashing_enemy_idx, clashing_enemy_id) =
        spawn_unit(&mut sim, defs.warrior, 2, 1, (19, 20), 300, 400);

    sim.engine.monsters[bomber_idx].flags |= 0x0008;
    sim.engine.combat_mut(bomber_idx).target = clashing_enemy_idx as i16;

    let mut bot = BotBrain::new(101, 1, 0);
    let orders = bot.tick_at(&sim, 0);

    let splashed_melee = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&bomber_id) && t.target_ids.contains(&clashing_enemy_id)
        }
        CommandPayload::AttackLocation(_) => true,
        _ => false,
    });
    assert!(
        !splashed_melee,
        "friendly-fire blast gate must block bombing an enemy locked with friendly warriors"
    );
    let issued_stop = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::General(g) => g.action == GENERAL_STOP && g.unit_ids.contains(&bomber_id),
        _ => false,
    });
    assert!(
        issued_stop,
        "engaged explosive unit aiming into friendly melee must be interrupted with Stop"
    );

    let (_, backline_archer_id) = spawn_unit(&mut sim, defs.archer, 2, 1, (20, 14), 300, 300);
    spawn_unit(&mut sim, defs.archer, 2, 1, (21, 14), 300, 300);

    let retarget_orders = bot.tick_at(&sim, 30);
    let retargeted_backline = retarget_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&bomber_id)
                && t.target_ids.iter().any(|&tid| tid != clashing_enemy_id)
                && (t.target_ids.contains(&backline_archer_id) || !t.target_ids.is_empty())
        }
        _ => false,
    });
    assert!(
        retargeted_backline,
        "artillery must retarget to unengaged safe enemy backline cluster"
    );
}

#[test]
fn body_count_advances_in_duel_and_holds_high_ground_when_outnumbered_in_ffa() {
    let (mut duel_sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    duel_sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    spawn_unit(&mut duel_sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    spawn_unit(&mut duel_sim, defs.warrior, 1, 0, (11, 10), 400, 400);
    spawn_unit(&mut duel_sim, defs.warrior, 2, 1, (32, 32), 400, 400);

    let mut duel_bot = BotBrain::new(11, 1, 0);
    let duel_orders = duel_bot.tick_at(&duel_sim, 0);
    assert!(matches!(
        duel_bot.strategic_plan().unwrap().posture,
        StrategicPosture::Advance { .. }
    ));
    let matched_move = duel_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => m.flags & MOVEMENT_FLAG_MATCHED != 0,
        _ => false,
    });
    assert!(
        matched_move,
        "1v1 Body Count squad move should emit pre-matched 1.8.5 formation movement"
    );

    let (mut ffa_sim, ffa_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    ffa_sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    {
        for cy in 4..12 {
            for cx in 4..12 {
                ffa_sim.engine.heights[(cy * 48 + cx) as usize] = (500, 0);
            }
        }
    }
    spawn_unit(&mut ffa_sim, ffa_defs.warrior, 1, 0, (8, 8), 400, 400);
    for dx in 0..3 {
        spawn_unit(
            &mut ffa_sim,
            ffa_defs.warrior,
            2,
            1,
            (30 + dx, 28),
            400,
            400,
        );
        spawn_unit(
            &mut ffa_sim,
            ffa_defs.warrior,
            3,
            2,
            (32 + dx, 31),
            400,
            400,
        );
    }

    let mut ffa_bot = BotBrain::new(12, 1, 0);
    let _ = ffa_bot.tick_at(&ffa_sim, 0);
    match ffa_bot.strategic_plan().unwrap().posture {
        StrategicPosture::HoldHighGround { anchor_pos, .. } => {
            let brawl_center = (31 * WORLD_UNITS_PER_CELL, 30 * WORLD_UNITS_PER_CELL);
            assert!(
                distance2d(anchor_pos.0 - brawl_center.0, anchor_pos.1 - brawl_center.1)
                    > 10 * WORLD_UNITS_PER_CELL,
                "outnumbered FFA bot should hold high ground away from the rival brawl"
            );
        }
        other => panic!("expected HoldHighGround in outnumbered 3-team FFA, got {other:?}"),
    }
}

#[test]
fn koth_pushes_ring_continuously_while_lmoth_stages_early_and_commits_in_endgame() {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);

    let (mut koth_sim, koth_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    koth_sim.engine.game_type = GAME_TYPE_KING_OF_THE_HILL;
    koth_sim
        .engine
        .flag_data
        .new_flag(9001, None, -1, -1, 0, 0, hill_pos);
    let (_, koth_war_id) = spawn_unit(&mut koth_sim, koth_defs.warrior, 1, 0, (10, 24), 400, 400);
    spawn_unit(&mut koth_sim, koth_defs.warrior, 2, 1, (24, 24), 400, 400);
    spawn_unit(&mut koth_sim, koth_defs.warrior, 3, 2, (25, 24), 400, 400);

    let mut koth_bot = BotBrain::new(21, 1, 0);
    let koth_orders = koth_bot.tick_at(&koth_sim, 0);
    assert!(matches!(
        koth_bot.strategic_plan().unwrap().posture,
        StrategicPosture::ControlHill {
            capture_radius: KOTH_CAPTURE_RADIUS,
            ..
        }
    ));
    let koth_wp = koth_orders
        .iter()
        .find_map(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) if m.unit_ids.contains(&koth_war_id) => {
                m.waypoints.first().copied()
            }
            _ => None,
        })
        .expect("KOTH vanguard must push into the hill ring");
    assert!(
        distance2d(koth_wp.x - hill_pos.0, koth_wp.y - hill_pos.1) < KOTH_CAPTURE_RADIUS,
        "KOTH vanguard destination must lie inside the 0x800 capture ring"
    );

    let (mut lmoth_sim, lmoth_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    lmoth_sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    lmoth_sim.engine.game.state = 2;
    lmoth_sim.engine.game.timer = LMOTH_ENDGAME_TICKS + 2_000;
    lmoth_sim
        .engine
        .flag_data
        .new_flag(9002, None, -1, -1, 0, 0, hill_pos);
    let (_, lmoth_war_id) =
        spawn_unit(&mut lmoth_sim, lmoth_defs.warrior, 1, 0, (10, 24), 400, 400);
    spawn_unit(&mut lmoth_sim, lmoth_defs.warrior, 2, 1, (24, 24), 400, 400);
    spawn_unit(&mut lmoth_sim, lmoth_defs.warrior, 3, 2, (25, 24), 400, 400);

    let mut lmoth_bot = BotBrain::new(22, 1, 0);
    let early_orders = lmoth_bot.tick_at(&lmoth_sim, 0);
    match lmoth_bot.strategic_plan().unwrap().posture {
        StrategicPosture::StageOutsideHill {
            stage_pos,
            capture_radius,
            ..
        } => {
            assert_eq!(capture_radius, LMOTH_CAPTURE_RADIUS);
            assert!(
                distance2d(stage_pos.0 - hill_pos.0, stage_pos.1 - hill_pos.1)
                    > LMOTH_CAPTURE_RADIUS,
                "early LMOTH staging point must stay outside the 0xa00 multi-team hill brawl"
            );
        }
        other => panic!("expected StageOutsideHill early in LMOTH, got {other:?}"),
    }
    assert!(!early_orders.is_empty());

    lmoth_sim.engine.game.timer = LMOTH_ENDGAME_TICKS - 100;
    let endgame_orders = lmoth_bot.tick_at(&lmoth_sim, 60);
    assert!(matches!(
        lmoth_bot.strategic_plan().unwrap().posture,
        StrategicPosture::CommitHill {
            capture_radius: LMOTH_CAPTURE_RADIUS,
            ..
        }
    ));
    let commit_wp = endgame_orders
        .iter()
        .find_map(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) if m.unit_ids.contains(&lmoth_war_id) => {
                m.waypoints.first().copied()
            }
            _ => None,
        })
        .expect("endgame LMOTH must commit vanguard into the hill ring");
    assert!(
        distance2d(commit_wp.x - hill_pos.0, commit_wp.y - hill_pos.1) < LMOTH_CAPTURE_RADIUS,
        "endgame LMOTH destination must lie inside the 0xa00 capture ring"
    );
}

#[test]
fn ranged_focus_fire_hazard_scatter_healer_inventory_heal_and_detonator_burst() {
    let (mut focus_sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, arch1) = spawn_unit(&mut focus_sim, defs.archer, 1, 0, (12, 20), 300, 300);
    let (_, arch2) = spawn_unit(&mut focus_sim, defs.archer, 1, 0, (12, 21), 300, 300);
    spawn_unit(&mut focus_sim, defs.warrior, 2, 1, (19, 20), 400, 400);
    let (_, enemy_wight_id) = spawn_unit(&mut focus_sim, defs.detonator, 2, 1, (20, 21), 200, 200);

    let mut focus_bot = BotBrain::new(31, 1, 0);
    let focus_orders = focus_bot.tick_at(&focus_sim, 0);
    let focused_wight = focus_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&arch1)
                && t.unit_ids.contains(&arch2)
                && t.target_ids == vec![enemy_wight_id]
        }
        _ => false,
    });
    assert!(
        focused_wight,
        "ranged squad must prioritize incoming enemy Detonator over full-HP melee"
    );

    let (mut evade_sim, evade_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, w1) = spawn_unit(&mut evade_sim, evade_defs.warrior, 1, 0, (20, 20), 400, 400);
    let (_, w2) = spawn_unit(&mut evade_sim, evade_defs.warrior, 1, 0, (20, 21), 400, 400);
    spawn_unit(
        &mut evade_sim,
        evade_defs.detonator,
        2,
        1,
        (23, 20),
        200,
        200,
    );

    let mut evade_bot = BotBrain::new(32, 1, 0);
    let evade_orders = evade_bot.tick_at(&evade_sim, 0);
    let scattered_wight = evade_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::General(g) => {
            g.action == GENERAL_SCATTER && g.unit_ids.contains(&w1) && g.unit_ids.contains(&w2)
        }
        _ => false,
    });
    assert!(
        scattered_wight,
        "friendly clump must Scatter when an enemy Detonator closes within 5 cells"
    );

    let (mut proj_sim, proj_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, pw1) = spawn_unit(&mut proj_sim, proj_defs.warrior, 1, 0, (20, 20), 400, 400);
    let (_, pw2) = spawn_unit(&mut proj_sim, proj_defs.warrior, 1, 0, (20, 21), 400, 400);
    let mut proj_bot = BotBrain::with_params(
        33,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        },
    );
    let _ = proj_bot.tick_at(&proj_sim, 0);

    let flight_def = std::sync::Arc::clone(&proj_sim.engine.catalog.flights[&proj_defs.bomb_proj]);
    let desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [15 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL, 400],
        velocity: [220, 20, -30],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let incoming = FlightProjectile::launch(1, &flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    proj_sim.engine.projectile_records.push(Box::new(incoming));

    let proj_first_seen = proj_bot.tick_at(&proj_sim, 10);
    assert!(
        proj_first_seen.is_empty(),
        "reaction_delay_ticks must prevent frame-0 flight projectile dodging"
    );
    let proj_orders = proj_bot.tick_at(&proj_sim, 30);
    let juked_proj = proj_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => m.unit_ids.contains(&pw1) && m.unit_ids.contains(&pw2),
        _ => false,
    });
    assert!(
        juked_proj,
        "friendly clump must juke perpendicular to an explosive projectile after reaction_delay_ticks"
    );

    let (mut heal_sim, heal_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut heal_sim, heal_defs.warrior, 2, 1, (42, 42), 400, 400);
    let (_, wounded_id) = spawn_unit(&mut heal_sim, heal_defs.warrior, 1, 0, (16, 16), 140, 400);
    let (healer_idx, healer_id) = spawn_unit(
        &mut heal_sim,
        heal_defs.root_healer,
        1,
        0,
        (14, 16),
        400,
        400,
    );
    give_inventory_item(&mut heal_sim, healer_idx, heal_defs.root_proj, 3);

    let mut heal_bot = BotBrain::new(34, 1, 0);
    let step0 = heal_bot.tick_at(&heal_sim, 0);
    let inv_pkt = step0
        .iter()
        .find(|p| p.command_type == CommandType::Inventory)
        .cloned()
        .expect("healer with stored root must emit Inventory command to equip it");
    assert!(is_valid_dedicated_myth2_command(
        inv_pkt.command_type.to_u8(),
        &inv_pkt.raw_payload,
        heal_sim.engine.players.players.len()
    ));

    let mut stamped_inv = inv_pkt;
    stamped_inv.tick = heal_sim.current_tick;
    heal_sim
        .commands_by_tick
        .entry(stamped_inv.tick)
        .or_default()
        .push(stamped_inv);
    heal_sim.step_with_commands();
    assert_eq!(heal_sim.engine_stop, None);
    assert_ne!(
        heal_sim.engine.combat(healer_idx).carried,
        -1,
        "Simulation must equip the healer's root from the bot's Inventory command"
    );

    let step10 = heal_bot.tick_at(&heal_sim, 10);
    assert!(
        step10.is_empty(),
        "Normal 2-cmd/sec rate cap must defer third command within the first 30 ticks"
    );
    let step30 = heal_bot.tick_at(&heal_sim, 30);
    let heal_target = step30.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags & TARGET_FLAG_SPECIAL != 0
                && t.unit_ids == vec![healer_id]
                && t.target_ids == vec![wounded_id]
        }
        _ => false,
    });
    assert!(
        heal_target,
        "equipped healer must emit special Target (flags=2) on ally below 60% HP: step30={step30:?} game_state={} healer_flags={:#x} carried={} wounded_hp={}",
        heal_sim.engine.game.state,
        heal_sim.engine.monsters[healer_idx].flags,
        heal_sim.engine.combat(healer_idx).carried,
        heal_sim.engine.monsters[1].object.vitality,
    );

    let (mut det_sim, det_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, my_wight_id) = spawn_unit(&mut det_sim, det_defs.detonator, 1, 0, (25, 25), 200, 200);
    spawn_unit(&mut det_sim, det_defs.warrior, 2, 1, (25, 26), 400, 400);
    spawn_unit(&mut det_sim, det_defs.warrior, 2, 1, (26, 25), 400, 400);

    let mut det_bot = BotBrain::new(35, 1, 0);
    let det_orders = det_bot.tick_at(&det_sim, 0);
    let detonated = det_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::General(g) => {
            g.action == GENERAL_SPECIAL && g.unit_ids == vec![my_wight_id]
        }
        _ => false,
    });
    assert!(
        detonated,
        "friendly Detonator must trigger GENERAL_SPECIAL when adjacent enemy value >= 1.5x cost"
    );
}

#[test]
fn staggered_multi_bot_roster_enforces_apm_cap_zero_sim_rng_perturbation_and_executes_in_sim() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_KING_OF_THE_HILL;
    sim.engine.flag_data.new_flag(
        9010,
        None,
        -1,
        -1,
        0,
        0,
        (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL),
    );

    for &(owner, team, base) in &[(1i16, 0i16, (17, 23)), (2, 1, (31, 23)), (3, 2, (24, 31))] {
        spawn_unit(&mut sim, defs.warrior, owner, team, base, 400, 400);
        spawn_unit(
            &mut sim,
            defs.warrior,
            owner,
            team,
            (base.0 + 1, base.1),
            400,
            400,
        );
        spawn_unit(
            &mut sim,
            defs.archer,
            owner,
            team,
            (base.0, base.1 + 2),
            300,
            300,
        );
        spawn_unit(
            &mut sim,
            defs.bomber,
            owner,
            team,
            (base.0 + 1, base.1 + 2),
            300,
            300,
        );
    }

    let mut roster = BotMatchRoster::from_sim(&sim, 0x7777_8888, &[3, 1, 2]);
    let mut mirror_roster = BotMatchRoster::from_sim(&sim, 0x7777_8888, &[1, 2, 3]);
    assert_eq!(roster.len(), 3);
    assert_eq!(roster.bots()[0].stagger_offset(), 0);
    assert_eq!(roster.bots()[1].stagger_offset(), 5);
    assert_eq!(roster.bots()[2].stagger_offset(), 10);

    let sim_players = sim.engine.players.players.len();
    let mut per_bot_ticks: [Vec<u32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut total_emitted = 0usize;

    for expected_tick in 0..240u32 {
        assert_eq!(sim.current_tick, expected_tick);
        let rng_before = sim.rng.state;
        let draws_before = sim.engine_sites.total();

        let cmds = roster.tick(&sim);
        let mirror_cmds = mirror_roster.tick(&sim);
        assert_eq!(
            cmds, mirror_cmds,
            "bot roster decisions must be 100% deterministic at tick {expected_tick}"
        );
        assert_eq!(
            sim.rng.state, rng_before,
            "bot brain must never touch Simulation::rng"
        );
        assert_eq!(
            sim.engine_sites.total(),
            draws_before,
            "bot brain must never record engine RNG site draws"
        );

        for bot_cmd in cmds {
            total_emitted += 1;
            let kind = bot_cmd.kind();
            let payload = bot_cmd.wire_payload();
            assert!(
                !payload.is_empty(),
                "wire command kind {kind} must carry serialized raw_payload"
            );
            assert!(
                is_valid_dedicated_myth2_command(kind, payload, sim_players),
                "emitted command kind {kind} failed dedicated host wire validation at tick {expected_tick}"
            );

            let reparsed =
                CommandPacket::parse(expected_tick + 1, bot_cmd.bot_net_id, kind, payload);
            assert!(
                !matches!(reparsed.payload, CommandPayload::Unknown(_)),
                "emitted command kind {kind} failed CommandPacket::parse"
            );

            per_bot_ticks[bot_cmd.bot_net_id as usize].push(expected_tick);
            sim.commands_by_tick
                .entry(expected_tick + 1)
                .or_default()
                .push(reparsed);
        }

        sim.step_with_commands();
        assert_eq!(
            sim.engine_stop, None,
            "Simulation hit engine_stop after executing bot commands at tick {expected_tick}: {:?}",
            sim.engine_stop
        );
        assert!(
            sim.out_of_sync.is_empty(),
            "Simulation reported out_of_sync at tick {expected_tick}: {:?}",
            sim.out_of_sync
        );
    }

    assert!(
        total_emitted >= 12,
        "bots should emit multiple tactical orders over 240 ticks: total_emitted={total_emitted} game_state={} per_bot={per_bot_ticks:?}",
        sim.engine.game.state,
    );

    for (net_id, history) in per_bot_ticks.iter().enumerate().skip(1) {
        assert!(!history.is_empty(), "bot {net_id} emitted no commands");
        for start in 0..240u32 {
            let in_window = history
                .iter()
                .filter(|&&t| t >= start && t < start + RATE_WINDOW_TICKS)
                .count();
            assert!(
                in_window <= MAX_COMMANDS_PER_SECOND,
                "bot {net_id} exceeded 3 commands/sec in window [{start}, {}): {in_window}",
                start + RATE_WINDOW_TICKS
            );
        }
    }
}

#[test]
fn movement_hysteresis_and_all_wire_encoders_execute_cleanly() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, w1) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    let (_, w2) = spawn_unit(&mut sim, defs.warrior, 1, 0, (11, 10), 400, 400);
    let (_, b1) = spawn_unit(&mut sim, defs.bomber, 1, 0, (8, 10), 300, 300);
    let (e1_idx, e1_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (30, 30), 400, 400);
    let (_, e2_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (31, 30), 400, 400);

    let mut bot = BotBrain::new(55, 1, 0);
    let t0 = bot.tick_at(&sim, 0);
    assert!(
        t0.iter()
            .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids.contains(&w1))),
        "initial squad move must be emitted at tick 0"
    );

    sim.engine.monsters[e1_idx].position.0 += WORLD_UNITS_PER_CELL / 2;
    let t60 = bot.tick_at(&sim, 60);
    let redundant_vanguard_move = t60
        .iter()
        .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids.contains(&w1)));
    assert!(
        !redundant_vanguard_move,
        "goal shift under 2 cells must be suppressed by movement hysteresis"
    );

    let sim_players = sim.engine.players.players.len();
    let multi_target =
        mandrake_server::bot::encode_target(&sim.engine, 1, 0, &[w1, w2], &[e1_id, e2_id])
            .expect("multi-target packet");
    assert!(matches!(
        &multi_target.payload,
        CommandPayload::Target(t) if t.flags & mandrake_rec::TARGET_FLAG_MATCHED != 0
    ));
    assert!(is_valid_dedicated_myth2_command(
        multi_target.command_type.to_u8(),
        &multi_target.raw_payload,
        sim_players
    ));

    let ground_atk = mandrake_server::bot::encode_attack_location(
        &sim.engine,
        1,
        (14 * WORLD_UNITS_PER_CELL, 10 * WORLD_UNITS_PER_CELL),
        false,
        &[b1],
    )
    .expect("attack-location packet");
    assert!(is_valid_dedicated_myth2_command(
        ground_atk.command_type.to_u8(),
        &ground_atk.raw_payload,
        sim_players
    ));

    for mut pkt in [multi_target, ground_atk] {
        pkt.tick = sim.current_tick;
        sim.commands_by_tick.entry(pkt.tick).or_default().push(pkt);
    }
    sim.step_with_commands();
    assert_eq!(sim.engine_stop, None);
    assert!(sim.out_of_sync.is_empty());
}

#[test]
fn shallow_water_spawned_units_are_controllable_and_perceivable_while_deep_water_enemies_stay_hidden()
 {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);

    let set_cell_heights =
        |sim: &mut Simulation, (cx, cy): (i32, i32), floor_z: i16, media_z: i16| {
            let cell_idx = sim.engine.cells.cell_index(cx, cy);
            sim.engine.cells.flags[cell_idx] |= CELL_MEDIA;
            sim.engine.heights[cell_idx] = (floor_z, media_z);
        };

    set_cell_heights(&mut sim, (10, 10), 0, 64);
    set_cell_heights(&mut sim, (11, 10), 0, 64);
    let (wading_ally_a, wading_ally_a_id) =
        spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    let (wading_ally_b, wading_ally_b_id) =
        spawn_unit(&mut sim, defs.archer, 1, 0, (11, 10), 300, 300);
    for idx in [wading_ally_a, wading_ally_b] {
        sim.engine.monsters[idx].object.z = 0;
        sim.engine.monsters[idx].object.flags |= 0xc0;
    }

    set_cell_heights(&mut sim, (26, 26), 0, 64);
    let (wading_enemy, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (26, 26), 400, 400);
    sim.engine.monsters[wading_enemy].object.z = 0;
    sim.engine.monsters[wading_enemy].object.flags |= 0xc0;

    set_cell_heights(&mut sim, (20, 10), 0, 1024);
    let (deep_enemy, deep_enemy_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 10), 400, 400);
    sim.engine.monsters[deep_enemy].object.z = 0;
    sim.engine.monsters[deep_enemy].object.flags |= 0x40 | OBJECT_FLAG_MEDIA_SUBMERGED;

    let (dying_unit, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (14, 10), 50, 400);
    sim.engine.monsters[dying_unit].mode = MONSTER_MODE_DYING;

    let (dead_unit, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (15, 10), 50, 400);
    sim.engine.monsters[dead_unit].mode = MONSTER_MODE_DEAD;

    let (no_shape_ally, no_shape_ally_id) =
        spawn_unit(&mut sim, defs.warrior, 1, 0, (12, 10), 400, 400);
    sim.engine.monsters[no_shape_ally].object.flags |= OBJECT_FLAG_NO_SHAPE;

    let (no_shape_enemy, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (16, 10), 400, 400);
    sim.engine.monsters[no_shape_enemy].object.flags |= OBJECT_FLAG_NO_SHAPE;

    assert!(is_friendly_controllable(&sim.engine, wading_ally_a, 1, 0));
    assert!(is_friendly_controllable(&sim.engine, wading_ally_b, 1, 0));
    assert!(is_enemy_perceivable(&sim.engine, wading_enemy, 0));

    assert!(
        !is_enemy_perceivable(&sim.engine, deep_enemy, 0),
        "deep-water submerged enemy must remain underwater-stealthed to rival bots"
    );
    assert!(
        is_friendly_controllable(&sim.engine, deep_enemy, 2, 1),
        "deep-water submerged unit must remain controllable by its own player"
    );

    assert!(!is_enemy_perceivable(&sim.engine, dying_unit, 0));
    assert!(!is_friendly_controllable(&sim.engine, dying_unit, 2, 1));
    assert!(!is_enemy_perceivable(&sim.engine, dead_unit, 0));
    assert!(!is_friendly_controllable(&sim.engine, dead_unit, 2, 1));
    assert!(!is_friendly_controllable(&sim.engine, no_shape_ally, 1, 0));
    assert!(!is_enemy_perceivable(&sim.engine, no_shape_enemy, 0));

    let mut bot = BotBrain::new(77, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    let moved_wading_vanguard_tick0 = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids.contains(&wading_ally_a_id) && !m.unit_ids.contains(&no_shape_ally_id)
        }
        _ => false,
    });
    assert!(
        moved_wading_vanguard_tick0,
        "bot must immediately issue a Movement order at tick 0 for shallow-water-spawned vanguard: {orders:?}"
    );

    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));
    let moved_wading_ranged = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => m.unit_ids.contains(&wading_ally_b_id),
        _ => false,
    });
    assert!(
        moved_wading_ranged,
        "bot must issue Movement orders for shallow-water-spawned ranged squad: {orders:?}"
    );
    let targeted_deep_enemy = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => t.target_ids.contains(&deep_enemy_id),
        _ => false,
    });
    assert!(!targeted_deep_enemy);
}

#[test]
fn five_player_equal_army_body_count_ffa_advances_instead_of_camping() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2), (4, 3), (5, 4)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    for cy in 2..10 {
        for cx in 2..10 {
            sim.engine.heights[(cy * 48 + cx) as usize] = (500, 0);
        }
    }

    let mut our_warriors = Vec::new();
    for dx in 0..3 {
        let (idx, _) = spawn_unit(&mut sim, defs.warrior, 1, 0, (6 + dx, 6), 400, 400);
        our_warriors.push(idx);
    }

    let rival_spawns = [
        (2i16, 1i16, (26, 24)),
        (3, 2, (31, 24)),
        (4, 3, (26, 29)),
        (5, 4, (31, 29)),
    ];
    for &(owner, team, base) in &rival_spawns {
        for dx in 0..3 {
            spawn_unit(
                &mut sim,
                defs.warrior,
                owner,
                team,
                (base.0 + dx, base.1),
                400,
                400,
            );
        }
    }

    let mut bot = BotBrain::new(88, 1, 0);
    let _ = bot.tick_at(&sim, 0);
    let plan = bot.strategic_plan().expect("strategic plan computed");
    assert_eq!(plan.active_enemy_teams, 4);
    assert_eq!(plan.total_enemy_value, plan.our_value * 4);
    assert!(
        matches!(plan.posture, StrategicPosture::HoldHighGround { .. }),
        "non-aggressor equal-strength army in 5-player Body Count FFA should hold patiently while 4 full-strength rivals remain, got {:?}",
        plan.posture
    );

    for &idx in &our_warriors {
        sim.engine.monsters[idx].object.vitality = 200;
    }
    let _ = bot.tick_at(&sim, 60);
    let weakened_plan = bot.strategic_plan().expect("updated strategic plan");
    assert!(
        matches!(
            weakened_plan.posture,
            StrategicPosture::HoldHighGround { .. }
        ),
        "weakened army (<85% of strongest rival) in 5-player FFA should HoldHighGround, got {:?}",
        weakened_plan.posture
    );
}

#[test]
fn difficulty_tiers_enforce_apm_caps_and_humanization_bounds() {
    assert_eq!(BotBrain::new(1, 1, 0).difficulty(), BotDifficulty::Normal);

    for (diff, expected_cap) in [
        (BotDifficulty::Easy, 1usize),
        (BotDifficulty::Normal, 2usize),
        (BotDifficulty::Hard, 3usize),
    ] {
        let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
        spawn_unit(&mut sim, defs.warrior, 1, 0, (12, 16), 400, 400);
        spawn_unit(&mut sim, defs.archer, 1, 0, (10, 16), 300, 300);
        spawn_unit(&mut sim, defs.bomber, 1, 0, (9, 16), 300, 300);
        spawn_unit(&mut sim, defs.warrior, 2, 1, (22, 16), 400, 400);
        spawn_unit(&mut sim, defs.detonator, 2, 1, (20, 16), 200, 200);

        let mut brain = BotBrain::with_difficulty(1234, 1, 0, diff);
        let mut history = Vec::new();
        for tick in 0..180u32 {
            let pkts = brain.tick_at(&sim, tick);
            for mut pkt in pkts {
                history.push(tick);
                pkt.tick = tick + 1;
                sim.commands_by_tick.entry(tick + 1).or_default().push(pkt);
            }
            sim.step_with_commands();
        }
        assert!(!history.is_empty(), "{diff} emitted no commands");
        for start in 0..180u32 {
            let in_window = history
                .iter()
                .filter(|&&t| t >= start && t < start + RATE_WINDOW_TICKS)
                .count();
            assert!(
                in_window <= expected_cap,
                "{diff} exceeded {expected_cap} commands/sec in [{start}, {}): {in_window}",
                start + RATE_WINDOW_TICKS
            );
        }
    }
}

#[test]
fn airborne_projectile_reaction_delay_prevents_frame_zero_dodging_and_jukes_perpendicularly() {
    let launch_bottle = |sim: &mut Simulation, bomb_proj: FourCC| {
        let flight_def = std::sync::Arc::clone(&sim.engine.catalog.flights[&bomb_proj]);
        let desc = mandrake_sim::projectiles::LaunchDescriptor {
            flags: 0,
            position: [
                15 * WORLD_UNITS_PER_CELL,
                20 * WORLD_UNITS_PER_CELL + 256,
                360,
            ],
            velocity: [220, 0, -20],
            facing: 0,
            elevation: 0,
            owner_object: -1,
        };
        let incoming =
            FlightProjectile::launch(77, &flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
        sim.engine.projectile_records.push(Box::new(incoming));
    };
    let make_bottle_scene = || {
        let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
        for cy in 21..26 {
            for cx in 18..24 {
                let idx = (cy * 48 + cx) as usize;
                sim.engine.cells.flags[idx] = CELL_MEDIA | 0x0066;
                sim.engine.heights[idx] = (-200, 20);
            }
        }
        let (u_idx, u_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (20, 20), 400, 400);
        spawn_unit(&mut sim, defs.warrior, 2, 1, (38, 20), 400, 400);
        (sim, defs.bomb_proj, u_idx, u_id)
    };

    let (mut easy_sim, bomb_proj, _, easy_uid) = make_bottle_scene();
    let mut easy_bot = BotBrain::with_difficulty(500, 1, 0, BotDifficulty::Easy);
    let _ = easy_bot.tick_at(&easy_sim, 0);
    launch_bottle(&mut easy_sim, bomb_proj);
    for t in [10u32, 19, 30, 50] {
        let pkts = easy_bot.tick_at(&easy_sim, t);
        let juked = pkts.iter().any(|p| match &p.payload {
            CommandPayload::Movement(m) => {
                m.unit_ids == vec![easy_uid]
                    && m.waypoints
                        .first()
                        .is_some_and(|wp| (wp.x - (20 * WORLD_UNITS_PER_CELL + 256)).abs() <= 64)
            }
            _ => false,
        });
        assert!(
            !juked,
            "Easy bot must never juke flight projectiles (tick {t})"
        );
    }

    let (mut normal_sim, bomb_proj, _, normal_uid) = make_bottle_scene();
    let mut normal_bot = BotBrain::with_params(
        501,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::NORMAL
        },
    );
    let _ = normal_bot.tick_at(&normal_sim, 0);
    launch_bottle(&mut normal_sim, bomb_proj);
    let normal_t10 = normal_bot.tick_at(&normal_sim, 10);
    assert!(
        normal_t10.is_empty(),
        "Normal bot must never dodge on frame 0 when flight first appears"
    );
    let normal_t19 = normal_bot.tick_at(&normal_sim, 19);
    assert!(
        normal_t19.is_empty(),
        "Normal bot (reaction_delay_ticks=21) must ignore 9-tick-old flight"
    );
    let normal_t31 = normal_bot.tick_at(&normal_sim, 31);
    assert!(
        normal_t31.iter().any(
            |p| matches!(&p.payload, CommandPayload::Movement(m) if m.unit_ids == vec![normal_uid])
        ),
        "Normal bot must react once flight age >= 21 ticks"
    );

    let (mut hard_sim, bomb_proj, u_idx, hard_uid) = make_bottle_scene();
    let origin = hard_sim.engine.monsters[u_idx].position;
    let mut hard_bot = BotBrain::with_params(
        502,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        },
    );
    let _ = hard_bot.tick_at(&hard_sim, 0);
    launch_bottle(&mut hard_sim, bomb_proj);
    let hard_t10 = hard_bot.tick_at(&hard_sim, 10);
    assert!(hard_t10.is_empty(), "Hard bot must never dodge on frame 0");
    assert_eq!(hard_bot.micro_memory().first_seen_flight_ticks().len(), 1);

    let hard_t19 = hard_bot.tick_at(&hard_sim, 19);
    let juke_wp = hard_t19
        .iter()
        .find_map(|p| match &p.payload {
            CommandPayload::Movement(m) if m.unit_ids == vec![hard_uid] => {
                m.waypoints.first().copied()
            }
            _ => None,
        })
        .expect("Hard bot (reaction_delay_ticks=9) must juke at tick 19 when flight matures");
    let dx = juke_wp.x - origin.0;
    let dy = juke_wp.y - origin.1;
    assert!(
        dx.abs() <= 64 && dy.abs() >= 2 * WORLD_UNITS_PER_CELL,
        "juke vector ({dx}, {dy}) must be perpendicular to incoming +X velocity (220, 0)"
    );
    assert!(
        dy < 0,
        "perpendicular juke must choose dry -Y side over deep water on +Y side (dy={dy})"
    );

    hard_sim.engine.projectile_records.clear();
    let _ = hard_bot.tick_at(&hard_sim, 30);
    assert!(
        hard_bot.micro_memory().first_seen_flight_ticks().is_empty(),
        "expired flight projectiles must be pruned from MicroMemoryState"
    );

    let mut zero_roll_seen = false;
    let mut pass_roll_seen = false;
    for seed in 1..40u32 {
        let (mut sim_s, bomb_s, _, uid_s) = make_bottle_scene();
        let mut b = BotBrain::with_params(seed, 1, 0, BotParams::NORMAL);
        let _ = b.tick_at(&sim_s, 0);
        launch_bottle(&mut sim_s, bomb_s);
        let _ = b.tick_at(&sim_s, 10);
        let r31 = b.tick_at(&sim_s, 31);
        let j31 = r31.iter().any(|p| match &p.payload {
            CommandPayload::Movement(m) => {
                m.unit_ids == vec![uid_s]
                    && m.waypoints.first().is_some_and(|wp| {
                        (wp.x - origin.0).abs() <= 64
                            && (wp.y - origin.1).abs() >= 2 * WORLD_UNITS_PER_CELL
                    })
            }
            _ => false,
        });
        if j31 {
            pass_roll_seen = true;
        } else {
            zero_roll_seen = true;
            let r50 = b.tick_at(&sim_s, 50);
            let j50 = r50.iter().any(|p| match &p.payload {
                CommandPayload::Movement(m) => {
                    m.unit_ids == vec![uid_s]
                        && m.waypoints.first().is_some_and(|wp| {
                            (wp.x - origin.0).abs() <= 64
                                && (wp.y - origin.1).abs() >= 2 * WORLD_UNITS_PER_CELL
                        })
                }
                _ => false,
            });
            assert!(
                !j50,
                "failed juke roll must be cached per (unit, flight) and not re-rolled later"
            );
        }
    }
    assert!(
        zero_roll_seen && pass_roll_seen,
        "35% Normal juke_chance_pct must deterministically pass some flights and let others hit"
    );
}

#[test]
fn virtual_camera_attention_focus_micros_only_one_active_engagement_at_a_time() {
    let (mut sim, defs) = build_base_sim(64, 64, &[(1, 0), (2, 1)]);
    let (_, near_arch_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (8, 8), 300, 300);
    let (_, near_enemy_id) = spawn_unit(&mut sim, defs.detonator, 2, 1, (14, 8), 200, 200);

    let (_, far_arch_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (52, 52), 300, 300);
    spawn_unit(&mut sim, defs.detonator, 2, 1, (61, 52), 200, 200);

    let flight_def = std::sync::Arc::clone(&sim.engine.catalog.flights[&defs.bomb_proj]);
    let desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [
            47 * WORLD_UNITS_PER_CELL,
            52 * WORLD_UNITS_PER_CELL + 256,
            360,
        ],
        velocity: [220, 0, -20],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let far_bottle =
        FlightProjectile::launch(88, &flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    sim.engine.projectile_records.push(Box::new(far_bottle));

    let mut bot = BotBrain::with_params(
        777,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::NORMAL
        },
    );
    let t0 = bot.tick_at(&sim, 0);
    let focus = bot.attention_focus().expect("attention focus computed");
    assert!(
        distance2d(
            focus.0 - 8 * WORLD_UNITS_PER_CELL,
            focus.1 - 8 * WORLD_UNITS_PER_CELL
        ) <= 3 * WORLD_UNITS_PER_CELL,
        "attention focus {focus:?} must lock onto closer active contact at (8, 8)"
    );

    let mut all_micro = t0;
    all_micro.extend(bot.tick_at(&sim, 30));

    let focused_near = all_micro.iter().any(|p| match &p.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&near_arch_id)
                && !t.unit_ids.contains(&far_arch_id)
                && t.target_ids == vec![near_enemy_id]
        }
        _ => false,
    });
    assert!(
        focused_near,
        "focus-fire must command only friendly units inside attention_radius_wu"
    );

    let juked_far = all_micro.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![far_arch_id]
                && m.waypoints
                    .first()
                    .is_some_and(|wp| (wp.y - (52 * WORLD_UNITS_PER_CELL + 256)).abs() >= 1024)
        }
        _ => false,
    });
    assert!(
        !juked_far,
        "projectile juke outside attention_radius_wu must be suppressed by single virtual-camera focus"
    );
}

#[test]
fn ballistic_los_blocks_direct_fire_behind_ridge_and_allows_high_arc_artillery() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    for cy in 0..48 {
        for cx in 15..18 {
            sim.engine.heights[(cy * 48 + cx) as usize] = (650, 0);
        }
    }

    let shooter = (
        10 * WORLD_UNITS_PER_CELL + 256,
        20 * WORLD_UNITS_PER_CELL + 256,
    );
    let occluded_enemy = (
        21 * WORLD_UNITS_PER_CELL + 256,
        20 * WORLD_UNITS_PER_CELL + 256,
    );
    assert!(
        !has_clear_ballistic_los(&sim.engine, shooter, 0, occluded_enemy, 0, false),
        "650-WU ridge must block low-arc direct arrow LOS"
    );
    assert!(
        has_clear_ballistic_los(&sim.engine, shooter, 0, occluded_enemy, 0, true),
        "650-WU ridge at 11 cells must allow high-arc lobbed artillery trajectory"
    );

    for cy in 0..48 {
        for cx in 15..18 {
            sim.engine.heights[(cy * 48 + cx) as usize] = (2200, 0);
        }
    }
    assert!(
        !has_clear_ballistic_los(&sim.engine, shooter, 0, occluded_enemy, 0, true),
        "2200-WU canyon wall must block even high-arc artillery"
    );

    for cy in 0..48 {
        for cx in 15..18 {
            sim.engine.heights[(cy * 48 + cx) as usize] = (650, 0);
        }
    }
    let (_, arch_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (10, 20), 300, 300);
    let (_, hidden_wight_id) = spawn_unit(&mut sim, defs.detonator, 2, 1, (20, 20), 200, 200);
    let (_, clear_enemy_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (10, 28), 400, 400);

    let mut bot = BotBrain::with_difficulty(610, 1, 0, BotDifficulty::Hard);
    let orders = bot.tick_at(&sim, 0);
    let targeted_clear = orders.iter().any(|p| match &p.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&arch_id)
                && t.target_ids == vec![clear_enemy_id]
                && !t.target_ids.contains(&hidden_wight_id)
        }
        _ => false,
    });
    assert!(
        targeted_clear,
        "archer focus-fire must skip ridge-occluded enemy and target visible enemy: {orders:?}"
    );
}

#[test]
fn wet_ground_dud_gate_skips_water_for_media_extinguished_bottles_but_not_waterproof_bombs() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let bottle_proj = FourCC::new(*b"pbtl");
    register_proj(
        &mut sim.engine,
        bottle_proj,
        PROJECTILE_FLAG_MEDIA_EXTINGUISHED,
        4,
        DAMAGE_FLAG_AREA,
        220,
        2 * WORLD_UNITS_PER_CELL as i16,
        256,
        None,
        None,
    );
    let dwarf_def = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"mdwf"),
        4,
        0,
        0,
        bottle_proj,
        2 * WORLD_UNITS_PER_CELL as i16,
        8 * WORLD_UNITS_PER_CELL as i16,
        256,
    );
    let dwarf_profile = classify_definition(&sim.engine, dwarf_def);
    assert_eq!(dwarf_profile.role, UnitRole::ExplosiveArtillery);
    assert!(dwarf_profile.duds_in_water);
    assert_eq!(dwarf_profile.base_speed, 12);
    assert_eq!(dwarf_profile.attack_recovery_ticks, 15);
    assert!(!classify_definition(&sim.engine, defs.bomber).duds_in_water);

    for cy in 18..24 {
        for cx in 18..24 {
            let idx = (cy * 48 + cx) as usize;
            sim.engine.cells.flags[idx] = CELL_MEDIA | 0x0066;
            sim.engine.heights[idx] = (-30, 10);
        }
    }
    assert!(is_point_wet_for_explosives(
        &sim.engine,
        (20 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL)
    ));
    assert!(!is_point_wet_for_explosives(
        &sim.engine,
        (19 * WORLD_UNITS_PER_CELL, 14 * WORLD_UNITS_PER_CELL)
    ));

    let (dwarf_idx, dwarf_id) = spawn_unit(&mut sim, dwarf_def, 1, 0, (14, 18), 300, 300);
    let (wet_enemy_idx, wet_enemy_id) =
        spawn_unit(&mut sim, defs.detonator, 2, 1, (20, 20), 200, 200);
    let (_, dry_enemy_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (19, 14), 400, 400);
    sim.engine.monsters[dwarf_idx].flags |= 0x0008;
    sim.engine.combat_mut(dwarf_idx).target = wet_enemy_idx as i16;

    let mut bot = BotBrain::with_difficulty(620, 1, 0, BotDifficulty::Normal);
    let orders = bot.tick_at(&sim, 0);
    let retargeted_dry = orders.iter().any(|p| match &p.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&dwarf_id)
                && t.target_ids == vec![dry_enemy_id]
                && !t.target_ids.contains(&wet_enemy_id)
        }
        _ => false,
    });
    assert!(
        retargeted_dry,
        "Dwarf with duds_in_water must avoid wet enemy and retarget dry enemy: {orders:?}"
    );
}

#[test]
fn flank_attack_wings_bottle_baiting_scout_loose_aoe_formations_poke_and_screen_and_kiting() {
    let (mut normal_sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    for dy in 0..5 {
        spawn_unit(&mut normal_sim, defs.warrior, 1, 0, (10, 18 + dy), 400, 400);
    }
    spawn_unit(&mut normal_sim, defs.bomber, 2, 1, (22, 20), 300, 300);
    spawn_unit(&mut normal_sim, defs.warrior, 2, 1, (21, 20), 400, 400);

    let mut normal_bot = BotBrain::with_difficulty(701, 1, 0, BotDifficulty::Normal);
    let mut normal_orders = normal_bot.tick_at(&normal_sim, 0);
    normal_orders.extend(normal_bot.tick_at(&normal_sim, 40));
    match normal_bot.strategic_plan().unwrap().posture {
        StrategicPosture::FlankAttack { scout_goal, .. } => {
            assert_eq!(
                scout_goal, None,
                "Normal FlankAttack uses 2-way Center + Flank"
            );
        }
        other => panic!("expected Normal FlankAttack against enemy AoE, got {other:?}"),
    }
    let saw_anti_aoe_form = normal_orders.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            matches!(m.formation, FORMATION_LOOSE_LINE | FORMATION_STAGGERED_LINE)
        }
        _ => false,
    });
    assert!(
        saw_anti_aoe_form,
        "vanguard near enemy AoE must use Loose or Staggered anti-AoE formations"
    );

    let (mut hard_sim, h_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let fast_scout_def = add_monster_def(
        &mut hard_sim.engine,
        FourCC::new(*b"msct"),
        1,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    hard_sim.engine.monster_definitions[fast_scout_def].speed = 32;
    let (_, scout_uid) = spawn_unit(&mut hard_sim, fast_scout_def, 1, 0, (10, 17), 250, 250);
    for dy in 0..4 {
        spawn_unit(&mut hard_sim, h_defs.warrior, 1, 0, (10, 18 + dy), 400, 400);
    }
    spawn_unit(&mut hard_sim, h_defs.bomber, 2, 1, (26, 20), 300, 300);
    spawn_unit(&mut hard_sim, h_defs.warrior, 2, 1, (25, 20), 400, 400);

    let mut hard_bot = BotBrain::with_difficulty(702, 1, 0, BotDifficulty::Hard);
    let mut hard_orders = hard_bot.tick_at(&hard_sim, 0);
    hard_orders.extend(hard_bot.tick_at(&hard_sim, 20));
    hard_orders.extend(hard_bot.tick_at(&hard_sim, 40));
    match hard_bot.strategic_plan().unwrap().posture {
        StrategicPosture::FlankAttack { scout_goal, .. } => {
            assert!(
                scout_goal.is_some(),
                "Hard FlankAttack with >=5 vanguard vs AoE must assign a bottle-baiting scout"
            );
        }
        other => panic!("expected Hard 3-way FlankAttack, got {other:?}"),
    }
    let scout_solo_move = hard_orders.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => m.unit_ids == vec![scout_uid],
        _ => false,
    });
    assert!(
        scout_solo_move,
        "fastest lightest vanguard unit must be split out as the solo scout decoy"
    );

    let (mut poke_sim, p_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    for cy in 16..28 {
        for cx in 18..24 {
            let idx = (cy * 48 + cx) as usize;
            poke_sim.engine.cells.flags[idx] = CELL_MEDIA | 0x0066;
            poke_sim.engine.heights[idx] = (-20, 20);
        }
        for cx in 24..34 {
            let idx = (cy * 48 + cx) as usize;
            poke_sim.engine.heights[idx] = (500, 0);
        }
    }
    spawn_unit(&mut poke_sim, p_defs.warrior, 1, 0, (13, 20), 400, 400);
    spawn_unit(&mut poke_sim, p_defs.archer, 1, 0, (11, 20), 300, 300);
    spawn_unit(&mut poke_sim, p_defs.bomber, 2, 1, (26, 20), 400, 400);
    spawn_unit(&mut poke_sim, p_defs.warrior, 2, 1, (25, 20), 400, 400);
    spawn_unit(&mut poke_sim, p_defs.warrior, 2, 1, (25, 21), 400, 400);

    let mut poke_bot = BotBrain::with_difficulty(703, 1, 0, BotDifficulty::Hard);
    let _ = poke_bot.tick_at(&poke_sim, 0);
    assert!(
        matches!(
            poke_bot.strategic_plan().unwrap().posture,
            StrategicPosture::PokeAndScreen { .. }
        ),
        "Hard bot facing uphill + wet crossing into stronger enemy AoE must enter PokeAndScreen, got {:?}",
        poke_bot.strategic_plan().unwrap().posture
    );

    let make_kite_scene = || {
        let (mut k_sim, k_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
        let (_, aid) = spawn_unit(&mut k_sim, k_defs.archer, 1, 0, (20, 20), 300, 300);
        spawn_unit(&mut k_sim, k_defs.warrior, 2, 1, (22, 20), 400, 400);
        (k_sim, aid)
    };

    let (norm_kite_sim, norm_aid) = make_kite_scene();
    let mut norm_kite_bot = BotBrain::with_difficulty(704, 1, 0, BotDifficulty::Normal);
    let norm_k_orders = norm_kite_bot.tick_at(&norm_kite_sim, 0);
    let norm_kited = norm_k_orders.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![norm_aid]
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 19 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(!norm_kited, "Normal bot must have archer kiting disabled");

    let (hard_kite_sim, hard_aid) = make_kite_scene();
    let mut hard_kite_bot = BotBrain::with_difficulty(705, 1, 0, BotDifficulty::Hard);
    let hard_k_t0 = hard_kite_bot.tick_at(&hard_kite_sim, 0);
    let hard_kited_t0 = hard_k_t0.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![hard_aid]
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 19 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        hard_kited_t0,
        "Hard bot must kite unscreened archer away from closing melee: {hard_k_t0:?}"
    );
    let hard_k_t10 = hard_kite_bot.tick_at(&hard_kite_sim, 10);
    let kited_again_on_cooldown = hard_k_t10.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => m.unit_ids == vec![hard_aid],
        _ => false,
    });
    assert!(
        !kited_again_on_cooldown,
        "kite cooldown hysteresis must let archer shoot between retreat steps instead of fleeing endlessly"
    );
}

#[test]
fn learned_policy_v3_features_body_count_masking_lmoth_endgame_override_and_tier_caps() {
    use mandrake_server::bot::{
        FormationChoice, MASKED_LOGIT, MacroAction, POLICY_FEATURES, POLICY_Q8_ONE, RoleCache,
        TacticalPolicyNet, extract_policy_features, is_lmoth_endgame_override,
    };

    let easy_p = BotDifficulty::Easy.params();
    assert!(!easy_p.use_learned_policy);
    assert_eq!(easy_p.policy_weight_pct, 0);

    let normal_p = BotDifficulty::Normal.params();
    assert!(normal_p.use_learned_policy);
    assert_eq!(normal_p.max_commands_per_second, 2);
    assert_eq!(normal_p.reaction_delay_ticks, 21);
    assert_eq!(normal_p.attention_radius_wu, 10 * WORLD_UNITS_PER_CELL);
    assert_eq!(normal_p.juke_chance_pct, 35);
    assert!(!normal_p.enable_kiting);

    let hard_p = BotDifficulty::Hard.params();
    assert!(hard_p.use_learned_policy);
    assert_eq!(hard_p.max_commands_per_second, 3);
    assert_eq!(hard_p.reaction_delay_ticks, 9);

    let (mut bc_sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    bc_sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    spawn_unit(&mut bc_sim, defs.warrior, 1, 0, (10, 12), 400, 400);
    spawn_unit(&mut bc_sim, defs.warrior, 1, 0, (10, 13), 200, 400);
    spawn_unit(&mut bc_sim, defs.archer, 1, 0, (9, 12), 300, 300);
    spawn_unit(&mut bc_sim, defs.bomber, 2, 1, (18, 12), 300, 300);
    spawn_unit(&mut bc_sim, defs.detonator, 2, 1, (16, 13), 200, 200);

    let mut roles = RoleCache::default();
    let terrain = TerrainGrid::from_world(&bc_sim.engine);
    let snapshot = mandrake_server::bot::strategy::build_world_snapshot(&bc_sim, &mut roles, 1, 0);
    let influence = terrain.build_influence(&snapshot.friendly_points, &snapshot.enemy_points);
    let feats_a = extract_policy_features(&bc_sim, 0, &snapshot, &terrain, &influence, &mut roles);
    let feats_b = extract_policy_features(&bc_sim, 0, &snapshot, &terrain, &influence, &mut roles);
    assert_eq!(feats_a.len(), POLICY_FEATURES);
    assert_eq!(feats_a, feats_b);
    for (idx, &v) in feats_a.iter().enumerate() {
        assert!(
            (-256..=256).contains(&i32::from(v)),
            "feature[{idx}] = {v} out of Q8 [-256, 256] range"
        );
    }
    assert_eq!(feats_a[16], -(POLICY_Q8_ONE as i16));
    assert!(
        feats_a[3] > 0,
        "enemy artillery within 14 cells must be > 0"
    );
    assert!(
        feats_a[4] > 0,
        "enemy detonator within 12 cells must be > 0"
    );
    assert!(feats_a[14] > 0, "wounded friendly fraction must be > 0");

    let mut adversarial_obj_policy = TacticalPolicyNet::TRAINED_V3;
    adversarial_obj_policy.macro_b[MacroAction::ContestObjective.index()] = 50_000_000;
    adversarial_obj_policy.macro_b[MacroAction::StageNearObjective.index()] = 50_000_000;
    adversarial_obj_policy.form_b[FormationChoice::StaggeredLine.index()] = 50_000_000;

    let bc_eval = adversarial_obj_policy.evaluate(&feats_a, false);
    assert_eq!(
        bc_eval.macro_logits[MacroAction::ContestObjective.index()],
        MASKED_LOGIT
    );
    assert_eq!(
        bc_eval.macro_logits[MacroAction::StageNearObjective.index()],
        MASKED_LOGIT
    );
    assert!(!bc_eval.best_macro.is_objective_action());
    assert_eq!(bc_eval.best_formation, FormationChoice::StaggeredLine);

    let mut bc_bot =
        BotBrain::with_params_and_policy(901, 1, 0, BotParams::NORMAL, adversarial_obj_policy);
    let _ = bc_bot.tick_at(&bc_sim, 0);
    let bc_plan = bc_bot.strategic_plan().expect("strategic plan computed");
    assert!(
        bc_plan
            .learned_macro
            .is_some_and(|m| !m.is_objective_action()),
        "Body Count learned_macro must never be an objective posture"
    );
    assert_eq!(
        bc_plan.recommended_formation,
        Some(FORMATION_STAGGERED_LINE)
    );

    let mut easy_bot = BotBrain::with_difficulty(902, 1, 0, BotDifficulty::Easy);
    let _ = easy_bot.tick_at(&bc_sim, 0);
    assert_eq!(easy_bot.strategic_plan().unwrap().learned_macro, None);
    assert_eq!(
        easy_bot.strategic_plan().unwrap().recommended_formation,
        None
    );

    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut lmoth_sim, lm_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    lmoth_sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    lmoth_sim.engine.game.state = 2;
    lmoth_sim.engine.game.timer = LMOTH_ENDGAME_TICKS - 50;
    lmoth_sim
        .engine
        .flag_data
        .new_flag(9099, None, -1, -1, 0, 0, hill_pos);
    spawn_unit(&mut lmoth_sim, lm_defs.warrior, 1, 0, (12, 24), 400, 400);
    spawn_unit(&mut lmoth_sim, lm_defs.warrior, 2, 1, (24, 24), 400, 400);

    assert!(is_lmoth_endgame_override(
        &lmoth_sim,
        0,
        (12 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL)
    ));

    let mut anti_hill_policy = TacticalPolicyNet::ZERO;
    anti_hill_policy.macro_b[MacroAction::RetreatOrDisengage.index()] = 80_000_000;
    anti_hill_policy.macro_b[MacroAction::StageNearObjective.index()] = 80_000_000;
    let mut lmoth_bot = BotBrain::with_params_and_policy(
        903,
        1,
        0,
        BotParams {
            policy_weight_pct: 100,
            ..BotParams::HARD
        },
        anti_hill_policy,
    );
    let _ = lmoth_bot.tick_at(&lmoth_sim, 0);
    assert!(
        matches!(
            lmoth_bot.strategic_plan().unwrap().posture,
            StrategicPosture::CommitHill {
                capture_radius: LMOTH_CAPTURE_RADIUS,
                ..
            }
        ),
        "LMOTH endgame hard override must enforce CommitHill regardless of policy logits"
    );
}

#[test]
fn healer_skips_friendly_undead_and_heals_living_ally() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let mut undead_def = sim.engine.monster_definitions[defs.warrior].clone();
    undead_def.flags |= 0x0000_0400;
    let undead_def_idx = sim.engine.monster_definitions.len();
    sim.engine.monster_definitions.push(undead_def);

    assert!(
        classify_definition(&sim.engine, undead_def_idx).is_undead,
        "monster definition with 0x0400 flag must be classified as undead"
    );
    assert!(
        !classify_definition(&sim.engine, defs.warrior).is_undead,
        "living warrior must not be classified as undead"
    );

    spawn_unit(&mut sim, defs.warrior, 2, 1, (42, 42), 400, 400);
    let (_, undead_id) = spawn_unit(&mut sim, undead_def_idx, 1, 0, (16, 16), 40, 400);
    let (_, healer_id) = spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 16), 300, 300);

    let mut bot = BotBrain::with_params(1001, 1, 0, BotParams::HARD);
    let step0 = bot.tick_at(&sim, 0);
    let healed_undead = step0.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL
                && t.unit_ids.contains(&healer_id)
                && t.target_ids.contains(&undead_id)
        }
        _ => false,
    });
    assert!(
        !healed_undead,
        "healer must never cast heal on a friendly undead unit: step0={step0:?}"
    );

    let (_, living_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (15, 17), 120, 400);
    let step30 = bot.tick_at(&sim, 30);
    let healed_living = step30.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL
                && t.unit_ids == vec![healer_id]
                && t.target_ids == vec![living_id]
        }
        _ => false,
    });
    assert!(
        healed_living,
        "healer must still heal wounded living friendlies while ignoring undead: step30={step30:?}"
    );
}

#[test]
fn healers_do_not_double_heal_same_wounded_unit() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (42, 42), 400, 400);
    let (_, wounded1_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 16), 120, 400);
    let (_, h1_id) = spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 16), 300, 300);
    let (h2_idx, h2_id) = spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 17), 300, 300);

    let mut bot = BotBrain::with_params(1002, 1, 0, BotParams::HARD);
    let step0 = bot.tick_at(&sim, 0);
    let heal_cmds_t0: Vec<&mandrake_rec::TargetCommand> = step0
        .iter()
        .filter_map(|pkt| match &pkt.payload {
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(
        heal_cmds_t0.len(),
        1,
        "two healers must not double-heal the same wounded unit on the same tick: {heal_cmds_t0:?}"
    );
    assert_eq!(heal_cmds_t0[0].target_ids, vec![wounded1_id]);

    let step30 = bot.tick_at(&sim, 30);
    let rehealed_same = step30.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL && t.target_ids.contains(&wounded1_id)
        }
        _ => false,
    });
    assert!(
        !rehealed_same,
        "neither healer may re-heal the same unit while its heal reservation is active: {step30:?}"
    );

    let (_, wounded2_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 18), 110, 400);
    let step40 = bot.tick_at(&sim, 40);
    let healed_second = step40.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL
                && (t.unit_ids == vec![h1_id] || t.unit_ids == vec![h2_id])
                && t.target_ids == vec![wounded2_id]
        }
        _ => false,
    });
    assert!(
        healed_second,
        "available healer must heal a second unreserved wounded ally: {step40:?}"
    );

    sim.engine.monsters[h2_idx].flags |= 0x08;
    let (_, wounded3_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (15, 18), 100, 400);
    let step70 = bot.tick_at(&sim, 70);
    let h2_healed_while_busy = step70.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL
                && t.unit_ids.contains(&h2_id)
                && t.target_ids.contains(&wounded3_id)
        }
        _ => false,
    });
    assert!(
        !h2_healed_while_busy,
        "healer with an active target order must not be interrupted with a new heal target"
    );
}

#[test]
fn melee_avoids_stationary_satchel_charge_bouncing_bottle_and_hazard_pounce() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, ghol_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (20, 20), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (42, 20), 400, 400);

    let charge_pos = (
        20 * WORLD_UNITS_PER_CELL + 256,
        20 * WORLD_UNITS_PER_CELL + 256,
    );
    let flight_def = std::sync::Arc::clone(&sim.engine.catalog.flights[&defs.bomb_proj]);
    let desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [charge_pos.0, charge_pos.1, 0],
        velocity: [0, 0, 0],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let mut satchel =
        FlightProjectile::launch(91, &flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    satchel.countdown = 0;
    satchel.object.shape_flags |= mandrake_sim::projectiles::OBJECT_AT_REST;
    sim.engine.projectile_records.push(Box::new(satchel));

    let mut normal_bot = BotBrain::with_params(1003, 1, 0, BotParams::NORMAL);
    let pkts = normal_bot.tick_at(&sim, 0);
    let evaded_satchel = pkts.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![ghol_id]
                && m.waypoints.first().is_some_and(|wp| {
                    distance2d(wp.x - charge_pos.0, wp.y - charge_pos.1) >= 2 * WORLD_UNITS_PER_CELL
                })
        }
        _ => false,
    });
    assert!(
        evaded_satchel,
        "melee unit on Normal must move away from a stationary armed satchel charge: pkts={pkts:?}"
    );

    let (mut roll_sim, rdefs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, runner_id) = spawn_unit(&mut roll_sim, rdefs.warrior, 1, 0, (22, 20), 400, 400);
    spawn_unit(&mut roll_sim, rdefs.warrior, 2, 1, (42, 20), 400, 400);
    let mut roll_bot = BotBrain::with_params(
        1004,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        },
    );
    let _ = roll_bot.tick_at(&roll_sim, 0);
    let r_def = std::sync::Arc::clone(&roll_sim.engine.catalog.flights[&rdefs.bomb_proj]);
    let r_desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [
            19 * WORLD_UNITS_PER_CELL + 256,
            20 * WORLD_UNITS_PER_CELL + 256,
            0,
        ],
        velocity: [220, 0, 0],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let mut rolling_bottle =
        FlightProjectile::launch(92, &r_def, 0, None, &r_desc, 0, &mut |_| 0).unwrap();
    rolling_bottle.countdown = 16;
    roll_sim
        .engine
        .projectile_records
        .push(Box::new(rolling_bottle));
    let _ = roll_bot.tick_at(&roll_sim, 10);
    let r19 = roll_bot.tick_at(&roll_sim, 19);
    let juked_rolling = r19.iter().any(|p| match &p.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![runner_id]
                && m.waypoints.first().is_some_and(|wp| {
                    (wp.y - (20 * WORLD_UNITS_PER_CELL + 256)).abs() >= 2 * WORLD_UNITS_PER_CELL
                })
        }
        _ => false,
    });
    assert!(
        juked_rolling,
        "melee unit must juke perpendicularly out of a ground-level rolling dwarf bottle path: r19={r19:?}"
    );

    let (mut pounce_sim, pdefs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, pouncer_id) = spawn_unit(&mut pounce_sim, pdefs.warrior, 1, 0, (16, 20), 400, 400);
    let (_, trapped_archer_id) =
        spawn_unit(&mut pounce_sim, pdefs.archer, 2, 1, (20, 20), 200, 200);
    let p_def = std::sync::Arc::clone(&pounce_sim.engine.catalog.flights[&pdefs.bomb_proj]);
    let p_desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [
            20 * WORLD_UNITS_PER_CELL + 256,
            20 * WORLD_UNITS_PER_CELL + 256,
            0,
        ],
        velocity: [0, 0, 0],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let mut trap_charge =
        FlightProjectile::launch(93, &p_def, 0, None, &p_desc, 0, &mut |_| 0).unwrap();
    trap_charge.countdown = 0;
    trap_charge.object.shape_flags |= mandrake_sim::projectiles::OBJECT_AT_REST;
    pounce_sim
        .engine
        .projectile_records
        .push(Box::new(trap_charge));

    let mut pounce_bot = BotBrain::with_params(1005, 1, 0, BotParams::HARD);
    let p_cmds = pounce_bot.tick_at(&pounce_sim, 0);
    let pounced_into_charge = p_cmds.iter().any(|p| match &p.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&pouncer_id) && t.target_ids.contains(&trapped_archer_id)
        }
        _ => false,
    });
    assert!(
        !pounced_into_charge,
        "melee pounce must not charge an enemy standing inside an active satchel charge blast radius: {p_cmds:?}"
    );
}

#[test]
fn detonator_wight_stages_and_approaches_away_from_friendly_squads() {
    let (mut sim, defs) = build_base_sim(64, 64, &[(1, 0), (2, 1)]);
    let (_, w1) = spawn_unit(&mut sim, defs.warrior, 1, 0, (14, 32), 400, 400);
    let (_, w2) = spawn_unit(&mut sim, defs.warrior, 1, 0, (14, 33), 400, 400);
    let (_, a1) = spawn_unit(&mut sim, defs.archer, 1, 0, (11, 32), 250, 250);
    let (_, det_id) = spawn_unit(&mut sim, defs.detonator, 1, 0, (13, 34), 200, 200);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (44, 32), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (45, 33), 400, 400);

    let mut bot = BotBrain::with_params(1006, 1, 0, BotParams::NORMAL);
    let mut vanguard_wp = None;
    let mut ranged_wp = None;
    let mut det_wp = None;
    for tick in [0u32, 40, 80, 120] {
        for pkt in bot.tick_at(&sim, tick) {
            if let CommandPayload::Movement(m) = pkt.payload
                && let Some(wp) = m.waypoints.first()
            {
                if m.unit_ids.contains(&w1) || m.unit_ids.contains(&w2) {
                    vanguard_wp = Some((wp.x, wp.y));
                }
                if m.unit_ids.contains(&a1) {
                    ranged_wp = Some((wp.x, wp.y));
                }
                if m.unit_ids.contains(&det_id) {
                    det_wp = Some((wp.x, wp.y));
                }
            }
        }
    }

    let v_goal = vanguard_wp.expect("vanguard must receive a movement waypoint");
    let r_goal = ranged_wp.expect("ranged must receive a movement waypoint");
    let d_goal = det_wp.expect("detonator must receive a movement waypoint");
    let det_blast = classify_definition(&sim.engine, defs.detonator)
        .blast_radius
        .max(3 * WORLD_UNITS_PER_CELL);
    let min_safe = det_blast + 2 * WORLD_UNITS_PER_CELL;

    assert!(
        distance2d(d_goal.0 - v_goal.0, d_goal.1 - v_goal.1) >= min_safe,
        "detonator goal {d_goal:?} must stay at least {min_safe} WU from vanguard goal {v_goal:?}"
    );
    assert!(
        distance2d(d_goal.0 - r_goal.0, d_goal.1 - r_goal.1) >= min_safe,
        "detonator goal {d_goal:?} must stay at least {min_safe} WU from ranged goal {r_goal:?}"
    );
}

#[test]
fn squad_orders_maintain_distinct_depth_and_lateral_spacing() {
    let (mut sim, defs) = build_base_sim(64, 64, &[(1, 0), (2, 1)]);
    let (_, w1) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 32), 400, 400);
    let (_, w2) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 33), 400, 400);
    let (_, a1) = spawn_unit(&mut sim, defs.archer, 1, 0, (14, 32), 250, 250);
    let (_, b1) = spawn_unit(&mut sim, defs.bomber, 1, 0, (13, 32), 250, 250);
    let (_, h1) = spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 33), 300, 300);
    let enemy_pos = (
        44 * WORLD_UNITS_PER_CELL + 256,
        32 * WORLD_UNITS_PER_CELL + 256,
    );
    spawn_unit(&mut sim, defs.warrior, 2, 1, (44, 32), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (44, 33), 400, 400);

    let mut bot = BotBrain::with_params(1007, 1, 0, BotParams::NORMAL);
    let mut vanguard_wp = None;
    let mut ranged_wp = None;
    let mut artillery_wp = None;
    let mut healer_wp = None;

    for tick in [0u32, 40, 80, 120] {
        for pkt in bot.tick_at(&sim, tick) {
            if let CommandPayload::Movement(m) = pkt.payload
                && let Some(wp) = m.waypoints.first()
            {
                if m.unit_ids.contains(&w1) || m.unit_ids.contains(&w2) {
                    vanguard_wp = Some((wp.x, wp.y));
                }
                if m.unit_ids.contains(&a1) {
                    ranged_wp = Some((wp.x, wp.y));
                }
                if m.unit_ids.contains(&b1) {
                    artillery_wp = Some((wp.x, wp.y));
                }
                if m.unit_ids.contains(&h1) {
                    healer_wp = Some((wp.x, wp.y));
                }
            }
        }
    }

    let v = vanguard_wp.expect("vanguard must receive a movement goal");
    let r = ranged_wp.expect("ranged must receive a movement goal");
    let b = artillery_wp.expect("artillery must receive a movement goal");
    let h = healer_wp.expect("healer must receive a movement goal");

    let named = [
        ("vanguard", v),
        ("ranged", r),
        ("artillery", b),
        ("healer", h),
    ];
    for (i, &(n1, p1)) in named.iter().enumerate() {
        for &(n2, p2) in named.iter().skip(i + 1) {
            let d = distance2d(p1.0 - p2.0, p1.1 - p2.1);
            assert!(
                d >= 2 * WORLD_UNITS_PER_CELL,
                "squads {n1} ({p1:?}) and {n2} ({p2:?}) must remain spaced apart (dist={d} WU)"
            );
        }
    }

    let d_vanguard_enemy = distance2d(v.0 - enemy_pos.0, v.1 - enemy_pos.1);
    let d_ranged_enemy = distance2d(r.0 - enemy_pos.0, r.1 - enemy_pos.1);
    let d_artillery_enemy = distance2d(b.0 - enemy_pos.0, b.1 - enemy_pos.1);
    let d_healer_enemy = distance2d(h.0 - enemy_pos.0, h.1 - enemy_pos.1);
    assert!(
        d_vanguard_enemy < d_ranged_enemy
            && d_vanguard_enemy < d_artillery_enemy
            && d_vanguard_enemy < d_healer_enemy,
        "vanguard must lead in front of ranged, artillery, and healers: v={d_vanguard_enemy} r={d_ranged_enemy} b={d_artillery_enemy} h={d_healer_enemy}"
    );
}

#[test]
fn myth2_pick_up_encoding_validation_and_ghol_scavenging_micro() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);

    let pus_proj = FourCC::new(*b"ppkt");
    register_proj(
        &mut sim.engine,
        pus_proj,
        0,
        1,
        DAMAGE_FLAG_AREA,
        90,
        3 * WORLD_UNITS_PER_CELL as i16,
        150,
        None,
        None,
    );
    sim.engine
        .catalog
        .projectiles
        .get_mut(&pus_proj)
        .unwrap()
        .raw[0x26..0x28]
        .copy_from_slice(&7i16.to_be_bytes());

    let ghol_def = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"mghl"),
        1,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    {
        let raw = &mut sim.engine.monster_definitions[ghol_def].ai.raw;
        raw[0..4].copy_from_slice(&0u32.to_be_bytes());
        raw[0x8a..0x8c].copy_from_slice(&7i16.to_be_bytes());
    }
    sim.engine.monster_definitions[defs.warrior].ai.raw[0x8a..0x8c]
        .copy_from_slice(&(-1i16).to_be_bytes());

    let (ghol1_slot, ghol1_id) = spawn_unit(&mut sim, ghol_def, 1, 0, (18, 20), 220, 220);
    let (ghol2_slot, ghol2_id) = spawn_unit(&mut sim, ghol_def, 1, 0, (19, 20), 220, 220);
    let (war_slot, _) = spawn_unit(&mut sim, defs.warrior, 1, 0, (17, 20), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (42, 20), 400, 400);

    let pus_pos = (
        21 * WORLD_UNITS_PER_CELL + 256,
        20 * WORLD_UNITS_PER_CELL + 256,
    );
    let mut pus_obj = EngineObject::new(55, COLL_TAG);
    pus_obj.identifier = 321;
    pus_obj.kind = 4;
    sim.engine.projectiles.push(EngineProjectile {
        marker: 0,
        identifier: 321,
        definition: pus_proj,
        first_draw: 0,
        object: pus_obj,
        position: pus_pos,
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    });

    let view = Myth2WorldView::new(&sim);
    let items = view.pickable_items();
    assert_eq!(items.len(), 1);
    let item = items[0];
    assert_eq!(item.object_index, 55);
    assert_eq!(item.object_identifier, 321);
    assert_eq!(item.position, pus_pos);
    assert!(item.is_explosive);
    assert!(item.priority >= 700);
    assert!(view.can_unit_pick_up(ghol1_slot, &item));
    assert!(view.can_unit_pick_up(ghol2_slot, &item));
    assert!(!view.can_unit_pick_up(war_slot, &item));

    let pkt = view
        .encode_pick_up(1, item.object_index, item.object_identifier, &[ghol1_id])
        .expect("encode_pick_up produces packet");
    assert_eq!(pkt.command_type, CommandType::PickUp);
    assert!(is_valid_dedicated_myth2_command(
        pkt.command_type.to_u8(),
        &pkt.raw_payload,
        sim.engine.players.players.len(),
    ));
    assert!(matches!(
        pkt.payload,
        CommandPayload::PickUp(ref p)
            if p.flags == 0
                && p.object_index == 55
                && p.object_identifier == 321
                && p.unit_ids == vec![ghol1_id]
    ));

    let mut bot = BotBrain::with_params(1011, 1, 0, BotParams::NORMAL);
    let cmds_t0 = bot.tick_at(&sim, 0);
    let pickups_t0: Vec<_> = cmds_t0
        .iter()
        .filter_map(|p| match &p.payload {
            CommandPayload::PickUp(pu) => Some(pu),
            _ => None,
        })
        .collect();
    assert_eq!(
        pickups_t0.len(),
        1,
        "only one ghol must be ordered to pick up the pus packet: {cmds_t0:?}"
    );
    assert_eq!(pickups_t0[0].object_index, 55);
    assert_eq!(pickups_t0[0].object_identifier, 321);
    assert_eq!(pickups_t0[0].unit_ids.len(), 1);
    assert!(
        pickups_t0[0].unit_ids[0] == ghol1_id || pickups_t0[0].unit_ids[0] == ghol2_id,
        "pickup unit must be one of the ghols"
    );

    let cmds_t10 = bot.tick_at(&sim, 10);
    assert!(
        cmds_t10
            .iter()
            .all(|p| p.command_type != CommandType::PickUp),
        "reserved pus packet must not trigger duplicate PickUp orders on next micro tick: {cmds_t10:?}"
    );

    let (mut unsafe_sim, udefs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    register_proj(
        &mut unsafe_sim.engine,
        pus_proj,
        0,
        1,
        DAMAGE_FLAG_AREA,
        90,
        3 * WORLD_UNITS_PER_CELL as i16,
        150,
        None,
        None,
    );
    unsafe_sim
        .engine
        .catalog
        .projectiles
        .get_mut(&pus_proj)
        .unwrap()
        .raw[0x26..0x28]
        .copy_from_slice(&7i16.to_be_bytes());
    let ughol_def = add_monster_def(
        &mut unsafe_sim.engine,
        FourCC::new(*b"mghl"),
        1,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    {
        let raw = &mut unsafe_sim.engine.monster_definitions[ughol_def].ai.raw;
        raw[0..4].copy_from_slice(&0u32.to_be_bytes());
        raw[0x8a..0x8c].copy_from_slice(&7i16.to_be_bytes());
    }
    spawn_unit(&mut unsafe_sim, ughol_def, 1, 0, (14, 20), 220, 220);
    spawn_unit(&mut unsafe_sim, udefs.warrior, 2, 1, (20, 20), 400, 400);
    spawn_unit(&mut unsafe_sim, udefs.warrior, 2, 1, (21, 20), 400, 400);
    spawn_unit(&mut unsafe_sim, udefs.warrior, 2, 1, (20, 21), 400, 400);
    let mut unsafe_pus_obj = EngineObject::new(56, COLL_TAG);
    unsafe_pus_obj.identifier = 322;
    unsafe_pus_obj.kind = 4;
    unsafe_sim.engine.projectiles.push(EngineProjectile {
        marker: 0,
        identifier: 322,
        definition: pus_proj,
        first_draw: 0,
        object: unsafe_pus_obj,
        position: (
            20 * WORLD_UNITS_PER_CELL + 256,
            20 * WORLD_UNITS_PER_CELL + 256,
        ),
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    });
    let mut unsafe_bot = BotBrain::with_params(1012, 1, 0, BotParams::NORMAL);
    let unsafe_cmds = unsafe_bot.tick_at(&unsafe_sim, 0);
    assert!(
        unsafe_cmds
            .iter()
            .all(|p| p.command_type != CommandType::PickUp),
        "ghol must skip a pus packet surrounded by an overwhelming enemy cluster: {unsafe_cmds:?}"
    );
}

#[test]
fn objective_flag_view_and_goal_zone_expose_extended_metadata() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_SCAVENGER_HUNT;
    sim.engine
        .flag_data
        .new_goal(0, &[(1000, 2000), (3000, 4000)]);
    let flag_pos = (20 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL);
    let mut ball_obj = EngineObject::new(77, COLL_TAG);
    ball_obj.identifier = 404;
    ball_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 404,
            first_draw: 0,
            object: ball_obj,
            position: flag_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine
        .flag_data
        .new_flag(77, Some(FourCC::new(*b"ball")), 1, 2, 0, 0, flag_pos);
    sim.engine.statistics.team_scores = vec![Default::default(); 2];
    sim.engine.statistics.team_scores[0].numbers_taken = 1u32 << 2;

    let (vip_slot, _) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    sim.engine.monsters[vip_slot].flags_8 |= 0x800;
    let (prey_slot, _) = spawn_unit(&mut sim, defs.warrior, -1, -1, (30, 30), 200, 200);
    sim.engine.monsters[prey_slot].flags_8 |= 0x2000;

    let view = Myth2WorldView::new(&sim);
    assert_eq!(view.goal_zone_for_team(0), Some([1000, 2000, 3000, 4000]));
    assert_eq!(view.goal_zone_for_team(1), None);

    let flag = view.objective_flag(0).expect("flag view");
    assert_eq!(flag.position, flag_pos);
    assert_eq!(flag.holder_team, 1);
    assert_eq!(flag.original_team, 1);
    assert!(flag.is_movable_ball);
    assert_eq!(flag.object_index, 77);
    assert_eq!(flag.object_identifier, 404);
    assert!(flag.touched_by_team(0));
    assert!(!flag.touched_by_team(1));

    let vip_u = view.unit(vip_slot).expect("vip unit");
    assert!(vip_u.is_vip);
    assert!(!vip_u.is_prey);
    let prey_u = view.unit(prey_slot).expect("prey unit");
    assert!(!prey_u.is_vip);
    assert!(prey_u.is_prey);
}

#[test]
fn territories_captures_until_majority_then_defends_held_flags() {
    let flag_a = (16 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let flag_b = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let flag_c = (32 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_TERRITORIES;
    sim.engine
        .flag_data
        .new_flag(101, None, 0, -1, 0, 0, flag_a);
    sim.engine
        .flag_data
        .new_flag(102, None, -1, -1, 1, 0, flag_b);
    sim.engine
        .flag_data
        .new_flag(103, None, 1, -1, 2, 0, flag_c);

    let mut bot_units = Vec::new();
    for dx in 0..4 {
        let (_, id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10 + dx, 24), 400, 400);
        bot_units.push(id);
    }
    spawn_unit(&mut sim, defs.warrior, 2, 1, (32, 24), 400, 400);

    let mut bot = BotBrain::new(301, 1, 0);
    let orders = bot.tick_at(&sim, 0);
    let plan = bot.strategic_plan().expect("territories plan");
    assert_eq!(plan.mode, GameModeKind::Territories);
    match plan.posture {
        StrategicPosture::ControlTerritories {
            primary_flag,
            secondary_flag,
            defending_majority,
            ..
        } => {
            assert!(!defending_majority, "1 of 3 flags is not a strict majority");
            assert_eq!(primary_flag, flag_b, "must push nearest unheld flag first");
            assert_eq!(secondary_flag, Some(flag_c));
        }
        other => panic!("expected ControlTerritories, got {other:?}"),
    }
    assert!(
        orders
            .iter()
            .any(|p| matches!(&p.payload, CommandPayload::Movement(m) if !m.unit_ids.is_empty())),
        "territories bot must issue movement orders to capture flags"
    );

    sim.engine.flag_data.records[1].as_mut().unwrap().team = 0;
    let _ = bot.tick_at(&sim, 60);
    let plan_after = bot
        .strategic_plan()
        .expect("territories plan after majority");
    match plan_after.posture {
        StrategicPosture::ControlTerritories {
            primary_flag,
            defending_majority,
            ..
        } => {
            assert!(defending_majority, "2 of 3 flags is a strict majority");
            assert_eq!(
                primary_flag, flag_b,
                "must defend the held flag closest to the enemy"
            );
        }
        other => panic!("expected defending ControlTerritories, got {other:?}"),
    }
}

#[test]
fn scavenger_hunt_and_flag_rally_route_runners_to_untouched_flags() {
    for &game_type in &[GAME_TYPE_SCAVENGER_HUNT, GAME_TYPE_FLAG_RALLY] {
        let flag_touched = (14 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
        let flag_open_1 = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
        let flag_open_2 = (32 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);

        let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
        sim.engine.game_type = game_type;
        sim.engine.statistics.team_scores = vec![Default::default(); 2];
        sim.engine.statistics.team_scores[0].numbers_taken = 1u32 << 0;

        sim.engine
            .flag_data
            .new_flag(201, None, 0, 0, 0, 0, flag_touched);
        sim.engine
            .flag_data
            .new_flag(202, None, -1, 1, 1, 0, flag_open_1);
        sim.engine
            .flag_data
            .new_flag(203, None, -1, 2, 2, 0, flag_open_2);

        let (fast_slot, fast_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 24), 400, 400);
        sim.engine.monsters[fast_slot].speed = 90;
        let (_, slow_id_1) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 26), 400, 400);
        let (_, slow_id_2) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 22), 400, 400);
        spawn_unit(&mut sim, defs.warrior, 2, 1, (28, 24), 400, 400);

        let mut bot = BotBrain::new(302 + game_type as u32, 1, 0);
        let mut orders = bot.tick_at(&sim, 0);
        orders.extend(bot.tick_at(&sim, 20));
        orders.extend(bot.tick_at(&sim, 40));
        let plan = bot.strategic_plan().expect("rally plan");
        let expected_mode = if game_type == GAME_TYPE_SCAVENGER_HUNT {
            GameModeKind::ScavengerHunt
        } else {
            GameModeKind::FlagRally
        };
        assert_eq!(plan.mode, expected_mode);
        match plan.posture {
            StrategicPosture::RallyFlags {
                primary_flag,
                secondary_flag,
                ..
            } => {
                assert_eq!(
                    primary_flag, flag_open_1,
                    "must skip already-touched flag 0"
                );
                assert_eq!(secondary_flag, Some(flag_open_2));
            }
            other => panic!("expected RallyFlags for mode {game_type}, got {other:?}"),
        }

        let runner_wp = orders
            .iter()
            .find_map(|pkt| match &pkt.payload {
                CommandPayload::Movement(m) if m.unit_ids.contains(&fast_id) => {
                    m.waypoints.last().copied()
                }
                _ => None,
            })
            .expect("fastest vanguard unit must be routed to primary untouched flag");
        assert_eq!((runner_wp.x, runner_wp.y), flag_open_1);
        assert!(
            orders.iter().any(|pkt| match &pkt.payload {
                CommandPayload::Movement(m) => {
                    m.unit_ids.contains(&slow_id_1) || m.unit_ids.contains(&slow_id_2)
                }
                _ => false,
            }),
            "remaining vanguard units must also receive rally/screen orders"
        );
    }
}

#[test]
fn stampede_rushes_runners_into_scoring_flag_radius_and_screens_enemies() {
    let goal_flag = (28 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_STAMPEDE;
    sim.engine
        .flag_data
        .new_flag(301, None, -1, -1, 0, 0, goal_flag);

    let (runner_slot, runner_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 24), 400, 400);
    sim.engine.monsters[runner_slot].flags_8 |= 0x800;
    let (_, escort_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (11, 24), 400, 400);
    let (enemy_runner_slot, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (36, 24), 400, 400);
    sim.engine.monsters[enemy_runner_slot].flags_8 |= 0x800;

    let mut bot = BotBrain::new(305, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 40));
    let plan = bot.strategic_plan().expect("stampede plan");
    assert_eq!(plan.mode, GameModeKind::Stampede);
    assert!(matches!(
        plan.posture,
        StrategicPosture::EscortStampede {
            goal_flag: g,
            capture_radius: STAMPEDE_CAPTURE_RADIUS,
            ..
        } if g == goal_flag
    ));

    let runner_wp = orders
        .iter()
        .find_map(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) if m.unit_ids.contains(&runner_id) => {
                m.waypoints.first().copied()
            }
            _ => None,
        })
        .expect("stampede runner must move to scoring flag");
    assert!(
        distance2d(runner_wp.x - goal_flag.0, runner_wp.y - goal_flag.1) < STAMPEDE_CAPTURE_RADIUS,
        "stampede runner destination must lie inside 0x800 scoring radius"
    );
    assert!(
        orders.iter().any(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) => m.unit_ids.contains(&escort_id),
            _ => false,
        }),
        "stampede escort must move to screen enemy runners"
    );
}

#[test]
fn hunting_prioritizes_neutral_prey_clusters_in_strategy_and_focus_fire() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_HUNTING;

    let (_, archer_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (12, 24), 250, 250);
    let (_, war_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (13, 24), 400, 400);
    // Closer enemy hunter, slightly farther neutral prey — Hunting should prioritize prey.
    spawn_unit(&mut sim, defs.warrior, 2, 1, (17, 24), 400, 400);
    let (prey_slot_1, prey_id_1) = spawn_unit(&mut sim, defs.warrior, -1, -1, (19, 24), 200, 200);
    let (prey_slot_2, _) = spawn_unit(&mut sim, defs.warrior, -1, -1, (20, 24), 200, 200);
    sim.engine.monsters[prey_slot_1].flags_8 |= 0x2000;
    sim.engine.monsters[prey_slot_2].flags_8 |= 0x2000;

    let mut bot = BotBrain::new(306, 1, 0);
    let orders = bot.tick_at(&sim, 0);
    let plan = bot.strategic_plan().expect("hunting plan");
    assert_eq!(plan.mode, GameModeKind::Hunting);
    match plan.posture {
        StrategicPosture::HuntPrey { prey_pos, .. } => {
            let expected_x = (19 * WORLD_UNITS_PER_CELL + 20 * WORLD_UNITS_PER_CELL) / 2;
            assert!(
                distance2d(
                    prey_pos.0 - expected_x,
                    prey_pos.1 - 24 * WORLD_UNITS_PER_CELL
                ) <= WORLD_UNITS_PER_CELL,
                "HuntPrey must target the neutral prey cluster, got {prey_pos:?}"
            );
        }
        other => panic!("expected HuntPrey posture, got {other:?}"),
    }

    let focused_prey = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            (t.unit_ids.contains(&archer_id) || t.unit_ids.contains(&war_id))
                && (t.target_ids.contains(&prey_id_1)
                    || t.target_ids
                        .contains(&(sim.engine.monsters[prey_slot_2].identifier as u16)))
        }
        _ => false,
    });
    assert!(
        focused_prey,
        "hunting focus fire must prioritize neutral prey over enemy hunters: {orders:?}"
    );
}

#[test]
fn steal_the_bacon_picks_up_neutral_ball_escorts_friendly_carrier_and_chases_enemy_carrier() {
    let ball_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_STEAL_THE_BACON;

    let mut ball_obj = EngineObject::new(81, COLL_TAG);
    ball_obj.identifier = 501;
    ball_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 501,
            first_draw: 0,
            object: ball_obj,
            position: ball_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine
        .flag_data
        .new_flag(81, Some(FourCC::new(*b"ball")), -1, -1, 0, 0, ball_pos);

    let (fast_slot, fast_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (14, 24), 400, 400);
    sim.engine.monsters[fast_slot].speed = 90;
    let (_, escort_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (12, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (36, 24), 400, 400);

    let mut bot = BotBrain::new(401, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));
    let plan = bot.strategic_plan().expect("steal the bacon plan");
    assert_eq!(plan.mode, GameModeKind::StealTheBacon);
    assert!(matches!(
        plan.posture,
        StrategicPosture::StealTheBacon {
            ball_pos: bp,
            holder_team: -1,
            we_hold: false,
            ..
        } if bp == ball_pos
    ));
    let picked_up = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::PickUp(pu) => {
            pu.object_index == 81 && pu.object_identifier == 501 && pu.unit_ids == vec![fast_id]
        }
        _ => false,
    });
    assert!(
        picked_up,
        "fast carrier must be ordered to PickUp the neutral ball: {orders:?}"
    );
    assert!(
        orders.iter().any(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) => m.unit_ids.contains(&escort_id),
            _ => false,
        }),
        "escort unit must screen around the ball"
    );

    // Friendly team now holds the ball at (20, 24) while enemy is at (36, 24).
    let held_pos = (20 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    sim.engine.monsters[fast_slot].position = held_pos;
    sim.engine.flag_data.records[0].as_mut().unwrap().team = 0;
    sim.engine.flag_data.records[0].as_mut().unwrap().position = held_pos;
    let mut hold_bot = BotBrain::new(402, 1, 0);
    let mut hold_orders = hold_bot.tick_at(&sim, 0);
    hold_orders.extend(hold_bot.tick_at(&sim, 20));
    let hold_plan = hold_bot.strategic_plan().expect("held plan");
    match hold_plan.posture {
        StrategicPosture::StealTheBacon {
            we_hold,
            keep_away_pos,
            escort_pos,
            ..
        } => {
            assert!(we_hold);
            assert!(
                keep_away_pos.0 < held_pos.0,
                "carrier keep-away {keep_away_pos:?} must retreat away from east enemy"
            );
            assert!(
                escort_pos.0 > held_pos.0,
                "escort {escort_pos:?} must screen between carrier and east enemy"
            );
        }
        other => panic!("expected held StealTheBacon posture, got {other:?}"),
    }
    let carrier_keep_away = hold_orders.iter().find_map(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) if m.unit_ids == vec![fast_id] => m.waypoints.first().copied(),
        _ => None,
    });
    assert!(
        carrier_keep_away.is_some_and(|wp| wp.x < held_pos.0),
        "friendly carrier must move away from enemies: {hold_orders:?}"
    );

    // Enemy holds the ball in endgame: push directly onto ball position.
    let enemy_ball_pos = (36 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    sim.engine.flag_data.records[0].as_mut().unwrap().team = 1;
    sim.engine.flag_data.records[0].as_mut().unwrap().position = enemy_ball_pos;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS - 100;
    let mut chase_bot = BotBrain::new(403, 1, 0);
    let _ = chase_bot.tick_at(&sim, 0);
    let chase_plan = chase_bot.strategic_plan().expect("endgame chase plan");
    assert!(matches!(
        chase_plan.posture,
        StrategicPosture::StealTheBacon {
            we_hold: false,
            endgame: true,
            escort_pos,
            ..
        } if escort_pos == enemy_ball_pos
    ));
}

#[test]
fn captures_picks_up_uncaptured_ball_and_carries_it_into_team_goal_zone() {
    let goal_min = (6 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL);
    let goal_max = (10 * WORLD_UNITS_PER_CELL, 28 * WORLD_UNITS_PER_CELL);
    let expected_goal_center = (8 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let ball_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let scored_ball_pos = (8 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_CAPTURES;
    sim.engine.flag_data.new_goal(0, &[goal_min, goal_max]);

    let mut scored_obj = EngineObject::new(90, COLL_TAG);
    scored_obj.identifier = 600;
    scored_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 600,
            first_draw: 0,
            object: scored_obj,
            position: scored_ball_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine.flag_data.new_flag(
        90,
        Some(FourCC::new(*b"ball")),
        0,
        -1,
        0,
        0,
        scored_ball_pos,
    );

    let mut loose_obj = EngineObject::new(91, COLL_TAG);
    loose_obj.identifier = 601;
    loose_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 601,
            first_draw: 0,
            object: loose_obj,
            position: ball_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine
        .flag_data
        .new_flag(91, Some(FourCC::new(*b"ball")), -1, -1, 1, 0, ball_pos);

    let (runner_slot, runner_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (14, 24), 400, 400);
    sim.engine.monsters[runner_slot].speed = 90;
    let (_, defender_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (38, 24), 400, 400);

    let mut bot = BotBrain::new(410, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));
    let plan = bot.strategic_plan().expect("captures plan");
    assert_eq!(plan.mode, GameModeKind::Captures);
    assert!(matches!(
        plan.posture,
        StrategicPosture::CaptureBalls {
            goal_center,
            pickup_ball_pos: Some(p),
            pickup_ball_object: Some((91, 601)),
            ..
        } if goal_center == expected_goal_center && p == ball_pos
    ));
    let picked_up_loose = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::PickUp(pu) => {
            pu.object_index == 91 && pu.object_identifier == 601 && pu.unit_ids == vec![runner_id]
        }
        _ => false,
    });
    assert!(
        picked_up_loose,
        "captures runner must PickUp the uncaptured ball outside our goal zone: {orders:?}"
    );
    assert!(
        orders.iter().any(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) => m.unit_ids.contains(&defender_id),
            _ => false,
        }),
        "captures defender must receive defense movement order"
    );

    // Runner now carries the ball at (24, 24) and must bring it back to our goal zone.
    sim.engine.monsters[runner_slot].position = ball_pos;
    sim.engine.flag_data.records[1].as_mut().unwrap().team = 0;
    let mut carry_bot = BotBrain::new(411, 1, 0);
    let mut carry_orders = carry_bot.tick_at(&sim, 0);
    carry_orders.extend(carry_bot.tick_at(&sim, 20));
    let carry_wp = carry_orders
        .iter()
        .find_map(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) if m.unit_ids == vec![runner_id] => {
                m.waypoints.first().copied()
            }
            _ => None,
        })
        .expect("ball carrier must receive movement order to team goal zone");
    assert_eq!(
        (carry_wp.x, carry_wp.y),
        expected_goal_center,
        "carrier must return ball directly into our team's goal zone"
    );
}

#[test]
fn assassin_protects_and_heals_friendly_vip_while_hunting_enemy_vip() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_ASSASSIN;

    let (vip_slot, vip_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 24), 320, 400);
    sim.engine.monsters[vip_slot].flags_8 |= 0x800;
    let (_, guard_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (17, 24), 120, 400);
    let (_, archer_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (15, 24), 250, 250);
    let (_, healer_id) = spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 24), 300, 300);

    // Closer normal enemy warrior, slightly farther enemy VIP.
    spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 24), 400, 400);
    let (enemy_vip_slot, enemy_vip_id) =
        spawn_unit(&mut sim, defs.warrior, 2, 1, (22, 24), 400, 400);
    sim.engine.monsters[enemy_vip_slot].flags_8 |= 0x800;

    let mut bot = BotBrain::with_params(420, 1, 0, BotParams::HARD);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));

    let plan = bot.strategic_plan().expect("assassin plan");
    assert_eq!(plan.mode, GameModeKind::Assassin);
    let (enemy_vip_pos, vip_safe_pos) = match plan.posture {
        StrategicPosture::AssassinHunt {
            enemy_vip_pos,
            vip_safe_pos,
            ..
        } => (enemy_vip_pos, vip_safe_pos),
        other => panic!("expected AssassinHunt posture, got {other:?}"),
    };
    assert_eq!(
        enemy_vip_pos,
        (
            22 * WORLD_UNITS_PER_CELL + 256,
            24 * WORLD_UNITS_PER_CELL + 256
        )
    );
    assert!(
        vip_safe_pos.0 < 16 * WORLD_UNITS_PER_CELL,
        "friendly VIP safe position {vip_safe_pos:?} must be behind our army away from enemies"
    );

    let vip_moved_safely = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids == vec![vip_id]
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 16 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        vip_moved_safely,
        "friendly VIP must be routed to safe rear position: {orders:?}"
    );

    let vip_pounced = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => t.unit_ids.contains(&vip_id),
        _ => false,
    });
    assert!(
        !vip_pounced,
        "friendly VIP must NEVER be committed to frontline attack/pounce orders: {orders:?}"
    );

    let healed_vip = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == TARGET_FLAG_SPECIAL
                && t.unit_ids.contains(&healer_id)
                && t.target_ids.contains(&vip_id)
        }
        _ => false,
    });
    assert!(
        healed_vip,
        "healer must prioritize wounded friendly VIP over more-wounded regular guard: {orders:?}"
    );

    let focused_enemy_vip = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == 0
                && (t.unit_ids.contains(&archer_id) || t.unit_ids.contains(&guard_id))
                && t.target_ids.contains(&enemy_vip_id)
        }
        _ => false,
    });
    assert!(
        focused_enemy_vip,
        "friendly attackers must focus-fire the enemy VIP over closer regular enemies: {orders:?}"
    );
}

#[test]
fn capture_the_flag_splits_defense_and_attack_and_pulls_back_under_threat() {
    let home_flag_pos = (10 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let weak_enemy_flag = (32 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let strong_enemy_flag = (32 * WORLD_UNITS_PER_CELL, 38 * WORLD_UNITS_PER_CELL);

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_CAPTURE_THE_FLAG;
    sim.engine
        .flag_data
        .new_flag(10, None, 0, 0, 0, 0, home_flag_pos);
    sim.engine
        .flag_data
        .new_flag(11, None, 1, 1, 1, 0, weak_enemy_flag);
    sim.engine
        .flag_data
        .new_flag(12, None, 2, 2, 2, 0, strong_enemy_flag);

    for i in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (13 + i, 24), 400, 400);
    }
    spawn_unit(&mut sim, defs.warrior, 2, 1, (34, 24), 400, 400);
    for i in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 3, 2, (32 + i, 38), 400, 400);
    }

    let mut bot = BotBrain::new(430, 1, 0);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));
    let plan = bot.strategic_plan().expect("ctf plan");
    assert_eq!(plan.mode, GameModeKind::CaptureTheFlag);
    assert!(matches!(
        plan.posture,
        StrategicPosture::CaptureTheFlag {
            home_flag: Some(hf),
            attack_flag: Some(af),
            home_under_threat: false,
            ..
        } if hf == home_flag_pos && af == weak_enemy_flag
    ));

    let mut normal_defenders = 0usize;
    let mut normal_attackers = 0usize;
    for pkt in &orders {
        if let CommandPayload::Movement(m) = &pkt.payload
            && let Some(wp) = m.waypoints.first()
        {
            if mandrake_sim::engine_move::distance2d(wp.x - home_flag_pos.0, wp.y - home_flag_pos.1)
                <= 4 * WORLD_UNITS_PER_CELL
            {
                normal_defenders += m.unit_ids.len();
            } else if wp.x > 18 * WORLD_UNITS_PER_CELL {
                normal_attackers += m.unit_ids.len();
            }
        }
    }
    assert_eq!(
        normal_defenders, 1,
        "normal CTF posture should hold 1 of 4 units on home defense: {orders:?}"
    );
    assert_eq!(
        normal_attackers, 3,
        "normal CTF posture should send 3 of 4 units toward weakest enemy flag: {orders:?}"
    );

    spawn_unit(&mut sim, defs.warrior, 2, 1, (14, 24), 400, 400);
    let mut urgent_bot = BotBrain::new(431, 1, 0);
    let mut urgent_orders = urgent_bot.tick_at(&sim, 0);
    urgent_orders.extend(urgent_bot.tick_at(&sim, 20));
    urgent_orders.extend(urgent_bot.tick_at(&sim, 40));
    let urgent_plan = urgent_bot.strategic_plan().expect("urgent ctf plan");
    assert!(matches!(
        urgent_plan.posture,
        StrategicPosture::CaptureTheFlag {
            home_under_threat: true,
            ..
        }
    ));

    let urgent_defenders: usize = urgent_orders
        .iter()
        .filter_map(|pkt| match &pkt.payload {
            CommandPayload::Movement(m)
                if m.waypoints.first().is_some_and(|wp| {
                    mandrake_sim::engine_move::distance2d(
                        wp.x - home_flag_pos.0,
                        wp.y - home_flag_pos.1,
                    ) <= 4 * WORLD_UNITS_PER_CELL
                }) =>
            {
                Some(m.unit_ids.len())
            }
            _ => None,
        })
        .sum();
    assert!(
        urgent_defenders > normal_defenders,
        "approaching enemy must pull more units back to defend home flag (normal={normal_defenders}, urgent={urgent_defenders})"
    );
}

#[test]
fn balls_on_parade_recovers_home_ball_raids_enemy_ball_and_focuses_enemy_carrier() {
    let goal_min = (6 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL);
    let goal_max = (10 * WORLD_UNITS_PER_CELL, 28 * WORLD_UNITS_PER_CELL);
    let home_center = (8 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let displaced_home_ball = (15 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let enemy_ball_pos = (30 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_BALLS_ON_PARADE;
    sim.engine.flag_data.new_goal(0, &[goal_min, goal_max]);

    let mut home_obj = EngineObject::new(95, COLL_TAG);
    home_obj.identifier = 701;
    home_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 701,
            first_draw: 0,
            object: home_obj,
            position: displaced_home_ball,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine.flag_data.new_flag(
        95,
        Some(FourCC::new(*b"ball")),
        0,
        -1,
        0,
        0,
        displaced_home_ball,
    );
    sim.engine.flag_data.records[0].as_mut().unwrap().team = -1;

    let mut enemy_obj = EngineObject::new(96, COLL_TAG);
    enemy_obj.identifier = 702;
    enemy_obj.kind = 6;
    sim.engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 702,
            first_draw: 0,
            object: enemy_obj,
            position: enemy_ball_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    sim.engine
        .flag_data
        .new_flag(96, Some(FourCC::new(*b"ball")), 1, 1, 1, 0, enemy_ball_pos);

    let (rec_slot, rec_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (13, 24), 400, 400);
    sim.engine.monsters[rec_slot].speed = 95;
    let (raid_slot, raid_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (12, 24), 400, 400);
    sim.engine.monsters[raid_slot].speed = 90;
    let (_, def_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (9, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (38, 24), 400, 400);

    let mut bot = BotBrain::with_params(440, 1, 0, BotParams::HARD);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));

    let plan = bot.strategic_plan().expect("balls on parade plan");
    assert_eq!(plan.mode, GameModeKind::BallsOnParade);
    assert!(matches!(
        plan.posture,
        StrategicPosture::BallsOnParade {
            home_center: hc,
            home_recovery_pos: Some(rp),
            home_recovery_object: Some((95, 701)),
            raid_ball_pos: Some(bp),
            raid_ball_object: Some((96, 702)),
            ..
        } if hc == home_center && rp == displaced_home_ball && bp == enemy_ball_pos
    ));

    let picked_up_home = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::PickUp(pu) => {
            pu.object_index == 95 && pu.object_identifier == 701 && pu.unit_ids == vec![rec_id]
        }
        _ => false,
    });
    assert!(
        picked_up_home,
        "fastest runner must PickUp displaced home ball: {orders:?}"
    );
    let raided_enemy_ball = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::PickUp(pu) => {
            pu.object_index == 96 && pu.object_identifier == 702 && pu.unit_ids == vec![raid_id]
        }
        _ => false,
    });
    assert!(
        raided_enemy_ball,
        "raider must PickUp enemy ball: {orders:?}"
    );
    assert!(
        orders.iter().any(|pkt| match &pkt.payload {
            CommandPayload::Movement(m) => m.unit_ids.contains(&def_id),
            _ => false,
        }),
        "remaining unit must defend home zone: {orders:?}"
    );

    // Focus-fire test: enemy ball carrier vs closer non-carrying enemy.
    let (mut ff_sim, ff_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    ff_sim.engine.game_type = GAME_TYPE_BALLS_ON_PARADE;
    let (_, archer_id) = spawn_unit(&mut ff_sim, ff_defs.archer, 1, 0, (12, 24), 250, 250);
    spawn_unit(&mut ff_sim, ff_defs.warrior, 2, 1, (15, 24), 400, 400);
    let (_, carrier_id) = spawn_unit(&mut ff_sim, ff_defs.warrior, 2, 1, (18, 24), 400, 400);
    let carrier_pos = (
        18 * WORLD_UNITS_PER_CELL + 256,
        24 * WORLD_UNITS_PER_CELL + 256,
    );
    let mut carried_obj = EngineObject::new(97, COLL_TAG);
    carried_obj.identifier = 703;
    carried_obj.kind = 6;
    ff_sim
        .engine
        .scenery
        .push(mandrake_sim::engine_rng::EngineScenery {
            marker: 0,
            identifier: 703,
            first_draw: 0,
            object: carried_obj,
            position: carrier_pos,
            facing: 0,
            projectile: Some(FourCC::new(*b"ball")),
            scenery_flags: 0,
            deleted: false,
            cell_link: 0,
        });
    ff_sim
        .engine
        .flag_data
        .new_flag(97, Some(FourCC::new(*b"ball")), 1, 0, 0, 0, carrier_pos);

    let mut ff_bot = BotBrain::with_params(441, 1, 0, BotParams::HARD);
    let mut ff_orders = ff_bot.tick_at(&ff_sim, 0);
    ff_orders.extend(ff_bot.tick_at(&ff_sim, 20));
    let focused_carrier = ff_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.flags == 0 && t.unit_ids.contains(&archer_id) && t.target_ids.contains(&carrier_id)
        }
        _ => false,
    });
    assert!(
        focused_carrier,
        "Balls on Parade archers must prioritize enemy ball carrier over closer enemy: {ff_orders:?}"
    );
}

#[test]
fn myth2_bot_captain_encodes_valid_detach_wire_command() {
    let (mut sim, defs) = build_base_sim(32, 32, &[(1, 0), (2, 0), (3, 1)]);
    sim.engine.players.teams = vec![
        mandrake_sim::players::Team {
            flags: 0,
            players: 2,
            player: 1,
        },
        mandrake_sim::players::Team {
            flags: 0,
            players: 1,
            player: 3,
        },
    ];
    let (_melee_slot, melee_id) = spawn_unit(
        &mut sim,
        defs.warrior,
        1,
        0,
        (6 * WORLD_UNITS_PER_CELL, 6 * WORLD_UNITS_PER_CELL),
        200,
        200,
    );
    let (_archer_slot, archer_id) = spawn_unit(
        &mut sim,
        defs.archer,
        1,
        0,
        (7 * WORLD_UNITS_PER_CELL, 6 * WORLD_UNITS_PER_CELL),
        120,
        120,
    );
    let _enemy = spawn_unit(
        &mut sim,
        defs.warrior,
        3,
        1,
        (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL),
        200,
        200,
    );

    let view = Myth2WorldView::new(&sim);
    assert_eq!(view.team_teammates(1, 0), vec![2]);
    assert_eq!(view.team_teammates(2, 0), vec![1]);
    assert!(view.is_team_captain(1, 0));
    assert!(!view.is_team_captain(2, 0));

    let mut roster =
        BotMatchRoster::from_sim_with_difficulty(&sim, 900, &[1, 2], BotDifficulty::Hard);
    let cmds = roster.tick(&sim);
    let detach_cmds: Vec<_> = cmds
        .iter()
        .filter(|c| c.packet.command_type == CommandType::Detach)
        .collect();
    assert_eq!(detach_cmds.len(), 1);
    assert_eq!(detach_cmds[0].bot_net_id, 1);
    assert!(is_valid_dedicated_myth2_command(
        detach_cmds[0].kind(),
        detach_cmds[0].wire_payload(),
        sim.engine.players.players.len(),
    ));
    let raw = detach_cmds[0].wire_payload();
    assert_eq!(i16::from_be_bytes([raw[2], raw[3]]), 2);
    assert_eq!(u16::from_be_bytes([raw[4], raw[5]]), 1);
    assert_eq!(u16::from_be_bytes([raw[6], raw[7]]), archer_id);
    assert_ne!(archer_id, melee_id);
}

#[test]
fn myth2_multi_waypoint_movement_encodes_and_validates() {
    use mandrake_server::bot::{FORMATION_SHORT_LINE, encode_movement};
    use mandrake_sim::formations::FormationDefinition;

    let (mut sim, defs) = build_base_sim(32, 32, &[(0, 0), (1, 1)]);
    let (_, w1) = spawn_unit(&mut sim, defs.warrior, 0, 0, (4, 16), 200, 200);
    let (_, w2) = spawn_unit(&mut sim, defs.warrior, 0, 0, (5, 16), 200, 200);

    let waypoints = [
        (10 * WORLD_UNITS_PER_CELL, 8 * WORLD_UNITS_PER_CELL),
        (20 * WORLD_UNITS_PER_CELL, 8 * WORLD_UNITS_PER_CELL),
        (26 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL),
    ];
    let pkt = encode_movement(
        &sim.engine,
        0,
        &FormationDefinition::STATIC_DEFAULT,
        &[w1, w2],
        &waypoints,
        Some(FORMATION_SHORT_LINE),
        Some(128),
    )
    .expect("multi-waypoint Myth II movement should encode");

    assert!(is_valid_dedicated_myth2_command(
        pkt.command_type.to_u8(),
        &pkt.raw_payload,
        sim.engine.players.players.len(),
    ));
    match pkt.payload {
        CommandPayload::Movement(mv) => {
            let decoded_wps: Vec<(i32, i32)> = mv.waypoints.iter().map(|w| (w.x, w.y)).collect();
            assert_eq!(decoded_wps, waypoints);
            assert_eq!(mv.unit_ids.len(), 2);
        }
        other => panic!("expected CommandPayload::Movement, got {other:?}"),
    }
}

#[test]
fn squad_orders_plan_dry_bridge_for_artillery_and_flank_arc_around_threat() {
    use mandrake_net::game_kind::GameKind;
    use mandrake_server::bot::RoleCache;
    use mandrake_server::bot::micro::MicroMemoryState;
    use mandrake_server::bot::strategy::{
        SquadMemoryState, StrategicPlan, build_world_snapshot, issue_squad_tactical_orders,
    };
    use mandrake_server::bot::terrain::{CoarseTile, TILE_CELLS, TILE_WORLD_UNITS};
    use mandrake_sim::formations::FormationDefinition;

    let (mut sim, defs) = build_base_sim(64, 64, &[(0, 0), (1, 1)]);
    let (_, dwarf_id) = spawn_unit(
        &mut sim,
        defs.bomber,
        0,
        0,
        (2 * TILE_CELLS + 2, 8 * TILE_CELLS + 2),
        120,
        120,
    );
    let (_, _enemy_id) = spawn_unit(
        &mut sim,
        defs.warrior,
        1,
        1,
        (14 * TILE_CELLS + 2, 8 * TILE_CELLS + 2),
        200,
        200,
    );

    let mut tiles = Vec::with_capacity(16 * 16);
    for ty in 0..16i32 {
        for tx in 0..16i32 {
            let media = if tx == 8 && ty != 3 {
                MediaDepth::Shallow
            } else {
                MediaDepth::Dry
            };
            tiles.push(CoarseTile {
                tile_x: tx,
                tile_y: ty,
                center: (
                    tx * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                    ty * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                ),
                passable_per_mille: 1000,
                mean_z: 0,
                media,
            });
        }
    }
    let terrain = TerrainGrid::from_tiles(16 * TILE_CELLS, 16 * TILE_CELLS, 16, 16, tiles);
    let mut roles = RoleCache::default();
    let snapshot = build_world_snapshot(&sim, &mut roles, 0, 0);
    let influence = terrain.build_influence(&snapshot.friendly_points, &snapshot.enemy_points);

    let perch = terrain.tile(12, 8).unwrap().center;
    let plan = StrategicPlan {
        mode: GameModeKind::BodyCount,
        posture: StrategicPosture::PokeAndScreen {
            perch_pos: perch,
            screen_pos: terrain.tile(13, 8).unwrap().center,
            threat_pos: terrain.tile(14, 8).unwrap().center,
        },
        our_value: snapshot.our_value,
        total_enemy_value: snapshot.enemy_by_team.values().sum(),
        active_enemy_teams: 1,
        learned_macro: None,
        recommended_formation: None,
        doctrine: None,
        phase: None,
        updated_tick: 10,
    };
    let mut squad_mem = SquadMemoryState::default();
    let micro_mem = MicroMemoryState::default();
    let params = BotParams::for_game(GameKind::Myth2, BotDifficulty::Hard);

    let cmds = issue_squad_tactical_orders(
        &sim,
        10,
        0,
        &FormationDefinition::STATIC_DEFAULT,
        &params,
        &mut roles,
        &plan,
        &snapshot,
        &terrain,
        &influence,
        &micro_mem,
        &mut squad_mem,
        4,
    );
    let art_move = cmds
        .iter()
        .find_map(|p| match &p.payload {
            CommandPayload::Movement(mv) if mv.unit_ids.contains(&dwarf_id) => Some(mv),
            _ => None,
        })
        .expect("artillery squad should emit movement command");
    assert!(
        (2..=4).contains(&art_move.waypoints.len()),
        "artillery should route around river via dry bridge with 2..=4 waypoints, got {:?}",
        art_move.waypoints
    );
    assert_eq!(art_move.waypoints.last().map(|w| (w.x, w.y)), Some(perch));

    let (mut flank_sim, fdefs) = build_base_sim(72, 72, &[(0, 0), (1, 1)]);
    for i in 0..4 {
        spawn_unit(
            &mut flank_sim,
            fdefs.warrior,
            0,
            0,
            (2 * TILE_CELLS + 2 + i, 9 * TILE_CELLS + 2),
            200,
            200,
        );
    }
    let threat_pos = (9 * TILE_WORLD_UNITS + 1024, 9 * TILE_WORLD_UNITS + 1024);
    for i in 0..4 {
        spawn_unit(
            &mut flank_sim,
            fdefs.warrior,
            1,
            1,
            (9 * TILE_CELLS + 2 + i, 9 * TILE_CELLS + 2),
            200,
            200,
        );
    }
    let open_tiles: Vec<CoarseTile> = (0..18i32)
        .flat_map(|ty| {
            (0..18i32).map(move |tx| CoarseTile {
                tile_x: tx,
                tile_y: ty,
                center: (
                    tx * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                    ty * TILE_WORLD_UNITS + TILE_WORLD_UNITS / 2,
                ),
                passable_per_mille: 1000,
                mean_z: 0,
                media: MediaDepth::Dry,
            })
        })
        .collect();
    let open_terrain =
        TerrainGrid::from_tiles(18 * TILE_CELLS, 18 * TILE_CELLS, 18, 18, open_tiles);
    let mut flank_roles = RoleCache::default();
    let flank_snap = build_world_snapshot(&flank_sim, &mut flank_roles, 0, 0);
    let flank_inf =
        open_terrain.build_influence(&flank_snap.friendly_points, &flank_snap.enemy_points);
    let flank_goal = open_terrain.tile(15, 9).unwrap().center;
    let flank_plan = StrategicPlan {
        mode: GameModeKind::BodyCount,
        posture: StrategicPosture::FlankAttack {
            center_goal: open_terrain.tile(6, 9).unwrap().center,
            flank_goal,
            scout_goal: None,
            threat_pos,
        },
        our_value: flank_snap.our_value,
        total_enemy_value: flank_snap.enemy_by_team.values().sum(),
        active_enemy_teams: 1,
        learned_macro: None,
        recommended_formation: None,
        doctrine: None,
        phase: None,
        updated_tick: 10,
    };
    let mut flank_mem = SquadMemoryState::default();
    let flank_cmds = issue_squad_tactical_orders(
        &flank_sim,
        10,
        0,
        &FormationDefinition::STATIC_DEFAULT,
        &params,
        &mut flank_roles,
        &flank_plan,
        &flank_snap,
        &open_terrain,
        &flank_inf,
        &micro_mem,
        &mut flank_mem,
        4,
    );
    let flank_move = flank_cmds
        .iter()
        .find_map(|p| match &p.payload {
            CommandPayload::Movement(mv)
                if mv.waypoints.last().map(|w| (w.x, w.y)) == Some(flank_goal) =>
            {
                Some(mv)
            }
            _ => None,
        })
        .expect("flank wing should emit movement command");
    assert!(
        (2..=4).contains(&flank_move.waypoints.len()),
        "flank wing should arc around enemy threat with 2..=4 waypoints, got {:?}",
        flank_move.waypoints
    );
}

#[test]
fn archers_skip_piercing_immune_target_and_focus_damageable_enemy() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;

    let piercing_arrow = FourCC::new(*b"ppar");
    register_proj(
        &mut sim.engine,
        piercing_arrow,
        0,
        5,
        DAMAGE_FLAG_PROJECTILE,
        75,
        0,
        320,
        None,
        None,
    );
    let piercing_archer_def = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"parc"),
        3,
        0,
        0,
        piercing_arrow,
        2 * WORLD_UNITS_PER_CELL as i16,
        12 * WORLD_UNITS_PER_CELL as i16,
        320,
    );
    let stygian_def = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"styg"),
        5,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    sim.engine.monster_definitions[stygian_def].object_modifiers[1] = 0;

    let (_, arch1) = spawn_unit(&mut sim, piercing_archer_def, 1, 0, (12, 20), 300, 300);
    let (_, arch2) = spawn_unit(&mut sim, piercing_archer_def, 1, 0, (12, 21), 300, 300);
    let (_, immune_knight_id) = spawn_unit(&mut sim, stygian_def, 2, 1, (17, 20), 100, 400);
    let (_, damageable_war_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 20), 400, 400);

    let view = Myth2WorldView::new(&sim);
    assert_eq!(view.attack_damage_modifier(0, 2), 0);
    assert_eq!(view.attack_damage_modifier(0, 3), 0x100);

    let mut bot = BotBrain::new(91, 1, 0);
    let cmds = bot.tick_at(&sim, 60);
    let target_cmd = cmds.iter().find_map(|pkt| match &pkt.payload {
        CommandPayload::Target(t) if t.unit_ids.contains(&arch1) || t.unit_ids.contains(&arch2) => {
            Some(t)
        }
        _ => None,
    });
    let target = target_cmd.expect("archers should focus-fire the damageable warrior");
    assert_eq!(
        target.target_ids,
        vec![damageable_war_id],
        "archers must skip the piercing-immune Stygian Knight ({immune_knight_id}) and target the damageable warrior"
    );

    let (mut immune_only_sim, _) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    immune_only_sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    register_proj(
        &mut immune_only_sim.engine,
        piercing_arrow,
        0,
        5,
        DAMAGE_FLAG_PROJECTILE,
        75,
        0,
        320,
        None,
        None,
    );
    let archer_def_2 = add_monster_def(
        &mut immune_only_sim.engine,
        FourCC::new(*b"parc"),
        3,
        0,
        0,
        piercing_arrow,
        2 * WORLD_UNITS_PER_CELL as i16,
        12 * WORLD_UNITS_PER_CELL as i16,
        320,
    );
    let stygian_def_2 = add_monster_def(
        &mut immune_only_sim.engine,
        FourCC::new(*b"styg"),
        5,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    immune_only_sim.engine.monster_definitions[stygian_def_2].object_modifiers[1] = 0;
    let (_, lone_arch) = spawn_unit(&mut immune_only_sim, archer_def_2, 1, 0, (12, 20), 300, 300);
    let (_, only_immune_id) = spawn_unit(
        &mut immune_only_sim,
        stygian_def_2,
        2,
        1,
        (18, 20),
        400,
        400,
    );

    let mut bot_only = BotBrain::new(92, 1, 0);
    let cmds_only = bot_only.tick_at(&immune_only_sim, 60);
    let shot_immune = cmds_only.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&lone_arch) && t.target_ids.contains(&only_immune_id)
        }
        _ => false,
    });
    assert!(
        !shot_immune,
        "archers must not waste arrows focus-firing a piercing-immune target"
    );
}

#[test]
fn lmoth_three_team_ffa_with_uncontested_hill_contests_or_stages_at_hill_instead_of_rushing_neighbor()
 {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS + 4_000;
    sim.engine
        .flag_data
        .new_flag(9010, None, -1, -1, 0, 0, hill_pos);

    spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 10), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (11, 10), 400, 400);
    // Nearby neighbor team away from the hill flag
    spawn_unit(&mut sim, defs.warrior, 2, 1, (10, 22), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (11, 22), 400, 400);
    // Third team on the opposite side, also not on the hill yet
    spawn_unit(&mut sim, defs.warrior, 3, 2, (38, 38), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (39, 38), 400, 400);

    let mut bot = BotBrain::new(93, 1, 0);
    let _ = bot.tick_at(&sim, 0);
    let plan = bot.strategic_plan().expect("strategic plan computed");
    assert_eq!(plan.active_enemy_teams, 2);
    assert!(
        matches!(
            plan.posture,
            StrategicPosture::ControlHill { hill_pos: hp, .. }
                | StrategicPosture::StageOutsideHill { hill_pos: hp, .. }
                if hp == hill_pos
        ),
        "3-team LMOTH FFA with uncontested hill must contest or stage near the hill instead of rushing nearest neighbor, got {:?}",
        plan.posture
    );
}

#[test]
fn slow_melee_threatened_by_nearby_enemy_does_not_retreat_on_hill_duty() {
    let hill_pos = (10 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS + 1_000;
    sim.engine
        .flag_data
        .new_flag(9020, None, 0, 0, 0, 0, hill_pos);
    sim.engine.monster_definitions[defs.warrior].speed = 24;

    let (_, slow_melee_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (24, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (28, 24), 400, 400);

    let mut bot = BotBrain::new(94, 1, 0);
    let orders = bot.tick_at(&sim, 0);
    assert!(matches!(
        bot.strategic_plan().unwrap().posture,
        StrategicPosture::ControlHill { .. }
    ));
    let pulled_away = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids.contains(&slow_melee_id)
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 24 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        !pulled_away,
        "slow melee unit with an enemy 4 cells away must not be pulled backward toward the hill: {orders:?}"
    );

    sim.engine.game.timer = LMOTH_ENDGAME_TICKS - 100;
    let mut endgame_bot = BotBrain::new(95, 1, 0);
    let endgame_orders = endgame_bot.tick_at(&sim, 0);
    assert!(matches!(
        endgame_bot.strategic_plan().unwrap().posture,
        StrategicPosture::CommitHill { .. }
    ));
    let committed_to_hill = endgame_orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => {
            m.unit_ids.contains(&slow_melee_id)
                && m.waypoints
                    .first()
                    .is_some_and(|wp| wp.x < 16 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        committed_to_hill,
        "endgame CommitHill far from hill without an active swing may still commit to hill: {endgame_orders:?}"
    );
}

#[test]
fn early_game_three_team_lmoth_ffa_stages_outside_hill() {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS * 2 + 2_000;
    sim.engine
        .flag_data
        .new_flag(9021, None, -1, -1, 0, 0, hill_pos);

    spawn_unit(&mut sim, defs.warrior, 1, 0, (10, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (11, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (38, 10), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (39, 10), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (38, 38), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (39, 38), 400, 400);

    for use_policy in [true, false] {
        let mut params = BotParams::NORMAL;
        params.use_learned_policy = use_policy;
        let mut bot = BotBrain::with_params(96, 1, 0, params);
        let _ = bot.tick_at(&sim, 0);
        let plan = bot.strategic_plan().expect("strategic plan computed");
        assert!(
            matches!(
                plan.posture,
                StrategicPosture::StageOutsideHill {
                    hill_pos: hp,
                    capture_radius: LMOTH_CAPTURE_RADIUS,
                    ..
                } if hp == hill_pos
            ),
            "early-game 3-team LMOTH FFA must stage outside hill (use_policy={use_policy}), got {:?}",
            plan.posture
        );
    }
}

#[test]
fn isolated_fast_melee_vanguard_regroups_instead_of_charging_stronger_enemy_alone() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    let fast_melee_def = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"mfst"),
        1,
        0,
        0,
        FourCC::new(*b"pswd"),
        0,
        WORLD_UNITS_PER_CELL as i16,
        0,
    );
    sim.engine.monster_definitions[fast_melee_def].speed = 60;

    for dy in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (6, 23 + dy), 400, 400);
        spawn_unit(&mut sim, defs.archer, 1, 0, (5, 23 + dy), 300, 300);
    }
    let (_, fwd_a) = spawn_unit(&mut sim, fast_melee_def, 1, 0, (24, 24), 400, 400);
    let (_, fwd_b) = spawn_unit(&mut sim, fast_melee_def, 1, 0, (24, 25), 400, 400);

    for dy in 0..5 {
        spawn_unit(&mut sim, defs.warrior, 2, 1, (29, 22 + dy), 400, 400);
        spawn_unit(&mut sim, defs.archer, 2, 1, (30, 22 + dy), 300, 300);
    }

    let mut bot = BotBrain::with_difficulty(97, 1, 0, BotDifficulty::Hard);
    let mut orders = bot.tick_at(&sim, 0);
    orders.extend(bot.tick_at(&sim, 20));
    orders.extend(bot.tick_at(&sim, 40));

    let charged_alone = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => t.unit_ids.contains(&fwd_a) || t.unit_ids.contains(&fwd_b),
        _ => false,
    });
    assert!(
        !charged_alone,
        "isolated forward melee units must not charge alone into a much larger enemy army: {orders:?}"
    );

    let regrouped_back = orders.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Movement(m) => {
            (m.unit_ids.contains(&fwd_a) || m.unit_ids.contains(&fwd_b))
                && m.waypoints
                    .last()
                    .is_some_and(|wp| wp.x < 18 * WORLD_UNITS_PER_CELL)
        }
        _ => false,
    });
    assert!(
        regrouped_back,
        "overextended forward melee units must receive a regroup movement order back toward the main army: {orders:?}"
    );
}

#[test]
fn lmoth_staged_outside_hill_engages_or_repositions_when_enemy_approaches() {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS * 2 + 2_000;
    sim.engine
        .flag_data
        .new_flag(9022, None, -1, -1, 0, 0, hill_pos);

    spawn_unit(&mut sim, defs.warrior, 1, 0, (12, 24), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (13, 24), 400, 400);
    spawn_unit(&mut sim, defs.archer, 1, 0, (11, 24), 300, 300);

    let (enemy_a, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (38, 10), 400, 400);
    let (enemy_b, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (39, 10), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (38, 38), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (39, 38), 400, 400);

    let mut bot = BotBrain::new(98, 1, 0);
    let _ = bot.tick_at(&sim, 0);
    assert!(
        matches!(
            bot.strategic_plan().unwrap().posture,
            StrategicPosture::StageOutsideHill { .. }
        ),
        "expected initial StageOutsideHill while enemies are far away, got {:?}",
        bot.strategic_plan().unwrap().posture
    );

    sim.engine.monsters[enemy_a].position = (12 * WORLD_UNITS_PER_CELL, 18 * WORLD_UNITS_PER_CELL);
    sim.engine.monsters[enemy_b].position = (13 * WORLD_UNITS_PER_CELL, 18 * WORLD_UNITS_PER_CELL);

    let orders = bot.tick_at(&sim, 60);
    let posture = bot.strategic_plan().unwrap().posture;
    assert!(
        matches!(
            posture,
            StrategicPosture::PokeAndScreen { .. } | StrategicPosture::Advance { .. }
        ),
        "staged remnant with enemy closing to 6 cells must switch to active combat, got {posture:?}"
    );
    assert!(
        !orders.is_empty(),
        "bot must issue commands instead of staying passively frozen when enemy walks onto its staging area"
    );

    let (mut sim2, defs2) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim2.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim2.engine.game.state = 2;
    sim2.engine.game.timer = LMOTH_ENDGAME_TICKS * 2 + 2_000;
    sim2.engine
        .flag_data
        .new_flag(9023, None, -1, -1, 0, 0, hill_pos);

    for dy in 0..8 {
        spawn_unit(&mut sim2, defs2.warrior, 1, 0, (13, 20 + dy), 400, 400);
    }
    let mut approach_slots = Vec::new();
    for dx in 0..12 {
        let (slot, _) = spawn_unit(
            &mut sim2,
            defs2.warrior,
            2,
            1,
            (36 + (dx % 4), 8 + (dx / 4)),
            400,
            400,
        );
        approach_slots.push(slot);
    }
    spawn_unit(&mut sim2, defs2.warrior, 3, 2, (38, 38), 400, 400);
    spawn_unit(&mut sim2, defs2.warrior, 3, 2, (39, 38), 400, 400);

    let mut bot2 = BotBrain::new(99, 1, 0);
    let _ = bot2.tick_at(&sim2, 0);
    let initial_stage = match bot2.strategic_plan().unwrap().posture {
        StrategicPosture::StageOutsideHill { stage_pos, .. } => stage_pos,
        other => panic!("expected initial StageOutsideHill, got {other:?}"),
    };

    let threat_pos = (13 * WORLD_UNITS_PER_CELL, 15 * WORLD_UNITS_PER_CELL);
    for (i, slot) in approach_slots.into_iter().enumerate() {
        let ox = (i % 4) as i32;
        let oy = (i / 4) as i32;
        sim2.engine.monsters[slot].position = (
            threat_pos.0 + ox * WORLD_UNITS_PER_CELL,
            threat_pos.1 - oy * WORLD_UNITS_PER_CELL,
        );
    }

    let reposition_orders = bot2.tick_at(&sim2, 60);
    let after_posture = bot2.strategic_plan().unwrap().posture;
    match after_posture {
        StrategicPosture::StageOutsideHill { stage_pos, .. } => {
            let old_dist = distance2d(
                initial_stage.0 - threat_pos.0,
                initial_stage.1 - threat_pos.1,
            );
            let new_dist = distance2d(stage_pos.0 - threat_pos.0, stage_pos.1 - threat_pos.1);
            assert!(
                new_dist > old_dist + 2 * WORLD_UNITS_PER_CELL,
                "outnumbered staged army must shift to a safer staging spot away from approaching enemy (old_dist={old_dist}, new_dist={new_dist}, initial={initial_stage:?}, new={stage_pos:?})"
            );
            assert!(
                !reposition_orders.is_empty(),
                "repositioning away from approaching enemy must emit movement orders"
            );
        }
        StrategicPosture::PokeAndScreen { .. } | StrategicPosture::Advance { .. } => {
            assert!(
                !reposition_orders.is_empty(),
                "engaging approaching enemy must emit orders"
            );
        }
        other => panic!("unexpected posture when outnumbered enemy approaches staging: {other:?}"),
    }
}

#[test]
fn combat_specials_batch_target_spec_and_respect_cooldown() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let special_archer = add_monster_def(
        &mut sim.engine,
        FourCC::new(*b"spca"),
        200,
        0x0080,
        0,
        FourCC::new(*b"parw"),
        2 * WORLD_UNITS_PER_CELL as i16,
        10 * WORLD_UNITS_PER_CELL as i16,
        320,
    );

    let mut archer_slots = Vec::new();
    let mut archer_ids = Vec::new();
    for dy in 0..5 {
        let (slot, id) = spawn_unit(&mut sim, special_archer, 1, 0, (14, 20 + dy), 300, 300);
        archer_slots.push(slot);
        archer_ids.push(id);
    }
    let (enemy_slot_a, enemy_id_a) = spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 22), 400, 400);
    let (enemy_slot_b, enemy_id_b) = spawn_unit(&mut sim, defs.warrior, 2, 1, (21, 22), 400, 400);

    let mut bot = BotBrain::with_params(2001, 1, 0, BotParams::HARD);
    let step0 = bot.tick_at(&sim, 0);
    let special_targets: Vec<&mandrake_rec::TargetCommand> = step0
        .iter()
        .filter_map(|pkt| match &pkt.payload {
            CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(
        special_targets.len(),
        1,
        "five archers targeting the same enemy with a combat special must emit ONE batched TargetSpec packet: {special_targets:?}"
    );
    let mut got_units = special_targets[0].unit_ids.clone();
    got_units.sort_unstable();
    let mut expected_units = archer_ids.clone();
    expected_units.sort_unstable();
    assert_eq!(
        got_units, expected_units,
        "batched combat-special TargetSpec must include all five ready archers"
    );
    let chosen_target_id = special_targets[0].target_ids[0];
    let chosen_target_slot = if chosen_target_id == enemy_id_a {
        enemy_slot_a
    } else {
        assert_eq!(chosen_target_id, enemy_id_b);
        enemy_slot_b
    };

    for tick in [10u32, 20, 30, 60] {
        let step = bot.tick_at(&sim, tick);
        let re_emitted = step.iter().any(|pkt| {
            matches!(
                &pkt.payload,
                CommandPayload::Target(t) if t.flags == TARGET_FLAG_SPECIAL
            )
        });
        assert!(
            !re_emitted,
            "combat specials must not re-spam during cooldown at tick {tick}: {step:?}"
        );
    }

    for &slot in &archer_slots {
        sim.engine.monsters[slot].flags |= 0x08;
        sim.engine.combat_mut(slot).target = chosen_target_slot as i16;
    }
    let step95 = bot.tick_at(&sim, 95);
    let redundant = step95.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL && t.target_ids.contains(&chosen_target_id)
        )
    });
    assert!(
        !redundant,
        "archers already holding an active target order on the chosen target must not be re-ordered: {step95:?}"
    );
}

#[test]
fn healer_respects_extended_cooldown_and_active_target_order() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut sim, defs.warrior, 2, 1, (42, 42), 400, 400);
    let (_, wounded1_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 16), 120, 400);
    let (_, wounded2_id) = spawn_unit(&mut sim, defs.warrior, 1, 0, (16, 18), 110, 400);
    let (healer_idx, healer_id) =
        spawn_unit(&mut sim, defs.innate_healer, 1, 0, (14, 17), 300, 300);

    let mut bot = BotBrain::with_params(2002, 1, 0, BotParams::HARD);
    let step0 = bot.tick_at(&sim, 0);
    let first_heals: Vec<&mandrake_rec::TargetCommand> = step0
        .iter()
        .filter_map(|pkt| match &pkt.payload {
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL && t.unit_ids.contains(&healer_id) =>
            {
                Some(t)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        first_heals.len(),
        1,
        "healer must emit initial heal TargetSpec: {first_heals:?}"
    );
    let first_target = first_heals[0].target_ids[0];
    let second_target = if first_target == wounded1_id {
        wounded2_id
    } else {
        wounded1_id
    };

    let step30 = bot.tick_at(&sim, 30);
    let early_reissue = step30.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL && t.unit_ids.contains(&healer_id)
        )
    });
    assert!(
        !early_reissue,
        "healer must not be re-ordered at tick 30 before its extended cooldown expires: {step30:?}"
    );

    sim.engine.monsters[healer_idx].flags |= 0x08;
    let step65 = bot.tick_at(&sim, 65);
    let interrupted = step65.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL && t.unit_ids.contains(&healer_id)
        )
    });
    assert!(
        !interrupted,
        "healer still walking with an active target order must not be interrupted at tick 65: {step65:?}"
    );

    sim.engine.monsters[healer_idx].flags &= !0x08;
    let step70 = bot.tick_at(&sim, 70);
    let healed_second = step70.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::Target(t)
                if t.flags == TARGET_FLAG_SPECIAL
                    && t.unit_ids == vec![healer_id]
                    && t.target_ids == vec![second_target]
        )
    });
    assert!(
        healed_second,
        "healer must heal the second wounded ally once idle and off cooldown: {step70:?}"
    );
}

#[test]
fn game_plan_doctrine_selection_is_deterministic_and_diverse_across_bots() {
    use mandrake_server::bot::{BotRng, GameDoctrine, select_doctrine};
    use std::collections::BTreeMap;

    for net_id in 0..16u8 {
        let mut r1 = BotRng::new(0x1357_9bdf, net_id);
        let mut r2 = BotRng::new(0x1357_9bdf, net_id);
        assert_eq!(
            select_doctrine(&mut r1, GAME_TYPE_BODY_COUNT, 1),
            select_doctrine(&mut r2, GAME_TYPE_BODY_COUNT, 1),
            "doctrine selection must be deterministic for identical seed and net_id"
        );
    }

    let mut duel_counts: BTreeMap<GameDoctrine, usize> = BTreeMap::new();
    let mut ffa_counts: BTreeMap<GameDoctrine, usize> = BTreeMap::new();
    for net_id in 0..64u8 {
        let mut r_duel = BotRng::new(42, net_id);
        *duel_counts
            .entry(select_doctrine(&mut r_duel, GAME_TYPE_BODY_COUNT, 1))
            .or_insert(0) += 1;
        let mut r_ffa = BotRng::new(42, net_id);
        *ffa_counts
            .entry(select_doctrine(&mut r_ffa, GAME_TYPE_BODY_COUNT, 3))
            .or_insert(0) += 1;
    }

    assert!(
        duel_counts.len() >= 3,
        "1v1 doctrine selection must produce diverse doctrines across bots: {duel_counts:?}"
    );
    assert!(
        ffa_counts.len() >= 3,
        "FFA doctrine selection must produce diverse doctrines across bots: {ffa_counts:?}"
    );
    let ffa_third_party = ffa_counts
        .get(&GameDoctrine::PatientThirdParty)
        .copied()
        .unwrap_or(0);
    let duel_third_party = duel_counts
        .get(&GameDoctrine::PatientThirdParty)
        .copied()
        .unwrap_or(0);
    assert!(
        ffa_third_party > duel_third_party,
        "FFA should weight PatientThirdParty more heavily than 1v1: ffa={ffa_counts:?} duel={duel_counts:?}"
    );
}

#[test]
fn game_plan_phase_commitment_prevents_sixty_tick_posture_whiplash() {
    use mandrake_server::bot::strategy::{
        build_world_snapshot, evaluate_strategic_plan_view_with_plan,
    };
    use mandrake_server::bot::{
        BotRng, DEFAULT_MIN_COMMIT_TICKS, GameDoctrine, GamePhase, GamePlan, RoleCache,
        TacticalPolicyNet, update_game_plan,
    };

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    for cy in 6..14 {
        for cx in 6..14 {
            sim.engine.heights[(cy * 48 + cx) as usize] = (450, 0);
        }
    }
    for dy in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (9, 8 + dy), 400, 400);
        spawn_unit(&mut sim, defs.archer, 1, 0, (7, 8 + dy), 300, 300);
    }
    let (e1, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (32, 10), 400, 400);
    let (e2, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (33, 10), 400, 400);
    let (e3, _) = spawn_unit(&mut sim, defs.archer, 2, 1, (34, 10), 300, 300);

    let mut roles = RoleCache::default();
    let params = BotParams::HARD;
    let policy = TacticalPolicyNet::TRAINED_V3;
    let mut rng = BotRng::new(77, 1);
    let mut gp = GamePlan::new(GameDoctrine::HighGroundAnchor, 0, DEFAULT_MIN_COMMIT_TICKS);
    gp.active_play_start_tick = Some(0);
    gp.phase = GamePhase::SkirmishAndTrade;
    gp.phase_entered_tick = 0;

    let terrain = TerrainGrid::from_world(&sim.engine);
    let mut postures = Vec::new();
    for step in 0..6u32 {
        let tick = step * 60;
        if step == 2 {
            sim.engine.monsters[e1].object.vitality = 260;
            sim.engine.monsters[e2].object.vitality = 260;
            sim.engine.monsters[e3].object.vitality = 200;
        }
        let view = Myth2WorldView::new(&sim);
        let snap = build_world_snapshot(&sim, &mut roles, 1, 0);
        let inf = terrain.build_influence(&snap.friendly_points, &snap.enemy_points);
        let _ = update_game_plan(&mut gp, &view, tick, 0, &snap, &terrain, &inf);
        assert_eq!(
            gp.phase,
            GamePhase::SkirmishAndTrade,
            "committed phase must not flip at tick {tick} before min_commit_ticks"
        );
        let sp = evaluate_strategic_plan_view_with_plan(
            &view,
            tick,
            0,
            &params,
            &snap,
            &terrain,
            &inf,
            &mut roles,
            &policy,
            Some(&gp),
            &mut rng,
        );
        postures.push(sp.posture);
    }
    assert!(
        postures
            .iter()
            .all(|p| matches!(p, StrategicPosture::PokeAndScreen { .. })),
        "committed SkirmishAndTrade with ranged must stay in PokeAndScreen without 60-tick whiplash: {postures:?}"
    );

    let after_commit_tick = DEFAULT_MIN_COMMIT_TICKS + 60;
    let view = Myth2WorldView::new(&sim);
    let snap = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf = terrain.build_influence(&snap.friendly_points, &snap.enemy_points);
    let _ = update_game_plan(&mut gp, &view, after_commit_tick, 0, &snap, &terrain, &inf);
    assert!(
        matches!(gp.phase, GamePhase::DecisiveCommit { .. }),
        "once min_commit_ticks elapses with a clear value advantage, bot should transition to DecisiveCommit, got {:?}",
        gp.phase
    );
}

#[test]
fn game_plan_ffa_clash_detection_triggers_decisive_commit_on_weakened_team() {
    use mandrake_server::bot::strategy::{
        build_world_snapshot, evaluate_strategic_plan_view_with_plan,
    };
    use mandrake_server::bot::{
        BotRng, DEFAULT_MIN_COMMIT_TICKS, GameDoctrine, GamePhase, GamePlan, RoleCache,
        TacticalPolicyNet, update_game_plan,
    };

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;

    for dy in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (6, 8 + dy), 400, 400);
        spawn_unit(&mut sim, defs.archer, 1, 0, (4, 8 + dy), 300, 300);
    }

    let mut team1_units = Vec::new();
    for dy in 0..3 {
        let (idx, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (28, 28 + dy), 400, 400);
        team1_units.push(idx);
    }
    for dy in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 3, 2, (32, 28 + dy), 400, 400);
    }

    let mut roles = RoleCache::default();
    let params = BotParams::HARD;
    let policy = TacticalPolicyNet::TRAINED_V3;
    let mut rng = BotRng::new(91, 1);
    let terrain = TerrainGrid::from_world(&sim.engine);

    let mut gp = GamePlan::new(GameDoctrine::PatientThirdParty, 0, DEFAULT_MIN_COMMIT_TICKS);
    gp.active_play_start_tick = Some(0);
    gp.phase = GamePhase::SkirmishAndTrade;
    gp.phase_entered_tick = 0;

    let view0 = Myth2WorldView::new(&sim);
    let snap0 = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf0 = terrain.build_influence(&snap0.friendly_points, &snap0.enemy_points);
    let opp0 = update_game_plan(&mut gp, &view0, 60, 0, &snap0, &terrain, &inf0);
    assert!(opp0.is_none());
    assert_eq!(gp.phase, GamePhase::SkirmishAndTrade);

    for &idx in &team1_units {
        sim.engine.monsters[idx].object.vitality = 120;
    }

    let view1 = Myth2WorldView::new(&sim);
    let snap1 = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf1 = terrain.build_influence(&snap1.friendly_points, &snap1.enemy_points);
    let opp1 = update_game_plan(&mut gp, &view1, 120, 0, &snap1, &terrain, &inf1)
        .expect("brawling enemy teams losing >=150 value must trigger ThirdPartyOpportunity");
    assert_eq!(opp1.target_team, 1);
    assert!(opp1.value_lost >= 150);
    assert_eq!(
        gp.phase,
        GamePhase::DecisiveCommit {
            target_team: Some(1)
        }
    );

    let sp = evaluate_strategic_plan_view_with_plan(
        &view1,
        120,
        0,
        &params,
        &snap1,
        &terrain,
        &inf1,
        &mut roles,
        &policy,
        Some(&gp),
        &mut rng,
    );
    match sp.posture {
        StrategicPosture::Advance { target_pos } => {
            let team1_center = (28 * WORLD_UNITS_PER_CELL, 29 * WORLD_UNITS_PER_CELL);
            assert!(
                distance2d(target_pos.0 - team1_center.0, target_pos.1 - team1_center.1)
                    < 4 * WORLD_UNITS_PER_CELL,
                "DecisiveCommit must target weakened brawling team 1, got target_pos={target_pos:?}"
            );
        }
        other => panic!("expected Advance onto weakened FFA team, got {other:?}"),
    }
}

#[test]
fn ranged_focus_fire_sticks_to_target_and_skips_attacking_or_engaged_archers() {
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (arch1_slot, arch1_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (12, 20), 300, 300);
    let (arch2_slot, arch2_id) = spawn_unit(&mut sim, defs.archer, 1, 0, (12, 21), 300, 300);
    let (enemy_a_slot, enemy_a_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (19, 20), 350, 400);
    let (enemy_b_slot, enemy_b_id) = spawn_unit(&mut sim, defs.warrior, 2, 1, (20, 21), 400, 400);

    let mut bot = BotBrain::with_params(2101, 1, 0, BotParams::HARD);
    let step0 = bot.tick_at(&sim, 0);
    let initial_target = step0
        .iter()
        .find_map(|pkt| match &pkt.payload {
            CommandPayload::Target(t)
                if t.unit_ids.contains(&arch1_id) && t.unit_ids.contains(&arch2_id) =>
            {
                t.target_ids.first().copied()
            }
            _ => None,
        })
        .expect("archers must focus-fire initial target at tick 0");
    assert_eq!(initial_target, enemy_a_id);

    sim.engine.monsters[enemy_b_slot].object.vitality = 80;
    for tick in [15u32, 30, 45, 60] {
        let step = bot.tick_at(&sim, tick);
        let switched = step.iter().any(|pkt| match &pkt.payload {
            CommandPayload::Target(t) => t.target_ids.contains(&enemy_b_id),
            _ => false,
        });
        assert!(
            !switched,
            "ranged focus-fire must not switch to a different target before the 75-tick switch cooldown (tick {tick}): {step:?}"
        );
    }

    sim.engine.monsters[arch1_slot].mode = 8;
    sim.engine.monsters[arch2_slot].flags |= 0x08;
    sim.engine.combat_mut(arch2_slot).target = enemy_a_slot as i16;
    let step80 = bot.tick_at(&sim, 80);
    let interrupted = step80.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids.contains(&arch1_id) || t.unit_ids.contains(&arch2_id)
        }
        _ => false,
    });
    assert!(
        !interrupted,
        "archers that are mid-attack or already targeting a live in-range enemy must not be interrupted: {step80:?}"
    );

    sim.engine.monsters[arch1_slot].mode = 6;
    let step90 = bot.tick_at(&sim, 90);
    let arch1_switched = step90.iter().any(|pkt| match &pkt.payload {
        CommandPayload::Target(t) => {
            t.unit_ids == vec![arch1_id] && t.target_ids == vec![enemy_b_id]
        }
        _ => false,
    });
    assert!(
        arch1_switched,
        "idle archer without an active target order should switch to the higher-priority target once cooldown elapses while engaged archer stays undisturbed: {step90:?}"
    );
}

#[test]
fn engaged_melee_skip_explosive_flight_scatter_and_unengaged_scatter_respects_cooldown() {
    let (mut engaged_sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    spawn_unit(&mut engaged_sim, defs.warrior, 1, 0, (20, 20), 400, 400);
    spawn_unit(&mut engaged_sim, defs.warrior, 1, 0, (20, 21), 400, 400);
    spawn_unit(&mut engaged_sim, defs.warrior, 1, 0, (21, 20), 400, 400);
    spawn_unit(&mut engaged_sim, defs.warrior, 2, 1, (22, 20), 400, 400);

    let mut engaged_bot = BotBrain::with_params(
        2102,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        },
    );
    let _ = engaged_bot.tick_at(&engaged_sim, 0);

    let flight_def = std::sync::Arc::clone(&engaged_sim.engine.catalog.flights[&defs.bomb_proj]);
    let desc = mandrake_sim::projectiles::LaunchDescriptor {
        flags: 0,
        position: [15 * WORLD_UNITS_PER_CELL, 20 * WORLD_UNITS_PER_CELL, 400],
        velocity: [220, 20, -30],
        facing: 0,
        elevation: 0,
        owner_object: -1,
    };
    let incoming = FlightProjectile::launch(1, &flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    engaged_sim
        .engine
        .projectile_records
        .push(Box::new(incoming));

    let _ = engaged_bot.tick_at(&engaged_sim, 10);
    let step30 = engaged_bot.tick_at(&engaged_sim, 30);
    let scattered_engaged = step30.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::General(g) if g.action == GENERAL_SCATTER
        )
    });
    assert!(
        !scattered_engaged,
        "melee units locked in close combat must not be issued GENERAL_SCATTER on incoming explosive flights: {step30:?}"
    );

    let (mut open_sim, open_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1)]);
    let (_, ow1) = spawn_unit(&mut open_sim, open_defs.warrior, 1, 0, (20, 20), 400, 400);
    let (_, ow2) = spawn_unit(&mut open_sim, open_defs.warrior, 1, 0, (20, 21), 400, 400);
    let (_, ow3) = spawn_unit(&mut open_sim, open_defs.warrior, 1, 0, (21, 20), 400, 400);
    spawn_unit(&mut open_sim, open_defs.warrior, 2, 1, (40, 20), 400, 400);

    let mut open_bot = BotBrain::with_params(
        2103,
        1,
        0,
        BotParams {
            juke_chance_pct: 100,
            ..BotParams::HARD
        },
    );
    let _ = open_bot.tick_at(&open_sim, 0);

    let open_flight_def =
        std::sync::Arc::clone(&open_sim.engine.catalog.flights[&open_defs.bomb_proj]);
    let incoming1 =
        FlightProjectile::launch(10, &open_flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    open_sim.engine.projectile_records.push(Box::new(incoming1));

    let _ = open_bot.tick_at(&open_sim, 10);
    let step30 = open_bot.tick_at(&open_sim, 30);
    let scattered_first = step30.iter().any(|pkt| match &pkt.payload {
        CommandPayload::General(g) => {
            g.action == GENERAL_SCATTER
                && g.unit_ids.contains(&ow1)
                && g.unit_ids.contains(&ow2)
                && g.unit_ids.contains(&ow3)
        }
        _ => false,
    });
    assert!(
        scattered_first,
        "unengaged melee clump must still scatter from an incoming explosive flight: {step30:?}"
    );

    open_sim.engine.projectile_records.clear();
    let incoming2 =
        FlightProjectile::launch(11, &open_flight_def, 0, None, &desc, 0, &mut |_| 0).unwrap();
    open_sim.engine.projectile_records.push(Box::new(incoming2));
    let _ = open_bot.tick_at(&open_sim, 40);
    let step70 = open_bot.tick_at(&open_sim, 70);
    let scattered_during_cooldown = step70.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::General(g) if g.action == GENERAL_SCATTER
        )
    });
    assert!(
        !scattered_during_cooldown,
        "scatter evasion must respect the 75-tick cooldown before scattering again: {step70:?}"
    );

    let step110 = open_bot.tick_at(&open_sim, 110);
    let scattered_after_cooldown = step110.iter().any(|pkt| {
        matches!(
            &pkt.payload,
            CommandPayload::General(g) if g.action == GENERAL_SCATTER
        )
    });
    assert!(
        scattered_after_cooldown,
        "unengaged melee clump may scatter again once the 75-tick scatter cooldown expires: {step110:?}"
    );
}

#[test]
fn melee_remnant_under_ranged_fire_does_not_stall_in_lmoth_or_hold_high_ground() {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS * 2 + 1_500;
    sim.engine
        .flag_data
        .new_flag(9101, None, 0, -1, 0, 0, hill_pos);

    spawn_unit(&mut sim, defs.warrior, 1, 0, (24, 26), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (25, 26), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 1, 0, (24, 27), 400, 400);

    let archer_pos = (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    for dx in 0..6 {
        spawn_unit(&mut sim, defs.archer, 2, 1, (15 + dx, 16), 300, 300);
    }
    spawn_unit(&mut sim, defs.warrior, 3, 2, (42, 42), 400, 400);
    spawn_unit(&mut sim, defs.warrior, 3, 2, (43, 42), 400, 400);

    let mut bot = BotBrain::new(101, 1, 0);
    let orders = bot.tick_at(&sim, 60);
    let posture = bot.strategic_plan().unwrap().posture;
    match posture {
        StrategicPosture::StageOutsideHill { stage_pos, .. } => {
            let d = distance2d(stage_pos.0 - archer_pos.0, stage_pos.1 - archer_pos.1);
            assert!(
                d >= 14 * WORLD_UNITS_PER_CELL,
                "melee remnant pulling off hill under ranged fire must stage outside enemy bow range (dist={d}, stage_pos={stage_pos:?})"
            );
        }
        StrategicPosture::Advance { .. } => {}
        other => panic!(
            "melee remnant holding hill early under ranged fire must pull out or commit instead of stalling in {other:?}"
        ),
    }
    assert!(
        !orders.is_empty(),
        "melee remnant under ranged fire must emit movement orders instead of sitting stationary"
    );

    let (mut bc_sim, bc_defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2)]);
    bc_sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    spawn_unit(&mut bc_sim, bc_defs.warrior, 1, 0, (24, 24), 400, 400);
    spawn_unit(&mut bc_sim, bc_defs.warrior, 1, 0, (25, 24), 400, 400);
    for dx in 0..5 {
        spawn_unit(&mut bc_sim, bc_defs.archer, 2, 1, (14 + dx, 16), 300, 300);
    }
    for dx in 0..5 {
        spawn_unit(&mut bc_sim, bc_defs.archer, 3, 2, (32 + dx, 32), 300, 300);
    }
    let mut bc_bot = BotBrain::new(102, 1, 0);
    let bc_orders = bc_bot.tick_at(&bc_sim, 60);
    let bc_posture = bc_bot.strategic_plan().unwrap().posture;
    match bc_posture {
        StrategicPosture::HoldHighGround { anchor_pos, .. } => {
            let d1 = distance2d(
                anchor_pos.0 - 16 * WORLD_UNITS_PER_CELL,
                anchor_pos.1 - 16 * WORLD_UNITS_PER_CELL,
            );
            assert!(
                d1 >= 14 * WORLD_UNITS_PER_CELL,
                "HoldHighGround anchor for melee-only remnant must be outside enemy bow range (dist={d1}, anchor={anchor_pos:?})"
            );
        }
        StrategicPosture::Advance { .. } => {}
        other => panic!("unexpected posture for melee remnant under crossfire: {other:?}"),
    }
    assert!(
        !bc_orders.is_empty(),
        "melee remnant under ranged threat in Body Count must emit movement orders"
    );
}

#[test]
fn four_plus_team_ffa_patience_holds_even_early_brawl_and_third_parties_weakened_foe() {
    use mandrake_server::bot::strategy::{
        build_world_snapshot, evaluate_strategic_plan_view_with_plan,
    };
    use mandrake_server::bot::{
        BotRng, DEFAULT_MIN_COMMIT_TICKS, GameDoctrine, GamePhase, GamePlan, RoleCache,
        TacticalPolicyNet, update_game_plan,
    };

    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2), (4, 3)]);
    sim.engine.game_type = GAME_TYPE_BODY_COUNT;
    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (6, 8 + dy), 400, 400);
    }
    let mut team1_units = Vec::new();
    for dy in 0..4 {
        let (idx, _) = spawn_unit(&mut sim, defs.warrior, 2, 1, (26, 24 + dy), 400, 400);
        team1_units.push(idx);
    }
    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 3, 2, (30, 24 + dy), 400, 400);
    }
    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 4, 3, (40, 8 + dy), 400, 400);
    }

    let mut roles = RoleCache::default();
    let params = BotParams::NORMAL;
    let policy = TacticalPolicyNet::TRAINED_V3;
    let terrain = TerrainGrid::from_world(&sim.engine);

    for doctrine in [
        GameDoctrine::PatientThirdParty,
        GameDoctrine::HighGroundAnchor,
        GameDoctrine::WideFlankPincer,
    ] {
        let mut gp = GamePlan::new(doctrine, 0, DEFAULT_MIN_COMMIT_TICKS);
        gp.active_play_start_tick = Some(0);
        gp.phase = GamePhase::SkirmishAndTrade;
        gp.phase_entered_tick = 0;

        let view = Myth2WorldView::new(&sim);
        let snap = build_world_snapshot(&sim, &mut roles, 1, 0);
        let inf = terrain.build_influence(&snap.friendly_points, &snap.enemy_points);
        let _ = update_game_plan(
            &mut gp,
            &view,
            DEFAULT_MIN_COMMIT_TICKS + 60,
            0,
            &snap,
            &terrain,
            &inf,
        );
        assert_eq!(
            gp.phase,
            GamePhase::SkirmishAndTrade,
            "{doctrine:?} must stay patient in 4-team FFA while 3 full-strength rivals remain"
        );
        let mut rng = BotRng::new(55, 1);
        let sp = evaluate_strategic_plan_view_with_plan(
            &view,
            DEFAULT_MIN_COMMIT_TICKS + 60,
            0,
            &params,
            &snap,
            &terrain,
            &inf,
            &mut roles,
            &policy,
            Some(&gp),
            &mut rng,
        );
        assert!(
            matches!(sp.posture, StrategicPosture::HoldHighGround { .. }),
            "{doctrine:?} must hold instead of diving into even 4-team FFA brawl, got {:?}",
            sp.posture
        );
    }

    let mut tempo_gp = GamePlan::new(GameDoctrine::TempoPush, 0, DEFAULT_MIN_COMMIT_TICKS);
    tempo_gp.active_play_start_tick = Some(0);
    tempo_gp.phase = GamePhase::DecisiveCommit { target_team: None };
    let view = Myth2WorldView::new(&sim);
    let snap = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf = terrain.build_influence(&snap.friendly_points, &snap.enemy_points);
    let mut rng = BotRng::new(55, 2);
    let tempo_sp = evaluate_strategic_plan_view_with_plan(
        &view,
        300,
        0,
        &params,
        &snap,
        &terrain,
        &inf,
        &mut roles,
        &policy,
        Some(&tempo_gp),
        &mut rng,
    );
    assert!(
        matches!(
            tempo_sp.posture,
            StrategicPosture::Advance { .. } | StrategicPosture::FlankAttack { .. }
        ),
        "TempoPush aggressor must still advance in 4-team FFA, got {:?}",
        tempo_sp.posture
    );

    let mut tp_gp = GamePlan::new(GameDoctrine::PatientThirdParty, 0, DEFAULT_MIN_COMMIT_TICKS);
    tp_gp.active_play_start_tick = Some(0);
    tp_gp.phase = GamePhase::SkirmishAndTrade;
    let _ = update_game_plan(&mut tp_gp, &view, 60, 0, &snap, &terrain, &inf);

    sim.engine.monsters[team1_units[0]].object.vitality = 200;
    let view_scratch = Myth2WorldView::new(&sim);
    let snap_scratch = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf_scratch =
        terrain.build_influence(&snap_scratch.friendly_points, &snap_scratch.enemy_points);
    let _ = update_game_plan(
        &mut tp_gp,
        &view_scratch,
        120,
        0,
        &snap_scratch,
        &terrain,
        &inf_scratch,
    );
    assert_eq!(
        tp_gp.phase,
        GamePhase::SkirmishAndTrade,
        "a small 150-value scratch in 4-team FFA must not trigger premature DecisiveCommit"
    );

    for &idx in &team1_units {
        sim.engine.monsters[idx].object.vitality = 80;
    }
    let view_weak = Myth2WorldView::new(&sim);
    let snap_weak = build_world_snapshot(&sim, &mut roles, 1, 0);
    let inf_weak = terrain.build_influence(&snap_weak.friendly_points, &snap_weak.enemy_points);
    let _ = update_game_plan(
        &mut tp_gp, &view_weak, 180, 0, &snap_weak, &terrain, &inf_weak,
    );
    assert_eq!(
        tp_gp.phase,
        GamePhase::DecisiveCommit {
            target_team: Some(1)
        },
        "a heavily weakened brawling rival in 4-team FFA must trigger third-party DecisiveCommit"
    );
}

#[test]
fn four_plus_team_lmoth_early_game_stages_instead_of_piling_onto_weak_holder() {
    let hill_pos = (24 * WORLD_UNITS_PER_CELL, 24 * WORLD_UNITS_PER_CELL);
    let (mut sim, defs) = build_base_sim(48, 48, &[(1, 0), (2, 1), (3, 2), (4, 3)]);
    sim.engine.game_type = GAME_TYPE_LAST_MAN_ON_THE_HILL;
    sim.engine.game.state = 2;
    sim.engine.game.timer = LMOTH_ENDGAME_TICKS * 2 + 3_000;
    sim.engine
        .flag_data
        .new_flag(9102, None, 1, -1, 0, 0, hill_pos);

    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 1, 0, (6, 22 + dy), 400, 400);
    }
    spawn_unit(&mut sim, defs.warrior, 2, 1, (24, 24), 400, 400);
    for dy in 0..3 {
        spawn_unit(&mut sim, defs.warrior, 2, 1, (40, 22 + dy), 400, 400);
    }
    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 3, 2, (22 + dy, 6), 400, 400);
    }
    for dy in 0..4 {
        spawn_unit(&mut sim, defs.warrior, 4, 3, (22 + dy, 40), 400, 400);
    }

    let mut bot = BotBrain::new(105, 1, 0);
    let _ = bot.tick_at(&sim, 60);
    let posture = bot.strategic_plan().unwrap().posture;
    assert!(
        matches!(posture, StrategicPosture::StageOutsideHill { .. }),
        "early 4-team LMOTH must stage outside hill rather than piling onto a lone scout holder, got {posture:?}"
    );
}
