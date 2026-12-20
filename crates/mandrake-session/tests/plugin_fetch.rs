mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use common::{BROKEN_PATH, catalog, text};
use mandrake_common::FourCC;
use mandrake_net::game_description::{Plugin as WirePlugin, PluginList};
use mandrake_net::metaserver::wire::{
    DEFAULT_LOGIN_PORT, GameAuxData, GameListEntry, MetaserverGameBlob, MetaserverPlayerData,
    PlayerAuxData, RoomInfo, verb,
};
use mandrake_net::player_data::PlayerData;
use mandrake_session::catalog::{Campaign, Level, ListEntry};
use mandrake_session::films::{FilmGame, FilmPlugin};
use mandrake_session::metaserver::{
    DEFAULT_METASERVER_PLUGIN, GameIncompatibility, MetaserverAction, MetaserverConfig,
    MetaserverEvent, MetaserverPlugin, MetaserverScreen, MetaserverSettings,
};
use mandrake_session::net::{
    NetEvent, NetScreen, NetSettings, Networking, Plugin, host_description,
};
use mandrake_session::plugin_fetch::{
    MissingPluginSpec, PluginFetchConfirmItem, PluginFetchEvent, PluginFetchModal,
    PluginFetchSource,
};
use mandrake_session::rules::{ENTRY_LISTED, ENTRY_SOLO};
use mandrake_session::{
    Action, FilmFile, FilmFolder, GameEvent, Progress, Request, Screen, Session, Text,
};

fn missing_film(path: &str, mesh: FourCC, missing: bool) -> FilmFile {
    FilmFile {
        path: PathBuf::from(path),
        file_name: b"MissingMod.m2rec".to_vec(),
        name: text("MissingMod"),
        game: FilmGame {
            mode: 2,
            game_type: 13,
            mesh,
            difficulty: 2,
            plugins: vec![FilmPlugin {
                name: "Desert Campaign".to_owned(),
                url: String::new(),
                checksum: 0x1122_3344,
            }],
            map_name: (!missing).then(|| text("Sand Sea")),
            plugins_missing: missing,
            plugins_present: !missing,
            ..FilmGame::default()
        },
    }
}

fn confirm_item(name: &str, checksum: u32) -> PluginFetchConfirmItem {
    PluginFetchConfirmItem {
        plugin_name: name.to_owned(),
        plugin_checksum: checksum,
        source_url: "https://tain.totalcodex.net/plugins/desert.plug".to_owned(),
        sha256: "a".repeat(64),
        size_bytes: 2048,
        archive_kind: mandrake_common::plugin_registry::ArchiveKind::Raw,
        checksum_mismatch_warning: None,
        target_filename: format!("{name}.plug"),
    }
}

