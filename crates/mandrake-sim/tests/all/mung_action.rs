use mandrake_common::FourCC;
use mandrake_math::BungieRng;
use mandrake_sim::draw_site;
use mandrake_sim::engine_rng::{EngineRng, EngineWorld, SiteCounts};
use mandrake_sim::map_actions::{
    FLAG_ACTIVE, FLAG_SUCCEEDED, MapAction, MapActionContext, MapActions, TYPE_ACTIONS,
    TYPE_INTEGER,
};
use mandrake_tag::map_action::MapActionParameter;

fn p(name: &[u8; 4], kind: i16, values: &[i32]) -> MapActionParameter {
    MapActionParameter {
        kind,
        count: values.len() as i16,
        name: FourCC::new(*name),
        values: values.to_vec(),
    }
}

fn action(identifier: u16, tag: u32, parameters: Vec<MapActionParameter>) -> MapAction {
    MapAction {
        identifier,
        kind: 0,
        tag,
        flags: 0,
        delay: 0,
        delay_range: 0,
        time: 0,
        parameters,
    }
}

const MUNG: u32 = u32::from_be_bytes(*b"mung");
const TARGET: i32 = 200;
const OTHER: i32 = 201;

fn actions(mung: Vec<MapActionParameter>, target: Vec<MapActionParameter>) -> MapActions {
    let mut a = MapActions::default();
    a.actions.extend([
        action(100, MUNG, mung),
        action(TARGET as u16, u32::MAX, target),
        action(OTHER as u16, u32::MAX, vec![]),
    ]);
    a
}

fn trigger(a: &mut MapActions, gameplay: i32) -> Result<u32, u32> {
    let mut world = EngineWorld::default();
    world.formation_globals.gameplay_version = gameplay;
    let (mut rng, mut sites) = (BungieRng::new(7), SiteCounts::default());
    let before = rng.state;
    let r = a
        .trigger(
            0,
            &mut MapActionContext {
                world: &mut world,
                rng: &mut EngineRng {
                    rng: &mut rng,
                    sites: &mut sites,
                },
                time: 640,
            },
        )
        .map_err(|e| e.site)?;
    assert_eq!(rng.state, before, "no delay range, so nothing draws");
    Ok(r)
}

fn names(a: &MapActions, i: usize) -> Vec<String> {
    a.actions[i]
        .parameters
        .iter()
        .map(|q| format!("{}={:?}", q.name, q.values))
        .collect()
}

#[test]
fn the_result_is_zero_so_the_trigger_fails() {
    let mut a = actions(vec![], vec![]);
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
}

