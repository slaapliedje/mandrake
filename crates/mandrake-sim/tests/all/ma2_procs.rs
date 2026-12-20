use mandrake_common::FourCC;
use mandrake_math::BungieRng;
use mandrake_sim::attack_ai::MonsterCombat;
use mandrake_sim::draw_site;
use mandrake_sim::engine_rng::{
    EngineMonster, EngineObject, EngineProjectile, EngineRng, EngineWorld, MonsterDefinition,
    MonsterFormation, SiteCounts,
};
use mandrake_sim::gameplay::GAMEPLAY_1_8_5;
use mandrake_sim::map_actions::{
    FLAG_INITIALLY_ACTIVE, FLAG_NO_ACTIVATION_DELAY, MapAction, MapActionContext, MapActions,
    REGISTERED_MAP_ACTION_PROCS, TYPE_ACTIONS, TYPE_FIXED, TYPE_INTEGER, TYPE_MONSTERS, TYPE_POINT,
    registered_map_action_proc,
};
use mandrake_sim::passability::MeshCells;
use mandrake_sim::players::{Players, Team};
use mandrake_sim::statistics::Statistics;
use mandrake_tag::MapActionParameter;

const TYPE_TAG_NAME: i16 = 7;

fn param(name: &[u8; 4], kind: i16, values: Vec<i32>) -> MapActionParameter {
    let per = MapActionParameter::scalars_per_element(kind);
    MapActionParameter {
        kind,
        count: (values.len() / per) as i16,
        name: FourCC::new(*name),
        values,
    }
}

fn flag_param(name: &[u8; 4]) -> MapActionParameter {
    MapActionParameter {
        kind: 0,
        count: 0,
        name: FourCC::new(*name),
        values: Vec::new(),
    }
}

fn make_action(identifier: u16, tag: &[u8; 4], parameters: Vec<MapActionParameter>) -> MapAction {
    MapAction {
        identifier,
        kind: 3,
        tag: u32::from_be_bytes(*tag),
        flags: FLAG_INITIALLY_ACTIVE | FLAG_NO_ACTIVATION_DELAY,
        delay: 0,
        delay_range: 0,
        time: 0,
        parameters,
    }
}

fn make_actions(list: Vec<MapAction>) -> MapActions {
    let mut actions = MapActions::default();
    actions.actions = list;
    actions
}

fn tag_i32(name: &[u8; 4]) -> i32 {
    u32::from_be_bytes(*name) as i32
}

fn base_world() -> EngineWorld {
    let mut w = EngineWorld::default();
    w.formation_globals.gameplay_version = GAMEPLAY_1_8_5;
    w.mesh_cells = (8, 8);
    w.cells = MeshCells {
        width: 8,
        height: 8,
        flags: vec![0x0066; 64],
        models: vec![-1; 64],
    }
    .into();
    w.heights = vec![(0i16, 0i16); 64].into();
    w
}

fn run_trigger(actions: &mut MapActions, i: usize, world: &mut EngineWorld, time: i32) -> u32 {
    let mut rng = BungieRng::new(0x1234_5678);
    let mut sites = SiteCounts::default();
    let mut ctx = MapActionContext {
        world,
        rng: &mut EngineRng {
            rng: &mut rng,
            sites: &mut sites,
        },
        time,
    };
    let result = actions.trigger(i, &mut ctx).unwrap();
    assert_eq!(sites.total(), 0, "unexpected RNG draws");
    result
}

fn make_monster_def(max_ammo: i16, max_mana: i16) -> MonsterDefinition {
    let mut raw = vec![0u8; 0x224];
    raw[0x19a..0x19c].copy_from_slice(&max_ammo.to_be_bytes());
    raw[0x214..0x216].copy_from_slice(&max_mana.to_be_bytes());
    MonsterDefinition::from_bytes(FourCC::new(*b"mdef"), &raw).unwrap()
}

