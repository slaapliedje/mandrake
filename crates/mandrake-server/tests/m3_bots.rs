use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mandrake_common::FourCC;
use mandrake_m3_sim::M3Sim;
use mandrake_m3_sim::data::{
    ATTACK_FLAG_ALWAYS_IN_RANGE, ATTACK_FLAG_SPECIAL, DAMAGE_FLAG_AREA, DAMAGE_TYPE_HEALING_M3,
    PROJ_FLAG_DETONATES_AT_CREATION, PROJ_FLAG_DETONATES_WITHOUT_TARGET,
};
use mandrake_m3_sim::net_game::NetGame;
use mandrake_net::endpoint::{Endpoint, Event};
use mandrake_net::game_description::PluginList;
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::ChatTo;
use mandrake_net::ours::{BOT_MARK, is_bot_record};
use mandrake_net::player_data::{JoinRequest, M3_BUILD_NUMBER, M3_PLAYER_VERSION, PlayerData};
use mandrake_rec::WORLD_UNITS_PER_CELL;
use mandrake_rec::m3::{
    M3_WIRE_ATTACK_LOCATION, M3_WIRE_GENERAL, M3_WIRE_MOVEMENT, M3_WIRE_PICK_UP,
    M3_WIRE_SYNC_FORMATION, M3_WIRE_TARGET, M3Command, decode_m3_command,
};
use mandrake_server::bot::{
    BotCommandEncoder, BotDifficulty, BotMatchRoster, BotWorldView, FORMATION_LONG_LINE,
    FORMATION_LOOSE_LINE, FORMATION_SHORT_LINE, FORMATION_STAGGERED_LINE, GENERAL_HOLD,
    GENERAL_RETREAT, GENERAL_SCATTER, GENERAL_SPECIAL, GENERAL_STOP, HealerAction, M3WorldView,
    MediaDepth, TARGET_FLAG_SPECIAL, UnitRole,
};
use mandrake_server::config::Config;
use mandrake_server::game::{Hosted, RoomSignal, Server};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::M3MeshHeader;
use mandrake_tag::{MapActionParameter, MapActionRecord, MeshMapActions};

const OBJE_ID: FourCC = FourCC(*b"obje");
const UNIT_MELEE: FourCC = FourCC(*b"umel");
const UNIT_ARCHER: FourCC = FourCC(*b"uarc");
const UNIT_DWARF: FourCC = FourCC(*b"udwf");
const UNIT_WIGHT: FourCC = FourCC(*b"uwgt");
const UNIT_HEALER_INSTANT: FourCC = FourCC(*b"uhli");
const UNIT_HEALER_TARGET: FourCC = FourCC(*b"uhlt");
const MONS_MELEE: FourCC = FourCC(*b"mmel");
const MONS_ARCHER: FourCC = FourCC(*b"marc");
const MONS_DWARF: FourCC = FourCC(*b"mdwf");
const MONS_WIGHT: FourCC = FourCC(*b"mwgt");
const MONS_HEALER_INSTANT: FourCC = FourCC(*b"mhli");
const MONS_HEALER_TARGET: FourCC = FourCC(*b"mhlt");
const PROJ_SWORD: FourCC = FourCC(*b"pswd");
const PROJ_ARROW: FourCC = FourCC(*b"parw");
const PROJ_BOTTLE: FourCC = FourCC(*b"pbtl");
const PROJ_DETONATE: FourCC = FourCC(*b"pdet");
const PROJ_HEAL: FourCC = FourCC(*b"phel");

struct SynthTag {
    tag_type: [u8; 4],
    tag_id: [u8; 4],
    name: &'static str,
    data: Vec<u8>,
}

