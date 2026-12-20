use std::collections::BTreeMap;
use std::path::Path;

use mandrake_common::FourCC;
use mandrake_net::game_description::{GameDescription, Plugin, PluginList};
use mandrake_net::game_kind::{GameKind, M3_GAMEPLAY_VERSION};
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, ChatPacket, DEFAULT_LOGIN_PORT, GameAuxData, GameListEntry,
    GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, HostProxyConnect, MetaserverGameBlob,
    MetaserverPlayerData, OrderMember, PlayerAuxData, PlayerInfoReply, PlayerListEntry,
    PlayerSearchEntry, RoomInfo, message_code, player_mode, verb,
};
use mandrake_net::player_data::{M3_BUILD_NUMBER, M3_PLAYER_VERSION, PlayerData};
use mandrake_session::chat_commands::VERSION_LINE;
use mandrake_session::m3::{LEVEL_LISTED, LEVEL_SOLO, M3Game, M3Prefs};
use mandrake_session::metaserver::{
    BUDDY_ORDER_REFRESH_INTERVAL_MS, ConnectStage, ErrorReturn, GAME_FLAG_CLOSED,
    GAME_FLAG_IN_PROGRESS, GameIncompatibility, MetaserverAction, MetaserverConfig,
    MetaserverEvent, MetaserverRequest, MetaserverScreen, MetaserverSessionEvent,
    MetaserverSettings, PLAYER_FLAG_ADMIN, PLAYER_FLAG_GUEST, ROOM_TYPE_RANKED, RoomChatKind,
    RoomTab, check_game_compatibility,
};
use mandrake_session::net::{
    CODE_START, NetEvent, NetRequest, NetScreen, NetSettings, Networking, host_description,
    m3_host_description, tfl_host_description,
};
use mandrake_session::report::PostgameReport;
use mandrake_session::{Action, Catalog, GameEvent, Progress, Request, Screen, Session, Text};
use mandrake_tag::TagArchive;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::M3MeshHeader;

const M3_FOUNDATION: u32 = 0x8dd8_5b9c;
const TYPE_BASE: i16 = 3;

fn sample_m3_config() -> MetaserverConfig {
    let mut room_names = BTreeMap::new();
    room_names.insert(0, Text(b"Ash".to_vec()));
    room_names.insert(1, Text(b"Bagrada".to_vec()));
    MetaserverConfig {
        settings: MetaserverSettings::default(),
        installed_plugins: Vec::new(),
        active_plugin: None,
        default_host: "m3meta.example".to_string(),
        default_port: DEFAULT_LOGIN_PORT,
        room_names,
    }
}

fn sample_rooms() -> Vec<RoomInfo> {
    vec![
        RoomInfo {
            room_id: 0,
            player_count: 4,
            host_ip: 0,
            port: 6322,
            game_count: 1,
            room_type: 0,
            room_flags: 0,
            unused: [0; 4],
        },
        RoomInfo {
            room_id: 1,
            player_count: 9,
            host_ip: u32::from_be_bytes([10, 0, 0, 5]),
            port: 6323,
            game_count: 2,
            room_type: ROOM_TYPE_RANKED,
            room_flags: 3,
            unused: [0; 4],
        },
    ]
}

fn synthetic_m3_archive(checksum: u32) -> TagArchive {
    let make_tag = |tag_type: [u8; 4], tag_id: [u8; 4], name: &str, data: Vec<u8>| MonolithTag {
        header: SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: encode_c_string(name),
            tag_type: FourCC(tag_type),
            tag_id: FourCC(tag_id),
            tag_data_offset: 0,
            tag_data_size: 0,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        },
        data,
    };
    let make_mesh = |id: [u8; 4], name: &str, flags: u32, starts: i32, stli: [u8; 4]| {
        let mut data = vec![0xffu8; M3MeshHeader::HEADER_SIZE];
        data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
        data[0x54..0x58].copy_from_slice(&starts.to_be_bytes());
        data[0x8c..0x90].copy_from_slice(&stli);
        data[0x210..0x214].copy_from_slice(b"LM03");
        data[0x224..0x228].fill(0);
        make_tag(*b"mesh", id, name, data)
    };
    let hdr = SBMonoHeader {
        r#type: TYPE_BASE,
        version: 1,
        name: encode_c_string("synthetic_m3"),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: checksum.to_be_bytes(),
        flags: 0,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
    };
    let bytes = write_monolith(
        &hdr,
        &[],
        &[
            make_tag(
                *b"stli",
                *b"ca_s",
                "ca_s",
                b"For Carnage Apply Within\0".to_vec(),
            ),
            make_tag(*b"stli", *b"s1_s", "s1_s", b"Yursgard\0".to_vec()),
            make_tag(
                *b"stli",
                *b"indl",
                "indl",
                b"Timid\rSimple\rNormal\rHeroic\rLegendary\r\0".to_vec(),
            ),
            make_mesh(
                *b"01yu",
                "01 Yursgard",
                LEVEL_SOLO | LEVEL_LISTED,
                1,
                *b"s1_s",
            ),
            make_mesh(*b"20ca", "200 carnage", 0x0016_0897, 5, *b"ca_s"),
        ],
    )
    .unwrap();
    TagArchive::from_reader(Box::new(std::io::Cursor::new(bytes))).unwrap()
}

