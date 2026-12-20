use super::*;

#[test]
fn unit_control_masks_are_the_engines_tables() {
    let masks = |gameplay: i32, set: &[(&[u8; 4], bool)]| {
        let m = UnitControlMasks::new(gameplay, |n| {
            set.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
        });
        (m.and_8, m.or_8, m.and_4, m.or_4)
    };
    let none = (0xffff_ffff, 0, 0xffff_ffff, 0);
    assert_eq!(masks(0x726, &[]), none);
    let dnat = |v| [(b"dnat", v)];
    assert_eq!(masks(0x726, &dnat(true)), (0xffff_fff7, 8, !0, 0));
    assert_eq!(masks(0x726, &dnat(false)), (0xffff_fff7, 0, !0, 0));
    let both: &[(&[u8; 4], bool)] = &[(b"dnat", true), (b"cnba", true)];
    assert_eq!(masks(0x726, both), (0xffff_ffe7, 0x18, !0, 0));
    assert_eq!(masks(0x726, &[(b"cnba", true)]), (0xffff_ffef, 0x10, !0, 0));
    assert_eq!(masks(0x726, &[(b"cnba", false)]), (0xffff_ffef, 0, !0, 0));
    let three: &[(&[u8; 4], bool)] = &[
        (b"dnat", true),
        (b"ngtf", true),
        (b"hdcf", true),
        (b"mamb", true),
    ];
    assert_eq!(masks(0x708, three), (0xffff_fff7, 8, !0, 0));
    assert_eq!(masks(0x709, three), (0xffff_c7f7, 0x3808, !0, 0));
    let igno0 = [(b"igno", false)];
    assert_eq!(masks(0x514, &igno0).0, 0xffff_fffd);
    assert_eq!(masks(0x515, &igno0).0, 0xffff_fff5);
    let with: &[(&[u8; 4], bool)] = &[(b"igno", false), (b"dnat", true)];
    assert_eq!(masks(0x515, with), (0xffff_fff5, 8, !0, 0));
    assert_eq!(masks(0x726, &[(b"igno", true)]), none);
    assert_eq!(
        masks(0x726, &[(b"user", true)]),
        (!0, 0, !0x800_0000, 0x800_0000)
    );
    assert_eq!(masks(0x726, &[(b"user", false)]), (!0, 0, !0x800_0000, 0));
}

use mandrake_math::BungieRng;
use mandrake_tag::SequenceHeader;

use super::meander_tests::{action, monster, parameter, world};
use crate::engine_rng::{EngineObject, EngineProjectile, SiteCounts};
use crate::passability::MeshCells;

fn run_ctrl(act: MapAction, w: &mut EngineWorld) -> (Result<u32, Unmodelled>, SiteCounts, bool) {
    let mut actions = MapActions {
        actions: vec![act],
        ..MapActions::default()
    };
    let mut rng = BungieRng::new(13);
    let before = rng.state;
    let mut sites = SiteCounts::default();
    let result = actions.trigger(
        0,
        &mut MapActionContext {
            world: w,
            rng: &mut EngineRng {
                rng: &mut rng,
                sites: &mut sites,
            },
            time: 0,
        },
    );
    (result, sites, rng.state == before)
}

fn register_droppable_projectile(w: &mut EngineWorld, proj: FourCC, arti: FourCC, arti_flags: u32) {
    let obje_tag = FourCC(*b"obj0");
    let mut arti_raw = vec![0u8; 0xa8];
    arti_raw[0..4].copy_from_slice(&arti_flags.to_be_bytes());
    arti_raw[4..8].copy_from_slice(&[0xff; 4]);
    arti_raw[0x08..0x0a].copy_from_slice(&5i16.to_be_bytes());
    arti_raw[0x0a..0x0c].copy_from_slice(&5i16.to_be_bytes());
    let mut proj_raw = vec![0u8; 0x100];
    proj_raw[0x04..0x08].copy_from_slice(b"coll");
    proj_raw[0x08..0x0a].copy_from_slice(&(-1i16).to_be_bytes());
    proj_raw[0x1c..0x20].copy_from_slice(&obje_tag.0);
    proj_raw[0x78..0x7c].copy_from_slice(&arti.0);
    let def = mandrake_tag::projectile::ProjectileDefinition::from_bytes(proj, &proj_raw).unwrap();
    let obje = mandrake_tag::object::ObjectDefinition::from_bytes(obje_tag, &[0u8; 0x80]).unwrap();
    let flight =
        crate::projectiles::FlightDefinition::new(&def, Default::default(), Default::default());
    w.catalog.objects.entry(obje_tag).or_insert(obje);
    w.catalog.insert_projectile(proj, def);
    w.catalog.flights.insert(proj, std::sync::Arc::new(flight));
    w.catalog.artifacts.push((arti, arti_raw));
}