fn write_dng2_monolith(
    path: &Path,
    name: &str,
    checksum: u32,
    entries: &[([u8; 4], &str)],
    tags: &[SynthTag],
) {
    let header = SBMonoHeader {
        r#type: 0,
        version: 2,
        name: encode_c_string(name),
        description: encode_c_string(""),
        entry_tag_count: entries.len() as u16,
        tag_list_count: tags.len() as u16,
        checksum: checksum.to_be_bytes(),
        flags: 1,
        size: 0,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: SBMonoHeader::SIG_DNG2,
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
            tag_type_idx: 0,
            name: encode_c_string(tag.name),
            tag_type: FourCC(tag.tag_type),
            tag_id: FourCC(tag.tag_id),
            tag_data_offset: data_offset as i32,
            tag_data_size: tag.data.len() as i32,
            user_data: 0,
            version: 2,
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

fn minimal_m3_object(gravity: i16) -> Vec<u8> {
    let mut data = vec![0u8; 64];
    data[0x04..0x06].copy_from_slice(&gravity.to_be_bytes());
    data[0x08..0x0a].copy_from_slice(&128i16.to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&0x0100i16.to_be_bytes());
    data[0x10..0x12].copy_from_slice(&256i16.to_be_bytes());
    data
}

fn minimal_m3_unit(mons: FourCC) -> Vec<u8> {
    let mut data = vec![0u8; 128];
    data[0..4].copy_from_slice(&mons.0);
    data
}

fn minimal_m3_proj(
    flags: u32,
    speed: i16,
    damage_type: i16,
    damage_flags: u16,
    damage_min: i16,
    radius_min: i16,
) -> Vec<u8> {
    let mut data = vec![0u8; 256];
    data[0..4].copy_from_slice(&flags.to_be_bytes());
    for off in [0x04, 0x10, 0x14, 0x34, 0x3c, 0x40, 0x60, 0x64, 0x78] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x1c..0x20].copy_from_slice(&OBJE_ID.0);
    data[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    data[0x68..0x6a].copy_from_slice(&damage_type.to_be_bytes());
    data[0x6a..0x6c].copy_from_slice(&damage_flags.to_be_bytes());
    data[0x6c..0x6e].copy_from_slice(&damage_min.to_be_bytes());
    data[0x70..0x72].copy_from_slice(&radius_min.to_be_bytes());
    data
}

#[allow(clippy::too_many_arguments)]
fn minimal_m3_mons(
    attack_flags: u16,
    proj: FourCC,
    min_range: i16,
    max_range: i16,
    velocity: i16,
    cost: i16,
    speed: i16,
) -> Vec<u8> {
    let mut data = vec![0u8; 1024];
    for off in [0x04, 0x08, 0x84, 0x18c, 0x1ac, 0x208, 0x220, 0x3e0] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x78..0x7a].copy_from_slice(&(6 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    data[0x7e..0x80].copy_from_slice(&speed.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&OBJE_ID.0);
    data[0x88..0x8a].copy_from_slice(&1i16.to_be_bytes());

    let atk = 0x8c;
    data[atk..atk + 2].copy_from_slice(&attack_flags.to_be_bytes());
    data[atk + 4..atk + 8].copy_from_slice(&proj.0);
    data[atk + 8..atk + 10].copy_from_slice(&min_range.to_be_bytes());
    data[atk + 10..atk + 12].copy_from_slice(&max_range.to_be_bytes());
    data[atk + 0x2e..atk + 0x30].copy_from_slice(&velocity.to_be_bytes());
    data[atk + 0x34..atk + 0x36].copy_from_slice(&15i16.to_be_bytes());

    data[0x1f6..0x1f8].copy_from_slice(&cost.to_be_bytes());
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

fn synthetic_m3_mesh(
    starting_locations: i32,
    units: &[(i16, FourCC, (i32, i32))],
    wet_cell: Option<(usize, usize)>,
    actions: &MeshMapActions,
) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let cw = 32usize;
    let ch = 32usize;
    let cells_len = cw * ch * 12;
    let header_size = M3MeshHeader::HEADER_SIZE;
    let palette_offset = cells_len;
    let palette_len = units.len() * 32;
    let marker_offset = palette_offset + palette_len;
    let marker_len = units.len() * 64;
    let action_offset = marker_offset + marker_len;
    let action_bytes = actions.to_bytes().expect("encode synthetic map actions");
    let mut data = vec![0u8; header_size + action_offset + action_bytes.len()];

    for off in [
        0x00, 0x04, 0x44, 0x48, 0x50, 0x7c, 0x8c, 0x90, 0x94, 0x98, 0x9c, 0xa0, 0xb0, 0xe4, 0x1ec,
        0x204, 0x20c, 0x210, 0x228, 0x22c, 0x230, 0x234, 0x238, 0x23c, 0x244, 0x248, 0x24c,
    ] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x08..0x0a].copy_from_slice(&submesh_w.to_be_bytes());
    data[0x0a..0x0c].copy_from_slice(&submesh_h.to_be_bytes());
    data[0x0c..0x10].copy_from_slice(&0u32.to_be_bytes());
    data[0x10..0x14].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x18..0x1c].copy_from_slice(&(header_size as u32).to_be_bytes());
    data[0x1c..0x20].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x24..0x28].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x28..0x2c].copy_from_slice(&(palette_offset as u32).to_be_bytes());
    data[0x2c..0x30].copy_from_slice(&(palette_len as u32).to_be_bytes());
    data[0x34..0x38].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x38..0x3c].copy_from_slice(&(marker_offset as u32).to_be_bytes());
    data[0x3c..0x40].copy_from_slice(&(marker_len as u32).to_be_bytes());
    data[0x54..0x58].copy_from_slice(&starting_locations.to_be_bytes());
    data[0x70..0x72].copy_from_slice(&(32 * 512i16).to_be_bytes());
    data[0x80..0x84].copy_from_slice(&(actions.actions.len() as u32).to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(action_offset as u32).to_be_bytes());
    data[0x88..0x8c].copy_from_slice(&(action_bytes.len() as u32).to_be_bytes());

    if let Some((wx, wy)) = wet_cell {
        let cell_at = header_size + (wy * cw + wx) * 12;
        data[cell_at..cell_at + 2].copy_from_slice(&(-128i16).to_be_bytes());
        data[cell_at + 4..cell_at + 6].copy_from_slice(&0x1833u16.to_be_bytes());
        data[cell_at + 8..cell_at + 10].copy_from_slice(&0i16.to_be_bytes());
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

    data[header_size + action_offset..].copy_from_slice(&action_bytes);
    data
}

