mod common;

use common::net_pipe::{ADDRESS, NetPipe, settings};
use common::{catalog, report, text};
use mandrake_common::FourCC;
use mandrake_net::endpoint::{Event, Host, HostOptions, Joiner};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::{BarrierKind, code};
use mandrake_net::player_data::{JoinRequest, until_nul};
use mandrake_session::net::{
    DataChecksums, JoinFailure, NetEvent, NetGameStart, NetRequest, NetScreen, Networking,
};
use mandrake_session::{Action, GameEvent, Overlay, Progress, Request, Screen, Session};

const DATA: DataChecksums = [0x1357_9bdf, 0x22cb_50e1];

struct Peer {
    session: Session,
    joiner: Option<Joiner>,
    id: Option<u8>,
    answer: bool,
    load_pending: bool,
    starts: Vec<NetGameStart>,
    requests: Vec<Request>,
}

#[derive(Default)]
struct Pipe {
    peers: Vec<Peer>,
    host: Option<(usize, Host)>,
    barriers: (bool, bool),
    now: u64,
}

impl NetPipe for Pipe {
    fn session(&self, peer: usize) -> &Session {
        &self.peers[peer].session
    }

    fn session_mut(&mut self, peer: usize) -> &mut Session {
        &mut self.peers[peer].session
    }

    fn pump(&mut self) {
        for _ in 0..100 {
            let mut moved = false;
            for i in 0..self.peers.len() {
                let requests = self.peers[i].session.take_requests();
                for r in requests {
                    moved = true;
                    self.peers[i].requests.push(r.clone());
                    self.perform(i, r);
                }
                if std::mem::take(&mut self.peers[i].load_pending) {
                    moved = true;
                    self.peers[i].session.game_event(GameEvent::Loaded);
                }
            }
            self.now += 10;
            let mut events: Vec<(usize, Vec<Event>)> = Vec::new();
            if let Some((hp, host)) = self.host.as_mut() {
                for p in self.peers.iter_mut() {
                    if let (Some(id), Some(j)) = (p.id, p.joiner.as_mut()) {
                        host.receive(id, &j.take_outgoing());
                    }
                }
                events.push((*hp, host.poll(self.now)));
                host.take_events();
                for (i, p) in self.peers.iter_mut().enumerate() {
                    if let (Some(id), Some(j)) = (p.id, p.joiner.as_mut()) {
                        j.receive(&host.take_outgoing(id));
                        events.push((i, j.poll(self.now)));
                    }
                }
            }
            for (i, list) in events {
                for e in list.iter().filter_map(NetEvent::from_endpoint) {
                    moved = true;
                    self.peers[i].session.game_event(GameEvent::Net(e));
                }
            }
            for i in 0..self.peers.len() {
                if self.peers[i].answer && self.joiner(i).is_some_and(|j| j.loaded()) {
                    self.peers[i].answer = false;
                    moved = true;
                }
            }
            if !moved {
                return;
            }
        }
        panic!("the pipe never went quiet");
    }
}

impl Pipe {
    fn add(&mut self, name: &str, kind: GameKind, data: DataChecksums) -> usize {
        let mut session = Session::new(catalog(), Progress::default());
        if kind == GameKind::Tfl {
            session.set_tfl(data);
        }
        assert_eq!(session.game_kind(), kind);
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings: settings(name),
            plugins: Vec::new(),
            foundation_checksum: 0,
            allow_downloads: false,
            server: None,
        }))));
        self.peers.push(Peer {
            session,
            joiner: None,
            id: None,
            answer: false,
            load_pending: false,
            starts: Vec::new(),
            requests: Vec::new(),
        });
        self.peers.len() - 1
    }

    fn is_host(&self, peer: usize) -> bool {
        self.host.as_ref().is_some_and(|(p, _)| *p == peer)
    }

    fn joiner(&mut self, peer: usize) -> Option<&mut Joiner> {
        if self.is_host(peer) {
            return self.host.as_mut().map(|(_, h)| h.local_mut());
        }
        self.peers[peer].joiner.as_mut()
    }

    fn perform(&mut self, peer: usize, request: Request) {
        let Request::Net(request) = request else {
            if let Request::LoadGame(game) = request {
                self.peers[peer]
                    .starts
                    .push(game.net.expect("a network game"));
                self.peers[peer].load_pending = true;
            }
            return;
        };
        match request {
            NetRequest::Host {
                password,
                player,
                description,
                ..
            } => {
                let options = HostOptions {
                    player: JoinRequest {
                        name: until_nul(&player.appearance.name).to_vec(),
                        password: Vec::new(),
                        player: *player,
                    },
                    password: password.0,
                    description: *description,
                };
                self.host = Some((peer, Host::new(options, 0xa635, self.now)));
                self.barriers = (false, false);
                self.peers[peer]
                    .session
                    .game_event(GameEvent::Net(NetEvent::Listening));
            }
            NetRequest::Join { address, request } => {
                assert_eq!(address, text(ADDRESS));
                let (_, host) = self.host.as_mut().expect("a host to join");
                let id = host.accept().expect("room");
                let kind = self.peers[peer].session.game_kind();
                self.peers[peer].joiner = Some(Joiner::new_as(kind, *request, 0x1000, self.now));
                self.peers[peer].id = Some(id);
            }
            NetRequest::Ready(ready) => {
                assert!(self.joiner(peer).unwrap().set_ready(ready));
            }
            NetRequest::Description(d) => self.host_mut().set_description(*d),
            NetRequest::Options(d) => self.host_mut().set_options(*d),
            NetRequest::Start { vets } => {
                let host = self.host_mut();
                host.set_after_game(vets.is_some());
                host.set_vets(vets);
                host.start(0x0091_a6a8);
                self.barriers = (false, false);
            }
            NetRequest::Restart => self.host_mut().configure(code::START, 0),
            NetRequest::Loaded => {
                if self.is_host(peer) && !self.barriers.0 {
                    self.barriers.0 = true;
                    self.host_mut().begin_barrier(BarrierKind::Start);
                }
                self.peers[peer].answer = true;
            }
            NetRequest::MapOver => {
                if self.is_host(peer) && !self.barriers.1 {
                    self.barriers.1 = true;
                    self.host_mut().begin_barrier(BarrierKind::End);
                }
                self.peers[peer].answer = true;
            }
            NetRequest::Leave => {
                if let Some(id) = self.peers[peer].id.take()
                    && let Some((_, host)) = self.host.as_mut()
                {
                    host.connection_lost(id);
                }
                self.peers[peer].joiner = None;
            }
            NetRequest::ForceEnd(_) | NetRequest::TradeUnits(_) => {
                panic!("not in this test: {request:?}")
            }
            _ => {}
        }
    }

    fn host_mut(&mut self) -> &mut Host {
        &mut self.host.as_mut().expect("hosting").1
    }
}

