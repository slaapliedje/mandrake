use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_math::{BungieRng, Fixed16, Vec3Fixed};
use mandrake_sim::combat::CombatEvent;
use mandrake_sim::draw_site;
use mandrake_sim::engine_move::{EngineMover, MovementDefinition};
use mandrake_sim::engine_rng::{
    DRAW_LOG, EngineMonster, EngineObject, EngineRng, EngineScenery, EngineWorld,
    MonsterDefinition, MonsterFormation, SiteCounts,
};
use mandrake_sim::explosions::{SceneryDamage, VictimObject};
use mandrake_sim::map_actions::MapActions;
use mandrake_sim::passability::MeshCells;
use mandrake_sim::projectile_groups::{EngineSpawn, ProjectileDescriptor, new_projectile};
use mandrake_sim::projectiles::{FlightDefinition, FlightTerrain};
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
const RGRP: FourCC = FourCC::new(*b"rgrp");
const RPRJ: FourCC = FourCC::new(*b"rprj");
const FGRP: FourCC = FourCC::new(*b"fgrp");
const FPRJ: FourCC = FourCC::new(*b"fprj");
const IGRP: FourCC = FourCC::new(*b"igrp");
const SGRP: FourCC = FourCC::new(*b"sgrp");

fn minimal_obje() -> ObjectDefinition {
    let mut raw = vec![0u8; 64];
    raw[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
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

struct ProjSpec {
    tag: FourCC,
    flags: u32,
    impact_frequency: u16,
    damage: DamageDefinition,
    detonation_group: Option<FourCC>,
    group_0: Option<FourCC>,
    projectile_5c: Option<FourCC>,
    collection: Option<FourCC>,
    stain_sequence: i16,
}

impl Default for ProjSpec {
    fn default() -> Self {
        Self {
            tag: DETO,
            flags: 0x8000_0000,
            impact_frequency: 0,
            damage: DamageDefinition {
                damage_type: -1,
                flags: 0,
                damage_lower_bound: 0,
                damage_delta: 0,
                radius_lower_bound: 0,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            detonation_group: None,
            group_0: None,
            projectile_5c: None,
            collection: None,
            stain_sequence: -1,
        }
    }
}

fn build_proj(spec: ProjSpec) -> ProjectileDefinition {
    let mut raw = vec![0u8; 256];
    raw[0x00..0x04].copy_from_slice(&spec.flags.to_be_bytes());
    match spec.collection {
        Some(c) => raw[0x04..0x08].copy_from_slice(&c.0),
        None => raw[0x04..0x08].fill(0xff),
    }
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&spec.stain_sequence.to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    for off in [0x10, 0x14, 0x3c, 0x40, 0x5c, 0x60, 0x7c, 0x80, 0x90] {
        raw[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    if let Some(p5c) = spec.projectile_5c {
        raw[0x5c..0x60].copy_from_slice(&p5c.0);
    } else {
        raw[0x5c..0x60].copy_from_slice(&[0; 4]);
    }
    if let Some(g0) = spec.group_0 {
        raw[0x60..0x64].copy_from_slice(&g0.0);
    }
    if let Some(det) = spec.detonation_group {
        raw[0x10..0x14].copy_from_slice(&det.0);
    }
    raw[0x1c..0x20].copy_from_slice(&OBJE.0);
    raw[0x20..0x22].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x2a..0x2c].copy_from_slice(&spec.impact_frequency.to_be_bytes());
    raw[0x50..0x52].copy_from_slice(&30i16.to_be_bytes());
    raw[0x68..0x6a].copy_from_slice(&spec.damage.damage_type.to_be_bytes());
    raw[0x6a..0x6c].copy_from_slice(&spec.damage.flags.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&spec.damage.damage_lower_bound.to_be_bytes());
    raw[0x6e..0x70].copy_from_slice(&spec.damage.damage_delta.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&spec.damage.radius_lower_bound.to_be_bytes());
    raw[0x72..0x74].copy_from_slice(&spec.damage.radius_delta.to_be_bytes());
    raw[0x74..0x76].copy_from_slice(&spec.damage.word_0c.to_be_bytes());
    raw[0x76..0x78].copy_from_slice(&spec.damage.word_0e.to_be_bytes());
    ProjectileDefinition::from_bytes(spec.tag, &raw).expect("valid proj")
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

fn register_proj(w: &mut EngineWorld, def: ProjectileDefinition) {
    let flight = FlightDefinition::new(
        &def,
        ObjectPhysics::default(),
        SequenceWorldBounds::default(),
    );
    w.catalog.flights.insert(def.tag_id, Arc::new(flight));
    w.catalog.insert_projectile(def.tag_id, def);
}

fn build_monster_def(
    death_group: Option<FourCC>,
    impact_group: Option<FourCC>,
    fire_modifier: i16,
    max_mana: i16,
) -> MonsterDefinition {
    let mut raw = vec![0u8; 0x240];
    for off in [
        0x3c, 0x18c, 0x194, 0x1a0, 0x1a4, 0x1ac, 0x1e4, 0x1e8, 0x1ec, 0x210, 0x220,
    ] {
        raw[off..off + 4].fill(0xff);
    }
    if let Some(g) = death_group {
        raw[0x194..0x198].copy_from_slice(&g.0);
        raw[0x1a4..0x1a8].copy_from_slice(&g.0);
    }
    if let Some(g) = impact_group {
        raw[0x1a0..0x1a4].copy_from_slice(&g.0);
    }
    raw[0x1e..0x20].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x84..0x88].copy_from_slice(&OBJE.0);
    raw[0x214..0x216].copy_from_slice(&max_mana.to_be_bytes());
    let mut def = MonsterDefinition::from_bytes(MONS, &raw).expect("valid mons");
    def.object_modifiers = [0x100; 9];
    def.object_modifiers[4] = fire_modifier;
    def.object_vitality = 100;
    def.object_threshold = 0;
    def
}

fn build_world(with_fire: bool) -> EngineWorld {
    let mut w = EngineWorld::default();
    w.mesh_cells = (16, 16);
    w.cells = MeshCells {
        width: 16,
        height: 16,
        flags: vec![0x0044u16; 16 * 16],
        models: vec![-1i16; 16 * 16],
    }
    .into();
    w.heights = vec![(0, -0x1000); 16 * 16].into();
    w.formation_globals.gameplay_version = mandrake_sim::gameplay::GAMEPLAY_1_8_5;
    w.collections.insert(COLL, vec![minimal_sequence_header()]);
    w.catalog.objects.insert(OBJE, minimal_obje());
    if with_fire {
        w.mesh_flags |= 0x0100_0000;
        w.fire_timer = Some(100);
    }
    w
}

fn add_monster(
    w: &mut EngineWorld,
    def_index: usize,
    identifier: i16,
    position: (i32, i32),
    vitality: i32,
    team: i16,
) -> usize {
    let idx = w.monsters.len();
    let obj_index = 100 + idx as i32;
    let link = w.next_cell_link();
    let mut obj = EngineObject::new(obj_index, COLL);
    obj.identifier = identifier;
    obj.kind = 2;
    obj.owner = idx as i16;
    obj.sequence = 0;
    obj.scale = 0x100;
    obj.flags = 0x0040_0400;
    obj.vitality = vitality;
    obj.max_vitality = vitality;
    w.monsters.push(EngineMonster {
        index: idx,
        identifier,
        first_draw: 0,
        definition: def_index,
        object: obj,
        mode: 1,
        anim_state: 0x1a,
        speed: 0x40,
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
        cell_link: link,
        flying_height: 0,
    });
    w.combat_mut(idx).mana = w.monster_definitions[def_index].ai.word(0x214);
    idx
}

fn add_scenery(
    w: &mut EngineWorld,
    obj_index: i32,
    position: (i32, i32),
    vitality: i32,
    destroyed_group: Option<FourCC>,
    mark_impassable: bool,
) -> usize {
    let idx = w.scenery.len();
    let link = w.next_cell_link();
    let mut obj = EngineObject::new(obj_index, COLL);
    obj.identifier = (2000 + idx) as i16;
    obj.kind = 1;
    obj.sequence = 0;
    obj.scale = 0x100;
    obj.flags = 0x510;
    obj.vitality = vitality;
    obj.max_vitality = vitality;
    let scen_flags = if mark_impassable { 0x80 } else { 0 };
    w.scenery.push(EngineScenery {
        marker: idx,
        identifier: obj.identifier,
        first_draw: 0,
        object: obj,
        position,
        facing: 0,
        scenery_flags: scen_flags,
        projectile: None,
        cell_link: link,
        deleted: false,
    });
    w.scenery_damage.insert(
        obj_index,
        SceneryDamage {
            flags: scen_flags,
            destroyed_sequence: -1,
            damaged_group: None,
            destroyed_group,
            object_flags: 0,
            modifiers: [0x100; 9],
            threshold: 0,
            largest_scale: 0x100,
            model_permutation: 0,
        },
    );
    idx
}

fn attach_sim_units(sim: &mut Simulation) {
    let ids: Vec<(usize, u32, i32, (i32, i32))> = sim
        .engine
        .monsters
        .iter()
        .filter(|m| m.identifier != 0)
        .map(|m| {
            (
                m.index,
                u32::from(m.identifier as u16),
                m.object.vitality,
                m.position,
            )
        })
        .collect();
    let cells = (*sim.engine.cells).clone();
    let raw_mons = sim.engine.monster_definitions[0].ai.raw.clone();
    let headers = vec![minimal_sequence_header()];
    let move_def = MovementDefinition::from_tags(
        MONS,
        &raw_mons,
        &headers,
        sim.engine.formation_globals.gameplay_version,
    )
    .expect("valid movement def");
    for (idx, id, hp, pos) in ids {
        let mut u = UnitEntity::new(
            id,
            MONS,
            0,
            Vec3Fixed::new(
                Fixed16::from_i32(pos.0 >> 9),
                Fixed16::ZERO,
                Fixed16::from_i32(pos.1 >> 9),
            ),
            Fixed16::from_i32(hp),
            Fixed16::from_i32(hp),
        );
        let mut mv = EngineMover::new(move_def.clone(), pos.0, pos.1, 0);
        mv.place(&cells);
        mv.monster_index = Some(idx);
        mv.block = None;
        u.engine = Some(Box::new(mv));
        sim.units.insert(id, u);
    }
    sim.combat.flight.terrain = Some(FlightTerrain::flat(16, 16, 0));
}

fn ctrl_kill_actions(subject_id: i16) -> MapActions {
    let entry = MapActionRecord {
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
                values: vec![i32::from(subject_id)],
            },
            MapActionParameter {
                kind: 5,
                count: 1,
                name: FourCC::new(*b"kill"),
                values: vec![0],
            },
        ],
    };
    MapActions::from_mesh(&MeshMapActions {
        actions: vec![entry],
        param_buffer_le: Vec::new(),
    })
}

fn run_single_spawn(
    w: &mut EngineWorld,
    rng: &mut BungieRng,
    desc: &ProjectileDescriptor,
) -> (Option<i32>, Vec<u32>) {
    let mut sites = SiteCounts::default();
    DRAW_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
    let made = new_projectile(
        &mut EngineSpawn {
            world: w,
            rng: &mut EngineRng {
                rng,
                sites: &mut sites,
            },
            source: None,
            host: None,
        },
        desc,
    )
    .expect("detonate_engine_record must not stop");
    let log: Vec<u32> = DRAW_LOG
        .with(|l| l.borrow_mut().take())
        .unwrap()
        .into_iter()
        .map(|(s, _)| s)
        .collect();
    (made, log)
}

#[test]
fn engine_record_delayed_explosion_on_ctrl_kill_syncs_into_simulation() {
    let mut w = build_world(false);
    let dmg = DamageDefinition {
        damage_type: 0,
        flags: mandrake_tag::projectile::DAMAGE_FLAG_DELAYED_EXPLOSION,
        damage_lower_bound: 200,
        damage_delta: 0,
        radius_lower_bound: 0x400,
        radius_delta: 0x100,
        word_0c: 0x400,
        word_0e: 0x100,
    };
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000,
            damage: dmg,
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(DGRP, build_group(DGRP, DETO));
    w.monster_definitions
        .push(build_monster_def(Some(DGRP), None, 0x100, 0));
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));

    let killer_target = add_monster(&mut w, 0, 100, (2048, 2048), 50, 0);
    let _near_victim = add_monster(&mut w, 1, 101, (2200, 2048), 50, 1);
    let _far_bystander = add_monster(&mut w, 1, 102, (6000, 6000), 50, 1);
    let near_scenery = add_scenery(&mut w, 500, (2100, 2048), 50, None, false);
    assert_eq!(killer_target, 0);
    w.map_actions = Some(ctrl_kill_actions(100));

    let mut sim = Simulation::new(42);
    sim.set_engine_world(w);
    attach_sim_units(&mut sim);

    DRAW_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
    sim.step_with_commands();
    let draws: Vec<u32> = DRAW_LOG
        .with(|l| l.borrow_mut().take())
        .unwrap()
        .into_iter()
        .map(|(s, _)| s)
        .collect();

    assert_eq!(sim.engine_stop, None);
    assert!(
        draws.contains(&draw_site::DELAYED_EXPLOSION_RADIUS),
        "delayed explosion must draw its radius: {draws:x?}"
    );
    assert!(!sim.units.contains_key(&100), "ctrl-killed monster pruned");
    assert!(
        !sim.units.contains_key(&101),
        "nearby monster killed when stage 10 update_explosions ticks the synced explosion"
    );
    assert!(
        sim.units.contains_key(&102),
        "out-of-range monster unharmed"
    );
    assert!(
        sim.engine.scenery[near_scenery].deleted,
        "nearby scenery destroyed by synced explosion"
    );
    assert_eq!(
        sim.combat.explosions.len(),
        1,
        "explosion stays active while reach < rolled radius"
    );
    sim.step_with_commands();
    assert_eq!(sim.engine_stop, None);
    assert!(
        sim.combat.explosions.is_empty(),
        "explosion completes once reach reaches rolled radius"
    );
}

