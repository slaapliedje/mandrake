mod common;

use std::path::Path;

use common::net_pipe::{ADDRESS, NetPipe, settings};
use common::{catalog, report, text};
use mandrake_common::{FourCC, game_options};
use mandrake_net::endpoint::{Event, Host, HostOptions, Joiner};
use mandrake_net::game_description::{FLAG_PASSWORD, Plugin};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::{BarrierKind, code};
use mandrake_net::player_data::{JoinRequest, until_nul};
use mandrake_rec::m3::M3PlayerInfo;
use mandrake_session::m3::{LEVEL_LISTED, LEVEL_SOLO, M3_DEFAULT_MP_MESH, M3Game, M3Prefs};
use mandrake_session::net::{
    DataChecksums, JoinFailure, M3_HOST_OBSERVER, NetEvent, NetGameStart, NetRequest, NetScreen,
    Networking, choose_map,
};
use mandrake_session::screen::{TradeOffer, UnitTrading};
use mandrake_session::{Action, GameEvent, Overlay, Progress, Request, Screen, Session};
use mandrake_tag::TagArchive;
use mandrake_tag::archive_writer::{MonolithTag, write_monolith};
use mandrake_tag::header::{SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::M3MeshHeader;

#[path = "../../mandrake-common/tests/support/require_data.rs"]
mod test_data;

const TYPE_BASE: i16 = 3;

const M3_CHECKSUM: u32 = 0x8dd8_5b9c;
const TFL_DATA: DataChecksums = [0x1357_9bdf, 0x22cb_50e1];

fn synthetic_m3_archive() -> TagArchive {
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
    let make_mesh =
        |id: [u8; 4], name: &str, flags: u32, starts: i32, stli: [u8; 4], next: Option<[u8; 4]>| {
            let mut data = vec![0xffu8; M3MeshHeader::HEADER_SIZE];
            data[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
            data[0x54..0x58].copy_from_slice(&starts.to_be_bytes());
            data[0x8c..0x90].copy_from_slice(&stli);
            if let Some(n) = next {
                data[0x9c..0xa0].copy_from_slice(&n);
            }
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
        checksum: M3_CHECKSUM.to_be_bytes(),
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
            make_tag(*b"stli", *b"ca_s", "ca_s", b"For Carnage Apply Within\0".to_vec()),
            make_tag(*b"stli", *b"ju_s", "ju_s", b"Seasons of Slaughter\0".to_vec()),
            make_tag(*b"stli", *b"s1_s", "s1_s", b"Yursgard\0".to_vec()),
            make_tag(*b"stli", *b"s2_s", "s2_s", b"The Cave\0".to_vec()),
            make_tag(
                *b"stli",
                *b"indl",
                "indl",
                b"Timid\rSimple\rNormal\rHeroic\rLegendary\r\0".to_vec(),
            ),
            make_tag(
                *b"stli",
                *b"innn",
                "innn",
                b"Body Count\rSteal the Bacon\rLast Man on the Hill\rScavenger Hunt\rFlag Rally\rCapture the Flag\rBalls on Parade\rTerritories\rCaptures\rKing of the Hill\rStampede!\rAssassin\rHunting\rNone\r\0"
                    .to_vec(),
            ),
            make_mesh(
                *b"01yu",
                "01 Yursgard",
                LEVEL_SOLO | LEVEL_LISTED,
                1,
                *b"s1_s",
                Some(*b"02ci"),
            ),
            make_mesh(
                *b"02ci",
                "02 Cave",
                LEVEL_SOLO | LEVEL_LISTED,
                1,
                *b"s2_s",
                None,
            ),
            make_mesh(*b"20ca", "200 carnage", 0x0016_0897, 5, *b"ca_s", None),
            make_mesh(*b"45ju", "45 jungle", 0x0016_09ff, 5, *b"ju_s", None),
        ],
    )
    .unwrap();
    TagArchive::from_reader(Box::new(std::io::Cursor::new(bytes))).unwrap()
}

struct Peer {
    session: Session,
    joiner: Option<Joiner>,
    id: Option<u8>,
    answer: bool,
    load_pending: bool,
    starts: Vec<NetGameStart>,
    requests: Vec<Request>,
    installed_plugins: Vec<Plugin>,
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
    fn add_m3(&mut self, name: &str, checksum: u32, plugins: Vec<Plugin>) -> usize {
        let game = M3Game::with(
            Path::new("/nonexistent/m3"),
            synthetic_m3_archive(),
            M3Prefs::default(),
            None,
            None,
        );
        let mut session = Session::new_m3(game, None);
        session.set_m3_net(checksum);
        assert_eq!(session.game_kind(), GameKind::Myth3);
        let Screen::MainMenu(menu) = session.screen() else {
            panic!("expected main menu");
        };
        assert!(
            !menu.multiplayer,
            "multiplayer stays disabled before Available"
        );
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings: settings(name),
            plugins: plugins.clone(),
            foundation_checksum: checksum,
            allow_downloads: false,
            server: None,
        }))));
        let Screen::MainMenu(menu) = session.screen() else {
            panic!("expected main menu after Available");
        };
        assert!(menu.multiplayer, "multiplayer enabled after Available");
        self.peers.push(Peer {
            session,
            joiner: None,
            id: None,
            answer: false,
            load_pending: false,
            starts: Vec::new(),
            requests: Vec::new(),
            installed_plugins: plugins,
        });
        self.peers.len() - 1
    }

    fn add_other(&mut self, name: &str, kind: GameKind) -> usize {
        let mut session = Session::new(catalog(), Progress::default());
        if kind == GameKind::Tfl {
            session.set_tfl(TFL_DATA);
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
            installed_plugins: Vec::new(),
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
        match request {
            Request::LoadGame(game) => {
                self.peers[peer]
                    .starts
                    .push(game.net.expect("a network game"));
                self.peers[peer].load_pending = true;
            }
            Request::DescribeNetGame(mut game) => {
                if let Some(m3) = self.peers[peer].session.m3() {
                    m3.describe_net_game(&mut game);
                }
                self.peers[peer]
                    .session
                    .game_event(GameEvent::Net(NetEvent::GameDescribed(game)));
            }
            Request::Net(net_req) => match net_req {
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
                    self.peers[peer].joiner =
                        Some(Joiner::new_as(kind, *request, 0x1000, self.now));
                    self.peers[peer].id = Some(id);
                }
                NetRequest::Ready(ready) => {
                    assert!(self.joiner(peer).unwrap().set_ready(ready));
                }
                NetRequest::Description(d) => self.host_mut().set_description(*d),
                NetRequest::Options(d) => self.host_mut().set_options(*d),
                NetRequest::Password(pw) => self.host_mut().set_password(pw.0),
                NetRequest::Start { vets } => {
                    let host = self.host_mut();
                    host.set_after_game(vets.is_some());
                    host.set_vets(vets);
                    host.start(0x0012_3456);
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
                NetRequest::ReloadPlugins => {
                    let plugins = self.peers[peer].installed_plugins.clone();
                    self.peers[peer]
                        .session
                        .game_event(GameEvent::Net(NetEvent::Plugins(plugins)));
                }
                NetRequest::Leave => {
                    if let Some(id) = self.peers[peer].id.take()
                        && let Some((_, host)) = self.host.as_mut()
                    {
                        host.connection_lost(id);
                    }
                    self.peers[peer].joiner = None;
                }
                NetRequest::TradeUnits(_) => {}
                NetRequest::ForceEnd(_) => panic!("unexpected ForceEnd in Myth III"),
                _ => {}
            },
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
        other => panic!("expected JoinFailed, got {other:?}"),
    }
}

#[test]
fn m3_full_host_and_joiner_flow_with_options_unit_trading_postgame_and_restart() {
    let mut pipe = Pipe::default();
    let h = pipe.add_m3("Host", M3_CHECKSUM, Vec::new());
    let j = pipe.add_m3("Joiner", M3_CHECKSUM, Vec::new());

    // Host walks direct Player -> Ok -> HostOrJoin -> HostGame -> Lobby.
    pipe.act(h, Action::Multiplayer);
    assert!(matches!(pipe.net(h), NetScreen::Player(_)));
    pipe.act(h, Action::Ok);
    assert!(matches!(pipe.net(h), NetScreen::HostOrJoin(_)));
    pipe.act(
        h,
        Action::HostGame {
            name: text("Wolf Age Match"),
            password: text(""),
            port: 3453,
        },
    );
    let lobby = pipe.lobby(h);
    assert_eq!(GameKind::of(&lobby.description), GameKind::Myth3);
    assert_eq!(lobby.description.foundation_checksum, M3_CHECKSUM);
    assert_eq!(lobby.description.parameters.mesh, M3_DEFAULT_MP_MESH.0);
    assert_eq!(lobby.description.parameters.game_type, 0);

    // Joiner walks Player -> ChooseOther -> Protocol -> Ok -> HostOrJoin -> Join -> Lobby.
    pipe.join(j, "");
    let j_lobby = pipe.lobby(j);
    assert_eq!(j_lobby.players.len(), 2);
    assert_eq!(j_lobby.description.parameters.mesh, M3_DEFAULT_MP_MESH.0);

    // Host opens Game Options (neop) and edits every Myth III option category.
    pipe.act(h, Action::OpenOptions);
    let NetScreen::GameOptions(opts) = pipe.net(h) else {
        panic!("expected GameOptions");
    };
    assert_eq!(opts.mapsets.len(), 1);
    assert_eq!(opts.mapsets[0].maps.len(), 2);
    assert_eq!(opts.cooperative_mapsets.len(), 1);
    assert_eq!(opts.cooperative_mapsets[0].maps.len(), 2);
    assert_eq!(opts.difficulties.len(), 5);

    let mut desc = opts.description.clone();
    let mapset = opts.mapsets[0].clone();
    let jungle = mapset
        .maps
        .iter()
        .find(|m| m.mesh == FourCC(*b"45ju"))
        .expect("45ju in mapset")
        .clone();
    choose_map(&mut desc, &mapset, &jungle);
    desc.parameters.game_type = 5;
    desc.parameters.difficulty = 3;
    desc.parameters.max_players = 8;
    desc.parameters.time_limit = 15 * 1800;
    desc.parameters.planning_time = 900;
    desc.parameters.field_16 = 2;
    desc.parameters.options = game_options::LIMITED_VISIBILITY
        | game_options::TEAMS
        | game_options::UNIT_TRADING
        | game_options::VETERANS
        | game_options::ALLIANCES
        | game_options::SHOW_ENEMY
        | game_options::DEATHMATCH
        | M3_HOST_OBSERVER;
    pipe.act(h, Action::SetGameOptions(Box::new(desc)));
    pipe.act(h, Action::SetGamePassword(text("secret")));
    pipe.act(h, Action::Ok);

    for peer in [h, j] {
        let l = pipe.lobby(peer);
        assert_eq!(l.description.parameters.mesh, *b"45ju");
        assert_eq!(l.description.parameters.game_type, 5);
        assert_eq!(l.description.parameters.difficulty, 3);
        assert_eq!(l.description.parameters.max_players, 8);
        assert_eq!(l.description.parameters.time_limit, 15 * 1800);
        assert_eq!(l.description.parameters.planning_time, 900);
        assert_eq!(l.description.parameters.field_16, 2);
        assert_ne!(l.description.parameters.options & M3_HOST_OBSERVER, 0);
        assert_ne!(l.description.parameters.options & game_options::TEAMS, 0);
        assert_ne!(
            l.description.parameters.options & game_options::UNIT_TRADING,
            0
        );
        assert_ne!(l.description.flags & FLAG_PASSWORD, 0);
        assert!(l.description.plugins.0.is_empty());
    }

    // Host cannot start until joiner marks Ready.
    assert!(!pipe.lobby(h).can_start);
    pipe.act(j, Action::SetReady(true));
    assert!(pipe.lobby(h).can_start);

    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h) && pipe.playing(j));

    for (peer, expected_local_net_id) in [(h, 0), (j, 1)] {
        let start = pipe.peers[peer].starts.last().unwrap().clone();
        assert_eq!(start.kind, GameKind::Myth3);
        assert!(start.new_game_data.0.is_empty());
        assert!(start.tfl.is_none());
        let hdr = *start.m3.expect("M3RecordingHeader");
        assert_eq!(hdr.mode, 1);
        assert_eq!(hdr.mesh_tag_id, FourCC(*b"45ju"));
        assert_eq!(hdr.game_type, 5);
        assert_eq!(hdr.planning_time, 900);
        assert_eq!(hdr.team_size, 2);
        assert_eq!(hdr.initial_seed, 0x0012_3456);
        assert_eq!(hdr.players.len(), 2);
        assert_eq!(
            hdr.players[hdr.local_player as usize].net_id,
            expected_local_net_id
        );
        let host_player = hdr.players.iter().find(|p| p.net_id == 0).unwrap();
        let join_player = hdr.players.iter().find(|p| p.net_id == 1).unwrap();
        assert_ne!(host_player.flags & M3PlayerInfo::OBSERVER_FLAG, 0);
        assert_eq!(join_player.flags & M3PlayerInfo::OBSERVER_FLAG, 0);
        let expected = pipe.joiner(peer).unwrap().m3_new_game().unwrap().unwrap();
        assert_eq!(hdr, expected, "peer {peer}");
        assert!(pipe.peers[peer].requests.contains(&Request::BeginPlay));
    }

    // Unit trading overlay: SetTradeCounts + Ok sends NetRequest::TradeUnits.
    let trade_screen = UnitTrading {
        rows: vec![
            TradeOffer {
                name: text("Warriors"),
                adjustable: true,
                minimum: 0,
                maximum: 10,
                placed: 4,
                cost: 5,
            },
            TradeOffer {
                name: text("Archers"),
                adjustable: true,
                minimum: 0,
                maximum: 8,
                placed: 2,
                cost: 6,
            },
        ],
        counts: vec![4, 2],
        top: 0,
    };
    pipe.peers[j].requests.clear();
    pipe.event(
        j,
        GameEvent::Net(NetEvent::UnitTrading(Box::new(trade_screen.clone()))),
    );
    assert!(matches!(
        pipe.screen(j),
        Screen::Playing {
            overlay: Some(Overlay::UnitTrading(_))
        }
    ));
    pipe.act(j, Action::SetTradeCounts(vec![6, 1]));
    pipe.act(j, Action::Ok);
    assert!(matches!(pipe.screen(j), Screen::Playing { overlay: None }));
    assert!(
        pipe.peers[j]
            .requests
            .contains(&Request::Net(NetRequest::TradeUnits(vec![6, 1])))
    );

    // TradingOver auto-commits open overlay counts; Cancel closes with no trade.
    pipe.peers[j].requests.clear();
    pipe.event(
        j,
        GameEvent::Net(NetEvent::UnitTrading(Box::new(trade_screen.clone()))),
    );
    pipe.act(j, Action::SetTradeCounts(vec![5, 3]));
    pipe.event(j, GameEvent::Net(NetEvent::TradingOver));
    assert!(matches!(pipe.screen(j), Screen::Playing { overlay: None }));
    assert!(
        pipe.peers[j]
            .requests
            .contains(&Request::Net(NetRequest::TradeUnits(vec![5, 3])))
    );

    pipe.peers[j].requests.clear();
    pipe.event(
        j,
        GameEvent::Net(NetEvent::UnitTrading(Box::new(trade_screen))),
    );
    pipe.act(j, Action::Cancel);
    assert!(matches!(pipe.screen(j), Screen::Playing { overlay: None }));
    assert!(
        !pipe.peers[j]
            .requests
            .iter()
            .any(|r| matches!(r, Request::Net(NetRequest::TradeUnits(_))))
    );

    // Pause menu in Myth III MP: no SetPaused and no forced-end items.
    pipe.peers[h].requests.clear();
    pipe.act(h, Action::OpenPause);
    let Screen::Playing {
        overlay: Some(Overlay::Paused(paused)),
    } = pipe.screen(h)
    else {
        panic!("expected Paused overlay");
    };
    let net_pause = paused.network.expect("network pause metadata");
    assert!(net_pause.originator);
    assert!(!net_pause.rehost_items && !net_pause.can_rehost);
    pipe.act(h, Action::Resume);
    assert!(!pipe.peers[h].requests.iter().any(|r| matches!(
        r,
        Request::SetPaused(_) | Request::Net(NetRequest::ForceEnd(_))
    )));

    // MapOver -> EndBarrier -> BarrierWaiting -> AllSynced -> Postgame.
    pipe.event(
        h,
        GameEvent::MapOver {
            report: report(0),
            veterans: Vec::new(),
        },
    );
    assert!(matches!(pipe.net(h), NetScreen::EndBarrier { .. }));
    pipe.event(h, GameEvent::Net(NetEvent::BarrierWaiting(Some(1))));
    assert!(matches!(
        pipe.net(h),
        NetScreen::EndBarrier {
            waiting: Some(name)
        } if name == &text("Joiner")
    ));

    pipe.event(
        j,
        GameEvent::MapOver {
            report: report(0),
            veterans: Vec::new(),
        },
    );
    for peer in [h, j] {
        let NetScreen::Postgame(post, lobby) = pipe.net(peer) else {
            panic!("expected Postgame on peer {peer}, got {:?}", pipe.net(peer));
        };
        assert_eq!(post.can_restart, peer == h);
        assert!(post.can_chat);
        assert!(lobby.chat.len() >= 2);
    }

    // Restart from Postgame: joiner ignored, host sends code 100 returning both to Lobby.
    pipe.act(j, Action::RestartNetGame);
    assert!(matches!(pipe.net(j), NetScreen::Postgame(..)));
    pipe.act(h, Action::RestartNetGame);
    assert!(matches!(pipe.net(h), NetScreen::Lobby(_)));
    assert!(matches!(pipe.net(j), NetScreen::Lobby(_)));

    // Second round -> Postgame -> Ok (Rehost back to Lobby) -> Leave -> MainMenu.
    pipe.act(j, Action::SetReady(true));
    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h) && pipe.playing(j));
    for peer in [j, h] {
        pipe.event(
            peer,
            GameEvent::MapOver {
                report: report(0),
                veterans: Vec::new(),
            },
        );
    }
    pipe.act(h, Action::Ok);
    assert!(matches!(pipe.net(h), NetScreen::Lobby(_)));
    pipe.act(j, Action::Leave);
    pipe.act(h, Action::Leave);
    for peer in [h, j] {
        let Screen::MainMenu(menu) = pipe.screen(peer) else {
            panic!("expected MainMenu on peer {peer}");
        };
        assert!(menu.multiplayer);
    }
}

