use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mandrake_common::FourCC;
use mandrake_common::game_options::{COOPERATIVE, HOST_OBSERVER, TEAMS};
use mandrake_net::client::Barrier;
use mandrake_net::endpoint::{Endpoint, Event, Host, HostMode, HostOptions, Joiner};
use mandrake_net::game_description::{FLAG_CLOSED, GameDescription};
use mandrake_net::lobby::{BarrierKind, ChatTo, code};
use mandrake_net::ours::{BOT_MARK, Ours, SERVER_MARK, VERSION, is_bot_record};
use mandrake_net::player_data::{JoinRequest, PlayerData, until_nul};
use mandrake_net::wire::{Body, Message, TO_HOST};
use mandrake_server::config::Config;
use mandrake_server::game::{
    Hosted, RoomSignal, Server, alone, human_player_count, metaserver_game_snapshot,
    metaserver_player_ids,
};
use mandrake_server::owner::{Owner, Policy, PolicyKind};
use mandrake_session::chat_commands::{self as dot, BOTS_DEDICATED_ONLY, DotCommand};
use mandrake_session::net::{NetEvent, Networking};
use mandrake_session::{Action, GameEvent, Request, Session, Text};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::tag_files::TYPE_PATCH;
use mandrake_tag::tagset::TYPE_FOUNDATION;
use mandrake_tag::{MapActionParameter, MapActionRecord, MeshMapActions};

const UNIT_ID: FourCC = FourCC(*b"unit");
const MONS_ID: FourCC = FourCC(*b"mons");
const CORE_ID: FourCC = FourCC(*b"core");
const OBJE_ID: FourCC = FourCC(*b"obje");
const COLL_ID: FourCC = FourCC(*b"coll");

fn minimal_collection_bytes() -> Vec<u8> {
    let mut data = vec![0u8; 320 + 128 + 64];
    data[0x80..0x84].copy_from_slice(&1i32.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&0i32.to_be_bytes());
    data[320 + 64..320 + 68].copy_from_slice(&128i32.to_be_bytes());
    let h = 320 + 128;
    data[h + 0x08..h + 0x0a].copy_from_slice(&1i16.to_be_bytes());
    data[h + 0x0a..h + 0x0c].copy_from_slice(&1i16.to_be_bytes());
    data[h + 0x0c..h + 0x0e].copy_from_slice(&1i16.to_be_bytes());
    data
}

fn minimal_monster_bytes() -> Vec<u8> {
    let mut data = vec![0u8; 0x224];
    data[0x04..0x08].copy_from_slice(&COLL_ID.0);
    for off in [
        0x0a, 0x0c, 0x0e, 0x10, 0x12, 0x14, 0x16, 0x18, 0x1a, 0x1c, 0x1e, 0x20, 0x22, 0x24, 0x26,
        0x28, 0x2a, 0x2c, 0x2e,
    ] {
        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
    }
    data[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    data[0x72..0x74].copy_from_slice(&0x0100i16.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&OBJE_ID.0);
    data[0x1f6..0x1f8].copy_from_slice(&4i16.to_be_bytes());
    for off in [0x18c, 0x1ac, 0x208, 0x220] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data
}

fn minimal_object_bytes(vitality: i16) -> Vec<u8> {
    let mut data = vec![0u8; 64];
    data[0x08..0x0a].copy_from_slice(&vitality.to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
    data
}

fn minimal_unit_bytes() -> Vec<u8> {
    let mut unit_bytes = vec![0u8; 8];
    unit_bytes[0..4].copy_from_slice(&MONS_ID.0);
    unit_bytes[4..8].copy_from_slice(&CORE_ID.0);
    unit_bytes
}

fn minimal_core_bytes() -> Vec<u8> {
    let mut core_bytes = vec![0u8; 16];
    core_bytes[0..4].copy_from_slice(&COLL_ID.0);
    core_bytes[4..6].copy_from_slice(&1i16.to_be_bytes());
    core_bytes
}

fn synthetic_mesh_bytes(team_count: usize, actions: &MeshMapActions) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let total_cells = 32usize * 32usize;
    let cells_len = total_cells * 12;
    let header_size = 1024usize;
    let palette_offset = cells_len;
    let palette_len = team_count * 32;
    let marker_offset = palette_offset + palette_len;
    let marker_len = team_count * 64;
    let action_offset = marker_offset + marker_len;
    let action_bytes = actions.to_bytes().expect("encode synthetic map actions");
    let mut data = vec![0u8; header_size + action_offset + action_bytes.len()];

    data[0..4].copy_from_slice(b"test");
    for off in [0x04, 0x48, 0x50, 0xe4] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    data[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    data[12..16].copy_from_slice(&0u32.to_be_bytes());
    data[16..20].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x4c..0x50].copy_from_slice(&0x0010_0001u32.to_be_bytes());

    data[36..40].copy_from_slice(&(team_count as u32).to_be_bytes());
    data[40..44].copy_from_slice(&(palette_offset as u32).to_be_bytes());

    data[52..56].copy_from_slice(&(team_count as u32).to_be_bytes());
    data[56..60].copy_from_slice(&(marker_offset as u32).to_be_bytes());

    data[0x80..0x84].copy_from_slice(&(actions.actions.len() as u32).to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(action_offset as u32).to_be_bytes());
    data[0x88..0x8c].copy_from_slice(&(action_bytes.len() as u32).to_be_bytes());

    for t in 0..team_count {
        let p = header_size + palette_offset + t * 32;
        data[p..p + 2].copy_from_slice(&3i16.to_be_bytes());
        data[p + 2..p + 4].copy_from_slice(&0i16.to_be_bytes());
        data[p + 4..p + 8].copy_from_slice(&UNIT_ID.0);
        data[p + 8..p + 10].copy_from_slice(&(t as i16).to_be_bytes());
        data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());

        let m = header_size + marker_offset + t * 64;
        data[m..m + 4].copy_from_slice(&0u32.to_be_bytes());
        data[m + 4..m + 6].copy_from_slice(&3i16.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&(t as i16).to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&(100 + t as i16).to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&(2048 + t as i32 * 2048).to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&(2048 + t as i32 * 2048).to_be_bytes());
        data[m + 20..m + 24].copy_from_slice(&0i32.to_be_bytes());
    }

    data[header_size + action_offset..].copy_from_slice(&action_bytes);
    data
}

fn prta_reserve_team_action(game_type: i32, reserved_team: i32) -> MeshMapActions {
    MeshMapActions {
        actions: vec![MapActionRecord {
            identifier: 0x8001,
            kind: 0,
            tag: u32::from_be_bytes(*b"prta"),
            flags: 0,
            delay: 0,
            delay_range: 0,
            field_1c: 0,
            time: 0,
            param_offset: 0,
            param_size: 0,
            parameters: vec![MapActionParameter {
                kind: 5,
                name: FourCC(*b"prta"),
                count: 2,
                values: vec![game_type, reserved_team],
            }],
        }],
        param_buffer_le: Vec::new(),
    }
}

fn empty_actions() -> MeshMapActions {
    MeshMapActions {
        actions: Vec::new(),
        param_buffer_le: Vec::new(),
    }
}

struct SynthTag {
    tag_type: [u8; 4],
    tag_id: [u8; 4],
    name: &'static str,
    data: Vec<u8>,
}