fn make_monster(
    index: usize,
    identifier: i16,
    definition: usize,
    team: i16,
    owner: i16,
) -> EngineMonster {
    let mut object = EngineObject::new(index as i32, FourCC::new(*b"obje"));
    object.identifier = identifier;
    object.kind = 2;
    object.owner = index as i16;
    EngineMonster {
        index,
        identifier,
        first_draw: 0,
        definition,
        object,
        mode: 1,
        anim_state: 0x1a,
        speed: 8,
        position: (1024, 1024),
        flags: 0,
        flags_8: 0,
        neighbours: 0,
        impassable: 0,
        ambient: None,
        unmodelled: None,
        mirrored: false,
        team,
        owner,
        facing: 0,
        formation: MonsterFormation::default(),
        cell_link: 0,
        flying_height: 0,
    }
}

fn make_artifact_raw(flags: u32, max_charges: i16, lower: i16, delta: i16) -> Vec<u8> {
    let mut raw = vec![0u8; 0xa4];
    raw[0x00..0x04].copy_from_slice(&flags.to_be_bytes());
    raw[0x08..0x0a].copy_from_slice(&max_charges.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&lower.to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&delta.to_be_bytes());
    raw
}

fn make_carried_projectile(object_index: i32, charges: i16) -> EngineProjectile {
    let mut object = EngineObject::new(object_index, FourCC::new(*b"artp"));
    object.kind = 4;
    object.charges = charges;
    EngineProjectile {
        marker: 0,
        identifier: object_index as i16,
        definition: FourCC::new(*b"artp"),
        first_draw: 0,
        object,
        position: (0, 0),
        charge_time: 0,
        facing: 0,
        elevation: 0,
        cell_link: 0,
    }
}

#[test]
fn goal_sets_team_goal_line_and_validates_inputs() {
    let mut world = base_world();
    let mut actions = make_actions(vec![
        make_action(
            1,
            b"goal",
            vec![
                param(b"team", TYPE_INTEGER, vec![2]),
                param(b"poly", TYPE_POINT, vec![100, 200, 300, 400, 500, 600]),
            ],
        ),
        make_action(
            2,
            b"goal",
            vec![
                param(b"team", TYPE_INTEGER, vec![3]),
                param(b"poly", TYPE_POINT, vec![10, 20]),
            ],
        ),
        make_action(
            3,
            b"goal",
            vec![
                param(b"team", TYPE_INTEGER, vec![16]),
                param(b"poly", TYPE_POINT, vec![1, 2, 3, 4]),
            ],
        ),
        make_action(
            4,
            b"goal",
            vec![
                param(b"team", TYPE_INTEGER, vec![-1]),
                param(b"poly", TYPE_POINT, vec![1, 2, 3, 4]),
            ],
        ),
        make_action(
            5,
            b"goal",
            vec![param(b"poly", TYPE_POINT, vec![1, 2, 3, 4])],
        ),
    ]);

    assert_eq!(run_trigger(&mut actions, 0, &mut world, 0), 1);
    assert_eq!(world.flag_data.goals[2], Some([100, 200, 300, 400]));

    for idx in 1..5 {
        assert_eq!(run_trigger(&mut actions, idx, &mut world, 0), 1);
    }
    assert_eq!(world.flag_data.goals[3], None);
    assert_eq!(
        world.flag_data.goals.iter().filter(|g| g.is_some()).count(),
        1
    );
}

#[test]
fn uind_is_local_noop_with_zero_draws() {
    assert_eq!(
        registered_map_action_proc(u32::from_be_bytes(*b"uind"), GAMEPLAY_1_8_5),
        Some((0x6b8, 1))
    );
    assert_eq!(
        registered_map_action_proc(u32::from_be_bytes(*b"uind"), 0x6b8),
        None
    );

    let mut world = base_world();
    world.monster_definitions.push(make_monster_def(0, 0));
    world.monsters.push(make_monster(0, 10, 0, 0, 0));
    let mut actions = make_actions(vec![
        make_action(1, b"uind", vec![param(b"subj", TYPE_MONSTERS, vec![10])]),
        make_action(
            2,
            b"uind",
            vec![
                param(b"subj", TYPE_MONSTERS, vec![10]),
                param(b"plyr", TYPE_INTEGER, vec![0]),
            ],
        ),
    ]);

    assert_eq!(run_trigger(&mut actions, 0, &mut world, 32), 1);
    assert_eq!(run_trigger(&mut actions, 1, &mut world, 32), 1);
}