struct SynthM3GameDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthM3GameDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-m3-bots-{label}-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = root.join("tags");
        let films = root.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&films).unwrap();

        let obje = minimal_m3_object(-2);
        let u_mel = minimal_m3_unit(MONS_MELEE);
        let u_arc = minimal_m3_unit(MONS_ARCHER);
        let u_dwf = minimal_m3_unit(MONS_DWARF);
        let u_wgt = minimal_m3_unit(MONS_WIGHT);
        let u_hli = minimal_m3_unit(MONS_HEALER_INSTANT);
        let u_hlt = minimal_m3_unit(MONS_HEALER_TARGET);

        let p_swd = minimal_m3_proj(PROJ_FLAG_DETONATES_AT_CREATION, 0, 1, 0, 20, 0);
        let p_arw = minimal_m3_proj(0, 240, 1, 0, 18, 0);
        let p_btl = minimal_m3_proj(
            0x0001_0000,
            180,
            0,
            DAMAGE_FLAG_AREA,
            120,
            3 * WORLD_UNITS_PER_CELL as i16,
        );
        let p_det = minimal_m3_proj(
            PROJ_FLAG_DETONATES_WITHOUT_TARGET,
            0,
            0,
            DAMAGE_FLAG_AREA,
            300,
            4 * WORLD_UNITS_PER_CELL as i16,
        );
        let p_hel = minimal_m3_proj(
            PROJ_FLAG_DETONATES_AT_CREATION,
            0,
            DAMAGE_TYPE_HEALING_M3,
            0,
            40,
            0,
        );

        let m_mel = minimal_m3_mons(0, PROJ_SWORD, 0, WORLD_UNITS_PER_CELL as i16, 0, 2, 20);
        let m_arc = minimal_m3_mons(
            0,
            PROJ_ARROW,
            2 * WORLD_UNITS_PER_CELL as i16,
            10 * WORLD_UNITS_PER_CELL as i16,
            240,
            3,
            18,
        );
        let m_dwf = minimal_m3_mons(
            0,
            PROJ_BOTTLE,
            2 * WORLD_UNITS_PER_CELL as i16,
            8 * WORLD_UNITS_PER_CELL as i16,
            180,
            4,
            16,
        );
        let m_wgt = minimal_m3_mons(
            ATTACK_FLAG_ALWAYS_IN_RANGE,
            PROJ_DETONATE,
            0,
            WORLD_UNITS_PER_CELL as i16,
            0,
            3,
            18,
        );
        let m_hli = minimal_m3_mons(
            ATTACK_FLAG_SPECIAL | ATTACK_FLAG_ALWAYS_IN_RANGE,
            PROJ_HEAL,
            0,
            6 * WORLD_UNITS_PER_CELL as i16,
            0,
            4,
            18,
        );
        let m_hlt = minimal_m3_mons(
            ATTACK_FLAG_SPECIAL,
            PROJ_HEAL,
            0,
            6 * WORLD_UNITS_PER_CELL as i16,
            0,
            4,
            18,
        );

        let mut four_arm_units = Vec::new();
        for (team, base_x, base_y) in [
            (0i16, 4 * 512, 4 * 512),
            (1i16, 22 * 512, 22 * 512),
            (2i16, 22 * 512, 4 * 512),
            (3i16, 4 * 512, 22 * 512),
        ] {
            four_arm_units.extend_from_slice(&[
                (team, UNIT_MELEE, (base_x, base_y)),
                (team, UNIT_ARCHER, (base_x + 512, base_y)),
                (team, UNIT_DWARF, (base_x, base_y + 512)),
                (team, UNIT_WIGHT, (base_x + 512, base_y + 512)),
                (team, UNIT_HEALER_INSTANT, (base_x + 1024, base_y)),
                (team, UNIT_HEALER_TARGET, (base_x + 1024, base_y + 512)),
            ]);
        }
        let mesh_4arm = synthetic_m3_mesh(4, &four_arm_units, Some((12, 12)), &empty_actions());
        let mesh_resv = synthetic_m3_mesh(
            4,
            &[
                (0, UNIT_MELEE, (4 * 512, 4 * 512)),
                (1, UNIT_MELEE, (22 * 512, 22 * 512)),
                (2, UNIT_MELEE, (22 * 512, 4 * 512)),
                (3, UNIT_MELEE, (4 * 512, 22 * 512)),
            ],
            None,
            &prta_reserve_team_action(0, 3),
        );

        let tags = vec![
            SynthTag {
                tag_type: *b"obje",
                tag_id: OBJE_ID.0,
                name: "obje",
                data: obje,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_MELEE.0,
                name: "umel",
                data: u_mel,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_ARCHER.0,
                name: "uarc",
                data: u_arc,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_DWARF.0,
                name: "udwf",
                data: u_dwf,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_WIGHT.0,
                name: "uwgt",
                data: u_wgt,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_HEALER_INSTANT.0,
                name: "uhli",
                data: u_hli,
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_HEALER_TARGET.0,
                name: "uhlt",
                data: u_hlt,
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_SWORD.0,
                name: "pswd",
                data: p_swd,
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_ARROW.0,
                name: "parw",
                data: p_arw,
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_BOTTLE.0,
                name: "pbtl",
                data: p_btl,
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_DETONATE.0,
                name: "pdet",
                data: p_det,
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_HEAL.0,
                name: "phel",
                data: p_hel,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_MELEE.0,
                name: "mmel",
                data: m_mel,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_ARCHER.0,
                name: "marc",
                data: m_arc,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_DWARF.0,
                name: "mdwf",
                data: m_dwf,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_WIGHT.0,
                name: "mwgt",
                data: m_wgt,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_HEALER_INSTANT.0,
                name: "mhli",
                data: m_hli,
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_HEALER_TARGET.0,
                name: "mhlt",
                data: m_hlt,
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"4arm",
                name: "Four Armies",
                data: mesh_4arm,
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"resv",
                name: "Reserved Army",
                data: mesh_resv,
            },
        ];

        write_dng2_monolith(
            &tags_dir.join("small.tag"),
            "small.tag",
            0x1234_5678,
            &[(*b"4arm", "Four Armies"), (*b"resv", "Reserved Army")],
            &tags,
        );
        Self { root, films }
    }

    fn config(&self, map: &str, game_type: i16, max_players: i16, password: &str) -> Config {
        Config::parse(
            &format!(
                "game_kind = \"myth3\"\ndata_dir = {:?}\nfilms_dir = {:?}\nname = \"Myth III Server\"\n\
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

impl Drop for SynthM3GameDir {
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

fn m3_join_request(name: &[u8], password: &[u8]) -> JoinRequest {
    let mut player = PlayerData::new(name, b"Team", [0; 8]);
    player.version = M3_PLAYER_VERSION;
    player.build = M3_BUILD_NUMBER;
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
fn m3_world_view_maps_terrain_units_roles_healers_flags_and_round_trips_commands() {
    let dir = SynthM3GameDir::new("world-view");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 Bots".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;

    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut p2 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    p2.net_id = 2;
    p2.field_22 = BOT_MARK;
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, p2], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header.clone()).unwrap();

    sim.mp_state.flags.register_flag(
        usize::MAX,
        None,
        -1,
        -1,
        0,
        0,
        16 * WORLD_UNITS_PER_CELL,
        16 * WORLD_UNITS_PER_CELL,
    );

    let view = M3WorldView::new(&sim);
    assert_eq!(view.current_tick(), 0);
    assert_eq!(view.ticks_per_second(), 30);
    assert_eq!(view.game_type(), 0);
    assert!(!view.is_pre_game());
    assert!(!view.is_game_over());
    assert_eq!(view.map_cells(), (32, 32));
    assert!(view.has_terrain_cells());
    assert!(view.has_terrain_heights());
    assert_eq!(view.objective_flag_count(), 1);
    let flag = view.objective_flag(0).expect("flag view");
    assert_eq!(
        flag.position,
        (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL)
    );
    assert_eq!(flag.holder_team, -1);

    let wet_pt = (
        12 * WORLD_UNITS_PER_CELL + 256,
        12 * WORLD_UNITS_PER_CELL + 256,
    );
    let dry_pt = (
        4 * WORLD_UNITS_PER_CELL + 256,
        4 * WORLD_UNITS_PER_CELL + 256,
    );
    assert!(view.is_point_wet_for_explosives(wet_pt));
    assert!(!view.is_point_wet_for_explosives(dry_pt));
    let wet_sample = view.sample_cell_terrain(12, 12);
    assert_eq!(wet_sample.media, MediaDepth::Deep);
    assert_eq!(wet_sample.walkable_halves, 0);
    let dry_sample = view.sample_cell_terrain(4, 4);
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

    let instant_slot = sim
        .monsters
        .iter()
        .position(|m| m.monster_tag == MONS_HEALER_INSTANT)
        .expect("instant healer spawned");
    let target_slot = sim
        .monsters
        .iter()
        .position(|m| m.monster_tag == MONS_HEALER_TARGET)
        .expect("targeted healer spawned");
    assert_eq!(
        view.healer_action(instant_slot),
        Some(HealerAction::Ready { untargeted: true })
    );
    assert_eq!(
        view.healer_action(target_slot),
        Some(HealerAction::Ready { untargeted: false })
    );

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

    assert!(view.encode_inventory(2, 0, 0, &bot_units).is_none());

    let sync_pkt = view
        .encode_sync_formation(2)
        .expect("M3 SyncFormation packet");
    assert_eq!(sync_pkt.command_type.to_u8(), M3_WIRE_SYNC_FORMATION);
    assert!(matches!(
        decode_m3_command(&sync_pkt),
        Some(M3Command::SyncFormation(_))
    ));

    let mut encoded = vec![sync_pkt];
    for form in [
        FORMATION_SHORT_LINE,
        FORMATION_LONG_LINE,
        FORMATION_LOOSE_LINE,
        FORMATION_STAGGERED_LINE,
    ] {
        let pkt = view
            .encode_movement(
                2,
                &bot_units,
                &[(8 * WORLD_UNITS_PER_CELL, 8 * WORLD_UNITS_PER_CELL)],
                Some(form),
                Some(0x2000),
            )
            .expect("movement packet");
        assert_eq!(pkt.command_type.to_u8(), M3_WIRE_MOVEMENT);
        assert!(matches!(
            decode_m3_command(&pkt),
            Some(M3Command::Movement(_))
        ));
        encoded.push(pkt);
    }

    let tgt_pkt = view
        .encode_target(2, 0, &bot_units, &enemy_units)
        .expect("target packet");
    assert_eq!(tgt_pkt.command_type.to_u8(), M3_WIRE_TARGET);
    assert!(matches!(
        decode_m3_command(&tgt_pkt),
        Some(M3Command::Target(_))
    ));
    encoded.push(tgt_pkt);

    let spec_tgt_pkt = view
        .encode_target(2, TARGET_FLAG_SPECIAL, &bot_units, &enemy_units)
        .expect("special target packet");
    assert!(matches!(
        decode_m3_command(&spec_tgt_pkt),
        Some(M3Command::Target(t)) if t.flags == TARGET_FLAG_SPECIAL
    ));
    encoded.push(spec_tgt_pkt);

    let atk_loc_pkt = view
        .encode_attack_location(
            2,
            (8 * WORLD_UNITS_PER_CELL, 8 * WORLD_UNITS_PER_CELL),
            false,
            &bot_units,
        )
        .expect("attack location packet");
    assert_eq!(atk_loc_pkt.command_type.to_u8(), M3_WIRE_ATTACK_LOCATION);
    assert!(matches!(
        decode_m3_command(&atk_loc_pkt),
        Some(M3Command::AttackLocation(_))
    ));
    encoded.push(atk_loc_pkt);

    for action in [
        GENERAL_STOP,
        GENERAL_SCATTER,
        GENERAL_RETREAT,
        GENERAL_SPECIAL,
        GENERAL_HOLD,
    ] {
        let pkt = view
            .encode_general(2, action, &bot_units)
            .expect("general packet");
        assert_eq!(pkt.command_type.to_u8(), M3_WIRE_GENERAL);
        assert!(matches!(
            decode_m3_command(&pkt),
            Some(M3Command::General(g)) if g.action == action
        ));
        encoded.push(pkt);
    }

    let mut net_game = NetGame::new(0, 0);
    for (i, mut pkt) in encoded.into_iter().enumerate() {
        pkt.tick = i as u32;
        pkt.player_index = bot_info.player_index as u8;
        net_game.queue_incoming_command(pkt);
        net_game
            .body(&mut sim)
            .expect("M3Sim executes bot packet cleanly");
    }
    assert!(!net_game.out_of_sync_flag);

    let mut roster = BotMatchRoster::from_world_view_with_difficulty(
        &M3WorldView::new(&sim),
        header.initial_seed,
        &[2],
        BotDifficulty::Normal,
    );
    let view_now = M3WorldView::new(&sim);
    let roster_cmds = roster.tick_view_at(&view_now, &view_now, 60);
    assert!(
        roster_cmds
            .iter()
            .any(|c| c.packet.command_type.to_u8() == M3_WIRE_SYNC_FORMATION),
        "M3 bot roster must emit SyncFormation on first tick"
    );
}

#[test]
fn m3_lobby_bot_commands_reserved_slots_mode_filter_and_eviction() {
    let dir = SynthM3GameDir::new("lobby");

    let server = Server::new(dir.config("4arm", 0, 16, "secret")).unwrap();
    let (addr, signal, handle) = spawn_lobby_server(server, Duration::from_secs(10));
    let clock = Instant::now();

    let mut owner = Endpoint::join_as(
        GameKind::Myth3,
        addr,
        m3_join_request(b"Owner", b"secret"),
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
        assert_eq!(b.data.version, M3_PLAYER_VERSION);
        assert_eq!(b.data.build, M3_BUILD_NUMBER);
    }

    let mut human2 = Endpoint::join_as(
        GameKind::Myth3,
        addr,
        m3_join_request(b"Human2", b"secret"),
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

    let resv_server = Server::new(dir.config("resv", 0, 16, "")).unwrap();
    let (addr_resv, signal_resv, handle_resv) =
        spawn_lobby_server(resv_server, Duration::from_secs(10));
    let clock_resv = Instant::now();
    let mut owner_resv = Endpoint::join_as(
        GameKind::Myth3,
        addr_resv,
        m3_join_request(b"Owner", b""),
        0,
    )
    .unwrap();
    wait_joined_and_described(&mut owner_resv, clock_resv, true);
    assert!(owner_resv.joiner_mut().chat(ChatTo::All, b"!bot 9"));
    owner_resv.flush();
    let resv_clamped = wait_for_chat_matching(&mut owner_resv, clock_resv, |t| {
        t.contains("clamped to max 2")
    });
    assert_eq!(resv_clamped, "Bots set to 2 (clamped to max 2).");
    wait_for_bot_count(&mut owner_resv, clock_resv, 2);
    signal_resv.stop.store(true, Ordering::Release);
    owner_resv.leave();
    assert!(handle_resv.join().unwrap().is_ok());

    let ctf_server = Server::new(dir.config("4arm", 5, 16, "")).unwrap();
    let (addr_ctf, signal_ctf, handle_ctf) =
        spawn_lobby_server(ctf_server, Duration::from_secs(10));
    let clock_ctf = Instant::now();
    let mut owner_ctf =
        Endpoint::join_as(GameKind::Myth3, addr_ctf, m3_join_request(b"Owner", b""), 0).unwrap();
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
    let mut owner_coop = Endpoint::join_as(
        GameKind::Myth3,
        addr_coop,
        m3_join_request(b"Owner", b""),
        0,
    )
    .unwrap();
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
fn m3_pick_up_encoding_inspection_and_round_trip() {
    let dir = SynthM3GameDir::new("pickup");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 PickUp".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;

    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut p2 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    p2.net_id = 2;
    p2.field_22 = BOT_MARK;
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, p2], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header).unwrap();

    let bot_info = M3WorldView::new(&sim)
        .resolve_player(2)
        .expect("bot player resolved");
    let bot_slot = sim
        .monsters
        .iter()
        .position(|m| m.alive && m.identifier != 0 && m.team == bot_info.team)
        .expect("bot unit exists");
    let bot_unit_id = sim.monsters[bot_slot].identifier as u16;
    let unit_obj = sim.objects[sim.monsters[bot_slot].object_index].clone();
    let item_x = unit_obj.x + WORLD_UNITS_PER_CELL;
    let item_y = unit_obj.y;

    let mut ground_item = unit_obj;
    ground_item.owner_type = 4;
    ground_item.dormant_proj_tag = Some(PROJ_BOTTLE);
    ground_item.active_proj_tag = None;
    ground_item.identifier = 888;
    ground_item.flags = 0;
    ground_item.x = item_x;
    ground_item.y = item_y;
    let obj_idx = sim.objects.len() as i16;
    sim.objects.push(ground_item);

    let view = M3WorldView::new(&sim);
    let items = view.pickable_items();
    let found = items
        .iter()
        .find(|it| it.object_index == obj_idx && it.object_identifier == 888)
        .expect("dormant bottle must be exposed in M3WorldView::pickable_items");
    assert!(found.is_explosive);
    assert_eq!(found.position, (item_x, item_y));
    let expected_can_pick_up = mandrake_m3_sim::monsters::monster_could_pick_up_object(
        &sim.data,
        &sim.objects,
        &sim.monsters,
        bot_slot,
        obj_idx as usize,
        sim.objects[obj_idx as usize].generation,
    );
    assert_eq!(
        view.can_unit_pick_up(bot_slot, found),
        expected_can_pick_up != 0 && expected_can_pick_up != 3
    );

    let mut pkt = view
        .encode_pick_up(2, obj_idx, 888, &[bot_unit_id])
        .expect("M3 PickUp packet");
    assert_eq!(pkt.command_type.to_u8(), M3_WIRE_PICK_UP);
    assert!(matches!(
        decode_m3_command(&pkt),
        Some(M3Command::PickUp(p))
            if p.flags == 0
                && p.object_index == obj_idx
                && p.object_identifier == 888
                && p.unit_ids == vec![bot_unit_id]
    ));

    let mut net_game = NetGame::new(0, 0);
    pkt.tick = 0;
    pkt.player_index = bot_info.player_index as u8;
    net_game.queue_incoming_command(pkt);
    net_game
        .body(&mut sim)
        .expect("M3Sim executes PickUp packet cleanly");
    assert!(!net_game.out_of_sync_flag);
}

#[test]
fn m3_bot_captain_encodes_and_executes_detach_for_teammate() {
    use mandrake_rec::m3::{M3_WIRE_DETACH, M3Command, decode_m3_command};

    let dir = SynthM3GameDir::new("m3-bot-detach");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 Detach".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    desc.parameters.options |= mandrake_common::game_options::TEAMS;
    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    server.flags = mandrake_net::lobby::FLAG_NO_TEAM_CHANGE;
    server.field_22 = mandrake_net::ours::SERVER_MARK;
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
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, b1, b2], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header).unwrap();

    let view = M3WorldView::new(&sim);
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
        .find(|m| m.alive && m.identifier != 0 && m.team == cap_info.team)
        .expect("captain team has a unit")
        .identifier as u16;
    let mut pkt = view
        .encode_detach(2, mate_info.player_index, &[cap_unit])
        .expect("M3 Detach packet");
    assert_eq!(pkt.command_type.to_u8(), M3_WIRE_DETACH);
    assert!(matches!(
        decode_m3_command(&pkt),
        Some(M3Command::Detach(d))
            if d.flags == 0
                && d.target_player == mate_info.player_index
                && d.unit_ids == vec![cap_unit]
    ));

    let mut net_game = NetGame::new(0, 0);
    pkt.tick = 0;
    pkt.player_index = cap_info.player_index as u8;
    net_game.queue_incoming_command(pkt);
    net_game
        .body(&mut sim)
        .expect("M3Sim executes Detach packet cleanly");
    assert!(!net_game.out_of_sync_flag);

    let detached = sim
        .monsters
        .iter()
        .find(|m| m.identifier as u16 == cap_unit)
        .expect("unit still exists");
    assert_eq!(
        detached.owner_player, mate_info.player_index,
        "unit ownership must transfer to teammate in M3Sim"
    );
}

#[test]
fn m3_world_view_resolves_satchel_scavenged_and_combat_specials() {
    use mandrake_m3_sim::data::{
        ATTACK_FLAG_ALWAYS_IN_RANGE, ATTACK_FLAG_USES_AMMO, ArtifactDef, MonsterAttackDef,
    };
    use mandrake_server::bot::UnitSpecialAction;

    let dir = SynthM3GameDir::new("m3-bot-specials");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 Specials".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.game_type = 0;
    desc.parameters.time_limit = 9_000;
    desc.parameters.planning_time = 0;
    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    server.flags = mandrake_net::lobby::FLAG_NO_TEAM_CHANGE;
    server.field_22 = mandrake_net::ours::SERVER_MARK;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 2;
    b1.field_22 = BOT_MARK;
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, b1], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header).unwrap();

    let bot_slot = sim
        .monsters
        .iter()
        .position(|m| m.alive && m.identifier != 0 && m.monster_tag == MONS_MELEE)
        .expect("alive melee unit in M3Sim");

    let satchel_atk = MonsterAttackDef {
        flags: 0x0080 | ATTACK_FLAG_USES_AMMO,
        projectile: Some(PROJ_BOTTLE),
        min_range: 0,
        max_range: (2 * WORLD_UNITS_PER_CELL) as i16,
        velocity: 128,
        mana_cost: 0,
        ..Default::default()
    };
    let targeted_special = MonsterAttackDef {
        flags: 0x0080,
        projectile: Some(PROJ_BOTTLE),
        min_range: 0,
        max_range: (10 * WORLD_UNITS_PER_CELL) as i16,
        velocity: 256,
        mana_cost: 20,
        ..Default::default()
    };
    let instant_special = MonsterAttackDef {
        flags: 0x0080 | ATTACK_FLAG_ALWAYS_IN_RANGE,
        projectile: Some(PROJ_BOTTLE),
        min_range: 0,
        max_range: (4 * WORLD_UNITS_PER_CELL) as i16,
        velocity: 0,
        mana_cost: 0,
        ..Default::default()
    };

    let arti_tag = FourCC(*b"abtl");
    sim.data.artifact_defs.insert(
        arti_tag,
        ArtifactDef {
            initial_charges: 0,
            attack: targeted_special,
            ..Default::default()
        },
    );

    if let Some(def) = sim.data.monster_defs.get_mut(&MONS_MELEE) {
        def.attacks[1] = satchel_atk;
        def.attacks[2] = targeted_special;
    }
    sim.monsters[bot_slot].ammo_remaining = 2;
    sim.monsters[bot_slot].mana = 40;
    sim.monsters[bot_slot].carried_artifact = Some(arti_tag);

    let view = M3WorldView::new(&sim);
    assert!(matches!(
        view.satchel_trap_action(bot_slot),
        Some(UnitSpecialAction::ReadyTargeted {
            attack_location_only: true,
            use_special_flag: true,
            ..
        })
    ));
    assert!(matches!(
        view.scavenged_item_action(bot_slot),
        Some(UnitSpecialAction::ReadyTargeted {
            use_special_flag: true,
            ..
        })
    ));
    assert!(matches!(
        view.combat_special_action(bot_slot),
        Some(UnitSpecialAction::ReadyTargeted {
            use_special_flag: true,
            ..
        })
    ));

    sim.monsters[bot_slot].ammo_remaining = 0;
    sim.monsters[bot_slot].carried_artifact = None;
    if let Some(def) = sim.data.monster_defs.get_mut(&MONS_MELEE) {
        def.attacks = [
            instant_special,
            MonsterAttackDef::default(),
            MonsterAttackDef::default(),
            MonsterAttackDef::default(),
        ];
    }
    let view2 = M3WorldView::new(&sim);
    assert!(view2.satchel_trap_action(bot_slot).is_none());
    assert!(view2.scavenged_item_action(bot_slot).is_none());
    assert!(matches!(
        view2.combat_special_action(bot_slot),
        Some(UnitSpecialAction::ReadyUntargeted {
            friendly_fire_hazard: true,
            ..
        })
    ));
}