fn write_monolith(
    path: &Path,
    file_type: i16,
    version: u16,
    name: &str,
    checksum: u32,
    entries: &[([u8; 4], &str)],
    tags: &[SynthTag],
) {
    let header = SBMonoHeader {
        r#type: file_type,
        version,
        name: encode_c_string(name),
        description: encode_c_string(""),
        entry_tag_count: entries.len() as u16,
        tag_list_count: tags.len() as u16,
        checksum: checksum.to_be_bytes(),
        flags: 1,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_MTH2,
    };
    let mut out = Vec::new();
    header.write(&mut out).unwrap();
    for (id, title) in entries {
        let mut display_name = [0u8; 32];
        let len = title.len().min(31);
        display_name[..len].copy_from_slice(&title.as_bytes()[..len]);
        SBEntryTag {
            tag_id: FourCC(*id),
            reserved1: [0; 12],
            internal_name: encode_c_string(title),
            display_name,
            description: [0; 32],
        }
        .write(&mut out)
        .unwrap();
    }
    let mut data_offset =
        SBMonoHeader::SIZE + entries.len() * SBEntryTag::SIZE + tags.len() * SBTagHeader::SIZE;
    for tag in tags {
        SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: file_type as i8,
            name: encode_c_string(tag.name),
            tag_type: FourCC(tag.tag_type),
            tag_id: FourCC(tag.tag_id),
            tag_data_offset: data_offset as i32,
            tag_data_size: tag.data.len() as i32,
            user_data: 0,
            version: 1,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        }
        .write(&mut out)
        .unwrap();
        data_offset += tag.data.len();
    }
    for tag in tags {
        out.extend_from_slice(&tag.data);
    }
    std::fs::write(path, out).unwrap();
}

struct SynthGameDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthGameDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-lobby-bots-{label}-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        let films = root.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&films).unwrap();

        let no_actions = empty_actions();
        let reserved = prta_reserve_team_action(0, 3);
        let tags = vec![
            SynthTag {
                tag_type: *b".256",
                tag_id: COLL_ID.0,
                name: "coll",
                data: minimal_collection_bytes(),
            },
            SynthTag {
                tag_type: *b"core",
                tag_id: CORE_ID.0,
                name: "core",
                data: minimal_core_bytes(),
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_ID.0,
                name: "mons",
                data: minimal_monster_bytes(),
            },
            SynthTag {
                tag_type: *b"obje",
                tag_id: OBJE_ID.0,
                name: "obje",
                data: minimal_object_bytes(100),
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_ID.0,
                name: "unit",
                data: minimal_unit_bytes(),
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"4arm",
                name: "Four Armies",
                data: synthetic_mesh_bytes(4, &no_actions),
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"2arm",
                name: "Two Armies",
                data: synthetic_mesh_bytes(2, &no_actions),
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"4rsv",
                name: "Reserved Team",
                data: synthetic_mesh_bytes(4, &reserved),
            },
        ];
        let entries = [
            (*b"4arm", "Four Armies"),
            (*b"2arm", "Two Armies"),
            (*b"4rsv", "Reserved Team"),
        ];
        write_monolith(
            &tags_dir.join("small install"),
            TYPE_FOUNDATION,
            0,
            "small install",
            0x1122_3344,
            &entries,
            &tags,
        );
        for (version, patch_name, csum) in [
            (2u16, "Patch 1.2", 0x2200_0002u32),
            (3u16, "Patch 1.3", 0x2200_0003u32),
            (4u16, "Patch 1.4", 0x2200_0004u32),
            (5u16, "Patch 1.5", 0x2200_0005u32),
        ] {
            write_monolith(
                &plugins_dir.join(patch_name),
                TYPE_PATCH,
                version,
                patch_name,
                csum,
                &[],
                &[],
            );
        }
        Self { root, films }
    }

    fn config(&self, map: &str, game_type: i16, max_players: i16, password: &str) -> Config {
        Config::parse(
            &format!(
                "data_dir = {:?}\nfilms_dir = {:?}\nname = \"Dedicated\"\n[game]\n\
                 map = \"{map}\"\ngame_type = {game_type}\nmax_players = {max_players}\n\
                 time_limit_minutes = 5\npassword = {password:?}\n",
                self.root.display(),
                self.films.display()
            ),
            Path::new("/"),
        )
        .unwrap()
    }
}

impl Drop for SynthGameDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn spawn_lobby_server(
    mut server: Server,
    timeout: Duration,
) -> (
    SocketAddr,
    Arc<RoomSignal>,
    std::thread::JoinHandle<anyhow::Result<Hosted>>,
) {
    let signal = Arc::new(RoomSignal::default());
    server.room_signal = Some(Arc::clone(&signal));
    let handle = std::thread::spawn(move || {
        server.host_one(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), Some(timeout))
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !signal.ready.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for server bind"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let port = signal.bound_port.load(Ordering::Acquire);
    (
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        signal,
        handle,
    )
}

fn join_request(name: &[u8], password: &[u8]) -> JoinRequest {
    JoinRequest {
        name: name.to_vec(),
        password: password.to_vec(),
        player: PlayerData::new(name, b"Team", [0; 8]),
    }
}

fn wait_joined_and_described(ep: &mut Endpoint, clock: Instant, want_owner: bool) {
    let mut joined = false;
    let mut described = false;
    let mut owned = !want_owner;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        for ev in ep.poll(clock.elapsed().as_millis() as u64) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(_) => described = true,
                Event::Owner => owned = true,
                _ => {}
            }
        }
        if joined && described && owned {
            return;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    panic!(
        "joiner did not reach ready lobby state (joined={joined}, described={described}, owned={owned})"
    );
}

fn drain_events_for(
    endpoints: &mut [&mut Endpoint],
    clock: Instant,
    duration: Duration,
) -> Vec<Vec<Event>> {
    let mut out = vec![Vec::new(); endpoints.len()];
    let until = Instant::now() + duration;
    while Instant::now() < until {
        let now = clock.elapsed().as_millis() as u64;
        for (i, ep) in endpoints.iter_mut().enumerate() {
            out[i].extend(ep.poll(now));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    out
}

fn wait_for_chat_matching(
    ep: &mut Endpoint,
    clock: Instant,
    pred: impl Fn(&str) -> bool,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        for ev in ep.poll(clock.elapsed().as_millis() as u64) {
            if let Event::Chat { chat, .. } = ev {
                let text = String::from_utf8_lossy(&chat.text).into_owned();
                if pred(&text) {
                    return text;
                }
                seen.push(text);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    panic!("timed out waiting for expected chat; saw: {seen:?}");
}

fn listed_bots(ep: &Endpoint) -> Vec<mandrake_net::topology::Player> {
    ep.joiner()
        .players()
        .into_iter()
        .filter(|p| is_bot_record(&p.data))
        .collect()
}

fn wait_for_bot_count(ep: &mut Endpoint, clock: Instant, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let _ = ep.poll(clock.elapsed().as_millis() as u64);
        if listed_bots(ep).len() == expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    panic!(
        "timed out waiting for bot count {expected}; got {}",
        listed_bots(ep).len()
    );
}

#[test]
fn session_forwards_dot_bot_to_dedicated_server_and_shows_local_notice_otherwise() {
    assert_eq!(
        dot::parse(b".bot"),
        Some(DotCommand::Bot(Text(b".bot".to_vec())))
    );
    assert_eq!(
        dot::parse(b".bot 4"),
        Some(DotCommand::Bot(Text(b".bot 4".to_vec())))
    );
    assert_eq!(dot::parse(b".bots"), None);
    assert!(dot::goes_nowhere(b".bots"));

    let setup_lobby_session = |dedicated: bool| -> Session {
        let mut session = Session::new(
            mandrake_session::Catalog::default(),
            mandrake_session::Progress::default(),
        );
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings: Default::default(),
            plugins: Vec::new(),
            foundation_checksum: 0,
            allow_downloads: false,
            server: None,
        }))));
        session.act(Action::Multiplayer);
        session.act(Action::ChooseOther);
        session.act(Action::Ok);
        session.act(Action::JoinByAddress {
            address: Text(b"127.0.0.1:3453".to_vec()),
            password: Text::default(),
        });
        let _ = session.take_requests();

        let mut host_record = PlayerData::new(b"Server", b"Server", [0; 8]);
        host_record.net_id = 0;
        if dedicated {
            host_record.field_22 = SERVER_MARK;
        }
        let mut me = PlayerData::new(b"Alric", b"Light", [0; 8]);
        me.net_id = 1;
        let desc =
            mandrake_session::net::host_description(&Text(b"Server".to_vec()), &Text::default(), 0);
        session.game_event(GameEvent::Net(NetEvent::Joined { id: 1 }));
        session.game_event(GameEvent::Net(NetEvent::Player(Box::new(host_record))));
        session.game_event(GameEvent::Net(NetEvent::Player(Box::new(me))));
        session.game_event(GameEvent::Net(NetEvent::Description(Box::new(desc))));
        let _ = session.take_requests();
        session
    };

    let mut dedicated_session = setup_lobby_session(true);
    let cmd = dot::parse(b".bot 2").unwrap();
    dedicated_session.act(Action::ChatCommand(cmd));
    let reqs = dedicated_session.take_requests();
    assert_eq!(
        reqs,
        vec![Request::NetChatTo(
            ChatTo::Player(0),
            Text(b".bot 2".to_vec())
        )]
    );
    let mandrake_session::Screen::Net(mandrake_session::NetScreen::Lobby(lobby)) =
        dedicated_session.screen()
    else {
        panic!("expected lobby screen");
    };
    assert!(lobby.replies.is_empty());

    let mut peer_session = setup_lobby_session(false);
    let cmd = dot::parse(b".bot 2").unwrap();
    peer_session.act(Action::ChatCommand(cmd));
    assert!(peer_session.take_requests().is_empty());
    let mandrake_session::Screen::Net(mandrake_session::NetScreen::Lobby(lobby)) =
        peer_session.screen()
    else {
        panic!("expected lobby screen");
    };
    let notices: Vec<Vec<u8>> = lobby.replies.lines().map(|l| l.text.0.clone()).collect();
    assert_eq!(notices, vec![BOTS_DEDICATED_ONLY.to_vec()]);
}

