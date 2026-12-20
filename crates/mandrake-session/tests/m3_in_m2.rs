use std::path::PathBuf;

use mandrake_common::FourCC;
use mandrake_m3_in_m2::{
    M3AssetSources, M3BalanceOverlay, M3BaseSource, M3MapsetCatalog, M3MapsetEntry, M3MpMapEntry,
    PATCH_SCHEMA_V, STOCK_MAPSET_NAME, VirtualPluginDescriptor, VirtualPluginKind,
};
use mandrake_session::catalog::{Campaign, Catalog, ListEntry};
use mandrake_session::films::{FilmGame, FilmPlugin, FilmTags};
use mandrake_session::m3_in_m2::{
    M3PluginMatch, M3VirtualRefusal, check_m3_film_plugins, check_m3_net_plugins,
    virtual_plugin_for_mapset,
};
use mandrake_session::net::{
    GameDescription, JoinFailure, NetEvent, NetScreen, NetSettings, Networking, PlayerData, Plugin,
    choose_map, host_description,
};
use mandrake_session::rules::ENTRY_LISTED;
use mandrake_session::{Action, GameEvent, Progress, Screen, Session, Text};
use mandrake_tag::mesh_links::CampaignTags;

fn text(s: &str) -> Text {
    Text(s.as_bytes().to_vec())
}

fn synthetic_m3_catalog(with_base: bool, with_plug: bool, with_pack: bool) -> M3MapsetCatalog {
    let mut mapsets = Vec::new();
    let stock_crc = 0x1122_3344;
    if with_base {
        mapsets.push(M3MapsetEntry {
            display_name: STOCK_MAPSET_NAME.to_owned(),
            plugin: VirtualPluginDescriptor::new(
                VirtualPluginKind::Base,
                STOCK_MAPSET_NAME,
                stock_crc,
                true,
            ),
            plugin_path: None,
            manifest: None,
            balance_path: None,
            balance: None,
            maps: vec![
                M3MpMapEntry {
                    id: FourCC(*b"10ph"),
                    name: "Pepper Heights".to_owned(),
                    subtitle: "Light vs Dark".to_owned(),
                    flags: 0x0016_0005, // Body Count (bit 0) + LMOTH (bit 2) + Trading + Veterans + Listed
                    game_types_mask: 0x0005,
                    starting_locations: 4,
                    allow_trading: true,
                    allow_veterans: true,
                    pregame_art: None,
                    overhead_map_tag: Some(FourCC(*b"eb1o")),
                    level_picture_256: Some(FourCC(*b"10ph")),
                    order: 0,
                },
                M3MpMapEntry {
                    id: FourCC(*b"60tr"),
                    name: "The Ramparts".to_owned(),
                    subtitle: String::new(),
                    flags: 0x0010_0201, // Body Count + Flag Rally, no trading, no veterans
                    game_types_mask: 0x0201,
                    starting_locations: 2,
                    allow_trading: false,
                    allow_veterans: false,
                    pregame_art: None,
                    overhead_map_tag: Some(FourCC(*b"60oh")),
                    level_picture_256: None,
                    order: 1,
                },
            ],
        });
    }
    if with_plug {
        mapsets.push(M3MapsetEntry {
            display_name: "Myth III: Custom Ridge".to_owned(),
            plugin: VirtualPluginDescriptor::new(
                VirtualPluginKind::Plugin,
                "Custom Ridge",
                0x5566_7788,
                true,
            ),
            plugin_path: Some(PathBuf::from("m3_maps/custom_ridge.tag")),
            manifest: None,
            balance_path: None,
            balance: None,
            maps: vec![M3MpMapEntry {
                id: FourCC(*b"99cr"),
                name: "Custom Ridge".to_owned(),
                subtitle: String::new(),
                flags: 0x0016_0001,
                game_types_mask: 0x0001,
                starting_locations: 2,
                allow_trading: true,
                allow_veterans: true,
                pregame_art: None,
                overhead_map_tag: None,
                level_picture_256: None,
                order: 0,
            }],
        });
    }
    if with_pack {
        mapsets.push(M3MapsetEntry {
            display_name: "Myth III: Open Arena".to_owned(),
            plugin: VirtualPluginDescriptor::new(
                VirtualPluginKind::Pack,
                "Open Arena",
                0x99aa_bbcc,
                false,
            ),
            plugin_path: Some(PathBuf::from("m3_maps/open_arena.tag")),
            manifest: None,
            balance_path: None,
            balance: None,
            maps: vec![M3MpMapEntry {
                id: FourCC(*b"88oa"),
                name: "Open Arena".to_owned(),
                subtitle: String::new(),
                flags: 0x0012_0001,
                game_types_mask: 0x0001,
                starting_locations: 2,
                allow_trading: true,
                allow_veterans: false,
                pregame_art: None,
                overhead_map_tag: None,
                level_picture_256: None,
                order: 0,
            }],
        });
    }
    M3MapsetCatalog {
        sources: M3AssetSources {
            base: with_base.then(|| M3BaseSource::CompactImport {
                path: PathBuf::from("myth3_mp_base.tag"),
            }),
            plugins: Vec::new(),
            balances: Vec::new(),
        },
        stock_mp_content_crc: with_base.then_some(stock_crc),
        mapsets,
    }
}