fn new_m3_session(foundation_checksum: u32, plugins: Vec<Plugin>) -> Session {
    let mut session = Session::new(Catalog::default(), Progress::default());
    session.set_m3_net(foundation_checksum);
    let mut settings = NetSettings::default();
    settings.set_name(&Text(b"Connacht".to_vec()));
    settings.set_team(&Text(b"Heron Guard".to_vec()));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings,
        plugins,
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.enable_metaserver(sample_m3_config());
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session
}

fn login_to_room(session: &mut Session, user_id: u32, order_id: u16, room_id: i16, rank_icon: i16) {
    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"connacht".to_vec()),
        password: Text(b"wolfage".to_vec()),
        guest: false,
        save_password: true,
        update_appearance: true,
    });
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::LoggedIn { user_id, order_id });
    let canonical = MetaserverPlayerData {
        name: b"Connacht".to_vec(),
        team_name: b"Heron Guard".to_vec(),
        caste_index: rank_icon as u8,
        version: M3_PLAYER_VERSION,
        build: M3_BUILD_NUMBER,
        ..MetaserverPlayerData::default()
    };
    session.metaserver_wire_event(MetaserverEvent::CanonicalPlayerData {
        aux: PlayerAuxData {
            player_id: user_id,
            caste_icon: rank_icon as u16,
            order_id,
            ..PlayerAuxData::default()
        },
        data: canonical.to_bytes(),
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(sample_rooms()));
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id,
        user_id,
        max_players_per_room: 50,
    });
    let _ = session.drain_metaserver_requests();
}

fn make_player_entry(
    player_id: u32,
    name: &[u8],
    rank_icon: i16,
    flags: u16,
    verb_code: u16,
) -> PlayerListEntry {
    let data = MetaserverPlayerData {
        name: name.to_vec(),
        team_name: b"Wolf Clan".to_vec(),
        caste_index: rank_icon as u8,
        version: M3_PLAYER_VERSION,
        build: M3_BUILD_NUMBER,
        ..MetaserverPlayerData::default()
    };
    let raw_data = data.to_bytes();
    PlayerListEntry {
        aux: PlayerAuxData {
            verb: verb_code,
            flags,
            player_id,
            room_id: 0,
            caste_icon: rank_icon as u16,
            player_data_length: raw_data.len() as u16,
            order_id: 0,
            ..PlayerAuxData::default()
        },
        raw_data,
    }
}

fn make_game_entry(
    game_id: u32,
    host_ip: [u8; 4],
    port: u16,
    room_id: i16,
    desc: &GameDescription,
    verb_code: u8,
) -> GameListEntry {
    let blob = MetaserverGameBlob::from_game_description(desc, room_id);
    let raw_data = blob.to_bytes();
    GameListEntry {
        aux: GameAuxData {
            game_id,
            host_ip: u32::from_be_bytes(host_ip),
            port,
            verb: verb_code,
            seconds_remaining: 600,
            game_data_length: raw_data.len() as u16,
            ..GameAuxData::default()
        },
        raw_data,
    }
}

