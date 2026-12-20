use std::collections::BTreeMap;

use mandrake_common::FourCC;
use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription, Plugin};
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, ChatPacket, DEFAULT_LOGIN_PORT, GameAuxData, GameListEntry,
    GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, HostProxyConnect, MetaserverGameBlob,
    MetaserverPlayerData, OrderMember, PlayerAuxData, PlayerInfoReply, PlayerListEntry,
    PlayerSearchEntry, RoomInfo, message_code, player_mode, verb,
};
use mandrake_net::player_data::{PlayerData, fixed};
use mandrake_session::catalog::{Campaign, ListEntry};
use mandrake_session::chat_commands::{self, DotCommand, VERSION_LINE};
use mandrake_session::metaserver::{
    BUDDY_ORDER_REFRESH_INTERVAL_MS, ConnectStage, DEFAULT_METASERVER_PLUGIN, ErrorReturn,
    GAME_FLAG_CLOSED, GAME_FLAG_IN_PROGRESS, GameIncompatibility, MetaserverAction,
    MetaserverConfig, MetaserverEvent, MetaserverPlugin, MetaserverRequest, MetaserverScreen,
    MetaserverSessionEvent, MetaserverSettings, MetaserverStartupAction, MetaserverStartupTarget,
    PLAYER_FLAG_ADMIN, PLAYER_FLAG_GUEST, PLAYER_FLAG_SPECIAL_RANK, ROOM_FLAG_LOCKED,
    ROOM_TYPE_RANKED, RoomChatKind, RoomTab, SPECIAL_MAX_RANK, STARTUP_JOIN_WAIT_MS,
};
use mandrake_session::net::{
    BackLog, CODE_START, HOST_ID, Lobby, NetEvent, NetRequest, NetScreen, NetSettings, Networking,
    host_description,
};
use mandrake_session::report::PostgameReport;
use mandrake_session::rules::ENTRY_LISTED;
use mandrake_session::{
    Action, Catalog, GameEvent, Overlay, Progress, Request, Screen, Session, Text,
};

fn sample_config() -> MetaserverConfig {
    let mut room_names = BTreeMap::new();
    room_names.insert(1, Text(b"Drowned Kingdom".to_vec()));
    room_names.insert(2, Text(b"Tournaments".to_vec()));
    MetaserverConfig {
        settings: MetaserverSettings {
            plugin: DEFAULT_METASERVER_PLUGIN.to_string(),
            ..MetaserverSettings::default()
        },
        installed_plugins: vec![
            MetaserverPlugin::from_host_spec(DEFAULT_METASERVER_PLUGIN, "metaserver.example:6321"),
            MetaserverPlugin::from_host_spec("GateofStormsNet", "gos.example:6322"),
        ],
        active_plugin: Some(DEFAULT_METASERVER_PLUGIN.to_string()),
        default_host: "default.example".to_string(),
        default_port: DEFAULT_LOGIN_PORT,
        room_names,
    }
}

fn new_myth2_session(foundation_checksum: u32, plugins: Vec<Plugin>) -> Session {
    myth2_session_with_catalog(Catalog::default(), foundation_checksum, plugins)
}

fn myth2_session_with_catalog(
    catalog: Catalog,
    foundation_checksum: u32,
    plugins: Vec<Plugin>,
) -> Session {
    let mut session = Session::new(catalog, Progress::default());
    let mut settings = NetSettings::default();
    settings.set_name(&Text(b"Alric".to_vec()));
    settings.set_team(&Text(b"Legion".to_vec()));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings,
        plugins,
        foundation_checksum,
        allow_downloads: false,
        server: None,
    }))));
    session.set_metaserver_config(sample_config());
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session
}

fn sample_rooms() -> Vec<RoomInfo> {
    vec![
        RoomInfo {
            room_id: 1,
            player_count: 5,
            host_ip: 0,
            port: 6322,
            game_count: 1,
            room_type: 0,
            room_flags: 0,
            unused: [0; 4],
        },
        RoomInfo {
            room_id: 2,
            player_count: 12,
            host_ip: u32::from_be_bytes([10, 0, 0, 2]),
            port: 6323,
            game_count: 2,
            room_type: ROOM_TYPE_RANKED,
            room_flags: 3,
            unused: [0; 4],
        },
    ]
}

fn login_to_room(session: &mut Session, user_id: u32, order_id: u16, room_id: i16, rank_icon: i16) {
    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"alric".to_vec()),
        password: Text(b"secret".to_vec()),
        guest: false,
        save_password: true,
        update_appearance: true,
    });
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::LoggedIn { user_id, order_id });
    let canonical = MetaserverPlayerData {
        name: b"Alric".to_vec(),
        team_name: b"Legion".to_vec(),
        caste_index: rank_icon as u8,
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
        team_name: b"Clan".to_vec(),
        caste_index: rank_icon as u8,
        ..MetaserverPlayerData::default()
    };
    let raw_data = data.to_bytes();
    PlayerListEntry {
        aux: PlayerAuxData {
            verb: verb_code,
            flags,
            player_id,
            room_id: 1,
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
fn server_select_switches_plugin_and_reopens_net_player() {
    let mut session = Session::new(Catalog::default(), Progress::default());
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));

    session.act(Action::Multiplayer);
    assert!(
        matches!(session.screen(), Screen::Net(NetScreen::Player(p)) if !p.metaserver),
        "metaserver stays disabled until configured"
    );

    session.set_metaserver_config(sample_config());
    assert!(
        matches!(session.screen(), Screen::Net(NetScreen::Player(p)) if p.metaserver),
        "metaserver enables on Myth II once configured"
    );

    session.metaserver_action(MetaserverAction::OpenServerSelect);
    let Some(MetaserverScreen::ServerSelect(select)) = session.metaserver_screen() else {
        panic!("expected ServerSelect");
    };
    assert_eq!(select.entries.len(), 3);
    assert_eq!(select.entries[0].label, DEFAULT_METASERVER_PLUGIN);
    assert_eq!(select.entries[1].label, "GateofStormsNet");
    assert_eq!(select.entries[2].label, "Default");
    assert_eq!(select.selected, 0);

    session.metaserver_action(MetaserverAction::SelectServer(1));
    session.metaserver_action(MetaserverAction::ConfirmServerSelect);
    assert!(session.metaserver_screen().is_none());
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(_))
    ));

    let reqs = session.drain_metaserver_requests();
    assert!(reqs.contains(&MetaserverRequest::SwitchPlugin(Some(
        "GateofStormsNet".to_string()
    ))));
    assert!(
        reqs.iter().any(
            |r| matches!(r, MetaserverRequest::SaveSettings(s) if s.plugin == "GateofStormsNet")
        )
    );

    session.metaserver_event(MetaserverSessionEvent::PluginReloaded {
        active_plugin: Some("GateofStormsNet".to_string()),
        installed_plugins: sample_config().installed_plugins,
        room_names: sample_config().room_names,
    });
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(p)) if p.metaserver
    ));

    let mut tfl = Session::new(Catalog::default(), Progress::default());
    tfl.set_tfl([1, 2]);
    tfl.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    tfl.set_metaserver_config(sample_config());
    assert!(tfl.metaserver_available());
    tfl.act(Action::Multiplayer);
    assert!(
        matches!(tfl.screen(), Screen::Net(NetScreen::Player(p)) if p.metaserver),
        "TFL enables metaserver when configured"
    );

    let mut m3 = Session::new(Catalog::default(), Progress::default());
    m3.set_m3_net(0x5555);
    m3.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    m3.set_metaserver_config(sample_config());
    assert!(m3.metaserver_available());
    m3.act(Action::Multiplayer);
    assert!(
        matches!(m3.screen(), Screen::Net(NetScreen::Player(p)) if p.metaserver),
        "Myth III enables metaserver when configured"
    );
}

