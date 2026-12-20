use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_math::{BungieRng, Fixed16, Vec3Fixed};
use mandrake_sim::combat::CombatEvent;
use mandrake_sim::draw_site;
use mandrake_sim::engine_move::{EngineMover, MovementDefinition};
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineRng, EngineScenery, EngineWorld, GameParameters,
    MonsterDefinition, MonsterFormation, SiteCounts,
};
use mandrake_sim::explosions::{Explosion, SceneryDamage, Victim, VictimObject};
use mandrake_sim::flight::DormantObject;
use mandrake_sim::map_actions::MapActions;
use mandrake_sim::passability::MeshCells;
use mandrake_sim::players::{Player, Team};
use mandrake_sim::projectile_groups::{EngineSpawn, ProjectileDescriptor, new_projectile};
use mandrake_sim::projectiles::{
    CollisionObject, FlightDefinition, FlightObject, FlightProjectile, FlightTerrain,
};
use mandrake_sim::statistics::Statistics;
use mandrake_sim::{Simulation, UnitEntity};
use mandrake_tag::object::{ObjectDefinition, ObjectPhysics};
use mandrake_tag::projectile::{
    DamageDefinition, ProjectileDefinition, ProjectileGroupDefinition, ProjectileGroupPart,
};
use mandrake_tag::{
    MapActionParameter, MapActionRecord, MeshMapActions, SequenceHeader, SequenceWorldBounds,
};

const OBJE: FourCC = FourCC::new(*b"obje");
const COLL: FourCC = FourCC::new(*b"coll");
const MONS: FourCC = FourCC::new(*b"mons");
const DETO: FourCC = FourCC::new(*b"deto");
const DGRP: FourCC = FourCC::new(*b"dgrp");
const WPRJ: FourCC = FourCC::new(*b"wprj");
const FGRP: FourCC = FourCC::new(*b"fgrp");
const FPRJ: FourCC = FourCC::new(*b"fprj");