#[test]
fn m3_coop_win_advances_to_next_level_on_restart() {
    let mut pipe = Pipe::default();
    let h = pipe.add_m3("Host", M3_CHECKSUM, Vec::new());
    let j = pipe.add_m3("Joiner", M3_CHECKSUM, Vec::new());
    pipe.host(h, "");
    pipe.join(j, "");

    pipe.act(h, Action::OpenOptions);
    let NetScreen::GameOptions(opts) = pipe.net(h) else {
        panic!("expected GameOptions");
    };
    let mut desc = opts.description.clone();
    let coop_set = opts.cooperative_mapsets[0].clone();
    let level1 = coop_set
        .maps
        .iter()
        .find(|m| m.mesh == FourCC(*b"01yu"))
        .unwrap()
        .clone();
    choose_map(&mut desc, &coop_set, &level1);
    desc.parameters.options |= game_options::COOPERATIVE;
    desc.parameters.game_type = 13;
    pipe.act(h, Action::SetGameOptions(Box::new(desc)));
    pipe.act(h, Action::Ok);

    pipe.act(j, Action::SetReady(true));
    pipe.act(h, Action::StartNetGame);
    assert!(pipe.playing(h) && pipe.playing(j));

    for peer in [j, h] {
        pipe.event(
            peer,
            GameEvent::MapOver {
                report: report(1),
                veterans: Vec::new(),
            },
        );
    }
    pipe.act(h, Action::RestartNetGame);
    for peer in [h, j] {
        let l = pipe.lobby(peer);
        assert_eq!(l.description.parameters.mesh, *b"02ci");
    }
}