#[test]
fn login_registered_guest_auth_errors_and_fatal_errors() {
    let mut session = new_myth2_session(0x1234, Vec::new());
    session.act(Action::Multiplayer);

    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"alric".to_vec()),
        password: Text(b"hunter2".to_vec()),
        guest: false,
        save_password: true,
        update_appearance: true,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Connecting(c)) if c.stage == ConnectStage::Login && c.host == "metaserver.example" && c.port == 6321
    ));
    let settings = session.metaserver_settings().unwrap();
    assert_eq!(settings.password_plaintext(), b"hunter2");
    assert_ne!(settings.encoded_password, b"hunter2");

    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::ConnectLogin { config, .. } if !config.guest && config.update_appearance
    )));

    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::BAD_PASSWORD,
        text: b"Wrong password".to_vec(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::NetPlayer && e.message.0 == b"Wrong password"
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
    assert!(
        session
            .metaserver_settings()
            .unwrap()
            .encoded_password
            .is_empty()
    );
    let reqs = session.drain_metaserver_requests();
    assert!(
        reqs.iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectLogin { config, .. } if config.guest))
    );

    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::GUEST_NOT_ALLOWED,
        text: Vec::new(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::NetPlayer
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(_))
    ));

    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"alric".to_vec()),
        password: Text(b"ok".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    let _ = session.drain_metaserver_requests();
    session.metaserver_event(MetaserverSessionEvent::TransportError {
        message: Text(b"Connection refused".to_vec()),
        fatal: true,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::MainMenu
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(session.metaserver_screen().is_none());
    assert!(matches!(session.screen(), Screen::MainMenu(_)));
}

#[test]
fn room_chat_whispers_dot_commands_gag_buddy_order_find_info_and_url() {
    let mut session = new_myth2_session(0x5555, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 7);

    session.metaserver_wire_event(MetaserverEvent::Motd(b"Welcome to the server.".to_vec()));
    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![
        make_player_entry(101, b"Alric", 7, 0, verb::ADD),
        make_player_entry(202, b"Balin", 12, PLAYER_FLAG_ADMIN, verb::ADD),
        make_player_entry(303, b"GuestOne", 0, PLAYER_FLAG_GUEST, verb::ADD),
        make_player_entry(304, b"Comet", 3, PLAYER_FLAG_SPECIAL_RANK, verb::ADD),
    ]));

    session.metaserver_action(MetaserverAction::SendChat(Text(b"Hello room".to_vec())));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendRoomChat(c) if c.message == b"Hello room" && c.sender_id == 101
    )));

    session.metaserver_action(MetaserverAction::SendWhisper {
        target_id: 202,
        text: Text(b"Ready?".to_vec()),
    });
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendWhisper { target_id: 202, chat } if chat.message == b"Ready?"
    )));

    session.metaserver_action(MetaserverAction::SelectPlayer(Some(202)));
    session.metaserver_action(MetaserverAction::SendChat(Text(b".userid".to_vec())));
    session.metaserver_action(MetaserverAction::SendChat(Text(b".version".to_vec())));
    assert!(session.drain_metaserver_requests().is_empty());

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(PLAYER_FLAG_ADMIN, 0x0001);
    assert_eq!(PLAYER_FLAG_GUEST, 0x0002);
    assert_eq!(PLAYER_FLAG_SPECIAL_RANK, 0x0004);
    let admin = room.player(202).unwrap();
    assert!(admin.is_admin);
    assert!(!admin.is_guest);
    assert_eq!(admin.rank_icon, 12);
    let guest = room.player(303).unwrap();
    assert!(!guest.is_admin);
    assert!(guest.is_guest);
    assert_eq!(guest.rank_icon, 0);
    let special = room.player(304).unwrap();
    assert!(!special.is_admin);
    assert!(!special.is_guest);
    assert_eq!(special.rank_icon, SPECIAL_MAX_RANK);
    assert!(room.chat.iter().any(|l| {
        l.kind == RoomChatKind::LocalCommand && l.text.0 == b"Balin is user ID 202 (0xca)"
    }));
    assert!(
        room.chat
            .iter()
            .any(|l| l.kind == RoomChatKind::LocalCommand && l.text.0 == VERSION_LINE)
    );

    session.metaserver_action(MetaserverAction::SendChat(Text(b".clear".to_vec())));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(room.chat.is_empty());

    session.metaserver_action(MetaserverAction::ToggleGag(202));
    session.metaserver_wire_event(MetaserverEvent::RoomChat(ChatPacket::new(
        [0; 4],
        0,
        202,
        0,
        b"Balin".to_vec(),
        b"Muted line".to_vec(),
    )));
    session.metaserver_wire_event(MetaserverEvent::Whisper {
        sender_id: 202,
        target_id: 101,
        chat: ChatPacket::new(
            [0; 4],
            1,
            202,
            101,
            b"Balin".to_vec(),
            b"Muted whisper".to_vec(),
        ),
    });
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(room.is_gagged(202));
    assert!(room.chat.is_empty());

    session.metaserver_action(MetaserverAction::ToggleGag(202));
    session.metaserver_wire_event(MetaserverEvent::Whisper {
        sender_id: 202,
        target_id: 101,
        chat: ChatPacket::new(
            [0; 4],
            1,
            202,
            101,
            b"Balin".to_vec(),
            b"Unmuted whisper".to_vec(),
        ),
    });
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(room.chat.len(), 1);
    assert_eq!(room.chat[0].kind, RoomChatKind::WhisperFrom);

    assert!(!room.buddies_tab_enabled);
    assert!(!room.order_tab_enabled);

    session.metaserver_action(MetaserverAction::AddBuddy(202));
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::UpdateBuddy {
            player_id: 202,
            add: true,
        }]
    );

    let mut buddy_slots = [BuddyEntry::default(); BUDDY_LIST_SLOTS];
    buddy_slots[0] = BuddyEntry {
        player_id: 202,
        buddy_type: 1,
        padding: [0; 3],
    };
    session.metaserver_wire_event(MetaserverEvent::BuddyList(buddy_slots));
    session.metaserver_wire_event(MetaserverEvent::OrderMemberList(vec![OrderMember {
        player_id: 202,
        flags: 0,
    }]));

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(room.buddies_tab_enabled);
    assert!(room.order_tab_enabled);
    assert!(room.player(202).unwrap().is_buddy);

    session.metaserver_action(MetaserverAction::SelectTab(RoomTab::Buddies));
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::QueryBuddies]
    );
    session.metaserver_action(MetaserverAction::Tick { now_ms: 30_000 });
    assert!(session.drain_metaserver_requests().is_empty());
    session.metaserver_action(MetaserverAction::Tick {
        now_ms: BUDDY_ORDER_REFRESH_INTERVAL_MS,
    });
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::QueryBuddies]
    );

    session.metaserver_action(MetaserverAction::SelectTab(RoomTab::Order));
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::QueryOrder]
    );

    session.metaserver_action(MetaserverAction::OpenPlayerInfo(101));
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::QueryPlayerInfo(101)]
    );
    let info = PlayerInfoReply {
        user_id: 101,
        order_id: 7,
        strings: [
            b"Alric".to_vec(),
            b"Legion".to_vec(),
            b"Nine".to_vec(),
            b"Madrigal".to_vec(),
            b"West".to_vec(),
            b"Province".to_vec(),
            b"Old quote".to_vec(),
        ],
        ..PlayerInfoReply::default()
    };
    session.metaserver_wire_event(MetaserverEvent::PlayerInfoReply(Box::new(info)));
    session.metaserver_action(MetaserverAction::ToggleOrderScores);
    session.metaserver_action(MetaserverAction::SelectScoreCategory(5));
    session.metaserver_action(MetaserverAction::EditProfile {
        city: Text(b"Tandem".to_vec()),
        state: Text(b"North".to_vec()),
        country: Text(b"Empire".to_vec()),
        quote: Text(b"New quote".to_vec()),
    });
    session.metaserver_action(MetaserverAction::SaveProfile);
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::UpdatePlayerInfo {
            city: Text(b"Tandem".to_vec()),
            state: Text(b"North".to_vec()),
            country: Text(b"Empire".to_vec()),
            quote: Text(b"New quote".to_vec()),
        }]
    );
    let Some(MetaserverScreen::PlayerInfo(_, modal)) = session.metaserver_screen() else {
        panic!("expected PlayerInfo");
    };
    assert!(modal.is_self);
    assert!(modal.show_order_scores);
    assert_eq!(modal.selected_category, 5);
    assert!(!modal.dirty);
    session.metaserver_action(MetaserverAction::Cancel);

    session.metaserver_action(MetaserverAction::OpenFindPlayer);
    session.metaserver_action(MetaserverAction::SearchPlayers(Text(b"Mazz".to_vec())));
    assert_eq!(
        session.drain_metaserver_requests(),
        vec![MetaserverRequest::SearchPlayers(Text(b"Mazz".to_vec()))]
    );
    let mazz_data = MetaserverPlayerData {
        name: b"Mazzarin".to_vec(),
        ..MetaserverPlayerData::default()
    };
    session.metaserver_wire_event(MetaserverEvent::PlayerSearchReply(vec![
        PlayerSearchEntry {
            room_id: 2,
            aux: PlayerAuxData {
                player_id: 404,
                room_id: 2,
                caste_icon: 15,
                flags: PLAYER_FLAG_SPECIAL_RANK,
                ..PlayerAuxData::default()
            },
            raw_data: mazz_data.to_bytes(),
        },
    ]));
    let Some(MetaserverScreen::FindPlayer(_, modal)) = session.metaserver_screen() else {
        panic!("expected FindPlayer modal");
    };
    assert_eq!(modal.results.len(), 1);
    assert_eq!(modal.results[0].rank_icon, SPECIAL_MAX_RANK);
    session.metaserver_action(MetaserverAction::GoToPlayer {
        player_id: 404,
        room_id: 2,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.pending_room_id == Some(2)
    ));
    let reqs = session.drain_metaserver_requests();
    assert!(reqs.contains(&MetaserverRequest::SendChangeRoom(2)));
    assert!(
        reqs.iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 2))
    );
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 101,
        max_players_per_room: 50,
    });
    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![make_player_entry(
        404,
        b"Mazzarin",
        15,
        0,
        verb::ADD,
    )]));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room 2");
    };
    assert_eq!(room.active_room_id, Some(2));
    assert_eq!(room.selected_player, Some(404));

    session.metaserver_wire_event(MetaserverEvent::UrlPrompt {
        header_extra: [0; 4],
        message: b"Open tournament bracket?".to_vec(),
        url: b"https://example.invalid/bracket".to_vec(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::UrlPrompt(Some(_), u)) if u.url.0 == b"https://example.invalid/bracket"
    ));
    session.metaserver_action(MetaserverAction::ConfirmUrl);
    assert!(
        session
            .drain_metaserver_requests()
            .contains(&MetaserverRequest::OpenUrl(Text(
                b"https://example.invalid/bracket".to_vec()
            )))
    );
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));
}