#[test]
fn engine_record_instant_area_damage_hits_monster_and_scenery_and_respects_self_exclusion() {
    let mut w = build_world(false);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: FPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(SGRP, build_group(SGRP, FPRJ));
    let dmg = DamageDefinition {
        damage_type: 0,
        flags: mandrake_tag::projectile::DAMAGE_FLAG_AREA | 0x2000,
        damage_lower_bound: 500,
        damage_delta: 16,
        radius_lower_bound: 0x400,
        radius_delta: 0x80,
        word_0c: 0,
        word_0e: 0x100,
    };
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000,
            damage: dmg,
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));

    let owner_idx = add_monster(&mut w, 0, 200, (2048, 2048), 100, 0);
    let victim_idx = add_monster(&mut w, 0, 201, (2200, 2048), 50, 1);
    let scen_idx = add_scenery(&mut w, 600, (2150, 2048), 10, Some(SGRP), true);
    w.cells.mark_scenery(2150, 2048, 0x100);

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: owner_idx as i16,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };

    let mut rng = BungieRng::new(99);
    let (made, draws) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);

    let freq_pos = draws
        .iter()
        .position(|&s| s == draw_site::PROJECTILE_FREQUENCY)
        .expect("frequency draw");
    let area_pos = draws
        .iter()
        .position(|&s| s == draw_site::AREA_DAMAGE_RADIUS)
        .expect("area radius draw");
    let dmg_pos = draws
        .iter()
        .position(|&s| s == draw_site::DAMAGE_AMOUNT)
        .expect("damage amount draw");
    assert!(freq_pos < area_pos && area_pos < dmg_pos);

    assert_eq!(
        w.monsters[owner_idx].identifier, 200,
        "flag 0x2000 must exclude owner monster from area damage"
    );
    assert_eq!(w.monsters[owner_idx].object.vitality, 100);
    assert_eq!(
        w.monsters[victim_idx].identifier, 0,
        "nearby enemy monster killed by instant area damage"
    );
    assert!(w.scenery[scen_idx].deleted, "nearby scenery destroyed");
    assert!(w.scenery_taken.contains(&600));
    assert!(w.cells_changed);
    assert!(
        w.projectile_records.iter().any(|p| p.definition == FPRJ),
        "scenery destroyed_group spawned its projectile"
    );
    assert!(
        w.group_events
            .iter()
            .any(|e| matches!(e, CombatEvent::UnitKilled { unit_id: 201, .. }))
    );
}