#[test]
fn saved_films_find_confirm_download_and_auto_play_resume() {
    let film_path = PathBuf::from("recordings/MissingMod.m2rec");
    let folder_missing = FilmFolder {
        films: vec![missing_film(
            "recordings/MissingMod.m2rec",
            BROKEN_PATH,
            true,
        )],
        any: true,
        names: vec![text("MissingMod")],
        file_names: vec![b"MissingMod.m2rec".to_vec()],
        ..FilmFolder::default()
    };
    let folder_ready = FilmFolder {
        films: vec![missing_film(
            "recordings/MissingMod.m2rec",
            BROKEN_PATH,
            false,
        )],
        any: true,
        names: vec![text("MissingMod")],
        file_names: vec![b"MissingMod.m2rec".to_vec()],
        ..FilmFolder::default()
    };

    let mut s = Session::new(catalog(), Progress::default());
    s.set_plugin_auto_fetch(true);
    s.game_event(GameEvent::FilmsListed(folder_missing.clone()));
    s.act(Action::OpenFilms);
    s.game_event(GameEvent::FilmsListed(folder_missing));
    s.take_requests();

    s.act(Action::ViewFilm);
    let requests = s.take_requests();
    assert_eq!(requests.len(), 1);
    let Request::ResolveMissingPlugins {
        source: PluginFetchSource::Film { row: Some(0), .. },
        explicit: true,
        plugins,
    } = &requests[0]
    else {
        panic!("expected ResolveMissingPlugins from Saved Films, got {requests:?}");
    };
    assert_eq!(
        plugins,
        &vec![MissingPluginSpec {
            name: b"Desert Campaign".to_vec(),
            url: Vec::new(),
            checksum: 0x1122_3344,
        }]
    );
    assert!(matches!(
        s.plugin_fetch_modal(),
        Some(PluginFetchModal::Resolving { .. })
    ));

    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Resolved {
        source: PluginFetchSource::Film {
            row: Some(0),
            path: film_path.clone(),
        },
        explicit: true,
        items: vec![confirm_item("Desert Campaign", 0x1122_3344)],
        unavailable: Vec::new(),
        error: None,
    }));
    assert!(matches!(
        s.plugin_fetch_modal(),
        Some(PluginFetchModal::Confirm { .. })
    ));

    s.act(Action::ConfirmPluginFetch);
    let reqs = s.take_requests();
    assert!(matches!(
        reqs.as_slice(),
        [Request::StartPluginFetch {
            source: PluginFetchSource::Film { .. },
            ..
        }]
    ));
    assert!(matches!(
        s.plugin_fetch_modal(),
        Some(PluginFetchModal::Downloading { .. })
    ));

    s.refresh_plugins(
        catalog(),
        vec![Plugin {
            checksum: 0x1122_3344,
            name: b"Desert Campaign".to_vec(),
            url: Vec::new(),
        }],
    );
    s.game_event(GameEvent::FilmsListed(folder_ready));
    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Done {
        source: PluginFetchSource::Film {
            row: Some(0),
            path: film_path.clone(),
        },
        installed_plugins: vec!["Desert Campaign".to_owned()],
        error: None,
    }));
    assert!(s.plugin_fetch_modal().is_none());
    let launch_reqs = s.take_requests();
    assert!(
        launch_reqs.iter().any(
            |r| matches!(r, Request::LoadGame(start) if start.film.as_ref() == Some(&film_path))
        ),
        "expected LoadGame resume after film plugin install, got {launch_reqs:?}"
    );
}

#[test]
fn auto_fetch_off_blocks_silent_lookup_and_shows_notice_on_explicit_click() {
    let folder_missing = FilmFolder {
        films: vec![missing_film(
            "recordings/MissingMod.m2rec",
            BROKEN_PATH,
            true,
        )],
        any: true,
        names: vec![text("MissingMod")],
        file_names: vec![b"MissingMod.m2rec".to_vec()],
        ..FilmFolder::default()
    };

    let mut s = Session::new(catalog(), Progress::default());
    s.set_plugin_auto_fetch(false);
    s.game_event(GameEvent::FilmsListed(folder_missing.clone()));
    s.act(Action::OpenFilms);
    s.game_event(GameEvent::FilmsListed(folder_missing));
    s.take_requests();

    s.act(Action::FindMissingPlugins);
    assert!(
        s.take_requests()
            .iter()
            .all(|r| !matches!(r, Request::ResolveMissingPlugins { .. }))
    );
    assert!(matches!(
        s.plugin_fetch_modal(),
        Some(PluginFetchModal::Notice { .. })
    ));
    s.act(Action::DismissPluginFetchNotice);
    assert!(s.plugin_fetch_modal().is_none());
}