#[test]
fn host_cancel_returns_to_room_and_cleans_up_game() {
    let mut session = new_myth2_session(0xabcd, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 9);

    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Test Match".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: true,
    });
    assert!(session.active_game_is_metaserver());
    assert!(!session.active_game_uses_greeting());
    assert!(session.metaserver_autohost_armed());
    assert!(session.metaserver_screen().is_none());

    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::ConfigureGameTransport {
        on_metaserver: true,
        use_greeting: false,
        autohost: true,
    }));

    let reqs = session.take_requests();
    let host_req = reqs
        .iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Host {
                player,
                description,
                ..
            }) => Some((player, description)),
            _ => None,
        })
        .expect("expected NetRequest::Host");
    assert_eq!(host_req.0.metaserver, 1);
    assert_eq!(host_req.0.metaserver_id, 101);
    assert_eq!(host_req.0.appearance.rank, 9);
    assert_eq!(host_req.1.parameters.field_28, 1);

    session.game_event(GameEvent::Net(NetEvent::Listening));
    assert!(matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(true)));
    assert!(
        mreqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SyncGameAdd { port: 3453, .. }))
    );

    session.act(Action::Lock(true));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SyncGameUpdate { blob, .. } if blob.flags & GAME_FLAG_CLOSED != 0
    )));

    session.act(Action::Leave);
    assert!(!session.active_game_is_metaserver());
    assert!(session.active_game_uses_greeting());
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
fn host_play_scoring_recording_stream_and_postgame_return_to_room() {
    let mut session = new_myth2_session(0xabcd, Vec::new());
    login_to_room(&mut session, 101, 7, 2, 11);

    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Film Room Match".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();

    session.game_event(GameEvent::Net(NetEvent::Listening));
    let _ = session.drain_metaserver_requests();

    let mut desc = host_description(&Text(b"Film Room Match".to_vec()), &Text::default(), 0xabcd);
    desc.parameters.field_28 = 2;
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
        777,
        [10, 0, 0, 2],
        3453,
        2,
        &desc,
        verb::ADD as u8,
    )]));

    let mut joiner = PlayerData::new(b"Balin", b"Dwarves", [0; 8]);
    joiner.net_id = 1;
    joiner.ready = 1;
    joiner.metaserver = 1;
    joiner.metaserver_id = 202;
    session.game_event(GameEvent::Net(NetEvent::Player(Box::new(joiner))));
    let _ = session.drain_metaserver_requests();

    session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetPlayerMode(player_mode::DEAF)));
    assert!(mreqs.contains(&MetaserverRequest::ResetScoring));
    assert!(mreqs.contains(&MetaserverRequest::SendGamePlayerList {
        game_id: 777,
        player_ids: vec![101, 202],
    }));
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SendStartGame { game_id: 777, time_limit_secs } if *time_limit_secs > 0
    )));
    assert!(mreqs.contains(&MetaserverRequest::SetRecordingStream(true)));
    assert!(mreqs.iter().any(|r| matches!(
        r,
        MetaserverRequest::SyncGameUpdate { blob, .. } if blob.flags & GAME_FLAG_IN_PROGRESS != 0
    )));

    session.game_event(GameEvent::Loaded);
    session.game_event(GameEvent::Net(NetEvent::AllSynced));
    assert!(matches!(session.screen(), Screen::Playing { .. }));

    let teams = GamePlayerTeams {
        game_id: 777,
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
    };
    session.metaserver_event(MetaserverSessionEvent::GamePlayerTeamsReady(teams.clone()));
    session.metaserver_event(MetaserverSessionEvent::RecordingHeaderChunk(vec![1, 2, 3]));
    session.metaserver_event(MetaserverSessionEvent::RecordingCommandChunk(vec![4, 5]));
    session.metaserver_event(MetaserverSessionEvent::RecordingEnded { final_tick: 1200 });
    let score = GameScorePacket {
        game_id: 777,
        ..GameScorePacket::default()
    };
    session.metaserver_event(MetaserverSessionEvent::GameScoringReport(Box::new(
        score.clone(),
    )));

    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SendGamePlayerTeams(teams)));
    assert!(mreqs.contains(&MetaserverRequest::SendRecordingHeader(vec![1, 2, 3])));
    assert!(mreqs.contains(&MetaserverRequest::SendRecordingCommand(vec![4, 5])));
    assert!(mreqs.contains(&MetaserverRequest::SendRecordingEnd { final_tick: 1200 }));
    assert!(mreqs.contains(&MetaserverRequest::SetRecordingStream(false)));
    assert!(mreqs.contains(&MetaserverRequest::SendGameScore(Box::new(score))));

    session.game_event(GameEvent::MapOver {
        report: PostgameReport::default(),
        veterans: Vec::new(),
    });
    session.game_event(GameEvent::Net(NetEvent::AllSynced));
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Postgame(..))
    ));

    session.act(Action::Leave);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(2)
    ));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SyncGameRemove));
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(false)));
    assert!(mreqs.contains(&MetaserverRequest::RequestFullUpdate));
}

#[test]
fn join_password_incompatibility_cross_room_proxy_and_disconnect_warning() {
    let foundation = 0xdead_beef;
    let mut session = new_myth2_session(foundation, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 5);

    let mut bad_checksum = host_description(&Text(b"Bad Data".to_vec()), &Text::default(), 0x1111);
    bad_checksum.parameters.field_28 = 1;

    let mut in_progress =
        host_description(&Text(b"Started".to_vec()), &Text::default(), foundation);
    in_progress.parameters.field_28 = 1;
    in_progress.flags |= GAME_FLAG_IN_PROGRESS;

    let mut pw_other_room = host_description(
        &Text(b"Secret Tourney".to_vec()),
        &Text(b"pw".to_vec()),
        foundation,
    );
    pw_other_room.parameters.field_28 = 2;
    pw_other_room.flags |= FLAG_PASSWORD;

    session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        make_game_entry(
            10,
            [192, 168, 1, 10],
            3453,
            1,
            &bad_checksum,
            verb::ADD as u8,
        ),
        make_game_entry(
            11,
            [192, 168, 1, 11],
            3453,
            1,
            &in_progress,
            verb::ADD as u8,
        ),
        make_game_entry(
            12,
            [192, 168, 1, 12],
            3454,
            2,
            &pw_other_room,
            verb::ADD as u8,
        ),
    ]));

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(matches!(
        room.game(10).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch { .. })
    ));

    session.metaserver_action(MetaserverAction::JoinGame(10));
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e)) if e.return_to == ErrorReturn::Room
    ));
    session.metaserver_action(MetaserverAction::DismissError);

    session.metaserver_action(MetaserverAction::JoinGame(11));
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e)) if e.return_to == ErrorReturn::Room
    ));
    session.metaserver_action(MetaserverAction::DismissError);

    session.metaserver_action(MetaserverAction::JoinGame(12));
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::PasswordPrompt(_, p)) if p.game_id == 12 && p.target_room_id == 2
    ));
    session.metaserver_action(MetaserverAction::SubmitGamePassword(Text(
        b"opensesame".to_vec(),
    )));

    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SendChangeRoom(2)));
    assert!(
        mreqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 2))
    );
    assert!(session.take_requests().is_empty());

    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 101,
        max_players_per_room: 50,
    });
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::ConfigureGameTransport {
        on_metaserver: true,
        use_greeting: false,
        autohost: false,
    }));
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(true)));

    let reqs = session.take_requests();
    let join_req = reqs
        .iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Join { address, request }) => Some((address, request)),
            _ => None,
        })
        .expect("expected NetRequest::Join after cross-room switch");
    assert_eq!(join_req.0.0, b"192.168.1.12:3454");
    assert_eq!(join_req.1.password, b"opensesame");
    assert_eq!(join_req.1.player.metaserver, 1);
    assert_eq!(join_req.1.player.metaserver_id, 101);
    assert_eq!(join_req.1.player.appearance.rank, 5);

    let mut host_session = new_myth2_session(foundation, Vec::new());
    login_to_room(&mut host_session, 101, 0, 1, 5);
    host_session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Proxy Test".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let _ = host_session.take_requests();
    let _ = host_session.drain_metaserver_requests();
    host_session.game_event(GameEvent::Net(NetEvent::Listening));
    let _ = host_session.drain_metaserver_requests();

    let proxy = HostProxyConnect {
        port: 9999,
        host: b"proxy.example".to_vec(),
    };
    host_session.metaserver_wire_event(MetaserverEvent::HostProxyConnect(proxy.clone()));
    assert_eq!(
        host_session.drain_metaserver_requests(),
        vec![MetaserverRequest::HostProxyConnect(proxy)]
    );

    host_session.metaserver_wire_event(MetaserverEvent::Disconnected);
    assert!(host_session.metaserver_connection_died_in_game());
    let Screen::Net(NetScreen::Lobby(lobby)) = host_session.screen() else {
        panic!("host remains in TCP game lobby after metaserver drop");
    };
    assert!(
        lobby
            .chat
            .lines()
            .any(|line| line.text.0 == b"Connection to metaserver lost.")
    );

    host_session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
    host_session.game_event(GameEvent::Loaded);
    host_session.game_event(GameEvent::Net(NetEvent::AllSynced));
    host_session.act(Action::OpenPause);
    let Screen::Playing {
        overlay: Some(Overlay::Paused(paused)),
    } = host_session.screen()
    else {
        panic!("expected pause overlay");
    };
    let net_pause = paused.network.expect("expected network pause info");
    assert!(net_pause.originator);
    assert!(!net_pause.can_rehost);

    host_session.act(Action::QuitToMenu);
    assert!(matches!(
        host_session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::MainMenu
    ));
}