fn join_failed_text(pipe: &Pipe, peer: usize) -> (JoinFailure, String) {
    match pipe.net(peer) {
        NetScreen::JoinFailed(f) => (
            f.reason.clone(),
            String::from_utf8_lossy(&f.text.0).into_owned(),
        ),
        other => panic!("not jogf: {other:?}"),
    }
}

#[test]
fn a_tfl_host_and_joiner_play_to_endi_and_restart_on_the_next_map() {
    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Tfl, DATA);
    let j = pipe.add("Joiner", GameKind::Tfl, DATA);
    pipe.host(h, "");
    let NetScreen::Lobby(lobby) = pipe.net(h) else {
        unreachable!()
    };
    assert_eq!(GameKind::of(&lobby.description), GameKind::Tfl);
    assert_eq!(mandrake_net::tfl::film_checksums(&lobby.description), DATA);
    assert_eq!(lobby.description.parameters.mesh, *b"58cm");
    pipe.join(j, "");
    let NetScreen::Lobby(lobby) = pipe.net(j) else {
        panic!("the joiner's lobby: {:?}", pipe.net(j));
    };
    assert_eq!(lobby.players.len(), 2);

    pipe.act(j, Action::SetReady(true));
    let NetScreen::Lobby(lobby) = pipe.net(h) else {
        unreachable!()
    };
    assert!(lobby.can_start);
    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h) && pipe.playing(j));
    for (peer, local) in [(h, 0), (j, 1)] {
        let start = pipe.peers[peer].starts.last().unwrap().clone();
        assert_eq!(start.kind, GameKind::Tfl);
        assert!(start.new_game_data.0.is_empty(), "no Myth II new-game data");
        let tfl = start.tfl.expect("TFL's new-game data");
        assert_eq!(tfl.parameters.mode, 1);
        assert_eq!(tfl.parameters.seed, 0x0091_a6a8);
        assert_eq!(tfl.parameters.field_20, [0; 8], "no marker in the film");
        assert_eq!(tfl.players.len(), 2);
        assert_eq!(tfl.local_player, local);
        let theirs = pipe.joiner(peer).unwrap().tfl_new_game().unwrap().unwrap();
        assert_eq!(tfl, theirs, "peer {peer}");
        assert!(pipe.peers[peer].requests.contains(&Request::BeginPlay));
    }

    pipe.peers[h].requests.clear();
    pipe.act(h, Action::OpenPause);
    let Screen::Playing {
        overlay: Some(Overlay::Paused(paused)),
    } = pipe.peers[h].session.screen()
    else {
        panic!("no pause dialog");
    };
    let network = paused.network.expect("a network game's items");
    assert!(network.originator);
    assert!(!network.rehost_items && !network.can_rehost);
    pipe.act(h, Action::LastSavedGame);
    pipe.act(h, Action::RestartLevel);
    pipe.act(h, Action::Resume);
    assert!(
        !pipe.peers[h].requests.iter().any(|r| matches!(
            r,
            Request::SetPaused(_) | Request::Net(NetRequest::ForceEnd(_))
        )),
        "{:?}",
        pipe.peers[h].requests
    );
    let codes = GameKind::Tfl.commands();
    assert_eq!(
        (codes.pause, codes.game_speed, codes.forced_end),
        (None, None, None)
    );

    let next = FourCC(*b"02bt");
    for peer in [h, j] {
        pipe.event(peer, GameEvent::Net(NetEvent::NextMap(next)));
    }
    for peer in [j, h] {
        pipe.event(
            peer,
            GameEvent::MapOver {
                report: report(1),
                veterans: Vec::new(),
            },
        );
    }
    for peer in [h, j] {
        let NetScreen::Postgame(p, lobby) = pipe.net(peer) else {
            panic!("peer {peer}: {:?}", pipe.net(peer));
        };
        assert_eq!(p.can_restart, peer == h);
        assert_eq!(lobby.chat.lines().count(), 0, "peer {peer}");
    }
    pipe.act(j, Action::RestartNetGame);
    assert!(
        matches!(pipe.net(j), NetScreen::Postgame(..)),
        "the host's alone"
    );
    pipe.act(h, Action::RestartNetGame);
    for peer in [h, j] {
        let NetScreen::Lobby(lobby) = pipe.net(peer) else {
            panic!("peer {peer}: {:?}", pipe.net(peer));
        };
        assert_eq!(lobby.description.parameters.mesh, next.0, "peer {peer}");
    }
    pipe.act(j, Action::SetReady(true));
    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h) && pipe.playing(j));
    for peer in [h, j] {
        let tfl = pipe.peers[peer].starts.last().unwrap().tfl.clone().unwrap();
        assert_eq!(tfl.parameters.mesh, next);
    }
}

