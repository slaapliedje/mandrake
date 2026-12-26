use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_sim::Simulation;
use mandrake_sim::combat::CombatEvent;
use mandrake_sim::draw_site;
use mandrake_sim::engine_rng::EngineWorld;
use mandrake_sim::passability::MeshCells;
use mandrake_sim::projectile_groups::{
    ObjectSnapshot, ProjectileDescriptor, SimSpawn, new_projectile,
};
use mandrake_sim::projectiles::{FlightDefinition, FlightTerrain};
use mandrake_tag::SequenceWorldBounds;
use mandrake_tag::object::{ObjectDefinition, ObjectPhysics};
use mandrake_tag::projectile::ProjectileDefinition;

const PROJ: FourCC = FourCC::new(*b"#srd");
const OBJE: FourCC = FourCC::new(*b"bava");
const OWNER_COLL: FourCC = FourCC::new(*b"arch");
const OWNER_CORE: FourCC = FourCC::new(*b"arc0");

fn collectionless_proj_bytes(flags: u32, lifetime: i16, countdown: i16) -> Vec<u8> {
    let mut raw = vec![0u8; 256];
    raw[0x00..0x04].copy_from_slice(&flags.to_be_bytes());
    raw[0x04..0x08].fill(0xff);
    for off in [0x08, 0x0a, 0x0c] {
        raw[off..off + 2].copy_from_slice(&(-2i16).to_be_bytes());
    }
    for off in [0x10, 0x14, 0x3c, 0x40, 0x5c, 0x60, 0x7c, 0x80] {
        raw[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    raw[0x1c..0x20].copy_from_slice(&OBJE.0);
    raw[0x20..0x22].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x50..0x52].copy_from_slice(&lifetime.to_be_bytes());
    raw[0x68..0x6a].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x84..0x86].copy_from_slice(&countdown.to_be_bytes());
    raw
}

