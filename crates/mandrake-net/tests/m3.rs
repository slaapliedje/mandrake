use std::collections::BTreeMap;

use mandrake_common::game_options;
use mandrake_net::endpoint::{Event, Host, HostEvent, HostOptions, Joiner};
use mandrake_net::game_description::{
    FLAG_PASSWORD, GameDescription, GameParameters, PARAMETERS_SIZE, Plugin, PluginList,
};
use mandrake_net::game_kind::{GameKind, M3_COMMANDS, M3_GAMEPLAY_VERSION, TFL_GAMEPLAY_VERSION};
use mandrake_net::lobby::{
    BarrierKind, ChatTo, FLAG_NO_TEAM_CHANGE, InvalidGame, check, check_as, check_as_with_checksum,
};
use mandrake_net::m3::{self, DataMismatch, M3_HOST_OBSERVER};
use mandrake_net::ours::{Ours, SERVER_MARK};
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_net::wire::{Body, Command, Frame, Message, Splitter, TO_ALL, TO_HOST};
use mandrake_rec::m3::{
    M3_WIRE_ALLY, M3_WIRE_CHAT, M3_WIRE_DETACH, M3_WIRE_DROP_PLAYER, M3_WIRE_OBJECT_ACTIVATION,
    M3_WIRE_PRESET_SELECTION, M3_WIRE_RENAME, M3_WIRE_ROTATION, M3_WIRE_SKETCH,
    M3_WIRE_SYNC_FORMATION, M3_WIRE_UNIT_ADJUSTMENT, M3Recording, encode_m3_ally_payload,
    encode_m3_chat_payload, encode_m3_detach_payload, encode_m3_preset_selection_payload,
    encode_m3_sketch_payload, encode_m3_sync_formation_payload, encode_m3_unit_adjustment_payload,
};

const M3_FOUNDATION: u32 = 0x1a2b_3c4d;

fn m3_parameters(options: u32) -> GameParameters {
    let mut p = GameParameters::read(&[0; PARAMETERS_SIZE]);
    p.mode = 1;
    p.game_type = 0;
    p.options = options;
    p.time_limit = 18_000;
    p.mesh = *b"20ca";
    p.difficulty = 2;
    p.max_players = 8;
    p.field_16 = 2;
    p.seed = 0x0012_3456;
    p.planning_time = 900;
    p
}

fn m3_description(options: u32, plugins: PluginList, password: bool) -> GameDescription {
    m3::description(
        &m3_parameters(options),
        M3_FOUNDATION,
        plugins,
        b"Myth III Game",
        b"Cairns",
        password,
    )
}

fn myth2_description() -> GameDescription {
    let mut p = GameParameters::read(&[0; PARAMETERS_SIZE]);
    p.mode = 1;
    p.game_type = 2;
    p.max_players = 16;
    p.mesh = *b"85gi";
    p.version = 0x889;
    p.build = 0x1d7;
    GameDescription {
        parameters: p,
        plugins: PluginList::default(),
        foundation_checksum: 0,
        field_230: 0,
        flags: 0,
        player_count: 1,
        game_name: b"Myth II Game".to_vec(),
        map_name: Vec::new(),
    }
}

fn tfl_description() -> GameDescription {
    let mut p = GameParameters::read(&[0; PARAMETERS_SIZE]);
    p.mode = 1;
    p.game_type = 0;
    p.max_players = 16;
    p.mesh = *b"58cm";
    p.version = TFL_GAMEPLAY_VERSION;
    mandrake_net::tfl::description(&p, [0x1111_2222, u32::MAX], b"TFL Game", b"Map", false)
}

fn request(name: &[u8], rank: i16) -> JoinRequest {
    let mut player = PlayerData::new(name, b"Team", [0; 8]);
    player.appearance.rank = rank;
    JoinRequest {
        name: name.to_vec(),
        password: Vec::new(),
        player,
    }
}