#[test]
fn engine_record_single_target_damage_no_target_is_noop_and_clears_mana() {
    let mut w = build_world(false);
    let dmg = DamageDefinition {
        damage_type: 0,
        flags: 0x0400,
        damage_lower_bound: 100,
        damage_delta: 50,
        radius_lower_bound: 0,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0,
    };
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000 | 0x0040_0000,
            damage: dmg,
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 120));
    let owner_idx = add_monster(&mut w, 0, 300, (2048, 2048), 100, 0);
    assert_eq!(w.combat(owner_idx).mana, 120);

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: owner_idx as i16,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };
    let mut rng = BungieRng::new(7);
    let (made, draws) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);
    assert_eq!(
        w.combat(owner_idx).mana,
        0,
        "mana cleared even when target == -1"
    );
    assert!(
        !draws.contains(&draw_site::DAMAGE_AMOUNT),
        "single-target with target == -1 makes zero damage draws"
    );
}

#[test]
fn engine_record_single_target_damage_hits_target_and_overrides_group() {
    let mut w = build_world(false);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: FPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: RPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(FGRP, build_group(FGRP, FPRJ));
    w.catalog.groups.insert(IGRP, build_group(IGRP, RPRJ));
    let dmg = DamageDefinition {
        damage_type: 5,
        flags: 0x4000,
        damage_lower_bound: 10,
        damage_delta: 4,
        radius_lower_bound: 0,
        radius_delta: 0,
        word_0c: 0,
        word_0e: 0,
    };
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000,
            damage: dmg,
            detonation_group: Some(FGRP),
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, Some(IGRP), 0x100, 0));
    let target_idx = add_monster(&mut w, 0, 305, (2048, 2048), 200, 1);

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: -1,
        parent: -1,
        owner_object: -1,
        target: target_idx as i16,
        target_point: [0; 3],
    };
    let mut rng = BungieRng::new(11);
    let (made, draws) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);
    assert!(draws.contains(&draw_site::DAMAGE_AMOUNT));
    assert!(w.monsters[target_idx].object.vitality < 200);
    assert!(
        w.projectile_records.iter().any(|p| p.definition == RPRJ),
        "victim impact group overrode projectile detonation group"
    );
    assert!(
        !w.projectile_records.iter().any(|p| p.definition == FPRJ),
        "detonation group must not launch when overridden by impact group"
    );
}