#[test]
fn m3_enable_login_auth_errors_and_room_switching() {
    let mut session = Session::new(Catalog::default(), Progress::default());
    session.set_m3_net(M3_FOUNDATION);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    assert!(!session.metaserver_available());

    session.act(Action::Multiplayer);
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(p)) if !p.metaserver
    ));

    session.enable_metaserver(sample_m3_config());
    assert!(session.metaserver_available());
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(p)) if p.metaserver
    ));

    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"connacht".to_vec()),
        password: Text(b"wolfage".to_vec()),
        guest: false,
        save_password: true,
        update_appearance: true,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Connecting(c))
            if c.stage == ConnectStage::Login && c.host == "m3meta.example" && c.port == DEFAULT_LOGIN_PORT
    ));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectLogin { config, .. }
            if config.game_kind == GameKind::Myth3
                && !config.guest
                && config.player_data.version == M3_PLAYER_VERSION
                && config.player_data.build == M3_BUILD_NUMBER
    )));

    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::BAD_PASSWORD,
        text: b"Invalid password".to_vec(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e))
            if e.return_to == ErrorReturn::NetPlayer && e.message.0 == b"Invalid password"
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(session.metaserver_screen().is_none());
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(_))
    ));

    session.metaserver_action(MetaserverAction::Connect {
        login: Text::default(),
        password: Text::default(),
        guest: true,
        save_password: false,
        update_appearance: false,
    });
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectLogin { config, .. }
            if config.game_kind == GameKind::Myth3 && config.guest
    )));
    session.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 77,
        order_id: 0,
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(sample_rooms()));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectRoom(t) if t.room_id == 0 && t.host == "m3meta.example" && t.port == 6322
    )));
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 0,
        user_id: 77,
        max_players_per_room: 50,
    });
    let _ = session.drain_metaserver_requests();
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room 0");
    };
    assert_eq!(room.active_room_id, Some(0));
    assert_eq!(room.rooms[0].name, Text(b"Ash".to_vec()));
    assert_eq!(room.rooms[1].name, Text(b"Bagrada".to_vec()));

    session.metaserver_action(MetaserverAction::SwitchRoom(1));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.contains(&MetaserverRequest::SendChangeRoom(1)));
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectRoom(t) if t.room_id == 1 && t.host == "10.0.0.5" && t.port == 6323
    )));
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 1,
        user_id: 77,
        max_players_per_room: 50,
    });
    let _ = session.drain_metaserver_requests();
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(1) && r.pending_room_id.is_none()
    ));

    session.metaserver_action(MetaserverAction::SwitchRoom(0));
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::ROOM_FULL,
        text: b"Ash is full.".to_vec(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(r), e))
            if r.active_room_id == Some(1) && e.return_to == ErrorReturn::Room
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(1)
    ));
}