#[test]
fn the_other_games_description_fails_the_join_with_the_reason() {
    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Tfl, DATA);
    let m = pipe.add("Myth II", GameKind::Myth2, DATA);
    pipe.host(h, "");
    pipe.join(m, "");
    let (reason, text) = join_failed_text(&pipe, m);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        text,
        "This is a TFL game: start the client with --game tfl.\r"
    );

    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Myth2, DATA);
    let t = pipe.add("TFL", GameKind::Tfl, DATA);
    pipe.host(h, "");
    pipe.join(t, "");
    let (reason, text) = join_failed_text(&pipe, t);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        text,
        "This is a Myth II game: start the client with --game myth2.\r"
    );
}

#[test]
fn other_tfl_data_fails_the_join() {
    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Tfl, DATA);
    let a = pipe.add("Other archives", GameKind::Tfl, [7, DATA[1]]);
    let p = pipe.add(
        "No plugin",
        GameKind::Tfl,
        [DATA[0], mandrake_net::tfl::NO_PLUGIN],
    );
    let same = pipe.add("Same", GameKind::Tfl, DATA);
    pipe.host(h, "");
    pipe.join(a, "");
    let (reason, text) = join_failed_text(&pipe, a);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        text,
        "The host's TFL data differs from ours (checksum 13579bdf, ours 00000007).\r"
    );
    pipe.join(p, "");
    let (_, text) = join_failed_text(&pipe, p);
    assert_eq!(
        text,
        "The host's TFL plays another plugin (checksum 22cb50e1, ours ffffffff).\r"
    );
    pipe.join(same, "");
    assert!(matches!(pipe.net(same), NetScreen::Lobby(_)));
}

#[test]
fn a_myth_ii_game_keeps_its_pause_and_forced_end() {
    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Myth2, DATA);
    let j = pipe.add("Joiner", GameKind::Myth2, DATA);
    pipe.host(h, "");
    pipe.join(j, "");
    pipe.act(j, Action::SetReady(true));
    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h));
    let start = pipe.peers[h].starts.last().unwrap();
    assert_eq!((start.kind, start.tfl.is_none()), (GameKind::Myth2, true));
    assert_eq!(
        start.new_game_data.0.len(),
        mandrake_rec::writer::NEW_GAME_DATA_SIZE
    );
    pipe.peers[h].requests.clear();
    pipe.act(h, Action::OpenPause);
    let Screen::Playing {
        overlay: Some(Overlay::Paused(paused)),
    } = pipe.peers[h].session.screen()
    else {
        panic!("no pause dialog");
    };
    let network = paused.network.unwrap();
    assert!(network.rehost_items && network.can_rehost);
    assert!(pipe.peers[h].requests.contains(&Request::SetPaused(true)));
    pipe.peers[h].session.act(Action::LastSavedGame);
    let requests = pipe.peers[h].session.take_requests();
    assert!(requests.contains(&Request::Net(NetRequest::ForceEnd(2))));
}