#[test]
fn engine_record_fire_starts_fire_and_flee_order() {
    let mut w = build_world(true);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000 | 0x1000_0000,
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));
    let scared = add_monster(&mut w, 0, 400, (2560, 2048), 100, 0);

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: scared as i16,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };
    let mut rng = BungieRng::new(123);
    let (made, draws) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);

    let fire_sites: Vec<u32> = draws
        .iter()
        .copied()
        .filter(|s| {
            matches!(
                *s,
                draw_site::PROJECTILE_FREQUENCY
                    | draw_site::FIRE_START_CHANCE
                    | draw_site::FIRE_LIFETIME
                    | draw_site::FIRE_FLAME
                    | draw_site::FIRE_SMOKE
            )
        })
        .collect();
    assert_eq!(
        fire_sites,
        vec![
            draw_site::PROJECTILE_FREQUENCY,
            draw_site::FIRE_START_CHANCE,
            draw_site::FIRE_LIFETIME,
            draw_site::FIRE_FLAME,
            draw_site::FIRE_SMOKE,
        ]
    );
    assert_eq!(w.fire.cells.iter().flatten().count(), 1);
    let cell = w.fire.cells[0].expect("fire cell started");
    assert_eq!(
        (cell.x, cell.y, cell.owner, cell.owner_identifier),
        (4, 4, 0, 400)
    );
    assert_eq!(w.fire.groups.iter().flatten().count(), 2);
    assert_ne!(w.cells.cell_flags(4, 4) & 0x200, 0);
    assert_ne!(w.monsters[scared].flags & 0x20, 0);
    assert_eq!(w.pending_orders.len(), 1);
    assert_eq!(w.pending_orders[0].monster, scared);
}