#[test]
fn owner_vs_non_owner_vs_autohost_permissions_and_private_whisper_isolation() {
    let dir = SynthGameDir::new("permissions");
    let server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(40),
    );

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot"));
    guest.flush();
    let status = wait_for_chat_matching(&mut guest, clock, |t| t.starts_with("Bots in lobby:"));
    assert_eq!(
        status,
        "Bots in lobby: 0 / 2 (normal, ffa). Use .bot <num> (easy/normal/hard) (team/ffa)."
    );
    assert!(!status.contains('|'));

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    guest.flush();
    let denied = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Only the game owner can change bots."
    });
    assert_eq!(denied, "Only the game owner can change bots.");
    let owner_events =
        drain_events_for(&mut [&mut owner], clock, Duration::from_millis(50)).remove(0);
    assert!(
        !owner_events
            .iter()
            .any(|e| matches!(e, Event::Chat { chat, .. } if chat.text.starts_with(b".bot"))),
        "private .bot whisper to Player 0 must not echo publicly: {owner_events:?}"
    );
    assert_eq!(listed_bots(&owner).len(), 0);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);
    wait_for_bot_count(&mut guest, clock, 2);
    let guest_events =
        drain_events_for(&mut [&mut guest], clock, Duration::from_millis(40)).remove(0);
    assert!(
        !guest_events
            .iter()
            .any(|e| matches!(e, Event::Chat { chat, .. } if chat.text == b".bot 2")),
        "owner's private .bot whisper must not echo publicly to guest"
    );
    let bots = listed_bots(&owner);
    assert_eq!(bots.len(), 2);
    assert_ne!(bots[0].name, bots[1].name);
    assert_ne!(
        bots[0].data.appearance.colors,
        bots[1].data.appearance.colors
    );
    for b in &bots {
        assert!(b.name.starts_with(b"[Bot] "));
        assert!(b.name.len() <= 31);
        assert_eq!(b.data.field_22, BOT_MARK);
        assert_eq!(b.data.ready, 1);
        assert_eq!(b.data.team, -1);
        assert_eq!(b.data.team_locked, 1);
    }

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 0"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 0);
    wait_for_bot_count(&mut guest, clock, 0);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    guest.leave();
    assert!(handle.join().unwrap().is_ok());

    let mut autohost_server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    autohost_server.ownerless = true;
    let (addr2, signal2, handle2) = spawn_lobby_server(autohost_server, Duration::from_secs(10));
    let clock2 = Instant::now();
    let mut human = Endpoint::join(addr2, join_request(b"StockPlayer", b""), 0).unwrap();
    wait_joined_and_described(&mut human, clock2, false);
    assert!(!human.joiner().is_owner());

    assert!(human.joiner_mut().chat(ChatTo::All, b"!bot 2"));
    human.flush();
    wait_for_bot_count(&mut human, clock2, 2);

    assert!(human.joiner_mut().chat(ChatTo::All, b"!bot 0"));
    human.flush();
    wait_for_bot_count(&mut human, clock2, 0);

    signal2.stop.store(true, Ordering::Release);
    human.leave();
    assert!(handle2.join().unwrap().is_ok());
}

#[test]
fn clamping_to_map_army_slots_reserved_teams_and_lobby_max_players() {
    let dir = SynthGameDir::new("clamping");

    let server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();
    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 9"));
    owner.flush();
    let clamped_msg = wait_for_chat_matching(&mut owner, clock, |t| t.contains("clamped"));
    assert_eq!(clamped_msg, "Bots set to 3 (clamped to max 3).");
    wait_for_bot_count(&mut owner, clock, 3);
    signal.stop.store(true, Ordering::Release);
    owner.leave();
    assert!(handle.join().unwrap().is_ok());

    let server_rsv = Server::new(dir.config("4rsv", 0, 16, "")).unwrap();
    let (addr_rsv, signal_rsv, handle_rsv) =
        spawn_lobby_server(server_rsv, Duration::from_secs(10));
    let clock_rsv = Instant::now();
    let mut owner_rsv = Endpoint::join(addr_rsv, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner_rsv, clock_rsv, true);
    assert!(owner_rsv.joiner_mut().chat(ChatTo::Player(0), b".bot 5"));
    owner_rsv.flush();
    let msg_rsv = wait_for_chat_matching(&mut owner_rsv, clock_rsv, |t| t.contains("clamped"));
    assert_eq!(msg_rsv, "Bots set to 2 (clamped to max 2).");
    wait_for_bot_count(&mut owner_rsv, clock_rsv, 2);
    signal_rsv.stop.store(true, Ordering::Release);
    owner_rsv.leave();
    assert!(handle_rsv.join().unwrap().is_ok());

    let server_cap = Server::new(dir.config("4arm", 0, 3, "")).unwrap();
    let (addr_cap, signal_cap, handle_cap) =
        spawn_lobby_server(server_cap, Duration::from_secs(10));
    let clock_cap = Instant::now();
    let mut owner_cap = Endpoint::join(addr_cap, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner_cap, clock_cap, true);
    assert!(owner_cap.joiner_mut().chat(ChatTo::Player(0), b".bot 3"));
    owner_cap.flush();
    let msg_cap = wait_for_chat_matching(&mut owner_cap, clock_cap, |t| t.contains("clamped"));
    assert_eq!(msg_cap, "Bots set to 1 (clamped to max 1).");
    wait_for_bot_count(&mut owner_cap, clock_cap, 1);
    signal_cap.stop.store(true, Ordering::Release);
    owner_cap.leave();
    assert!(handle_cap.join().unwrap().is_ok());
}

