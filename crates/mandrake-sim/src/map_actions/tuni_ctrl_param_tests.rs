use mandrake_math::BungieRng;

use super::meander_tests::{action, monster, parameter, world};
use super::*;
use crate::engine_rng::{EngineMonster, SiteCounts};
use crate::passability::MeshCells;

fn run_action(act: MapAction, w: &mut EngineWorld) -> (Result<u32, Unmodelled>, bool) {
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
    (result, rng.state == before)
}

fn world_with_cells(
    monsters: Vec<EngineMonster>,
    width: i32,
    height: i32,
    flags: Vec<u16>,
    heights: Vec<(i16, i16)>,
    gameplay: i32,
) -> EngineWorld {
    let mut w = world(monsters);
    w.formation_globals.gameplay_version = gameplay;
    let n = (width * height) as usize;
    w.cells = MeshCells {
        width,
        height,
        flags,
        models: vec![-1; n],
    }
    .into();
    w.heights = heights.into();
    w
}

#[test]
fn tuni_terr_matches_single_and_multi_value_triangles() {
    let flags = vec![0x0021, 0x0043];
    let heights = vec![(0, 0); 2];
    let on_terrain_1 = monster(0, 10, (300, 100));
    let on_terrain_2 = monster(1, 11, (100, 300));
    let on_terrain_3 = monster(2, 12, (512 + 400, 400));
    let mut w = world_with_cells(
        vec![on_terrain_1, on_terrain_2, on_terrain_3],
        2,
        1,
        flags,
        heights,
        game_options::GAMEPLAY_1_8_5,
    );

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"terr", TYPE_INTEGER, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"terr", TYPE_INTEGER, &[1, 2]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12]),
                parameter(b"terr", TYPE_INTEGER, &[1, 2]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 12]),
                parameter(b"terr", TYPE_INTEGER, &[-1, 1, 16, 3]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"terr", TYPE_INTEGER, &[-5, 16, 99]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"terr", TYPE_FIXED, &[5]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"terr", TYPE_INTEGER, &[5]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
}

#[test]
fn tuni_terr_gameplay_version_placement_relative_to_filters() {
    let flags = vec![0x0021, 0x0043];
    let heights = vec![(0, 0); 2];
    let inside_on_1 = monster(0, 10, (300, 100));
    let outside_on_3 = monster(1, 11, (512 + 400, 400));
    let filtered_params = || {
        vec![
            parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
            parameter(b"radi", TYPE_POINT, &[300, 100]),
            parameter(b"crad", TYPE_DISTANCE, &[200]),
            parameter(b"terr", TYPE_INTEGER, &[1]),
        ]
    };

    let mut w_old = world_with_cells(
        vec![inside_on_1.clone(), outside_on_3.clone()],
        2,
        1,
        flags.clone(),
        heights.clone(),
        game_options::GAMEPLAY_1_5_1,
    );
    let (r, _) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"terr", TYPE_INTEGER, &[1]),
            ],
        ),
        &mut w_old,
    );
    assert_eq!(r.unwrap(), 3);

    let mut w_mid = world_with_cells(
        vec![inside_on_1.clone(), outside_on_3.clone()],
        2,
        1,
        flags.clone(),
        heights.clone(),
        game_options::GAMEPLAY_1_7_1,
    );
    let (r, _) = run_action(action(1, b"tuni", filtered_params()), &mut w_mid);
    assert_eq!(r.unwrap(), 1);

    let mut w_new = world_with_cells(
        vec![inside_on_1, outside_on_3],
        2,
        1,
        flags,
        heights,
        game_options::GAMEPLAY_1_8_5,
    );
    let (r, _) = run_action(action(1, b"tuni", filtered_params()), &mut w_new);
    assert_eq!(r.unwrap(), 3);
}

