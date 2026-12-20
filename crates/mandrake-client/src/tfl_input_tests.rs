use super::*;

#[test]
fn the_typed_key() {
    use crate::controls::MythKey;
    use std::collections::BTreeSet;
    let mut t = TypedKeys::default();
    let mut held = BTreeSet::new();
    let poll = |t: &mut TypedKeys, held: &BTreeSet<u8>| t.poll(|k| held.contains(&k.0));
    assert_eq!(poll(&mut t, &held), -1);
    held.insert(0x2e);
    held.insert(0x20);
    assert_eq!(poll(&mut t, &held), 0x20);
    assert_eq!(poll(&mut t, &held), 0x2e);
    held.remove(&0x20);
    let keys: Vec<i16> = (0..14).map(|_| poll(&mut t, &held)).collect();
    assert_eq!(keys[..13], [-1; 13]);
    assert_eq!(keys[13], 0x2e);
    assert_eq!(poll(&mut t, &held), -1);
    assert_eq!(poll(&mut t, &held), -1);
    assert_eq!(poll(&mut t, &held), 0x2e);
    held.clear();
    assert_eq!(poll(&mut t, &held), -1);
    t.latch(MythKey(0x47));
    assert_eq!(poll(&mut t, &held), 0x47);
    assert_eq!(poll(&mut t, &held), -1);
    held.insert(MythKey::SHIFT.0);
    assert_eq!(poll(&mut t, &held), MythKey::SHIFT.0 as i16);
    assert!((0..20).all(|_| poll(&mut t, &held) == -1));
}

#[test]
fn the_waypoint_and_group_rules() {
    assert_eq!(distance((0, 0), (3, 4)), 5);
    assert_eq!(chebyshev((0, 0), (3, -9)), 9);
}

#[test]
fn a_removed_or_replaced_monster_leaves_the_selection() {
    let mut sel = TflSelection {
        selected: vec![1, 2, 3],
        ..TflSelection::default()
    };
    let ids = |s: usize| Some(100 + s as i16);
    sel.forget_removed_by(ids);
    assert_eq!(sel.selected, [1, 2, 3]);
    sel.forget_removed_by(|s| match s {
        2 => None,
        3 => Some(7),
        _ => ids(s),
    });
    assert_eq!(sel.selected, [1]);
    sel.selected.push(3);
    sel.forget_removed_by(|s| if s == 3 { Some(7) } else { ids(s) });
    assert_eq!(sel.selected, [1, 3]);
}

mod attack_tests {
    use super::super::*;

    #[test]
    fn a_command_unframes_the_selection_and_frames_its_targets() {
        let mut sel = TflSelection {
            selected: vec![1, 2],
            ..TflSelection::default()
        };
        assert_eq!(sel.framed_monsters(), [1, 2]);
        sel.highlight_targets(None, &[2, 7, 8]);
        sel.after_command();
        assert_eq!(
            sel.framed_monsters(),
            [7, 8],
            "the selection unframed, not target 2"
        );
        for poll in 1..=7 {
            sel.unframed.update(1);
            sel.flash_poll();
            let want: &[usize] = if poll < 7 { &[7, 8] } else { &[1, 2] };
            assert_eq!(sel.framed_monsters(), want, "poll {poll}");
        }
        sel.highlight_targets(Some(40), &[]);
        assert_eq!(sel.framed_object(), Some(40));
        for _ in 0..7 {
            sel.flash_poll();
        }
        assert_eq!(sel.framed_object(), None);
    }

    #[test]
    fn select_nothing_ends_the_mode_and_an_add_clears_the_orders() {
        let mut sel = TflSelection {
            strings: SelectionStrings {
                insm: (0..20).map(|i| format!("insm {i}").into_bytes()).collect(),
                insp: Vec::new(),
                infn: vec![b"Short Line".to_vec()],
            },
            ..TflSelection::with_rules(SelectionRules::TFL)
        };
        sel.set_mode(Mode::Formation);
        assert_eq!(sel.prompts, (b"insm 2".to_vec(), b"Short Line".to_vec()));
        sel.waypoints = vec![(1, 2)];
        let mut ids = vec![];
        sel.machine.adjust(&mut ids, 4, si::Adjust::Add);
        sel.selection_changed();
        assert_eq!(sel.mode, Mode::Formation, "an add keeps the mode");
        assert!(std::mem::take(&mut sel.clear_markers) && sel.waypoints.is_empty());
        sel.machine.adjust(&mut ids, 4, si::Adjust::Add);
        sel.selection_changed();
        assert!(!sel.clear_markers, "mode 0 with the monster in: no change");
        sel.waypoints = vec![(1, 2)];
        sel.input.start(RENAME_LENGTH, 0);
        sel.machine.clear_selection(&mut ids);
        sel.selection_changed();
        assert_eq!(sel.mode, Mode::None);
        assert_eq!(sel.prompts, (Vec::new(), Vec::new()));
        assert!(sel.clear_markers && sel.waypoints.is_empty() && !sel.input.typing());
        for (mode, pair) in [
            (Mode::Presets, (0, 1)),
            (Mode::Attack, (4, 5)),
            (Mode::Special, (6, 7)),
            (Mode::Rename, (8, 9)),
        ] {
            sel.set_mode(mode);
            let want = |i: usize| format!("insm {i}").into_bytes();
            assert_eq!(sel.prompts, (want(pair.0), want(pair.1)), "{mode:?}");
        }
    }