#[test]
fn scor_updates_team_scores_ticks_and_output_parameter() {
    let mut world = base_world();
    world.players = Players {
        teams: vec![Team::default(); 3],
        ..Players::default()
    };
    world.statistics = Statistics::new_map(&world.players, &[]);

    world.game_type = 5;
    let mut actions = make_actions(vec![make_action(
        1,
        b"scor",
        vec![
            param(b"team", TYPE_INTEGER, vec![0]),
            param(b"sets", TYPE_INTEGER, vec![10]),
        ],
    )]);
    assert_eq!(run_trigger(&mut actions, 0, &mut world, 64), 1);
    assert!(!world.statistics.custom_scoring);
    assert_eq!(world.statistics.team_scores[0].score, 0);

    world.game_type = 13;
    let mut no_team = make_actions(vec![make_action(1, b"scor", vec![])]);
    assert_eq!(run_trigger(&mut no_team, 0, &mut world, 64), 3);
    assert!(world.statistics.custom_scoring);

    world.statistics.custom_scoring = false;
    world.game_type = 10;
    let mut actions = make_actions(vec![
        make_action(
            1,
            b"scor",
            vec![
                param(b"team", TYPE_INTEGER, vec![-1, 1, 0, 1, 3, 16]),
                param(b"sets", TYPE_INTEGER, vec![10]),
                param(b"adds", TYPE_INTEGER, vec![5]),
                param(b"link", TYPE_ACTIONS, vec![2]),
            ],
        ),
        make_action(2, b"----", vec![param(b"scor", TYPE_INTEGER, vec![])]),
    ]);
    assert_eq!(run_trigger(&mut actions, 0, &mut world, 96), 3);
    assert!(!world.statistics.custom_scoring);
    assert_eq!(world.statistics.team_scores[1].score, 15);
    assert_eq!(world.statistics.team_scores[0].score, 15);
    assert_eq!(world.statistics.team_scores[2].score, 0);
    assert_eq!(world.statistics.team_scores[1].score_tick, 96);
    assert_eq!(world.statistics.team_scores[0].score_tick, 96);
    assert_eq!(actions.actions[1].parameters[0].count, 2);
    assert_eq!(actions.actions[1].parameters[0].values, vec![15, 15]);

    let mut neg_add = make_actions(vec![make_action(
        1,
        b"scor",
        vec![
            param(b"team", TYPE_INTEGER, vec![1]),
            param(b"sets", TYPE_INTEGER, vec![15]),
            param(b"adds", TYPE_INTEGER, vec![-4]),
            param(b"scor", TYPE_INTEGER, vec![]),
        ],
    )]);
    assert_eq!(run_trigger(&mut neg_add, 0, &mut world, 160), 3);
    assert_eq!(world.statistics.team_scores[1].score, 11);
    assert_eq!(world.statistics.team_scores[1].score_tick, 96);
    assert_eq!(neg_add.actions[0].parameters[3].values, vec![11]);

    let mut empty_teams = make_actions(vec![make_action(
        1,
        b"scor",
        vec![
            param(b"team", TYPE_INTEGER, vec![-1, 9]),
            param(b"scor", TYPE_INTEGER, vec![99]),
        ],
    )]);
    assert_eq!(run_trigger(&mut empty_teams, 0, &mut world, 192), 3);
    assert_eq!(empty_teams.actions[0].parameters[1].values, vec![99]);
}