#[test]
fn ctrl_exp_plus_clamps_orders_and_respects_gameplay_version() {
    let mut w = world(vec![monster(0, 10, (0, 0)), monster(1, 11, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    w.combat_mut(0).experience = 250;
    w.combat_mut(1).experience = 5;

    let (r, unchanged) = run_action(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 11]),
                parameter(b"exp+", TYPE_INTEGER, &[20]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.combat(0).experience, 255);
    assert_ne!(w.combat(0).byte_8d & 2, 0);
    assert_eq!(w.combat(1).experience, 45);
    assert_ne!(w.combat(1).byte_8d & 2, 0);

    let (r, unchanged) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"exp+", TYPE_INTEGER, &[-100]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.combat(1).experience, 0);

    let (r, _) = run_action(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"exp+", TYPE_INTEGER, &[50]),
                parameter(b"expe", TYPE_INTEGER, &[7]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.combat(1).experience, 7);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_5_1;
    let (r, _) = run_action(
        action(
            4,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"exp+", TYPE_INTEGER, &[10]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.combat(1).experience, 7);
}

#[test]
fn ctrl_lhfr_and_rhfr_adjust_vitality_clamp_and_draw_nothing() {
    let mut m0 = monster(0, 10, (0, 0));
    m0.object.max_vitality = 0x0400;
    m0.object.vitality = 0x0300;
    let mut m1 = monster(1, 11, (0, 0));
    m1.object.max_vitality = 0x0400;
    m1.object.vitality = 0x0080;
    let mut m2 = monster(2, 12, (0, 0));
    m2.object.max_vitality = 0;
    m2.object.vitality = 0x0100;

    let mut w = world(vec![m0, m1, m2]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;

    let (r, unchanged) = run_action(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12]),
                parameter(b"lhfr", TYPE_FIXED, &[0x0001_0000, 0x0002_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.vitality, 0x0200);
    assert_eq!(w.monsters[1].object.vitality, 1);
    assert_eq!(w.monsters[2].object.vitality, 1);

    let (r, unchanged) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"rhfr", TYPE_FIXED, &[0x0003_0000, 0x0005_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.vitality, 0x0400);
    assert_eq!(w.monsters[1].object.vitality, 0x0301);

    let (r, _) = run_action(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"lhfr", TYPE_FIXED, &[0x0004_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.monsters[0].object.vitality, 1);

    let (r, unchanged) = run_action(
        action(
            4,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"hefr", TYPE_FIXED, &[0x0000_8000]),
                parameter(b"lhfr", TYPE_FIXED, &[0x0000_8000]),
                parameter(b"rhfr", TYPE_FIXED, &[0x0000_4000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.vitality, 0x01c0);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_3;
    let (r, _) = run_action(
        action(
            5,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"lhfr", TYPE_FIXED, &[0x0001_0000]),
                parameter(b"rhfr", TYPE_FIXED, &[0x0002_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.monsters[0].object.vitality, 0x01c0);
}

#[test]
fn ctrl_smht_sets_height_clamped_to_ground_and_respects_gameplay_version() {
    let m0 = monster(0, 10, (100, 100));
    let mut w = world_with_cells(
        vec![m0],
        2,
        2,
        vec![0; 4],
        vec![(200, 0); 4],
        game_options::GAMEPLAY_1_8_5,
    );

    let (r, unchanged) = run_action(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"smht", TYPE_INTEGER, &[550]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 550);
    assert_eq!(w.monsters[0].flying_height, 350);

    let (r, unchanged) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"smht", TYPE_INTEGER, &[50]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, 200);
    assert_eq!(w.monsters[0].flying_height, 0);

    w.heights = vec![(-300, -300); 4].into();
    let (r, unchanged) = run_action(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"smht", TYPE_INTEGER, &[-100]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].object.z, -100);
    assert_eq!(w.monsters[0].flying_height, 200);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_5_1;
    let (r, _) = run_action(
        action(
            4,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"smht", TYPE_INTEGER, &[900]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.monsters[0].object.z, -100);
    assert_eq!(w.monsters[0].flying_height, 200);
}

#[test]
fn ctrl_overhead_text_params_are_accepted_without_sim_or_rng_effect() {
    let mut m0 = monster(0, 10, (128, 256));
    m0.object.vitality = 0x0200;
    m0.object.max_vitality = 0x0400;
    let mut w = world(vec![m0]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    let before_mon = w.monsters[0].clone();
    let before_combat = *w.combat(0);

    let (r, unchanged) = run_action(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"otxt", TAG_NAME, &[i32::from_be_bytes(*b"stli")]),
                parameter(b"otcl", TYPE_INTEGER, &[0xffff, 0x8000, 0]),
                parameter(b"otim", TYPE_INTEGER, &[180]),
                parameter(b"otsi", TYPE_INTEGER, &[2]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.monsters[0].position, before_mon.position);
    assert_eq!(w.monsters[0].object.vitality, before_mon.object.vitality);
    assert_eq!(w.monsters[0].object.z, before_mon.object.z);
    assert_eq!(w.monsters[0].flying_height, before_mon.flying_height);
    assert_eq!(w.monsters[0].flags, before_mon.flags);
    assert_eq!(w.monsters[0].flags_8, before_mon.flags_8);
    assert_eq!(w.combat(0).experience, before_combat.experience);
    assert_eq!(w.combat(0).ammunition, before_combat.ammunition);
}

#[test]
fn cyclic_acoa_and_deoa_do_not_overflow_stack() {
    let mut w = world(vec![]);
    let mut a1 = action(1, b"acti", vec![parameter(b"acoa", TYPE_ACTIONS, &[1])]);
    a1.flags = 0;
    let mut a2 = action(2, b"acti", vec![parameter(b"acoa", TYPE_ACTIONS, &[3])]);
    a2.flags = 0;
    let mut a3 = action(3, b"acti", vec![parameter(b"acoa", TYPE_ACTIONS, &[2])]);
    a3.flags = 0;
    let mut a4 = action(4, b"acti", vec![parameter(b"deoa", TYPE_ACTIONS, &[5])]);
    a4.flags = 0;
    let mut a5 = action(5, b"acti", vec![parameter(b"acod", TYPE_ACTIONS, &[4])]);
    a5.flags = FLAG_ACTIVE;
    let mut a6 = action(6, b"acti", vec![parameter(b"deod", TYPE_ACTIONS, &[6])]);
    a6.flags = FLAG_ACTIVE;
    let mut actions = MapActions {
        actions: vec![a1, a2, a3, a4, a5, a6],
        ..MapActions::default()
    };
    let mut rng = BungieRng::new(13);
    let mut sites = SiteCounts::default();
    let mut ctx = MapActionContext {
        world: &mut w,
        rng: &mut EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        },
        time: 0,
    };

    actions.activate(Some(0), &mut ctx).unwrap();
    assert_ne!(actions.actions[0].flags & FLAG_ACTIVE, 0);

    actions.activate(Some(1), &mut ctx).unwrap();
    assert_ne!(actions.actions[1].flags & FLAG_ACTIVE, 0);
    assert_ne!(actions.actions[2].flags & FLAG_ACTIVE, 0);

    actions.activate(Some(3), &mut ctx).unwrap();
    assert_ne!(actions.actions[3].flags & FLAG_ACTIVE, 0);
    assert_eq!(actions.actions[4].flags & FLAG_ACTIVE, 0);

    actions.deactivate(Some(5), &mut ctx).unwrap();
    assert_eq!(actions.actions[5].flags & FLAG_ACTIVE, 0);
}

#[test]
fn ctrl_mana_scales_fixed_point_clamps_in_place_and_skips_zero_max() {
    let mut m0 = monster(0, 10, (0, 0));
    m0.definition = 0;
    let mut m1 = monster(1, 11, (0, 0));
    m1.definition = 1;
    let mut m2 = monster(2, 12, (0, 0));
    m2.definition = 2;

    let mut w = world(vec![m0, m1, m2]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    let mut def_none = w.monster_definitions[0].clone();
    def_none.ai.raw[0x214..0x216].copy_from_slice(&0i16.to_be_bytes());
    let mut def_small = w.monster_definitions[0].clone();
    def_small.ai.raw[0x214..0x216].copy_from_slice(&0x0200i16.to_be_bytes());
    let mut def_large = w.monster_definitions[0].clone();
    def_large.ai.raw[0x214..0x216].copy_from_slice(&0x0500i16.to_be_bytes());
    w.monster_definitions = vec![def_none, def_small, def_large];
    w.combat_mut(0).mana = 42;

    let (r, unchanged) = run_action(
        action(
            1,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12]),
                parameter(b"mana", TYPE_FIXED, &[0x0003_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
    assert_eq!(w.combat(0).mana, 42);
    assert_eq!(w.combat(1).mana, 0x0200);
    assert_eq!(w.combat(2).mana, 0x0200);

    let (r, _) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[12]),
                parameter(b"mana", TYPE_FIXED, &[0x0004_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.combat(2).mana, 0x0400);

    let (r, _) = run_action(
        action(
            3,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[12]),
                parameter(b"mana", TYPE_FIXED, &[-0x0001_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.combat(2).mana, 0);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_3;
    let (r, _) = run_action(
        action(
            4,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[12]),
                parameter(b"mana", TYPE_FIXED, &[0x0004_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(w.combat(2).mana, 0);
}

#[test]
fn tuni_same_compares_subject_and_enemy_monster_sets() {
    let mut w = world(vec![
        monster(0, 10, (0, 0)),
        monster(1, 11, (100, 0)),
        monster(2, 12, (200, 0)),
    ]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"enem", TYPE_MONSTERS, &[11, 10]),
                parameter(b"same", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"enem", TYPE_MONSTERS, &[10, 12]),
                parameter(b"same", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"enem", TYPE_MONSTERS, &[10]),
                parameter(b"same", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[99]),
                parameter(b"enem", TYPE_MONSTERS, &[98]),
                parameter(b"same", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
}

fn def_with_strength(tag: &[u8; 4], strength: i16) -> crate::engine_rng::MonsterDefinition {
    let mut bytes = vec![0u8; 0x224];
    bytes[0x1f2..0x1f4].copy_from_slice(&strength.to_be_bytes());
    crate::engine_rng::MonsterDefinition::from_bytes(FourCC::new(*tag), &bytes).unwrap()
}

#[test]
fn tuni_pow_computes_mean_power_over_most_subjects_and_handles_zero() {
    let mut m0 = monster(0, 10, (0, 0));
    m0.definition = 0;
    let mut m1 = monster(1, 11, (1000, 0));
    m1.definition = 1;
    let mut w = world(vec![m0, m1]);
    w.monster_definitions = vec![def_with_strength(b"wam1", 2), def_with_strength(b"wam2", 4)];

    let mut actions = MapActions {
        actions: vec![action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b">pow", TYPE_FIXED, &[0x0002_ffff]),
                parameter(b"<pow", TYPE_FIXED, &[0x0003_0001]),
            ],
        )],
        ..MapActions::default()
    };
    let mut rng = BungieRng::new(13);
    let before = rng.state;
    let mut sites = SiteCounts::default();
    let r = actions.trigger(
        0,
        &mut MapActionContext {
            world: &mut w,
            rng: &mut EngineRng {
                rng: &mut rng,
                sites: &mut sites,
            },
            time: 0,
        },
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(rng.state, before);
    assert_eq!(actions.test_units_state(0).unwrap().most_subjects, 2);

    let (r, unchanged) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b">pow", TYPE_FIXED, &[0x0003_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"<pow", TYPE_FIXED, &[0x0003_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    w.monsters[1].identifier = 0;
    actions.actions[0].parameters = vec![
        parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
        parameter(b">pow", TYPE_FIXED, &[0x0000_ffff]),
        parameter(b"<pow", TYPE_FIXED, &[0x0001_0001]),
    ];
    let r = actions.trigger(
        0,
        &mut MapActionContext {
            world: &mut w,
            rng: &mut EngineRng {
                rng: &mut rng,
                sites: &mut sites,
            },
            time: 32,
        },
    );
    assert_eq!(r.unwrap(), 3);
    assert_eq!(actions.test_units_state(0).unwrap().most_subjects, 2);

    actions.actions[0].parameters = vec![
        parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
        parameter(b">pow", TYPE_FIXED, &[0x0001_0000]),
    ];
    let r = actions.trigger(
        0,
        &mut MapActionContext {
            world: &mut w,
            rng: &mut EngineRng {
                rng: &mut rng,
                sites: &mut sites,
            },
            time: 64,
        },
    );
    assert_eq!(r.unwrap(), 1);

    let (r, unchanged) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"<pow", TYPE_FIXED, &[1]),
                parameter(b">pow", TYPE_FIXED, &[-1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            5,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"<pow", TYPE_FIXED, &[0]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            6,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b">pow", TYPE_FIXED, &[0]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            7,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"radi", TYPE_POINT, &[5000, 5000]),
                parameter(b"crad", TYPE_DISTANCE, &[100]),
                parameter(b"<pow", TYPE_FIXED, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
}

#[test]
fn tuni_por_computes_team_power_ratio_with_inclusive_bounds_and_zero_team1() {
    let mut t0 = monster(0, 10, (0, 0));
    t0.team = 0;
    t0.definition = 0;
    let mut t1 = monster(1, 11, (500, 0));
    t1.team = 1;
    t1.definition = 1;
    let mut t2 = monster(2, 12, (0, 0));
    t2.team = 2;
    t2.definition = 2;
    let mut neutral = monster(3, 13, (0, 0));
    neutral.team = -1;
    neutral.definition = 2;

    let mut w = world(vec![t0, t1, t2, neutral]);
    w.monster_definitions = vec![
        def_with_strength(b"wam0", 3),
        def_with_strength(b"wam1", 2),
        def_with_strength(b"wam2", 100),
    ];

    let exact_ratio = 0x0001_8000;
    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11, 12, 13]),
                parameter(b"por<", TYPE_FIXED, &[exact_ratio]),
                parameter(b"por>", TYPE_FIXED, &[exact_ratio]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"por<", TYPE_FIXED, &[exact_ratio - 1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"por>", TYPE_FIXED, &[exact_ratio + 1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"radi", TYPE_POINT, &[0, 0]),
                parameter(b"crad", TYPE_DISTANCE, &[100]),
                parameter(b"por>", TYPE_FIXED, &[i32::MAX]),
                parameter(b"por<", TYPE_FIXED, &[i32::MAX]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            5,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"por<", TYPE_FIXED, &[i32::MAX - 1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            6,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"por>", TYPE_FIXED, &[i32::MAX]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            7,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"por<", TYPE_FIXED, &[0x0001_0000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
}

#[test]
fn tuni_tfl_checks_tfl_game_option_bit() {
    let mut w = world(vec![monster(0, 10, (0, 0))]);
    w.game_options = game_options::ANTI_CLUMP;

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"_tfl", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
    assert!(unchanged);

    w.game_options = game_options::TFL;
    let (r, unchanged) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"_tfl", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
}

#[test]
fn tuni_diff_handles_difficulty_integer_and_overlap_flag() {
    let mut m0 = monster(0, 10, (0, 0));
    m0.team = 0;
    let mut m1 = monster(1, 11, (100, 0));
    m1.team = 1;
    let mut m2 = monster(2, 12, (200, 0));
    m2.team = 1;
    let mut w = world(vec![m0, m1, m2]);
    w.difficulty = 2;

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"diff", TYPE_INTEGER, &[2]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"diff", TYPE_INTEGER, &[3]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"diff", TYPE_INTEGER, &[3]),
                parameter(b"clos", TYPE_DISTANCE, &[256]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, unchanged) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"enem", TYPE_MONSTERS, &[11, 12]),
                parameter(b"diff", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            5,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"enem", TYPE_MONSTERS, &[11, 12]),
                parameter(b"diff", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            6,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"enem", TYPE_MONSTERS, &[999]),
                parameter(b"diff", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            7,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"enem", TYPE_MONSTERS, &[11, 12]),
                parameter(b"diff", TYPE_FLAG, &[]),
                parameter(b"same", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
}

#[test]
fn tuni_user_tests_user_control_flag_and_overwrites_earlier_result() {
    let mut controlled = monster(0, 10, (0, 0));
    controlled.flags |= 0x0800_0000;
    let ai_unit = monster(1, 11, (500, 0));
    let mut w = world(vec![controlled, ai_unit]);
    w.game_options = 0;
    w.difficulty = 1;

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"user", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"user", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[999]),
                parameter(b"user", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"_tfl", TYPE_FLAG, &[]),
                parameter(b"user", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);

    let (r, _) = run_action(
        action(
            5,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"user", TYPE_FLAG, &[]),
                parameter(b"=dif", TYPE_INTEGER, &[3]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    let (r, _) = run_action(
        action(
            6,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"radi", TYPE_POINT, &[500, 0]),
                parameter(b"crad", TYPE_DISTANCE, &[100]),
                parameter(b"user", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
}

#[test]
fn inert_tuni_acti_debg_and_ctrl_obje_are_accepted() {
    let mut w = world(vec![monster(0, 10, (0, 0))]);

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"acti", TYPE_ACTIONS, &[2]),
                parameter(b"debg", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, unchanged) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"obje", TYPE_OBJECTS, &[1]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
}

fn mover_with_waypoints(
    pos: (i32, i32),
    waypoints: Vec<(i32, i32)>,
) -> crate::engine_move::EngineMover {
    let def = crate::engine_move::MovementDefinition::from_tags(
        FourCC::new(*b"wam1"),
        &vec![0u8; 0x224],
        &[mandrake_tag::SequenceHeader::default()],
        game_options::GAMEPLAY_1_8_5,
    )
    .unwrap();
    let mut mv = crate::engine_move::EngineMover::new(def, pos.0, pos.1, 0);
    mv.waypoints = waypoints;
    mv
}

#[test]
fn tuni_fwan_checks_final_waypoint_distance_pending_orders_and_empty_subjects() {
    let mut w = world(vec![monster(0, 10, (0, 0)), monster(1, 11, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;
    w.movers = vec![
        Some(Box::new(mover_with_waypoints(
            (0, 0),
            vec![(5000, 5000), (1000, 1000)],
        ))),
        Some(Box::new(mover_with_waypoints(
            (0, 0),
            vec![(1000 + 0x600, 1000)],
        ))),
    ];

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"fwan", TYPE_POINT, &[1000, 1000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    w.movers[1].as_mut().unwrap().waypoints = vec![(1000 + 0x601, 1000)];
    let (r, unchanged) = run_action(
        action(
            2,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10, 11]),
                parameter(b"fwan", TYPE_POINT, &[1000, 1000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);
    assert!(unchanged);

    w.movers[1].as_mut().unwrap().waypoints.clear();
    let (r, _) = run_action(
        action(
            3,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"fwan", TYPE_POINT, &[1000, 1000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    w.pending_orders.push(MovementOrder {
        monster: 1,
        waypoints: vec![(0, 0), (1, 1), (2, 2), (1000, 1000), (99_999, 99_999)],
        flags: 0,
        facing: 0,
        action: -1,
    });
    w.pending_orders.push(MovementOrder {
        monster: 1,
        waypoints: vec![(0, 0)],
        flags: 0,
        facing: 0,
        action: -1,
    });
    let (r, unchanged) = run_action(
        action(
            4,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[11]),
                parameter(b"fwan", TYPE_POINT, &[1000, 1000]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, _) = run_action(
        action(
            5,
            b"tuni",
            vec![parameter(b"fwan", TYPE_POINT, &[1000, 1000])],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 1);

    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_7_1;
    let (r, unchanged) = run_action(
        action(
            6,
            b"tuni",
            vec![parameter(b"fwan", TYPE_POINT, &[1000, 1000])],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
}

#[test]
fn unknown_parameters_are_silently_ignored_by_tuni_and_ctrl() {
    let mut w = world(vec![monster(0, 10, (0, 0))]);
    w.formation_globals.gameplay_version = game_options::GAMEPLAY_1_8_5;

    let (r, unchanged) = run_action(
        action(
            1,
            b"tuni",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"zzzz", TYPE_INTEGER, &[42]),
                parameter(b"foo!", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);

    let (r, unchanged) = run_action(
        action(
            2,
            b"ctrl",
            vec![
                parameter(b"subj", TYPE_MONSTERS, &[10]),
                parameter(b"zzzz", TYPE_INTEGER, &[99]),
                parameter(b"bar?", TYPE_FLAG, &[]),
            ],
        ),
        &mut w,
    );
    assert_eq!(r.unwrap(), 3);
    assert!(unchanged);
}
