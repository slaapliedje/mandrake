use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_math::{Fixed16, Vec3Fixed};
use mandrake_sim::Simulation;
use mandrake_sim::combat::CombatEvent;
use mandrake_sim::engine_move::{EngineMover, MoveMode, MovementDefinition};
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineWorld, MonsterDefinition, MonsterFormation,
};
use mandrake_sim::entities::UnitEntity;
use mandrake_sim::passability::MeshCells;
use mandrake_sim::projectiles::{FlightDefinition, FlightObject, FlightProjectile, FlightTerrain};
use mandrake_tag::object::ObjectPhysics;
use mandrake_tag::projectile::{ProjectileDefinition, ProjectileGroupDefinition};
use mandrake_tag::{SequenceHeader, SequenceWorldBounds};

const COLL: FourCC = FourCC::new(*b"TEST");
const PROJ: FourCC = FourCC::new(*b"area");
const DETO: FourCC = FourCC::new(*b"deto");
const BLOD: FourCC = FourCC::new(*b"blod");
const MON_HIT: FourCC = FourCC::new(*b"mhit");
const MON_RES: FourCC = FourCC::new(*b"mres");

fn test_sequence() -> SequenceHeader {
    SequenceHeader {
        number_of_views: 1,
        frames_per_view: 8,
        ticks_per_frame: 3,
        key_frame: -1,
        world_bounds: SequenceWorldBounds {
            half_width: 120,
            bottom: -40,
            top: 580,
        },
        ..SequenceHeader::default()
    }
}

fn synthetic_monster_def(
    tag: FourCC,
    impact_group: Option<FourCC>,
    resisted_group: Option<FourCC>,
    modifiers: [i16; 9],
) -> MonsterDefinition {
    let mut raw = vec![0u8; 0x224];
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&1i16.to_be_bytes());
    raw[0x0e..0x10].copy_from_slice(&2i16.to_be_bytes());
    raw[0x10..0x12].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x22..0x24].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x2a..0x2c].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&2048i16.to_be_bytes());
    raw[0x78..0x7a].copy_from_slice(&2048i16.to_be_bytes());
    raw[0x7e..0x80].copy_from_slice(&24i16.to_be_bytes());
    raw[0x1a0..0x1a4].copy_from_slice(&impact_group.map_or([0xff; 4], |g| g.0));
    raw[0x1e4..0x1e8].copy_from_slice(&[0xff; 4]);
    raw[0x1e8..0x1ec].copy_from_slice(&resisted_group.map_or([0xff; 4], |g| g.0));
    let mut def = MonsterDefinition::from_bytes(tag, &raw).expect("valid synthetic mons");
    def.object_modifiers = modifiers;
    def.object_threshold = 0;
    def
}

