use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mandrake_common::FourCC;
use mandrake_net::endpoint::{Endpoint, Event, HostMode};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::ChatTo;
use mandrake_net::ours::{BOT_MARK, is_bot_record};
use mandrake_net::player_data::{JoinRequest, PlayerData, TFL_BUILD_NUMBER, TFL_PLAYER_VERSION};
use mandrake_net::tfl::TflWireMode;
use mandrake_rec::{CommandPayload, CommandType, WORLD_UNITS_PER_CELL};
use mandrake_server::bot::{
    BotCommandEncoder, BotDifficulty, BotMatchRoster, BotWorldView, FORMATION_LONG_LINE,
    FORMATION_LOOSE_LINE, FORMATION_SHORT_LINE, FORMATION_STAGGERED_LINE, GENERAL_HOLD,
    GENERAL_RETREAT, GENERAL_SCATTER, GENERAL_SPECIAL, GENERAL_STOP, MediaDepth,
    TARGET_FLAG_SPECIAL, TflWorldView, UnitRole,
};
use mandrake_server::config::Config;
use mandrake_server::game::{Hosted, RoomSignal, Server};
use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};
use mandrake_tfl_sim::TflSim;
use mandrake_tfl_sim::net_game::NetGame;

const COLL_ID: FourCC = FourCC(*b"coll");
const CORE_ID: FourCC = FourCC(*b"core");
const OBJE_ID: FourCC = FourCC(*b"obje");
const UNIT_MELEE: FourCC = FourCC(*b"umel");
const UNIT_ARCHER: FourCC = FourCC(*b"uarc");
const UNIT_DWARF: FourCC = FourCC(*b"udwf");
const UNIT_WIGHT: FourCC = FourCC(*b"uwgt");
const UNIT_HEALER: FourCC = FourCC(*b"uhlr");
const MONS_MELEE: FourCC = FourCC(*b"mmel");
const MONS_ARCHER: FourCC = FourCC(*b"marc");
const MONS_DWARF: FourCC = FourCC(*b"mdwf");
const MONS_WIGHT: FourCC = FourCC(*b"mwgt");
const MONS_HEALER: FourCC = FourCC(*b"mhlr");
const PROJ_SWORD: FourCC = FourCC(*b"pswd");
const PROJ_ARROW: FourCC = FourCC(*b"parw");
const PROJ_BOTTLE: FourCC = FourCC(*b"pbtl");
const PROJ_DETONATE: FourCC = FourCC(*b"pdet");
const PROJ_HEAL: FourCC = FourCC(*b"phel");

type SyntheticTag<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