#[test]
fn m3_room_chat_whispers_buddy_order_find_and_stats() {
    let mut session = new_m3_session(M3_FOUNDATION, Vec::new());
    login_to_room(&mut session, 101, 5, 0, 8);

    session.metaserver_wire_event(MetaserverEvent::Motd(b"Welcome to Wolf Age.".to_vec()));
    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![
        make_player_entry(101, b"Connacht", 8, 0, verb::ADD),
        make_player_entry(202, b"Damas", 12, PLAYER_FLAG_ADMIN, verb::ADD),
        make_player_entry(303, b"Myrdred", 4, PLAYER_FLAG_GUEST, verb::ADD),
    ]));

    session.metaserver_action(MetaserverAction::SendChat(Text(b"Hail from Ash".to_vec())));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendRoomChat(c) if c.message == b"Hail from Ash" && c.sender_id == 101
    )));

    session.metaserver_action(MetaserverAction::SendWhisper {
        target_id: 202,
        text: Text(b"Team up?".to_vec()),
    });
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendWhisper { target_id: 202, chat } if chat.message == b"Team up?"
    )));

    session.metaserver_action(MetaserverAction::SelectPlayer(Some(202)));
    session.metaserver_action(MetaserverAction::SendChat(Text(b".userid".to_vec())));
    session.metaserver_action(MetaserverAction::SendChat(Text(b".version".to_vec())));
    assert!(session.drain_metaserver_requests().is_empty());

    session.metaserver_action(MetaserverAction::ToggleGag(303));
    session.metaserver_wire_event(MetaserverEvent::RoomChat(ChatPacket::new(
        [0; 4],
        0,
        303,
        0,
        b"Myrdred".to_vec(),
        b"Ignored line".to_vec(),
    )));
    session.metaserver_wire_event(MetaserverEvent::Whisper {
        sender_id: 202,
        target_id: 101,
        chat: ChatPacket::new(
            [0; 4],
            1,
            202,
            101,
            b"Damas".to_vec(),
            b"On my way".to_vec(),
        ),
    });

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(room.chat.iter().any(|l| l.kind == RoomChatKind::Motd));
    assert!(
        room.chat
            .iter()
            .any(|l| l.kind == RoomChatKind::LocalCommand && l.text.0 == VERSION_LINE)
    );
    assert!(
        room.chat
            .iter()
            .any(|l| l.kind == RoomChatKind::WhisperFrom && l.text.0 == b"On my way")
    );
    assert!(!room.chat.iter().any(|l| l.text.0 == b"Ignored line"));

    session.metaserver_action(MetaserverAction::AddBuddy(202));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::UpdateBuddy {
                player_id: 202,
                add: true,
            })
    );
    let mut buddies = [BuddyEntry::default(); BUDDY_LIST_SLOTS];
    buddies[0] = BuddyEntry {
        player_id: 202,
        buddy_type: 1,
        padding: [0; 3],
    };
    session.metaserver_wire_event(MetaserverEvent::BuddyList(buddies));
    session.metaserver_action(MetaserverAction::SelectTab(RoomTab::Buddies));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::QueryBuddies)
    );
    session.metaserver_wire_event(MetaserverEvent::BuddyQueryReply(vec![PlayerSearchEntry {
        room_id: 1,
        aux: PlayerAuxData {
            player_id: 202,
            caste_icon: 12,
            ..PlayerAuxData::default()
        },
        raw_data: MetaserverPlayerData {
            name: b"Damas".to_vec(),
            ..MetaserverPlayerData::default()
        }
        .to_bytes(),
    }]));

    session.metaserver_wire_event(MetaserverEvent::OrderMemberList(vec![OrderMember {
        player_id: 202,
        flags: 0,
    }]));
    session.metaserver_action(MetaserverAction::SelectTab(RoomTab::Order));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::QueryOrder)
    );
    session.metaserver_action(MetaserverAction::Tick {
        now_ms: BUDDY_ORDER_REFRESH_INTERVAL_MS + 10,
    });
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::QueryOrder)
    );

    session.metaserver_action(MetaserverAction::OpenFindPlayer);
    session.metaserver_action(MetaserverAction::SearchPlayers(Text(b"Damas".to_vec())));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::SearchPlayers(Text(b"Damas".to_vec())))
    );
    session.metaserver_wire_event(MetaserverEvent::PlayerSearchReply(vec![
        PlayerSearchEntry {
            room_id: 0,
            aux: PlayerAuxData {
                player_id: 202,
                caste_icon: 12,
                ..PlayerAuxData::default()
            },
            raw_data: MetaserverPlayerData {
                name: b"Damas".to_vec(),
                ..MetaserverPlayerData::default()
            }
            .to_bytes(),
        },
    ]));
    session.metaserver_action(MetaserverAction::GoToPlayer {
        player_id: 202,
        room_id: 0,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.selected_player == Some(202) && r.active_tab == RoomTab::Players
    ));

    session.metaserver_action(MetaserverAction::OpenPlayerInfo(101));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::QueryPlayerInfo(101))
    );
    let mut info = PlayerInfoReply {
        user_id: 101,
        order_id: 5,
        ..PlayerInfoReply::default()
    };
    info.strings[3] = b"Madrigal".to_vec();
    info.strings[6] = b"For the West".to_vec();
    session.metaserver_wire_event(MetaserverEvent::PlayerInfoReply(Box::new(info)));
    session.metaserver_action(MetaserverAction::EditProfile {
        city: Text(b"Muirthemne".to_vec()),
        state: Text(b"West".to_vec()),
        country: Text(b"Province".to_vec()),
        quote: Text(b"Stand fast".to_vec()),
    });
    session.metaserver_action(MetaserverAction::SaveProfile);
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::UpdatePlayerInfo {
                city: Text(b"Muirthemne".to_vec()),
                state: Text(b"West".to_vec()),
                country: Text(b"Province".to_vec()),
                quote: Text(b"Stand fast".to_vec()),
            })
    );
    session.metaserver_action(MetaserverAction::Cancel);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));
}