#[test]
fn m3_bot_submits_and_applies_pre_game_unit_trading() {
    use mandrake_rec::m3::M3_WIRE_UNIT_ADJUSTMENT;

    let dir = SynthM3GameDir::new("unit-trading");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 Trading".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.options |= mandrake_common::game_options::UNIT_TRADING;
    desc.parameters.planning_time = 600;
    desc.parameters.time_limit = 9_000;
    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    server.flags = mandrake_net::lobby::FLAG_NO_TEAM_CHANGE;
    server.field_22 = mandrake_net::ours::SERVER_MARK;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 2;
    b1.field_22 = BOT_MARK;
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, b1], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header).unwrap();

    let bot_info = M3WorldView::new(&sim).resolve_player(2).unwrap();
    let bot_team = bot_info.team;

    for p in &mut sim.data.mesh.mesh.palettes {
        if p.marker_type == 3 && p.team_index() == bot_team {
            p.flags |= 2;
        }
    }
    let dwarf_pal = sim
        .data
        .mesh
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .position(|p| p.team_index() == bot_team && p.tag_id == UNIT_DWARF);
    let melee_pal = sim
        .data
        .mesh
        .mesh
        .palettes
        .iter()
        .filter(|p| p.marker_type == 3)
        .position(|p| p.team_index() == bot_team && p.tag_id == UNIT_MELEE);
    if let (Some(dp), Some(mp)) = (dwarf_pal, melee_pal) {
        for m in &mut sim.data.mesh.mesh.markers {
            if m.marker_type == 3 && m.palette_index as usize == dp {
                m.flags |= 1;
            }
        }
        let template = sim
            .data
            .mesh
            .mesh
            .markers
            .iter()
            .find(|m| m.marker_type == 3 && m.palette_index as usize == mp)
            .cloned()
            .unwrap();
        for extra in 0..4 {
            let mut m = template.clone();
            m.marker_id = 500 + extra;
            m.flags = 0;
            sim.data.mesh.mesh.markers.push(m);
        }
        let mut extra_dwarf = template;
        extra_dwarf.palette_index = dp as i16;
        extra_dwarf.marker_id = 520;
        extra_dwarf.flags = 1;
        sim.data.mesh.mesh.markers.push(extra_dwarf);
    }
    sim.mp_state.init_unit_trading(&sim.data);

    let view = M3WorldView::new(&sim);
    assert!(view.is_pre_game());
    let trade_view = view
        .unit_trading_view(bot_team)
        .expect("M3 pre-game unit trading view should be available");
    assert!(!trade_view.already_applied);

    let mut roster =
        BotMatchRoster::with_game_difficulty(42, &[2], GameKind::Myth3, BotDifficulty::Hard);
    let cmds = roster.tick_view(&view, &view);
    let trade_cmd = cmds
        .iter()
        .find(|c| c.kind() == M3_WIRE_UNIT_ADJUSTMENT)
        .expect("hard M3 bot should emit cmd 13 unit adjustment during pre-game");
    assert!(
        cmds.iter()
            .all(|c| c.kind() == M3_WIRE_SYNC_FORMATION || c.kind() == M3_WIRE_UNIT_ADJUSTMENT),
        "only sync formation and unit adjustment are allowed during pre-game"
    );

    let decoded =
        decode_m3_command(&trade_cmd.packet).expect("M3 unit adjustment payload must decode");
    assert!(matches!(decoded, M3Command::UnitAdjustment(_)));

    let mut net = NetGame::new(0, 100);
    let mut pkt = trade_cmd.packet.clone();
    pkt.tick = sim.tick;
    pkt.player_index = bot_info.player_index as u8;
    net.queue_incoming_command(pkt);
    net.body(&mut sim)
        .expect("M3 sim should apply bot unit adjustment cleanly");

    let state_after = sim.unit_trading_state(bot_team).unwrap();
    assert!(
        state_after.unit_trading_applied,
        "M3 sim should mark unit_trading_applied after executing bot trade"
    );
}