fn base_m2_catalog() -> Catalog {
    let m2_plugin_checksum = 0x1234_5678i32;
    Catalog {
        net_mapsets: vec![
            Campaign {
                name: text("Myth II: Soulblighter"),
                checksum: -1,
                plugins: Vec::new(),
                entries: vec![ListEntry {
                    mesh: FourCC(*b"85gi"),
                    name: text("Gimble in the Wabe"),
                    flags: ENTRY_LISTED | 0x0005,
                    order: 0,
                    extra_flags: 0,
                    plugin_checksum: -1,
                }],
            },
            Campaign {
                name: text("M2 Tagset Pack"),
                checksum: m2_plugin_checksum,
                plugins: vec!["M2 Tagset Pack".to_owned()],
                entries: vec![ListEntry {
                    mesh: FourCC(*b"m2p1"),
                    name: text("M2 Plugin Map"),
                    flags: ENTRY_LISTED | 0x0001,
                    order: 0,
                    extra_flags: 0,
                    plugin_checksum: m2_plugin_checksum,
                }],
            },
        ],
        net_max_teams: vec![
            ((-1, FourCC(*b"85gi")), 6),
            ((m2_plugin_checksum, FourCC(*b"m2p1")), 4),
        ],
        ..Catalog::default()
    }
}

fn enable_networking(session: &mut Session) {
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings {
            name: text("Tester"),
            team: text("Wolves"),
            ..NetSettings::default()
        },
        plugins: vec![Plugin {
            checksum: 0x1234_5678,
            name: b"M2 Tagset Pack".to_vec(),
            url: Vec::new(),
        }],
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.take_requests();
}

fn host_and_open_options(session: &mut Session) {
    session.act(Action::Multiplayer);
    session.act(Action::ChooseOther);
    session.act(Action::Ok);
    session.act(Action::HostGame {
        name: text("M3 Room"),
        password: Text::default(),
        port: 3453,
    });
    session.game_event(GameEvent::Net(NetEvent::Listening));
    session.act(Action::OpenOptions);
    session.take_requests();
}

fn join_with_description(session: &mut Session, description: GameDescription) {
    session.act(Action::Multiplayer);
    session.act(Action::ChooseOther);
    session.act(Action::Ok);
    session.act(Action::JoinByAddress {
        address: text("127.0.0.1:3453"),
        password: Text::default(),
    });
    session.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
    let mut host = PlayerData::new(b"Host", b"HostTeam", [0; 8]);
    host.net_id = 0;
    session.game_event(GameEvent::Net(NetEvent::Player(Box::new(host))));
    session.game_event(GameEvent::Net(NetEvent::Description(Box::new(description))));
}