#[test]
fn m3_compatibility_checks_foundation_plugins_other_games_and_recomputes() {
    let installed_plugin = Plugin {
        checksum: 0x1122_3344,
        name: b"WolfMaps.tag".to_vec(),
        url: b"https://example.invalid/wolfmaps.tag".to_vec(),
    };
    let missing_plugin = Plugin {
        checksum: 0x5566_7788,
        name: b"ExtraPack.tag".to_vec(),
        url: b"https://example.invalid/extrapack.tag".to_vec(),
    };
    let case_variant_plugin = Plugin {
        checksum: 0x1122_3344,
        name: b"wolfmaps.tag".to_vec(),
        url: Vec::new(),
    };

    let m3_base = m3_host_description(
        &Text(b"M3 Base".to_vec()),
        &Text::default(),
        M3_FOUNDATION,
        None,
        PluginList::default(),
    );
    let m3_with_installed = m3_host_description(
        &Text(b"M3 Installed Plugin".to_vec()),
        &Text::default(),
        M3_FOUNDATION,
        None,
        PluginList(vec![case_variant_plugin]),
    );
    let m3_with_missing = m3_host_description(
        &Text(b"M3 Missing Plugin".to_vec()),
        &Text::default(),
        M3_FOUNDATION,
        None,
        PluginList(vec![missing_plugin.clone()]),
    );
    let m3_bad_foundation = m3_host_description(
        &Text(b"M3 Bad Foundation".to_vec()),
        &Text::default(),
        0xdead_beef,
        None,
        PluginList::default(),
    );
    let m2_game = host_description(&Text(b"Myth II".to_vec()), &Text::default(), 0x1234);
    let tfl_game = tfl_host_description(&Text(b"TFL".to_vec()), &Text::default(), [1, 2]);

    assert_eq!(
        check_game_compatibility(
            &m3_base,
            GameKind::Myth3,
            std::slice::from_ref(&installed_plugin),
            M3_FOUNDATION,
        ),
        None
    );
    assert_eq!(
        check_game_compatibility(
            &m3_with_installed,
            GameKind::Myth3,
            std::slice::from_ref(&installed_plugin),
            M3_FOUNDATION,
        ),
        None
    );
    assert_eq!(
        check_game_compatibility(
            &m3_with_missing,
            GameKind::Myth3,
            std::slice::from_ref(&installed_plugin),
            M3_FOUNDATION,
        ),
        Some(GameIncompatibility::MissingPlugins(vec![
            missing_plugin.clone()
        ]))
    );
    assert_eq!(
        check_game_compatibility(
            &m3_bad_foundation,
            GameKind::Myth3,
            std::slice::from_ref(&installed_plugin),
            M3_FOUNDATION,
        ),
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: M3_FOUNDATION,
            actual: 0xdead_beef,
        })
    );
    assert_eq!(
        check_game_compatibility(&m2_game, GameKind::Myth3, &[], M3_FOUNDATION),
        Some(GameIncompatibility::OtherGame(GameKind::Myth2))
    );
    assert_eq!(
        check_game_compatibility(&tfl_game, GameKind::Myth3, &[], M3_FOUNDATION),
        Some(GameIncompatibility::OtherGame(GameKind::Tfl))
    );
    assert_eq!(
        check_game_compatibility(&m3_base, GameKind::Myth2, &[], 0),
        Some(GameIncompatibility::OtherGame(GameKind::Myth3))
    );
    assert_eq!(
        check_game_compatibility(&m3_base, GameKind::Tfl, &[], 0),
        Some(GameIncompatibility::OtherGame(GameKind::Myth3))
    );

    let mut session = new_m3_session(M3_FOUNDATION, vec![installed_plugin.clone()]);
    login_to_room(&mut session, 101, 0, 0, 5);
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        make_game_entry(1, [127, 0, 0, 1], 3453, 0, &m3_base, verb::ADD as u8),
        make_game_entry(
            2,
            [127, 0, 0, 1],
            3454,
            0,
            &m3_with_installed,
            verb::ADD as u8,
        ),
        make_game_entry(
            3,
            [127, 0, 0, 1],
            3455,
            0,
            &m3_with_missing,
            verb::ADD as u8,
        ),
        make_game_entry(
            4,
            [127, 0, 0, 1],
            3456,
            0,
            &m3_bad_foundation,
            verb::ADD as u8,
        ),
        make_game_entry(5, [127, 0, 0, 1], 3457, 0, &m2_game, verb::ADD as u8),
        make_game_entry(6, [127, 0, 0, 1], 3458, 0, &tfl_game, verb::ADD as u8),
    ]));

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(room.game(1).unwrap().incompatible, None);
    assert_eq!(room.game(2).unwrap().incompatible, None);
    assert_eq!(
        room.game(3).unwrap().incompatible,
        Some(GameIncompatibility::MissingPlugins(vec![
            missing_plugin.clone()
        ]))
    );
    assert_eq!(
        room.game(4).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: M3_FOUNDATION,
            actual: 0xdead_beef,
        })
    );
    assert_eq!(
        room.game(5).unwrap().incompatible,
        Some(GameIncompatibility::OtherGame(GameKind::Myth2))
    );
    assert_eq!(
        room.game(6).unwrap().incompatible,
        Some(GameIncompatibility::OtherGame(GameKind::Tfl))
    );

    session.metaserver_action(MetaserverAction::JoinGame(3));
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.return_to == ErrorReturn::Room
                && String::from_utf8_lossy(&e.message.0).contains("ExtraPack.tag")
    ));
    session.metaserver_action(MetaserverAction::DismissError);

    session.game_event(GameEvent::Net(NetEvent::Plugins(vec![
        installed_plugin,
        missing_plugin,
    ])));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room after plugin reload");
    };
    assert_eq!(room.game(3).unwrap().incompatible, None);

    session.set_m3_net(0xdead_beef);
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room after set_m3_net");
    };
    assert_eq!(room.game(4).unwrap().incompatible, None);
    assert!(matches!(
        room.game(1).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: 0xdead_beef,
            actual: M3_FOUNDATION,
        })
    ));

    session.set_m3_net_catalog(M3_FOUNDATION, Vec::new(), Vec::new());
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room after set_m3_net_catalog");
    };
    assert_eq!(room.game(1).unwrap().incompatible, None);
    assert!(matches!(
        room.game(4).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: M3_FOUNDATION,
            actual: 0xdead_beef,
        })
    ));
}