#[test]
fn metaserver_tcp_join_accepts_zero_foundation_checksum_and_routes_failures_to_room() {
    let foundation = 0x144a_14d3;
    let mut session = new_myth2_session(foundation, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 5);

    let mut advertised = host_description(
        &Text(b"Bagrada Match".to_vec()),
        &Text::default(),
        foundation,
    );
    advertised.parameters.field_28 = 1;
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
        77,
        [192, 168, 1, 77],
        3453,
        1,
        &advertised,
        verb::ADD as u8,
    )]));

    session.metaserver_action(MetaserverAction::JoinGame(77));
    assert!(session.active_game_is_metaserver());
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Joining(j)) if j.direct
    ));
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();

    let mut tcp_desc = host_description(&Text(b"Bagrada Match".to_vec()), &Text::default(), 0);
    tcp_desc.parameters.field_28 = 1;
    assert_eq!(tcp_desc.foundation_checksum, 0);

    session.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
    session.game_event(GameEvent::Net(NetEvent::Description(Box::new(tcp_desc))));
    assert!(
        matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))),
        "TCP join with foundation_checksum == 0 must enter lobby, got {:?}",
        session.screen()
    );

    session.act(Action::Leave);
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));

    session.metaserver_action(MetaserverAction::JoinGame(77));
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session.game_event(GameEvent::Net(NetEvent::Denied(Text(
        b"That game is full.".to_vec(),
    ))));
    assert!(!session.active_game_is_metaserver());
    assert!(
        !matches!(session.screen(), Screen::Net(NetScreen::JoinFailed(_))),
        "metaserver join failure must not expose LAN JoinFailed"
    );
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.return_to == ErrorReturn::Room && e.message.0 == b"That game is full."
    ));
    let mreqs = session.drain_metaserver_requests();
    assert!(mreqs.contains(&MetaserverRequest::SetInGame(false)));
    assert!(mreqs.contains(&MetaserverRequest::RequestFullUpdate));

    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));

    session.metaserver_action(MetaserverAction::JoinGame(77));
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session.game_event(GameEvent::Net(NetEvent::TimedOut));
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.return_to == ErrorReturn::Room && !e.message.0.is_empty()
    ));
}

#[test]
fn lobby_userid_command_formats_lan_and_metaserver_games() {
    let mut lan_host = PlayerData::new(b"Alric", b"Legion", [0; 8]);
    lan_host.net_id = HOST_ID;
    let lan_lobby = Lobby {
        host: true,
        owner: false,
        local_id: HOST_ID,
        players: vec![lan_host],
        description: host_description(&Text(b"LAN".to_vec()), &Text::default(), 0),
        chat: BackLog::default(),
        locked: false,
        can_start: true,
        host_controls: true,
        details: None,
    };
    assert_eq!(
        chat_commands::lines(&DotCommand::UserId, &lan_lobby, &[]),
        vec![b"The .userid command can only be used in metaserver hosted games.".to_vec()]
    );

    let mut meta_host = PlayerData::new(b"Alric", b"Legion", [0; 8]);
    meta_host.net_id = HOST_ID;
    meta_host.metaserver = 1;
    meta_host.metaserver_id = 42;
    meta_host.appearance.name = fixed(b"Alric");

    let mut meta_joiner = PlayerData::new(b"Balin", b"Dwarves", [0; 8]);
    meta_joiner.net_id = 1;
    meta_joiner.metaserver = 1;
    meta_joiner.metaserver_id = 4096;

    let meta_lobby = Lobby {
        host: true,
        owner: false,
        local_id: HOST_ID,
        players: vec![meta_host, meta_joiner],
        description: host_description(&Text(b"Meta".to_vec()), &Text::default(), 0x1234),
        chat: BackLog::default(),
        locked: false,
        can_start: true,
        host_controls: true,
        details: None,
    };
    assert_eq!(
        chat_commands::lines(&DotCommand::UserId, &meta_lobby, &[]),
        vec![
            b"Alric is user ID 42 (0x2a)".to_vec(),
            b"Balin is user ID 4096 (0x1000)".to_vec(),
        ]
    );
}

#[test]
fn wire_message_codes_room_full_stays_in_room_and_whisper_echo_not_duplicated() {
    let mut session = new_myth2_session(0x5555, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 7);

    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![
        make_player_entry(101, b"Alric", 7, 0, verb::ADD),
        make_player_entry(202, b"Balin", 12, 0, verb::ADD),
    ]));

    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::ROOM_FULL,
        text: Vec::new(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), e))
            if e.code == Some(13) && e.return_to == ErrorReturn::Room && e.message.0 == b"The room is full."
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));

    session.metaserver_action(MetaserverAction::SendWhisper {
        target_id: 202,
        text: Text(b"Attack now".to_vec()),
    });
    let _ = session.drain_metaserver_requests();
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert!(
        room.chat.is_empty(),
        "outgoing whisper must wait for server echo instead of pushing locally"
    );

    session.metaserver_wire_event(MetaserverEvent::Whisper {
        sender_id: 101,
        target_id: 202,
        chat: ChatPacket::new(
            [1, 2, 3, 0],
            3,
            101,
            202,
            b"Alric".to_vec(),
            b"Attack now".to_vec(),
        ),
    });
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(room.chat.len(), 1);
    assert_eq!(room.chat[0].kind, RoomChatKind::WhisperTo);
    assert_eq!(room.chat[0].sender_id, Some(202));
    assert_eq!(room.chat[0].sender_name.0, b"Balin");
    assert_eq!(room.chat[0].text.0, b"Attack now");

    for i in 0..600u32 {
        session.metaserver_wire_event(MetaserverEvent::RoomChat(ChatPacket::new(
            [0; 4],
            0,
            202,
            0,
            b"Balin".to_vec(),
            format!("line-{i}").into_bytes(),
        )));
    }
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    assert_eq!(room.chat.len(), 512);
    assert_eq!(room.chat_seq, 601);
    assert_eq!(room.chat.back().unwrap().text.0, b"line-599");
}

#[test]
fn choose_metaserver_returns_from_protocol_and_keeps_appearance() {
    let mut session = new_myth2_session(0x1234, Vec::new());
    session.act(Action::Multiplayer);
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(p)) if p.metaserver
    ));

    session.act(Action::ChooseOther);
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Protocol(_))
    ));

    let colors = [1, 2, 3, 4, 5, 6, 7, 8];
    session.act(Action::SetNetPlayer {
        name: Text(b"Soulblighter".to_vec()),
        team: Text(b"Fallen".to_vec()),
        icon: 9,
        colors,
    });

    session.act(Action::ChooseMetaserver);
    let Screen::Net(NetScreen::Player(player)) = session.screen() else {
        panic!("expected NetScreen::Player after ChooseMetaserver");
    };
    assert!(player.metaserver);
    assert_eq!(player.name.0, b"Soulblighter");
    assert_eq!(player.team.0, b"Fallen");
    assert_eq!(player.icon, 9);
    assert_eq!(player.colors, colors);

    let mut unconfigured = Session::new(Catalog::default(), Progress::default());
    unconfigured.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    unconfigured.act(Action::Multiplayer);
    unconfigured.act(Action::ChooseOther);
    assert!(matches!(
        unconfigured.screen(),
        Screen::Net(NetScreen::Protocol(_))
    ));

    unconfigured.act(Action::ChooseMetaserver);
    assert!(
        matches!(unconfigured.screen(), Screen::Net(NetScreen::Protocol(_))),
        "ChooseMetaserver must be ignored when metaserver is disabled"
    );

    unconfigured.set_metaserver_config(sample_config());
    unconfigured.act(Action::ChooseMetaserver);
    assert!(
        matches!(unconfigured.screen(), Screen::Net(NetScreen::Player(p)) if p.metaserver),
        "set_metaserver_config while on Protocol must enable switching back"
    );
}