#[test]
fn m3_other_game_notices_refuse_mismatched_clients_in_all_directions() {
    let mut pipe = Pipe::default();
    let h = pipe.add_m3("M3Host", M3_CHECKSUM, Vec::new());
    let m2 = pipe.add_other("M2Joiner", GameKind::Myth2);
    let tfl = pipe.add_other("TFLJoiner", GameKind::Tfl);
    pipe.host(h, "");

    pipe.join(m2, "");
    let (reason, msg) = join_failed_text(&pipe, m2);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        msg,
        "This is a Myth III game: start the client with --game myth3.\r"
    );

    pipe.join(tfl, "");
    let (reason, msg) = join_failed_text(&pipe, tfl);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        msg,
        "This is a Myth III game: start the client with --game myth3.\r"
    );

    let mut pipe = Pipe::default();
    let m2_h = pipe.add_other("M2Host", GameKind::Myth2);
    let m3_j = pipe.add_m3("M3Joiner", M3_CHECKSUM, Vec::new());
    pipe.host(m2_h, "");
    pipe.join(m3_j, "");
    let (reason, msg) = join_failed_text(&pipe, m3_j);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        msg,
        "This is a Myth II game: start the client with --game myth2.\r"
    );

    let mut pipe = Pipe::default();
    let tfl_h = pipe.add_other("TFLHost", GameKind::Tfl);
    let m3_j = pipe.add_m3("M3Joiner", M3_CHECKSUM, Vec::new());
    pipe.host(tfl_h, "");
    pipe.join(m3_j, "");
    let (reason, msg) = join_failed_text(&pipe, m3_j);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        msg,
        "This is a TFL game: start the client with --game tfl.\r"
    );
}