#[test]
fn wrong_password_or_bad_version_keeps_bots_and_valid_human_evicts_one_bot() {
    let dir = SynthGameDir::new("eviction");
    let server = Server::new(dir.config("2arm", 0, 8, "secret")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b"secret"), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 1"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 1);

    let raw_other = TcpStream::connect(addr).unwrap();
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(120));
    drop(raw_other);
    assert_eq!(listed_bots(&owner).len(), 1);

    let mut bad_pw = Endpoint::join(addr, join_request(b"Intruder", b"wrong"), 0).unwrap();
    let mut saw_denied = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !saw_denied {
        let now = clock.elapsed().as_millis() as u64;
        let _ = owner.poll(now);
        for ev in bad_pw.poll(now) {
            if matches!(ev, Event::Denied { .. }) {
                saw_denied = true;
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(saw_denied, "wrong password joiner must receive JoinDenied");
    bad_pw.leave();
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(40));
    assert_eq!(
        listed_bots(&owner).len(),
        1,
        "wrong password must never evict a bot"
    );

    let mut bad_ver_req = join_request(b"OldClient", b"secret");
    bad_ver_req.player.version = 0x100;
    let mut bad_ver = Endpoint::join(addr, bad_ver_req, 0).unwrap();
    let mut saw_ver_denied = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !saw_ver_denied {
        let now = clock.elapsed().as_millis() as u64;
        let _ = owner.poll(now);
        for ev in bad_ver.poll(now) {
            if matches!(ev, Event::Denied { .. }) {
                saw_ver_denied = true;
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(saw_ver_denied, "incompatible version joiner must be denied");
    bad_ver.leave();
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(40));
    assert_eq!(
        listed_bots(&owner).len(),
        1,
        "incompatible version join must never evict a bot"
    );

    let mut human2 = Endpoint::join(addr, join_request(b"HumanTwo", b"secret"), 0).unwrap();
    wait_joined_and_described(&mut human2, clock, false);
    wait_for_bot_count(&mut owner, clock, 0);
    assert_eq!(listed_bots(&human2).len(), 0);

    let mut human3 = Endpoint::join(addr, join_request(b"HumanThree", b"secret"), 0).unwrap();
    wait_joined_and_described(&mut human3, clock, false);
    let mut human4 = Endpoint::join(addr, join_request(b"HumanFour", b"secret"), 0).unwrap();
    wait_joined_and_described(&mut human4, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut human2, &mut human3, &mut human4],
        clock,
        Duration::from_millis(50),
    );
    assert_eq!(
        owner.joiner().players().len(),
        5,
        "server observer + 4 human players on 2-army map when 0 bots exist"
    );

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    human2.leave();
    human3.leave();
    human4.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn team_isolation_locks_bot_teams_and_ignores_seat_and_spoofed_records() {
    let mut desc =
        mandrake_session::net::host_description(&Text(b"Server".to_vec()), &Text::default(), 0);
    desc.parameters.options |= HOST_OBSERVER | TEAMS;
    desc.parameters.max_players = 8;
    let mut server_player = PlayerData::new(b"Server", b"Server", [0; 8]);
    server_player.field_22 = SERVER_MARK;
    let mut host = Host::new(
        HostOptions {
            player: JoinRequest {
                name: b"Server".to_vec(),
                password: Vec::new(),
                player: server_player,
            },
            password: Vec::new(),
            description: desc,
        },
        0xa635,
        0,
    );
    host.poll(0);

    let human_id = host.accept().unwrap();
    let mut human = Joiner::new(join_request(b"Human", b""), 0x1001, 0);
    host.receive(human_id, &human.take_outgoing());
    host.poll(10);
    human.receive(&host.take_outgoing(human_id));
    human.poll(10);

    host.set_bot_evict_cap(Some(5));
    let bot_id = host
        .add_bot(b"[Bot] Mauriac", [0xd800, 0, 0, 0, 0, 0, 0, 0], 20)
        .unwrap();
    host.poll(20);
    human.receive(&host.take_outgoing(human_id));
    human.poll(20);

    let bot_rec = &host.topology().player(bot_id).unwrap().data;
    assert_eq!(bot_rec.team, -1);
    assert_eq!(bot_rec.team_locked, 1);
    assert_eq!(bot_rec.ready, 1);
    assert!(is_bot_record(bot_rec));

    let btn = mandrake_net::lobby::team_button(
        &human.players(),
        u16::from(human_id),
        Some(i32::from(bot_id)),
        true,
    );
    assert!(!btn.enabled);

    assert!(human.request_configuration(code::SEAT, u32::from(bot_id)));
    host.receive(human_id, &human.take_outgoing());
    host.poll(30);
    human.receive(&host.take_outgoing(human_id));
    human.poll(30);
    assert_eq!(host.topology().player(human_id).unwrap().data.team, -1);
    assert_eq!(host.topology().player(bot_id).unwrap().data.team, -1);

    let mut spoofed = host.topology().player(human_id).unwrap().data.clone();
    spoofed.net_id = i32::from(human_id);
    spoofed.team = i32::from(bot_id);
    let raw_spoof = Message::new(
        TO_HOST,
        human_id,
        Body::PlayerDataChanged {
            id: u16::from(human_id),
            player_data: spoofed.to_bytes().to_vec(),
        },
    )
    .encode()
    .unwrap();
    host.receive(human_id, &raw_spoof);
    host.poll(40);
    assert_eq!(host.topology().player(human_id).unwrap().data.team, -1);
}

#[test]
fn owner_boot_and_description_changes_drop_excess_or_unsupported_bots_and_keep_ready() {
    let dir = SynthGameDir::new("transitions");
    let server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 3"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 3);

    let first_bot_id = listed_bots(&owner)[0].id;
    assert!(
        owner
            .joiner_mut()
            .send_ours(Ours::Boot { id: first_bot_id })
    );
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 3"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 3);
    assert!(owner.joiner_mut().set_ready(true));
    owner.flush();
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(40));

    let mut two_army_desc: GameDescription = owner.joiner().description().unwrap().clone();
    two_army_desc.parameters.mesh = *b"2arm";
    assert!(
        owner
            .joiner_mut()
            .send_ours(Ours::Description(two_army_desc.to_bytes()))
    );
    owner.flush();
    let reduced = wait_for_chat_matching(&mut owner, clock, |t| t.contains("Bots reduced to 1"));
    assert_eq!(reduced, "Bots reduced to 1 (max 1).");
    wait_for_bot_count(&mut owner, clock, 1);
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(40));
    let surviving = &listed_bots(&owner)[0];
    assert_eq!(surviving.data.ready, 1, "surviving bot must remain ready=1");
    assert_eq!(surviving.data.team, -1);
    assert_eq!(surviving.data.team_locked, 1);

    for supported_type in 1i16..=12i16 {
        let mut d = owner.joiner().description().unwrap().clone();
        d.parameters.game_type = supported_type;
        assert!(
            owner
                .joiner_mut()
                .send_ours(Ours::Description(d.to_bytes()))
        );
        owner.flush();
        let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(50));
        let bots = listed_bots(&owner);
        assert_eq!(
            bots.len(),
            1,
            "game_type {supported_type} must keep active bot"
        );
        assert_eq!(bots[0].data.ready, 1);
    }

    let mut out_of_range = owner.joiner().description().unwrap().clone();
    out_of_range.parameters.game_type = 13;
    assert!(!mandrake_server::owner::bots_mode_supported(&out_of_range));

    let mut coop_desc = owner.joiner().description().unwrap().clone();
    coop_desc.parameters.game_type = 0;
    coop_desc.parameters.options |= COOPERATIVE;
    assert!(
        owner
            .joiner_mut()
            .send_ours(Ours::Description(coop_desc.to_bytes()))
    );
    owner.flush();
    let removed_msg = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Bots removed:"));
    assert_eq!(
        removed_msg,
        "Bots removed: bots are only supported in non-cooperative multiplayer modes."
    );
    wait_for_bot_count(&mut owner, clock, 0);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 1"));
    owner.flush();
    let refused_mode = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bots are only supported in non-cooperative multiplayer modes."
    });
    assert_eq!(
        refused_mode,
        "Bots are only supported in non-cooperative multiplayer modes."
    );
    assert_eq!(listed_bots(&owner).len(), 0);

    let mut bc_desc = owner.joiner().description().unwrap().clone();
    bc_desc.parameters.mesh = *b"4arm";
    bc_desc.parameters.game_type = 5;
    bc_desc.parameters.options &= !COOPERATIVE;
    assert!(
        owner
            .joiner_mut()
            .send_ours(Ours::Description(bc_desc.to_bytes()))
    );
    owner.flush();
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(50));
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn zero_human_lobby_clears_bots_and_autohost_requires_ready_human() {
    let dir = SynthGameDir::new("autohost-zero-human");
    let mut server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    server.ownerless = true;
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(15));
    let clock = Instant::now();

    let mut human = Endpoint::join(addr, join_request(b"Human", b""), 0).unwrap();
    wait_joined_and_described(&mut human, clock, false);
    assert!(human.joiner_mut().chat(ChatTo::All, b"!bot 2"));
    human.flush();
    wait_for_bot_count(&mut human, clock, 2);

    let deadline = Instant::now() + Duration::from_secs(2);
    while signal.active_players.load(Ordering::Acquire) != 1 && Instant::now() < deadline {
        let _ = human.poll(clock.elapsed().as_millis() as u64);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(signal.active_players.load(Ordering::Acquire), 1);

    let events = drain_events_for(&mut [&mut human], clock, Duration::from_millis(5400)).remove(0);
    assert!(
        !events.iter().any(|e| matches!(
            e,
            Event::Chat { chat, .. } if until_nul(&chat.name) == b"Autohost"
        )),
        "bots must never trigger autohost countdown without a ready human: {events:?}"
    );

    human.leave();
    let deadline = Instant::now() + Duration::from_secs(3);
    while signal.active_players.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(signal.active_players.load(Ordering::Acquire), 0);

    let mut human2 = Endpoint::join(
        addr,
        join_request(b"HumanTwo", b""),
        clock.elapsed().as_millis() as u64,
    )
    .unwrap();
    wait_joined_and_described(&mut human2, clock, false);
    let _ = drain_events_for(&mut [&mut human2], clock, Duration::from_millis(60));
    assert_eq!(
        listed_bots(&human2).len(),
        0,
        "0-human lobby must have cleared all bots"
    );

    signal.stop.store(true, Ordering::Release);
    human2.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn metaserver_snapshot_bot_ping_and_bot_command_stamping() {
    let mut desc = mandrake_session::net::host_description(
        &Text(b"MetaServer".to_vec()),
        &Text::default(),
        0x1122_3344,
    );
    desc.parameters.options |= HOST_OBSERVER;
    desc.parameters.max_players = 5;

    let mut srv_player = PlayerData::new(b"MetaServer", b"MetaServer", [0; 8]);
    srv_player.field_22 = SERVER_MARK;
    srv_player.metaserver = 1;
    srv_player.metaserver_id = 1000;
    let mut host = Host::new_with_mode(
        HostOptions {
            player: JoinRequest {
                name: b"MetaServer".to_vec(),
                password: Vec::new(),
                player: srv_player,
            },
            password: Vec::new(),
            description: desc,
        },
        HostMode::METASERVER,
        0,
        0,
    );
    host.poll(0);

    let hid = host.accept_outbound_peer().unwrap();
    let mut h_req = join_request(b"MetaHuman", b"");
    h_req.player.metaserver = 1;
    h_req.player.metaserver_id = 4242;
    let mut human =
        Joiner::new_with_greeting(mandrake_net::game_kind::GameKind::Myth2, h_req, 0, 0, false);
    host.receive(hid, &human.take_outgoing());
    host.poll(10);
    human.receive(&host.take_outgoing(hid));
    human.poll(10);
    host.receive(hid, &human.take_outgoing());
    host.poll(20);
    let mut owner = Owner::default();
    for ev in host.take_events() {
        match ev {
            mandrake_net::endpoint::HostEvent::Ours {
                from,
                ours: Ours::Game { kind },
            } => owner.game(from, kind),
            mandrake_net::endpoint::HostEvent::Ours {
                from,
                ours: Ours::Hello { version: v },
            } => {
                assert_eq!(v, VERSION);
                let kind = host.kind();
                owner.hello(&mut host, from, v, true, kind);
            }
            _ => {}
        }
    }

    host.set_bot_evict_cap(Some(5));
    let b1 = host.add_bot(b"[Bot] Mauriac", [1; 8], 30).unwrap();
    let _b2 = host.add_bot(b"[Bot] Rabican", [2; 8], 30).unwrap();
    let _b3 = host.add_bot(b"[Bot] Turgeis", [3; 8], 30).unwrap();
    host.poll(30);
    human.receive(&host.take_outgoing(hid));
    human.poll(30);

    let policy = Policy {
        password: Vec::new(),
        max_players: 5,
        kind: PolicyKind::Myth2,
        m3_in_m2_catalog: None,
    };
    let (snap_desc, locked) = metaserver_game_snapshot(&host, &owner, &policy);
    assert_eq!(
        snap_desc.player_count, 2,
        "snapshot player_count must count server observer + 1 human, excluding the 3 bots"
    );
    assert!(
        !locked && snap_desc.flags & FLAG_CLOSED == 0,
        "bot-padded lobby must remain unlocked/joinable on metaserver while replaceable bots exist"
    );
    assert_eq!(metaserver_player_ids(&host), vec![1000, 4242]);

    host.poll(1500);
    assert_eq!(host.server().latency(b1), Some(0));

    host.start(0x1234_5678);
    host.begin_barrier(BarrierKind::Start);
    host.poll(1600);
    assert!(host.local_mut().loaded());
    human.receive(&host.take_outgoing(hid));
    human.poll(1600);
    assert!(human.loaded());
    host.receive(hid, &human.take_outgoing());
    host.poll(1610);
    human.receive(&host.take_outgoing(hid));
    human.poll(1610);
    assert!(
        host.server().is_running(),
        "pre-game barrier must complete automatically with all 3 bots"
    );
    assert_eq!(human.client().barrier(), &Barrier::Idle);

    assert!(host.send_bot_command(
        b1,
        mandrake_net::client::COMMAND_SYNC_FORMATION,
        mandrake_net::client::DEFAULT_FORMATION.to_vec(),
    ));
    host.poll(1650);
    human.receive(&host.take_outgoing(hid));
    let stamped_players: Vec<u8> = human
        .poll(1650)
        .into_iter()
        .flat_map(|ev| match ev {
            Event::Commands { commands, .. } => commands,
            _ => Vec::new(),
        })
        .filter(|c| c.kind == mandrake_net::client::COMMAND_SYNC_FORMATION)
        .map(|c| c.player)
        .collect();
    assert_eq!(stamped_players, vec![b1]);
}

#[test]
fn postgame_return_preserves_bots_with_ready_one_and_deserted_match_ends() {
    let dir = SynthGameDir::new("postgame-and-deserted");

    let mut server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    server.stop_at_tick = Some(4);
    server.max_games = Some(2);
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(20));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);
    assert_eq!(human_player_count(&owner), 0);

    assert!(owner.joiner_mut().owner_configure(code::START, 0));
    owner.flush();

    let mut barriers_answered = 0u32;
    let mut sent_restart = false;
    let mut reopened = false;
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline && !reopened {
        let now = clock.elapsed().as_millis() as u64;
        for ev in owner.poll(now) {
            match ev {
                Event::BeginSync { barrier } => {
                    assert!(owner.joiner_mut().loaded());
                    owner.flush();
                    barriers_answered = barrier;
                }
                Event::AllSynced { barrier } if barrier == 2 && !sent_restart => {
                    std::thread::sleep(Duration::from_millis(80));
                    assert!(owner.joiner_mut().owner_configure(code::START, 0));
                    owner.flush();
                    sent_restart = true;
                }
                Event::Configuration {
                    flags: 0,
                    code: code::START,
                    ..
                } if sent_restart => {
                    reopened = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(barriers_answered, 2, "must complete start and end barriers");
    assert!(reopened, "lobby must reopen after postgame Restart Game");

    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(80));
    let reopened_bots = listed_bots(&owner);
    assert_eq!(
        reopened_bots.len(),
        2,
        "surviving bots must remain in the reopened lobby"
    );
    for b in &reopened_bots {
        assert_eq!(
            b.data.ready, 1,
            "bots in reopened lobby must have ready = 1"
        );
        assert_eq!(b.data.team, -1);
        assert_eq!(b.data.team_locked, 1);
    }

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    let hosted = handle.join().unwrap().unwrap();
    assert_eq!(hosted.games.len(), 1);

    let mut desert_server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    desert_server.ownerless = true;
    desert_server.autohost_restart = Duration::from_millis(100);
    let (addr2, _signal2, handle2) = spawn_lobby_server(desert_server, Duration::from_secs(35));
    let clock2 = Instant::now();

    let mut human = Endpoint::join(addr2, join_request(b"SoloHuman", b""), 0).unwrap();
    wait_joined_and_described(&mut human, clock2, false);
    assert!(human.joiner_mut().chat(ChatTo::All, b"!bot 1"));
    human.flush();
    wait_for_bot_count(&mut human, clock2, 1);
    assert!(human.joiner_mut().set_ready(true));
    human.flush();

    let mut in_active_play = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !in_active_play {
        let now = clock2.elapsed().as_millis() as u64;
        for ev in human.poll(now) {
            match ev {
                Event::BeginSync { barrier: 1 } => {
                    assert!(human.joiner_mut().loaded());
                    human.flush();
                }
                Event::AllSynced { barrier: 1 } => {
                    in_active_play = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        in_active_play,
        "1 ready human + 1 bot must start via autohost"
    );
    std::thread::sleep(Duration::from_millis(60));
    assert!(!alone(&human));
    human.leave();

    let hosted2 = handle2.join().unwrap().unwrap();
    assert_eq!(hosted2.games.len(), 1);
}

#[test]
fn myth3_server_accepts_bot_command_and_clamps_to_zero_without_m3_tags() {
    let dir = SynthGameDir::new("myth3-lobby-bot");
    let mut server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    server.config.kind = mandrake_net::game_kind::GameKind::Myth3;
    server.description = mandrake_session::net::m3_host_description(
        &Text(b"Dedicated".to_vec()),
        &Text::default(),
        0x1122_3344,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        mandrake_net::game_description::PluginList::default(),
    );
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut req = join_request(b"M3Player", b"");
    req.player.version = mandrake_net::player_data::M3_PLAYER_VERSION;
    req.player.build = mandrake_net::player_data::M3_BUILD_NUMBER;
    let mut joiner =
        Endpoint::join_as(mandrake_net::game_kind::GameKind::Myth3, addr, req, 0).unwrap();
    wait_joined_and_described(&mut joiner, clock, true);

    assert!(joiner.joiner_mut().chat(ChatTo::Player(0), b".bot 1"));
    joiner.flush();
    let msg = wait_for_chat_matching(&mut joiner, clock, |t| t.contains("clamped to max 0"));
    assert_eq!(msg, "Bots set to 0 (clamped to max 0).");
    assert_eq!(listed_bots(&joiner).len(), 0);

    signal.stop.store(true, Ordering::Release);
    joiner.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn bot_difficulty_commands_switch_tiers_preserve_counts_and_reject_invalid_syntax() {
    let dir = SynthGameDir::new("difficulty-tiers");
    let server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(40),
    );

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot"));
    owner.flush();
    let initial = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Bots in lobby:"));
    assert_eq!(
        initial,
        "Bots in lobby: 0 / 2 (normal, ffa). Use .bot <num> (easy/normal/hard) (team/ffa)."
    );

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot help"));
    guest.flush();
    let guest_help = wait_for_chat_matching(&mut guest, clock, |t| t.starts_with("Bots in lobby:"));
    assert_eq!(
        guest_help,
        "Bots in lobby: 0 / 2 (normal, ffa). Use .bot <num> (easy/normal/hard) (team/ffa)."
    );

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot ?"));
    guest.flush();
    let guest_q = wait_for_chat_matching(&mut guest, clock, |t| t.starts_with("Bots in lobby:"));
    assert_eq!(
        guest_q,
        "Bots in lobby: 0 / 2 (normal, ffa). Use .bot <num> (easy/normal/hard) (team/ffa)."
    );

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot hard"));
    guest.flush();
    let guest_denied = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Only the game owner can change bots."
    });
    assert_eq!(guest_denied, "Only the game owner can change bots.");

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2 hard"));
    owner.flush();
    let set_hard = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (hard).");
    assert_eq!(set_hard, "Bots set to 2 (hard).");
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot"));
    owner.flush();
    let hard_status =
        wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Bots in lobby:"));
    assert_eq!(
        hard_status,
        "Bots in lobby: 2 / 2 (hard, ffa). Use .bot <num> (easy/normal/hard) (team/ffa)."
    );

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot EASY"));
    owner.flush();
    let switched_easy = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bot difficulty set to easy (2 / 2 bots)."
    });
    assert_eq!(switched_easy, "Bot difficulty set to easy (2 / 2 bots).");
    assert_eq!(listed_bots(&owner).len(), 2);
    let guest_saw = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Bot difficulty set to easy (2 / 2 bots)."
    });
    assert_eq!(guest_saw, "Bot difficulty set to easy (2 / 2 bots).");

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 9 normal"));
    owner.flush();
    let clamped_diff = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bots set to 2 (normal, clamped to max 2)."
    });
    assert_eq!(clamped_diff, "Bots set to 2 (normal, clamped to max 2).");

    for invalid in [
        &b".bot nightmare"[..],
        &b".bot 2 nightmare"[..],
        &b".bot nightmare 2"[..],
        &b".bot 1 hard extra"[..],
    ] {
        assert!(owner.joiner_mut().chat(ChatTo::Player(0), invalid));
        owner.flush();
        let usage = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Usage:"));
        assert_eq!(usage, mandrake_server::game::BOT_USAGE_CHAT);
        assert!(!usage.contains('|'));
    }

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 0"));
    owner.flush();
    let cleared = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 0.");
    assert_eq!(cleared, "Bots set to 0.");
    wait_for_bot_count(&mut owner, clock, 0);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    guest.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn forgiving_bot_syntax_accepts_reversed_order_aliases_deltas_and_mac_roman_nbsp() {
    use mandrake_server::game::{BOT_USAGE_CHAT, BOT_WELCOME_CHAT};

    assert!(!BOT_WELCOME_CHAT.contains('|'));
    assert!(!BOT_USAGE_CHAT.contains('|'));
    assert!(BOT_WELCOME_CHAT.contains("(easy/normal/hard)"));

    let dir = SynthGameDir::new("forgiving-syntax");
    let server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    let mut joined = false;
    let mut described = false;
    let mut owned = false;
    let mut welcome_lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !(joined && described && owned && !welcome_lines.is_empty())
    {
        for ev in owner.poll(clock.elapsed().as_millis() as u64) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(_) => described = true,
                Event::Owner => owned = true,
                Event::Chat { chat, .. } => {
                    let s = String::from_utf8_lossy(&chat.text).into_owned();
                    assert!(!s.contains('|'), "server chat contained pipe: {s}");
                    welcome_lines.push(s);
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(welcome_lines, vec![BOT_WELCOME_CHAT.to_owned()]);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot hard 3"));
    owner.flush();
    let msg = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 3 (hard).");
    assert!(!msg.contains('|'));
    wait_for_bot_count(&mut owner, clock, 3);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot -1"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (hard).");
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot medium 1"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 1 (normal).");
    wait_for_bot_count(&mut owner, clock, 1);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot +1"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (normal).");
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot max vet"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 3 (hard).");
    wait_for_bot_count(&mut owner, clock, 3);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot clear"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 0.");
    wait_for_bot_count(&mut owner, clock, 0);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot <2> (e)"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (easy).");
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot off"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 0.");
    wait_for_bot_count(&mut owner, clock, 0);

    assert!(
        owner
            .joiner_mut()
            .chat(ChatTo::Player(0), b".bot\xca2\xcahard")
    );
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (hard).");
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(
        owner
            .joiner_mut()
            .chat(ChatTo::All, b"!bot\xcamedium\xcafill")
    );
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 3 (normal).");
    wait_for_bot_count(&mut owner, clock, 3);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    assert!(handle.join().unwrap().is_ok());
}