#[test]
fn net_missing_plugins_flow_resolves_confirms_and_resumes_lobby() {
    let mut s = Session::new(catalog(), Progress::default());
    s.set_plugin_auto_fetch(true);
    s.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings::default(),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: true,
        server: None,
    }))));
    s.act(Action::Multiplayer);
    s.act(Action::ChooseOther);
    s.act(Action::Ok);
    s.act(Action::JoinByAddress {
        address: text("127.0.0.1:3453"),
        password: Text::default(),
    });
    s.take_requests();

    let mut desc = host_description(&text("Host"), &text("Game"), 0);
    desc.plugins = PluginList(vec![WirePlugin {
        checksum: 0x5566_7788,
        name: b"Required Pack".to_vec(),
        url: Vec::new(),
    }]);
    s.game_event(GameEvent::Net(NetEvent::Joined { id: 2 }));
    let mut host = PlayerData::new(b"Host", b"HostTeam", [0; 8]);
    host.net_id = 0;
    s.game_event(GameEvent::Net(NetEvent::Player(Box::new(host))));
    s.game_event(GameEvent::Net(NetEvent::Description(Box::new(desc))));

    assert!(matches!(
        s.screen(),
        Screen::Net(NetScreen::MissingPlugins(..))
    ));
    let reqs = s.take_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        Request::ResolveMissingPlugins {
            source: PluginFetchSource::NetLobby,
            explicit: false,
            ..
        }
    )));

    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Resolved {
        source: PluginFetchSource::NetLobby,
        explicit: false,
        items: vec![confirm_item("Required Pack", 0x5566_7788)],
        unavailable: Vec::new(),
        error: None,
    }));
    assert!(matches!(
        s.plugin_fetch_modal(),
        Some(PluginFetchModal::Confirm { .. })
    ));

    // User decline/Cancel must NOT download and keeps MissingPlugins open for manual Find.
    s.act(Action::CancelPluginFetch);
    assert!(s.plugin_fetch_modal().is_none());
    assert!(s.take_requests().is_empty());
    assert!(matches!(
        s.screen(),
        Screen::Net(NetScreen::MissingPlugins(..))
    ));

    s.act(Action::FindMissingPlugins);
    assert!(s.take_requests().iter().any(|r| matches!(
        r,
        Request::ResolveMissingPlugins {
            source: PluginFetchSource::NetLobby,
            explicit: true,
            ..
        }
    )));
    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Resolved {
        source: PluginFetchSource::NetLobby,
        explicit: true,
        items: vec![confirm_item("Required Pack", 0x5566_7788)],
        unavailable: Vec::new(),
        error: None,
    }));

    s.act(Action::ConfirmPluginFetch);
    s.take_requests();

    s.refresh_plugins(
        catalog(),
        vec![Plugin {
            checksum: 0x5566_7788,
            name: b"Required Pack".to_vec(),
            url: Vec::new(),
        }],
    );
    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Done {
        source: PluginFetchSource::NetLobby,
        installed_plugins: vec!["Required Pack".to_owned()],
        error: None,
    }));
    assert!(matches!(s.screen(), Screen::Net(NetScreen::Lobby(_))));
}