#[test]
fn m3_host_lobby_start_end_postgame_and_return_to_room() {
    let mut session = new_m3_session(M3_FOUNDATION, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 9);

    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Wolf Age Ranked".to_vec()),
        password: Text(b"secretpw".to_vec()),
        port: 3453,
        autohost: false,
    });
    assert!(session.active_game_is_metaserver());
    assert!(!session.active_game_uses_greeting());
    assert!(session.metaserver_screen().is_none());

    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::ConfigureGameTransport {
        on_metaserver: true,
        use_greeting: false,
        autohost: false,
    }));

    let host_req = session
        .take_requests()
        .into_iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Host {
                player,
                description,
                port,
                ..
            }) => Some((port, player, description)),
            _ => None,
        })
        .expect("NetRequest::Host emitted");
    assert_eq!(host_req.0, 3453);
    assert_eq!(host_req.1.metaserver, 1);
    assert_eq!(host_req.1.metaserver_id, 101);
    assert_eq!(host_req.1.appearance.rank, 9);
    assert_eq!(host_req.2.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(host_req.2.parameters.field_28, 1);
    assert_eq!(host_req.2.foundation_checksum, M3_FOUNDATION);

    session.game_event(GameEvent::Net(NetEvent::Listening));
    assert!(matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(true)));
    let blob = mreqs
        .iter()
        .find_map(|r| match r {
            MetaserverRequest::SyncGameAdd {
                port: 3453, blob, ..
            } => Some(blob),
            _ => None,
        })
        .expect("SyncGameAdd emitted");
    assert_eq!(blob.game_kind(), GameKind::Myth3);
    assert_eq!(blob.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(blob.foundation_checksum, M3_FOUNDATION);
    assert_eq!(blob.room_id(), 1);
    assert_eq!(blob.flags & GAME_FLAG_IN_PROGRESS, 0);

    let (hosted_desc, _) = blob.to_game_description();
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
        500,
        [10, 0, 0, 5],
        3453,
        1,
        &hosted_desc,
        verb::ADD as u8,
    )]));

    session.metaserver_wire_event(MetaserverEvent::HostProxyConnect(HostProxyConnect {
        port: 9001,
        host: b"proxy.example".to_vec(),
    }));
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::HostProxyConnect(HostProxyConnect {
                port: 9001,
                host: b"proxy.example".to_vec(),
            }))
    );

    let mut guest = PlayerData::new(b"Damas", b"Guard", [0; 8]);
    guest.net_id = 1;
    guest.ready = 1;
    guest.metaserver = 1;
    guest.metaserver_id = 202;
    session.game_event(GameEvent::Net(NetEvent::Player(Box::new(guest))));
    let _ = session.drain_metaserver_requests();

    session.act(Action::Lock(true));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SyncGameUpdate { blob, .. } if blob.flags & GAME_FLAG_CLOSED != 0
    )));

    session.act(Action::StartNetGame);
    let _ = session.take_requests();
    session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetPlayerMode(player_mode::DEAF)));
    assert!(mreqs.contains(&MetaserverRequest::ResetScoring));
    assert!(mreqs.contains(&MetaserverRequest::SendGamePlayerList {
        game_id: 500,
        player_ids: vec![101, 202],
    }));
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendStartGame { game_id: 500, time_limit_secs } if *time_limit_secs > 0
    )));
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SyncGameUpdate { blob, .. } if blob.flags & GAME_FLAG_IN_PROGRESS != 0
    )));
    assert!(
        !mreqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SetRecordingStream(true))),
        "Myth III must not enable recording streaming even in rooms with stream flags"
    );

    session.metaserver_event(MetaserverSessionEvent::GamePlayerTeamsReady(
        GamePlayerTeams {
            game_id: 500,
            flags: 0,
            teams: vec![
                GamePlayerTeamEntry {
                    player_id: 101,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 202,
                    team_index: 1,
                    unused: 0,
                },
            ],
        },
    ));
    assert!(
        session
            .drain_metaserver_requests()
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SendGamePlayerTeams(t) if t.game_id == 500))
    );

    let load_req = session
        .take_requests()
        .into_iter()
        .find_map(|r| match r {
            Request::LoadGame(start) => Some(start),
            _ => None,
        })
        .expect("LoadGame emitted");
    assert_eq!(load_req.net.as_ref().unwrap().kind, GameKind::Myth3);
    assert!(load_req.net.as_ref().unwrap().m3.is_some());

    session.game_event(GameEvent::Loaded);
    session.game_event(GameEvent::Net(NetEvent::AllSynced));
    assert!(matches!(session.screen(), Screen::Playing { .. }));

    session.game_event(GameEvent::MapOver {
        report: PostgameReport::default(),
        veterans: Vec::new(),
    });
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::EndBarrier { .. })
    ));
    session.game_event(GameEvent::Net(NetEvent::AllSynced));
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Postgame(..))
    ));

    session.metaserver_event(MetaserverSessionEvent::GameScoringReport(Box::new(
        GameScorePacket {
            game_id: 500,
            ..GameScorePacket::default()
        },
    )));
    assert!(
        session
            .drain_metaserver_requests()
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SendGameScore(s) if s.game_id == 500))
    );

    session.act(Action::Ok);
    assert!(matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetPlayerMode(player_mode::NORMAL)));
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SyncGameUpdate { blob, .. } if blob.flags & GAME_FLAG_IN_PROGRESS == 0
    )));

    session.act(Action::Leave);
    assert!(!session.active_game_is_metaserver());
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(1)
    ));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SyncGameRemove));
    assert!(mreqs.contains(&MetaserverRequest::SetPlayerMode(player_mode::NORMAL)));
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(false)));
    assert!(mreqs.contains(&MetaserverRequest::RequestFullUpdate));
}