#[test]
fn virtual_mapsets_invisible_when_disabled_and_present_when_enabled() {
    let m3_cat = synthetic_m3_catalog(true, true, true);

    let mut disabled = Session::new(base_m2_catalog(), Progress::default());
    enable_networking(&mut disabled);
    host_and_open_options(&mut disabled);
    let Screen::Net(NetScreen::GameOptions(opts_off)) = disabled.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(opts_off.mapsets.len(), 2);
    assert!(
        opts_off
            .mapsets
            .iter()
            .all(|m| !m.name.to_plain_utf8().starts_with("Myth III")),
        "disabled feature must expose zero M3 virtual mapsets"
    );

    let mut enabled = Session::new(base_m2_catalog(), Progress::default());
    enabled.set_m3_in_m2(true, Some(m3_cat));
    enable_networking(&mut enabled);
    host_and_open_options(&mut enabled);
    let Screen::Net(NetScreen::GameOptions(opts_on)) = enabled.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(opts_on.mapsets.len(), 5);
    assert_eq!(opts_on.mapsets[2].name.to_plain_utf8(), STOCK_MAPSET_NAME);
    assert_eq!(opts_on.mapsets[2].maps.len(), 2);
    assert_eq!(opts_on.mapsets[2].maps[0].mesh, FourCC(*b"10ph"));
    assert_eq!(opts_on.mapsets[2].maps[0].max_teams, 4);
    assert_eq!(opts_on.mapsets[2].maps[0].flags & 0xffff, 0x0005);
    assert_ne!(opts_on.mapsets[2].maps[0].flags & 0x20000, 0);
    assert_ne!(opts_on.mapsets[2].maps[0].flags & 0x40000, 0);
    assert_eq!(opts_on.mapsets[2].maps[1].mesh, FourCC(*b"60tr"));
    assert_eq!(opts_on.mapsets[2].maps[1].max_teams, 2);
    assert_eq!(opts_on.mapsets[2].maps[1].flags & 0x20000, 0);
    assert_eq!(opts_on.mapsets[2].maps[1].flags & 0x40000, 0);
    assert_eq!(opts_on.mapsets[2].plugins.len(), 1);
    assert_eq!(
        opts_on.mapsets[2].plugins[0].url,
        format!("mandrake://myth3/base/v{PATCH_SCHEMA_V}").into_bytes()
    );
    assert_eq!(
        opts_on.mapsets[3].name.to_plain_utf8(),
        "Myth III: Custom Ridge"
    );
    assert_eq!(
        opts_on.mapsets[3].plugins[0].url,
        format!("mandrake://myth3/plug/v{PATCH_SCHEMA_V}").into_bytes()
    );
    assert_eq!(
        opts_on.mapsets[4].name.to_plain_utf8(),
        "Myth III: Open Arena"
    );
    assert_eq!(
        opts_on.mapsets[4].plugins[0].url,
        format!("mandrake://myth3/pack/v{PATCH_SCHEMA_V}").into_bytes()
    );
}

