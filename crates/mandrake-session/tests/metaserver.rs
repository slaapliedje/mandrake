use std::collections::BTreeMap;

use mandrake_net::game_description::{FLAG_PASSWORD, GameDescription, Plugin};
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, ChatPacket, DEFAULT_LOGIN_PORT, GameAuxData, GameListEntry,
    GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, HostProxyConnect, MetaserverGameBlob,
    MetaserverPlayerData, OrderMember, PlayerAuxData, PlayerInfoReply, PlayerListEntry,
    PlayerSearchEntry, RoomInfo, message_code, player_mode, verb,
};
use mandrake_net::player_data::{PlayerData, fixed};
use mandrake_session::chat_commands::{self, DotCommand, VERSION_LINE};
use mandrake_session::metaserver::{
    BUDDY_ORDER_REFRESH_INTERVAL_MS, ConnectStage, DEFAULT_METASERVER_PLUGIN, ErrorReturn,
    GAME_FLAG_CLOSED, GAME_FLAG_IN_PROGRESS, GameIncompatibility, MetaserverAction,
    MetaserverConfig, MetaserverEvent, MetaserverPlugin, MetaserverRequest, MetaserverScreen,
    MetaserverSessionEvent, MetaserverSettings, PLAYER_FLAG_ADMIN, PLAYER_FLAG_GUEST,
    PLAYER_FLAG_SPECIAL_RANK, ROOM_TYPE_RANKED, RoomChatKind, RoomTab, SPECIAL_MAX_RANK,
};
use mandrake_session::net::{
    BackLog, CODE_START, HOST_ID, Lobby, NetEvent, NetRequest, NetScreen, NetSettings, Networking,
    host_description,
};
use mandrake_session::report::PostgameReport;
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
    let mut session = Session::new(Catalog::default(), Progress::default());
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

fn login_to_room(session: &mut Session, user_id: u32, order_id: u16, room_id: i16, rank_icon: u16) {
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
            caste_icon: rank_icon,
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
    rank_icon: u16,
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
            caste_icon: rank_icon,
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
            scoring: 1,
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
    tfl.act(Action::Multiplayer);
    assert!(
        matches!(tfl.screen(), Screen::Net(NetScreen::Player(p)) if !p.metaserver),
        "TFL keeps metaserver disabled"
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
    assert!(mreqs.contains(&MetaserverRequest::SendStartGame { game_id: 777 }));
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