#[test]
fn tfl_metaserver_login_host_compatibility_and_no_recording_stream() {
    use mandrake_net::game_kind::{GameKind, TFL_GAMEPLAY_VERSION};
    use mandrake_net::player_data::TFL_PLAYER_VERSION;
    use mandrake_net::tfl::{self, TflWireMode};
    use mandrake_session::metaserver::{
        check_game_compatibility, check_game_compatibility_with_tfl,
    };
    use mandrake_session::net::{TflExternalPlugin, tfl_host_description};
    use std::path::PathBuf;

    let tfl_data = [0x1841_8fcf, 0x22cb_50e1];
    let ext_plugin = TflExternalPlugin {
        checksum: 0xabcd_ef01,
        name: "TFL Plugin".to_string(),
        path: PathBuf::from("plugins/tfl_plugin"),
        tag_count: 1,
    };

    let mut session = Session::new(Catalog::default(), Progress::default());
    session.set_tfl(tfl_data);
    session.set_tfl_external_plugins(vec![ext_plugin.clone()]);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.set_metaserver_config(sample_config());
    assert!(session.metaserver_available());

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"alric".to_vec()),
        password: Text(b"sword".to_vec()),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    let reqs = session.drain_metaserver_requests();
    let login_cfg = reqs
        .iter()
        .find_map(|r| match r {
            MetaserverRequest::ConnectLogin { config, .. } => Some(config),
            _ => None,
        })
        .expect("ConnectLogin emitted");
    assert_eq!(login_cfg.game_kind, GameKind::Tfl);
    assert_eq!(login_cfg.player_data.version, TFL_PLAYER_VERSION);
    assert_eq!(login_cfg.player_data.build, 0);

    session.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 50,
        order_id: 0,
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(vec![RoomInfo {
        room_id: 0,
        player_count: 2,
        host_ip: u32::from_be_bytes([127, 0, 0, 1]),
        port: 6335,
        game_count: 0,
        room_type: 1,
        room_flags: 3,
        unused: [0; 4],
    }]));
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 0,
        user_id: 50,
        max_players_per_room: 100,
    });
    let _ = session.drain_metaserver_requests();

    let mandrake_tfl =
        tfl_host_description(&Text(b"Mandrake TFL".to_vec()), &Text::default(), tfl_data);
    let mut stock_tfl = tfl::description_with_mode(
        &mandrake_tfl.parameters,
        tfl_data,
        b"Stock TFL",
        b"For Carnage Apply Within",
        false,
        TflWireMode::Stock15,
    );
    stock_tfl.parameters.version = u32::from(TFL_PLAYER_VERSION);
    let mut stock_tfl_hi = stock_tfl.clone();
    stock_tfl_hi.parameters.version = 0x487;
    let ext_tfl = tfl_host_description(
        &Text(b"Ext Plugin TFL".to_vec()),
        &Text::default(),
        [tfl_data[0], ext_plugin.checksum],
    );
    let bad_archive_tfl = tfl_host_description(
        &Text(b"Bad Archive".to_vec()),
        &Text::default(),
        [0x9999_9999, tfl_data[1]],
    );
    let bad_plugin_tfl = tfl_host_description(
        &Text(b"Bad Plugin".to_vec()),
        &Text::default(),
        [tfl_data[0], 0x7777_7777],
    );
    let myth2_game = host_description(&Text(b"Myth II Game".to_vec()), &Text::default(), 0x1234);

    assert_eq!(
        check_game_compatibility_with_tfl(
            &mandrake_tfl,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        None
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &stock_tfl,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        None
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &stock_tfl_hi,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        None
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &ext_tfl,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        None
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &bad_archive_tfl,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        Some(GameIncompatibility::FoundationChecksumMismatch {
            expected: tfl_data[0],
            actual: 0x9999_9999,
        })
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &bad_archive_tfl,
            GameKind::Tfl,
            &[],
            0,
            [0, tfl_data[1]],
            std::slice::from_ref(&ext_plugin),
        ),
        None
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &bad_plugin_tfl,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        Some(GameIncompatibility::TflPluginMismatch {
            host: 0x7777_7777,
            ours: tfl_data[1],
        })
    );
    assert_eq!(
        check_game_compatibility_with_tfl(
            &myth2_game,
            GameKind::Tfl,
            &[],
            0,
            tfl_data,
            std::slice::from_ref(&ext_plugin),
        ),
        Some(GameIncompatibility::OtherGame(GameKind::Myth2))
    );
    assert_eq!(
        check_game_compatibility(&stock_tfl, GameKind::Myth2, &[], 0),
        Some(GameIncompatibility::OtherGame(GameKind::Tfl))
    );

    session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        make_game_entry(1, [127, 0, 0, 1], 3453, 0, &mandrake_tfl, verb::ADD as u8),
        make_game_entry(2, [127, 0, 0, 1], 3454, 0, &stock_tfl, verb::ADD as u8),
        make_game_entry(3, [127, 0, 0, 1], 3455, 0, &ext_tfl, verb::ADD as u8),
        make_game_entry(
            4,
            [127, 0, 0, 1],
            3456,
            0,
            &bad_archive_tfl,
            verb::ADD as u8,
        ),
        make_game_entry(5, [127, 0, 0, 1], 3457, 0, &bad_plugin_tfl, verb::ADD as u8),
        make_game_entry(6, [127, 0, 0, 1], 3458, 0, &myth2_game, verb::ADD as u8),
    ]));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room screen");
    };
    assert_eq!(room.game(1).unwrap().incompatible, None);
    assert_eq!(room.game(2).unwrap().incompatible, None);
    assert_eq!(room.game(3).unwrap().incompatible, None);
    assert!(matches!(
        room.game(4).unwrap().incompatible,
        Some(GameIncompatibility::FoundationChecksumMismatch { .. })
    ));
    assert!(matches!(
        room.game(5).unwrap().incompatible,
        Some(GameIncompatibility::TflPluginMismatch { .. })
    ));
    assert_eq!(
        room.game(6).unwrap().incompatible,
        Some(GameIncompatibility::OtherGame(GameKind::Myth2))
    );

    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"TFL Room Host".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let host_req = session
        .take_requests()
        .into_iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Host {
                player,
                description,
                ..
            }) => Some((player, description)),
            _ => None,
        })
        .expect("NetRequest::Host emitted");
    assert_eq!(host_req.0.version, TFL_PLAYER_VERSION);
    assert_eq!(host_req.0.metaserver, 1);
    assert_eq!(host_req.0.metaserver_id, 50);
    assert_eq!(host_req.1.parameters.version, TFL_GAMEPLAY_VERSION);
    assert_eq!(host_req.1.parameters.field_28, 0);
    assert_eq!(tfl::archive_checksum(&host_req.1), tfl_data[0]);
    assert_eq!(host_req.1.field_230, tfl_data[1]);
    let _ = session.drain_metaserver_requests();

    session.game_event(GameEvent::Net(NetEvent::Listening));
    let mreqs = session.drain_metaserver_requests();
    let blob = mreqs
        .iter()
        .find_map(|r| match r {
            MetaserverRequest::SyncGameAdd { blob, .. } => Some(blob),
            _ => None,
        })
        .expect("SyncGameAdd emitted");
    assert_eq!(blob.game_kind(), GameKind::Tfl);
    assert_eq!(blob.parameters.version, TFL_GAMEPLAY_VERSION);
    assert_eq!(!blob.foundation_checksum, tfl_data[0]);
    assert_eq!(blob.private_checksum, tfl_data[1]);

    session.act(Action::StartNetGame);
    let start_mreqs = session.drain_metaserver_requests();
    assert!(
        !start_mreqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SetRecordingStream(true))),
        "TFL must not enable recording streaming even in rooms with stream flags"
    );

    session.act(Action::Leave);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(_))
    ));
}

#[test]
fn parse_host_port_supports_bracketed_ipv6_and_preserves_defaults() {
    use mandrake_session::metaserver::parse_host_port;

    assert_eq!(
        parse_host_port("[::1]:6321", 6000),
        ("::1".to_string(), 6321)
    );
    assert_eq!(
        parse_host_port("  [2001:db8::1]:6322  ", 6321),
        ("2001:db8::1".to_string(), 6322)
    );
    assert_eq!(parse_host_port("[::1]", 6321), ("::1".to_string(), 6321));
    assert_eq!(parse_host_port("::1", 6321), ("::1".to_string(), 6321));
    assert_eq!(
        parse_host_port("127.0.0.1:6325", 6321),
        ("127.0.0.1".to_string(), 6325)
    );
    assert_eq!(
        parse_host_port("meta.example.com", 6321),
        ("meta.example.com".to_string(), 6321)
    );
    assert_eq!(
        parse_host_port("[::1]:0", 6321),
        ("[::1]:0".to_string(), 6321)
    );
    assert_eq!(
        parse_host_port("[]:6321", 6321),
        ("[]:6321".to_string(), 6321)
    );
    assert_eq!(
        parse_host_port("wss://play.example.com/metaserver-ws", 6321),
        ("wss://play.example.com/metaserver-ws".to_string(), 6321)
    );
}