    #[test]
    fn ctrl_s_press_clears_the_markers_and_the_waypoints() {
        let mut sel = TflSelection {
            waypoints: vec![(5, 5)],
            ..TflSelection::default()
        };
        let ctrl = MouseAction {
            attack_ground: true,
            ..MouseAction::default()
        };
        sel.attack_mode(&ctrl);
        assert!(sel.clear_markers && sel.waypoints.is_empty());
        assert_eq!(sel.mode, Mode::None, "no selection, no mode");
        sel.clear_markers = false;
        sel.attack_ground_was = true;
        sel.attack_mode(&ctrl);
        assert!(!sel.clear_markers, "held, not pressed");
    }

    #[test]
    fn detach_is_tfl_15_s_rule() {
        assert_eq!(detach_step(false, 0, &[0], 0), DetachStep::To(0));
        assert_eq!(detach_step(true, 0, &[0], 0), DetachStep::Nothing);
        assert_eq!(detach_step(true, -1, &[], 0), DetachStep::Nothing);
        assert_eq!(detach_step(true, 0, &[0, 3], 0), DetachStep::To(3));
        assert_eq!(detach_step(true, 1, &[2, 1], 1), DetachStep::To(2));
        assert_eq!(detach_step(true, 0, &[0, 1, 2], 0), DetachStep::PickPlayer);
    }

    #[test]
    fn ctrl_and_the_right_button_latch_the_attack_mode() {
        let mut sel = TflSelection::with_rules(SelectionRules::TFL);
        let ctrl = |held: bool| MouseAction {
            attack_ground: held,
            ..MouseAction::default()
        };
        sel.attack_mode(&ctrl(true));
        assert_eq!(sel.mode, Mode::None, "no selection");
        sel.attack_ground_was = false;
        sel.selected = vec![0];
        sel.attack_mode(&ctrl(true));
        sel.attack_ground_was = true;
        assert_eq!(sel.mode, Mode::Attack);
        for _ in 0..5 {
            sel.attack_mode(&ctrl(true));
        }
        let mut polls = 0;
        while sel.mode == Mode::Attack {
            sel.attack_mode(&ctrl(false));
            polls += 1;
        }
        assert_eq!(polls, 9, "7..0 counted, then below 0");
    }
}

mod rules_tests {
    use super::super::*;

    struct Polled {
        builder: si::ActionBuilder,
        t: u64,
    }

    impl Polled {
        fn new() -> Self {
            Self {
                builder: si::ActionBuilder::default(),
                t: 100,
            }
        }

        fn action(&mut self, cursor: (i32, i32), left: bool, right: bool) -> MouseAction {
            self.t += 1;
            MouseAction::polled(
                &mut self.builder,
                self.t,
                si::PollState {
                    cursor: (cursor.0 as i16, cursor.1 as i16),
                    left,
                    right,
                    ..si::PollState::default()
                },
            )
        }
    }

    #[test]
    fn the_poll_s_double_click_is_myth2_s() {
        for (gap, double) in [(1, true), (5, true), (9, true), (10, false), (20, false)] {
            let mut p = Polled::new();
            let a = p.action((10, 10), true, false);
            assert!(a.left_held && a.left_pressed && !a.double);
            let a = p.action((10, 10), true, false);
            assert!(a.left_held && !a.left_pressed, "held, not pressed again");
            for _ in 0..gap {
                p.action((10, 10), false, false);
            }
            let a = p.action((10, 10), true, false);
            assert!(a.left_pressed);
            assert_eq!(a.double, double, "a press {gap} polls after the release");
        }
        let mut p = Polled::new();
        p.action((0, 0), false, true);
        p.action((0, 0), false, false);
        let a = p.action((0, 0), false, true);
        assert!(a.right_pressed && a.right_double);
        let a = MouseAction {
            option: true,
            control: true,
            ..MouseAction::default()
        };
        let f = input_action(&a, false, true, false).flags;
        assert!(f.test(si::OPTION) && f.test(si::CONTROL));
        let f = input_action(&a, false, false, false).flags;
        assert!(!f.test(si::OPTION) && !f.test(si::CONTROL));
        let rd = MouseAction {
            right_double: true,
            ..MouseAction::default()
        };
        assert!(
            !input_action(&rd, false, false, false)
                .flags
                .test(si::RIGHT_DOUBLE)
        );
        assert!(
            input_action(&rd, false, false, true)
                .flags
                .test(si::RIGHT_DOUBLE)
        );
    }
}

mod film_tests {
    use super::super::*;

    #[test]
    fn chat_message_is_the_teams_unless_shift_or_alone() {
        assert_eq!(chat_mode(false, false), Mode::ChatTeam);
        assert_eq!(Mode::ChatTeam.number(), 5);
        assert_eq!(chat_mode(true, false), Mode::ChatAll);
        assert_eq!(chat_mode(false, true), Mode::ChatAll);
        assert_eq!(Mode::ChatAll.number(), 6);
        assert_eq!(Mode::ChatTeam.prompt_strings(), Some((10, 11)));
        assert_eq!(CHAT_LENGTH, 47);
        let p = chat_payload(true, &[b'x'; 60]);
        assert_eq!(p.len(), 2 + 0x31);
        assert_eq!((p[1], p[2 + 0x2f], p[2 + 0x30]), (1, b'x', 0));
    }
}