struct Game {
    host: Host,
    joiners: Vec<(u8, Joiner)>,
    seen: BTreeMap<u8, Vec<Event>>,
    wire: BTreeMap<u8, Vec<Message>>,
    splitters: BTreeMap<u8, Splitter>,
}

impl Game {
    fn new(description: GameDescription, host_req: JoinRequest) -> Game {
        let mut g = Game {
            host: Host::new(
                HostOptions {
                    player: host_req,
                    password: Vec::new(),
                    description,
                },
                0xa635,
                0,
            ),
            joiners: Vec::new(),
            seen: BTreeMap::new(),
            wire: BTreeMap::new(),
            splitters: BTreeMap::new(),
        };
        g.pump(0);
        assert_eq!(g.host.local().local_id(), Some(0));
        g
    }

    fn connect(&mut self, kind: GameKind, name: &[u8], rank: i16, now: u64) -> u8 {
        let id = self.host.accept().unwrap();
        let j = Joiner::new_as(kind, request(name, rank), 0x1000 + u16::from(id), now);
        self.joiners.push((id, j));
        id
    }

    fn joiner(&mut self, id: u8) -> &mut Joiner {
        &mut self.joiners.iter_mut().find(|(i, _)| *i == id).unwrap().1
    }

    fn pump(&mut self, now: u64) -> Vec<HostEvent> {
        for (id, j) in &mut self.joiners {
            self.host.receive(*id, &j.take_outgoing());
        }
        let local = self.host.poll(now);
        let host_events = self.host.take_events();
        self.seen.entry(0).or_default().extend(local);
        for (id, j) in &mut self.joiners {
            let bytes = self.host.take_outgoing(*id);
            let s = self
                .splitters
                .entry(*id)
                .or_insert_with(Splitter::with_greeting);
            s.push(&bytes);
            let wire = self.wire.entry(*id).or_default();
            while let Some(f) = s.next_frame().unwrap() {
                if let Frame::Message(m) = f {
                    wire.push(Message::decode(&m).unwrap());
                }
            }
            j.receive(&bytes);
            let events = j.poll(now);
            self.seen.entry(*id).or_default().extend(events);
        }
        host_events
    }

    fn start(&mut self, seed: u32, now: u64) {
        let ids: Vec<u8> = self.joiners.iter().map(|(i, _)| *i).collect();
        for id in &ids {
            assert!(self.joiner(*id).set_ready(true));
        }
        self.pump(now);
        self.host.start(seed);
        self.host.begin_barrier(BarrierKind::Start);
        self.pump(now);
        for id in &ids {
            assert!(self.joiner(*id).loaded());
        }
        assert!(self.host.local_mut().loaded());
        self.pump(now);
        self.pump(now);
        assert!(self.host.server().is_running());
    }