#[test]
fn unranked_caste_icon_decodes_negative_one_and_sorts_below_ranked_players() {
    use mandrake_session::metaserver::MetaserverSession;

    let fresh = MetaserverSession::new(sample_config());
    assert_eq!(fresh.rank_icon(), -1);
    assert!(fresh.canonical_appearance().is_none());

    let mut session = new_myth2_session(0x5555, Vec::new());
    login_to_room(&mut session, 101, 0, 1, -1);

    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![
        make_player_entry(101, b"UnrankedAccount", -1, 0, verb::ADD),
        make_player_entry(102, b"UnrankedGuest", -1, PLAYER_FLAG_GUEST, verb::ADD),
        make_player_entry(103, b"Dagger", 0, 0, verb::ADD),
        make_player_entry(104, b"Balin", 12, 0, verb::ADD),
        make_player_entry(105, b"Comet", 3, PLAYER_FLAG_SPECIAL_RANK, verb::ADD),
    ]));

    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room");
    };
    let ordered: Vec<(u32, i16)> = room
        .players
        .iter()
        .map(|p| (p.player_id, p.rank_icon))
        .collect();
    assert_eq!(
        ordered,
        vec![
            (105, SPECIAL_MAX_RANK),
            (104, 12),
            (103, 0),
            (101, -1),
            (102, -1),
        ]
    );

    session.metaserver_action(MetaserverAction::OpenFindPlayer);
    session.metaserver_wire_event(MetaserverEvent::PlayerSearchReply(vec![
        PlayerSearchEntry {
            room_id: 1,
            aux: PlayerAuxData {
                player_id: 101,
                caste_icon: 0xffff,
                flags: 0,
                ..PlayerAuxData::default()
            },
            raw_data: MetaserverPlayerData {
                name: b"UnrankedAccount".to_vec(),
                ..MetaserverPlayerData::default()
            }
            .to_bytes(),
        },
        PlayerSearchEntry {
            room_id: 1,
            aux: PlayerAuxData {
                player_id: 105,
                caste_icon: 0xffff,
                flags: PLAYER_FLAG_SPECIAL_RANK,
                ..PlayerAuxData::default()
            },
            raw_data: MetaserverPlayerData {
                name: b"Comet".to_vec(),
                ..MetaserverPlayerData::default()
            }
            .to_bytes(),
        },
    ]));
    let Some(MetaserverScreen::FindPlayer(_, modal)) = session.metaserver_screen() else {
        panic!("expected FindPlayer modal");
    };
    assert_eq!(modal.results[0].rank_icon, -1);
    assert_eq!(modal.results[1].rank_icon, SPECIAL_MAX_RANK);

    session.metaserver_action(MetaserverAction::Cancel);
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Unranked Host".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let host_req = session
        .take_requests()
        .into_iter()
        .find_map(|r| match r {
            Request::Net(NetRequest::Host { player, .. }) => Some(player),
            _ => None,
        })
        .expect("NetRequest::Host emitted");
    assert_eq!(host_req.appearance.rank, -1);
}

#[test]
fn switch_room_stays_in_room_clears_state_and_handles_errors() {
    let mut session = new_myth2_session(0xabcd, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 5);

    session.metaserver_wire_event(MetaserverEvent::PlayerList(vec![make_player_entry(
        101,
        b"Alric",
        5,
        0,
        verb::ADD,
    )]));
    let mut desc = host_description(&Text(b"Room 1 Game".to_vec()), &Text::default(), 0xabcd);
    desc.parameters.field_28 = 1;
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
        77,
        [10, 0, 0, 1],
        3453,
        1,
        &desc,
        verb::ADD as u8,
    )]));
    session.metaserver_wire_event(MetaserverEvent::Motd(b"Welcome to room 1".to_vec()));
    let _ = session.drain_metaserver_requests();

    session.metaserver_action(MetaserverAction::SwitchRoom(2));
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("switching rooms must keep MetaserverScreen::Room active");
    };
    assert_eq!(room.active_room_id, Some(1));
    assert_eq!(room.pending_room_id, Some(2));
    assert_eq!(room.display_room_id(), Some(2));
    assert!(room.players.is_empty());
    assert!(room.games.is_empty());
    assert!(room.chat.is_empty());
    assert!(room.motd.is_none());

    let reqs = session.drain_metaserver_requests();
    assert!(reqs.contains(&MetaserverRequest::SendChangeRoom(2)));
    assert!(
        reqs.iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 2))
    );

    session.metaserver_action(MetaserverAction::SendChat(Text(
        b"Should wait for RoomEntered".to_vec(),
    )));
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Too Early".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    assert!(session.drain_metaserver_requests().is_empty());
    assert!(!session.active_game_is_metaserver());

    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 101,
        max_players_per_room: 50,
    });
    let _ = session.drain_metaserver_requests();
    let Some(MetaserverScreen::Room(room)) = session.metaserver_screen() else {
        panic!("expected room 2");
    };
    assert_eq!(room.active_room_id, Some(2));
    assert_eq!(room.pending_room_id, None);
    assert_eq!(room.display_room_id(), Some(2));

    session.metaserver_action(MetaserverAction::SwitchRoom(1));
    let _ = session.drain_metaserver_requests();
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.pending_room_id == Some(1)
    ));
    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::ROOM_FULL,
        text: b"Room 1 is full.".to_vec(),
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(r), e))
            if r.active_room_id == Some(2)
                && r.pending_room_id.is_none()
                && r.display_room_id() == Some(2)
                && e.return_to == ErrorReturn::Room
                && e.code == Some(message_code::ROOM_FULL)
    ));
    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(2) && r.pending_room_id.is_none()
    ));

    session.metaserver_action(MetaserverAction::SwitchRoom(1));
    let _ = session.drain_metaserver_requests();
    session.metaserver_event(MetaserverSessionEvent::TransportError {
        message: Text(b"Connection reset.".to_vec()),
        fatal: true,
    });
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Error(None, e)) if e.return_to == ErrorReturn::MainMenu
    ));
}

#[test]
fn metaserver_join_does_not_overwrite_tcpip_address_for_myth2_or_tfl() {
    use mandrake_session::net::tfl_host_description;

    let check = |is_tfl: bool, initial_address: &[u8]| {
        let mut session = Session::new(Catalog::default(), Progress::default());
        let tfl_data = [0x1111_2222, 0x3333_4444];
        if is_tfl {
            session.set_tfl(tfl_data);
        }
        let mut settings = NetSettings::default();
        settings.set_name(&Text(b"Alric".to_vec()));
        settings.set_team(&Text(b"Legion".to_vec()));
        settings.address = Text(initial_address.to_vec());
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings,
            plugins: Vec::new(),
            foundation_checksum: 0xabcd,
            allow_downloads: false,
            server: None,
        }))));
        session.set_metaserver_config(sample_config());
        let _ = session.take_requests();
        let _ = session.drain_metaserver_requests();

        login_to_room(&mut session, 101, 0, 1, 5);
        let desc = if is_tfl {
            tfl_host_description(&Text(b"TFL Meta Game".to_vec()), &Text::default(), tfl_data)
        } else {
            let mut d = host_description(&Text(b"M2 Meta Game".to_vec()), &Text::default(), 0xabcd);
            d.parameters.field_28 = 1;
            d
        };
        session.metaserver_wire_event(MetaserverEvent::GameList(vec![make_game_entry(
            901,
            [203, 0, 113, 42],
            3453,
            1,
            &desc,
            verb::ADD as u8,
        )]));
        let _ = session.take_requests();

        session.metaserver_action(MetaserverAction::JoinGame(901));
        assert!(matches!(
            session.screen(),
            Screen::Net(NetScreen::Joining(j))
                if j.direct && j.address == Text(b"203.0.113.42:3453".to_vec())
        ));
        let reqs = session.take_requests();
        assert!(
            !reqs.iter().any(|r| matches!(r, Request::SaveNetPlayer(_))),
            "metaserver join must not save NetSettings"
        );

        session.act(Action::Cancel);
        session.metaserver_action(MetaserverAction::DismissError);
        session.metaserver_action(MetaserverAction::Disconnect);
        assert!(matches!(session.screen(), Screen::MainMenu(_)));

        session.act(Action::Multiplayer);
        if !is_tfl {
            session.act(Action::ChooseOther);
        }
        session.act(Action::Ok);
        assert!(matches!(
            session.screen(),
            Screen::Net(NetScreen::HostOrJoin(h)) if h.address == Text(initial_address.to_vec())
        ));
    };

    check(false, b"");
    check(false, b"198.51.100.7:3453");
    check(true, b"");
    check(true, b"198.51.100.7:3453");
}