#[test]
fn engine_record_replacement_spawns_group_and_projectile_and_caps_recursion() {
    let mut w = build_world(true);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: FPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: RPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(RGRP, build_group(RGRP, FPRJ));
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000 | 0x1000_0000,
            impact_frequency: 0xffff,
            damage: DamageDefinition {
                damage_type: 0,
                flags: mandrake_tag::projectile::DAMAGE_FLAG_DELAYED_EXPLOSION,
                damage_lower_bound: 100,
                damage_delta: 0,
                radius_lower_bound: 0x200,
                radius_delta: 0x100,
                word_0c: 0x100,
                word_0e: 0,
            },
            group_0: Some(RGRP),
            projectile_5c: Some(RPRJ),
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));
    let target = add_monster(&mut w, 0, 500, (3072, 2048), 100, 1);

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [30, 40, 0],
        facing: 0x1234,
        elevation: 0x0100,
        word_1c: 0,
        owner_monster: -1,
        parent: -1,
        owner_object: -1,
        target: target as i16,
        target_point: [0; 3],
    };
    let mut rng = BungieRng::new(55);
    let (made, draws) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);
    assert!(
        w.explosions.is_empty(),
        "replaced record must skip cause_damage"
    );
    assert!(
        w.fire.cells.is_empty(),
        "replaced record must skip try_to_start_fire"
    );
    assert!(
        !draws.contains(&draw_site::DELAYED_EXPLOSION_RADIUS)
            && !draws.contains(&draw_site::FIRE_START_CHANCE)
    );
    assert!(w.projectile_records.iter().any(|p| p.definition == FPRJ));
    let spawned_5c = w
        .projectile_records
        .iter()
        .find(|p| p.definition == RPRJ)
        .expect("projectile_5c spawned");
    assert_eq!(spawned_5c.target_monster, target as i16);
    assert!(
        !w.projectile_records.iter().any(|p| p.definition == DETO),
        "replaced record deleted"
    );

    let loop_tag = FourCC::new(*b"loop");
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: loop_tag,
            flags: 0x8000_0000,
            impact_frequency: 0xffff,
            projectile_5c: Some(loop_tag),
            ..Default::default()
        }),
    );
    let loop_desc = ProjectileDescriptor {
        definition: loop_tag,
        ..desc
    };
    let (made, _) = run_single_spawn(&mut w, &mut rng, &loop_desc);
    assert_eq!(made, None);
    assert!(
        !w.projectile_records
            .iter()
            .any(|p| p.definition == loop_tag),
        "self-replacing projectile terminates cleanly at recursion cap"
    );
}