/// With a program controlling the game, a player's `.bot` (whispered to the server, as clients
/// send it) goes to the controller and does nothing by itself; the controller's `bots` adds them.
#[test]
fn a_controller_decides_who_may_add_bots() {
    use std::io::{BufRead, BufReader, Write};
    let dir = SynthGameDir::new("controlled");
    let mut server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let control_addr = listener.local_addr().unwrap();
    server.control =
        Some(mandrake_server::control::Control::listen(listener, dir.root.clone()).unwrap());
    let mut ctl = TcpStream::connect(control_addr).unwrap();
    ctl.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut events = BufReader::new(ctl.try_clone().unwrap());
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let id = guest.joiner().local_id().unwrap();
    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    guest.flush();

    let mut heard = false;
    let mut line = String::new();
    while !heard {
        line.clear();
        assert!(events.read_line(&mut line).unwrap() > 0, "control closed");
        let event: serde_json::Value = serde_json::from_str(&line).unwrap();
        heard = event["event"] == "chat" && event["text"] == ".bot 2" && event["player"] == id;
    }
    let _ = drain_events_for(&mut [&mut guest], clock, Duration::from_millis(200));
    assert_eq!(
        listed_bots(&guest).len(),
        0,
        "the player's .bot did something by itself"
    );

    writeln!(ctl, r#"{{"id":1,"cmd":"bots","player":{id},"arg":"2"}}"#).unwrap();
    wait_for_bot_count(&mut guest, clock, 2);

    // The program's own, for a host setting: fill the map's empty starts (4 starts, 1 player).
    writeln!(ctl, r#"{{"id":2,"cmd":"bots","arg":"max"}}"#).unwrap();
    wait_for_bot_count(&mut guest, clock, 3);

    signal.stop.store(true, Ordering::Release);
    guest.leave();
    drop(ctl);
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn bot_teams_cap_humans_vs_bots_chat_commands_captain_promotion_and_teams_toggle() {
    let dir = SynthGameDir::new("bot-teams");
    let server = Server::new(dir.config("2arm", 0, 16, "")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(60),
    );

    // Enable TEAMS via owner description so humans and bots can form separate teams.
    let mut desc = owner.joiner().description().unwrap().clone();
    desc.parameters.options |= TEAMS;
    owner
        .joiner_mut()
        .send_ours(Ours::Description(desc.to_bytes()));
    owner.flush();
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(80),
    );

    // 2 solo humans on a 2-team map occupy both armies -> 0 bots allowed.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 1"));
    owner.flush();
    let solo_clamped = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bots set to 0 (clamped to max 0)."
    });
    assert_eq!(solo_clamped, "Bots set to 0 (clamped to max 0).");

    // Team owner + guest together (1 human team -> 1 open army slot).
    let owner_id = i32::from(owner.joiner().local_id().unwrap());
    assert!(guest.joiner_mut().team_button(Some(owner_id)));
    guest.flush();
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(80),
    );

    // In FFA mode, 2 teamed humans vs 1 bot is allowed (max 1).
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner.flush();
    let ffa_clamped = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bots set to 1 (clamped to max 1)."
    });
    assert_eq!(ffa_clamped, "Bots set to 1 (clamped to max 1).");
    wait_for_bot_count(&mut owner, clock, 1);

    // Switch to team mode with 3 hard bots -> all 3 bots share 1 team slot!
    assert!(
        owner
            .joiner_mut()
            .chat(ChatTo::Player(0), b".bot 3 hard team")
    );
    owner.flush();
    let teamed_msg =
        wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 3 (hard, team).");
    assert_eq!(teamed_msg, "Bots set to 3 (hard, team).");
    wait_for_bot_count(&mut owner, clock, 3);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(60),
    );

    let bots = listed_bots(&owner);
    assert_eq!(bots.len(), 3);
    let captain_id = i32::from(bots[0].id);
    for b in &bots {
        assert_eq!(b.data.team, captain_id);
        assert_eq!(b.data.team_locked, 1);
        assert_eq!(b.data.ready, 1);
    }

    // Booting bot captain promotes the next bot as captain for the remaining 2 bots.
    owner.joiner_mut().send_ours(Ours::Boot { id: bots[0].id });
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(60),
    );
    let remaining_bots = listed_bots(&owner);
    assert_eq!(remaining_bots.len(), 2);
    let promoted_captain = i32::from(remaining_bots[0].id);
    assert_ne!(promoted_captain, captain_id);
    for b in &remaining_bots {
        assert_eq!(b.data.team, promoted_captain);
        assert_eq!(b.data.team_locked, 1);
        assert_eq!(b.data.ready, 1);
    }

    // Switching to .bot ffa disbands bot team and clamps to 1 open army slot.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot ffa"));
    owner.flush();
    let ffa_msg = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Bots set to 1 (hard, ffa, clamped to max 1)."
    });
    assert_eq!(ffa_msg, "Bots set to 1 (hard, ffa, clamped to max 1).");
    wait_for_bot_count(&mut owner, clock, 1);
    assert_eq!(listed_bots(&owner)[0].data.team, -1);

    // Re-enable 2 teamed bots, then disable TEAMS in options -> bots disband and clamp.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2 team"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 2 (hard, team).");
    wait_for_bot_count(&mut owner, clock, 2);

    let mut no_teams = owner.joiner().description().unwrap().clone();
    no_teams.parameters.options &= !TEAMS;
    owner
        .joiner_mut()
        .send_ours(Ours::Description(no_teams.to_bytes()));
    owner.flush();
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(80),
    );
    wait_for_bot_count(&mut owner, clock, 0);

    // Requesting .bot team when TEAMS is disabled tells the user Teams must be enabled.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2 team"));
    owner.flush();
    let disabled = wait_for_chat_matching(&mut owner, clock, |t| {
        t.as_bytes() == mandrake_server::owner::BOTS_TEAMS_DISABLED_LINE
    });
    assert_eq!(
        disabled.as_bytes(),
        mandrake_server::owner::BOTS_TEAMS_DISABLED_LINE
    );

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    guest.leave();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn lobby_chat_ux_auto_add_bot_help_mode_map_and_lobby_message() {
    use mandrake_server::game::{BOT_WELCOME_CHAT, LOBBY_HELP_CHAT};

    let dir = SynthGameDir::new("lobby-chat-ux");
    let mut cfg = dir.config("4arm", 0, 16, "");
    cfg.lobby_message = Some("Welcome to Mandrake!".to_owned());
    let server = Server::new(cfg).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(15));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    let mut joined = false;
    let mut described = false;
    let mut owned = false;
    let mut welcome_lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !(joined && described && owned && welcome_lines.len() >= 2) {
        for ev in owner.poll(clock.elapsed().as_millis() as u64) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(_) => described = true,
                Event::Owner => owned = true,
                Event::Chat { chat, .. } => {
                    welcome_lines.push(String::from_utf8_lossy(&chat.text).into_owned());
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(
        welcome_lines,
        vec![
            BOT_WELCOME_CHAT.to_owned(),
            "Welcome to Mandrake!".to_owned()
        ]
    );

    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(50),
    );

    // .bot hard with 0 bots auto-spawns 1 hard bot.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot hard"));
    owner.flush();
    let spawned = wait_for_chat_matching(&mut owner, clock, |t| t == "Bots set to 1 (hard).");
    assert_eq!(spawned, "Bots set to 1 (hard).");
    wait_for_bot_count(&mut owner, clock, 1);

    // .help / !help whispers concise help to requester.
    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".help"));
    guest.flush();
    let help = wait_for_chat_matching(&mut guest, clock, |t| t == LOBBY_HELP_CHAT);
    assert_eq!(help, LOBBY_HELP_CHAT);
    assert!(!help.contains('|'));

    // Bare .mode and .map queries work for non-owners.
    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".mode"));
    guest.flush();
    let mode_status = wait_for_chat_matching(&mut guest, clock, |t| {
        t.starts_with("Current mode: Body Count.")
    });
    assert!(mode_status.contains("lmoth"));

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".map ?"));
    guest.flush();
    let map_status = wait_for_chat_matching(&mut guest, clock, |t| {
        t.starts_with("Current map: Four Armies (4arm).")
    });
    assert!(map_status.contains(".map <4cc>"));

    // Non-owner cannot change mode or map when an owner is present.
    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".mode lmoth"));
    guest.flush();
    let _ = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Only the game owner can change the game mode."
    });
    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".map 2arm"));
    guest.flush();
    let _ = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Only the game owner can change the map."
    });

    // Owner changes mode via alias and rejects invalid mode.
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".mode nope"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Unknown mode."));

    assert!(owner.joiner_mut().chat(ChatTo::All, b"!mode lmoth"));
    owner.flush();
    let mode_set = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Game type set to Last Man on the Hill."
    });
    assert_eq!(mode_set, "Game type set to Last Man on the Hill.");
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(50));
    assert_eq!(
        owner.joiner().description().unwrap().parameters.game_type,
        2
    );

    // Owner adds 2 bots then switches map to 2arm; excess bots reconcile to 0 (2 humans fill 2 armies).
    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".map bad"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Usage: .map <4cc>"));

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".map zzzz"));
    owner.flush();
    let _ = wait_for_chat_matching(&mut owner, clock, |t| t.starts_with("Cannot set map:"));

    assert!(owner.joiner_mut().chat(ChatTo::All, b"!map 2arm"));
    owner.flush();
    let map_set =
        wait_for_chat_matching(&mut owner, clock, |t| t == "Map set to Two Armies (2arm).");
    assert_eq!(map_set, "Map set to Two Armies (2arm).");
    wait_for_bot_count(&mut owner, clock, 0);
    let _ = drain_events_for(&mut [&mut owner], clock, Duration::from_millis(50));
    assert_eq!(
        &owner.joiner().description().unwrap().parameters.mesh,
        b"2arm"
    );

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    guest.leave();
    assert!(handle.join().unwrap().is_ok());

    // Ownerless autohost allows !mode, !map, and !bot easy auto-add from any human player.
    let mut autohost_server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    autohost_server.ownerless = true;
    let (addr2, signal2, handle2) = spawn_lobby_server(autohost_server, Duration::from_secs(10));
    let clock2 = Instant::now();

    let mut player = Endpoint::join(addr2, join_request(b"AutoPlayer", b""), 0).unwrap();
    wait_joined_and_described(&mut player, clock2, false);

    assert!(player.joiner_mut().chat(ChatTo::All, b"!bot easy"));
    player.flush();
    let _ = wait_for_chat_matching(&mut player, clock2, |t| t == "Bots set to 1 (easy).");
    wait_for_bot_count(&mut player, clock2, 1);

    assert!(player.joiner_mut().chat(ChatTo::All, b"!mode koth"));
    player.flush();
    let _ = wait_for_chat_matching(&mut player, clock2, |t| {
        t == "Game type set to King of the Hill."
    });

    assert!(player.joiner_mut().chat(ChatTo::All, b"!map 2arm"));
    player.flush();
    let _ = wait_for_chat_matching(&mut player, clock2, |t| {
        t == "Map set to Two Armies (2arm)."
    });
    let _ = drain_events_for(&mut [&mut player], clock2, Duration::from_millis(50));
    let desc2 = player.joiner().description().unwrap();
    assert_eq!(desc2.parameters.game_type, 9);
    assert_eq!(&desc2.parameters.mesh, b"2arm");

    signal2.stop.store(true, Ordering::Release);
    player.leave();
    assert!(handle2.join().unwrap().is_ok());
}