fn minimal_obje(vitality: i16, flags: u16) -> ObjectDefinition {
    let mut raw = vec![0u8; 64];
    raw[0x00..0x02].copy_from_slice(&flags.to_be_bytes());
    raw[0x08..0x0a].copy_from_slice(&vitality.to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
    for off in (0x10..0x22).step_by(2) {
        raw[off..off + 2].copy_from_slice(&0x0100i16.to_be_bytes());
    }
    ObjectDefinition::from_bytes(OBJE, &raw).expect("valid obje")
}

fn minimal_sequence_header() -> SequenceHeader {
    SequenceHeader {
        flags: 0,
        number_of_views: 1,
        frames_per_view: 1,
        ticks_per_frame: 1,
        key_frame: 0,
        loop_frame: 0,
        field_24: 0,
        field_26: 0,
        world_bounds: SequenceWorldBounds {
            half_width: 0x80,
            top: 0x100,
            bottom: 0,
        },
    }
}

fn build_proj(
    tag: FourCC,
    flags: u32,
    damage: DamageDefinition,
    detonation_group: Option<FourCC>,
    collection: Option<FourCC>,
    stain_sequence: i16,
) -> ProjectileDefinition {
    let mut raw = vec![0u8; 256];
    raw[0x00..0x04].copy_from_slice(&flags.to_be_bytes());
    match collection {
        Some(c) => raw[0x04..0x08].copy_from_slice(&c.0),
        None => raw[0x04..0x08].fill(0xff),
    }
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&stain_sequence.to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    for off in [0x10, 0x14, 0x3c, 0x40, 0x5c, 0x60, 0x7c, 0x80, 0x90] {
        raw[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    raw[0x5c..0x60].fill(0);
    if let Some(det) = detonation_group {
        raw[0x10..0x14].copy_from_slice(&det.0);
    }
    raw[0x1c..0x20].copy_from_slice(&OBJE.0);
    raw[0x20..0x22].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x50..0x52].copy_from_slice(&30i16.to_be_bytes());
    raw[0x68..0x6a].copy_from_slice(&damage.damage_type.to_be_bytes());
    raw[0x6a..0x6c].copy_from_slice(&damage.flags.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&damage.damage_lower_bound.to_be_bytes());
    raw[0x6e..0x70].copy_from_slice(&damage.damage_delta.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&damage.radius_lower_bound.to_be_bytes());
    raw[0x72..0x74].copy_from_slice(&damage.radius_delta.to_be_bytes());
    raw[0x74..0x76].copy_from_slice(&damage.word_0c.to_be_bytes());
    raw[0x76..0x78].copy_from_slice(&damage.word_0e.to_be_bytes());
    ProjectileDefinition::from_bytes(tag, &raw).expect("valid proj")
}

fn build_group(tag: FourCC, projectile: FourCC) -> ProjectileGroupDefinition {
    let mut part_raw = vec![0u8; 0x20];
    part_raw[0x00..0x04].copy_from_slice(&projectile.0);
    part_raw[0x04..0x08].copy_from_slice(&1u32.to_be_bytes());
    part_raw[0x08..0x0a].copy_from_slice(&1i16.to_be_bytes());
    part_raw[0x0a..0x0c].copy_from_slice(&0i16.to_be_bytes());
    part_raw[0x14..0x16].copy_from_slice(&0xffffu16.to_be_bytes());
    part_raw[0x18..0x1c].fill(0xff);
    ProjectileGroupDefinition {
        tag_id: tag,
        flags: 0,
        mesh_effect: None,
        sound: None,
        local_group: None,
        parts: vec![ProjectileGroupPart {
            projectile: Some(projectile),
            projectile_18: None,
            raw: part_raw,
        }],
    }
}

fn build_monster_def(death_group: Option<FourCC>) -> MonsterDefinition {
    let mut raw = vec![0u8; 0x224];
    raw[0x04..0x08].copy_from_slice(&COLL.0);
    raw[0x84..0x88].copy_from_slice(&OBJE.0);
    for off in [0x3c, 0x18c, 0x194, 0x1a4, 0x1ac, 0x1ec, 0x208, 0x220] {
        raw[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    if let Some(g) = death_group {
        raw[0x1a4..0x1a8].copy_from_slice(&g.0);
        raw[0x194..0x198].copy_from_slice(&g.0);
    }
    let mut def = MonsterDefinition::from_bytes(MONS, &raw).expect("valid mons");
    def.object_vitality = 10;
    def.object_modifiers = [0x0100; 9];
    def
}

fn make_monster(
    index: usize,
    identifier: i16,
    obj_index: i32,
    position: (i32, i32),
    vitality: i32,
    team: i16,
    cell_link: u64,
) -> EngineMonster {
    let mut object = EngineObject::new(obj_index, COLL);
    object.identifier = identifier;
    object.kind = 2;
    object.owner = index as i16;
    object.vitality = vitality;
    object.max_vitality = vitality.max(10);
    object.sequence = 0;
    object.scale = 0x100;
    EngineMonster {
        index,
        identifier,
        first_draw: 0,
        definition: 0,
        object,
        mode: 1,
        anim_state: 0x1a,
        speed: 0,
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
        cell_link,
        flying_height: 0,
    }
}

fn base_world() -> EngineWorld {
    let mut w = EngineWorld::default();
    w.mesh_cells = (16, 16);
    w.cells = MeshCells {
        width: 16,
        height: 16,
        flags: vec![0u16; 16 * 16],
        models: vec![-1i16; 16 * 16],
    }
    .into();
    w.heights = vec![(0, -0x1000); 16 * 16].into();
    w.formation_globals.gameplay_version = 0x73c;
    w.collections.insert(COLL, vec![minimal_sequence_header()]);
    w.catalog.objects.insert(OBJE, minimal_obje(10, 0));
    w.players.teams = vec![Team::default(); 2];
    w.players.players = vec![
        Player {
            flags: 0,
            field_09: 0,
            team: 0,
            field_0b: 0,
            id: 0,
        },
        Player {
            flags: 0,
            field_09: 0,
            team: 1,
            field_0b: 0,
            id: 1,
        },
    ];
    w.statistics = Statistics::new_map(&w.players, &[]);
    w
}

fn insert_proj(w: &mut EngineWorld, def: ProjectileDefinition) {
    let tag = def.tag_id;
    let physics = ObjectPhysics {
        damage_modifiers: [0x0100; 9],
        ..ObjectPhysics::default()
    };
    let flight = FlightDefinition::new(
        &def,
        physics,
        SequenceWorldBounds {
            half_width: 0x80,
            top: 0x100,
            bottom: 0,
        },
    );
    w.catalog.insert_projectile(tag, def);
    w.catalog.flights.insert(tag, Arc::new(flight));
}

fn attach_units(sim: &mut Simulation) {
    for m in &sim.engine.monsters {
        if let Some(key) = m.unit_key() {
            let hp = Fixed16::from_i32(m.object.vitality);
            let max_hp = Fixed16::from_i32(m.object.max_vitality);
            let u = UnitEntity::new(
                key,
                MONS,
                m.team.max(0) as u8,
                Vec3Fixed::new(
                    Fixed16::from_i32(m.position.0 >> 9),
                    Fixed16::ZERO,
                    Fixed16::from_i32(m.position.1 >> 9),
                ),
                hp,
                max_hp,
            );
            sim.units.insert(key, u);
        }
    }
}

fn descriptor_at(definition: FourCC, position: [i32; 3]) -> ProjectileDescriptor {
    ProjectileDescriptor {
        definition,
        flags: 0,
        position,
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0x100,
        owner_monster: -1,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    }
}

fn minimal_collection_bytes() -> Vec<u8> {
    let mut data = vec![0u8; 320 + 128 + 64];
    data[0x80..0x84].copy_from_slice(&1i32.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&0i32.to_be_bytes());
    data[320 + 64..320 + 68].copy_from_slice(&128i32.to_be_bytes());
    let h = 320 + 128;
    data[h + 0x08..h + 0x0a].copy_from_slice(&1i16.to_be_bytes());
    data[h + 0x0a..h + 0x0c].copy_from_slice(&1i16.to_be_bytes());
    data[h + 0x0c..h + 0x0e].copy_from_slice(&1i16.to_be_bytes());
    data
}

fn minimal_mesh_with_stain_projectile_marker(proj_tag: FourCC) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let total_cells = 32usize * 32usize;
    let cells_len = total_cells * 12;
    let header_size = 1024usize;
    let palette_offset = cells_len;
    let palette_len = 32usize;
    let marker_offset = palette_offset + palette_len;
    let marker_len = 64usize;
    let mut data = vec![0u8; header_size + marker_offset + marker_len];

    data[0..4].copy_from_slice(b"test");
    data[4..8].copy_from_slice(&[0xff; 4]);
    data[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    data[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    data[12..16].copy_from_slice(&0u32.to_be_bytes());
    data[16..20].copy_from_slice(&(cells_len as u32).to_be_bytes());

    data[36..40].copy_from_slice(&1u32.to_be_bytes());
    data[40..44].copy_from_slice(&(palette_offset as u32).to_be_bytes());

    data[52..56].copy_from_slice(&1u32.to_be_bytes());
    data[56..60].copy_from_slice(&(marker_offset as u32).to_be_bytes());

    let p = header_size + palette_offset;
    data[p..p + 2].copy_from_slice(&9u16.to_be_bytes());
    data[p + 2..p + 4].copy_from_slice(&0u16.to_be_bytes());
    data[p + 4..p + 8].copy_from_slice(&proj_tag.0);
    data[p + 8..p + 10].copy_from_slice(&(-1i16).to_be_bytes());
    data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());

    let m = header_size + marker_offset;
    data[m..m + 4].copy_from_slice(&0u32.to_be_bytes());
    data[m + 4..m + 6].copy_from_slice(&9u16.to_be_bytes());
    data[m + 6..m + 8].copy_from_slice(&0u16.to_be_bytes());
    data[m + 8..m + 10].copy_from_slice(&1i16.to_be_bytes());
    data[m + 12..m + 16].copy_from_slice(&2048i32.to_be_bytes());
    data[m + 16..m + 20].copy_from_slice(&2048i32.to_be_bytes());
    data[m + 20..m + 24].copy_from_slice(&0i32.to_be_bytes());
    data
}

#[test]
fn c1_in_engine_stage_syncs_dormant_scenery_taken_cells_and_prunes_units() {
    let mut w = base_world();
    let blast_damage = DamageDefinition {
        damage_type: 9,
        flags: 0x1000,
        damage_lower_bound: 50,
        damage_delta: 0,
        radius_lower_bound: 0x0600,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0x0100,
    };
    insert_proj(
        &mut w,
        build_proj(DETO, 0x8000_0000, blast_damage, None, None, -1),
    );
    insert_proj(
        &mut w,
        build_proj(
            WPRJ,
            0,
            DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            Some(FGRP),
            Some(COLL),
            -1,
        ),
    );
    insert_proj(
        &mut w,
        build_proj(
            FPRJ,
            0,
            DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            None,
            Some(COLL),
            -1,
        ),
    );
    let inbu = FourCC::new(*b"inbu");
    w.catalog.groups.insert(inbu, build_group(inbu, DETO));
    w.catalog.groups.insert(FGRP, build_group(FGRP, FPRJ));

    w.monster_definitions.push(build_monster_def(None));
    let mut m0 = make_monster(0, 10, 100, (2048, 2048), 500, 0, 10);
    m0.object.flags |= 0x10_0000;
    let m1 = make_monster(1, 11, 101, (2100, 2048), 5, 1, 20);
    let m2 = make_monster(2, 12, 102, (6000, 6000), 5, 1, 25);
    w.monsters = vec![m0, m1, m2];
    w.cell_links = 100;

    let mut sc_obj = EngineObject::new(200, COLL);
    sc_obj.identifier = 200;
    sc_obj.kind = 4;
    sc_obj.vitality = 5;
    sc_obj.max_vitality = 5;
    w.scenery.push(EngineScenery {
        marker: 0,
        identifier: 200,
        first_draw: 0,
        object: sc_obj,
        position: (2060, 2048),
        facing: 0,
        scenery_flags: 0,
        projectile: Some(WPRJ),
        cell_link: 30,
        deleted: false,
    });
    w.scenery_damage.insert(
        200,
        SceneryDamage {
            flags: 0,
            destroyed_sequence: -1,
            damaged_group: None,
            destroyed_group: None,
            object_flags: 0,
            modifiers: [0x0100; 9],
            threshold: 0,
            largest_scale: 0x100,
            model_permutation: 0,
        },
    );

    let mut sim = Simulation::new(1);
    sim.set_engine_world(w);
    attach_units(&mut sim);
    sim.combat.flight.terrain = Some(FlightTerrain::flat(16, 16, 0));
    sim.combat.flight.scenery.push(CollisionObject {
        object: 200,
        unit: None,
        monster_index: None,
        kind: 1,
        x: 2060,
        y: 2048,
        z: 0,
        radius: 64,
        bottom: 0,
        top: 128,
        flag_2000: false,
    });
    let mut dorm_obj = EngineObject::new(201, COLL);
    dorm_obj.identifier = 201;
    dorm_obj.kind = 4;
    dorm_obj.vitality = 5;
    dorm_obj.max_vitality = 5;
    sim.combat.flight.dormant.push(DormantObject {
        definition: WPRJ,
        object: dorm_obj,
        position: [2070, 2048, 0],
        facing: 0,
        record_36: 0,
        flags_3d: 0,
        elevation: 0,
        cell_link: 40,
    });

    sim.engine.cells_changed = true;
    sim.combat.explosions.push(Explosion {
        definition: DETO,
        damage: DamageDefinition {
            damage_type: 9,
            flags: 0x1000,
            damage_lower_bound: 50,
            damage_delta: 0,
            radius_lower_bound: 0x600,
            radius_delta: 0,
            word_0c: 0x600,
            word_0e: 0x100,
        },
        reach: 0,
        radius: 0x600,
        victims: vec![
            Victim {
                object: VictimObject::Unit(11),
                index: 101,
                identifier: 11,
                kind: 2,
                distance: 10,
            },
            Victim {
                object: VictimObject::Scenery(0),
                index: 200,
                identifier: 200,
                kind: 4,
                distance: 20,
            },
            Victim {
                object: VictimObject::Dormant(201),
                index: 201,
                identifier: 201,
                kind: 4,
                distance: 30,
            },
        ],
        owner: 0,
        point: [2048, 2048, 0],
        created: 0,
        info: Some(mandrake_sim::explosions::ExplosionInfo {
            unit: mandrake_sim::statistics::UnitRef::NONE,
            attacker: -1,
            attacker_id: 0,
            velocity: [0; 3],
            flags: 0,
            mana: 0,
            factor_bits: 0,
            source: None,
        }),
        slot: 0,
        updating: false,
    });
    sim.step_with_commands();

    assert!(sim.engine_stop.is_none(), "{:?}", sim.engine_stop);
    assert!(sim.units.contains_key(&10));
    assert!(
        !sim.units.contains_key(&11),
        "victim killed through in_engine_stage must be pruned from Simulation::units"
    );
    assert!(sim.units.contains_key(&12));
    assert!(sim.combat.flight.dormant.is_empty());
    assert!(sim.combat.flight.scenery.iter().all(|c| c.object != 200));
    assert!(
        sim.combat
            .flight
            .flights
            .iter()
            .any(|p| p.definition == FPRJ)
    );
    assert!(
        !sim.engine.cells_changed,
        "update_explosions stage must flush cells_changed"
    );
}

#[test]
fn c2_chain_kill_with_map_actions_queues_and_drains_deleted_slots() {
    let initial_damage = DamageDefinition {
        damage_type: 0,
        flags: 0x1000,
        damage_lower_bound: 50,
        damage_delta: 0,
        radius_lower_bound: 0x0040,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0x0100,
    };
    let chain_damage = DamageDefinition {
        damage_type: 9,
        flags: 0x1000,
        damage_lower_bound: 50,
        damage_delta: 0,
        radius_lower_bound: 0x0600,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0x0100,
    };
    let deto_chain = FourCC::new(*b"detc");

    let build_pair_world = || {
        let mut w = base_world();
        insert_proj(
            &mut w,
            build_proj(DETO, 0x8000_0000, initial_damage, None, None, -1),
        );
        insert_proj(
            &mut w,
            build_proj(deto_chain, 0x8000_0000, chain_damage, None, None, -1),
        );
        w.catalog.groups.insert(DGRP, build_group(DGRP, deto_chain));
        w.monster_definitions.push(build_monster_def(Some(DGRP)));
        w.monster_definitions.push(build_monster_def(None));
        let mut m0 = make_monster(0, 10, 100, (2048, 2048), 5, 0, 10);
        m0.object.flags |= 0x10_0000;
        let mut m1 = make_monster(1, 11, 101, (2200, 2048), 5, 1, 20);
        m1.definition = 1;
        w.monsters = vec![m0, m1];
        let ma = MapActions::from_mesh(&MeshMapActions {
            actions: vec![
                MapActionRecord {
                    identifier: 1,
                    kind: 1,
                    tag: u32::from_be_bytes(*b"ctrl"),
                    flags: 1,
                    delay: 0,
                    delay_range: 0,
                    field_1c: 0,
                    time: 0,
                    param_offset: 0,
                    param_size: 0,
                    parameters: vec![
                        MapActionParameter {
                            kind: 2,
                            count: 1,
                            name: FourCC::new(*b"subj"),
                            values: vec![10],
                        },
                        MapActionParameter {
                            kind: 5,
                            count: 1,
                            name: FourCC::new(*b"kill"),
                            values: vec![0],
                        },
                    ],
                },
                MapActionRecord {
                    identifier: 2,
                    kind: 1,
                    tag: u32::from_be_bytes(*b"noop"),
                    flags: 0,
                    delay: 0,
                    delay_range: 0,
                    field_1c: 0,
                    time: 0,
                    param_offset: 0,
                    param_size: 0,
                    parameters: vec![],
                },
                MapActionRecord {
                    identifier: 3,
                    kind: 1,
                    tag: u32::from_be_bytes(*b"noop"),
                    flags: 0,
                    delay: 0,
                    delay_range: 0,
                    field_1c: 0,
                    time: 0,
                    param_offset: 0,
                    param_size: 0,
                    parameters: vec![],
                },
            ],
            param_buffer_le: Vec::new(),
        });
        w.map_actions = Some(ma);
        w.monster_map_actions.insert(0, 1);
        w.monster_map_actions.insert(1, 2);
        w
    };

    let mut w = build_pair_world();
    let mut r = BungieRng::new(1);
    let mut sites = SiteCounts::default();
    let mut rng = EngineRng {
        rng: &mut r,
        sites: &mut sites,
    };
    w.update_map_actions(0, &mut rng).expect(
        "chain-kill inside update_map_actions must not stop with DELETE_MONSTER_NO_ACTIONS",
    );
    let actions = w
        .map_actions
        .as_ref()
        .expect("map_actions must stay present");
    assert_eq!(actions.actions[1].identifier, 0);
    assert_eq!(actions.actions[2].identifier, 0);
    assert!(w.pending_deleted_map_actions.is_empty());

    let mut w2 = build_pair_world();
    let mut r2 = BungieRng::new(2);
    let mut sites2 = SiteCounts::default();
    let mut rng2 = EngineRng {
        rng: &mut r2,
        sites: &mut sites2,
    };
    let mut spawn = EngineSpawn {
        world: &mut w2,
        rng: &mut rng2,
        source: None,
        host: None,
    };
    new_projectile(&mut spawn, &descriptor_at(DETO, [2048, 2048, 0]))
        .expect("direct detonation chain-kill must preserve map_actions");
    let actions2 = w2
        .map_actions
        .as_ref()
        .expect("map_actions must not be dropped when restored before kill_monster_with_damage");
    assert_eq!(actions2.actions[1].identifier, 0);
    assert_eq!(actions2.actions[2].identifier, 0);
    assert!(w2.pending_deleted_map_actions.is_empty());

    w2.pending_deleted_map_actions.push(1);
    let cp = w2.clone_for_checkpoint();
    assert_eq!(cp.pending_deleted_map_actions, vec![1]);
}

#[test]
fn c4_map_load_stains_are_not_duplicated_on_tick_zero() {
    let proj_tag = FourCC::new(*b"stnp");
    let mesh_bytes = minimal_mesh_with_stain_projectile_marker(proj_tag);
    let coll_bytes = minimal_collection_bytes();
    let mut obje_bytes = vec![0u8; 64];
    obje_bytes[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
    let mut proj_bytes = vec![0u8; 256];
    proj_bytes[0x00..0x04].copy_from_slice(&0x8000_2081u32.to_be_bytes());
    proj_bytes[0x04..0x08].copy_from_slice(&COLL.0);
    proj_bytes[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    proj_bytes[0x0a..0x0c].copy_from_slice(&0i16.to_be_bytes());
    proj_bytes[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    for off in [0x10, 0x14, 0x3c, 0x40, 0x5c, 0x60, 0x7c, 0x80, 0x90] {
        proj_bytes[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    proj_bytes[0x1c..0x20].copy_from_slice(&OBJE.0);
    proj_bytes[0x20..0x22].copy_from_slice(&0x0100i16.to_be_bytes());
    proj_bytes[0x68..0x6a].copy_from_slice(&(-1i16).to_be_bytes());

    let tags = |group: [u8; 4], id: FourCC| -> Option<Vec<u8>> {
        match (group, id) {
            (g, i) if g == *b"proj" && i == proj_tag => Some(proj_bytes.clone()),
            (g, i) if g == *b"obje" && i == OBJE => Some(obje_bytes.clone()),
            (g, i) if g == *b".256" && i == COLL => Some(coll_bytes.clone()),
            _ => None,
        }
    };

    let mut sim = Simulation::command_line_game(1);
    sim.load_engine_map(&mesh_bytes, &tags, GameParameters::COMMAND_LINE)
        .expect("synthetic map load succeeds");
    assert_eq!(sim.combat.flight.stains.len(), 1);
    assert!(
        sim.engine
            .group_events
            .iter()
            .all(|e| !matches!(e, CombatEvent::StainMesh { .. })),
        "load stains must be drained out of engine.group_events"
    );

    sim.step_with_commands();
    assert_eq!(
        sim.combat.flight.stains.len(),
        1,
        "tick 0 must not duplicate map-load stains"
    );
    let stain_events = sim
        .drain_combat_events()
        .into_iter()
        .filter(|e| matches!(e, CombatEvent::StainMesh { .. }))
        .count();
    assert_eq!(stain_events, 1);
}

#[test]
fn c5_scenery_moved_syncs_to_flight_scenery_and_checkpoint() {
    let mut w = base_world();
    w.scenery_moved.push((200, 1234, 5678, 90));
    let cp = w.clone_for_checkpoint();
    assert_eq!(cp.scenery_moved, vec![(200, 1234, 5678, 90)]);

    let mut sim = Simulation::new(1);
    sim.set_engine_world(w);
    sim.combat.flight.scenery.push(CollisionObject {
        object: 200,
        unit: None,
        monster_index: None,
        kind: 1,
        x: 100,
        y: 200,
        z: 300,
        radius: 64,
        bottom: 0,
        top: 128,
        flag_2000: false,
    });

    sim.step_with_commands();
    assert!(sim.engine.scenery_moved.is_empty());
    let sc = &sim.combat.flight.scenery[0];
    assert_eq!((sc.x, sc.y, sc.z), (1234, 5678, 90));

    sim.engine.scenery_moved.push((200, 2222, 3333, 44));
    sim.engine
        .monsters
        .push(make_monster(0, 10, 100, (512, 512), 10, 0, 1));
    sim.engine.monster_definitions.push(build_monster_def(None));
    attach_units(&mut sim);
    let mut actions = None;
    let zero_damage = DamageDefinition {
        damage_type: -1,
        flags: 0,
        damage_lower_bound: 0,
        damage_delta: 0,
        radius_lower_bound: 0,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0,
    };
    sim.kill_engine_monster(
        (1, 1),
        &mut actions,
        (0, 10),
        0x26,
        &zero_damage,
        (0, [512, 512, 0]),
        None,
    )
    .expect("in_engine_stage succeeds");
    assert!(sim.engine.scenery_moved.is_empty());
    let sc = &sim.combat.flight.scenery[0];
    assert_eq!((sc.x, sc.y, sc.z), (2222, 3333, 44));
}

#[test]
fn c6_rugby_goal_crossing_scores_fades_and_queues_sounds() {
    let mut w = base_world();
    w.game_type = 10;
    w.local_player = 0;
    insert_proj(
        &mut w,
        build_proj(
            WPRJ,
            0,
            DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            None,
            Some(COLL),
            -1,
        ),
    );
    w.flag_data.new_goal(0, &[(1024, 8192), (1024, 0)]);
    w.flag_data.new_goal(1, &[(4096, 0), (4096, 8192)]);

    let ball_obj = 300;
    let slot = w
        .flag_data
        .new_flag(ball_obj, Some(WPRJ), 0, -1, 0, 0, (3072, 2048));
    assert_eq!(slot, 0);

    let mut shape = EngineObject::new(ball_obj, COLL);
    shape.identifier = 300;
    shape.kind = 3;
    shape.owner = 0;
    let mut flight = FlightProjectile {
        id: 1,
        index: 0,
        definition: WPRJ,
        owner: 0,
        owner_monster: -1,
        target: None,
        target_monster: -1,
        target_point: None,
        facing: 0,
        elevation: 0,
        lifetime: 60,
        moves: 0,
        fuse_threshold: 0,
        countdown: 0,
        engine: true,
        stain_point: [0; 2],
        trail_counter: 0,
        trail_count: 0,
        trail_threshold: 0,
        record_flags: 0,
        record_0a: mandrake_sim::statistics::UnitRef::NONE,
        record_0e: 0x100,
        record_36: 0,
        launched_tick: 0,
        object: FlightObject {
            x: 3072,
            y: 2048,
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
            radius: 64,
            bottom: 0,
            top: 128,
        },
        shape: Some(shape),
        cell_link: 50,
        woken: false,
        homing_speed: 0,
        homing_nearest: None,
        lightning: None,
        relinked: false,
        created_at: None,
    };

    let mut sim = Simulation::new(1);
    w.statistics.countdown = 1;
    sim.set_engine_world(w);
    sim.combat.flight.flights.push(Box::new(flight.clone()));
    sim.combat.flight.terrain = Some(FlightTerrain::flat(16, 16, 0));

    sim.step_with_commands();
    assert_eq!(sim.engine.statistics.team_scores[0].score, 0);
    assert!(sim.engine.game.game_sound_requests.is_empty());
    assert!(sim.engine.flag_data.records[0].is_some());

    flight.object.x = 5120;
    sim.combat.flight.flights.clear();
    sim.combat.flight.flights.push(Box::new(flight.clone()));
    sim.engine.statistics.countdown = 1;
    sim.step_with_commands();
    assert_eq!(sim.engine.statistics.team_scores[0].score, 1);
    assert_eq!(sim.engine.statistics.team_scores[0].score_tick, 1);
    assert_eq!(sim.engine.statistics.team_scores[0].field_0c, 1);
    assert!(sim.engine.game.game_sound_requests.contains(&0x17));
    assert!(sim.engine.flag_data.records[0].is_none());
    assert!(sim.combat.flight.flights.is_empty());
    assert_eq!(sim.engine.fade_records.len(), 1);
    assert_eq!(sim.engine.fade_records[0].object.sub_limit, 30);

    sim.engine.game.game_sound_requests.clear();
    sim.engine
        .flag_data
        .new_flag(301, Some(WPRJ), 1, -1, 0, 0, (5120, 2048));
    sim.engine.statistics.countdown = 1;
    sim.step_with_commands();
    assert_eq!(
        sim.engine.statistics.team_scores[1].score, 0,
        "crossing own goal must not score"
    );

    sim.engine.flag_data.records[0].as_mut().unwrap().position = (0, 2048);
    sim.engine.statistics.countdown = 1;
    sim.step_with_commands();
    assert_eq!(sim.engine.statistics.team_scores[1].score, 1);
    assert!(sim.engine.game.game_sound_requests.contains(&0x18));
}

#[test]
fn c7_engine_area_damage_mid_kill_guard_bucketing_and_non_instant_accel() {
    let mut w = base_world();
    let area_damage = DamageDefinition {
        damage_type: 0,
        flags: 0x1000,
        damage_lower_bound: 5,
        damage_delta: 0,
        radius_lower_bound: 0x0600,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0x0100,
    };
    insert_proj(
        &mut w,
        build_proj(DETO, 0x8000_0000, area_damage, None, None, -1),
    );
    w.monster_definitions.push(build_monster_def(None));
    w.monsters
        .push(make_monster(0, 10, 100, (2048, 2048), 0, 0, 10));

    let mut r = BungieRng::new(1);
    let mut sites = SiteCounts::default();
    let mut rng = EngineRng {
        rng: &mut r,
        sites: &mut sites,
    };
    let mut spawn = EngineSpawn {
        world: &mut w,
        rng: &mut rng,
        source: None,
        host: None,
    };
    let err = new_projectile(&mut spawn, &descriptor_at(DETO, [2048, 2048, 0])).unwrap_err();
    assert_eq!(err.site, draw_site::DAMAGE_AMOUNT);

    let mut w2 = base_world();
    let multi_cell_damage = DamageDefinition {
        damage_type: 0,
        flags: 0x1000,
        damage_lower_bound: 100,
        damage_delta: 0,
        radius_lower_bound: 0x0600,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0x0100,
    };
    insert_proj(
        &mut w2,
        build_proj(DETO, 0x8000_0000, multi_cell_damage, None, None, -1),
    );
    insert_proj(
        &mut w2,
        build_proj(
            WPRJ,
            0,
            DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            Some(FGRP),
            Some(COLL),
            -1,
        ),
    );
    insert_proj(
        &mut w2,
        build_proj(
            FPRJ,
            0,
            DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            None,
            Some(COLL),
            -1,
        ),
    );
    w2.catalog.groups.insert(FGRP, build_group(FGRP, FPRJ));
    w2.catalog.objects.insert(OBJE, minimal_obje(10, 0));
    let mut dorm_obj = EngineObject::new(201, COLL);
    dorm_obj.identifier = 201;
    dorm_obj.kind = 4;
    dorm_obj.flags = 0x110;
    dorm_obj.vitality = 10;
    dorm_obj.max_vitality = 10;
    w2.dormant_objects.push(DormantObject {
        definition: WPRJ,
        object: dorm_obj,
        position: [2200, 2048, 0],
        facing: 0,
        record_36: 0,
        flags_3d: 0,
        elevation: 0,
        cell_link: 20,
    });
    w2.monster_definitions.push(build_monster_def(None));
    w2.monsters = vec![
        make_monster(0, 10, 100, (1600, 2048), 500, 0, 10),
        make_monster(1, 11, 101, (2600, 2048), 500, 1, 15),
        make_monster(2, 12, 102, (6000, 6000), 500, 1, 25),
    ];
    let headers = vec![minimal_sequence_header()];
    let move_def = MovementDefinition::from_tags(
        MONS,
        &w2.monster_definitions[0].ai.raw,
        &headers,
        w2.formation_globals.gameplay_version,
    )
    .expect("valid movement def");
    let cells = (*w2.cells).clone();
    w2.movers = w2
        .monsters
        .iter()
        .map(|m| {
            let mut mv = EngineMover::new(move_def.clone(), m.position.0, m.position.1, 0);
            mv.place(&cells);
            mv.monster_index = Some(m.index);
            mv.block = None;
            Some(Box::new(mv))
        })
        .collect();

    let mut r2 = BungieRng::new(2);
    let mut sites2 = SiteCounts::default();
    let mut rng2 = EngineRng {
        rng: &mut r2,
        sites: &mut sites2,
    };
    let mut spawn2 = EngineSpawn {
        world: &mut w2,
        rng: &mut rng2,
        source: None,
        host: None,
    };
    new_projectile(&mut spawn2, &descriptor_at(DETO, [2048, 2048, 0]))
        .expect("multi-cell area damage succeeds");

    assert!(w2.monsters[0].object.vitality < 500);
    assert!(w2.monsters[1].object.vitality < 500);
    assert_eq!(w2.monsters[2].object.vitality, 500);
    assert!(w2.dormant_objects.is_empty());
    assert!(w2.projectile_records.iter().any(|p| p.definition == FPRJ));
}