#[test]
fn tfl_external_plugin_switching_and_joiner_auto_switch() {
    use mandrake_session::net::{TFL_NO_PLUGIN_LABEL, TflExternalPlugin};
    use std::path::PathBuf;

    let alpha_checksum = 0xaaaa_1111;
    let beta_checksum = 0xbbbb_2222;
    let gamma_checksum = 0xcccc_3333;
    let mk = |name: &str, checksum: u32| TflExternalPlugin {
        path: PathBuf::from(format!("tags/plugins/{name}.gor")),
        name: name.to_owned(),
        checksum,
        tag_count: 1,
    };

    let mut pipe = Pipe::default();
    let h = pipe.add("Host", GameKind::Tfl, DATA);
    let j1 = pipe.add("JoinerWithPlugins", GameKind::Tfl, DATA);
    let j2 = pipe.add("JoinerWithoutPlugins", GameKind::Tfl, DATA);
    pipe.peers[h].session.set_tfl_external_plugins(vec![
        mk("Alpha Mod", alpha_checksum),
        mk("Beta Mod", beta_checksum),
        mk("Gamma OnlyHost", gamma_checksum),
    ]);
    pipe.peers[j1].session.set_tfl_external_plugins(vec![
        mk("Alpha Mod", alpha_checksum),
        mk("Beta Mod", beta_checksum),
    ]);

    pipe.host(h, "");
    pipe.act(h, Action::OpenOptions);
    let NetScreen::GameOptions(options) = pipe.net(h) else {
        panic!("expected GameOptions");
    };
    let names: Vec<(&[u8], u32)> = options
        .tfl_plugins()
        .iter()
        .map(|p| (p.name.as_slice(), p.checksum))
        .collect();
    assert_eq!(
        names,
        [
            (TFL_NO_PLUGIN_LABEL, DATA[1]),
            (&b"Alpha Mod"[..], alpha_checksum),
            (&b"Beta Mod"[..], beta_checksum),
            (&b"Gamma OnlyHost"[..], gamma_checksum),
        ]
    );

    pipe.act(h, Action::SelectTflPlugin(beta_checksum));
    assert_eq!(pipe.peers[h].session.tfl_data()[1], beta_checksum);
    pipe.act(h, Action::Cancel);
    assert_eq!(pipe.peers[h].session.tfl_data()[1], DATA[1]);

    pipe.act(h, Action::OpenOptions);
    pipe.act(h, Action::SelectTflPlugin(alpha_checksum));
    pipe.act(h, Action::Ok);
    assert!(
        pipe.peers[h]
            .requests
            .contains(&Request::Net(NetRequest::SwitchTflPlugin(alpha_checksum)))
    );

    pipe.join(j1, "");
    assert!(
        matches!(pipe.net(j1), NetScreen::Lobby(_)),
        "joiner with Alpha Mod should auto-switch into lobby: {:?}",
        pipe.net(j1)
    );
    assert_eq!(pipe.peers[j1].session.tfl_data()[1], alpha_checksum);
    assert!(
        pipe.peers[j1]
            .requests
            .contains(&Request::Net(NetRequest::SwitchTflPlugin(alpha_checksum)))
    );

    pipe.join(j2, "");
    let (reason, text) = join_failed_text(&pipe, j2);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert!(
        text.contains("aaaa1111"),
        "expected missing plugin checksum in notice: {text}"
    );

    pipe.act(h, Action::OpenOptions);
    pipe.act(h, Action::SelectTflPlugin(beta_checksum));
    pipe.act(h, Action::Ok);
    assert!(matches!(pipe.net(j1), NetScreen::Lobby(_)));
    assert_eq!(pipe.peers[j1].session.tfl_data()[1], beta_checksum);

    pipe.act(h, Action::OpenOptions);
    pipe.act(h, Action::SelectTflPlugin(gamma_checksum));
    pipe.act(h, Action::Ok);
    match pipe.net(j1) {
        NetScreen::LobbyFailed(_, failed) => {
            assert_eq!(failed.reason, JoinFailure::InvalidGame);
            let msg = String::from_utf8_lossy(&failed.text.0);
            assert!(msg.contains("cccc3333"), "expected missing plugin: {msg}");
        }
        other => panic!("expected LobbyFailed when host picks missing plugin, got {other:?}"),
    }
}