fn add_held_projectile(w: &mut EngineWorld, obj_idx: i32, proj: FourCC, charges: i16) {
    let mut obj = EngineObject::new(obj_idx, FourCC(*b"coll"));
    obj.kind = 4;
    obj.identifier = obj_idx as i16;
    obj.charges = charges;
    w.projectiles.push(EngineProjectile {
        marker: 0,
        identifier: obj.identifier,
        definition: proj,
        first_draw: 0,
        object: obj,
        position: (0, 0),
        elevation: 0,
        facing: 0,
        charge_time: 0,
        cell_link: 0,
    });
}

#[test]
fn ctrl_moso_triggers_make_monster_visible_like_visi() {
    let mut w = world(vec![monster(0, 10, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;

    let (r, _, _) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"moso", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap_err().site, draw_site::SHOW_MONSTER_NO_MARKERS);

    let (r, _, unchanged) = run_ctrl(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"moso", TYPE_INTEGER, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _, unchanged) = run_ctrl(
        action(3, b"ctrl", vec![parameter(b"moso", TYPE_FLAG, &[])]),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
}

#[test]
fn ctrl_held_sets_and_clears_held_mode_flags_and_shape() {
    let mut w = world(vec![monster(0, 10, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    w.monster_definitions[0].idle_sequence = 2;
    w.monsters[0].object.sequence = 0;
    w.collections.insert(
        FourCC(*b"test"),
        vec![
            SequenceHeader {
                frames_per_view: 4,
                ticks_per_frame: 3,
                ..SequenceHeader::default()
            };
            4
        ],
    );

    let (r, sites, unchanged) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"held", TYPE_FLAG, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(!unchanged);
    assert_eq!(sites.get(draw_site::OBJECT_SHAPE_FRAME), 1);
    assert_eq!(sites.get(draw_site::OBJECT_SHAPE_TICK), 1);
    assert_ne!(w.monsters[0].flags_8 & 0x0200_0000, 0);
    assert_eq!(w.monsters[0].mode, 13);
    assert_eq!(w.monsters[0].anim_state, 22);
    assert_eq!(w.monsters[0].object.sequence, 2);

    let (r, _, unchanged) = run_ctrl(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"held", TYPE_FLAG, &[0]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].flags_8 & 0x0200_0000, 0);
    assert_eq!(w.monsters[0].mode, 1);
    assert_eq!(w.monsters[0].anim_state, 22);

    w.monster_definitions[0].idle_sequence = -1;
    let (r, _, unchanged) = run_ctrl(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"held", TYPE_FLAG, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert!(w.monsters[0].object.no_shape);
    assert_eq!(w.monsters[0].mode, 13);
}

#[test]
fn ctrl_chr_plus_adjusts_carried_charges_clamps_negative_and_respects_version() {
    let mut w = world(vec![
        monster(0, 10, (0, 0)),
        monster(1, 11, (0, 0)),
        monster(2, 12, (0, 0)),
    ]);
    let proj = FourCC(*b"artp");
    add_held_projectile(&mut w, 100, proj, 3);
    add_held_projectile(&mut w, 101, proj, 3);
    w.combat_mut(0).carried = 100;
    w.combat_mut(0).special = 0;
    w.combat_mut(1).carried = 101;
    w.combat_mut(1).special = -1;
    w.combat_mut(2).carried = -1;
    w.combat_mut(2).special = 0;

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_5_1;
    let (r, _, unchanged) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12]),
                parameter(b"chr+", TYPE_INTEGER, &[5]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.projectiles[0].object.charges, 3);
    assert_eq!(w.combat(0).byte_8d, 0);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    let (r, _, unchanged) = run_ctrl(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12]),
                parameter(b"chr+", TYPE_INTEGER, &[10]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.projectiles[0].object.charges, 13);
    assert_ne!(w.combat(0).byte_8d & 8, 0);
    assert_eq!(w.projectiles[1].object.charges, 3);
    assert_eq!(w.combat(1).byte_8d, 0);
    assert_eq!(w.combat(2).byte_8d, 0);

    let (r, _, unchanged) = run_ctrl(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"chr+", TYPE_INTEGER, &[-50]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.projectiles[0].object.charges, 0);
}

#[test]
fn ctrl_drop_drops_carried_inventory_item_with_version_quirks() {
    let proj_a = FourCC(*b"prja");
    let proj_b = FourCC(*b"prjb");
    let proj_lock = FourCC(*b"prjl");

    let make_world = |gameplay: i32| {
        let mut w = world(vec![monster(0, 10, (100, 100)), monster(1, 11, (200, 200))]);
        w.formation_globals.gameplay_version = gameplay;
        register_droppable_projectile(&mut w, proj_a, FourCC(*b"arta"), 8);
        register_droppable_projectile(&mut w, proj_b, FourCC(*b"artb"), 8);
        register_droppable_projectile(&mut w, proj_lock, FourCC(*b"artl"), 0x40);
        add_held_projectile(&mut w, 100, proj_a, 4);
        add_held_projectile(&mut w, 101, proj_b, 2);
        add_held_projectile(&mut w, 102, proj_lock, 1);
        let c0 = w.combat_mut(0);
        c0.inventory.len = 2;
        c0.inventory.slots[0] = 100;
        c0.inventory.slots[1] = 101;
        c0.carried = 101;
        let c1 = w.combat_mut(1);
        c1.inventory.len = 1;
        c1.inventory.slots[0] = 102;
        c1.carried = 102;
        w
    };

    let mut w_old = make_world(game_options::GAMEPLAY_1_6);
    let (r, _, unchanged) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"drop", TYPE_FLAG, &[]),
            ],
        ),
        &mut w_old,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w_old.combat(0).carried, 101);
    assert_eq!(w_old.combat(0).inventory.len, 2);

    let mut w_new = make_world(game_options::GAMEPLAY_1_8_5);
    let (r, _, _) = run_ctrl(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"drop", TYPE_FLAG, &[]),
            ],
        ),
        &mut w_new,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w_new.combat(0).carried, -1);
    assert_eq!(w_new.combat(0).inventory.len, 1);
    assert_eq!(w_new.combat(0).inventory.slots[0], 100);
    assert_eq!(w_new.projectile_records.len(), 1);
    assert_eq!(w_new.projectile_records[0].definition, proj_b);
    assert_eq!(w_new.combat(1).carried, 102);
    assert_eq!(w_new.combat(1).inventory.len, 1);

    let mut w_mid = make_world(game_options::GAMEPLAY_1_7_2);
    let (r, _, _) = run_ctrl(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"drop", TYPE_FLAG, &[]),
            ],
        ),
        &mut w_mid,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w_mid.combat(0).inventory.len, 1);
    assert_eq!(w_mid.combat(0).inventory.slots[0], 101);
    assert_eq!(w_mid.combat(0).carried, 101);
    assert_eq!(w_mid.projectile_records[0].definition, proj_a);
}