#[test]
fn lobby_next_command_cycles_rotation_wraps_and_whispers_when_unconfigured() {
    let dir = SynthGameDir::new("rotation-next");

    let no_rot_server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    let (addr0, signal0, handle0) = spawn_lobby_server(no_rot_server, Duration::from_secs(10));
    let clock0 = Instant::now();
    let mut owner0 = Endpoint::join(addr0, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner0, clock0, true);
    let _ = drain_events_for(&mut [&mut owner0], clock0, Duration::from_millis(40));

    assert!(owner0.joiner_mut().chat(ChatTo::Player(0), b".next"));
    owner0.flush();
    let unconfigured = wait_for_chat_matching(&mut owner0, clock0, |t| {
        t == "No map rotation is configured."
    });
    assert_eq!(unconfigured, "No map rotation is configured.");

    signal0.stop.store(true, Ordering::Release);
    owner0.leave();
    assert!(handle0.join().unwrap().is_ok());

    let rot_cfg = Config::parse(
        &format!(
            "data_dir = {:?}\nfilms_dir = {:?}\nname = \"Dedicated\"\n\
             [game]\ngame_type = 0\nmax_players = 16\ntime_limit_minutes = 5\n\
             [[game.rotation]]\nmap = \"4arm\"\ngame_type = 0\ntime_limit_minutes = 5\n\
             [[game.rotation]]\nmap = \"2arm\"\ngame_type = 2\ntime_limit_minutes = 15\n",
            dir.root.display(),
            dir.films.display()
        ),
        Path::new("/"),
    )
    .unwrap();
    let rot_server = Server::new(rot_cfg).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(rot_server, Duration::from_secs(15));
    let clock = Instant::now();

    let mut owner = Endpoint::join(addr, join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner, clock, true);
    let mut guest = Endpoint::join(addr, join_request(b"Guest", b""), 0).unwrap();
    wait_joined_and_described(&mut guest, clock, false);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(50),
    );

    let initial = owner.joiner().description().unwrap();
    assert_eq!(&initial.parameters.mesh, b"4arm");
    assert_eq!(initial.parameters.game_type, 0);
    assert_eq!(initial.parameters.time_limit, 5 * 1800);

    assert!(guest.joiner_mut().chat(ChatTo::Player(0), b".next"));
    guest.flush();
    let denied = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Only the game owner can advance the map rotation."
    });
    assert_eq!(denied, "Only the game owner can advance the map rotation.");

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".next"));
    owner.flush();
    let next1 = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Next map: Two Armies (2arm), Last Man on the Hill."
    });
    assert_eq!(next1, "Next map: Two Armies (2arm), Last Man on the Hill.");
    assert!(!next1.contains('|') && !next1.contains('[') && !next1.contains(']'));
    let guest_saw1 = wait_for_chat_matching(&mut guest, clock, |t| {
        t == "Next map: Two Armies (2arm), Last Man on the Hill."
    });
    assert_eq!(guest_saw1, next1);
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(50),
    );
    let desc1 = owner.joiner().description().unwrap();
    assert_eq!(&desc1.parameters.mesh, b"2arm");
    assert_eq!(desc1.parameters.game_type, 2);
    assert_eq!(desc1.parameters.time_limit, 15 * 1800);

    assert!(owner.joiner_mut().chat(ChatTo::All, b"!next"));
    owner.flush();
    let next2 = wait_for_chat_matching(&mut owner, clock, |t| {
        t == "Next map: Four Armies (4arm), Body Count."
    });
    assert_eq!(next2, "Next map: Four Armies (4arm), Body Count.");
    let _ = drain_events_for(
        &mut [&mut owner, &mut guest],
        clock,
        Duration::from_millis(50),
    );
    let desc2 = owner.joiner().description().unwrap();
    assert_eq!(&desc2.parameters.mesh, b"4arm");
    assert_eq!(desc2.parameters.game_type, 0);
    assert_eq!(desc2.parameters.time_limit, 5 * 1800);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    guest.leave();
    assert!(handle.join().unwrap().is_ok());
}