#[test]
fn m3_foundation_checksum_mismatch_fails_join_with_data_text() {
    let mut pipe = Pipe::default();
    let h = pipe.add_m3("Host", M3_CHECKSUM, Vec::new());
    let bad = pipe.add_m3("BadData", 0x1111_2222, Vec::new());
    let good = pipe.add_m3("GoodData", M3_CHECKSUM, Vec::new());
    pipe.host(h, "");

    pipe.join(bad, "");
    let (reason, msg) = join_failed_text(&pipe, bad);
    assert_eq!(reason, JoinFailure::InvalidGame);
    assert_eq!(
        msg,
        "The host's Myth III data differs from ours (checksum 8dd85b9c, ours 11112222).\r"
    );

    pipe.join(good, "");
    assert!(matches!(pipe.net(good), NetScreen::Lobby(_)));
}

#[test]
fn m3_missing_plugin_shows_missing_plugins_and_recovers_on_reload() {
    let custom = Plugin {
        checksum: 0x0bad_cafe,
        name: b"arena_pack.tag".to_vec(),
        url: Vec::new(),
    };
    let mut pipe = Pipe::default();
    let h = pipe.add_m3("Host", M3_CHECKSUM, vec![custom.clone()]);
    let j = pipe.add_m3("Joiner", M3_CHECKSUM, Vec::new());
    pipe.host(h, "");

    pipe.act(h, Action::OpenOptions);
    let NetScreen::GameOptions(opts) = pipe.net(h) else {
        panic!("expected GameOptions");
    };
    let mut desc = opts.description.clone();
    desc.plugins.0.push(custom.clone());
    pipe.act(h, Action::SetGameOptions(Box::new(desc)));
    pipe.act(h, Action::Ok);

    pipe.join(j, "");
    let NetScreen::MissingPlugins(_, missing) = pipe.net(j) else {
        panic!("expected MissingPlugins, got {:?}", pipe.net(j));
    };
    assert_eq!(missing, std::slice::from_ref(&custom));

    pipe.peers[j].installed_plugins.push(custom);
    pipe.act(j, Action::ReloadPlugins);
    let NetScreen::MissingPlugins(_, missing) = pipe.net(j) else {
        panic!("expected empty MissingPlugins before Ok");
    };
    assert!(missing.is_empty());
    pipe.act(j, Action::Ok);
    assert!(matches!(pipe.net(j), NetScreen::Lobby(_)));
}
