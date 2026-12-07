use super::*;
use crate::monsters::ACTION_STANDING;
use mandrake_tag::MapActionParameter;

fn param(name: &[u8; 4], kind: i16, values: Vec<i32>) -> MapActionParameter {
    let count = if kind == TYPE_POINT {
        (values.len() / 2) as i16
    } else {
        values.len() as i16
    };
    MapActionParameter {
        kind,
        count,
        name: FourCC(*name),
        values,
    }
}

fn make_action(
    id: u16,
    tag: u32,
    flags: u32,
    parameters: Vec<MapActionParameter>,
) -> RuntimeAction {
    RuntimeAction {
        record: MapActionRecord {
            identifier: id,
            kind: 0,
            tag,
            flags,
            delay: 0,
            delay_range: 0,
            field_1c: 0,
            time: 0,
            param_offset: 0,
            param_size: 0,
            parameters,
        },
        extra: ActionExtra::None,
        param_offset: 0,
        param_size: 0,
    }
}

fn make_runtime(mut actions: Vec<RuntimeAction>) -> MapActionRuntime {
    let mut param_buf = Vec::new();
    for act in &mut actions {
        let bytes = serialize_params_le(&act.record.parameters);
        let off = param_buf.len() as u32;
        let sz = bytes.len() as u16;
        param_buf.extend_from_slice(&bytes);
        act.param_offset = off;
        act.param_size = sz;
        act.record.param_offset = off;
        act.record.param_size = sz;
    }
    let mut action_by_id = HashMap::with_capacity(actions.len());
    for (idx, a) in actions.iter().enumerate() {
        if a.record.identifier != 0 {
            action_by_id.entry(a.record.identifier).or_insert(idx);
        }
    }
    MapActionRuntime {
        initialized: true,
        difficulty: 2,
        actions,
        action_by_id,
        monster_id_cache: HashMap::new(),
        param_buf,
        game_outcome: None,
        sound_events: Vec::new(),
        lpgr_spawns: Vec::new(),
        touched_mesh_cells: Vec::new(),
        narration_events: Vec::new(),
        active_subtitle: None,
        active_fade: None,
        particle_density_mult: 0x100,
        last_camera_hint: None,
        camera_actions: Vec::new(),
        camera_action_seq: 0,
        tuni_most_subjects: HashMap::new(),
        tuni_initial_count: HashMap::new(),
        tuni_vitality_at_start: HashMap::new(),
        scenery_by_marker_id: HashMap::new(),
        spawned_monster_markers: HashSet::new(),
        sniffer: None,
        overhead_map_visible: false,
        trigger_stack: Vec::new(),
        pending_attacks: Vec::new(),
        datum_ids: crate::setup::DatumIds::default(),
    }
}

fn make_monster(id: i16, obj_idx: usize, team: i16) -> M3Monster {
    M3Monster {
        identifier: id,
        unit_tag: FourCC(*b"test"),
        monster_tag: FourCC(*b"test"),
        object_index: obj_idx,
        team,
        owner_player: if team == 0 { 0 } else { -1 },
        marker_index: None,
        flags: 0,
        flags2: 0,
        desired_facing: 0,
        goal_facing: 0,
        action: ACTION_STANDING,
        sub_action: 0,
        field_0f: 0,
        blocked_ticks: 0,
        dist_to_dest: 0,
        waypoint_count: 0,
        waypoint_index: 0,
        waypoints: Vec::new(),
        has_path: false,
        dest_x: 0,
        dest_y: 0,
        path_dest_x: 0,
        path_dest_y: 0,
        timer_b2: 0,
        mana: 0,
        ammo_remaining: 5,
        movement_speed: 0x20,
        field_df: 0,
        confusion_timer: 0,
        idle_timer: 0,
        alive: true,
        target: None,
        formation_id: 0,
        formation_type: 0,
        formation_slot: 0,
        formation_facing: 0,
        attack_index: -1,
        attack_cooldown: 0,
        attack_vel: 0,
        attack_flight_time: 0,
        attack_pitch: 0,
        attack_target_pos: None,
        guard_pos: None,
        special_requested: false,
        kills: 0,
        damage_dealt: 0,
        damage_taken: 0,
        experience: 0,
        levels_survived: 0,
        unit_perm: 0x1f,
        name_index: 0,
        custom_name: String::new(),
        last_attacker: None,
        controllable: true,
        is_winning_team: false,
        map_action_waypoint_reached: false,
        map_action_index: None,
        pickup_object: None,
        pickup_object_gen: 0,
        carried_object: None,
        carried_artifact: None,
        cell_impassability_flags: 0,
    }
}