#[test]
fn quni_reads_all_18_unit_fields_and_handles_empty_and_zero_max() {
    let mut world = base_world();
    world.monster_definitions.push(make_monster_def(10, 200));
    world.monster_definitions.push(make_monster_def(0, 0));

    world
        .catalog
        .artifacts
        .push((FourCC::new(*b"art0"), make_artifact_raw(0x2_0000, 8, 2, 1)));
    world
        .catalog
        .artifacts
        .push((FourCC::new(*b"art1"), make_artifact_raw(0x2_0000, -1, 1, 0)));
    world
        .catalog
        .artifacts
        .push((FourCC::new(*b"art2"), make_artifact_raw(0, 99, 3, 5)));

    world.projectiles.push(make_carried_projectile(100, 4));
    world.projectiles.push(make_carried_projectile(101, 2));

    let mut m0 = make_monster(0, 10, 0, 2, 1);
    m0.object.vitality = 75;
    m0.object.max_vitality = 100;
    m0.flying_height = 512;
    let mut m1 = make_monster(1, 20, 1, -1, -1);
    m1.object.vitality = 50;
    m1.object.max_vitality = 0;
    m1.flying_height = -128;
    let mut m2 = make_monster(2, 30, 0, 0, 3);
    m2.object.vitality = 200;
    m2.object.max_vitality = 400;
    world.monsters.extend([m0, m1, m2]);

    let mut c0 = MonsterCombat {
        ammunition: 5,
        battles: 3,
        experience: 200,
        mana: 50,
        carried: 100,
        special: 0,
        ..MonsterCombat::default()
    };
    c0.inventory.len = 2;

    let c1 = MonsterCombat {
        ammunition: (-2i8) as u8,
        battles: -1,
        experience: 10,
        mana: 25,
        carried: 101,
        special: 2,
        ..MonsterCombat::default()
    };

    let c2 = MonsterCombat {
        carried: -1,
        special: -1,
        ..MonsterCombat::default()
    };

    world.combat = vec![c0, c1, c2];

    let fields: [&[u8; 4]; 18] = [
        b"amun", b"batt", b"chrg", b"expe", b"famu", b"fchr", b"fman", b"fvit", b"held", b"hght",
        b"mamu", b"mana", b"mchr", b"mman", b"mvit", b"plyr", b"team", b"vita",
    ];
    let mut params = vec![
        param(b"subj", TYPE_MONSTERS, vec![10, 20, 30, 999]),
        flag_param(b"vita"),
    ];
    for f in &fields {
        let kind = if f[0] == b'f' {
            TYPE_FIXED
        } else {
            TYPE_INTEGER
        };
        params.push(param(f, kind, vec![]));
    }

    let mut actions = make_actions(vec![make_action(1, b"quni", params)]);
    assert_eq!(run_trigger(&mut actions, 0, &mut world, 32), 3);

    let got = |name: &[u8; 4]| -> &[i32] {
        actions.actions[0]
            .parameters
            .iter()
            .find(|p| &p.name.0 == name && (p.kind == TYPE_INTEGER || p.kind == TYPE_FIXED))
            .unwrap()
            .values
            .as_slice()
    };

    assert_eq!(got(b"amun"), &[5, -2, 0]);
    assert_eq!(got(b"batt"), &[3, -1, 0]);
    assert_eq!(got(b"chrg"), &[4, 2, 0]);
    assert_eq!(got(b"expe"), &[200, 10, 0]);
    assert_eq!(got(b"famu"), &[(5 << 16) / 10, 0, 0]);
    assert_eq!(got(b"fchr"), &[(4 << 16) / 8, (2 << 16) / 8, 0]);
    assert_eq!(got(b"fman"), &[(50 << 16) / 200, 0, 0]);
    assert_eq!(got(b"fvit"), &[(75 << 16) / 100, 0, (200 << 16) / 400]);
    assert_eq!(got(b"held"), &[2, 0, 0]);
    assert_eq!(got(b"hght"), &[512, -128, 0]);
    assert_eq!(got(b"mamu"), &[10, 0, 10]);
    assert_eq!(got(b"mana"), &[50, 25, 0]);
    assert_eq!(got(b"mchr"), &[8, 8, 0]);
    assert_eq!(got(b"mman"), &[200, 0, 200]);
    assert_eq!(got(b"mvit"), &[100, 0, 400]);
    assert_eq!(got(b"plyr"), &[1, -1, 3]);
    assert_eq!(got(b"team"), &[2, -1, 0]);
    assert_eq!(got(b"vita"), &[75, 50, 200]);

    world.combat[0].special = 1;
    assert_eq!(run_trigger(&mut actions, 0, &mut world, 64), 3);
    assert_eq!(
        actions.actions[0]
            .parameters
            .iter()
            .find(|p| &p.name.0 == b"mchr")
            .unwrap()
            .values[0],
        0x7fff
    );

    let mut empty_subj = make_actions(vec![make_action(
        1,
        b"quni",
        vec![param(b"vita", TYPE_INTEGER, vec![123, 456])],
    )]);
    assert_eq!(run_trigger(&mut empty_subj, 0, &mut world, 64), 3);
    assert_eq!(empty_subj.actions[0].parameters[0].count, 0);
    assert!(empty_subj.actions[0].parameters[0].values.is_empty());

    let mut no_fields = make_actions(vec![make_action(
        1,
        b"quni",
        vec![param(b"subj", TYPE_MONSTERS, vec![10])],
    )]);
    assert_eq!(run_trigger(&mut no_fields, 0, &mut world, 64), 1);
}