#[test]
fn pins_adds_the_next_parameter_and_aact_activates() {
    let mut a = actions(
        vec![
            p(b"deoa", TYPE_ACTIONS, &[OTHER]),
            p(b"pins", TYPE_ACTIONS, &[TARGET]),
            p(b"link", TYPE_ACTIONS, &[0x8d06]),
            p(b"aact", TYPE_ACTIONS, &[TARGET]),
        ],
        vec![p(b"link", TYPE_ACTIONS, &[0x8d07])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["link=[36103]", "link=[36102]"]);
    assert_ne!(a.actions[1].flags & FLAG_ACTIVE, 0);
    assert_eq!(a.actions[1].time, 640);
    assert_eq!(a.actions[2].flags & FLAG_ACTIVE, 0);
}

#[test]
fn prep_replaces_by_name_and_type() {
    let mut a = actions(
        vec![
            p(b"prep", TYPE_ACTIONS, &[TARGET]),
            p(b"stat", TYPE_ACTIONS, &[9]),
        ],
        vec![
            p(b"stat", TYPE_ACTIONS, &[1]),
            p(b"keep", TYPE_INTEGER, &[5]),
            p(b"stat", TYPE_INTEGER, &[2]),
            p(b"stat", TYPE_ACTIONS, &[]),
        ],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(names(&a, 1), ["keep=[5]", "stat=[2]", "stat=[9]"]);
}

#[test]
fn pdel_drops_by_name_and_type() {
    let mut a = actions(
        vec![
            p(b"pdel", TYPE_ACTIONS, &[TARGET]),
            p(b"stat", TYPE_ACTIONS, &[9]),
        ],
        vec![
            p(b"stat", TYPE_ACTIONS, &[1]),
            p(b"keep", TYPE_INTEGER, &[5]),
        ],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(names(&a, 1), ["keep=[5]"]);
}

#[test]
fn an_edit_consumes_the_next_parameter() {
    let mut a = actions(
        vec![
            p(b"pins", TYPE_ACTIONS, &[TARGET]),
            p(b"aact", TYPE_ACTIONS, &[OTHER]),
        ],
        vec![],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(a.actions[2].flags & FLAG_ACTIVE, 0);
    assert_eq!(names(&a, 1), [format!("aact=[{OTHER}]")]);
}

#[test]
fn later_elements_run_under_the_consumed_name() {
    let mut a = actions(
        vec![
            p(b"pins", TYPE_ACTIONS, &[TARGET, OTHER]),
            p(b"link", TYPE_ACTIONS, &[1, 2]),
        ],
        vec![],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(names(&a, 1), ["link=[1, 2]"]);
    assert!(names(&a, 2).is_empty());
}

#[test]
fn a_longer_consumed_parameter_reads_past_the_list() {
    let mut a = actions(
        vec![
            p(b"pins", TYPE_ACTIONS, &[TARGET]),
            p(b"link", TYPE_ACTIONS, &[1, 2, 3]),
        ],
        vec![],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["link=[1, 2, 3]"]);

    let mut a = actions(
        vec![
            p(b"pins", TYPE_ACTIONS, &[TARGET]),
            p(b"aact", TYPE_ACTIONS, &[1, 2, 3]),
        ],
        vec![],
    );
    assert_eq!(trigger(&mut a, 0x73c), Err(draw_site::MUNGER_READ_PAST_END));
}

#[test]
fn adea_adel_and_asuc() {
    let mut a = actions(
        vec![
            p(b"aact", TYPE_ACTIONS, &[TARGET]),
            p(b"adea", TYPE_ACTIONS, &[TARGET]),
            p(b"asuc", TYPE_ACTIONS, &[OTHER]),
        ],
        vec![],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(a.actions[1].flags & FLAG_ACTIVE, 0);
    assert_ne!(a.actions[2].flags & FLAG_SUCCEEDED, 0);

    let mut a = actions(vec![p(b"adel", TYPE_ACTIONS, &[TARGET])], vec![]);
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(a.actions[1].identifier, 0);
    assert_eq!(a.index_of(TARGET), None);
}

#[test]
fn an_unknown_target_consumes_nothing() {
    let mut a = actions(
        vec![
            p(b"pins", TYPE_ACTIONS, &[999]),
            p(b"aact", TYPE_ACTIONS, &[TARGET]),
        ],
        vec![],
    );
    trigger(&mut a, 0x73c).unwrap();
    assert_ne!(a.actions[1].flags & FLAG_ACTIVE, 0);
}

#[test]
fn only_lists_act() {
    let mut a = actions(vec![p(b"aact", TYPE_INTEGER, &[TARGET])], vec![]);
    trigger(&mut a, 0x73c).unwrap();
    assert_eq!(a.actions[1].flags & FLAG_ACTIVE, 0);
}

#[test]
fn the_gameplay_gates() {
    let mut a = actions(vec![p(b"aact", TYPE_ACTIONS, &[TARGET])], vec![]);
    trigger(&mut a, 0).unwrap();
    assert_eq!(a.actions[1].flags & FLAG_ACTIVE, 0);

    let reboot = || {
        let mut a = actions(
            vec![p(b"areb", TYPE_ACTIONS, &[TARGET])],
            vec![
                p(b"#cst", TYPE_INTEGER, &[1]),
                p(b"keep", TYPE_INTEGER, &[2]),
            ],
        );
        a.actions[1].flags = FLAG_ACTIVE | FLAG_SUCCEEDED | 0x4;
        a
    };
    let mut a = reboot();
    trigger(&mut a, 0x6b8).unwrap();
    assert_eq!(names(&a, 1).len(), 2);
    assert_ne!(a.actions[1].flags & FLAG_ACTIVE, 0);

    let mut a = reboot();
    trigger(&mut a, 0x6b9).unwrap();
    assert_eq!(names(&a, 1), ["keep=[2]"]);
    assert_eq!(a.actions[1].flags, 0x4);

    let mut a = reboot();
    a.actions[1].flags |= 1;
    trigger(&mut a, 0x6b9).unwrap();
    assert_ne!(a.actions[1].flags & FLAG_ACTIVE, 0);
}

#[test]
fn the_stops() {
    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"stat", TYPE_INTEGER, &[9]),
        ],
        vec![p(b"stat", TYPE_INTEGER, &[1])],
    );
    assert_eq!(
        trigger(&mut a, 0x73c),
        Err(draw_site::MUNGER_APPEND_FROM_OWN_ARRAY)
    );
    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"stat", TYPE_ACTIONS, &[1, 2, 3, 4, 5]),
        ],
        vec![],
    );
    assert_eq!(
        trigger(&mut a, 0x73c),
        Err(draw_site::MUNGER_APPEND_FROM_OWN_ARRAY)
    );
    let mut a = actions(vec![p(b"adel", TYPE_ACTIONS, &[100])], vec![]);
    assert_eq!(
        trigger(&mut a, 0x73c),
        Err(draw_site::MUNGER_DELETES_ITSELF)
    );
}