#[test]
fn ctrl_lesu_sets_battles_without_touching_byte_8d() {
    let mut w = world(vec![monster(0, 10, (0, 0)), monster(1, 11, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_3;

    let (r, _, unchanged) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"lesu", TYPE_INTEGER, &[7]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.combat(0).battles, 7);
    assert_eq!(w.combat(1).battles, 7);
    assert_eq!(w.combat(0).byte_8d, 0);
}

#[test]
fn ctrl_imht_increments_height_clamps_to_ground_and_runs_after_smht() {
    let mut w = world(vec![monster(0, 10, (256, 256))]);
    w.cells = MeshCells {
        width: 1,
        height: 1,
        flags: vec![0],
        models: vec![-1],
    }
    .into();
    w.heights = vec![(1000, 1000)].into();
    w.monsters[0].object.z = 1200;
    w.monsters[0].flying_height = 200;

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_5_1;
    let (r, _, unchanged) = run_ctrl(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"imht", TYPE_INTEGER, &[300]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 1200);
    assert_eq!(w.monsters[0].flying_height, 200);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    let (r, _, unchanged) = run_ctrl(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"imht", TYPE_INTEGER, &[300]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 1500);
    assert_eq!(w.monsters[0].flying_height, 500);

    let (r, _, unchanged) = run_ctrl(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"imht", TYPE_INTEGER, &[-900]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 1000);
    assert_eq!(w.monsters[0].flying_height, 0);

    let (r, _, unchanged) = run_ctrl(
        action(
            4,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"smht", TYPE_INTEGER, &[1400]),
                parameter(b"imht", TYPE_INTEGER, &[250]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 1650);
    assert_eq!(w.monsters[0].flying_height, 650);
}
