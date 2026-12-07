use crate::support::param;
use mandrake_common::FourCC;
use mandrake_math::BungieRng;
use mandrake_sim::draw_site;
use mandrake_sim::engine_move::{EngineMover, MoveMode, MovementDefinition};
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineProjectile, EngineRng, EngineWorld, MonsterDefinition,
    MonsterFormation, SiteCounts,
};
use mandrake_sim::map_actions::{FLAG_ACTIVE, MapAction, MapActionContext, MapActions};
use mandrake_sim::passability::MeshCells;
use mandrake_tag::{MapActionParameter, SequenceHeader, SequenceWorldBounds};

const COLL: FourCC = FourCC::new(*b"TEST");
const MONS_TAG: FourCC = FourCC::new(*b"test");

fn test_sequence(ticks: i16) -> SequenceHeader {
    SequenceHeader {
        number_of_views: 1,
        frames_per_view: 8,
        ticks_per_frame: ticks,
        key_frame: -1,
        world_bounds: SequenceWorldBounds {
            half_width: 120,
            bottom: -40,
            top: 580,
        },
        ..SequenceHeader::default()
    }
}

fn synthetic_monster_def(vision_radius: i16, byte_199: u8) -> MonsterDefinition {
    let mut raw = vec![0u8; 0x224];
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&1i16.to_be_bytes());
    raw[0x0e..0x10].copy_from_slice(&2i16.to_be_bytes());
    raw[0x10..0x12].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x22..0x24].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x2a..0x2c].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&vision_radius.to_be_bytes());
    raw[0x78..0x7a].copy_from_slice(&vision_radius.to_be_bytes());
    raw[0x7e..0x80].copy_from_slice(&24i16.to_be_bytes());
    raw[0x199] = byte_199;
    MonsterDefinition::from_bytes(MONS_TAG, &raw).expect("valid synthetic mons")
}

fn synthetic_monster(
    index: usize,
    identifier: i16,
    team: i16,
    position: (i32, i32),
) -> EngineMonster {
    let mut object = EngineObject::new(index as i32, COLL);
    object.identifier = identifier;
    object.sequence = 1;
    object.tick = 1;
    object.ticks_per_frame = 3;
    object.vitality = 100;
    object.max_vitality = 100;
    EngineMonster {
        index,
        identifier,
        first_draw: 0,
        definition: 0,
        object,
        mode: 4,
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
        team,
        owner: team,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: 0,
        flying_height: 0,
    }
}

fn synthetic_world(monsters: Vec<EngineMonster>, vision_radius: i16, byte_199: u8) -> EngineWorld {
    let mut w = EngineWorld::default();
    w.mesh_cells = (160, 160);
    w.cells = MeshCells {
        width: 160,
        height: 160,
        flags: vec![0; 160 * 160],
        models: vec![-1; 160 * 160],
    }
    .into();
    w.heights = vec![(0, 0); 160 * 160].into();
    w.collections.insert(
        COLL,
        vec![test_sequence(3), test_sequence(3), test_sequence(30)],
    );
    w.monster_definitions = vec![synthetic_monster_def(vision_radius, byte_199)];
    w.monsters = monsters;
    w.formation_globals.gameplay_version = mandrake_sim::gameplay::GAMEPLAY_1_8_5;
    w
}

fn mover_for(w: &EngineWorld, index: usize) -> EngineMover {
    let m = &w.monsters[index];
    let def = &w.monster_definitions[m.definition];
    let headers = w.collections.get(&m.object.collection).unwrap();
    let mdef = MovementDefinition::from_tags(
        def.tag,
        &def.ai.raw,
        headers,
        w.formation_globals.gameplay_version,
    )
    .expect("movement definition");
    let mut mv = EngineMover::new(mdef, m.position.0, m.position.1, m.facing);
    mv.speed = m.speed;
    mv.monster_index = Some(index);
    mv.mode = MoveMode::from_byte(m.mode).unwrap_or(MoveMode::Idle);
    mv.animation_state = m.anim_state;
    mv.velocity = m.object.velocity;
    mv.frame_tick = m.object.tick;
    mv.ticks_per_frame = m.object.ticks_per_frame;
    mv
}