#[test]
fn papp_new_parameter_reads_target_serialized_bytes() {
    let mut a = actions(
        vec![p(b"papp", TYPE_ACTIONS, &[TARGET]), p(b"dele", 0, &[1])],
        vec![p(b"subj", 1, &[7])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["subj=[7]", "dele=[1]"]);

    let mut a = actions(
        vec![p(b"papp", TYPE_ACTIONS, &[TARGET]), p(b"dele", 0, &[1])],
        vec![p(b"flag", 0, &[1])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["flag=[1]", "dele=[0]"]);

    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"stat", TYPE_ACTIONS, &[9]),
        ],
        vec![],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["stat=[3]"]);
}

#[test]
fn papp_new_parameter_decodes_multi_byte_types() {
    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"copy", TYPE_ACTIONS, &[0, 0, 0, 0, 0]),
        ],
        vec![p(b"subj", 2, &[-2])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    let name_le = u32::from_be_bytes(*b"subj").to_le_bytes();
    let name_lo = i32::from(i16::from_le_bytes([name_le[0], name_le[1]]));
    let name_hi = i32::from(i16::from_le_bytes([name_le[2], name_le[3]]));
    assert_eq!(
        a.actions[1].parameters[1].values,
        vec![2, 1, name_lo, name_hi, -2]
    );

    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"ints", TYPE_INTEGER, &[0, 0, 0]),
        ],
        vec![p(b"val0", TYPE_INTEGER, &[0x1234_5678])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    let header_word = i32::from_le_bytes([TYPE_INTEGER as u8, 0, 1, 0]);
    let name_word = u32::from_be_bytes(*b"val0") as i32;
    assert_eq!(
        a.actions[1].parameters[1].values,
        vec![header_word, name_word, 0x1234_5678]
    );

    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            MapActionParameter {
                kind: 13,
                count: 1,
                name: FourCC::new(*b"cent"),
                values: vec![0, 0],
            },
        ],
        vec![p(b"val0", TYPE_INTEGER, &[99])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(a.actions[1].parameters[1].count, 1);
    assert_eq!(
        a.actions[1].parameters[1].values,
        vec![header_word, name_word]
    );
}

#[test]
fn papp_new_parameter_respects_pool_limits() {
    let make_near_full = |filler_ints: usize| {
        let mut a = actions(
            vec![p(b"papp", TYPE_ACTIONS, &[TARGET]), p(b"dele", 0, &[1])],
            vec![p(b"subj", 1, &[7])],
        );
        a.actions[2].parameters.push(MapActionParameter {
            kind: TYPE_INTEGER,
            count: filler_ints as i16,
            name: FourCC::new(*b"fill"),
            values: vec![0; filler_ints],
        });
        a
    };

    let mut a = make_near_full(24560);
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["subj=[7]"]);

    let mut a = make_near_full(24557);
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["subj=[7]", "dele=[]"]);
    assert_eq!(a.actions[1].parameters[1].count, 0);

    let mut a = make_near_full(24556);
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["subj=[7]", "dele=[1]"]);
}

#[test]
fn papp_existing_parameter_within_padding_duplicates_own_elements() {
    let mut a = actions(
        vec![p(b"papp", TYPE_ACTIONS, &[TARGET]), p(b"dele", 0, &[0])],
        vec![p(b"dele", 0, &[1])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["dele=[1, 1]"]);
    assert_eq!(a.actions[1].parameters[0].count, 2);

    let mut a = actions(
        vec![
            p(b"papp", TYPE_ACTIONS, &[TARGET]),
            p(b"subj", TYPE_ACTIONS, &[999]),
        ],
        vec![p(b"subj", TYPE_ACTIONS, &[42])],
    );
    assert_eq!(trigger(&mut a, 0x73c), Ok(1));
    assert_eq!(names(&a, 1), ["subj=[42, 42]"]);
    assert_eq!(a.actions[1].parameters[0].count, 2);

    let mut a = actions(
        vec![p(b"papp", TYPE_ACTIONS, &[TARGET]), p(b"dele", 0, &[0, 0])],
        vec![p(b"dele", 0, &[1])],
    );
    assert_eq!(
        trigger(&mut a, 0x73c),
        Err(draw_site::MUNGER_APPEND_FROM_OWN_ARRAY)
    );
}