fn eval_math(params: Vec<MapActionParameter>) -> (u32, i32, i32) {
    let mut world = base_world();
    let mut actions = make_actions(vec![make_action(1, b"math", params)]);
    let res = run_trigger(&mut actions, 0, &mut world, 32);
    let resu = actions
        .indexed(0, b"resu", TYPE_INTEGER, 0)
        .unwrap_or_default();
    let refx = actions
        .indexed(0, b"refx", TYPE_FIXED, 0)
        .unwrap_or_default();
    (res, resu, refx)
}

#[test]
fn math_arithmetic_comparison_logical_and_unary_ops() {
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![7]),
            param(b"rint", TYPE_INTEGER, vec![5]),
            flag_param(b"+___"),
        ]),
        (3, 12, 12 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lfix", TYPE_FIXED, vec![0x0001_8000]),
            param(b"rfix", TYPE_FIXED, vec![0x0002_4000]),
            flag_param(b"-___"),
        ]),
        (3, -1, -0x0000_c000)
    );

    assert_eq!(
        eval_math(vec![
            param(b"lfix", TYPE_FIXED, vec![-0x0001_8000]),
            param(b"rfix", TYPE_FIXED, vec![0x0002_8000]),
            flag_param(b"*___"),
        ]),
        (3, -4, -0x0003_c000)
    );

    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![5]),
            param(b"rint", TYPE_INTEGER, vec![2]),
            flag_param(b"div_"),
        ]),
        (3, 2, 2 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![5]),
            param(b"rfix", TYPE_FIXED, vec![0x0000_8000]),
            flag_param(b"div_"),
        ]),
        (3, 10, 10 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![-5]),
            param(b"rint", TYPE_INTEGER, vec![2]),
            flag_param(b"div_"),
        ]),
        (3, -2, -2 << 16)
    );

    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![-7]),
            param(b"rint", TYPE_INTEGER, vec![4]),
            flag_param(b"%___"),
        ]),
        (3, -3, -3 << 16)
    );

    for (op, l, r, want) in [
        (b"<___", 0x0001_4000, 0x0001_8000, true),
        (b"<___", 0x0001_8000, 0x0001_8000, false),
        (b"<=__", 0x0001_8000, 0x0001_8000, true),
        (b">___", 0x0002_0000, 0x0001_8000, true),
        (b">=__", 0x0001_0000, 0x0001_8000, false),
        (b"==__", 0x0001_8000, 0x0001_8000, true),
        (b"!=__", 0x0001_4000, 0x0001_8000, true),
    ] {
        let (res, resu, refx) = eval_math(vec![
            param(b"lfix", TYPE_FIXED, vec![l]),
            param(b"rfix", TYPE_FIXED, vec![r]),
            flag_param(op),
        ]);
        let expected_int = i32::from(want);
        assert_eq!(
            (res, resu, refx),
            (if want { 3 } else { 1 }, expected_int, expected_int << 16)
        );
    }

    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![2]),
            param(b"rint", TYPE_INTEGER, vec![4]),
            flag_param(b"and_"),
        ]),
        (3, 1, 1 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![2]),
            param(b"rint", TYPE_INTEGER, vec![4]),
            flag_param(b"xor_"),
        ]),
        (1, 0, 0)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![0]),
            param(b"rfix", TYPE_FIXED, vec![0x0000_8000]),
            flag_param(b"xor_"),
        ]),
        (3, 1, 1 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![0]),
            param(b"rint", TYPE_INTEGER, vec![0]),
            flag_param(b"or__"),
        ]),
        (1, 0, 0)
    );

    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![0]),
            flag_param(b"lnot"),
            flag_param(b"lneg"),
        ]),
        (3, -1, -1 << 16)
    );
    assert_eq!(
        eval_math(vec![
            param(b"lint", TYPE_INTEGER, vec![0]),
            flag_param(b"onot"),
            flag_param(b"oneg"),
        ]),
        (3, -1, -1 << 16)
    );
    assert_eq!(
        eval_math(vec![param(b"lfix", TYPE_FIXED, vec![0x0000_8000])]),
        (3, 0, 0x0000_8000)
    );
}