#[test]
fn retarget_without_mover_transitions_to_idle_with_identical_rng() {
    let target_m = synthetic_monster(0, 100, 1, (10_000, 10_000));
    let mut attacker = synthetic_monster(1, 101, 0, (12_000, 10_000));
    attacker.flags = 0x1029;
    attacker.flags_8 = 0x4000;
    attacker.object.velocity = [12, -8, 0];

    let mut base = synthetic_world(vec![target_m, attacker], 2_048, 0);
    base.combat_mut(1).target = 0;

    let mut w_no_mover = base.clone();
    let mut w_with_mover = base;
    let mv1 = mover_for(&w_with_mover, 1);
    w_with_mover.movers = vec![None, Some(Box::new(mv1))];

    let mut rng_no_mover = BungieRng::new(0x1234_5678);
    let mut sites_no_mover = SiteCounts::default();
    let mut erng_no_mover = EngineRng {
        rng: &mut rng_no_mover,
        sites: &mut sites_no_mover,
    };
    w_no_mover
        .make_monster_invisible(0, &mut erng_no_mover, 0)
        .expect("retarget without mover should transition to idle");

    let mut rng_with_mover = BungieRng::new(0x1234_5678);
    let mut sites_with_mover = SiteCounts::default();
    let mut erng_with_mover = EngineRng {
        rng: &mut rng_with_mover,
        sites: &mut sites_with_mover,
    };
    w_with_mover
        .make_monster_invisible(0, &mut erng_with_mover, 0)
        .expect("retarget with mover should transition to idle");

    let m = &w_no_mover.monsters[1];
    assert_eq!(m.mode, 1);
    assert_eq!(m.anim_state, 0x1a);
    assert_eq!(m.object.sequence, 0);
    assert_eq!(m.object.velocity, [0; 3]);
    assert_eq!(w_no_mover.combat(1).target, -1);
    assert_eq!(m.flags & 0x1008, 0);
    assert_eq!(m.flags_8 & 0x4000, 0);

    assert_eq!(w_no_mover.monsters[1], w_with_mover.monsters[1]);
    assert_eq!(rng_no_mover.state, rng_with_mover.state);
    assert_eq!(sites_no_mover.total(), sites_with_mover.total());
    assert!(sites_no_mover.total() > 0);
}

#[test]
fn retarget_without_mover_acquires_replacement_target() {
    let dying_target = synthetic_monster(0, 100, 1, (10_000, 10_000));
    let mut attacker = synthetic_monster(1, 101, 0, (10_512, 10_000));
    attacker.flags = 0x0d;
    let replacement = synthetic_monster(2, 102, 1, (11_024, 10_000));

    let mut w = synthetic_world(vec![dying_target, attacker, replacement], 4_096, 0x40);
    w.combat_mut(1).target = 0;

    let mut rng = BungieRng::new(99);
    let mut sites = SiteCounts::default();
    let mut erng = EngineRng {
        rng: &mut rng,
        sites: &mut sites,
    };
    w.make_monster_invisible(0, &mut erng, 0)
        .expect("retarget without mover should acquire replacement target");

    assert_eq!(w.combat(1).target, 2);
    assert_ne!(w.monsters[1].flags & 8, 0);
    assert_ne!(w.monsters[1].flags & 4, 0);
}

fn make_action(
    identifier: u16,
    kind: i16,
    tag: &[u8; 4],
    parameters: Vec<MapActionParameter>,
) -> MapAction {
    MapAction {
        identifier,
        kind,
        tag: u32::from_be_bytes(*tag),
        flags: 4,
        delay: 0,
        delay_range: 0,
        time: 0,
        parameters,
    }
}

fn target_action(identifier: u16) -> MapAction {
    MapAction {
        identifier,
        kind: 3,
        tag: u32::MAX,
        flags: 4,
        delay: 0,
        delay_range: 0,
        time: 0,
        parameters: vec![],
    }
}

fn trigger_at(
    actions: &mut MapActions,
    w: &mut EngineWorld,
    time: i32,
) -> Result<u32, mandrake_sim::engine_rng::Unmodelled> {
    let mut rng = BungieRng::new(42);
    let mut sites = SiteCounts::default();
    let mut ctx = MapActionContext {
        world: w,
        rng: &mut EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        },
        time,
    };
    actions.trigger(0, &mut ctx)
}