#[test]
fn hosting_advertises_the_default_maps_name() {
    let catalog = Catalog {
        net_mapsets: vec![Campaign {
            name: Text(b"Myth II: Soulblighter".to_vec()),
            checksum: -1,
            plugins: Vec::new(),
            entries: vec![ListEntry {
                mesh: FourCC(*b"85gi"),
                name: Text(b"Gimble in the Wabe".to_vec()),
                flags: ENTRY_LISTED | 0x0005,
                order: 0,
                extra_flags: 0,
                plugin_checksum: -1,
            }],
        }],
        ..Catalog::default()
    };
    let mut session = myth2_session_with_catalog(catalog, 0xabcd, Vec::new());
    login_to_room(&mut session, 101, 0, 1, 9);
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(b"Test Match".to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let map_name = session.take_requests().into_iter().find_map(|r| match r {
        Request::Net(NetRequest::Host { description, .. }) => Some(description.map_name),
        _ => None,
    });
    assert_eq!(map_name.as_deref(), Some(b"Gimble in the Wabe".as_slice()));
}

#[test]
fn apply_game_list_matches_31_byte_wire_name_and_prefers_creating_player_id() {
    let foundation = 0xabcd;
    let long_name = b"0123456789abcdef0123456789abcdeEXTRA_TRUNCATED";
    let wire_prefix = &long_name[..31];

    let entry_with_creator = |game_id: u32, creating_player_id: u32, desc: &GameDescription| {
        let mut entry = make_game_entry(game_id, [10, 0, 0, 2], 3453, 2, desc, verb::ADD as u8);
        entry.aux.creating_player_id = creating_player_id;
        entry
    };

    let mut session = new_myth2_session(foundation, Vec::new());
    login_to_room(&mut session, 101, 7, 2, 11);
    session.metaserver_action(MetaserverAction::HostGame {
        name: Text(long_name.to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let _ = session.take_requests();
    let _ = session.drain_metaserver_requests();
    session.game_event(GameEvent::Net(NetEvent::Listening));
    let add_reqs = session.drain_metaserver_requests();
    let advertised = add_reqs
        .iter()
        .find_map(|r| match r {
            MetaserverRequest::SyncGameAdd { blob, .. } => Some(
                MetaserverGameBlob::read(&blob.to_bytes())
                    .unwrap()
                    .game_name,
            ),
            _ => None,
        })
        .expect("SyncGameAdd");
    assert_eq!(advertised.as_slice(), wire_prefix);

    let mut wire_desc = host_description(&Text(wire_prefix.to_vec()), &Text::default(), foundation);
    wire_desc.parameters.field_28 = 2;

    session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        entry_with_creator(401, 999, &wire_desc),
        entry_with_creator(402, 0, &wire_desc),
        entry_with_creator(403, 101, &wire_desc),
    ]));

    session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
    let start_reqs = session.drain_metaserver_requests();
    assert!(start_reqs.contains(&MetaserverRequest::SendGamePlayerList {
        game_id: 403,
        player_ids: vec![101],
    }));
    assert!(
        start_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SendStartGame { game_id: 403, .. }))
    );

    let mut fallback_session = new_myth2_session(foundation, Vec::new());
    login_to_room(&mut fallback_session, 101, 7, 2, 11);
    fallback_session.metaserver_action(MetaserverAction::HostGame {
        name: Text(long_name.to_vec()),
        password: Text::default(),
        port: 3453,
        autohost: false,
    });
    let _ = fallback_session.take_requests();
    let _ = fallback_session.drain_metaserver_requests();
    fallback_session.game_event(GameEvent::Net(NetEvent::Listening));
    let _ = fallback_session.drain_metaserver_requests();

    fallback_session.metaserver_wire_event(MetaserverEvent::GameList(vec![
        entry_with_creator(401, 999, &wire_desc),
        entry_with_creator(402, 0, &wire_desc),
    ]));
    fallback_session.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
    let fallback_reqs = fallback_session.drain_metaserver_requests();
    assert!(
        fallback_reqs.contains(&MetaserverRequest::SendGamePlayerList {
            game_id: 402,
            player_ids: vec![101],
        })
    );
}

#[test]
fn startup_target_enter_room_selects_requested_room_and_connect_transient_preserves_settings() {
    let mut session = new_myth2_session(0xabcd, Vec::new());
    let mut cfg = sample_config();
    cfg.settings.login = Text(b"Alric".to_vec());
    cfg.settings.save_password = true;
    cfg.settings.set_password_plaintext(b"saved-secret");
    cfg.settings.last_room = Some(1);
    let original_settings = cfg.settings.clone();
    session.set_metaserver_config(cfg);
    session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(2),
        action: MetaserverStartupAction::EnterRoomOnly,
    }));

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::ConnectTransient {
        login: Text::default(),
        password: Text::default(),
        guest: true,
        update_appearance: false,
    });

    let login_reqs = session.drain_metaserver_requests();
    assert!(
        !login_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SaveSettings(_))),
        "ConnectTransient must not emit SaveSettings: {login_reqs:?}"
    );
    assert!(
        login_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectLogin { config, .. } if config.guest))
    );
    assert_eq!(session.metaserver_settings(), Some(&original_settings));

    session.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 500,
        order_id: 0,
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(sample_rooms()));
    let room_reqs = session.drain_metaserver_requests();
    assert!(
        room_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 2)),
        "startup room_id must win over last_room: {room_reqs:?}"
    );

    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 500,
        max_players_per_room: 50,
    });
    let entered_reqs = session.drain_metaserver_requests();
    assert!(
        !entered_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::SaveSettings(_))),
        "startup room entry via ConnectTransient must not overwrite saved last_room"
    );
    assert_eq!(session.metaserver_settings(), Some(&original_settings));
    assert!(session.metaserver_startup_target().is_none());
    assert!(matches!(
        session.metaserver_screen(),
        Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(2) && r.is_guest
    ));
}

#[test]
fn startup_target_missing_locked_or_full_room_falls_back_to_working_room_with_notice() {
    let run_case = |target_room: i16, rooms: Vec<RoomInfo>, simulate_server_room_full: bool| {
        let mut session = new_myth2_session(0xabcd, Vec::new());
        session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
            room_id: Some(target_room),
            action: MetaserverStartupAction::HostGame {
                name: Text(b"Should Not Host In Fallback".to_vec()),
                password: Text::default(),
                port: 3453,
                autohost: false,
            },
        }));
        session.act(Action::Multiplayer);
        session.metaserver_action(MetaserverAction::ConnectTransient {
            login: Text::default(),
            password: Text::default(),
            guest: true,
            update_appearance: false,
        });
        let _ = session.drain_metaserver_requests();
        session.metaserver_wire_event(MetaserverEvent::LoggedIn {
            user_id: 501,
            order_id: 0,
        });
        session.metaserver_wire_event(MetaserverEvent::RoomList(rooms));
        if simulate_server_room_full {
            let initial_reqs = session.drain_metaserver_requests();
            assert!(initial_reqs.iter().any(
                |r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == target_room)
            ));
            session.metaserver_wire_event(MetaserverEvent::ServerMessage {
                code: message_code::ROOM_FULL,
                text: Vec::new(),
            });
        }
        let fallback_reqs = session.drain_metaserver_requests();
        assert!(
            fallback_reqs
                .iter()
                .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 1)),
            "expected fallback ConnectRoom(1), got {fallback_reqs:?}"
        );
        session.metaserver_wire_event(MetaserverEvent::RoomEntered {
            room_id: 1,
            user_id: 501,
            max_players_per_room: 50,
        });
        assert!(
            session.take_requests().is_empty(),
            "must not auto-host in fallback room when target room failed"
        );
        assert!(session.metaserver_startup_target().is_none());
        let Some(MetaserverScreen::Error(Some(room), err)) = session.metaserver_screen() else {
            panic!(
                "expected room-level error over fallback room, got {:?}",
                session.metaserver_screen()
            );
        };
        assert_eq!(room.active_room_id, Some(1));
        assert_eq!(err.return_to, ErrorReturn::Room);
        let msg = err.message.to_plain_utf8();
        session.metaserver_action(MetaserverAction::DismissError);
        assert!(matches!(
            session.metaserver_screen(),
            Some(MetaserverScreen::Room(r)) if r.active_room_id == Some(1)
        ));
        msg
    };

    let missing_msg = run_case(99, sample_rooms(), false);
    assert!(missing_msg.contains("99") && missing_msg.contains("unavailable"));

    let mut locked_rooms = sample_rooms();
    locked_rooms[1].room_flags |= ROOM_FLAG_LOCKED;
    let locked_msg = run_case(2, locked_rooms, false);
    assert!(locked_msg.contains("2") && locked_msg.contains("locked"));

    let full_msg = run_case(2, sample_rooms(), true);
    assert!(full_msg.contains("2") && full_msg.contains("full"));
}

#[test]
fn startup_target_survives_bad_auth_retry_and_clears_on_cancel() {
    let foundation = 0xabcd;
    let mut session = new_myth2_session(foundation, Vec::new());
    let target = MetaserverStartupTarget {
        room_id: Some(2),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: Some(777),
            game_name: Some(Text(b"Target Match".to_vec())),
        },
    };
    session.set_metaserver_startup_target(Some(target.clone()));

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::ConnectTransient {
        login: Text(b"alric".to_vec()),
        password: Text(b"wrong".to_vec()),
        guest: false,
        update_appearance: false,
    });
    let _ = session.drain_metaserver_requests();

    session.metaserver_wire_event(MetaserverEvent::ServerMessage {
        code: message_code::BAD_AUTH,
        text: Vec::new(),
    });
    let _ = session.drain_metaserver_requests();
    assert_eq!(session.metaserver_startup_target(), Some(&target));

    session.metaserver_action(MetaserverAction::DismissError);
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Player(_))
    ));
    assert_eq!(session.metaserver_startup_target(), Some(&target));

    session.metaserver_action(MetaserverAction::Connect {
        login: Text(b"alric".to_vec()),
        password: Text(b"correct".to_vec()),
        guest: false,
        save_password: true,
        update_appearance: true,
    });
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 101,
        order_id: 0,
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(sample_rooms()));
    let room_reqs = session.drain_metaserver_requests();
    assert!(
        room_reqs
            .iter()
            .any(|r| matches!(r, MetaserverRequest::ConnectRoom(t) if t.room_id == 2))
    );
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 101,
        max_players_per_room: 50,
    });
    let _ = session.drain_metaserver_requests();

    let mut desc = host_description(
        &Text(b"Renamed By Host".to_vec()),
        &Text::default(),
        foundation,
    );
    desc.parameters.field_28 = 2;
    let mut entry = make_game_entry(88, [198, 51, 100, 9], 3453, 2, &desc, verb::ADD as u8);
    entry.aux.creating_player_id = 777;
    session.metaserver_wire_event(MetaserverEvent::GameList(vec![entry]));

    assert!(session.metaserver_startup_target().is_none());
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Joining(j))
            if j.direct && j.address == Text(b"198.51.100.9:3453".to_vec())
    ));

    let mut cancel_session = new_myth2_session(foundation, Vec::new());
    cancel_session.set_metaserver_startup_target(Some(target));
    cancel_session.act(Action::Multiplayer);
    cancel_session.metaserver_action(MetaserverAction::ConnectTransient {
        login: Text::default(),
        password: Text::default(),
        guest: true,
        update_appearance: false,
    });
    cancel_session.metaserver_action(MetaserverAction::Cancel);
    assert!(cancel_session.metaserver_startup_target().is_none());
    assert!(matches!(cancel_session.screen(), Screen::MainMenu(_)));
}