#[test]
fn choose_map_on_m3_mapset_attaches_virtual_plugin_and_clears_m2_plugins() {
    let m3_cat = synthetic_m3_catalog(true, false, false);
    let mut session = Session::new(base_m2_catalog(), Progress::default());
    session.set_m3_in_m2(true, Some(m3_cat));
    enable_networking(&mut session);
    host_and_open_options(&mut session);

    let Screen::Net(NetScreen::GameOptions(opts)) = session.screen() else {
        panic!("expected GameOptions");
    };
    let mut desc = opts.description.clone();
    // Start with a conflicting Myth II plugin selected.
    choose_map(&mut desc, &opts.mapsets[1], &opts.mapsets[1].maps[0]);
    assert!(desc.plugins.0.iter().any(|p| p.name == b"M2 Tagset Pack"));

    // Selecting an M3 virtual mapset replaces Myth II plugins with the virtual plugin.
    let m3_mapset = &opts.mapsets[2];
    let pepper = &m3_mapset.maps[0];
    choose_map(&mut desc, m3_mapset, pepper);

    assert_eq!(desc.parameters.mesh, *b"10ph");
    assert_eq!(desc.map_name, b"Pepper Heights");
    assert!(
        !desc.plugins.0.iter().any(|p| p.name == b"M2 Tagset Pack"),
        "conflicting Myth II plugins must be deselected in v1"
    );
    let virtual_plugin = desc
        .plugins
        .0
        .iter()
        .find(|p| p.url == format!("mandrake://myth3/base/v{PATCH_SCHEMA_V}").into_bytes())
        .expect("M3 virtual plugin attached");
    assert_eq!(virtual_plugin.name, STOCK_MAPSET_NAME.as_bytes());
    assert_eq!(virtual_plugin.checksum, m3_mapset.plugins[0].checksum);
}

#[test]
fn join_refusal_cases_produce_exact_notices() {
    let host_cat = synthetic_m3_catalog(true, true, true);
    let base_vp = virtual_plugin_for_mapset(&host_cat.mapsets[0]);
    let plug_vp = virtual_plugin_for_mapset(&host_cat.mapsets[1]);
    let pack_vp = virtual_plugin_for_mapset(&host_cat.mapsets[2]);

    let make_desc = |vp: Plugin, mesh: [u8; 4]| {
        let mut d = host_description(&text("Host"), &Text::default(), 0);
        d.parameters.mesh = mesh;
        d.plugins.0.push(vp);
        d.parameters.plugin_count = d.plugins.0.len() as u16;
        d
    };

    // 1. Feature OFF
    {
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        enable_networking(&mut s);
        join_with_description(&mut s, make_desc(base_vp.clone(), *b"10ph"));
        let Screen::Net(NetScreen::JoinFailed(failed)) = s.screen() else {
            panic!("expected JoinFailed when feature is OFF");
        };
        assert_eq!(failed.reason, JoinFailure::InvalidGame);
        let msg = failed.text.to_plain_utf8();
        assert!(msg.contains("Enable 'Myth III maps in Myth II'"));
        assert!(msg.contains("m3_maps_in_myth2 = true"));
    }

    // 2. Feature ON, M3 base data missing
    {
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        // Only a self-contained pack installed, no M3 base data.
        s.set_m3_in_m2(true, Some(synthetic_m3_catalog(false, false, true)));
        enable_networking(&mut s);
        join_with_description(&mut s, make_desc(base_vp.clone(), *b"10ph"));
        let Screen::Net(NetScreen::JoinFailed(failed)) = s.screen() else {
            panic!("expected JoinFailed when M3 base data is missing");
        };
        assert_eq!(failed.reason, JoinFailure::InvalidGame);
        let msg = failed.text.to_plain_utf8();
        assert!(msg.contains("Myth III data was not found"));
        assert!(msg.contains("[game] myth3_data"));

        // But joining a self-contained pack with no M3 base data succeeds cleanly!
        let mut s_pack = Session::new(base_m2_catalog(), Progress::default());
        s_pack.set_m3_in_m2(true, Some(synthetic_m3_catalog(false, false, true)));
        enable_networking(&mut s_pack);
        join_with_description(&mut s_pack, make_desc(pack_vp.clone(), *b"88oa"));
        assert!(
            matches!(s_pack.screen(), Screen::Net(NetScreen::Lobby(_))),
            "self-contained pack must join with zero M3 base data"
        );
    }

    // 3. Checksum / version mismatch
    {
        let mut wrong_vp = base_vp.clone();
        wrong_vp.checksum ^= 0x00ff_00ff;
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        s.set_m3_in_m2(true, Some(synthetic_m3_catalog(true, false, false)));
        enable_networking(&mut s);
        join_with_description(&mut s, make_desc(wrong_vp, *b"10ph"));
        let Screen::Net(NetScreen::JoinFailed(failed)) = s.screen() else {
            panic!("expected JoinFailed on checksum mismatch");
        };
        let msg = failed.text.to_plain_utf8();
        assert!(msg.contains("does not match the host's Myth III mapset"));
        assert!(msg.contains(STOCK_MAPSET_NAME));
    }

    // 4. Missing custom M3 .tag plugin
    {
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        s.set_m3_in_m2(true, Some(synthetic_m3_catalog(true, false, false)));
        enable_networking(&mut s);
        join_with_description(&mut s, make_desc(plug_vp.clone(), *b"99cr"));
        let Screen::Net(NetScreen::JoinFailed(failed)) = s.screen() else {
            panic!("expected JoinFailed on missing custom M3 plugin");
        };
        let msg = failed.text.to_plain_utf8();
        assert!(msg.contains("You do not have the required Myth III map plugin"));
        assert!(msg.contains("M3: Custom Ridge"));
    }

    // 5. Mid-lobby host switches to M3 map when joiner has feature OFF -> LobbyFailed
    {
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        enable_networking(&mut s);
        let normal_desc = host_description(&text("Host"), &Text::default(), 0);
        join_with_description(&mut s, normal_desc);
        assert!(matches!(s.screen(), Screen::Net(NetScreen::Lobby(_))));
        s.game_event(GameEvent::Net(NetEvent::Description(Box::new(make_desc(
            base_vp, *b"10ph",
        )))));
        let Screen::Net(NetScreen::LobbyFailed(_, failed)) = s.screen() else {
            panic!("expected LobbyFailed when host switches to M3 map for disabled joiner");
        };
        assert!(
            failed
                .text
                .to_plain_utf8()
                .contains("Enable 'Myth III maps in Myth II'")
        );
    }

    // 6. Matching peer enters lobby cleanly with 0 missing plugins
    {
        let mut s = Session::new(base_m2_catalog(), Progress::default());
        s.set_m3_in_m2(true, Some(host_cat));
        enable_networking(&mut s);
        join_with_description(&mut s, make_desc(plug_vp, *b"99cr"));
        assert!(matches!(s.screen(), Screen::Net(NetScreen::Lobby(_))));
    }
}