#[test]
fn math_div_and_mod_by_zero_return_early_without_writing_outputs() {
    let mut world = base_world();
    let mut actions = make_actions(vec![
        make_action(
            1,
            b"math",
            vec![
                param(b"lint", TYPE_INTEGER, vec![10]),
                param(b"rint", TYPE_INTEGER, vec![0]),
                flag_param(b"div_"),
                flag_param(b"onot"),
                param(b"dact", TYPE_ACTIONS, vec![3]),
                param(b"dfld", TYPE_TAG_NAME, vec![tag_i32(b"outp")]),
            ],
        ),
        make_action(
            2,
            b"math",
            vec![
                param(b"lint", TYPE_INTEGER, vec![10]),
                param(b"rfix", TYPE_FIXED, vec![0x0000_8000]),
                flag_param(b"%___"),
                param(b"dact", TYPE_ACTIONS, vec![3]),
                param(b"dfld", TYPE_TAG_NAME, vec![tag_i32(b"outp")]),
            ],
        ),
        make_action(3, b"----", vec![param(b"outp", TYPE_INTEGER, vec![42])]),
    ]);

    assert_eq!(run_trigger(&mut actions, 0, &mut world, 32), 1);
    assert_eq!(actions.indexed(0, b"resu", TYPE_INTEGER, 0), None);
    assert_eq!(actions.indexed(2, b"outp", TYPE_INTEGER, 0), Some(42));

    assert_eq!(run_trigger(&mut actions, 1, &mut world, 64), 1);
    assert_eq!(actions.indexed(1, b"resu", TYPE_INTEGER, 0), None);
    assert_eq!(actions.indexed(2, b"outp", TYPE_INTEGER, 0), Some(42));
}