#[test]
fn acli_rand_only_dech_and_error_triggers() {
    let mut rt = make_runtime(vec![
        make_action(
            1,
            TAG_ACLI,
            0,
            vec![
                param(b"acti", TYPE_ACTIONS, vec![2, 3, 4]),
                param(b"rand", 0, vec![]),
            ],
        ),
        make_action(2, TAG_FADE, 0, vec![]),
        make_action(3, TAG_FADE, 0, vec![]),
        make_action(4, TAG_FADE, 0, vec![]),
        make_action(
            5,
            TAG_ACLI,
            0,
            vec![
                param(b"acti", TYPE_ACTIONS, vec![6, 7]),
                param(b"only", 0, vec![]),
            ],
        ),
        make_action(
            6,
            TAG_FADE,
            FLAG_ACTIVATE_ONCE | FLAG_EVER_ACTIVATED,
            vec![],
        ),
        make_action(7, TAG_FADE, 0, vec![]),
        make_action(
            8,
            TAG_ACLI,
            0,
            vec![
                param(b"deac", TYPE_ACTIONS, vec![7]),
                param(b"dech", TYPE_FIXED, vec![0x10000]),
            ],
        ),
        make_action(
            9,
            TAG_FADE,
            0,
            vec![
                param(b"acer", TYPE_ACTIONS, vec![2]),
                param(b"deer", TYPE_ACTIONS, vec![3]),
            ],
        ),
    ]);
    let mut rng = M3Rng::with_recording(0x1234_5678, true);

    assert_eq!(rt.execute_acli(0, 10, &mut rng), 2);
    let active_count = (1..=3)
        .filter(|&i| (rt.actions[i].record.flags & FLAG_ACTIVE) != 0)
        .count();
    assert_eq!(active_count, 1);
    assert!(rng.log.iter().any(|d| d.site == SITE_ACLI_RAND));

    assert_eq!(rt.execute_acli(4, 10, &mut rng), 2);
    assert_eq!(rt.actions[5].record.flags & FLAG_ACTIVE, 0);
    assert_ne!(rt.actions[6].record.flags & FLAG_ACTIVE, 0);

    assert_eq!(rt.execute_acli(7, 10, &mut rng), 2);
    assert_eq!(rt.actions[6].record.flags & FLAG_ACTIVE, 0);
    assert!(rng.log.iter().any(|d| d.site == SITE_ACLI_DECH));

    rt.actions[1].record.flags &= !FLAG_ACTIVE;
    rt.actions[2].record.flags |= FLAG_ACTIVE;
    rt.set_action_error(8, 10, &mut rng);
    assert_ne!(rt.actions[1].record.flags & FLAG_ACTIVE, 0);
    assert_eq!(rt.actions[2].record.flags & FLAG_ACTIVE, 0);
}

#[test]
fn endg_noce_sets_no_celebrate_on_winning_team() {
    let mut rt = make_runtime(vec![make_action(
        1,
        TAG_ENDG,
        0,
        vec![param(b"ligh", 0, vec![]), param(b"noce", 0, vec![])],
    )]);
    let mut monsters = vec![make_monster(10, 0, 0), make_monster(11, 1, 1)];
    assert_eq!(rt.execute_endg(0, 100, &mut monsters), 2);
    assert_ne!(monsters[0].flags & MONS_FLAG_NO_CELEBRATE, 0);
    assert_eq!(monsters[1].flags & MONS_FLAG_NO_CELEBRATE, 0);
}

#[test]
fn cyclic_map_actions_link_and_mung_are_bounded() {
    let geac = u32::from_be_bytes(*b"geac");
    let a1 = make_action(
        1,
        geac,
        0,
        vec![
            param(b"acoa", TYPE_ACTIONS, vec![2]),
            param(b"deod", TYPE_ACTIONS, vec![2]),
        ],
    );
    let a2 = make_action(
        2,
        geac,
        0,
        vec![
            param(b"acoa", TYPE_ACTIONS, vec![1]),
            param(b"deod", TYPE_ACTIONS, vec![1]),
        ],
    );
    let mut rt = make_runtime(vec![a1, a2]);
    let mut rng = M3Rng::new(1);
    rt.activate_action(0, 0, &mut rng);
    assert_ne!(rt.actions[0].record.flags & FLAG_ACTIVE, 0);
    rt.deactivate_action(0, 0, &mut rng);
    assert_eq!(rt.actions[0].record.flags & FLAG_ACTIVE, 0);

    let big_vals: Vec<i32> = (0..5000).collect();
    let l1 = make_action(
        10,
        geac,
        0,
        vec![
            param(b"subj", TYPE_MONSTERS, big_vals.clone()),
            param(b"link", TYPE_ACTIONS, vec![11, 11, 11, 11]),
        ],
    );
    let l2 = make_action(
        11,
        geac,
        0,
        vec![
            param(b"subj", TYPE_MONSTERS, big_vals),
            param(b"link", TYPE_ACTIONS, vec![10, 10, 10, 10]),
        ],
    );
    let rt_link = make_runtime(vec![l1, l2]);
    let mut out = Vec::new();
    rt_link.collect_param_values(0, b"subj", 0, &mut out);
    assert!(out.len() <= 16_384);

    let mut rt_buf = make_runtime(vec![make_action(20, geac, 0, Vec::new())]);
    let prev_size = rt_buf.actions[0].param_size;
    rt_buf.actions[0]
        .record
        .parameters
        .push(param(b"subj", TYPE_MONSTERS, vec![1; 40_000]));
    rt_buf.sync_param_buf(0);
    assert_eq!(rt_buf.actions[0].param_size, prev_size);
}