#[test]
fn check_m3_plugin_helpers_direct_classification() {
    let cat = synthetic_m3_catalog(true, false, true);
    let pack = &cat.mapsets[1];
    let pack_plugin = virtual_plugin_for_mapset(pack);

    assert_eq!(
        check_m3_net_plugins(std::slice::from_ref(&pack_plugin), true, Some(&cat)),
        Ok(M3PluginMatch::Matched(pack))
    );
    assert_eq!(
        check_m3_net_plugins(&[pack_plugin], false, Some(&cat)),
        Err(M3VirtualRefusal::Disabled)
    );
    assert_eq!(
        check_m3_film_plugins(&[], false, None),
        Ok(M3PluginMatch::NotM3)
    );
}

#[test]
fn missing_m3_pack_triggers_ours_downloads_then_enters_lobby_on_refresh() {
    let host_cat = synthetic_m3_catalog(false, false, true);
    let pack = &host_cat.mapsets[0];
    let mut pack_desc = host_description(&text("Community Pack Game"), &Text::default(), 0);
    pack_desc.parameters.mesh = FourCC(*b"88oa").0;
    pack_desc.plugins.0.push(virtual_plugin_for_mapset(pack));
    pack_desc.parameters.plugin_count = pack_desc.plugins.0.len() as u16;

    let mut session = Session::new(base_m2_catalog(), Progress::default());
    session.set_m3_in_m2(true, Some(synthetic_m3_catalog(false, false, false)));
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings {
            name: text("Tester"),
            team: text("Wolves"),
            ..NetSettings::default()
        },
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: true,
        server: None,
    }))));
    session.take_requests();

    session.act(Action::Multiplayer);
    session.act(Action::ChooseOther);
    session.act(Action::Ok);
    session.act(Action::JoinByAddress {
        address: text("127.0.0.1:3453"),
        password: Text::default(),
    });
    session.take_requests();

    session.game_event(GameEvent::Net(NetEvent::DownloadsFrom(text(
        "http://{host}:8080/plugins/",
    ))));
    session.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
    let mut host = PlayerData::new(b"Host", b"HostTeam", [0; 8]);
    host.net_id = 0;
    session.game_event(GameEvent::Net(NetEvent::Player(Box::new(host))));
    session.game_event(GameEvent::Net(NetEvent::Description(Box::new(pack_desc))));
    let reqs = session.take_requests();

    assert!(
        reqs.iter().any(|r| matches!(
            r,
            mandrake_session::Request::Net(mandrake_session::net::NetRequest::DownloadPlugins {
                plugins,
                ..
            }) if plugins.len() == 1 && plugins[0].checksum == pack.plugin.checksum
        )),
        "expected DownloadPlugins request for missing M3 pack, got {reqs:?}"
    );
    assert!(matches!(
        session.screen(),
        Screen::Net(NetScreen::Downloading(..))
    ));

    // Simulate client saving pack into m3_maps/, refreshing M3 catalog, and finishing download.
    session.set_m3_in_m2(true, Some(host_cat));
    session.game_event(GameEvent::Net(NetEvent::Plugins(Vec::new())));
    session.game_event(GameEvent::Net(NetEvent::DownloadDone(None)));
    assert!(matches!(session.screen(), Screen::Net(NetScreen::Lobby(_))));
}