#[test]
fn engine_record_shows_hidden_owner_and_skips_dead_owner() {
    let mut w = build_world(false);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000 | 0x0800_0000,
            ..Default::default()
        }),
    );
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));
    let owner = add_monster(&mut w, 0, 600, (2048, 2048), 100, 0);
    w.monsters[owner].flags |= 0x4200_0000;
    w.monsters[owner].object.no_shape = true;
    w.monsters[owner].object.z = -999;

    let desc = ProjectileDescriptor {
        definition: DETO,
        flags: 0,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: owner as i16,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };
    let mut rng = BungieRng::new(77);
    let (made, _) = run_single_spawn(&mut w, &mut rng, &desc);
    assert_eq!(made, None);
    assert_eq!(w.monsters[owner].flags & 0x4200_0000, 0);
    assert!(!w.monsters[owner].object.no_shape);
    assert_eq!(w.monsters[owner].object.z, 0);

    let lethal_tag = FourCC::new(*b"leth");
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: lethal_tag,
            flags: 0x8000_0000 | 0x0800_0000,
            damage: DamageDefinition {
                damage_type: 0,
                flags: mandrake_tag::projectile::DAMAGE_FLAG_AREA,
                damage_lower_bound: 500,
                damage_delta: 0,
                radius_lower_bound: 0x400,
                radius_delta: 0,
                word_0c: 0,
                word_0e: 0,
            },
            ..Default::default()
        }),
    );
    let lethal_desc = ProjectileDescriptor {
        definition: lethal_tag,
        ..desc
    };
    let (made, _) = run_single_spawn(&mut w, &mut rng, &lethal_desc);
    assert_eq!(made, None);
    assert_eq!(
        w.monsters[owner].identifier, 0,
        "owner killed by area damage stays dead and is not revived by show-owner"
    );
}