#[test]
fn m3_multi_waypoint_movement_encodes_and_applies() {
    use mandrake_server::bot::FORMATION_SHORT_LINE;
    use mandrake_server::bot::world::{BotCommandEncoder, BotWorldView};

    let dir = SynthM3GameDir::new("multi-wp");
    let checksum = mandrake_session::m3::m3_dir_foundation_checksum(&dir.root);
    let mut desc = mandrake_session::net::m3_host_description(
        &mandrake_session::Text(b"M3 Multi WP".to_vec()),
        &mandrake_session::Text::default(),
        checksum,
        Some((FourCC(*b"4arm"), b"Four Armies")),
        PluginList::default(),
    );
    desc.parameters.time_limit = 9_000;
    let mut server = PlayerData::new(b"Server", b"Server", [0; 8]);
    server.net_id = 0;
    server.flags = mandrake_net::lobby::FLAG_NO_TEAM_CHANGE;
    server.field_22 = mandrake_net::ours::SERVER_MARK;
    let mut p1 = PlayerData::new(b"Human", b"H", [0; 8]);
    p1.net_id = 1;
    let mut b1 = PlayerData::new(b"[Bot] Mauriac", b"B", [0; 8]);
    b1.net_id = 2;
    b1.field_22 = BOT_MARK;
    let header = mandrake_net::m3::new_game(&desc, &[server, p1, b1], 0).unwrap();
    let archive = mandrake_tag::m3::open_m3_tags(&dir.root).unwrap();
    let mut sim = M3Sim::new_network(&archive, header).unwrap();

    let view = M3WorldView::new(&sim);
    let bot_info = view.resolve_player(2).unwrap();
    let unit_ids: Vec<u16> = (0..view.unit_count())
        .filter_map(|i| view.unit(i))
        .filter(|u| u.alive && u.player_index == bot_info.player_index)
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
            2,
            &unit_ids,
            &waypoints,
            Some(FORMATION_SHORT_LINE),
            Some(64),
        )
        .expect("M3 multi-waypoint movement should encode");

    let decoded = decode_m3_command(&pkt).expect("M3 multi-waypoint movement must decode");
    match decoded {
        M3Command::Movement(mv) => {
            assert_eq!(mv.waypoints.len(), 3);
            assert_eq!(mv.unit_ids.len(), unit_ids.len());
        }
        other => panic!("expected M3Command::Movement, got {other:?}"),
    }

    let mut net = NetGame::new(0, 100);
    pkt.tick = sim.tick;
    pkt.player_index = bot_info.player_index as u8;
    net.queue_incoming_command(pkt);
    net.body(&mut sim)
        .expect("M3 sim should apply multi-waypoint movement cleanly");
}