fn build_gor(name: &str, checksum: u32, gor_type: i16, tags: &[SyntheticTag<'_>]) -> Vec<u8> {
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
    out[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
    out.extend_from_slice(&dir);
    out
}

fn minimal_tfl_collection() -> Vec<u8> {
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

fn minimal_tfl_core() -> Vec<u8> {
    let mut data = vec![0u8; 16];
    data[0..4].copy_from_slice(&COLL_ID.0);
    data[4..6].copy_from_slice(&1i16.to_be_bytes());
    data
}

fn minimal_tfl_object(gravity: i16) -> Vec<u8> {
    let mut data = vec![0u8; 64];
    data[0..2].copy_from_slice(&gravity.to_be_bytes());
    data
}

fn minimal_tfl_unit(mons: FourCC) -> Vec<u8> {
    let mut data = vec![0u8; 16];
    data[0..4].copy_from_slice(&mons.0);
    data[4..8].copy_from_slice(&CORE_ID.0);
    data
}

fn minimal_tfl_proj(
    flags: u32,
    speed: i16,
    damage_kind: i16,
    damage_flags: u16,
    amount: i16,
    radius: i16,
) -> Vec<u8> {
    let mut data = vec![0u8; 0xa0];
    data[0..4].copy_from_slice(&flags.to_be_bytes());
    for off in [0x04, 0x10, 0x14, 0x40, 0x64] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x0a..0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    data[0x1c..0x20].copy_from_slice(&OBJE_ID.0);
    data[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    data[0x6c..0x6e].copy_from_slice(&damage_kind.to_be_bytes());
    data[0x6e..0x70].copy_from_slice(&damage_flags.to_be_bytes());
    data[0x70..0x72].copy_from_slice(&amount.to_be_bytes());
    data[0x74..0x76].copy_from_slice(&radius.to_be_bytes());
    data
}

#[allow(clippy::too_many_arguments)]
fn minimal_tfl_mons(
    attack_flags: u16,
    proj: FourCC,
    min_range: i16,
    max_range: i16,
    velocity: i16,
    cost: i16,
    vitality: i16,
    speed: i16,
) -> Vec<u8> {
    let mut data = vec![0u8; 0x1b0];
    data[0x04..0x08].copy_from_slice(&COLL_ID.0);
    for off in (0x08..0x48).step_by(2) {
        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
    }
    data[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    data[0x0a..0x0c].copy_from_slice(&0i16.to_be_bytes());
    data[0x16..0x18].copy_from_slice(&0i16.to_be_bytes());
    data[0x7c..0x7e].copy_from_slice(&(4 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    data[0x88..0x8a].copy_from_slice(&0x0400u16.to_be_bytes());
    data[0x8a..0x8c].copy_from_slice(&speed.to_be_bytes());
    data[0x90..0x94].copy_from_slice(&OBJE_ID.0);
    data[0x94..0x96].copy_from_slice(&1i16.to_be_bytes());
    let atk = 0x98;
    data[atk..atk + 2].copy_from_slice(&0xffffu16.to_be_bytes());
    data[atk + 2..atk + 4].copy_from_slice(&attack_flags.to_be_bytes());
    data[atk + 4..atk + 8].copy_from_slice(&proj.0);
    data[atk + 8..atk + 10].copy_from_slice(&min_range.to_be_bytes());
    data[atk + 10..atk + 12].copy_from_slice(&max_range.to_be_bytes());
    data[atk + 16..atk + 18].copy_from_slice(&velocity.to_be_bytes());
    data[atk + 22..atk + 24].copy_from_slice(&15i16.to_be_bytes());
    data[0x128..0x12a].copy_from_slice(&vitality.to_be_bytes());
    data[0x13c..0x140].copy_from_slice(&[0xff; 4]);
    data[0x180..0x182].copy_from_slice(&(-1i16).to_be_bytes());
    data[0x19e..0x1a0].copy_from_slice(&cost.to_be_bytes());
    data
}

fn synthetic_tfl_mesh(
    units: &[(i16, FourCC, (i32, i32))],
    wet_cell: Option<(usize, usize)>,
) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let cw = 16usize;
    let ch = 16usize;
    let cells_len = cw * ch * 8;
    let header_size = 1024usize;
    let palette_offset = cells_len;
    let palette_len = units.len() * 32;
    let marker_offset = palette_offset + palette_len;
    let marker_len = units.len() * 64;
    let media_rows = ch * 16;
    let media_offset = marker_offset + marker_len;
    let mut media_words: Vec<i16> = Vec::new();
    let end_px = (cw * 16) as i16;
    for row in 0..media_rows {
        let tcy = row / 16;
        if let Some((wx, wy)) = wet_cell
            && tcy == wy
        {
            media_words.push((wx * 16) as i16);
            media_words.push(((wx + 1) * 16) as i16);
        }
        media_words.push(end_px);
    }
    let media_len = media_words.len() * 2;

    let mut data = vec![0u8; header_size + media_offset + media_len];
    data[0..4].copy_from_slice(b"test");
    for off in [0x04, 0x48, 0x50, 0x90, 0x94, 0x98, 0x9c, 0xa0] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    data[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    data[0x0c..0x10].copy_from_slice(&0u32.to_be_bytes());
    data[0x10..0x14].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x24..0x28].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x28..0x2c].copy_from_slice(&(palette_offset as u32).to_be_bytes());
    data[0x2c..0x30].copy_from_slice(&(palette_len as u32).to_be_bytes());
    data[0x34..0x38].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x38..0x3c].copy_from_slice(&(marker_offset as u32).to_be_bytes());
    data[0x3c..0x40].copy_from_slice(&(marker_len as u32).to_be_bytes());
    data[0xc0..0xc4].copy_from_slice(&(media_offset as u32).to_be_bytes());
    data[0xc4..0xc8].copy_from_slice(&(media_len as u32).to_be_bytes());

    if let Some((wx, wy)) = wet_cell {
        for dy in 0..=1 {
            for dx in 0..=1 {
                let cell_at = header_size + ((wy + dy) * cw + (wx + dx)) * 8;
                data[cell_at..cell_at + 2].copy_from_slice(&(-128i16).to_be_bytes());
            }
        }
        let cell_at = header_size + (wy * cw + wx) * 8;
        data[cell_at + 4] = 0x18;
        data[cell_at + 5] = 0x33;
    }

    for (idx, &(team, unit_id, (x, y))) in units.iter().enumerate() {
        let p = header_size + palette_offset + idx * 32;
        data[p..p + 2].copy_from_slice(&3i16.to_be_bytes());
        data[p + 2..p + 4].copy_from_slice(&0i16.to_be_bytes());
        data[p + 4..p + 8].copy_from_slice(&unit_id.0);
        data[p + 8..p + 10].copy_from_slice(&team.to_be_bytes());
        data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());

        let m = header_size + marker_offset + idx * 64;
        data[m..m + 4].copy_from_slice(&0u32.to_be_bytes());
        data[m + 4..m + 6].copy_from_slice(&3i16.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&(idx as i16).to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&(100 + idx as i16).to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&x.to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&y.to_be_bytes());
        data[m + 20..m + 24].copy_from_slice(&0i32.to_be_bytes());
    }

    let media_start = header_size + media_offset;
    for (i, &w) in media_words.iter().enumerate() {
        data[media_start + 2 * i..media_start + 2 * i + 2].copy_from_slice(&w.to_be_bytes());
    }
    data
}

struct SynthTflGameDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthTflGameDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-tfl-bots-{label}-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = root.join("tags");
        let films = root.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&films).unwrap();

        let coll = minimal_tfl_collection();
        let core = minimal_tfl_core();
        let obje = minimal_tfl_object(-2);
        let u_mel = minimal_tfl_unit(MONS_MELEE);
        let u_arc = minimal_tfl_unit(MONS_ARCHER);
        let u_dwf = minimal_tfl_unit(MONS_DWARF);
        let u_wgt = minimal_tfl_unit(MONS_WIGHT);
        let u_hlr = minimal_tfl_unit(MONS_HEALER);
        let p_swd = minimal_tfl_proj(0x0000_2000, 0, 1, 0, 20, 0);
        let p_arw = minimal_tfl_proj(0, 240, 1, 0, 18, 0);
        let p_btl = minimal_tfl_proj(0x0001_0000, 180, 1, 2, 120, 3 * WORLD_UNITS_PER_CELL as i16);
        let p_det = minimal_tfl_proj(0x8000_0000, 0, 1, 2, 300, 4 * WORLD_UNITS_PER_CELL as i16);
        let p_hel = minimal_tfl_proj(0x0000_2000, 0, 1, 0, -40, 0);
        let m_mel = minimal_tfl_mons(0, PROJ_SWORD, 0, WORLD_UNITS_PER_CELL as i16, 0, 2, 200, 20);
        let m_arc = minimal_tfl_mons(
            0,
            PROJ_ARROW,
            2 * WORLD_UNITS_PER_CELL as i16,
            10 * WORLD_UNITS_PER_CELL as i16,
            240,
            3,
            140,
            18,
        );
        let m_dwf = minimal_tfl_mons(
            0,
            PROJ_BOTTLE,
            2 * WORLD_UNITS_PER_CELL as i16,
            8 * WORLD_UNITS_PER_CELL as i16,
            180,
            4,
            160,
            16,
        );
        let m_wgt = minimal_tfl_mons(
            0x0040,
            PROJ_DETONATE,
            0,
            WORLD_UNITS_PER_CELL as i16,
            0,
            3,
            100,
            18,
        );
        let m_hlr = minimal_tfl_mons(
            0x0080,
            PROJ_HEAL,
            0,
            6 * WORLD_UNITS_PER_CELL as i16,
            0,
            4,
            150,
            18,
        );

        let mesh_4arm = synthetic_tfl_mesh(
            &[
                (0, UNIT_MELEE, (3 * 1024, 3 * 1024)),
                (0, UNIT_ARCHER, (3 * 1024 + 512, 3 * 1024)),
                (0, UNIT_DWARF, (3 * 1024, 3 * 1024 + 512)),
                (0, UNIT_WIGHT, (3 * 1024 + 512, 3 * 1024 + 512)),
                (0, UNIT_HEALER, (3 * 1024 + 256, 3 * 1024 + 256)),
                (1, UNIT_MELEE, (12 * 1024, 12 * 1024)),
                (2, UNIT_MELEE, (12 * 1024, 3 * 1024)),
                (3, UNIT_MELEE, (3 * 1024, 12 * 1024)),
            ],
            Some((8, 8)),
        );
        let mesh_2arm = synthetic_tfl_mesh(
            &[
                (0, UNIT_MELEE, (4 * 1024, 4 * 1024)),
                (1, UNIT_MELEE, (12 * 1024, 12 * 1024)),
            ],
            None,
        );

        let gor = build_gor(
            "gorillas",
            0x1234_5678,
            0,
            &[
                (*b".256", COLL_ID.0, "coll", &coll),
                (*b"core", CORE_ID.0, "core", &core),
                (*b"obje", OBJE_ID.0, "obje", &obje),
                (*b"unit", UNIT_MELEE.0, "umel", &u_mel),
                (*b"unit", UNIT_ARCHER.0, "uarc", &u_arc),
                (*b"unit", UNIT_DWARF.0, "udwf", &u_dwf),
                (*b"unit", UNIT_WIGHT.0, "uwgt", &u_wgt),
                (*b"unit", UNIT_HEALER.0, "uhlr", &u_hlr),
                (*b"proj", PROJ_SWORD.0, "pswd", &p_swd),
                (*b"proj", PROJ_ARROW.0, "parw", &p_arw),
                (*b"proj", PROJ_BOTTLE.0, "pbtl", &p_btl),
                (*b"proj", PROJ_DETONATE.0, "pdet", &p_det),
                (*b"proj", PROJ_HEAL.0, "phel", &p_hel),
                (*b"mons", MONS_MELEE.0, "mmel", &m_mel),
                (*b"mons", MONS_ARCHER.0, "marc", &m_arc),
                (*b"mons", MONS_DWARF.0, "mdwf", &m_dwf),
                (*b"mons", MONS_WIGHT.0, "mwgt", &m_wgt),
                (*b"mons", MONS_HEALER.0, "mhlr", &m_hlr),
                (*b"mesh", *b"4arm", "Four Armies", &mesh_4arm),
                (*b"mesh", *b"2arm", "Two Armies", &mesh_2arm),
            ],
        );
        let artsound = build_gor("ARTSOUND.GOR", 0x1111_2222, 0, &[]);
        let private = build_gor("PRIVATE.GOR", 0x3333_4444, 0, &[]);
        std::fs::write(tags_dir.join("ARTSOUND.GOR"), artsound).unwrap();
        std::fs::write(tags_dir.join("PRIVATE.GOR"), private).unwrap();
        std::fs::write(tags_dir.join("TAGS.GOR"), gor).unwrap();
        Self { root, films }
    }

    fn config(&self, map: &str, game_type: i16, max_players: i16, password: &str) -> Config {
        Config::parse(
            &format!(
                "game_kind = \"tfl\"\ndata_dir = {:?}\nfilms_dir = {:?}\nname = \"TFL Server\"\n\
                 [game]\nmap = \"{map}\"\ngame_type = {game_type}\nmax_players = {max_players}\n\
                 time_limit_minutes = 5\npassword = {password:?}\n",
                self.root.display(),
                self.films.display()
            ),
            Path::new("/"),
        )
        .unwrap()
    }
}