#[test]
fn m3_join_passworded_game_and_disconnect_recovery() {
    let mut session = new_m3_session(M3_FOUNDATION, Vec::new());
    login_to_room(&mut session, 101, 0, 0, 5);

    let pw_game = m3_host_description(
        &Text(b"Secret Wolf".to_vec()),
        &Text(b"wolfpw".to_vec()),
        M3_FOUNDATION,
        None,
        PluginList::default(),
    );
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
        900,
        [10, 0, 0, 9],
        3453,
        0,
        &pw_game,
        verb::ADD as u8,
    )]));

    session.metaserver_action(MetaserverAction::SelectGame(Some(900)));
    session.metaserver_action(MetaserverAction::JoinSelectedGame);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::PasswordPrompt(_, p))
            if p.game_id == 900 && p.host_address == "10.0.0.9" && p.port == 3453
    ));

    session.metaserver_action(MetaserverAction::SubmitGamePassword(Text(
        b"wolfpw".to_vec(),
    )));
    assert!(session.active_game_is_metaserver());
    assert!(!session.active_game_uses_greeting());
    assert!(session.metaserver_screen().is_none());
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::ConfigureGameTransport {
        on_metaserver: true,
        use_greeting: false,
        autohost: false,
    }));
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(true)));

    let join_req = session
        .take_requests()
        .into_iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Join { address, request }) => Some((address, request)),
            _ => None,
        })
        .expect("NetRequest::Join emitted");
    assert_eq!(join_req.0, Text(b"10.0.0.9:3453".to_vec()));
    assert_eq!(join_req.1.password, b"wolfpw");
    assert_eq!(join_req.1.player.metaserver, 1);
    assert_eq!(join_req.1.player.metaserver_id, 101);

    session.game_event(GameEvent::Net(NetEvent::Denied(Text(
        b"Wrong password".to_vec(),
    ))));
    assert!(!session.active_game_is_metaserver());
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.return_to == ErrorReturn::Room && e.message.0 == b"Wrong password"
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));

    session.metaserver_action(MetaserverAction::JoinGame(900));
    session.metaserver_action(MetaserverAction::SubmitGamePassword(Text(
        b"wolfpw".to_vec(),
    )));
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
    session.game_event(GameEvent::Net(NetEvent::Description(Box::new(pw_game))));
    assert!(matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))));

    session.metaserver_wire_event(MetaserverEvent::Disconnected);
    assert!(session.metaserver_connection_died_in_game());
    assert!(!session.metaserver_connected());
    if let Screen::Net(NetScreen::Lobby(lobby)) = session.screen() {
        assert!(
            lobby
                .chat
                .lines()
                .any(|l| l.text.0 == b"Connection to metaserver lost.")
        );
    } else {
        panic!("expected lobby");
    }

    session.act(Action::Leave);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::MainMenu
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(session.metaserver_screen().is_none());
    assert!(matches!(session.screen(), Screen::MainMenu(_)));
}