#[test]
fn metaserver_missing_plugins_join_triggers_fetch_and_joins_after_hot_mount() {
    let mut s = Session::new(catalog(), Progress::default());
    s.set_plugin_auto_fetch(true);
    let mut settings = NetSettings::default();
    settings.set_name(&text("Alric"));
    s.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings,
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    let mut room_names = BTreeMap::new();
    room_names.insert(1, text("Main Room"));
    s.set_metaserver_config(MetaserverConfig {
        settings: MetaserverSettings {
            plugin: DEFAULT_METASERVER_PLUGIN.to_string(),
            ..MetaserverSettings::default()
        },
        installed_plugins: vec![MetaserverPlugin::from_host_spec(
            DEFAULT_METASERVER_PLUGIN,
            "meta.example:6321",
        )],
        active_plugin: Some(DEFAULT_METASERVER_PLUGIN.to_string()),
        default_host: "meta.example".to_string(),
        default_port: DEFAULT_LOGIN_PORT,
        room_names,
    });

    s.act(Action::Multiplayer);
    s.metaserver_action(MetaserverAction::Connect {
        login: text("alric"),
        password: text("secret"),
        guest: false,
        save_password: false,
        update_appearance: false,
    });
    let _ = s.drain_metaserver_requests();
    s.metaserver_wire_event(MetaserverEvent::LoggedIn {
        user_id: 7,
        order_id: 1,
    });
    let player_data = MetaserverPlayerData {
        name: b"Alric".to_vec(),
        ..MetaserverPlayerData::default()
    };
    s.metaserver_wire_event(MetaserverEvent::CanonicalPlayerData {
        aux: PlayerAuxData {
            player_id: 7,
            order_id: 1,
            ..PlayerAuxData::default()
        },
        data: player_data.to_bytes(),
    });
    s.metaserver_wire_event(MetaserverEvent::RoomList(vec![RoomInfo {
        room_id: 1,
        player_count: 1,
        host_ip: 0,
        port: 6322,
        game_count: 1,
        room_type: 0,
        room_flags: 0,
        unused: [0; 4],
    }]));
    let _ = s.drain_metaserver_requests();
    s.metaserver_wire_event(MetaserverEvent::RoomEntered {
        room_id: 1,
        user_id: 7,
        max_players_per_room: 50,
    });

    let mut desc = host_description(&text("Coop Night"), &Text::default(), 0);
    desc.plugins = PluginList(vec![WirePlugin {
        checksum: 0x7788_99AA,
        name: b"Mazzarin".to_vec(),
        url: Vec::new(),
    }]);
    let mut blob = MetaserverGameBlob::from_game_description(&desc, 1);
    blob.game_name = b"Coop Night".to_vec();
    blob.map_name = b"Desert".to_vec();
    let raw_data = blob.to_bytes();
    s.metaserver_wire_event(MetaserverEvent::GameList(vec![GameListEntry {
        aux: GameAuxData {
            game_id: 42,
            host_ip: u32::from_be_bytes([203, 0, 113, 10]),
            port: 3453,
            verb: verb::ADD as u8,
            game_data_length: raw_data.len() as u16,
            ..GameAuxData::default()
        },
        raw_data,
    }]));

    let ms_screen = s.metaserver_screen().expect("room open");
    let MetaserverScreen::Room(room) = ms_screen else {
        panic!("expected room");
    };
    assert!(room.auto_fetch_plugins);
    assert!(matches!(
        room.games[0].incompatible,
        Some(GameIncompatibility::MissingPlugins(_))
    ));

    s.take_requests();
    s.metaserver_action(MetaserverAction::JoinGame(42));
    let reqs = s.take_requests();
    assert!(reqs.iter().any(|r| matches!(
        r,
        Request::ResolveMissingPlugins {
            source: PluginFetchSource::MetaserverRoom { game_id: 42 },
            explicit: true,
            ..
        }
    )));

    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Resolved {
        source: PluginFetchSource::MetaserverRoom { game_id: 42 },
        explicit: true,
        items: vec![confirm_item("Mazzarin", 0x7788_99AA)],
        unavailable: Vec::new(),
        error: None,
    }));
    s.act(Action::ConfirmPluginFetch);
    s.take_requests();

    s.refresh_plugins(
        catalog(),
        vec![Plugin {
            checksum: 0x7788_99AA,
            name: b"Mazzarin".to_vec(),
            url: Vec::new(),
        }],
    );
    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Done {
        source: PluginFetchSource::MetaserverRoom { game_id: 42 },
        installed_plugins: vec!["Mazzarin".to_owned()],
        error: None,
    }));
    let join_reqs = s.take_requests();
    assert!(join_reqs.iter().any(|r| matches!(
        r,
        Request::Net(mandrake_session::net::NetRequest::Join { .. })
    )));
}

#[test]
fn refresh_plugins_updates_active_new_game_catalog() {
    let mut s = Session::new(catalog(), Progress::default());
    s.act(Action::NewGame {
        all_levels: true,
        include_secret: false,
    });
    let Screen::NewGame(before) = s.screen() else {
        panic!("expected NewGame");
    };
    let initial_campaigns = before.campaigns.len();

    let mut updated = catalog();
    let mesh = FourCC(*b"n001");
    updated.campaigns.push(Campaign {
        name: text("Fresh Plugin"),
        checksum: 99,
        plugins: vec!["Fresh Plugin".to_owned()],
        entries: vec![ListEntry {
            mesh,
            name: text("Fresh Level"),
            flags: ENTRY_SOLO | ENTRY_LISTED,
            order: 1,
            extra_flags: 0,
            plugin_checksum: 99,
        }],
    });
    updated.levels.push(Level {
        plugin_checksum: 99,
        ..Level::new(mesh)
    });

    s.refresh_plugins(
        updated,
        vec![Plugin {
            checksum: 99,
            name: b"Fresh Plugin".to_vec(),
            url: Vec::new(),
        }],
    );

    let Screen::NewGame(after) = s.screen() else {
        panic!("expected NewGame");
    };
    assert_eq!(after.campaigns.len(), initial_campaigns + 1);
    assert!(
        after
            .campaigns
            .iter()
            .any(|c| c.to_plain_utf8() == "Fresh Plugin")
    );
}