#[test]
fn lead_always_retriggers_at_route_end_with_zero_target() {
    let leader = synthetic_monster(0, 10, 0, (10_000, 10_000));
    let subject = synthetic_monster(1, 11, 0, (10_200, 10_000));
    let mut w = synthetic_world(vec![leader, subject], 2_048, 0);

    let params = vec![
        param(b"subj", 2, &[11]),
        param(b"lead", 2, &[10]),
        param(b"mira", 6, &[0x100]),
        param(b"dera", 6, &[0x200]),
        param(b"mara", 6, &[0x300]),
        param(b"rata", 6, &[0x400]),
        param(b"type", 5, &[0]),
        param(b"wayp", 13, &[10_000, 10_000]),
        param(b"succ", 3, &[0x8002]),
    ];
    let mut actions = MapActions::default();
    actions.actions = vec![
        make_action(0x8001, 3, b"lead", params),
        target_action(0x8002),
    ];

    let first = trigger_at(&mut actions, &mut w, 0).expect("first lead trigger");
    assert_eq!(first, 5);
    assert_ne!(actions.actions[1].flags & FLAG_ACTIVE, 0);
    assert!(w.pending_orders.is_empty());

    let second = trigger_at(&mut actions, &mut w, 32)
        .expect("re-triggered ALWAYS lead at #way == count must read (0, 0) without stopping");
    assert_eq!(second, 1);
    assert_eq!(w.pending_orders.len(), 1);
    let dest = w.pending_orders[0].waypoints[0];
    assert!(
        dest.0 < 10_200 && dest.1 < 10_000,
        "re-triggered lead should move from subject toward (0, 0), got {dest:?}"
    );

    for bad_way in [-1, 16] {
        let mut bad_actions = actions.clone();
        bad_actions.actions[0]
            .parameters
            .retain(|p| p.name != "#way");
        bad_actions.actions[0]
            .parameters
            .push(param(b"#way", 5, &[bad_way]));
        let err = trigger_at(&mut bad_actions, &mut w, 64).expect_err("out-of-bounds #way");
        assert_eq!(err.site, draw_site::LEAD_ROUTE_INDEX_OUTSIDE);
    }
}

#[test]
fn lead_type_2_friendly_carried_object_succeeds_without_moving() {
    let leader = synthetic_monster(0, 10, 0, (10_000, 10_000));
    let subject = synthetic_monster(1, 11, 0, (10_200, 10_000));
    let friendly_carrier = synthetic_monster(2, 12, 0, (50_000, 50_000));
    let enemy_carrier = synthetic_monster(3, 13, 1, (50_000, 50_000));
    let mut w = synthetic_world(
        vec![leader, subject, friendly_carrier, enemy_carrier],
        2_048,
        0,
    );

    let mut obj = EngineObject::new(500, COLL);
    obj.identifier = 77;
    obj.kind = 4;
    obj.no_shape = true;
    w.projectiles.push(EngineProjectile {
        marker: usize::MAX,
        identifier: 77,
        definition: FourCC::new(*b"ball"),
        first_draw: 0,
        object: obj,
        position: (50_000, 50_000),
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    });
    w.combat_mut(2).carried = 500;

    let lead_params = || {
        vec![
            param(b"subj", 2, &[11]),
            param(b"lead", 2, &[10]),
            param(b"mira", 6, &[0x100]),
            param(b"dera", 6, &[0x200]),
            param(b"mara", 6, &[0x300]),
            param(b"rata", 6, &[0x400]),
            param(b"type", 5, &[2]),
            param(b"obje", 15, &[77]),
            param(b"succ", 3, &[0x8002]),
            param(b"gone", 3, &[0x8003]),
        ]
    };

    let mut friendly_actions = MapActions::default();
    friendly_actions.actions = vec![
        make_action(0x8001, 0, b"lead", lead_params()),
        target_action(0x8002),
        target_action(0x8003),
    ];
    let r = trigger_at(&mut friendly_actions, &mut w, 64).expect("friendly carried obje");
    assert_eq!(r, 5);
    assert_ne!(friendly_actions.actions[1].flags & FLAG_ACTIVE, 0);
    assert_eq!(friendly_actions.actions[2].flags & FLAG_ACTIVE, 0);
    assert!(
        w.pending_orders.is_empty(),
        "friendly carrier should skip waypoint movement"
    );
    assert!(
        !friendly_actions.actions[0]
            .parameters
            .iter()
            .any(|p| p.name == "#way"),
        "friendly carrier should return before writing #way state"
    );

    w.combat_mut(2).carried = -1;
    w.combat_mut(3).carried = 500;
    let mut enemy_actions = MapActions::default();
    enemy_actions.actions = vec![
        make_action(0x8001, 0, b"lead", lead_params()),
        target_action(0x8002),
        target_action(0x8003),
    ];
    let r = trigger_at(&mut enemy_actions, &mut w, 64).expect("enemy carried obje");
    assert_eq!(r, 1);
    assert_eq!(enemy_actions.actions[1].flags & FLAG_ACTIVE, 0);
    assert_eq!(enemy_actions.actions[2].flags & FLAG_ACTIVE, 0);
    assert_eq!(w.pending_orders.len(), 1);
    let dest = w.pending_orders[0].waypoints[0];
    assert!(
        dest.0 > 10_200 && dest.1 > 10_000,
        "enemy carrier should move leader toward (50_000, 50_000), got {dest:?}"
    );
}