impl Drop for SynthTflGameDir {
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
        assert!(Instant::now() < deadline, "timed out waiting for bind");
        std::thread::sleep(Duration::from_millis(2));
    }
    let port = signal.bound_port.load(Ordering::Acquire);
    (
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        signal,
        handle,
    )
}

fn tfl_join_request(name: &[u8], password: &[u8]) -> JoinRequest {
    let mut player = PlayerData::new(name, b"Team", [0; 8]);
    player.version = TFL_PLAYER_VERSION;
    player.build = TFL_BUILD_NUMBER;
    JoinRequest {
        name: name.to_vec(),
        password: password.to_vec(),
        player,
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
fn tfl_world_view_maps_terrain_units_roles_and_executes_encoded_commands() {
    let dir = SynthTflGameDir::new("world-view");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Bots".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"4arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut p2 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    p2.net_id = 2;
    p2.field_22 = BOT_MARK;
    let game = mandrake_net::tfl::new_game(&desc, &[p1, p2], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();

    let view = TflWorldView::new(&sim);
    assert_eq!(view.current_tick(), 0);
    assert_eq!(view.ticks_per_second(), 30);
    assert_eq!(view.game_type(), 0);
    assert!(!view.is_pre_game());
    assert!(!view.is_game_over());
    assert_eq!(view.map_cells(), (32, 32));
    assert!(view.has_terrain_cells());
    assert!(view.has_terrain_heights());

    let wet_pt = (8 * 1024 + 512, 8 * 1024 + 512);
    let dry_pt = (3 * 1024 + 512, 3 * 1024 + 512);
    assert!(view.is_point_wet_for_explosives(wet_pt));
    assert!(!view.is_point_wet_for_explosives(dry_pt));
    let wet_sample = view.sample_cell_terrain(16, 16);
    assert_eq!(wet_sample.media, MediaDepth::Deep);
    assert_eq!(wet_sample.walkable_halves, 0);
    let dry_sample = view.sample_cell_terrain(6, 6);
    assert_eq!(dry_sample.media, MediaDepth::Dry);
    assert_eq!(dry_sample.walkable_halves, 2);

    let bot_info = view.resolve_player(2).expect("bot player resolved");
    let human_info = view.resolve_player(1).expect("human player resolved");
    assert_ne!(bot_info.team, human_info.team);

    let mut seen_roles = Vec::new();
    let mut dwarf_duds = false;
    for def_idx in 0..view.definition_count() {
        let profile = view.classify_definition(def_idx);
        seen_roles.push(profile.role);
        if profile.role == UnitRole::ExplosiveArtillery {
            dwarf_duds = profile.duds_in_water;
        }
    }
    assert!(seen_roles.contains(&UnitRole::MeleeVanguard));
    assert!(seen_roles.contains(&UnitRole::RangedDirect));
    assert!(seen_roles.contains(&UnitRole::ExplosiveArtillery));
    assert!(seen_roles.contains(&UnitRole::Detonator));
    assert!(seen_roles.contains(&UnitRole::HealerSupport));
    assert!(dwarf_duds, "dwarf explosive must be flagged duds_in_water");

    let bot_units: Vec<u16> = (0..view.unit_count())
        .filter_map(|s| view.unit(s))
        .filter(|u| u.is_friendly_controllable(bot_info.player_index, bot_info.team))
        .map(|u| u.id)
        .collect();
    let enemy_units: Vec<u16> = (0..view.unit_count())
        .filter_map(|s| view.unit(s))
        .filter(|u| u.is_enemy_perceivable(&view, bot_info.team))
        .map(|u| u.id)
        .collect();
    assert!(!bot_units.is_empty());
    assert!(!enemy_units.is_empty());

    assert!(view.encode_sync_formation(2).is_none());
    assert!(view.encode_inventory(2, 0, 0, &bot_units).is_none());

    let mut encoded = Vec::new();
    for form in [
        FORMATION_SHORT_LINE,
        FORMATION_LONG_LINE,
        FORMATION_LOOSE_LINE,
        FORMATION_STAGGERED_LINE,
    ] {
        encoded.push(
            view.encode_movement(
                2,
                &bot_units,
                &[(6 * 1024, 6 * 1024)],
                Some(form),
                Some(0x2000),
            )
            .expect("movement packet"),
        );
    }
    encoded.push(
        view.encode_target(2, 0, &bot_units, &enemy_units)
            .expect("target packet"),
    );
    encoded.push(
        view.encode_target(2, TARGET_FLAG_SPECIAL, &bot_units, &enemy_units)
            .expect("special target packet"),
    );
    encoded.push(
        view.encode_attack_location(2, (6 * 1024, 6 * 1024), false, &bot_units)
            .expect("attack location packet"),
    );
    for action in [
        GENERAL_STOP,
        GENERAL_SCATTER,
        GENERAL_RETREAT,
        GENERAL_SPECIAL,
        GENERAL_HOLD,
    ] {
        encoded.push(
            view.encode_general(2, action, &bot_units)
                .expect("general packet"),
        );
    }

    let mut net_game = NetGame::new(0, 0);
    for (i, mut pkt) in encoded.into_iter().enumerate() {
        pkt.tick = i as u32;
        pkt.player_index = bot_info.player_index as u8;
        net_game.queue_incoming_command(pkt);
        net_game
            .body(&mut sim)
            .expect("TflSim executes bot packet cleanly");
    }
    assert!(!net_game.out_of_sync_flag);

    let mut roster = BotMatchRoster::from_world_view_with_game_difficulty(
        &TflWorldView::new(&sim),
        game.parameters.seed,
        &[2],
        GameKind::Tfl,
        BotDifficulty::Normal,
    );
    let view_now = TflWorldView::new(&sim);
    let roster_cmds = roster.tick_view_at(&view_now, &view_now, 60);
    assert!(
        roster_cmds
            .iter()
            .all(|c| c.packet.command_type != CommandType::SyncFormation),
        "TFL bot roster must never emit SyncFormation"
    );
}

#[test]
fn tfl_world_view_reports_dying_action_13_as_dead() {
    let dir = SynthTflGameDir::new("dying-action");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Dying".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"2arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut p2 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    p2.net_id = 2;
    p2.field_22 = BOT_MARK;
    let game = mandrake_net::tfl::new_game(&desc, &[p1, p2], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();

    let slot = sim
        .monsters
        .iter()
        .position(|m| m.identifier != 0 && m.vitality > 0)
        .expect("at least one active TFL monster");
    let player_index = i16::from(sim.monsters[slot].player);
    let team = sim.monsters[slot].team;

    {
        let view = TflWorldView::new(&sim);
        let unit = view.unit(slot).expect("unit view");
        assert!(unit.alive);
        assert!(unit.controllable);
        assert!(unit.perceivable_by_enemy);
        assert!(unit.is_friendly_controllable(player_index, team));
    }

    sim.monsters[slot].action = 13;
    {
        let view = TflWorldView::new(&sim);
        let unit = view.unit(slot).expect("dying unit view");
        assert!(!unit.alive);
        assert!(!unit.controllable);
        assert!(!unit.perceivable_by_enemy);
        assert!(!unit.is_friendly_controllable(player_index, team));
        assert!(!unit.is_enemy_perceivable(&view, team + 1));
    }

    sim.monsters[slot].action = 15;
    {
        let view = TflWorldView::new(&sim);
        let unit = view.unit(slot).expect("non-dying action 15 unit view");
        assert!(unit.alive);
        assert!(unit.controllable);
        assert!(unit.perceivable_by_enemy);
    }
}

#[test]
fn tfl_lobby_bot_commands_clamping_mode_filter_and_eviction() {
    let dir = SynthTflGameDir::new("lobby");

    let server = Server::new(dir.config("4arm", 0, 16, "secret")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join_as(
        GameKind::Tfl,
        addr,
        tfl_join_request(b"Owner", b"secret"),
        0,
    )
    .unwrap();
    wait_joined_and_described(&mut owner, clock, true);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 9"));
    owner.flush();
    let clamped = wait_for_chat_matching(&mut owner, clock, |t| t.contains("clamped"));
    assert_eq!(clamped, "Bots set to 3 (clamped to max 3).");
    wait_for_bot_count(&mut owner, clock, 3);

    let bots = listed_bots(&owner);
    assert_eq!(bots.len(), 3);
    for b in &bots {
        assert_eq!(b.data.field_22, BOT_MARK);
        assert_eq!(b.data.version, TFL_PLAYER_VERSION);
        assert_eq!(b.data.build, TFL_BUILD_NUMBER);
    }

    let mut human2 = Endpoint::join_as(
        GameKind::Tfl,
        addr,
        tfl_join_request(b"Human2", b"secret"),
        0,
    )
    .unwrap();
    wait_joined_and_described(&mut human2, clock, false);
    wait_for_bot_count(&mut owner, clock, 2);

    assert!(owner.joiner_mut().chat(ChatTo::Player(0), b".bot 0"));
    owner.flush();
    wait_for_bot_count(&mut owner, clock, 0);

    signal.stop.store(true, Ordering::Release);
    owner.leave();
    human2.leave();
    assert!(handle.join().unwrap().is_ok());

    let ctf_server = Server::new(dir.config("4arm", 5, 16, "")).unwrap();
    let (addr_ctf, signal_ctf, handle_ctf) =
        spawn_lobby_server(ctf_server, Duration::from_secs(10));
    let clock_ctf = Instant::now();
    let mut owner_ctf =
        Endpoint::join_as(GameKind::Tfl, addr_ctf, tfl_join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner_ctf, clock_ctf, true);
    assert!(owner_ctf.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner_ctf.flush();
    wait_for_bot_count(&mut owner_ctf, clock_ctf, 2);
    signal_ctf.stop.store(true, Ordering::Release);
    owner_ctf.leave();
    assert!(handle_ctf.join().unwrap().is_ok());

    let mut coop_server = Server::new(dir.config("4arm", 0, 16, "")).unwrap();
    coop_server.description.parameters.options |= mandrake_common::game_options::COOPERATIVE;
    let (addr_coop, signal_coop, handle_coop) =
        spawn_lobby_server(coop_server, Duration::from_secs(10));
    let clock_coop = Instant::now();
    let mut owner_coop =
        Endpoint::join_as(GameKind::Tfl, addr_coop, tfl_join_request(b"Owner", b""), 0).unwrap();
    wait_joined_and_described(&mut owner_coop, clock_coop, true);
    assert!(owner_coop.joiner_mut().chat(ChatTo::Player(0), b".bot 2"));
    owner_coop.flush();
    let rejected = wait_for_chat_matching(&mut owner_coop, clock_coop, |t| {
        t == "Bots are only supported in non-cooperative multiplayer modes."
    });
    assert_eq!(
        rejected,
        "Bots are only supported in non-cooperative multiplayer modes."
    );
    assert_eq!(listed_bots(&owner_coop).len(), 0);
    signal_coop.stop.store(true, Ordering::Release);
    owner_coop.leave();
    assert!(handle_coop.join().unwrap().is_ok());
}

#[test]
fn tfl_stock15_wire_mode_supports_bot_seats_and_commands() {
    let dir = SynthTflGameDir::new("stock15");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Stock15".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"2arm";
    desc.parameters.game_type = 0;
    desc.parameters.max_players = 4;

    let mut host_player = PlayerData::new(b"Server", b"Server", [0; 8]);
    host_player.field_22 = mandrake_net::ours::SERVER_MARK;
    host_player.version = TFL_PLAYER_VERSION;
    let mut host = mandrake_net::endpoint::Host::new_with_mode(
        mandrake_net::endpoint::HostOptions {
            player: JoinRequest {
                name: b"Server".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc,
        },
        HostMode::tfl(TflWireMode::Stock15),
        1,
        0,
    );
    let bot_id = host
        .add_bot(b"[Bot] Mauriac", [0; 8], 10)
        .expect("Stock15 host accepts bot seat");
    assert!(host.is_bot(bot_id));
    assert_eq!(host.bot_ids(), vec![bot_id]);
    assert_eq!(host.tfl_wire(), TflWireMode::Stock15);

    host.start(100);
    let _ = host.poll(20);
    let _ = host.poll(30);
    let general_payload = vec![0, 0, 0, 0, 0, 1, 0, 100];
    assert!(host.send_bot_command(bot_id, CommandType::General.to_u8(), general_payload));
    let _ = host.poll(40);
}

#[test]
fn tfl_pick_up_encoding_inspection_and_round_trip() {
    let dir = SynthTflGameDir::new("pickup");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL PickUp".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"4arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut p2 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    p2.net_id = 2;
    p2.field_22 = BOT_MARK;
    let game = mandrake_net::tfl::new_game(&desc, &[p1, p2], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();

    let bot_info = TflWorldView::new(&sim)
        .resolve_player(2)
        .expect("bot player resolved");
    let bot_slot = sim
        .monsters
        .iter()
        .position(|m| m.identifier != 0 && m.team == bot_info.team)
        .expect("bot unit exists");
    let bot_unit_id = sim.monsters[bot_slot].identifier as u16;
    let unit_obj = &sim.objects[sim.monsters[bot_slot].object];
    let item_x = unit_obj.x + WORLD_UNITS_PER_CELL;
    let item_y = unit_obj.y;

    let mut ground_item = unit_obj.clone();
    ground_item.kind = 4;
    ground_item.identifier = 777;
    ground_item.flags = 0;
    ground_item.x = item_x;
    ground_item.y = item_y;
    ground_item.sleeping = Some(PROJ_BOTTLE);
    let obj_idx = sim.objects.len() as i16;
    sim.objects.push(ground_item);

    let view = TflWorldView::new(&sim);
    let items = view.pickable_items();
    let found = items
        .iter()
        .find(|it| it.object_index == obj_idx && it.object_identifier == 777)
        .expect("sleeping bottle must be exposed in TflWorldView::pickable_items");
    assert!(found.is_explosive);
    assert_eq!(found.position, (item_x, item_y));
    assert_eq!(
        view.can_unit_pick_up(bot_slot, found),
        sim.could_take_object(bot_slot, obj_idx as usize)
    );

    let mut pkt = view
        .encode_pick_up(2, obj_idx, 777, &[bot_unit_id])
        .expect("TFL PickUp packet");
    assert_eq!(pkt.command_type, CommandType::PickUp);
    assert!(matches!(
        pkt.payload,
        CommandPayload::PickUp(ref p)
            if p.flags == 0
                && p.object_index == obj_idx
                && p.object_identifier == 777
                && p.unit_ids == vec![bot_unit_id]
    ));

    let mut net_game = NetGame::new(0, 0);
    pkt.tick = 0;
    pkt.player_index = bot_info.player_index as u8;
    net_game.queue_incoming_command(pkt);
    net_game
        .body(&mut sim)
        .expect("TflSim executes PickUp packet cleanly");
    assert!(!net_game.out_of_sync_flag);
}

#[test]
fn tfl_bot_captain_encodes_and_executes_detach_for_teammate() {
    let dir = SynthTflGameDir::new("tfl-bot-detach");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Detach".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"2arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    desc.parameters.options |= mandrake_common::game_options::TEAMS;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 2;
    b1.team = 2;
    b1.team_locked = 1;
    b1.field_22 = BOT_MARK;
    let mut b2 = PlayerData::new(b"[Bot] Rabican", b"B", [0; 8]);
    b2.net_id = 3;
    b2.team = 2;
    b2.team_locked = 1;
    b2.field_22 = BOT_MARK;
    let game = mandrake_net::tfl::new_game(&desc, &[p1, b1, b2], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();

    let view = TflWorldView::new(&sim);
    let cap_info = view.resolve_player(2).expect("captain resolved");
    let mate_info = view.resolve_player(3).expect("teammate resolved");
    assert_eq!(cap_info.team, mate_info.team);
    assert_eq!(
        view.team_teammates(cap_info.player_index, cap_info.team),
        vec![mate_info.player_index]
    );
    assert!(view.is_team_captain(cap_info.player_index, cap_info.team));
    assert!(!view.is_team_captain(mate_info.player_index, mate_info.team));

    let cap_unit = sim
        .monsters
        .iter()
        .find(|m| {
            m.flags & 0x4000_0000 == 0
                && m.identifier != 0
                && i16::from(m.player) == cap_info.player_index
        })
        .expect("captain owns a unit")
        .identifier as u16;
    let mut pkt = view
        .encode_detach(2, mate_info.player_index, &[cap_unit])
        .expect("TFL Detach packet");
    assert_eq!(pkt.command_type.to_u8(), 10);
    assert_eq!(
        i16::from_be_bytes([pkt.raw_payload[2], pkt.raw_payload[3]]),
        mate_info.player_index
    );
    assert_eq!(
        u16::from_be_bytes([pkt.raw_payload[4], pkt.raw_payload[5]]),
        1
    );
    assert_eq!(
        u16::from_be_bytes([pkt.raw_payload[6], pkt.raw_payload[7]]),
        cap_unit
    );

    let mut net_game = NetGame::new(0, 0);
    pkt.tick = 0;
    pkt.player_index = cap_info.player_index as u8;
    net_game.queue_incoming_command(pkt);
    net_game
        .body(&mut sim)
        .expect("TflSim executes Detach packet cleanly");
    assert!(!net_game.out_of_sync_flag);

    let detached = sim
        .monsters
        .iter()
        .find(|m| m.identifier as u16 == cap_unit)
        .expect("unit still exists");
    assert_eq!(
        i16::from(detached.player),
        mate_info.player_index,
        "unit ownership must transfer to teammate in TflSim"
    );
}

#[test]
fn tfl_world_view_resolves_scavenged_satchel_and_combat_specials() {
    use mandrake_server::bot::UnitSpecialAction;

    let dir = SynthTflGameDir::new("tfl-specials");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Specials".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"2arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 2;
    b1.field_22 = BOT_MARK;
    let game = mandrake_net::tfl::new_game(&desc, &[p1, b1], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();
    let view = TflWorldView::new(&sim);

    for (slot, m) in sim.monsters.iter().enumerate() {
        if m.identifier == 0 {
            continue;
        }
        if m.definition == MONS_HEALER {
            assert!(
                view.combat_special_action(slot).is_none(),
                "healer specials must stay on healer_action, not combat_special_action"
            );
            assert!(view.satchel_trap_action(slot).is_none());
        } else if m.definition == MONS_MELEE {
            assert!(view.satchel_trap_action(slot).is_none());
            assert!(view.scavenged_item_action(slot).is_none());
        } else if m.definition == MONS_WIGHT {
            assert!(matches!(
                view.combat_special_action(slot),
                None | Some(UnitSpecialAction::ReadyUntargeted { .. })
            ));
        }
    }
}

#[test]
fn tfl_bot_submits_and_applies_pre_game_unit_trading() {
    let dir = SynthTflGameDir::new("unit-trading");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Trading".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"4arm";
    desc.parameters.game_type = 0;
    desc.parameters.options |= mandrake_common::game_options::UNIT_TRADING;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 600;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 1;
    b1.field_22 = BOT_MARK;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 2;
    let game = mandrake_net::tfl::new_game(&desc, &[b1, p1], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();

    let bot_team = sim.player_team_for_net_id(1).unwrap().1;
    let bot_player_idx = sim.player_team_for_net_id(1).unwrap().0;

    for p in &mut sim.data.mesh.palettes {
        if p.marker_type == 3 && p.team_index() == bot_team {
            p.flags |= 2;
        }
    }

    let dwarf_pal = sim
        .data
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .position(|p| p.team_index() == bot_team && p.tag_id == UNIT_DWARF);
    let melee_pal = sim
        .data
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .position(|p| p.team_index() == bot_team && p.tag_id == UNIT_MELEE);
    if let (Some(dp), Some(mp)) = (dwarf_pal, melee_pal) {
        for m in &mut sim.data.mesh.markers {
            if m.marker_type == 3 && m.palette_index as usize == dp {
                m.flags |= 1;
            }
        }
        let template = sim
            .data
            .mesh
            .markers
            .iter()
            .find(|m| m.marker_type == 3 && m.palette_index as usize == mp)
            .cloned()
            .unwrap();
        for extra in 0..4 {
            let mut m = template.clone();
            m.marker_id = 400 + extra;
            m.flags = 0;
            sim.data.mesh.markers.push(m);
        }
        let mut extra_dwarf = template;
        extra_dwarf.palette_index = dp as i16;
        extra_dwarf.marker_id = 420;
        extra_dwarf.flags = 1;
        sim.data.mesh.markers.push(extra_dwarf);
    }

    let sim_rows = sim.monster_placement_data(bot_team).unwrap().unwrap();
    let view = TflWorldView::new(&sim);
    assert!(view.is_pre_game());
    let trade_view = view
        .unit_trading_view(bot_team)
        .expect("TFL pre-game unit trading view should be available");
    assert_eq!(trade_view.rows.len(), sim_rows.len());
    for (vr, sr) in trade_view.rows.iter().zip(&sim_rows) {
        assert_eq!(vr.cost, i32::from(sr.cost));
        assert_eq!(vr.initial_count, sr.placed);
        assert_eq!(vr.min_count, sr.minimum);
        assert_eq!(vr.max_count, sr.maximum);
    }

    let mut roster =
        BotMatchRoster::with_game_difficulty(42, &[1], GameKind::Tfl, BotDifficulty::Hard);
    let cmds = roster.tick_view(&view, &view);
    let trade_cmd = cmds
        .iter()
        .find(|c| c.kind() == mandrake_tfl_sim::net_game::UNIT_ADJUSTMENT)
        .expect("hard TFL bot should emit cmd 11 unit adjustment during pre-game");
    assert!(
        cmds.iter()
            .all(|c| c.kind() == mandrake_tfl_sim::net_game::UNIT_ADJUSTMENT),
        "no movement or combat commands should be emitted during pre-game"
    );

    let mut net = NetGame::new(0, 100);
    let mut pkt = trade_cmd.packet.clone();
    pkt.tick = sim.tick;
    pkt.player_index = bot_player_idx as u8;
    net.queue_incoming_command(pkt);
    net.body(&mut sim)
        .expect("TFL sim should apply bot unit adjustment cleanly");
    assert!(!net.out_of_sync_flag);

    let view_after = TflWorldView::new(&sim);
    let second_cmds = roster.tick_view(&view_after, &view_after);
    assert!(
        second_cmds.is_empty(),
        "bot must not re-submit unit adjustment on subsequent pre-game ticks"
    );
}

#[test]
fn tfl_multi_waypoint_movement_encodes_and_applies() {
    use mandrake_rec::CommandPayload;
    use mandrake_server::bot::FORMATION_SHORT_LINE;
    use mandrake_server::bot::world::{BotCommandEncoder, BotWorldView};

    let dir = SynthTflGameDir::new("multi-wp");
    let words = mandrake_tag::tag_files::tfl_data_checksums(&dir.root, None).unwrap();
    let mut desc = mandrake_session::net::tfl_host_description(
        &mandrake_session::Text(b"TFL Multi WP".to_vec()),
        &mandrake_session::Text::default(),
        words,
    );
    desc.parameters.mesh = *b"4arm";
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 1;
    b1.field_22 = BOT_MARK;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 2;
    let game = mandrake_net::tfl::new_game(&desc, &[b1, p1], 0).unwrap();
    let film_bytes = mandrake_server::tfl_game::film(&game, words, b"", 0, &[], &[]);
    let mut sim = TflSim::network_game(&dir.root, &film_bytes).unwrap();
    let bot_player_idx = sim.player_team_for_net_id(1).unwrap().0;

    let view = TflWorldView::new(&sim);
    let unit_ids: Vec<u16> = (0..view.unit_count())
        .filter_map(|i| view.unit(i))
        .filter(|u| u.alive && u.player_index == bot_player_idx)
        .take(2)
        .map(|u| u.id)
        .collect();
    assert!(!unit_ids.is_empty());

    let waypoints = [
        (6 * 512, 6 * 512),
        (12 * 512, 8 * 512),
        (18 * 512, 14 * 512),
    ];
    let mut pkt = view
        .encode_movement(
            1,
            &unit_ids,
            &waypoints,
            Some(FORMATION_SHORT_LINE),
            Some(64),
        )
        .expect("TFL multi-waypoint movement should encode");

    match &pkt.payload {
        CommandPayload::Movement(mv) => {
            assert_eq!(mv.waypoints.len(), 3);
            assert_eq!(mv.unit_ids.len(), unit_ids.len());
        }
        other => panic!("expected CommandPayload::Movement, got {other:?}"),
    }

    let mut net = NetGame::new(0, 100);
    pkt.tick = sim.tick;
    pkt.player_index = bot_player_idx as u8;
    net.queue_incoming_command(pkt);
    net.body(&mut sim)
        .expect("TFL sim should apply multi-waypoint movement cleanly");
    assert!(!net.out_of_sync_flag);
}