#[test]
fn balance_overlay_virtual_mapset_ngp_download_mismatch_and_film() {
    let mut host_cat = synthetic_m3_catalog(true, false, false);
    let overlay = M3BalanceOverlay::from_toml(
        r#"
schema = 1
name = "Ladder Balance"
target = "base"

[maps.10ph]
allow_trading = false
allow_veterans = false
game_types_mask = 0x0001
"#,
    )
    .unwrap();
    let bal_entry = host_cat
        .register_balance_overlay(overlay, Some(PathBuf::from("m3_maps/ladder.m3m2.toml")))
        .expect("register balance overlay")
        .clone();
    assert_eq!(bal_entry.plugin.kind, VirtualPluginKind::Balance);
    assert_eq!(
        bal_entry.plugin.url,
        format!("mandrake://myth3/bal/v{PATCH_SCHEMA_V}")
    );

    // 1. !ngp shows the balance mapset with overridden map flags.
    let mut host_session = Session::new(base_m2_catalog(), Progress::default());
    host_session.set_m3_in_m2(true, Some(host_cat.clone()));
    enable_networking(&mut host_session);
    host_and_open_options(&mut host_session);
    let Screen::Net(NetScreen::GameOptions(opts)) = host_session.screen() else {
        panic!("expected GameOptions");
    };
    let bal_mapset = opts
        .mapsets
        .iter()
        .find(|m| m.name.to_plain_utf8() == "Myth III: Ladder Balance")
        .expect("balance mapset in !ngp");
    let map = bal_mapset
        .maps
        .iter()
        .find(|m| m.mesh == FourCC(*b"10ph"))
        .unwrap();
    assert_eq!(map.flags & 0xffff, 0x0001);
    assert_eq!(map.flags & 0x20000, 0);
    assert_eq!(map.flags & 0x40000, 0);

    // 2. Joiner missing the .m3m2.toml triggers Ours::Downloads and joins cleanly after refresh.
    let bal_vp = virtual_plugin_for_mapset(&bal_entry);
    let mut bal_desc = host_description(&text("Balanced Room"), &Text::default(), 0);
    bal_desc.parameters.mesh = *b"10ph";
    bal_desc.plugins.0.push(bal_vp.clone());
    bal_desc.parameters.plugin_count = bal_desc.plugins.0.len() as u16;

    let mut joiner = Session::new(base_m2_catalog(), Progress::default());
    joiner.set_m3_in_m2(true, Some(synthetic_m3_catalog(true, false, false)));
    joiner.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: NetSettings {
            name: text("Joiner"),
            team: text("Wolves"),
            ..NetSettings::default()
        },
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: true,
        server: None,
    }))));
    joiner.take_requests();
    joiner.act(Action::Multiplayer);
    joiner.act(Action::ChooseOther);
    joiner.act(Action::Ok);
    joiner.act(Action::JoinByAddress {
        address: text("127.0.0.1:3453"),
        password: Text::default(),
    });
    joiner.take_requests();
    joiner.game_event(GameEvent::Net(NetEvent::DownloadsFrom(text(
        "http://{host}:8080/plugins/",
    ))));
    joiner.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
    let mut host_player = PlayerData::new(b"Host", b"HostTeam", [0; 8]);
    host_player.net_id = 0;
    joiner.game_event(GameEvent::Net(NetEvent::Player(Box::new(host_player))));
    joiner.game_event(GameEvent::Net(NetEvent::Description(Box::new(
        bal_desc.clone(),
    ))));
    let reqs = joiner.take_requests();
    assert!(
        reqs.iter().any(|r| matches!(
            r,
            mandrake_session::Request::Net(mandrake_session::net::NetRequest::DownloadPlugins {
                plugins,
                ..
            }) if plugins.len() == 1 && plugins[0].checksum == bal_entry.plugin.checksum
        )),
        "expected DownloadPlugins for missing balance pack, got {reqs:?}"
    );
    joiner.set_m3_in_m2(true, Some(host_cat.clone()));
    joiner.game_event(GameEvent::Net(NetEvent::Plugins(Vec::new())));
    joiner.game_event(GameEvent::Net(NetEvent::DownloadDone(None)));
    assert!(matches!(joiner.screen(), Screen::Net(NetScreen::Lobby(_))));

    // 3. Joiner with modified same-name balance pack is refused as checksum mismatch.
    let mut modified_cat = synthetic_m3_catalog(true, false, false);
    let modified_ov = M3BalanceOverlay::from_toml(
        r#"
schema = 1
name = "Ladder Balance"
target = "base"

[maps.10ph]
allow_trading = true
"#,
    )
    .unwrap();
    modified_cat.register_balance_overlay(modified_ov, None);
    assert_eq!(
        check_m3_net_plugins(&[bal_vp], true, Some(&modified_cat)),
        Err(M3VirtualRefusal::VersionOrChecksumMismatch {
            name: bal_entry.plugin.name.clone()
        })
    );

    // 4. Film header referencing mandrake://myth3/bal/v1 resolves cleanly when installed.
    let mut film_game = FilmGame {
        mesh: FourCC(*b"10ph"),
        plugins: vec![FilmPlugin {
            name: bal_entry.plugin.name.clone(),
            url: bal_entry.plugin.url.clone(),
            checksum: bal_entry.plugin.checksum as i32,
        }],
        ..FilmGame::default()
    };
    let empty_tags = CampaignTags::from_files(Vec::new(), Vec::new());
    let film_tags = FilmTags::new(&empty_tags);
    film_tags.look_up_with_m3(&mut film_game, true, Some(&host_cat));
    assert!(film_game.plugins_present);
    assert!(!film_game.plugins_missing);
    assert_eq!(
        film_game
            .map_name
            .as_ref()
            .map(Text::to_plain_utf8)
            .as_deref(),
        Some("Pepper Heights")
    );
}