fn synthetic_area_projectile_def() -> ProjectileDefinition {
    let mut raw = vec![0u8; 0x100];
    raw[0x00..0x04].copy_from_slice(&0x0080_0000u32.to_be_bytes());
    raw[0x04..0x08].copy_from_slice(&COLL.0);
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x10..0x14].copy_from_slice(&DETO.0);
    for off in [0x14, 0x1c, 0x3c, 0x40, 0x5c, 0x60, 0x7c, 0x80] {
        raw[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    raw[0x50..0x52].copy_from_slice(&1i16.to_be_bytes());
    raw[0x68..0x6a].copy_from_slice(&5i16.to_be_bytes());
    raw[0x6a..0x6c].copy_from_slice(&0x304au16.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&20i16.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&1024i16.to_be_bytes());
    ProjectileDefinition::from_bytes(PROJ, &raw).expect("valid synthetic proj")
}

fn empty_group(tag: FourCC) -> ProjectileGroupDefinition {
    ProjectileGroupDefinition {
        tag_id: tag,
        flags: 0,
        sound: None,
        mesh_effect: None,
        local_group: None,
        parts: Vec::new(),
    }
}

fn synthetic_monster(
    index: usize,
    identifier: i16,
    definition: usize,
    position: (i32, i32),
    cell_link: u64,
) -> EngineMonster {
    let mut object = EngineObject::new(10 + index as i32, COLL);
    object.identifier = identifier;
    object.kind = 2;
    object.sequence = 0;
    object.tick = 1;
    object.ticks_per_frame = 3;
    object.vitality = 500;
    object.max_vitality = 500;
    EngineMonster {
        index,
        identifier,
        first_draw: 0,
        definition,
        object,
        mode: 1,
        anim_state: 0,
        speed: 24,
        position,
        flags: 0,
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
        cell_link,
        flying_height: 0,
    }
}

fn run_area_detonation(monsters: Vec<EngineMonster>) -> Option<FourCC> {
    let mut sim = Simulation::new(0x1234_5678);
    let mut w = EngineWorld::default();
    w.mesh_cells = (16, 16);
    w.cells = MeshCells {
        width: 16,
        height: 16,
        flags: vec![0; 16 * 16],
        models: vec![-1; 16 * 16],
    }
    .into();
    w.heights = vec![(0, 0); 16 * 16].into();
    w.collections.insert(COLL, vec![test_sequence(); 3]);
    w.monster_definitions = vec![
        synthetic_monster_def(MON_HIT, Some(BLOD), None, [0x100; 9]),
        synthetic_monster_def(MON_RES, Some(BLOD), None, [0; 9]),
    ];
    w.monsters = monsters;
    w.formation_globals.gameplay_version = mandrake_sim::gameplay::GAMEPLAY_1_8_5;

    let proj_def = synthetic_area_projectile_def();
    let flight_def = Arc::new(FlightDefinition::new(
        &proj_def,
        ObjectPhysics::default(),
        test_sequence().world_bounds,
    ));
    w.catalog.insert_projectile(PROJ, proj_def);
    w.catalog.flights.insert(PROJ, flight_def.clone());
    w.catalog.groups.insert(DETO, empty_group(DETO));
    w.catalog.groups.insert(BLOD, empty_group(BLOD));

    let headers = w.collections.get(&COLL).unwrap().clone();
    for (i, m) in w.monsters.iter().enumerate() {
        let def = &w.monster_definitions[m.definition];
        let mdef = MovementDefinition::from_tags(
            def.tag,
            &def.ai.raw,
            &headers,
            w.formation_globals.gameplay_version,
        )
        .expect("movement definition");
        let mut mv = EngineMover::new(mdef, m.position.0, m.position.1, m.facing);
        mv.speed = m.speed;
        mv.monster_index = Some(i);
        mv.mode = MoveMode::Idle;
        let id = m.unit_key().unwrap();
        let mut unit = UnitEntity::new(
            id,
            def.tag,
            m.team as u8,
            Vec3Fixed::new(
                Fixed16::from_i32(m.position.0),
                Fixed16::from_i32(m.position.1),
                Fixed16::ZERO,
            ),
            Fixed16::from_i32(m.object.vitality),
            UnitEntity::DEFAULT_SPEED,
        );
        unit.engine = Some(Box::new(mv));
        sim.units.insert(id, unit);
    }
    sim.set_engine_world(w);
    sim.combat.flight.terrain = Some(FlightTerrain::new(16, 16, vec![(0, 0, 0); 16 * 16]));
    sim.combat.definitions.flights.insert(PROJ, flight_def);

    let mut shape = EngineObject::new(50, COLL);
    shape.kind = 3;
    shape.identifier = 50;
    shape.sequence = 0;
    let flight = Box::new(FlightProjectile {
        id: 1,
        definition: PROJ,
        owner: 999,
        target: None,
        target_monster: -1,
        object: FlightObject {
            x: 4096,
            y: 4096,
            z: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            above_ground: 0,
            hover: 0,
            shape_flags: 0,
            flag_8000: false,
            flag_1000: false,
            flag_2000: false,
            ignore_object: -1,
            radius: 0,
            bottom: 0,
            top: 0,
        },
        record_flags: 0,
        lifetime: 1,
        facing: 0,
        elevation: 0,
        launched_tick: 0,
        created_at: None,
        moves: 0,
        index: 0,
        fuse_threshold: 0,
        shape: Some(shape),
        countdown: 0,
        owner_monster: -1,
        record_0a: Default::default(),
        record_36: 0,
        record_0e: 0x100,
        engine: true,
        stain_point: [0; 2],
        trail_counter: 0,
        trail_count: 0,
        trail_threshold: 0,
        target_point: None,
        cell_link: 0,
        woken: false,
        homing_speed: 0,
        homing_nearest: None,
        lightning: None,
        relinked: false,
    });
    sim.combat.flight.flights.push(flight);
    sim.combat.events.clear();
    sim.step_with_commands();
    assert!(
        sim.engine_stop.is_none(),
        "unexpected engine stop: {:?}",
        sim.engine_stop
    );
    sim.combat
        .events
        .iter()
        .find_map(|e| match e {
            CombatEvent::ProjectileDetonated {
                definition, group, ..
            } if *definition == PROJ => Some(*group),
            _ => None,
        })
        .expect("area projectile should detonate")
}

#[test]
fn area_damage_second_victim_none_override_clears_first_victim_group() {
    let first_damaged = synthetic_monster(0, 100, 0, (4096, 4096), 2);
    let second_resisted = synthetic_monster(1, 101, 1, (4120, 4096), 1);
    assert_eq!(
        run_area_detonation(vec![first_damaged, second_resisted]),
        None,
        "resisted second victim overrides earlier blood group with None"
    );

    let first_resisted = synthetic_monster(0, 101, 1, (4120, 4096), 2);
    let second_damaged = synthetic_monster(1, 100, 0, (4096, 4096), 1);
    assert_eq!(
        run_area_detonation(vec![first_resisted, second_damaged]),
        Some(BLOD),
        "later damaged victim overrides earlier None with its blood group"
    );
}

#[test]
fn area_damage_sole_victim_none_override_suppresses_detonation_group() {
    let sole_resisted = synthetic_monster(0, 101, 1, (4096, 4096), 1);
    assert_eq!(
        run_area_detonation(vec![sole_resisted]),
        None,
        "resisted victim with no impact group suppresses the projectile detonation group"
    );
}

#[test]
fn area_damage_without_victims_keeps_detonation_group() {
    assert_eq!(
        run_area_detonation(Vec::new()),
        Some(DETO),
        "area detonation with no victims launches its default detonation group"
    );
}
