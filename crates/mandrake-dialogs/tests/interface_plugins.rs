use std::path::Path;

use mandrake_common::FourCC;
use mandrake_dialogs::canvas::CanvasFit;
use mandrake_dialogs::controls::Behaviour;
use mandrake_dialogs::screens::{
    game_options, lobby, metaserver as ms_screens, net_postgame, new_game, plugins_missing,
    restoring,
};
use mandrake_dialogs::{EngineDialogs, InterfacePicture};
use mandrake_session::metaserver::{MetaserverRoom, MetaserverScreen};
use mandrake_session::net::{
    BackLog, GameOptions, Lobby, LobbyScreen, NetMapset, NetPostgame, Plugin, host_description,
};
use mandrake_session::plugin_fetch::{PluginFetchConfirmItem, PluginFetchModal, PluginFetchSource};
use mandrake_session::{
    Action, FrameInput, FrontEnd, NetScreen, NewGame, PostgameReport, Screen, Text, UiEvent, UiKey,
};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::tag_files::TYPE_INTERFACE;
use mandrake_tag::{EngineTagFiles, TagLookup};

fn encode_bina(width: i16, height: i16, items: &[(FourCC, i16, [i16; 4], &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    out.extend_from_slice(&0i16.to_be_bytes());
    out.extend_from_slice(&0i16.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    for &(kind, id, [top, left, bottom, right], _) in items {
        out.extend_from_slice(&kind.0);
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&0i16.to_be_bytes());
        out.extend_from_slice(&top.to_be_bytes());
        out.extend_from_slice(&left.to_be_bytes());
        out.extend_from_slice(&bottom.to_be_bytes());
        out.extend_from_slice(&right.to_be_bytes());
    }
    for &(_, _, _, name) in items {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    out
}

fn write_synthetic_monolith(path: &Path, tags: &[(FourCC, FourCC, Vec<u8>)]) {
    let mut buf = Vec::new();
    let data_start = SBMonoHeader::SIZE + tags.len() * SBTagHeader::SIZE;
    let mut offsets = Vec::with_capacity(tags.len());
    let mut cursor = data_start as u32;
    for (_, _, payload) in tags {
        offsets.push(cursor);
        cursor += payload.len() as u32;
    }
    let mono = SBMonoHeader {
        r#type: TYPE_INTERFACE,
        version: 0,
        name: encode_c_string("Synthetic Interface"),
        description: encode_c_string("Synthetic Interface"),
        entry_tag_count: 0,
        tag_list_count: tags.len() as u16,
        checksum: [0; 4],
        flags: 0,
        size: cursor,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_MTH2,
    };
    mono.write(&mut buf).unwrap();
    for ((tag_type, tag_id, payload), offset) in tags.iter().zip(offsets) {
        let th = SBTagHeader {
            identifier: -1,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string("synthetic"),
            tag_type: *tag_type,
            tag_id: *tag_id,
            tag_data_offset: offset as i32,
            tag_data_size: payload.len() as i32,
            user_data: 0,
            version: 1,
            destination: -1,
            owner_index: -1,
            signature: SBTagHeader::SIGNATURE,
        };
        th.write(&mut buf).unwrap();
    }
    for (_, _, payload) in tags {
        buf.extend_from_slice(payload);
    }
    std::fs::write(path, buf).unwrap();
}

fn synthetic_front_end(tag: &str, imm6_size: (i16, i16)) -> (EngineDialogs, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-dialogs-synth-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let archive_path = dir.join("synthetic-interface");
    let srsw_items = [
        (
            FourCC(*b"butt"),
            plugins_missing::OK,
            [240, 200, 262, 260],
            "OK",
        ),
        (FourCC(*b"butt"), 2, [240, 120, 262, 180], "Cancel"),
        (FourCC(*b"list"), 3, [40, 20, 120, 200], "Slot"),
        (FourCC(*b"stat"), 4, [10, 20, 30, 200], "Title"),
    ];
    write_synthetic_monolith(
        &archive_path,
        &[
            (
                FourCC(*b"bina"),
                FourCC(*b"imm6"),
                encode_bina(imm6_size.0, imm6_size.1, &[]),
            ),
            (FourCC(*b"bina"), lobby::NE1, encode_bina(800, 600, &[])),
            (
                FourCC(*b"bina"),
                plugins_missing::SRSW,
                encode_bina(400, 300, &srsw_items),
            ),
            (
                FourCC(*b"bina"),
                ms_screens::url_prompt::MEUD,
                encode_bina(
                    360,
                    180,
                    &[
                        (FourCC(*b"stat"), 1, [16, 16, 110, 344], "Message"),
                        (FourCC(*b"butt"), 2, [130, 40, 154, 140], "No"),
                        (FourCC(*b"butt"), 3, [130, 220, 154, 320], "Yes"),
                    ],
                ),
            ),
            (
                FourCC(*b"bina"),
                restoring::PRDB,
                encode_bina(
                    320,
                    120,
                    &[
                        (FourCC(*b"stat"), 1, [16, 16, 48, 304], "Status"),
                        (FourCC(*b"butt"), 2, [82, 110, 106, 210], "Cancel"),
                    ],
                ),
            ),
            (
                FourCC(*b"bina"),
                ms_screens::progress::PRDN,
                encode_bina(
                    320,
                    120,
                    &[
                        (FourCC(*b"stat"), 1, [16, 16, 68, 304], "Message"),
                        (FourCC(*b"butt"), 2, [82, 110, 106, 210], "OK"),
                    ],
                ),
            ),
            (
                FourCC(*b"bina"),
                ms_screens::MEDI,
                encode_bina(800, 600, &[]),
            ),
            (
                FourCC(*b"bina"),
                new_game::NEW_GAME,
                encode_bina(
                    800,
                    600,
                    &[(
                        FourCC(*b"list"),
                        new_game::CAMPAIGNS,
                        [40, 20, 120, 200],
                        "Campaigns",
                    )],
                ),
            ),
            (
                FourCC(*b"bina"),
                game_options::NGP,
                encode_bina(
                    800,
                    600,
                    &[(
                        FourCC(*b"list"),
                        game_options::MAPSETS,
                        [40, 20, 120, 200],
                        "Mapsets",
                    )],
                ),
            ),
            (
                FourCC(*b"bina"),
                net_postgame::ENDI,
                encode_bina(640, 480, &[]),
            ),
        ],
    );
    let files = EngineTagFiles {
        paths: vec![archive_path],
        missing_patches: Vec::new(),
        missing_plugins: Vec::new(),
    };
    (EngineDialogs::new(TagLookup::open(&files)), dir)
}

fn minimal_lobby() -> Lobby {
    let description = host_description(&Text(b"Test".to_vec()), &Text::default(), 0);
    Lobby {
        host: false,
        owner: false,
        local_id: 1,
        players: Vec::new(),
        details: None,
        description,
        chat: BackLog::default(),
        locked: false,
        can_start: false,
        host_controls: false,
    }
}

fn lobby_screen<'a>(lobby: &'a Lobby, replies: &'a BackLog) -> LobbyScreen<'a> {
    LobbyScreen {
        lobby,
        latencies: &[],
        replies,
        show_ping: false,
    }
}

fn menu_size(picture: InterfacePicture<'_>) -> (u32, u32) {
    match picture {
        InterfacePicture::Menu(m) => m.size,
        InterfacePicture::Layers { .. } => panic!("expected Menu picture"),
    }
}

#[test]
fn full_art_fitting_for_1024x768_and_stacked_modals_and_loading() {
    let (mut fe, dir) = synthetic_front_end("1024", (1024, 768));
    assert_eq!(fe.canvas_size(), (1024, 768));
    let win = (1920, 1080);

    let step = |fe: &mut EngineDialogs,
                now_ms: u64,
                size: (u32, u32),
                screen: &Screen<'_>,
                events: &[UiEvent]| {
        fe.frame(
            screen,
            &FrameInput {
                now_ms,
                size,
                events,
                sound_busy: false,
                shift_held: false,
                ctrl_held: false,
            },
        )
    };

    let lobby_state = minimal_lobby();
    let replies = BackLog::default();
    let lscreen = Screen::Net(NetScreen::Lobby(lobby_screen(&lobby_state, &replies)));
    step(&mut fe, 0, win, &lscreen, &[]);
    assert_eq!(menu_size(fe.picture(win)), (800, 600));
    let layers = fe.layers();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].dst, [240, 0, 1440, 1080]);
    assert_eq!(
        fe.stack().bottom().unwrap().bounds(),
        mandrake_tag::Rect::new(0, 0, 600, 800)
    );

    let missing_plugins = vec![Plugin {
        name: b"Missing Mod".to_vec(),
        url: Vec::new(),
        checksum: 0,
    }];
    let missing_screen = Screen::Net(NetScreen::MissingPlugins(
        lobby_screen(&lobby_state, &replies),
        &missing_plugins,
    ));
    step(&mut fe, 34, win, &missing_screen, &[]);
    assert_eq!(menu_size(fe.picture(win)), (800, 600));
    let srsw_bounds = fe.stack().top().unwrap().bounds();
    assert_eq!(srsw_bounds, mandrake_tag::Rect::new(150, 200, 450, 600));

    let ok_rect = fe
        .stack()
        .top()
        .unwrap()
        .control(plugins_missing::OK)
        .unwrap()
        .item
        .rect
        .offset(srsw_bounds.left, srsw_bounds.top);
    let ok_canvas = (
        (ok_rect.left + ok_rect.right) / 2,
        (ok_rect.top + ok_rect.bottom) / 2,
    );
    let fit = CanvasFit::new(win, (800, 600));
    let win_x = fit.origin.0 + ((ok_canvas.0 as f64 + 0.5) * fit.size.0 as f64 / 800.0) as i32;
    let win_y = fit.origin.1 + ((ok_canvas.1 as f64 + 0.5) * fit.size.1 as f64 / 600.0) as i32;

    step(
        &mut fe,
        68,
        win,
        &missing_screen,
        &[
            UiEvent::PointerMoved { x: win_x, y: win_y },
            UiEvent::Button {
                left: true,
                pressed: true,
            },
        ],
    );
    let mut actions = step(
        &mut fe,
        102,
        win,
        &missing_screen,
        &[UiEvent::Button {
            left: true,
            pressed: false,
        }],
    )
    .actions;
    for t in 1..=5 {
        actions.extend(step(&mut fe, 102 + t * 34, win, &missing_screen, &[]).actions);
    }
    assert!(
        actions.contains(&Action::Ok),
        "clicking OK on MissingPlugins over 800x600 Lobby in 1920x1080 window should fire Ok, got {actions:?}"
    );

    step(&mut fe, 300, win, &lscreen, &[]);
    let loading = mandrake_session::Loading::default();
    step(&mut fe, 334, win, &Screen::Loading(&loading), &[]);
    assert_eq!(menu_size(fe.picture(win)), (800, 600));
    assert_eq!(fe.layers()[0].dst, [240, 0, 1440, 1080]);

    let postgame = NetPostgame {
        report: PostgameReport::default(),
        can_restart: false,
        can_chat: false,
    };
    let postgame_screen = Screen::Net(NetScreen::Postgame(
        &postgame,
        lobby_screen(&lobby_state, &replies),
    ));
    step(&mut fe, 400, win, &postgame_screen, &[]);
    assert_eq!(menu_size(fe.picture(win)), (640, 480));
    assert_eq!(fe.layers()[0].dst, [240, 0, 1440, 1080]);

    step(&mut fe, 434, win, &Screen::Loading(&loading), &[]);
    assert_eq!(menu_size(fe.picture(win)), (640, 480));
    assert_eq!(fe.layers()[0].dst, [240, 0, 1440, 1080]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_art_larger_than_canvas_expands_and_parity_800x600_stays_unchanged() {
    let (mut fe_small, dir_small) = synthetic_front_end("640", (640, 480));
    assert_eq!(fe_small.canvas_size(), (640, 480));
    let lobby_state = minimal_lobby();
    let replies = BackLog::default();
    let lscreen = Screen::Net(NetScreen::Lobby(lobby_screen(&lobby_state, &replies)));
    fe_small.frame(
        &lscreen,
        &FrameInput {
            now_ms: 0,
            size: (640, 480),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(menu_size(fe_small.picture((640, 480))), (800, 600));
    assert_eq!(fe_small.layers()[0].dst, [0, 0, 640, 480]);
    let _ = std::fs::remove_dir_all(&dir_small);

    let (mut fe_800, dir_800) = synthetic_front_end("800", (800, 600));
    assert_eq!(fe_800.canvas_size(), (800, 600));
    let postgame = NetPostgame {
        report: PostgameReport::default(),
        can_restart: false,
        can_chat: false,
    };
    let postgame_screen = Screen::Net(NetScreen::Postgame(
        &postgame,
        lobby_screen(&lobby_state, &replies),
    ));
    fe_800.frame(
        &postgame_screen,
        &FrameInput {
            now_ms: 0,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(menu_size(fe_800.picture((800, 600))), (800, 600));
    assert_eq!(
        fe_800.stack().bottom().unwrap().bounds(),
        mandrake_tag::Rect::new(60, 80, 540, 720)
    );
    let _ = std::fs::remove_dir_all(&dir_800);
}

#[test]
fn plugins_missing_find_button_and_plugin_fetch_modals_fire_actions() {
    let (mut fe, dir) = synthetic_front_end("fetch-modals", (800, 600));
    let lobby_state = minimal_lobby();
    let replies = BackLog::default();
    let missing_plugins = vec![Plugin {
        name: b"Missing Mod".to_vec(),
        url: Vec::new(),
        checksum: 0x1234_5678,
    }];
    let missing_screen = Screen::Net(NetScreen::MissingPlugins(
        lobby_screen(&lobby_state, &replies),
        &missing_plugins,
    ));

    let click = |fe: &mut EngineDialogs,
                 now_ms: &mut u64,
                 screen: &Screen<'_>,
                 modal: Option<&PluginFetchModal>,
                 dialog_id: FourCC,
                 control_id: i16|
     -> Vec<Action> {
        let dialog = fe.stack().find(dialog_id).expect("dialog open");
        let b = dialog.bounds();
        let rect = dialog
            .control(control_id)
            .expect("control present")
            .item
            .rect
            .offset(b.left, b.top);
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let mut actions = Vec::new();
        for ev in [
            vec![
                UiEvent::PointerMoved { x, y },
                UiEvent::Button {
                    left: true,
                    pressed: true,
                },
            ],
            vec![UiEvent::Button {
                left: true,
                pressed: false,
            }],
            Vec::new(),
            Vec::new(),
        ] {
            *now_ms += 34;
            let out = fe.frame_with_fetch(
                screen,
                modal,
                &FrameInput {
                    now_ms: *now_ms,
                    size: (800, 600),
                    events: &ev,
                    sound_busy: false,
                    shift_held: false,
                    ctrl_held: false,
                },
            );
            actions.extend(out.actions);
        }
        actions
    };

    let mut now_ms = 0u64;
    fe.frame_with_fetch(
        &missing_screen,
        None,
        &FrameInput {
            now_ms,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    let find_actions = click(
        &mut fe,
        &mut now_ms,
        &missing_screen,
        None,
        plugins_missing::SRSW,
        plugins_missing::FIND,
    );
    assert!(
        find_actions.contains(&Action::FindMissingPlugins),
        "expected FIND click to emit FindMissingPlugins, got {find_actions:?}"
    );

    let confirm = PluginFetchModal::Confirm {
        source: PluginFetchSource::NetLobby,
        items: vec![PluginFetchConfirmItem {
            plugin_name: "Missing Mod".to_owned(),
            plugin_checksum: 0x1234_5678,
            source_url: "https://tain.totalcodex.net/m.plug".to_owned(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
            archive_kind: mandrake_common::plugin_registry::ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Missing Mod.plug".to_owned(),
        }],
        unavailable: Vec::new(),
        message: Text(b"Download Missing Mod?".to_vec()),
    };
    let menu = mandrake_session::MainMenu::default();
    let main_screen = Screen::MainMenu(&menu);
    fe.frame_with_fetch(
        &main_screen,
        Some(&confirm),
        &FrameInput {
            now_ms: now_ms + 34,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    let yes_actions = click(
        &mut fe,
        &mut now_ms,
        &main_screen,
        Some(&confirm),
        ms_screens::url_prompt::MEUD,
        ms_screens::url_prompt::YES,
    );
    assert!(yes_actions.contains(&Action::ConfirmPluginFetch));

    let no_actions = click(
        &mut fe,
        &mut now_ms,
        &main_screen,
        Some(&confirm),
        ms_screens::url_prompt::MEUD,
        ms_screens::url_prompt::NO,
    );
    assert!(no_actions.contains(&Action::CancelPluginFetch));

    let downloading = PluginFetchModal::Downloading {
        source: PluginFetchSource::NetLobby,
        plugin_name: Text(b"Missing Mod".to_vec()),
        done_bytes: 512,
        total_bytes: 1024,
        message: Text(b"Downloading...".to_vec()),
    };
    fe.frame_with_fetch(
        &main_screen,
        Some(&downloading),
        &FrameInput {
            now_ms: now_ms + 34,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    let cancel_actions = click(
        &mut fe,
        &mut now_ms,
        &main_screen,
        Some(&downloading),
        restoring::PRDB,
        restoring::CANCEL,
    );
    assert!(cancel_actions.contains(&Action::CancelPluginFetch));

    let notice = PluginFetchModal::Notice {
        message: Text(b"Download failed".to_vec()),
    };
    fe.frame_with_fetch(
        &main_screen,
        Some(&notice),
        &FrameInput {
            now_ms: now_ms + 34,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    let esc_out = fe.frame_with_fetch(
        &main_screen,
        Some(&notice),
        &FrameInput {
            now_ms: now_ms + 68,
            size: (800, 600),
            events: &[UiEvent::Key {
                key: UiKey::Escape,
                pressed: true,
                repeat: false,
                shift: false,
                alt: false,
            }],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert!(esc_out.actions.contains(&Action::DismissPluginFetchNotice));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn metaserver_plugin_fetch_overlay_preserves_mouse_and_keyboard_state_across_240fps_frames() {
    let (mut fe, dir) = synthetic_front_end("ms-fetch-240fps", (800, 600));
    let room = MetaserverRoom {
        connected: true,
        active_room_id: Some(1),
        ..MetaserverRoom::default()
    };
    let ms_screen = MetaserverScreen::Room(&room);
    let confirm = PluginFetchModal::Confirm {
        source: PluginFetchSource::MetaserverRoom { game_id: 7 },
        items: vec![PluginFetchConfirmItem {
            plugin_name: "Room Mod".to_owned(),
            plugin_checksum: 0x1122_3344,
            source_url: "https://tain.totalcodex.net/room.plug".to_owned(),
            sha256: "b".repeat(64),
            size_bytes: 4096,
            archive_kind: mandrake_common::plugin_registry::ArchiveKind::Raw,
            checksum_mismatch_warning: None,
            target_filename: "Room Mod.plug".to_owned(),
        }],
        unavailable: Vec::new(),
        message: Text(b"Download Room Mod?".to_vec()),
    };

    let mut now_ms = 0u64;
    fe.frame_metaserver_with_fetch(
        &ms_screen,
        Some(&confirm),
        &FrameInput {
            now_ms,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );

    let dialog = fe
        .stack()
        .find(ms_screens::url_prompt::MEUD)
        .expect("MEUD open");
    let bounds = dialog.bounds();
    let yes_rect = dialog
        .control(ms_screens::url_prompt::YES)
        .expect("YES button")
        .item
        .rect
        .offset(bounds.left, bounds.top);
    let yes_x = (yes_rect.left + yes_rect.right) / 2;
    let yes_y = (yes_rect.top + yes_rect.bottom) / 2;

    now_ms += 4;
    let down_out = fe.frame_metaserver_with_fetch(
        &ms_screen,
        Some(&confirm),
        &FrameInput {
            now_ms,
            size: (800, 600),
            events: &[
                UiEvent::PointerMoved { x: yes_x, y: yes_y },
                UiEvent::Button {
                    left: true,
                    pressed: true,
                },
            ],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert!(down_out.actions.is_empty());

    for _ in 0..4 {
        now_ms += 4;
        let mid_out = fe.frame_metaserver_with_fetch(
            &ms_screen,
            Some(&confirm),
            &FrameInput {
                now_ms,
                size: (800, 600),
                events: &[],
                sound_busy: false,
                shift_held: false,
                ctrl_held: false,
            },
        );
        assert!(mid_out.actions.is_empty());
    }

    now_ms += 4;
    let mut click_actions = fe
        .frame_metaserver_with_fetch(
            &ms_screen,
            Some(&confirm),
            &FrameInput {
                now_ms,
                size: (800, 600),
                events: &[UiEvent::Button {
                    left: true,
                    pressed: false,
                }],
                sound_busy: false,
                shift_held: false,
                ctrl_held: false,
            },
        )
        .actions;
    for _ in 0..16 {
        now_ms += 4;
        click_actions.extend(
            fe.frame_metaserver_with_fetch(
                &ms_screen,
                Some(&confirm),
                &FrameInput {
                    now_ms,
                    size: (800, 600),
                    events: &[],
                    sound_busy: false,
                    shift_held: false,
                    ctrl_held: false,
                },
            )
            .actions,
        );
    }
    assert!(
        click_actions.contains(&Action::ConfirmPluginFetch),
        "multi-frame mouse click at 240 fps over MetaserverRoom should fire ConfirmPluginFetch, got {click_actions:?}"
    );

    now_ms += 4;
    let mut enter_actions = fe
        .frame_metaserver_with_fetch(
            &ms_screen,
            Some(&confirm),
            &FrameInput {
                now_ms,
                size: (800, 600),
                events: &[UiEvent::Key {
                    key: UiKey::Return,
                    pressed: true,
                    repeat: false,
                    shift: false,
                    alt: false,
                }],
                sound_busy: false,
                shift_held: false,
                ctrl_held: false,
            },
        )
        .actions;
    for _ in 0..32 {
        now_ms += 4;
        enter_actions.extend(
            fe.frame_metaserver_with_fetch(
                &ms_screen,
                Some(&confirm),
                &FrameInput {
                    now_ms,
                    size: (800, 600),
                    events: &[],
                    sound_busy: false,
                    shift_held: false,
                    ctrl_held: false,
                },
            )
            .actions,
        );
    }
    assert!(
        enter_actions.contains(&Action::ConfirmPluginFetch),
        "3-tick Enter press across 240 fps frames should fire ConfirmPluginFetch, got {enter_actions:?}"
    );

    now_ms += 4;
    let mut esc_actions = fe
        .frame_metaserver_with_fetch(
            &ms_screen,
            Some(&confirm),
            &FrameInput {
                now_ms,
                size: (800, 600),
                events: &[UiEvent::Key {
                    key: UiKey::Escape,
                    pressed: true,
                    repeat: false,
                    shift: false,
                    alt: false,
                }],
                sound_busy: false,
                shift_held: false,
                ctrl_held: false,
            },
        )
        .actions;
    for _ in 0..32 {
        now_ms += 4;
        esc_actions.extend(
            fe.frame_metaserver_with_fetch(
                &ms_screen,
                Some(&confirm),
                &FrameInput {
                    now_ms,
                    size: (800, 600),
                    events: &[],
                    sound_busy: false,
                    shift_held: false,
                    ctrl_held: false,
                },
            )
            .actions,
        );
    }
    assert!(
        esc_actions.contains(&Action::CancelPluginFetch),
        "3-tick Escape press across 240 fps frames should fire CancelPluginFetch, got {esc_actions:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_new_game_and_game_options_repopulate_lists_when_catalog_changes() {
    let (mut fe, dir) = synthetic_front_end("repopulate-lists", (800, 600));
    let list_rows = |fe: &EngineDialogs, dialog_id: FourCC, control_id: i16| -> usize {
        let dialog = fe.stack().find(dialog_id).expect("dialog open");
        let ctrl = dialog.control(control_id).expect("list control");
        let Behaviour::List(list) = &ctrl.behaviour else {
            panic!("expected List control");
        };
        list.row_count()
    };

    let mut ng = NewGame {
        campaigns: vec![Text(b"Myth II: Soulblighter".to_vec())],
        no_menu: true,
        ..NewGame::default()
    };
    fe.frame(
        &Screen::NewGame(&ng),
        &FrameInput {
            now_ms: 0,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(list_rows(&fe, new_game::NEW_GAME, new_game::CAMPAIGNS), 1);

    ng.campaigns.push(Text(b"Chimera".to_vec()));
    fe.frame(
        &Screen::NewGame(&ng),
        &FrameInput {
            now_ms: 34,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(list_rows(&fe, new_game::NEW_GAME, new_game::CAMPAIGNS), 2);

    let mapset_one = NetMapset {
        name: Text(b"Standard Maps".to_vec()),
        plugin_names: Vec::new(),
        plugins: Vec::new(),
        maps: Vec::new(),
    };
    let mut opts = GameOptions {
        description: host_description(&Text(b"Host".to_vec()), &Text(b"Game".to_vec()), 0),
        password: Text::default(),
        mapsets: vec![mapset_one],
        cooperative_mapsets: Vec::new(),
        cooperative_all_mapsets: Vec::new(),
        difficulties: Vec::new(),
        details: None,
        saved_game: None,
        picker: None,
    };
    fe.frame(
        &Screen::Net(NetScreen::GameOptions(&opts)),
        &FrameInput {
            now_ms: 68,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(list_rows(&fe, game_options::NGP, game_options::MAPSETS), 1);

    opts.mapsets.push(NetMapset {
        name: Text(b"Fresh Mapset".to_vec()),
        plugin_names: vec!["Fresh Mapset".to_owned()],
        plugins: Vec::new(),
        maps: Vec::new(),
    });
    fe.frame(
        &Screen::Net(NetScreen::GameOptions(&opts)),
        &FrameInput {
            now_ms: 102,
            size: (800, 600),
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        },
    );
    assert_eq!(list_rows(&fe, game_options::NGP, game_options::MAPSETS), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

fn synthetic_solid_dot256(rgb: [u8; 3]) -> Vec<u8> {
    let hdr = 320usize;
    let clut_pos = 0x160usize;
    let clut_size = 256 * 8;
    let bref_rel = 32 + clut_size;
    let binst_rel = bref_rel + 128;
    let seq_rel = binst_rel + 64;
    let bmp_rel = seq_rel + 128;
    let w = 16usize;
    let h = 16usize;
    let bmp_size = 48 + h * 4 + w * h;
    let seq_hdr_rel = bmp_rel + bmp_size;
    let seq_size = 64 + 48;
    let mut data = vec![0u8; hdr + seq_hdr_rel + seq_size];
    data[0x06..0x08].copy_from_slice(&16i16.to_be_bytes());
    data[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
    data[0x60..0x64].copy_from_slice(&1u32.to_be_bytes());
    data[0x64..0x68].copy_from_slice(&(bref_rel as u32).to_be_bytes());
    data[0x70..0x74].copy_from_slice(&1u32.to_be_bytes());
    data[0x74..0x78].copy_from_slice(&(binst_rel as u32).to_be_bytes());
    data[0x80..0x84].copy_from_slice(&1u32.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(seq_rel as u32).to_be_bytes());
    let c16 = |v: u8| ((u16::from(v)) << 8) | u16::from(v);
    for i in 1..256 {
        let o = clut_pos + i * 8;
        data[o..o + 2].copy_from_slice(&c16(rgb[0]).to_be_bytes());
        data[o + 2..o + 4].copy_from_slice(&c16(rgb[1]).to_be_bytes());
        data[o + 4..o + 6].copy_from_slice(&c16(rgb[2]).to_be_bytes());
    }
    let bref_pos = hdr + bref_rel;
    data[bref_pos..bref_pos + 6].copy_from_slice(b"tile00");
    data[bref_pos + 64..bref_pos + 68].copy_from_slice(&(bmp_rel as u32).to_be_bytes());
    data[bref_pos + 68..bref_pos + 72].copy_from_slice(&(bmp_size as u32).to_be_bytes());
    let binst_pos = hdr + binst_rel;
    data[binst_pos + 12..binst_pos + 14].copy_from_slice(&8i16.to_be_bytes());
    data[binst_pos + 14..binst_pos + 16].copy_from_slice(&16i16.to_be_bytes());
    let sref = hdr + seq_rel;
    data[sref..sref + 4].copy_from_slice(b"tile");
    data[sref + 64..sref + 68].copy_from_slice(&(seq_hdr_rel as u32).to_be_bytes());
    let bmp_pos = hdr + bmp_rel;
    data[bmp_pos..bmp_pos + 2].copy_from_slice(&(w as i16).to_be_bytes());
    data[bmp_pos + 2..bmp_pos + 4].copy_from_slice(&(h as i16).to_be_bytes());
    data[bmp_pos + 4..bmp_pos + 6].copy_from_slice(&(w as i16).to_be_bytes());
    data[bmp_pos + 6..bmp_pos + 8].copy_from_slice(&0x0002u16.to_be_bytes());
    let px_start = bmp_pos + 48 + h * 4;
    for px in &mut data[px_start..px_start + w * h] {
        *px = 1;
    }
    let shdr = hdr + seq_hdr_rel;
    data[shdr + 4..shdr + 6].copy_from_slice(&16i16.to_be_bytes());
    data[shdr + 8..shdr + 10].copy_from_slice(&1i16.to_be_bytes());
    data[shdr + 10..shdr + 12].copy_from_slice(&1i16.to_be_bytes());
    data[shdr + 12..shdr + 14].copy_from_slice(&4i16.to_be_bytes());
    data[shdr + 64..shdr + 66].copy_from_slice(&(-1i16).to_be_bytes());
    data
}

#[test]
fn net_notice_draws_modal_over_main_menu_and_dismisses_or_auto_acks_when_tagless() {
    use mandrake_dialogs::screens::{join_failed, main_menu};
    use mandrake_session::net::NetNotice;

    let mut tagless = EngineDialogs::new(TagLookup::empty());
    let input0 = FrameInput {
        now_ms: 0,
        size: (640, 480),
        events: &[],
        sound_busy: false,
        shift_held: false,
        ctrl_held: false,
    };
    assert_eq!(
        tagless
            .frame(
                &Screen::Net(NetScreen::Notice(NetNotice::LoadFailed)),
                &input0
            )
            .actions,
        vec![Action::Ok]
    );
    assert_eq!(
        tagless
            .frame(
                &Screen::Net(NetScreen::Notice(NetNotice::HostLost)),
                &input0
            )
            .actions,
        vec![Action::Ok]
    );

    let dir = std::env::temp_dir().join(format!(
        "mandrake-dialogs-net-notice-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let archive_path = dir.join("synthetic-net-notice");

    let mut inmn_lines = Vec::new();
    for idx in 0..=20 {
        let line = match idx {
            3 => "Unable to join game because %s",
            14 => "OK",
            20 => "Myth lost connection to the host.",
            _ => "placeholder",
        };
        if idx > 0 {
            inmn_lines.push(b'\r');
        }
        inmn_lines.extend_from_slice(line.as_bytes());
    }
    inmn_lines.push(0);

    write_synthetic_monolith(
        &archive_path,
        &[
            (
                FourCC(*b"bina"),
                main_menu::IMM6,
                encode_bina(640, 480, &[]),
            ),
            (
                FourCC(*b"bina"),
                join_failed::PRDN,
                encode_bina(
                    320,
                    120,
                    &[
                        (FourCC(*b"stat"), 1, [16, 16, 68, 304], "Message"),
                        (FourCC(*b"butt"), 2, [82, 110, 106, 210], "OK"),
                    ],
                ),
            ),
            (
                FourCC(*b".256"),
                FourCC(*b"innb"),
                synthetic_solid_dot256([196, 174, 128]),
            ),
            (FourCC(*b"stli"), FourCC(*b"inmn"), inmn_lines),
        ],
    );
    let files = EngineTagFiles {
        paths: vec![archive_path],
        missing_patches: Vec::new(),
        missing_plugins: Vec::new(),
    };
    let mut fe = EngineDialogs::new(TagLookup::open(&files));
    let mut now_ms = 0u64;
    let run_events = |fe: &mut EngineDialogs,
                      screen: &Screen<'_>,
                      now_ms: &mut u64,
                      events: &[UiEvent]|
     -> Vec<Action> {
        let mut actions = fe
            .frame(
                screen,
                &FrameInput {
                    now_ms: *now_ms,
                    size: (640, 480),
                    events,
                    sound_busy: false,
                    shift_held: false,
                    ctrl_held: false,
                },
            )
            .actions;
        for _ in 0..5 {
            *now_ms += 34;
            actions.extend(
                fe.frame(
                    screen,
                    &FrameInput {
                        now_ms: *now_ms,
                        size: (640, 480),
                        events: &[],
                        sound_busy: false,
                        shift_held: false,
                        ctrl_held: false,
                    },
                )
                .actions,
            );
        }
        actions
    };

    let load_failed = Screen::Net(NetScreen::Notice(NetNotice::LoadFailed));
    assert!(run_events(&mut fe, &load_failed, &mut now_ms, &[]).is_empty());
    assert!(fe.stack().find(main_menu::IMM6).is_some());
    let prdn = fe.stack().find(join_failed::PRDN).expect("PRDN open");
    assert_eq!(
        prdn.control(1).and_then(|c| match &c.behaviour {
            Behaviour::StaticText(t) => Some(t.text()),
            _ => None,
        }),
        Some(&b"Unable to join game because the map didn't load."[..])
    );
    assert!(
        fe.canvas().pixels.iter().any(|&px| (px & 0x00ff_ffff) != 0),
        "NetNotice::LoadFailed canvas must not be solid black"
    );
    assert_eq!(
        run_events(
            &mut fe,
            &load_failed,
            &mut now_ms,
            &[
                UiEvent::Key {
                    key: UiKey::Return,
                    pressed: true,
                    repeat: false,
                    shift: false,
                    alt: false,
                },
                UiEvent::Key {
                    key: UiKey::Return,
                    pressed: false,
                    repeat: false,
                    shift: false,
                    alt: false,
                },
            ],
        ),
        vec![Action::Ok]
    );

    let host_lost = Screen::Net(NetScreen::Notice(NetNotice::HostLost));
    assert!(run_events(&mut fe, &host_lost, &mut now_ms, &[]).is_empty());
    assert!(fe.stack().find(main_menu::IMM6).is_some());
    let prdn = fe.stack().find(join_failed::PRDN).expect("PRDN open");
    let prdn_bounds = prdn.bounds();
    let ok_rect = prdn.control(2).unwrap().item.rect;
    let ok_x = prdn_bounds.left + (ok_rect.left + ok_rect.right) / 2;
    let ok_y = prdn_bounds.top + (ok_rect.top + ok_rect.bottom) / 2;
    assert_eq!(
        prdn.control(1).and_then(|c| match &c.behaviour {
            Behaviour::StaticText(t) => Some(t.text()),
            _ => None,
        }),
        Some(&b"Myth lost connection to the host."[..])
    );
    assert!(
        fe.canvas().pixels.iter().any(|&px| (px & 0x00ff_ffff) != 0),
        "NetNotice::HostLost canvas must not be solid black"
    );
    assert_eq!(
        run_events(
            &mut fe,
            &host_lost,
            &mut now_ms,
            &[
                UiEvent::PointerMoved { x: ok_x, y: ok_y },
                UiEvent::Button {
                    left: true,
                    pressed: true,
                },
                UiEvent::Button {
                    left: true,
                    pressed: false,
                },
            ],
        ),
        vec![Action::Ok]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