#[test]
fn m3_new_m3_session_uses_networking_checksum_and_returns_cleanly_to_main_menu() {
    let game = M3Game::with(
        Path::new("/nonexistent/m3"),
        synthetic_m3_archive(M3_FOUNDATION),
        M3Prefs::default(),
        None,
        None,
    );
    let mut session = Session::new_m3(game, None);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: M3_FOUNDATION,
        allow_downloads: false,
        server: None,
    }))));
    session.enable_metaserver(sample_m3_config());
    assert!(session.metaserver_available());

    login_to_room(&mut session, 42, 0, 0, 3);
    let good = m3_host_description(
        &Text(b"Good M3".to_vec()),
        &Text::default(),
        M3_FOUNDATION,
        None,
        PluginList::default(),
    );
    let bad = m3_host_description(
        &Text(b"Bad M3".to_vec()),
        &Text::default(),
        0x1111_2222,
        None,
        PluginList::default(),
    );
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        make_game_entry(1, [127, 0, 0, 1], 3453, 0, &good, verb::ADD as u8),
        make_game_entry(2, [127, 0, 0, 1], 3454, 0, &bad, verb::ADD as u8),
    ]));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(room.game(1).unwrap().incompatible, None);
    assert_eq!(
        room.game(2).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: M3_FOUNDATION,
            actual: 0x1111_2222,
        })
    );

    session.metaserver_action(MetaserverAction::Disconnect);
    assert!(session.metaserver_screen().is_none());
    assert!(matches!(
        session.screen(),
        Screen::MainMenu(m) if m.multiplayer
    ));
}

#[test]
fn set_host_override_updates_settings_and_connect_endpoint() {
    let mut session = new_m3_session(M3_FOUNDATION, Vec::new());
    session.act(Action::Multiplayer);

    session.metaserver_action(MetaserverAction::SetHostOverride(Some(
        "  127.0.0.1:7777  ".to_string(),
    )));
    let reqs = session.drain_metaserver_requests();
    assert_eq!(reqs.len(), 1);
    match &reqs[0] {
        MetaserverRequest::SaveSettings(s) => {
            assert_eq!(s.host_override.as_deref(), Some("127.0.0.1:7777"));
        }
        other => panic!("expected SaveSettings, got {other:?}"),
    }

    // Setting the same value again is a no-op.
    session.metaserver_action(MetaserverAction::SetHostOverride(Some(
        "127.0.0.1:7777".to_string(),
    )));
    assert!(session.drain_metaserver_requests().is_empty());

    // Connect uses the overridden host:port.
    session.metaserver_action(MetaserverAction::Connect {
        login: Text::default(),
        password: Text::default(),
        guest: true,
        save_password: false,
        update_appearance: false,
    });
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectLogin { config, .. } if config.login_host == "127.0.0.1" && config.login_port == 7777
    )));

    // Blank override clears back to None.
    session.metaserver_action(MetaserverAction::SetHostOverride(Some("   ".to_string())));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SaveSettings(s) if s.host_override.is_none()
    )));
}

#[test]
fn m3_metaserver_join_does_not_overwrite_tcpip_address() {
    for initial_address in [b"".as_slice(), b"198.51.100.9:3453".as_slice()] {
        let game = M3Game::with(
            Path::new("/nonexistent/m3"),
            synthetic_m3_archive(M3_FOUNDATION),
            M3Prefs::default(),
            None,
            None,
        );
        let mut session = Session::new_m3(game, None);
        let mut settings = NetSettings::default();
        settings.set_name(&Text(b"Connacht".to_vec()));
        settings.set_team(&Text(b"Heron Guard".to_vec()));
        settings.address = Text(initial_address.to_vec());
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings,
            plugins: Vec::new(),
            foundation_checksum: M3_FOUNDATION,
            allow_downloads: false,
            server: None,
        }))));
        session.enable_metaserver(sample_m3_config());
        let _ = session.take_requests();
        let _ = session.drain_metaserver_requests();

        login_to_room(&mut session, 42, 0, 0, 3);
        let desc = m3_host_description(
            &Text(b"M3 Meta Match".to_vec()),
            &Text::default(),
            M3_FOUNDATION,
            None,
            PluginList::default(),
        );
        session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
            902,
            [203, 0, 113, 42],
            3453,
            0,
            &desc,
            verb::ADD as u8,
        )]));
        let _ = session.take_requests();

        session.metaserver_action(MetaserverAction::JoinGame(902));
        assert!(matches!(
            session.screen(),
            Screen::Net(NetScreen::Joining(j))
                if j.direct && j.address == Text(b"203.0.113.42:3453".to_vec())
        ));
        let reqs = session.take_requests();
        assert!(
            !reqs.iter().any(|r| matches!(r, Request::SaveNetPlayer(_))),
            "Myth III metaserver join must not save NetSettings"
        );

        session.act(Action::Cancel);
        session.metaserver_action(MetaserverAction::DismissError);
        session.metaserver_action(MetaserverAction::Disconnect);
        assert!(matches!(session.screen(), Screen::MainMenu(_)));

        session.act(Action::Multiplayer);
        session.act(Action::Ok);
        assert!(matches!(
            session.screen(),
            Screen::Net(NetScreen::HostOrJoin(h)) if h.address == Text(initial_address.to_vec())
        ));
    }
}