#[test]
fn refresh_plugins_preserves_selected_campaign_checksum_and_updates_menu_music() {
    let mut s = Session::new(catalog(), Progress::default());
    s.act(Action::NewGame {
        all_levels: true,
        include_secret: false,
    });
    s.act(Action::ChooseCampaign {
        index: 1,
        all_levels: true,
        include_secret: false,
    });
    let Screen::NewGame(before) = s.screen() else {
        panic!("expected NewGame");
    };
    assert_eq!(before.campaign, 1);

    let mut updated = catalog();
    let mesh = FourCC(*b"ins1");
    updated.campaigns.insert(
        1,
        Campaign {
            name: text("Inserted Before"),
            checksum: 55,
            plugins: vec!["Inserted Before".to_owned()],
            entries: vec![ListEntry {
                mesh,
                name: text("Inserted Level"),
                flags: ENTRY_SOLO | ENTRY_LISTED,
                order: 1,
                extra_flags: 0,
                plugin_checksum: 55,
            }],
        },
    );
    updated.levels.push(Level {
        plugin_checksum: 55,
        ..Level::new(mesh)
    });
    updated.menu_music.push(mandrake_session::MenuTrack {
        tag: FourCC(*b"newm"),
        weight: 10,
    });

    s.refresh_plugins(
        updated,
        vec![
            Plugin {
                checksum: 55,
                name: b"Inserted Before".to_vec(),
                url: Vec::new(),
            },
            Plugin {
                checksum: 77,
                name: b"A plugin".to_vec(),
                url: Vec::new(),
            },
        ],
    );

    let Screen::NewGame(after) = s.screen() else {
        panic!("expected NewGame");
    };
    assert_eq!(
        after.campaign, 2,
        "selected campaign should track previous checksum 77 to index 2"
    );

    s.act(Action::Cancel);
    let Screen::MainMenu(menu) = s.screen() else {
        panic!("expected MainMenu");
    };
    assert!(menu.music.iter().any(|m| m.tag == FourCC(*b"newm")));
}

#[test]
fn mac_roman_plugin_names_and_saturating_download_totals_do_not_corrupt_or_overflow() {
    let mazzarin = "Mazzarin\u{2019}s Demise";
    let mac_bytes = mandrake_rec::mac_roman::encode(mazzarin);
    assert_ne!(mac_bytes, mazzarin.as_bytes());

    let mut desc = host_description(&text("Host"), &text("Game"), 0);
    desc.plugins = PluginList(vec![WirePlugin {
        checksum: 0xDEAD_BEEF,
        name: mac_bytes.clone(),
        url: Vec::new(),
    }]);

    let listed = mandrake_session::net::game_plugins(&desc);
    assert_eq!(listed, vec![mazzarin.to_owned()]);

    let mut padded = mac_bytes.clone();
    padded.push(0);
    padded.push(0xFF);
    let installed = vec![Plugin {
        checksum: 0xDEAD_BEEF,
        name: padded,
        url: Vec::new(),
    }];
    assert!(mandrake_session::net::missing_plugins(&desc, &installed).is_empty());

    let dl = mandrake_session::net::PluginDownload {
        plugins: vec![Plugin {
            checksum: 0xDEAD_BEEF,
            name: mac_bytes,
            url: Vec::new(),
        }],
        progress: mandrake_session::net::DownloadProgress {
            index: 0,
            received: 512,
            total: 1024,
        },
    };
    assert!(dl.text().to_plain_utf8().contains(mazzarin));

    assert!(!mandrake_session::plugin_fetch::format_bytes(u64::MAX).is_empty());

    let mut s = Session::new(catalog(), Progress::default());
    s.set_plugin_auto_fetch(true);
    let mut item_a = confirm_item("Huge A", 1);
    item_a.size_bytes = u64::MAX - 10;
    let mut item_b = confirm_item("Huge B", 2);
    item_b.size_bytes = 100;
    s.game_event(GameEvent::PluginFetch(PluginFetchEvent::Resolved {
        source: PluginFetchSource::NetLobby,
        explicit: true,
        items: vec![item_a, item_b],
        unavailable: Vec::new(),
        error: None,
    }));
    s.act(Action::ConfirmPluginFetch);
    let Some(PluginFetchModal::Downloading { total_bytes, .. }) = s.plugin_fetch_modal() else {
        panic!("expected Downloading modal");
    };
    assert_eq!(*total_bytes, u64::MAX);
}