fn minimal_obje() -> ObjectDefinition {
    let mut raw = vec![0u8; 64];
    raw[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
    ObjectDefinition::from_bytes(OBJE, &raw).expect("valid obje")
}

fn sim_with_collectionless_proj(flags: u32, lifetime: i16, countdown: i16) -> Simulation {
    let mut sim = Simulation::new(1);
    let mut w = EngineWorld::default();
    w.cells = MeshCells {
        width: 16,
        height: 16,
        flags: vec![0u16; 16 * 16],
        models: vec![-1i16; 16 * 16],
    }
    .into();
    w.heights = vec![(0, -0x1000); 16 * 16].into();

    let raw = collectionless_proj_bytes(flags, lifetime, countdown);
    let def = ProjectileDefinition::from_bytes(PROJ, &raw).expect("valid proj");
    assert_eq!(def.collection, None);
    assert_eq!(def.sequences, [-1, -1, -1]);

    let obje = minimal_obje();
    let flight = FlightDefinition::new(
        &def,
        ObjectPhysics::default(),
        SequenceWorldBounds::default(),
    );
    w.catalog.insert_projectile(PROJ, def);
    w.catalog.objects.insert(OBJE, obje);
    w.catalog.flights.insert(PROJ, Arc::new(flight));

    sim.set_engine_world(w);
    sim.combat.flight.terrain = Some(FlightTerrain::flat(16, 16, 0));
    sim
}

#[test]
fn collectionless_instant_detonator_succeeds_without_shape_or_stain_draws() {
    let mut sim = sim_with_collectionless_proj(0x8000_0000, 0, 0);
    let desc = ProjectileDescriptor {
        definition: PROJ,
        flags: 0,
        position: [2048, 2048, 100],
        velocity: [0, 0, 0],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: -1,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };

    let made = {
        let mut spawn = SimSpawn {
            sim: &mut sim,
            tick: 2500,
            source: None,
            reserved: None,
            source_record: None,
            engine: true,
            updating_object: None,
        };
        new_projectile(&mut spawn, &desc)
            .expect("collection-less immediate detonator must not stop")
    };
    assert_eq!(made, None, "flag 0x8000_0000 detonates and deletes record");
    assert_eq!(sim.engine_stop, None);
    assert!(sim.combat.flight.flights.is_empty());
    for site in [
        draw_site::OBJECT_SHAPE_VIEW,
        draw_site::OBJECT_SHAPE_FRAME,
        draw_site::OBJECT_SHAPE_TICK,
        draw_site::OBJECT_SHAPE_LIMIT,
        draw_site::MESH_STAIN,
    ] {
        assert_eq!(
            sim.engine_sites.get(site),
            0,
            "unexpected draw at {site:#x}"
        );
    }
    assert!(
        sim.combat
            .events
            .iter()
            .all(|e| !matches!(e, CombatEvent::StainMesh { .. })),
        "collection-less projectile must not emit StainMesh"
    );
}

#[test]
fn collectionless_projectile_creates_steps_and_detonates_without_shape_or_stain_draws() {
    let mut sim = sim_with_collectionless_proj(0x0000_0001, 1, 0);

    let owner = ObjectSnapshot {
        index: 42,
        position: [2048, 2048, 0],
        velocity: [0; 3],
        facing: 0,
        elevation: 0,
        radius: 100,
        bottom: 0,
        top: 200,
        kind: 2,
        owner: 0,
        collection: OWNER_COLL,
        sequence: 0,
        frame: 5,
        view: 3,
        shading: 7,
        shading_slot: 2,
        core: Some(OWNER_CORE),
        colour_row: None,
    };
    let desc = ProjectileDescriptor {
        definition: PROJ,
        flags: 0,
        position: [2048, 2048, 100],
        velocity: [0, 0, 0],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: -1,
        parent: -1,
        owner_object: owner.index,
        target: -1,
        target_point: [0; 3],
    };

    let idx = {
        let mut spawn = SimSpawn {
            sim: &mut sim,
            tick: 2500,
            source: Some(owner),
            reserved: None,
            source_record: None,
            engine: true,
            updating_object: None,
        };
        new_projectile(&mut spawn, &desc)
            .expect("collection-less projectile must not stop")
            .expect("projectile record created")
    };
    assert_eq!(idx, 0);
    assert_eq!(sim.combat.flight.flights.len(), 1);

    let p = &sim.combat.flight.flights[0];
    let shape = p.shape.as_ref().expect("object created");
    assert!(shape.no_shape);
    assert_eq!(shape.collection, FourCC::new([0xff; 4]));
    assert_eq!(shape.sequence, 0xff);
    assert_eq!(shape.core, None);
    assert_eq!(shape.permutation, 0);
    assert_eq!(shape.shading_slot, 0);
    assert_eq!((p.object.radius, p.object.bottom, p.object.top), (0, 0, 0));

    for site in [
        draw_site::OBJECT_SHAPE_VIEW,
        draw_site::OBJECT_SHAPE_FRAME,
        draw_site::OBJECT_SHAPE_TICK,
        draw_site::OBJECT_SHAPE_LIMIT,
        draw_site::MESH_STAIN,
    ] {
        assert_eq!(
            sim.engine_sites.get(site),
            0,
            "unexpected draw at {site:#x}"
        );
    }

    sim.update_projectile_flight(2501);
    assert_eq!(sim.engine_stop, None);
    assert!(
        sim.combat.flight.flights.is_empty(),
        "detonated after lifetime 1"
    );
    assert_eq!(sim.engine_sites.get(draw_site::MESH_STAIN), 0);
    assert!(
        sim.combat
            .events
            .iter()
            .all(|e| !matches!(e, CombatEvent::StainMesh { .. })),
        "collection-less projectile must not emit StainMesh"
    );
    assert!(sim.combat.sequence_sounds.is_empty());
}

#[test]
fn collectionless_projectile_countdown_expiry_stays_safe() {
    let mut sim = sim_with_collectionless_proj(0, 2, 1);
    let desc = ProjectileDescriptor {
        definition: PROJ,
        flags: 0,
        position: [2048, 2048, 100],
        velocity: [0, 0, 0],
        facing: 0,
        elevation: 0,
        word_1c: 0,
        owner_monster: -1,
        parent: -1,
        owner_object: -1,
        target: -1,
        target_point: [0; 3],
    };

    {
        let mut spawn = SimSpawn {
            sim: &mut sim,
            tick: 10,
            source: None,
            reserved: None,
            source_record: None,
            engine: true,
            updating_object: None,
        };
        new_projectile(&mut spawn, &desc)
            .expect("collection-less projectile with countdown must succeed")
            .expect("projectile record created");
    }

    sim.update_projectile_flight(11);
    assert_eq!(sim.engine_stop, None);
    assert_eq!(sim.combat.flight.flights.len(), 1);
    let view = sim.projectiles_in_flight();
    assert_eq!(view.len(), 1);
    assert_eq!(view[0].sequence, 0xff);
    assert!(sim.combat.sequence_sounds.is_empty());

    sim.update_projectile_flight(12);
    assert_eq!(sim.engine_stop, None);
    assert!(sim.combat.flight.flights.is_empty());
    assert_eq!(sim.engine_sites.get(draw_site::MESH_STAIN), 0);
}