#[test]
fn startup_target_host_game_launches_host_on_room_entered() {
    let mut session = new_myth2_session(0xabcd, Vec::new());
    session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(2),
        action: MetaserverStartupAction::HostGame {
            name: Text(b"Direct Bagrada Host".to_vec()),
            password: Text(b"secret".to_vec()),
            port: 3455,
            autohost: false,
        },
    }));

    session.act(Action::Multiplayer);
    session.metaserver_action(MetaserverAction::ConnectTransient {
        login: Text::default(),
        password: Text::default(),
        guest: true,
        update_appearance: false,
    });
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 202,
        order_id: 0,
    });
    session.metaserver_wire_event(MetaserverEvent::RoomList(sample_rooms()));
    let _ = session.drain_metaserver_requests();
    session.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 2,
        user_id: 202,
        max_players_per_room: 50,
    });

    assert!(session.metaserver_startup_target().is_none());
    assert!(session.active_game_is_metaserver());
    let ms_reqs = session.drain_metaserver_requests();
    assert!(
        ms_reqs.contains(&MetaserverRequest::ConfigureGameTransport {
            on_metaserver: true,
            use_greeting: false,
            autohost: false,
        })
    );
    let net_reqs = session.take_requests();
    assert!(net_reqs.iter().any(|r| matches!(
        r,
        Request::Net(NetRequest::Host { port: 3455, password, description, .. })
            if password.0 == b"secret"
                && description.parameters.field_28 == 2
                && description.game_name.starts_with(b"Direct Bagrada Host")
    )));
}

#[test]
fn startup_target_join_name_fallback_password_prompt_and_timeout() {
    let foundation = 0xabcd;

    let mut fallback_session = new_myth2_session(foundation, Vec::new());
    fallback_session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(1),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: Some(777),
            game_name: Some(Text(b"Bagrada FFA".to_vec())),
        },
    }));
    login_to_room(&mut fallback_session, 101, 0, 1, 5);

    let stranger_desc =
        host_description(&Text(b"Bagrada FFA".to_vec()), &Text::default(), foundation);
    let mut stranger_entry = make_game_entry(
        10,
        [198, 51, 100, 10],
        3453,
        1,
        &stranger_desc,
        verb::ADD as u8,
    );
    stranger_entry.aux.creating_player_id = 888;
    fallback_session.metaserver_wire_event(MetaserverEvent::GameList(vec![stranger_entry]));
    assert!(
        fallback_session.metaserver_startup_target().is_some(),
        "must not fall back by name to a known different host user_id"
    );

    let legacy_desc =
        host_description(&Text(b"bagrada ffa".to_vec()), &Text::default(), foundation);
    let mut legacy_entry = make_game_entry(
        11,
        [198, 51, 100, 11],
        3454,
        1,
        &legacy_desc,
        verb::ADD as u8,
    );
    legacy_entry.aux.creating_player_id = 0;
    fallback_session.metaserver_wire_event(MetaserverEvent::GameList(vec![legacy_entry]));
    assert!(fallback_session.metaserver_startup_target().is_none());
    assert!(matches!(
        fallback_session.screen(),
        Screen::Net(NetScreen::Joining(j))
            if j.direct && j.address == Text(b"198.51.100.11:3454".to_vec())
    ));

    let mut pw_session = new_myth2_session(foundation, Vec::new());
    pw_session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(1),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: None,
            game_name: Some(Text(b"Private Scrim".to_vec())),
        },
    }));
    login_to_room(&mut pw_session, 101, 0, 1, 5);
    let mut pw_desc = host_description(
        &Text(b"Private Scrim".to_vec()),
        &Text(b"hunter2".to_vec()),
        foundation,
    );
    pw_desc.flags |= FLAG_PASSWORD;
    let pw_entry = make_game_entry(20, [198, 51, 100, 20], 3453, 1, &pw_desc, verb::ADD as u8);
    pw_session.metaserver_wire_event(MetaserverEvent::GameList(vec![pw_entry]));
    assert!(matches!(
        pw_session.metaserver_screen(),
        Some(MetaserverScreen::PasswordPrompt(_, prompt)) if prompt.game_id == 20
    ));

    let mut timeout_session = new_myth2_session(foundation, Vec::new());
    timeout_session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(1),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: Some(999),
            game_name: Some(Text(b"Gone Match".to_vec())),
        },
    }));
    login_to_room(&mut timeout_session, 101, 0, 1, 5);
    timeout_session.metaserver_action(MetaserverAction::Tick { now_ms: 500 });
    timeout_session.metaserver_wire_event(MetaserverEvent::GameList(Vec::new()));
    timeout_session.metaserver_action(MetaserverAction::Tick {
        now_ms: 500 + STARTUP_JOIN_WAIT_MS - 1,
    });
    assert!(timeout_session.metaserver_startup_target().is_some());
    timeout_session.metaserver_action(MetaserverAction::Tick {
        now_ms: 500 + STARTUP_JOIN_WAIT_MS,
    });
    assert!(timeout_session.metaserver_startup_target().is_none());
    assert!(matches!(
        timeout_session.metaserver_screen(),
        Some(MetaserverScreen::Error(Some(_), err))
            if err.return_to == ErrorReturn::Room
                && err.message == Text(b"The requested game is no longer listed in this room.".to_vec())
    ));
}

#[test]
fn startup_target_join_supports_myth2_plugin_fetch_and_tfl_external_gor() {
    let foundation = 0xabcd;
    let mut m2_session = new_myth2_session(foundation, Vec::new());
    m2_session.set_plugin_auto_fetch(true);
    m2_session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(1),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: Some(333),
            game_name: None,
        },
    }));
    login_to_room(&mut m2_session, 101, 0, 1, 5);
    let mut mod_desc = host_description(
        &Text(b"Modded Match".to_vec()),
        &Text::default(),
        foundation,
    );
    mod_desc.plugins.0.push(Plugin {
        checksum: 0x5566_7788,
        name: b"Desert Mod".to_vec(),
        url: Vec::new(),
    });
    mod_desc.parameters.plugin_count = mod_desc.plugins.0.len() as u16;
    let mut mod_entry =
        make_game_entry(31, [198, 51, 100, 31], 3453, 1, &mod_desc, verb::ADD as u8);
    mod_entry.aux.creating_player_id = 333;
    m2_session.metaserver_wire_event(MetaserverEvent::GameList(vec![mod_entry]));
    let reqs = m2_session.take_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        Request::ResolveMissingPlugins {
            source: mandrake_session::PluginFetchSource::MetaserverRoom { game_id: 31 },
            explicit: true,
            ..
        }
    )));

    let tfl_base = [0x1111_2222, 0x3333_4444];
    let gor_checksum = 0x9999_aaaa;
    let mut tfl_session = Session::new(Catalog::default(), Progress::default());
    tfl_session.set_tfl(tfl_base);
    tfl_session.set_tfl_external_plugins(vec![mandrake_session::net::TflExternalPlugin {
        name: "FallenMod".to_owned(),
        path: std::path::PathBuf::from("tags/plugins/FallenMod.gor"),
        checksum: gor_checksum,
        tag_count: 1,
    }]);
    let mut settings = NetSettings::default();
    settings.set_name(&Text(b"Balin".to_vec()));
    settings.set_team(&Text(b"Nine".to_vec()));
    tfl_session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings,
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    tfl_session.set_metaserver_config(sample_config());
    tfl_session.set_metaserver_startup_target(Some(MetaserverStartupTarget {
        room_id: Some(1),
        action: MetaserverStartupAction::JoinGame {
            host_user_id: Some(444),
            game_name: None,
        },
    }));
    let _ = tfl_session.take_requests();
    let _ = tfl_session.drain_metaserver_requests();
    login_to_room(&mut tfl_session, 102, 0, 1, 3);
    let tfl_desc = mandrake_session::net::tfl_host_description(
        &Text(b"TFL Mod Game".to_vec()),
        &Text::default(),
        [tfl_base[0], gor_checksum],
    );
    let tfl_blob = MetaserverGameBlob::from_game_description_for_kind(
        &tfl_desc,
        1,
        mandrake_net::game_kind::GameKind::Tfl,
    );
    let tfl_raw = tfl_blob.to_bytes();
    let tfl_entry = GameListEntry {
        aux: GameAuxData {
            game_id: 41,
            creating_player_id: 444,
            host_ip: u32::from_be_bytes([198, 51, 100, 41]),
            port: 3453,
            verb: verb::ADD as u8,
            seconds_remaining: 600,
            game_data_length: tfl_raw.len() as u16,
            ..GameAuxData::default()
        },
        raw_data: tfl_raw,
    };
    tfl_session.metaserver_wire_event(MetaserverEvent::GameList(vec![tfl_entry]));
    assert!(matches!(
        tfl_session.screen(),
        Screen::Net(NetScreen::Joining(j))
            if j.direct && j.address == Text(b"198.51.100.41:3453".to_vec())
    ));
}
