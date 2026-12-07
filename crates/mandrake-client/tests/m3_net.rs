#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

use mandrake_client::m3::net::{encode_rename_payload, queue_rename, queue_sync_formation};
use mandrake_client::settings::{
    load_m3_net_settings, load_net_settings, save_m3_net_settings, save_net_settings,
};
use mandrake_m3_sim::net_game::NetGame;
use mandrake_rec::CommandPacket;
use mandrake_rec::m3::{M3Command, decode_m3_command};
use mandrake_session::Text;

#[cfg(feature = "slow-tests")]
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
#[cfg(feature = "slow-tests")]
use std::path::Path;
#[cfg(feature = "slow-tests")]
use std::time::{Duration, Instant};

#[cfg(feature = "slow-tests")]
use clap::Parser;
#[cfg(feature = "slow-tests")]
use mandrake_client::args::Args;
#[cfg(feature = "slow-tests")]
use mandrake_client::m3::net::{M3NetWindow, encode_player_command, run_peer_with};
#[cfg(feature = "slow-tests")]
use mandrake_client::m3_menu::{M3Launch, M3Menus, film_pages_from_sim};
#[cfg(feature = "slow-tests")]
use mandrake_common::{FourCC, game_options};
#[cfg(feature = "slow-tests")]
use mandrake_m3_sim::{M3GameOutcomeKind, M3PlayerCommand, M3Sim};
#[cfg(feature = "slow-tests")]
use mandrake_net::endpoint::{Endpoint, Event, HostOptions};
#[cfg(feature = "slow-tests")]
use mandrake_net::game_description::PluginList;
#[cfg(feature = "slow-tests")]
use mandrake_net::lobby::code;
#[cfg(feature = "slow-tests")]
use mandrake_net::m3::M3_HOST_OBSERVER;
#[cfg(feature = "slow-tests")]
use mandrake_net::player_data::{JoinRequest, PlayerData};
#[cfg(feature = "slow-tests")]
use mandrake_rec::m3::{
    M3_WIRE_CHAT, M3_WIRE_DROP_PLAYER, M3_WIRE_UNIT_ADJUSTMENT, M3Recording, M3RecordingHeader,
};
#[cfg(feature = "slow-tests")]
use mandrake_session::m3::m3_dir_foundation_checksum;
#[cfg(feature = "slow-tests")]
use mandrake_session::net::{NetScreen, m3_host_description};
#[cfg(feature = "slow-tests")]
use mandrake_session::net_game::{NetLoop, NetSim, PollClock};
#[cfg(feature = "slow-tests")]
use mandrake_session::{Action, Overlay, PostgameReport, Screen, UiEvent};
#[cfg(feature = "slow-tests")]
use mandrake_tag::m3::open_m3_tags;

#[cfg(feature = "slow-tests")]
#[path = "../../mandrake-common/tests/support/require_data.rs"]
mod test_data;

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "mandrake-m3-net-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[test]
fn m3_net_settings_table_persists_independently_of_myth2() {
    let dir = temp_dir("settings");
    let path = dir.join("mandrake.toml");

    let base = mandrake_session::net::NetSettings {
        name: Text(b"Myth2".to_vec()),
        team: Text(b"Myth2Team".to_vec()),
        icon: 1,
        colors: [100, 200, 300, 0, 400, 500, 600, 0],
        port: 3453,
        address: Text(b"127.0.0.1:3453".to_vec()),
    };
    save_net_settings(&path, &base).unwrap();
    assert_eq!(load_m3_net_settings(&path).unwrap(), base);

    let m3 = mandrake_session::net::NetSettings {
        name: Text(b"Connacht".to_vec()),
        team: Text(b"WolfAge".to_vec()),
        icon: 7,
        colors: [0x1111, 0x2222, 0x3333, 0, 0x4444, 0x5555, 0x6666, 0],
        port: 3477,
        address: Text(b"10.1.2.3:3477".to_vec()),
    };
    save_m3_net_settings(&path, &m3).unwrap();
    assert_eq!(load_m3_net_settings(&path).unwrap(), m3);
    assert_eq!(load_net_settings(&path).unwrap(), base);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m3_outgoing_wire_commands_encode_and_decode_round_trip() {
    let mut net = NetGame::new(0, 0);
    net.queue_chat(false, "hello all");
    net.queue_chat(true, "flank left");
    net.queue_detach(0, 1, &[101, 102]);
    net.queue_unit_adjustment(&[4, 2, 0]);
    net.queue_ally(0, 1);
    net.queue_sketch(1, &[0x1020, 0x1122]);
    queue_rename(&mut net, 42, "Alric");
    let formation_fields = [1i16; 20];
    queue_sync_formation(&mut net, &formation_fields);

    let pkts = net.take_outgoing_commands();
    assert_eq!(pkts.len(), 8);

    match decode_m3_command(&pkts[0]) {
        Some(M3Command::Chat(c)) => {
            assert!(!c.team_only());
            assert_eq!(c.message, "hello all");
        }
        other => panic!("expected Chat, got {other:?}"),
    }
    match decode_m3_command(&pkts[1]) {
        Some(M3Command::Chat(c)) => {
            assert!(c.team_only());
            assert_eq!(c.message, "flank left");
        }
        other => panic!("expected team Chat, got {other:?}"),
    }
    match decode_m3_command(&pkts[2]) {
        Some(M3Command::Detach(d)) => {
            assert_eq!(d.target_player, 1);
            assert_eq!(d.unit_ids, vec![101, 102]);
        }
        other => panic!("expected Detach, got {other:?}"),
    }
    match decode_m3_command(&pkts[3]) {
        Some(M3Command::UnitAdjustment(u)) => {
            assert_eq!(u.counts, vec![4, 2, 0]);
        }
        other => panic!("expected UnitAdjustment, got {other:?}"),
    }
    match decode_m3_command(&pkts[4]) {
        Some(M3Command::Ally(a)) => {
            assert_eq!((a.team, a.other_team), (0, 1));
        }
        other => panic!("expected Ally, got {other:?}"),
    }
    match decode_m3_command(&pkts[5]) {
        Some(M3Command::Sketch(s)) => {
            assert_eq!(s.flags, 1);
            assert_eq!(s.points, vec![0x1020, 0x1122]);
        }
        other => panic!("expected Sketch, got {other:?}"),
    }
    match decode_m3_command(&pkts[6]) {
        Some(M3Command::Rename(r)) => {
            assert_eq!(r.unit_id, 42);
            assert_eq!(r.name, "Alric");
        }
        other => panic!("expected Rename, got {other:?}"),
    }
    match decode_m3_command(&pkts[7]) {
        Some(M3Command::SyncFormation(f)) => assert_eq!(f, formation_fields),
        other => panic!("expected SyncFormation, got {other:?}"),
    }

    let rename_raw = encode_rename_payload(7, "Damas");
    let pkt = CommandPacket::parse(10, 0, mandrake_rec::m3::M3_WIRE_RENAME, &rename_raw);
    match decode_m3_command(&pkt) {
        Some(M3Command::Rename(r)) => {
            assert_eq!(r.unit_id, 7);
            assert_eq!(r.name, "Damas");
        }
        other => panic!("expected Rename, got {other:?}"),
    }
}