    fn heard(&self, id: u8) -> Vec<Command> {
        self.seen
            .get(&id)
            .into_iter()
            .flatten()
            .flat_map(|e| match e {
                Event::Commands { commands, .. } => commands.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn wired(&self, id: u8) -> Vec<Command> {
        self.wire
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|m| match &m.body {
                Body::Command(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn clear(&mut self) {
        self.seen.clear();
        self.wire.clear();
    }
}

#[test]
fn m3_codes_marker_and_planning_mask() {
    assert_eq!(M3_GAMEPLAY_VERSION, u32::from_be_bytes(*b"M331"));
    assert!(!mandrake_net::lobby::VERSION_RANGE.contains(&M3_GAMEPLAY_VERSION));
    assert_eq!(GameKind::Myth3.name(), "Myth III");
    assert_eq!(GameKind::Myth3.switch(), "myth3");
    assert_eq!(M3_HOST_OBSERVER, game_options::HOST_OBSERVER);
    assert_eq!(M3_HOST_OBSERVER, 0x10000);

    let c = GameKind::Myth3.commands();
    assert_eq!(c, M3_COMMANDS);
    assert_eq!(
        (c.null, c.sync, c.drop_player, c.chat, c.unit_adjustment),
        (0, 1, 10, 11, 13)
    );
    assert_eq!((c.forced_end, c.pause, c.game_speed), (None, None, None));
    assert_eq!(c.highest, 17);
    assert_eq!(c.planning_blocked_mask, 0x27c);
    assert!(c.has(17) && !c.has(18));

    for kind in 0..=17u8 {
        let expected_blocked = matches!(kind, 2 | 3 | 4 | 5 | 6 | 9);
        assert_eq!(
            c.blocked_during_planning(kind),
            expected_blocked,
            "planning mask for command {kind}"
        );
    }
}

#[test]
fn m3_description_check_data_and_plugins() {
    let plugins = PluginList(vec![Plugin {
        checksum: 0xabcd_ef01,
        name: b"M3Arena".to_vec(),
        url: b"https://example.invalid/m3arena".to_vec(),
    }]);
    let d = m3_description(
        game_options::TEAMS | game_options::UNIT_TRADING,
        plugins.clone(),
        true,
    );
    assert_eq!(GameKind::of(&d), GameKind::Myth3);
    assert_eq!(d.parameters.plugin_count, 1);
    assert_eq!(d.plugins, plugins);
    assert_eq!(d.foundation_checksum, M3_FOUNDATION);
    assert_eq!(d.flags, FLAG_PASSWORD);

    let body = d.to_bytes();
    assert_eq!(&body[0x24..0x28], b"M331");
    assert_eq!(body[0x22c..0x230], M3_FOUNDATION.to_be_bytes());
    assert_eq!(GameDescription::read(&body).unwrap(), d);

    assert_eq!(m3::check_data(&d, M3_FOUNDATION), Ok(()));
    assert_eq!(
        m3::check_data(&d, 0x9999_8888),
        Err(DataMismatch {
            host: M3_FOUNDATION,
            ours: 0x9999_8888,
        })
    );
    assert_eq!(check_as(GameKind::Myth3, &d), Ok(()));
    assert_eq!(
        check_as_with_checksum(GameKind::Myth3, &d, Some(M3_FOUNDATION)),
        Ok(())
    );
    assert_eq!(
        check_as_with_checksum(GameKind::Myth3, &d, Some(0x1111_1111)),
        Err(InvalidGame::FoundationChecksum {
            expected: 0x1111_1111,
            actual: M3_FOUNDATION,
        })
    );
}

#[test]
fn m3_other_game_separation_against_myth2_and_tfl() {
    let mut g = Game::new(
        m3_description(game_options::TEAMS, PluginList::default(), false),
        request(b"M3Host", 0),
    );
    let m3_id = g.connect(GameKind::Myth3, b"M3Joiner", 0, 0);
    let m2_id = g.connect(GameKind::Myth2, b"M2Joiner", 0, 0);
    let tfl_id = g.connect(GameKind::Tfl, b"TflJoiner", 0, 0);
    g.pump(10);
    g.pump(20);

    assert_eq!(g.joiner(m3_id).description_check(), Some(Ok(())));
    assert_eq!(
        g.joiner(m2_id).description_check(),
        Some(Err(InvalidGame::OtherGame(GameKind::Myth3)))
    );
    assert_eq!(
        g.joiner(tfl_id).description_check(),
        Some(Err(InvalidGame::OtherGame(GameKind::Myth3)))
    );
    assert_eq!(
        check(g.joiner(m3_id).description().unwrap()),
        Err(InvalidGame::Version(M3_GAMEPLAY_VERSION))
    );

    let mut m2_game = Game::new(myth2_description(), request(b"M2Host", 0));
    let m3_on_m2 = m2_game.connect(GameKind::Myth3, b"M3Guest", 0, 0);
    m2_game.pump(10);
    m2_game.pump(20);
    assert_eq!(
        m2_game.joiner(m3_on_m2).description_check(),
        Some(Err(InvalidGame::OtherGame(GameKind::Myth2)))
    );

    let mut tfl_game = Game::new(tfl_description(), request(b"TflHost", 0));
    let m3_on_tfl = tfl_game.connect(GameKind::Myth3, b"M3Guest", 0, 0);
    tfl_game.pump(10);
    tfl_game.pump(20);
    assert_eq!(
        tfl_game.joiner(m3_on_tfl).description_check(),
        Some(Err(InvalidGame::OtherGame(GameKind::Tfl)))
    );

    // Zero version at +0x24 must not be rewritten to Myth3.
    let mut zero = m3_description(0, PluginList::default(), false);
    zero.parameters.version = 0;
    let m = Message::new(TO_ALL, 0, zero.to_body());
    let decoded = GameDescription::from_body(&GameKind::Myth3.decoded(m).body).unwrap();
    assert_eq!(
        check_as(GameKind::Myth3, &decoded),
        Err(InvalidGame::OtherGame(GameKind::Myth2))
    );
}

#[test]
fn m3_host_join_lobby_chat_commands_and_net_id_mapping() {
    let mut g = Game::new(
        m3_description(
            game_options::TEAMS | game_options::UNIT_TRADING | game_options::ALLIANCES,
            PluginList::default(),
            false,
        ),
        request(b"Host", -1),
    );
    assert_eq!(g.host.kind(), GameKind::Myth3);
    assert_eq!(g.host.local().kind(), GameKind::Myth3);

    let a = g.connect(GameKind::Myth3, b"Alpha", 5, 0);
    let b = g.connect(GameKind::Myth3, b"Beta", 1, 0);
    g.pump(10);
    g.pump(20);

    // Lobby chat preserves 0xf3 and cuts at NUL without shifting.
    assert!(g.joiner(a).chat(ChatTo::All, b"hi\xf3all\0tail"));
    g.pump(30);
    g.pump(40);
    let line = g.seen[&b]
        .iter()
        .find_map(|e| match e {
            Event::Chat { chat, .. } => Some(chat.text.clone()),
            _ => None,
        })
        .expect("lobby chat delivered");
    assert_eq!(line, b"hi\xf3all");

    let preview = g
        .host
        .m3_start_preview(0x00ab_cdef)
        .unwrap()
        .expect("m3 preview");
    g.start(0x00ab_cdef, 1_000);

    // Ranks: Alpha (5, id 1), Beta (1, id 2), Host (-1, id 0).
    assert_eq!(g.joiner(a).game_players(), [1, 2, 0]);
    assert_eq!(g.joiner(b).game_players(), [1, 2, 0]);
    assert_eq!(g.host.local().game_players(), [1, 2, 0]);

    let host_hdr = g.host.local().m3_new_game().unwrap().unwrap();
    let alpha_hdr = g.joiner(a).m3_new_game().unwrap().unwrap();
    let beta_hdr = g.joiner(b).m3_new_game().unwrap().unwrap();
    assert_eq!(host_hdr, preview);
    assert_eq!(host_hdr.mode, 1);
    assert_eq!(host_hdr.initial_seed, 0x00ab_cdef);
    assert_eq!(host_hdr.planning_time, 900);
    assert_eq!(host_hdr.team_size, 2);
    assert_eq!(
        (
            host_hdr.local_player,
            alpha_hdr.local_player,
            beta_hdr.local_player
        ),
        (2, 0, 1)
    );
    let film_bytes = M3Recording {
        header: alpha_hdr.clone(),
        tick_commands: Vec::new(),
    }
    .to_bytes()
    .unwrap();
    let reparsed = M3Recording::from_bytes(&film_bytes).unwrap();
    assert_eq!(reparsed.header.players, alpha_hdr.players);
    assert_eq!(reparsed.header.local_player, 0);

    g.clear();
    assert!(g.joiner(a).send_command(
        M3_WIRE_UNIT_ADJUSTMENT,
        encode_m3_unit_adjustment_payload(0, &[3, 1]),
    ));
    assert!(
        g.joiner(b)
            .send_command(M3_WIRE_CHAT, encode_m3_chat_payload(0, "ready"),)
    );
    assert!(
        g.joiner(a)
            .send_command(M3_WIRE_ALLY, encode_m3_ally_payload(0, 1),)
    );
    assert!(g.joiner(b).send_command(
        M3_WIRE_SKETCH,
        encode_m3_sketch_payload(1, &[0x1020, 0x3040]),
    ));
    assert!(g.host.local_mut().send_command(
        M3_WIRE_PRESET_SELECTION,
        encode_m3_preset_selection_payload(1, &[10, 11]),
    ));
    // Unsupported Myth II commands above 17 are blocked on Joiner::send_command.
    for disallowed in [18u8, 0x15, 0x17, 0x18] {
        assert!(
            !g.joiner(a).send_command(disallowed, vec![0; 4]),
            "command {disallowed} should be rejected"
        );
    }

    g.pump(1_050);
    g.pump(1_060);

    // Wire carries net IDs: Host=0, Alpha=1, Beta=2.
    let wired: Vec<(u8, u8)> = g
        .wired(a)
        .iter()
        .filter(|c| c.kind != 0)
        .map(|c| (c.kind, c.player))
        .collect();
    assert_eq!(
        wired,
        vec![
            (M3_WIRE_PRESET_SELECTION, 0),
            (M3_WIRE_UNIT_ADJUSTMENT, 1),
            (M3_WIRE_ALLY, 1),
            (M3_WIRE_CHAT, 2),
            (M3_WIRE_SKETCH, 2),
        ]
    );

    // Every peer receives mapped sorted player indices: Alpha=0, Beta=1, Host=2.
    for id in [0, a, b] {
        let heard: Vec<(u8, u8)> = g.heard(id).iter().map(|c| (c.kind, c.player)).collect();
        assert_eq!(
            heard,
            vec![
                (M3_WIRE_PRESET_SELECTION, 2),
                (M3_WIRE_UNIT_ADJUSTMENT, 0),
                (M3_WIRE_ALLY, 0),
                (M3_WIRE_CHAT, 1),
                (M3_WIRE_SKETCH, 1),
            ],
            "peer {id}"
        );
    }

    // Heartbeat fires after 101 ms of silence.
    g.clear();
    g.pump(1_150);
    assert!(g.wired(a).is_empty());
    g.pump(1_151);
    assert_eq!(
        g.wired(a)
            .iter()
            .map(|c| (c.kind, c.player))
            .collect::<Vec<_>>(),
        vec![(0, 0xff)]
    );
}

#[test]
fn m3_drop_player_is_10_and_maps_dropped_net_id_to_index() {
    let mut g = Game::new(
        m3_description(game_options::TEAMS, PluginList::default(), false),
        request(b"Host", 0),
    );
    let a = g.connect(GameKind::Myth3, b"Alpha", 5, 0);
    let b = g.connect(GameKind::Myth3, b"Beta", 1, 0);
    g.pump(10);
    g.start(0x55, 1_000);
    // Order: Alpha (id 1 -> idx 0), Beta (id 2 -> idx 1), Host (id 0 -> idx 2).
    assert_eq!(g.joiner(a).game_players(), [1, 2, 0]);

    g.clear();
    g.host.connection_lost(b);
    g.joiners.retain(|(i, _)| *i != b);
    g.pump(1_200);
    g.pump(1_210);

    let wire_drop = g
        .wired(a)
        .into_iter()
        .find(|c| c.kind != 0)
        .expect("DROP_PLAYER on wire");
    assert_eq!(wire_drop.kind, M3_WIRE_DROP_PLAYER);
    assert_eq!(wire_drop.player, b);
    assert!(wire_drop.payload.is_empty());

    let heard: Vec<(u8, u8)> = g.heard(a).iter().map(|c| (c.kind, c.player)).collect();
    assert_eq!(heard, vec![(M3_WIRE_DROP_PLAYER, 1)]);
}

#[test]
fn m3_host_observer_and_dedicated_command_validation() {
    let mut host_req = request(b"Server", -1);
    host_req.player.field_22 = SERVER_MARK;
    let desc = m3_description(
        M3_HOST_OBSERVER | game_options::TEAMS | game_options::UNIT_TRADING,
        PluginList::default(),
        false,
    );
    let mut g = Game::new(desc, host_req);
    assert!(g.host.is_dedicated());
    let own = g.host.topology().joined().find(|p| p.id == 0).unwrap();
    assert_ne!(own.data.flags & FLAG_NO_TEAM_CHANGE, 0);

    let a = g.connect(GameKind::Myth3, b"Alpha", 0, 0);
    let b = g.connect(GameKind::Myth3, b"Beta", 0, 0);
    g.pump(10);
    g.pump(20);
    assert!(g.joiner(a).server_is_ours());
    assert!(g.joiner(b).server_is_ours());
    assert!(!g.host.server_hidden_from(a));
    assert!(!g.host.server_hidden_from(b));

    // Spoofed broadcast from client is not relayed on dedicated server.
    let spoof = GameKind::Myth3
        .encode(&Message::new(
            TO_ALL,
            a,
            Body::Ours(Ours::Downloads(b"http://evil.invalid/".to_vec())),
        ))
        .unwrap();
    g.host.receive(a, &spoof);
    let events = g.pump(30);
    assert!(events.contains(&HostEvent::NotRelayed {
        from: a,
        to: TO_ALL,
        kind: mandrake_net::ours::kind::DOWNLOADS,
    }));

    g.start(0x99, 1_000);
    let hdr = g.joiner(a).m3_new_game().unwrap().unwrap();
    assert_eq!(hdr.players.len(), 3);
    let server_slot = hdr.players.iter().find(|p| p.net_id == 0).unwrap();
    assert!(server_slot.is_observer());
    assert!(hdr.players.iter().filter(|p| !p.is_observer()).count() == 2);

    let send_raw =
        |g: &mut Game, from: u8, kind: u8, payload: Vec<u8>, now: u64| -> Vec<HostEvent> {
            let bytes = Message::new(
                TO_HOST,
                from,
                Body::Command(Command {
                    kind,
                    player: 0xff,
                    tick: 0,
                    payload,
                }),
            )
            .encode()
            .unwrap();
            g.host.receive(from, &bytes);
            let mut ev = g.pump(now);
            ev.extend(g.pump(now + 1));
            ev
        };

    let bad_cmds: Vec<(u8, Vec<u8>)> = vec![
        (0, vec![]),
        (1, vec![0; 12]),
        (M3_WIRE_DROP_PLAYER, vec![]),
        (18, vec![0; 4]),
        (2, vec![0; 4]),
        (M3_WIRE_OBJECT_ACTIVATION, vec![0; 8]),
        (M3_WIRE_RENAME, vec![0, 1, 0, 10, b'A']),
        (M3_WIRE_ROTATION, vec![0; 12]),
        (M3_WIRE_CHAT, vec![0]),
        (M3_WIRE_DETACH, encode_m3_detach_payload(0, 5, &[1])), // target >= 3 sim players
        (M3_WIRE_UNIT_ADJUSTMENT, vec![0; 2]),
        (M3_WIRE_PRESET_SELECTION, vec![0; 2]),
        (M3_WIRE_ALLY, vec![0; 6]),
        (M3_WIRE_SKETCH, vec![0; 2]),
        (M3_WIRE_SYNC_FORMATION, vec![0; 40]), // invalid zero fields
    ];
    for (i, (k, p)) in bad_cmds.into_iter().enumerate() {
        let ev = send_raw(&mut g, a, k, p, 2_000 + i as u64 * 10);
        assert!(
            ev.contains(&HostEvent::CommandRefused { from: a, kind: k }),
            "bad Myth III command {k} should be refused"
        );
    }

    let form_fields = [
        4, 0x280, 8, 0x280, 4, 0x400, 4, 0x400, 0x280, 0x300, 0x180, 0x600, 0x300, 0x4000, 0x5555,
        0x100, 0x200, 0x200, 0x300, 0,
    ];
    let mut rot_valid = vec![0u8; 12];
    rot_valid.extend_from_slice(&1i16.to_be_bytes());
    rot_valid.extend_from_slice(&10u16.to_be_bytes());
    let mut rename_valid = vec![0, 10, 0, 4];
    rename_valid.extend_from_slice(b"Hero");
    let valid_cmds: Vec<(u8, Vec<u8>)> = vec![
        (2, vec![0, 0, 0, 0, 0, 0]),
        (M3_WIRE_OBJECT_ACTIVATION, vec![0; 10]),
        (M3_WIRE_RENAME, rename_valid),
        (M3_WIRE_ROTATION, rot_valid),
        (M3_WIRE_CHAT, encode_m3_chat_payload(0, "hello")),
        (M3_WIRE_DETACH, encode_m3_detach_payload(0, 1, &[10])),
        (
            M3_WIRE_UNIT_ADJUSTMENT,
            encode_m3_unit_adjustment_payload(0, &[2, 3]),
        ),
        (
            M3_WIRE_PRESET_SELECTION,
            encode_m3_preset_selection_payload(1, &[10]),
        ),
        (M3_WIRE_ALLY, encode_m3_ally_payload(0, 1)),
        (M3_WIRE_SKETCH, encode_m3_sketch_payload(1, &[0x1234])),
        (
            M3_WIRE_SYNC_FORMATION,
            encode_m3_sync_formation_payload(&form_fields),
        ),
    ];
    for (i, (k, p)) in valid_cmds.into_iter().enumerate() {
        let ev = send_raw(&mut g, a, k, p, 3_000 + i as u64 * 300);
        assert!(
            !ev.iter()
                .any(|e| matches!(e, HostEvent::CommandRefused { .. })),
            "valid Myth III command {k} should pass"
        );
    }

    // Observer client (joining with FLAG_NO_TEAM_CHANGE) cannot send UNIT_ADJUSTMENT.
    let mut obs_req = request(b"ObsClient", -1);
    obs_req.player.flags = FLAG_NO_TEAM_CHANGE;
    let mut g2 = Game::new(
        m3_description(
            M3_HOST_OBSERVER | game_options::UNIT_TRADING,
            PluginList::default(),
            false,
        ),
        {
            let mut h = request(b"Server", -1);
            h.player.field_22 = SERVER_MARK;
            h
        },
    );
    let obs_id = g2.host.accept().unwrap();
    let obs_j = Joiner::new_as(GameKind::Myth3, obs_req, 0x1010, 0);
    g2.joiners.push((obs_id, obs_j));
    let p_id = g2.connect(GameKind::Myth3, b"Player", 0, 0);
    g2.pump(10);
    g2.pump(20);
    g2.start(0x77, 1_000);
    let ev = send_raw(
        &mut g2,
        obs_id,
        M3_WIRE_UNIT_ADJUSTMENT,
        encode_m3_unit_adjustment_payload(0, &[1]),
        2_000,
    );
    assert!(ev.contains(&HostEvent::CommandRefused {
        from: obs_id,
        kind: M3_WIRE_UNIT_ADJUSTMENT,
    }));
    let ev_player = send_raw(
        &mut g2,
        p_id,
        M3_WIRE_UNIT_ADJUSTMENT,
        encode_m3_unit_adjustment_payload(0, &[1]),
        2_100,
    );
    assert!(
        !ev_player
            .iter()
            .any(|e| matches!(e, HostEvent::CommandRefused { .. }))
    );
}

#[test]
fn m3_player_index_mapping_edge_cases() {
    let order = [3, 1, -1];
    assert_eq!(m3::player_index(&order, 3), 0);
    assert_eq!(m3::player_index(&order, 1), 1);
    assert_eq!(m3::player_index(&order, 0xff), 0xff);
    assert_eq!(m3::player_index(&order, 7), 7);
    assert_eq!(m3::player_index(&[], 2), 2);
}