#[test]
fn math_reads_and_writes_other_action_parameters_and_respects_existing_types() {
    let mut world = base_world();
    let mut actions = make_actions(vec![
        make_action(
            10,
            b"----",
            vec![
                param(b"ival", TYPE_INTEGER, vec![3]),
                param(b"fval", TYPE_FIXED, vec![0x0001_8000]),
            ],
        ),
        make_action(
            20,
            b"----",
            vec![
                param(b"exin", TYPE_INTEGER, vec![99]),
                param(b"exfx", TYPE_FIXED, vec![0]),
            ],
        ),
        make_action(
            30,
            b"math",
            vec![
                param(b"lact", TYPE_ACTIONS, vec![10]),
                param(b"lfld", TYPE_TAG_NAME, vec![tag_i32(b"ival")]),
                param(b"ract", TYPE_ACTIONS, vec![10]),
                param(b"rfld", TYPE_TAG_NAME, vec![tag_i32(b"fval")]),
                flag_param(b"+___"),
                param(b"dact", TYPE_ACTIONS, vec![20]),
                param(b"dfld", TYPE_TAG_NAME, vec![tag_i32(b"newf")]),
                flag_param(b"fixd"),
            ],
        ),
        make_action(
            31,
            b"math",
            vec![
                param(b"lfix", TYPE_FIXED, vec![0x0004_8000]),
                param(b"dact", TYPE_ACTIONS, vec![20]),
                param(b"dfld", TYPE_TAG_NAME, vec![tag_i32(b"exin")]),
                flag_param(b"fixd"),
            ],
        ),
        make_action(
            32,
            b"math",
            vec![
                param(b"lfix", TYPE_FIXED, vec![0x0002_8000]),
                param(b"dact", TYPE_ACTIONS, vec![20]),
                param(b"dfld", TYPE_TAG_NAME, vec![tag_i32(b"exfx")]),
                param(b"resu", TYPE_FIXED, vec![]),
                param(b"refx", TYPE_INTEGER, vec![]),
            ],
        ),
    ]);

    assert_eq!(run_trigger(&mut actions, 2, &mut world, 32), 3);
    assert_eq!(actions.indexed(2, b"resu", TYPE_INTEGER, 0), Some(4));
    assert_eq!(
        actions.indexed(2, b"refx", TYPE_FIXED, 0),
        Some(0x0004_8000)
    );
    assert_eq!(
        actions.indexed(1, b"newf", TYPE_FIXED, 0),
        Some(0x0004_8000)
    );

    assert_eq!(run_trigger(&mut actions, 3, &mut world, 32), 3);
    assert_eq!(actions.indexed(1, b"exin", TYPE_INTEGER, 0), Some(4));
    assert_eq!(actions.indexed(1, b"exin", TYPE_FIXED, 0), None);

    assert_eq!(run_trigger(&mut actions, 4, &mut world, 32), 3);
    assert_eq!(
        actions.indexed(1, b"exfx", TYPE_FIXED, 0),
        Some(0x0002_8000)
    );
    assert_eq!(
        actions.indexed(4, b"resu", TYPE_FIXED, 0),
        Some(0x0002_8000)
    );
    assert_eq!(actions.indexed(4, b"refx", TYPE_INTEGER, 0), Some(2));
}

#[test]
fn all_62_registered_map_action_procs_are_dispatched() {
    assert_eq!(REGISTERED_MAP_ACTION_PROCS.len(), 62);
    for &(tag_bytes, min_gameplay, _flags) in &REGISTERED_MAP_ACTION_PROCS {
        let mut world = base_world();
        world.formation_globals.gameplay_version = GAMEPLAY_1_8_5.max(i32::from(min_gameplay) + 1);
        let mut actions = make_actions(vec![make_action(1, &tag_bytes, vec![])]);
        let mut rng = BungieRng::new(1);
        let mut sites = SiteCounts::default();
        let mut ctx = MapActionContext {
            world: &mut world,
            rng: &mut EngineRng {
                rng: &mut rng,
                sites: &mut sites,
            },
            time: 0,
        };
        if let Err(err) = actions.trigger(0, &mut ctx) {
            assert_ne!(
                err.site,
                draw_site::MAP_ACTION_PROC_NOT_IMPLEMENTED,
                "registered proc '{}' hit MAP_ACTION_PROC_NOT_IMPLEMENTED: {err}",
                FourCC::new(tag_bytes)
            );
        }
    }
}