#[test]
fn obmo_parses_mode_time_drco_line_save_restore_and_shake() {
    use crate::snapshot::{M3CameraMove, M3CameraShake, M3CameraTarget};

    let mut rt = make_runtime(vec![
        make_action(
            1,
            TAG_OBMO,
            0,
            vec![
                param(b"mode", 5, vec![1]),
                param(b"dest", 13, vec![10_240, 20_480]),
                param(b"faci", 4, vec![0x4000]),
                param(b"zoom", 8, vec![0x1_0000]),
                param(b"line", 6, vec![64]),
                param(b"angu", 5, vec![8]),
                param(b"zint", 8, vec![0x200]),
                param(b"time", 8, vec![2 << 16]),
                param(b"tfcm", 8, vec![3 << 16]),
                param(b"drco", 0, vec![1]),
                param(b"save", 0, vec![1]),
            ],
        ),
        make_action(
            2,
            TAG_OBMO,
            0,
            vec![param(b"mode", 5, vec![1]), param(b"rest", 0, vec![1])],
        ),
        make_action(
            3,
            TAG_OBMO,
            0,
            vec![
                param(b"mode", 5, vec![0]),
                param(b"shak", 0, vec![1]),
                param(b"dura", 8, vec![4 << 16]),
                param(b"inte", 6, vec![192]),
            ],
        ),
        make_action(
            4,
            TAG_OBMO,
            0,
            vec![param(b"mode", 5, vec![-1]), param(b"shak", 0, vec![1])],
        ),
        make_action(5, TAG_OBMO, 0, vec![param(b"mode", 5, vec![2])]),
    ]);

    assert_eq!(rt.execute_obmo(0, 10), 2);
    assert_eq!(rt.execute_obmo(1, 10), 2);
    assert_eq!(rt.execute_obmo(2, 20), 2);
    assert_eq!(rt.execute_obmo(3, 30), 2);
    assert_eq!(rt.execute_obmo(4, 40), 2);

    assert_eq!(rt.camera_actions.len(), 5);
    assert_eq!(rt.camera_actions[0].seq, 0);
    assert_eq!(rt.camera_actions[0].tick, 10);
    assert_eq!(rt.camera_actions[0].control_flags, 2);
    assert_eq!(rt.camera_actions[0].keep_control, Some(true));
    assert_eq!(
        rt.camera_actions[0].movement,
        Some(M3CameraMove {
            target: M3CameraTarget::Point {
                dest: Some([10_240, 20_480]),
                facing: Some(0x4000),
                zoom: Some(0x1_0000),
            },
            save_current: true,
            linear_speed: Some(64),
            angular_speed: Some(8),
            zoom_speed: Some(0x200),
            max_time_fixed: Some(2 << 16),
            move_time_fixed: Some(3 << 16),
        })
    );
    assert_eq!(rt.camera_actions[0].shake, None);

    assert_eq!(rt.camera_actions[1].seq, 1);
    assert_eq!(rt.camera_actions[1].control_flags, 2);
    assert_eq!(rt.camera_actions[1].keep_control, Some(false));
    assert_eq!(
        rt.camera_actions[1].movement.map(|m| m.target),
        Some(M3CameraTarget::RestoreSaved)
    );

    assert_eq!(rt.camera_actions[2].seq, 2);
    assert_eq!(rt.camera_actions[2].control_flags, 1);
    assert_eq!(rt.camera_actions[2].movement, None);
    assert_eq!(
        rt.camera_actions[2].shake,
        Some(M3CameraShake {
            intensity: 192,
            duration_ticks: 120,
        })
    );

    assert_eq!(rt.camera_actions[3].seq, 3);
    assert_eq!(rt.camera_actions[3].control_flags, 0);
    assert_eq!(
        rt.camera_actions[3].shake,
        Some(M3CameraShake {
            intensity: -1,
            duration_ticks: -1,
        })
    );

    assert_eq!(rt.camera_actions[4].seq, 4);
    assert_eq!(rt.camera_actions[4].control_flags, 4);
}