#[test]
fn tick_zero_ctrl_kill_damage_group_and_fire_exact_order_and_sync() {
    let mut w = build_world(true);
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: FPRJ,
            flags: 0,
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(FGRP, build_group(FGRP, FPRJ));
    register_proj(
        &mut w,
        build_proj(ProjSpec {
            tag: DETO,
            flags: 0x8000_0000 | 0x1000_0000,
            collection: Some(COLL),
            stain_sequence: 0,
            damage: DamageDefinition {
                damage_type: 0,
                flags: mandrake_tag::projectile::DAMAGE_FLAG_DELAYED_EXPLOSION,
                damage_lower_bound: 150,
                damage_delta: 0,
                radius_lower_bound: 0x400,
                radius_delta: 0x80,
                word_0c: 0x200,
                word_0e: 0x100,
            },
            detonation_group: Some(FGRP),
            ..Default::default()
        }),
    );
    w.catalog.groups.insert(DGRP, build_group(DGRP, DETO));
    w.monster_definitions
        .push(build_monster_def(Some(DGRP), None, 0x100, 0));
    w.monster_definitions
        .push(build_monster_def(None, None, 0x100, 0));

    add_monster(&mut w, 0, 700, (2048, 2048), 50, 0);
    add_monster(&mut w, 1, 701, (2200, 2048), 100, 1);
    w.map_actions = Some(ctrl_kill_actions(700));

    let mut rng = BungieRng::new(999);
    let mut sites = SiteCounts::default();
    DRAW_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
    w.update_map_actions(
        0,
        &mut EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        },
    )
    .expect("tick 0 update_map_actions must succeed");
    let draws: Vec<u32> = DRAW_LOG
        .with(|l| l.borrow_mut().take())
        .unwrap()
        .into_iter()
        .map(|(s, _)| s)
        .collect();

    let pos = |site: u32| draws.iter().position(|&s| s == site).unwrap();
    let p_freq = pos(draw_site::PROJECTILE_FREQUENCY);
    let p_stain = pos(draw_site::MESH_STAIN);
    let p_exp = pos(draw_site::DELAYED_EXPLOSION_RADIUS);
    let p_fire = pos(draw_site::FIRE_START_CHANCE);
    let p_life = pos(draw_site::FIRE_LIFETIME);
    assert!(
        p_freq < p_stain && p_stain < p_exp && p_exp < p_fire && p_fire < p_life,
        "draw order must match engine sequence: {draws:x?}"
    );
    assert_eq!(w.explosions.len(), 1);
    assert!(
        w.explosions[0]
            .victims
            .iter()
            .any(|v| v.object == VictimObject::Unit(701))
    );
    assert_eq!(w.fire.cells.iter().flatten().count(), 1);
    assert!(w.projectile_records.iter().any(|p| p.definition == FPRJ));

    let mut sim = Simulation::new(1);
    sim.rng = rng;
    for (idx, mut p) in std::mem::take(&mut w.projectile_records)
        .into_iter()
        .enumerate()
    {
        p.id = (idx + 1) as u32;
        sim.combat.flight.flights.push(p);
    }
    sim.combat.explosions = std::mem::take(&mut w.explosions);
    sim.set_engine_world(w);
    attach_sim_units(&mut sim);
    sim.step_with_commands();
    assert_eq!(sim.engine_stop, None);
    assert!(
        sim.combat
            .flight
            .flights
            .iter()
            .any(|p| p.definition == FPRJ)
    );
}