#[test]
fn tfl_session_reloads_maps_when_switching_real_synthetic_gor_plugin() {
    use mandrake_session::tfl::TflGame;

    type SyntheticTag<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

    fn build_gor(name: &str, checksum: u32, gor_type: i16, tags: &[SyntheticTag<'_>]) -> Vec<u8> {
        use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for &(group, id, tag_name, payload) in tags {
            let mut entry = [0u8; GorTagHeader::SIZE];
            let nb = tag_name.as_bytes();
            let nlen = nb.len().min(31);
            entry[..nlen].copy_from_slice(&nb[..nlen]);
            entry[0x20..0x24].copy_from_slice(&group);
            entry[0x24..0x28].copy_from_slice(&id);
            entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
            entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
            out.extend_from_slice(payload);
            dir.extend_from_slice(&entry);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&gor_type.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let nb = name.as_bytes();
        let nlen = nb.len().min(31);
        out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
        out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    fn mesh_payload(flags: u32, max_teams: i32) -> Vec<u8> {
        let mut d = vec![0u8; 0x110];
        d[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
        d[0x54..0x58].copy_from_slice(&max_teams.to_be_bytes());
        d
    }

    let tmp = std::env::temp_dir().join(format!(
        "mandrake_tfl_plugin_switch_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let tags_dir = tmp.join("tags");
    let plugins_dir = tags_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let base_mesh = mesh_payload(0x1, 4);
    let mod_mesh = mesh_payload(0x3, 6);
    std::fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(
            "ARTSOUND",
            0x1111_0000,
            0,
            &[(*b"soun", *b"s001", "snd", &[1, 2, 3, 4])],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(
            "TAGS",
            0x0000_2222,
            0,
            &[(*b"mesh", *b"58cm", "01 base", &base_mesh)],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("PRIVATE.GOR"),
        build_gor(
            "PRIVATE",
            0x22cb_50e1,
            0,
            &[(*b"text", *b"t001", "priv", b"hi")],
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("mod_alpha.gor"),
        build_gor(
            "Alpha Pack",
            0xabcd_ef01,
            1,
            &[(*b"mesh", *b"m001", "02 alpha map", &mod_mesh)],
        ),
    )
    .unwrap();

    let checksums = mandrake_tag::tag_files::tfl_data_checksums(&tmp, None).unwrap();
    assert_eq!(checksums, [0x1111_2222, 0x22cb_50e1]);
    let game = TflGame::new(&tmp, None).unwrap();
    let mut session = Session::new_tfl(game, Some(Progress::default()), checksums);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: settings("Host"),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.act(Action::Multiplayer);
    session.act(Action::Ok);
    session.act(Action::HostGame {
        name: text("Game"),
        password: text(""),
        port: 3453,
    });
    session.game_event(GameEvent::Net(NetEvent::Listening));
    session.act(Action::OpenOptions);
    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(o.tfl_plugins().len(), 2);
    assert_eq!(o.mapsets[0].maps.len(), 1);
    assert_eq!(o.mapsets[0].maps[0].mesh, FourCC(*b"58cm"));

    session.act(Action::SelectTflPlugin(0xabcd_ef01));
    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    let meshes: Vec<FourCC> = o.mapsets[0].maps.iter().map(|m| m.mesh).collect();
    assert!(meshes.contains(&FourCC(*b"58cm")));
    assert!(meshes.contains(&FourCC(*b"m001")));
    assert_eq!(
        session.tfl().unwrap().active_plugin_path(),
        Some(plugins_dir.join("mod_alpha.gor").as_path())
    );

    session.act(Action::SelectTflPlugin(0x22cb_50e1));
    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    let meshes: Vec<FourCC> = o.mapsets[0].maps.iter().map(|m| m.mesh).collect();
    assert_eq!(meshes, [FourCC(*b"58cm")]);
    assert!(session.tfl().unwrap().active_plugin_path().is_none());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tfl_coop_mapsets_expose_visited_and_all_solo_levels_across_plugin_switch() {
    use mandrake_session::tfl::{LEVEL_SOLO, TflGame, TflPrefs, coop_mapset};
    use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

    type GorTagSpec<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

    fn build_gor(name: &str, checksum: u32, gor_type: u16, tags: &[GorTagSpec<'_>]) -> Vec<u8> {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for &(group, id, tag_name, payload) in tags {
            let mut entry = [0u8; GorTagHeader::SIZE];
            let nb = tag_name.as_bytes();
            let nlen = nb.len().min(31);
            entry[..nlen].copy_from_slice(&nb[..nlen]);
            entry[0x20..0x24].copy_from_slice(&group);
            entry[0x24..0x28].copy_from_slice(&id);
            entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
            entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
            out.extend_from_slice(payload);
            dir.extend_from_slice(&entry);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&gor_type.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let nb = name.as_bytes();
        let nlen = nb.len().min(31);
        out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
        out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    fn mesh_payload(flags: u32) -> Vec<u8> {
        let mut d = vec![0u8; 0x110];
        d[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
        d
    }

    let tmp = std::env::temp_dir().join(format!(
        "mandrake_tfl_coop_all_levels_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let tags_dir = tmp.join("tags");
    let plugins_dir = tags_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let solo_mesh = mesh_payload(LEVEL_SOLO);
    std::fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(
            "ARTSOUND",
            0x1111_0000,
            0,
            &[(*b"soun", *b"s001", "snd", &[1, 2, 3, 4])],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(
            "TAGS",
            0x0000_2222,
            0,
            &[
                (*b"mesh", *b"ambu", "01 crow's bridge", &solo_mesh),
                (*b"mesh", *b"02wa", "02 willow creek", &solo_mesh),
            ],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("PRIVATE.GOR"),
        build_gor(
            "PRIVATE",
            0x22cb_50e1,
            0,
            &[(*b"text", *b"t001", "priv", b"hi")],
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("solo_mod"),
        build_gor(
            "Solo Campaign",
            0xabcd_9999,
            1,
            &[(*b"mesh", *b"pl01", "03 plugin solo", &solo_mesh)],
        ),
    )
    .unwrap();

    let checksums = mandrake_tag::tag_files::tfl_data_checksums(&tmp, None).unwrap();
    let game = TflGame::new(&tmp, None).unwrap();
    let visited_only = coop_mapset(&game.archive, &TflPrefs::default(), false);
    let all_solo = coop_mapset(&game.archive, &TflPrefs::default(), true);
    assert_eq!(
        visited_only.maps.iter().map(|m| m.mesh).collect::<Vec<_>>(),
        vec![FourCC(*b"ambu")]
    );
    assert_eq!(
        all_solo.maps.iter().map(|m| m.mesh).collect::<Vec<_>>(),
        vec![FourCC(*b"ambu"), FourCC(*b"02wa")]
    );

    let mut session = Session::new_tfl(game, Some(Progress::default()), checksums);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: settings("Host"),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.act(Action::Multiplayer);
    session.act(Action::Ok);
    session.act(Action::HostGame {
        name: text("Coop"),
        password: text(""),
        port: 3453,
    });
    session.game_event(GameEvent::Net(NetEvent::Listening));
    session.act(Action::OpenOptions);

    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(
        o.cooperative_mapsets[0]
            .maps
            .iter()
            .map(|m| m.mesh)
            .collect::<Vec<_>>(),
        vec![FourCC(*b"ambu")]
    );
    assert_eq!(
        o.cooperative_all_mapsets[0]
            .maps
            .iter()
            .map(|m| m.mesh)
            .collect::<Vec<_>>(),
        vec![FourCC(*b"ambu"), FourCC(*b"02wa")]
    );

    session.act(Action::SelectTflPlugin(0xabcd_9999));
    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(
        o.cooperative_mapsets[0]
            .maps
            .iter()
            .map(|m| m.mesh)
            .collect::<Vec<_>>(),
        vec![FourCC(*b"ambu")]
    );
    assert_eq!(
        o.cooperative_all_mapsets[0]
            .maps
            .iter()
            .map(|m| m.mesh)
            .collect::<Vec<_>>(),
        vec![FourCC(*b"ambu"), FourCC(*b"02wa"), FourCC(*b"pl01")]
    );

    session.act(Action::SelectTflPlugin(0x22cb_50e1));
    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    assert_eq!(
        o.cooperative_all_mapsets[0]
            .maps
            .iter()
            .map(|m| m.mesh)
            .collect::<Vec<_>>(),
        vec![FourCC(*b"ambu"), FourCC(*b"02wa")]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tfl_plugin_switch_orders_campaign_and_mp_maps_with_v0_stli_and_style_codes() {
    use mandrake_session::tfl::{LEVEL_SOLO, TflGame};
    use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

    type GorTagSpec<'a> = ([u8; 4], [u8; 4], &'a str, u16, &'a [u8]);

    fn build_gor(name: &str, checksum: u32, gor_type: u16, tags: &[GorTagSpec<'_>]) -> Vec<u8> {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for &(group, id, tag_name, version, payload) in tags {
            let mut entry = [0u8; GorTagHeader::SIZE];
            let nb = tag_name.as_bytes();
            let nlen = nb.len().min(31);
            entry[..nlen].copy_from_slice(&nb[..nlen]);
            entry[0x20..0x24].copy_from_slice(&group);
            entry[0x24..0x28].copy_from_slice(&id);
            entry[0x2a..0x2c].copy_from_slice(&version.to_be_bytes());
            entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
            out.extend_from_slice(payload);
            dir.extend_from_slice(&entry);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&gor_type.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let nb = name.as_bytes();
        let nlen = nb.len().min(31);
        out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
        out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    fn mesh_payload(flags: u32, names: Option<[u8; 4]>) -> Vec<u8> {
        let mut d = vec![0xffu8; 0x110];
        d[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
        d[0x54..0x58].copy_from_slice(&4i32.to_be_bytes());
        if let Some(n) = names {
            d[0x8c..0x90].copy_from_slice(&n);
        }
        d
    }

    let tmp = std::env::temp_dir().join(format!(
        "mandrake_tfl_plugin_order_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let tags_dir = tmp.join("tags");
    let plugins_dir = tags_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let s1 = mesh_payload(LEVEL_SOLO, Some(*b"01st"));
    let s2 = mesh_payload(LEVEL_SOLO, Some(*b"02st"));
    let mp51 = mesh_payload(0x1, None);
    let mp61 = mesh_payload(0x1, None);
    let zm00 = mesh_payload(LEVEL_SOLO, Some(*b"zs00"));
    let zm25 = mesh_payload(LEVEL_SOLO, Some(*b"zs25"));
    let zm26 = mesh_payload(LEVEL_SOLO, Some(*b"zs26"));
    let pmp0 = mesh_payload(0x1, None);
    let pmp1 = mesh_payload(0x1, None);

    std::fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(
            "ARTSOUND",
            0x1111_0000,
            0,
            &[(*b"soun", *b"s001", "snd", 1, &[1, 2, 3, 4])],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(
            "TAGS",
            0x0000_2222,
            0,
            &[
                (*b"mesh", *b"ambu", "01 crows bridge", 7, &s1),
                (*b"mesh", *b"02wa", "02 willow creek", 7, &s2),
                (*b"mesh", *b"51de", "51 desert", 7, &mp51),
                (*b"mesh", *b"61gi", "61 gimble", 7, &mp61),
                (*b"stli", *b"01st", "01", 1, b"Crow's Bridge\0"),
                (*b"stli", *b"02st", "02", 1, b"Willow Creek\0"),
            ],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("PRIVATE.GOR"),
        build_gor(
            "PRIVATE",
            0x22cb_50e1,
            0,
            &[(*b"text", *b"t001", "priv", 1, b"hi")],
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("campaign.gor"),
        build_gor(
            "Campaign Mod",
            0xabcd_7777,
            1,
            &[
                (*b"mesh", *b"zm00", "zm00 credits", 7, &zm00),
                (*b"mesh", *b"zm25", "zm25 strand", 7, &zm25),
                (*b"mesh", *b"zm26", "zm26 prologue", 7, &zm26),
                (*b"mesh", *b"pmp0", "first_arena", 7, &pmp0),
                (*b"mesh", *b"pmp1", "second_arena", 7, &pmp1),
                (*b"stli", *b"zs00", "zs00", 0, b"\\i~ Credits ~\\p\0"),
                (*b"stli", *b"zs25", "zs25", 0, b"On the road to Strand\0"),
                (*b"stli", *b"zs26", "zs26", 1, b"\\i~ Prologue ~\0"),
            ],
        ),
    )
    .unwrap();

    let checksums = mandrake_tag::tag_files::tfl_data_checksums(&tmp, None).unwrap();
    let game = TflGame::new(&tmp, None).unwrap();
    let mut session = Session::new_tfl(game, Some(Progress::default()), checksums);
    session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
        settings: settings("Host"),
        plugins: Vec::new(),
        foundation_checksum: 0,
        allow_downloads: false,
        server: None,
    }))));
    session.act(Action::Multiplayer);
    session.act(Action::Ok);
    session.act(Action::HostGame {
        name: text("Campaign"),
        password: text(""),
        port: 3453,
    });
    session.game_event(GameEvent::Net(NetEvent::Listening));
    session.act(Action::OpenOptions);
    session.act(Action::SelectTflPlugin(0xabcd_7777));

    let Screen::Net(NetScreen::GameOptions(o)) = session.screen() else {
        panic!("expected GameOptions");
    };
    let coop: Vec<(FourCC, Vec<u8>)> = o.cooperative_all_mapsets[0]
        .maps
        .iter()
        .map(|m| (m.mesh, m.name.0.clone()))
        .collect();
    assert_eq!(
        coop,
        [
            (FourCC(*b"zm26"), b"|i~ Prologue ~".to_vec()),
            (FourCC(*b"zm25"), b"On the road to Strand".to_vec()),
            (FourCC(*b"zm00"), b"|i~ Credits ~|p".to_vec()),
            (FourCC(*b"ambu"), b"Crow's Bridge".to_vec()),
            (FourCC(*b"02wa"), b"Willow Creek".to_vec()),
        ]
    );
    let mp: Vec<FourCC> = o.mapsets[0].maps.iter().map(|m| m.mesh).collect();
    assert_eq!(
        mp,
        [
            FourCC(*b"pmp1"),
            FourCC(*b"pmp0"),
            FourCC(*b"51de"),
            FourCC(*b"61gi"),
        ]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tfl_select_plugin_at_startup_unlocks_solo_campaign_and_restores_stock() {
    use mandrake_session::tfl::{LEVEL_SOLO, TflGame};
    use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

    type GorTagSpec<'a> = ([u8; 4], [u8; 4], &'a str, u16, &'a [u8]);

    fn build_gor(name: &str, checksum: u32, gor_type: u16, tags: &[GorTagSpec<'_>]) -> Vec<u8> {
        let mut out = vec![0u8; GorHeader::DATA_START as usize];
        let mut dir = Vec::new();
        for &(group, id, tag_name, version, payload) in tags {
            let mut entry = [0u8; GorTagHeader::SIZE];
            let nb = tag_name.as_bytes();
            let nlen = nb.len().min(31);
            entry[..nlen].copy_from_slice(&nb[..nlen]);
            entry[0x20..0x24].copy_from_slice(&group);
            entry[0x24..0x28].copy_from_slice(&id);
            entry[0x2a..0x2c].copy_from_slice(&version.to_be_bytes());
            entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
            entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
            out.extend_from_slice(payload);
            dir.extend_from_slice(&entry);
        }
        let dir_off = out.len() as u32;
        out[0..2].copy_from_slice(&gor_type.to_be_bytes());
        out[2..4].copy_from_slice(&1u16.to_be_bytes());
        let nb = name.as_bytes();
        let nlen = nb.len().min(31);
        out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
        out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
        out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
        out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
        out.extend_from_slice(&dir);
        out
    }

    fn mesh_payload(flags: u32, names: &[u8; 4]) -> Vec<u8> {
        let mut d = vec![0u8; 0x110];
        d[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
        d[0x8c..0x90].copy_from_slice(names);
        d
    }

    let tmp = std::env::temp_dir().join(format!(
        "mandrake_tfl_select_plugin_solo_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let tags_dir = tmp.join("tags");
    let plugins_dir = tags_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let private_checksum = 0x22cb_50e1;
    let plugin_checksum = 0xfeed_beef;

    let ambu = mesh_payload(LEVEL_SOLO, b"st01");
    let willow = mesh_payload(LEVEL_SOLO, b"st02");
    let prologue = mesh_payload(LEVEL_SOLO, b"pl01");
    let mission2 = mesh_payload(LEVEL_SOLO, b"pl02");

    std::fs::write(
        tags_dir.join("ARTSOUND.GOR"),
        build_gor(
            "ARTSOUND",
            0x1111_0000,
            0,
            &[(*b"soun", *b"s001", "snd", 1, &[1, 2, 3, 4])],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("TAGS.GOR"),
        build_gor(
            "TAGS",
            0x0000_2222,
            0,
            &[
                (*b"mesh", *b"ambu", "01 crow's bridge", 7, &ambu),
                (*b"mesh", *b"02wa", "02 willow creek", 7, &willow),
                (*b"stli", *b"st01", "st01", 1, b"Crow's Bridge\0"),
                (*b"stli", *b"st02", "st02", 1, b"Willow Creek\0"),
            ],
        ),
    )
    .unwrap();
    std::fs::write(
        tags_dir.join("PRIVATE.GOR"),
        build_gor(
            "PRIVATE",
            private_checksum,
            0,
            &[(*b"text", *b"t001", "priv", 1, b"hi")],
        ),
    )
    .unwrap();
    let plugin_path = plugins_dir.join("FallenCampaign.gor");
    std::fs::write(
        &plugin_path,
        build_gor(
            "Fallen Campaign",
            plugin_checksum,
            1,
            &[
                (*b"mesh", *b"zm02", "zm02 Second Mission", 7, &mission2),
                (*b"mesh", *b"zm01", "zm01 Prologue", 7, &prologue),
                (*b"stli", *b"pl01", "pl01", 1, b"~ Prologue ~\0"),
                (*b"stli", *b"pl02", "pl02", 1, b"Second Mission\0"),
            ],
        ),
    )
    .unwrap();

    let checksums = mandrake_tag::tag_files::tfl_data_checksums(&tmp, None).unwrap();
    let game = TflGame::new(&tmp, None).unwrap();
    let mut session = Session::new_tfl(game, Some(Progress::default()), checksums);

    assert!(!session.select_tfl_plugin(0xdead_0000));
    assert_eq!(session.tfl_data()[1], private_checksum);

    assert!(session.select_tfl_plugin(plugin_checksum));
    assert_eq!(session.tfl_data()[1], plugin_checksum);
    assert_eq!(
        session.tfl().unwrap().active_plugin_path(),
        Some(plugin_path.as_path())
    );
    assert!(
        session
            .tfl()
            .unwrap()
            .archive
            .find_tag_by_id(FourCC(*b"mesh"), FourCC(*b"zm01"))
            .is_some()
    );

    session.act(Action::NewGame {
        all_levels: false,
        include_secret: false,
    });
    let Screen::NewGame(ng) = session.screen() else {
        panic!("expected NewGame");
    };
    let listed: Vec<FourCC> = ng.levels.iter().map(|l| l.mesh).collect();
    assert_eq!(listed, [FourCC(*b"zm01"), FourCC(*b"ambu")]);
    assert_eq!(ng.level, Some(FourCC(*b"zm01")));
    session.act(Action::Cancel);

    session.act(Action::NewGame {
        all_levels: true,
        include_secret: false,
    });
    let Screen::NewGame(ng) = session.screen() else {
        panic!("expected Shift NewGame");
    };
    let listed_all: Vec<FourCC> = ng.levels.iter().map(|l| l.mesh).collect();
    assert_eq!(
        listed_all,
        [
            FourCC(*b"zm01"),
            FourCC(*b"zm02"),
            FourCC(*b"ambu"),
            FourCC(*b"02wa"),
        ]
    );
    assert_eq!(ng.level, Some(FourCC(*b"zm01")));
    session.act(Action::Cancel);

    assert!(session.select_tfl_plugin(private_checksum));
    assert_eq!(session.tfl_data()[1], private_checksum);
    assert!(session.tfl().unwrap().active_plugin_path().is_none());
    assert!(
        session
            .tfl()
            .unwrap()
            .archive
            .find_tag_by_id(FourCC(*b"mesh"), FourCC(*b"zm01"))
            .is_none()
    );

    session.act(Action::NewGame {
        all_levels: false,
        include_secret: false,
    });
    let Screen::NewGame(ng) = session.screen() else {
        panic!("expected stock NewGame");
    };
    let listed_stock: Vec<FourCC> = ng.levels.iter().map(|l| l.mesh).collect();
    assert_eq!(listed_stock, [FourCC(*b"ambu")]);
    assert_eq!(ng.level, Some(FourCC(*b"ambu")));

    let _ = std::fs::remove_dir_all(&tmp);
}
