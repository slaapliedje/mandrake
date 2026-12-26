use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mandrake_common::{FourCC, NativeVfs};
use mandrake_net::endpoint::{Endpoint, Event};
use mandrake_net::game_description::GameDescription;
use mandrake_net::lobby::{ChatTo, code};
use mandrake_net::ours::{Ours, is_bot_record};
use mandrake_net::player_data::{JoinRequest, PlayerData};
use mandrake_rec::{CommandPayload, CommandType, Recording, WORLD_UNITS_PER_CELL};
use mandrake_server::bot::{
    FORMATION_SHORT_LINE, GAME_TYPE_BODY_COUNT, GAME_TYPE_KING_OF_THE_HILL,
    GAME_TYPE_LAST_MAN_ON_THE_HILL, GENERAL_HOLD, encode_general, encode_movement,
};
use mandrake_server::config::Config;
use mandrake_server::game::{Hosted, Pace, RoomSignal, Server, SimNet, start_sim_as};
use mandrake_session::net_game::{NetLoop, PollClock};
use mandrake_sim::engine_rng::GameParameters;
use mandrake_sim::formations::FormationDefinition;
use mandrake_sim::game_speed::{GameMode, GameSpeed, NORMAL_INDEX, NetGate};
use mandrake_sim::net_game::NetRole;
use mandrake_sim::{MapSource, SYNC_SNAPSHOT_TICKS, SetupRole, Simulation};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::projectile::{PROJECTILE_DEFINITION_SIZE, PROJECTILE_FLAG_DETONATES_AT_CREATION};
use mandrake_tag::tag_files::TYPE_PATCH;
use mandrake_tag::tagset::TYPE_FOUNDATION;
use mandrake_tag::{MeshMapActions, MeshTag, TagArchive, engine_tag_files};

const COLL_ID: FourCC = FourCC(*b"coll");
const CORE_ID: FourCC = FourCC(*b"core");
const OBJE_UNIT_ID: FourCC = FourCC(*b"obju");
const OBJE_PROJ_ID: FourCC = FourCC(*b"objp");
const PROJ_SWORD_ID: FourCC = FourCC(*b"pswd");
const PROJ_ARROW_ID: FourCC = FourCC(*b"parw");
const MONS_WARRIOR_ID: FourCC = FourCC(*b"mwrr");
const MONS_ARCHER_ID: FourCC = FourCC(*b"marc");
const UNIT_WARRIOR_ID: FourCC = FourCC(*b"uwrr");
const UNIT_ARCHER_ID: FourCC = FourCC(*b"uarc");
const SCEN_KOTH_FLAG_ID: FourCC = FourCC(*b"sfko");
const SCEN_LMOTH_FLAG_ID: FourCC = FourCC(*b"sflm");
const MESH_THREE_HILLS_ID: [u8; 4] = *b"3hil";

fn synthetic_collection_bytes(seq_count: usize) -> Vec<u8> {
    let base = 320usize;
    let bitmap_bytes = 128usize;
    let instance_bytes = 64usize;
    let refs_off = bitmap_bytes + instance_bytes;
    let refs_bytes = seq_count * 128;
    let frames_per_view = 4usize;
    let frame_record_size = 0x2e + 2;
    let seq_block_size = 64 + frames_per_view * frame_record_size;
    let seqs_off = refs_off + refs_bytes;
    let total_len = base + seqs_off + seq_count * seq_block_size;

    let mut data = vec![0u8; total_len];
    data[0x64..0x68].copy_from_slice(&0i32.to_be_bytes());
    data[0x70..0x74].copy_from_slice(&1i32.to_be_bytes());
    data[0x74..0x78].copy_from_slice(&(bitmap_bytes as i32).to_be_bytes());
    data[0x80..0x84].copy_from_slice(&(seq_count as i32).to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(refs_off as i32).to_be_bytes());

    let inst = base + bitmap_bytes;
    data[inst + 0x0a..inst + 0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    data[inst + 0x1c..inst + 0x1e].copy_from_slice(&(-1i16).to_be_bytes());

    for i in 0..seq_count {
        let sref = base + refs_off + i * 128;
        let rel = (seqs_off + i * seq_block_size) as i32;
        data[sref + 64..sref + 68].copy_from_slice(&rel.to_be_bytes());

        let sh = base + rel as usize;
        data[sh + 0x04..sh + 0x08].copy_from_slice(&0x0001_0000i32.to_be_bytes());
        data[sh + 0x08..sh + 0x0a].copy_from_slice(&1i16.to_be_bytes());
        data[sh + 0x0a..sh + 0x0c].copy_from_slice(&(frames_per_view as i16).to_be_bytes());
        data[sh + 0x0c..sh + 0x0e].copy_from_slice(&3i16.to_be_bytes());
        data[sh + 0x0e..sh + 0x10].copy_from_slice(&1i16.to_be_bytes());
        data[sh + 0x10..sh + 0x12].copy_from_slice(&0i16.to_be_bytes());
        data[sh + 0x28..sh + 0x2a].copy_from_slice(&(-64i16).to_be_bytes());
        data[sh + 0x2a..sh + 0x2c].copy_from_slice(&(-64i16).to_be_bytes());
        data[sh + 0x2c..sh + 0x2e].copy_from_slice(&(-16i16).to_be_bytes());
        data[sh + 0x2e..sh + 0x30].copy_from_slice(&64i16.to_be_bytes());
        data[sh + 0x30..sh + 0x32].copy_from_slice(&64i16.to_be_bytes());
        data[sh + 0x32..sh + 0x34].copy_from_slice(&160i16.to_be_bytes());
    }
    data
}

fn synthetic_core_bytes() -> Vec<u8> {
    let mut core = vec![0u8; 16];
    core[0..4].copy_from_slice(&COLL_ID.0);
    core[4..6].copy_from_slice(&1i16.to_be_bytes());
    core
}

fn synthetic_object_bytes(vitality: i16) -> Vec<u8> {
    let mut data = vec![0u8; 0x40];
    data[0x08..0x0a].copy_from_slice(&vitality.to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&0x0100u16.to_be_bytes());
    for k in 0..9 {
        let off = 0x10 + 2 * k;
        data[off..off + 2].copy_from_slice(&0x0100i16.to_be_bytes());
    }
    data
}

fn synthetic_projectile_bytes(
    proj_flags: u32,
    dmg_type: i16,
    dmg_base: i16,
    speed: i16,
) -> Vec<u8> {
    let mut raw = vec![0u8; PROJECTILE_DEFINITION_SIZE];
    raw[0..4].copy_from_slice(&proj_flags.to_be_bytes());
    raw[0x04..0x08].copy_from_slice(&COLL_ID.0);
    raw[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    raw[0x10..0x18].fill(0xff);
    raw[0x1c..0x20].copy_from_slice(&OBJE_PROJ_ID.0);
    raw[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    raw[0x2c..0x2e].copy_from_slice(&0xffffu16.to_be_bytes());
    raw[0x34..0x38].fill(0xff);
    raw[0x3c..0x44].fill(0xff);
    raw[0x5c..0x64].fill(0xff);
    raw[0x68..0x6a].copy_from_slice(&dmg_type.to_be_bytes());
    raw[0x6a..0x6c].copy_from_slice(&0u16.to_be_bytes());
    raw[0x6c..0x6e].copy_from_slice(&dmg_base.to_be_bytes());
    raw[0x70..0x72].copy_from_slice(&0i16.to_be_bytes());
    raw[0x76..0x78].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x78..0x84].fill(0xff);
    raw
}

fn synthetic_monster_bytes(
    cost: i16,
    speed: i16,
    proj: FourCC,
    min_range: i16,
    max_range: i16,
    velocity: i16,
    recovery: i16,
) -> Vec<u8> {
    let mut mons = vec![0u8; 1024];
    mons[0x04..0x08].copy_from_slice(&COLL_ID.0);
    for off in (0x08..=0x2e).step_by(2) {
        mons[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
    }
    mons[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    mons[0x0a..0x0c].copy_from_slice(&1i16.to_be_bytes());
    mons[0x0e..0x10].copy_from_slice(&0i16.to_be_bytes());

    mons[0x48..0x56].fill(1);
    mons[0x56..0x58].fill(0xff);
    mons[0x5a..0x5c].copy_from_slice(&72i16.to_be_bytes());
    mons[0x5c..0x6a].fill(0xff);
    mons[0x6a..0x6c].fill(0);

    mons[0x6e..0x70].copy_from_slice(&(10 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    mons[0x70..0x72].copy_from_slice(&(8 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    mons[0x72..0x74].copy_from_slice(&0x0100i16.to_be_bytes());
    mons[0x78..0x7a].copy_from_slice(&(14 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    mons[0x7c..0x7e].copy_from_slice(&0x0800i16.to_be_bytes());
    mons[0x7e..0x80].copy_from_slice(&speed.to_be_bytes());
    mons[0x80..0x82].copy_from_slice(&0xffffu16.to_be_bytes());
    mons[0x82..0x84].copy_from_slice(&1i16.to_be_bytes());
    mons[0x84..0x88].copy_from_slice(&OBJE_UNIT_ID.0);
    mons[0x88..0x8a].copy_from_slice(&1i16.to_be_bytes());

    let o = 0x8c;
    mons[o..o + 2].copy_from_slice(&0u16.to_be_bytes());
    mons[o + 4..o + 8].copy_from_slice(&proj.0);
    mons[o + 0x08..o + 0x0a].copy_from_slice(&min_range.to_be_bytes());
    mons[o + 0x0a..o + 0x0c].copy_from_slice(&max_range.to_be_bytes());
    mons[o + 0x0c..o + 0x0e].copy_from_slice(&1u16.to_be_bytes());
    mons[o + 0x0e..o + 0x10].copy_from_slice(&2i16.to_be_bytes());
    for j in 1..4 {
        mons[o + 0x0c + 8 * j + 2..o + 0x0c + 8 * j + 4].copy_from_slice(&(-1i16).to_be_bytes());
    }
    mons[o + 0x2e..o + 0x30].copy_from_slice(&velocity.to_be_bytes());
    mons[o + 0x34..o + 0x36].copy_from_slice(&recovery.to_be_bytes());

    mons[0x1b8..0x1f0].fill(0xff);
    mons[0x1f6..0x1f8].copy_from_slice(&cost.to_be_bytes());
    for off in [
        0x3c, 0x18c, 0x194, 0x1a0, 0x1a4, 0x1ac, 0x1e4, 0x1e8, 0x1ec, 0x204, 0x208, 0x20c, 0x210,
        0x220,
    ] {
        mons[off..off + 4].fill(0xff);
    }
    mons
}

fn synthetic_unit_bytes(mons_id: FourCC) -> Vec<u8> {
    let mut out = vec![0u8; 8];
    out[0..4].copy_from_slice(&mons_id.0);
    out[4..8].copy_from_slice(&CORE_ID.0);
    out
}

fn synthetic_flag_scenery_bytes(flag_type: i16) -> Vec<u8> {
    let mut scen = vec![0u8; 0x2c];
    scen[0..4].copy_from_slice(&8u32.to_be_bytes());
    scen[4..8].copy_from_slice(&CORE_ID.0);
    scen[8..12].copy_from_slice(&OBJE_PROJ_ID.0);
    scen[0x0c..0x10].fill(0xff);
    scen[0x10..0x12].copy_from_slice(&flag_type.to_be_bytes());
    scen[0x12..0x14].copy_from_slice(&(-1i16).to_be_bytes());
    scen[0x14..0x28].fill(0xff);
    scen[0x28..0x2a].copy_from_slice(&0i16.to_be_bytes());
    scen
}

fn synthetic_tactical_mesh_bytes(team_count: usize) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let cell_w = 32usize;
    let cell_h = 32usize;
    let total_cells = cell_w * cell_h;
    let cells_len = total_cells * 12;
    let header_size = 1024usize;

    let mut palettes: Vec<(i16, FourCC, i16)> = Vec::new();
    for team in 0..team_count {
        palettes.push((3, UNIT_WARRIOR_ID, team as i16));
        palettes.push((3, UNIT_ARCHER_ID, team as i16));
    }
    let koth_palette_idx = 0i16;
    palettes.push((1, SCEN_KOTH_FLAG_ID, -1));
    let lmoth_palette_idx = 1i16;
    palettes.push((1, SCEN_LMOTH_FLAG_ID, -1));

    let army_anchors = [
        (9 * WORLD_UNITS_PER_CELL, 9 * WORLD_UNITS_PER_CELL),
        (23 * WORLD_UNITS_PER_CELL, 9 * WORLD_UNITS_PER_CELL),
        (16 * WORLD_UNITS_PER_CELL, 23 * WORLD_UNITS_PER_CELL),
        (9 * WORLD_UNITS_PER_CELL, 23 * WORLD_UNITS_PER_CELL),
    ];
    let hill_center = (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);

    let mut markers: Vec<(i16, i16, i16, i32, i32)> = Vec::new();
    let mut next_marker_id = 100i16;
    for team in 0..team_count {
        let base = army_anchors[team % army_anchors.len()];
        let warrior_pal = (team * 2) as i16;
        let archer_pal = (team * 2 + 1) as i16;
        for w in 0..3 {
            let offset_x = (w - 1) * WORLD_UNITS_PER_CELL;
            markers.push((3, warrior_pal, next_marker_id, base.0 + offset_x, base.1));
            next_marker_id += 1;
        }
        for a in 0..2 {
            let offset_x = (a * 2 - 1) * (WORLD_UNITS_PER_CELL / 2);
            let offset_y = if base.1 < hill_center.1 {
                -WORLD_UNITS_PER_CELL
            } else {
                WORLD_UNITS_PER_CELL
            };
            markers.push((
                3,
                archer_pal,
                next_marker_id,
                base.0 + offset_x,
                base.1 + offset_y,
            ));
            next_marker_id += 1;
        }
    }
    markers.push((
        1,
        koth_palette_idx,
        next_marker_id,
        hill_center.0,
        hill_center.1,
    ));
    next_marker_id += 1;
    markers.push((
        1,
        lmoth_palette_idx,
        next_marker_id,
        hill_center.0,
        hill_center.1,
    ));

    let actions = MeshMapActions {
        actions: Vec::new(),
        param_buffer_le: Vec::new(),
    };
    let action_bytes = actions.to_bytes().expect("encode empty map actions");

    let palette_offset = cells_len;
    let palette_len = palettes.len() * 32;
    let marker_offset = palette_offset + palette_len;
    let marker_len = markers.len() * 64;
    let action_offset = marker_offset + marker_len;

    let mut data = vec![0u8; header_size + action_offset + action_bytes.len()];
    data[0..4].copy_from_slice(b"test");
    for off in [0x04, 0x48, 0x50, 0xe4] {
        data[off..off + 4].fill(0xff);
    }
    data[8..10].copy_from_slice(&submesh_w.to_be_bytes());
    data[10..12].copy_from_slice(&submesh_h.to_be_bytes());
    data[12..16].copy_from_slice(&0u32.to_be_bytes());
    data[16..20].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x4c..0x50].copy_from_slice(&0x0010_0001u32.to_be_bytes());

    data[36..40].copy_from_slice(&(palettes.len() as u32).to_be_bytes());
    data[40..44].copy_from_slice(&(palette_offset as u32).to_be_bytes());

    data[52..56].copy_from_slice(&(markers.len() as u32).to_be_bytes());
    data[56..60].copy_from_slice(&(marker_offset as u32).to_be_bytes());

    data[0x80..0x84].copy_from_slice(&0u32.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(action_offset as u32).to_be_bytes());
    data[0x88..0x8c].copy_from_slice(&(action_bytes.len() as u32).to_be_bytes());

    for cy in 0..cell_h {
        for cx in 0..cell_w {
            let cell_off = header_size + (cy * cell_w + cx) * 12;
            let dx = (cx as i32 - 16).abs();
            let dy = (cy as i32 - 16).abs();
            let dist = dx.max(dy);
            let height = ((16 - dist).max(0) * 12) as i16;
            data[cell_off..cell_off + 2].copy_from_slice(&height.to_be_bytes());
            data[cell_off + 4..cell_off + 6].copy_from_slice(&0x0066u16.to_be_bytes());
            data[cell_off + 6..cell_off + 8].copy_from_slice(&(-1i16).to_be_bytes());
            data[cell_off + 10..cell_off + 12].copy_from_slice(&(-1i16).to_be_bytes());
        }
    }

    for (idx, &(mtype, tag_id, team)) in palettes.iter().enumerate() {
        let p = header_size + palette_offset + idx * 32;
        data[p..p + 2].copy_from_slice(&mtype.to_be_bytes());
        data[p + 2..p + 4].copy_from_slice(&0i16.to_be_bytes());
        data[p + 4..p + 8].copy_from_slice(&tag_id.0);
        data[p + 8..p + 10].copy_from_slice(&team.to_be_bytes());
        data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());
        data[p + 12..p + 16].copy_from_slice(&0xffff_ffffu32.to_be_bytes());
    }

    for (idx, &(mtype, pal_idx, marker_id, x, y)) in markers.iter().enumerate() {
        let m = header_size + marker_offset + idx * 64;
        data[m..m + 4].copy_from_slice(&0u32.to_be_bytes());
        data[m + 4..m + 6].copy_from_slice(&mtype.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&pal_idx.to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&marker_id.to_be_bytes());
        data[m + 10..m + 12].copy_from_slice(&0i16.to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&x.to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&y.to_be_bytes());
        data[m + 20..m + 24].copy_from_slice(&0i32.to_be_bytes());
    }

    data[header_size + action_offset..].copy_from_slice(&action_bytes);
    data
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

struct SynthMatchDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthMatchDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-bot-matches-{label}-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = root.join("tags");
        let plugins_dir = root.join("plugins");
        let films = root.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&films).unwrap();

        let tags = vec![
            SynthTag {
                tag_type: *b".256",
                tag_id: COLL_ID.0,
                name: "coll",
                data: synthetic_collection_bytes(4),
            },
            SynthTag {
                tag_type: *b"core",
                tag_id: CORE_ID.0,
                name: "core",
                data: synthetic_core_bytes(),
            },
            SynthTag {
                tag_type: *b"obje",
                tag_id: OBJE_UNIT_ID.0,
                name: "unit obje",
                data: synthetic_object_bytes(4_500),
            },
            SynthTag {
                tag_type: *b"obje",
                tag_id: OBJE_PROJ_ID.0,
                name: "proj obje",
                data: synthetic_object_bytes(100),
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_SWORD_ID.0,
                name: "sword",
                data: synthetic_projectile_bytes(PROJECTILE_FLAG_DETONATES_AT_CREATION, 1, 45, 0),
            },
            SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_ARROW_ID.0,
                name: "arrow",
                data: synthetic_projectile_bytes(0, 5, 35, 320),
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_WARRIOR_ID.0,
                name: "warrior",
                data: synthetic_monster_bytes(
                    2,
                    44,
                    PROJ_SWORD_ID,
                    0,
                    WORLD_UNITS_PER_CELL as i16,
                    0,
                    15,
                ),
            },
            SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_ARCHER_ID.0,
                name: "archer",
                data: synthetic_monster_bytes(
                    3,
                    40,
                    PROJ_ARROW_ID,
                    2 * WORLD_UNITS_PER_CELL as i16,
                    12 * WORLD_UNITS_PER_CELL as i16,
                    320,
                    18,
                ),
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_WARRIOR_ID.0,
                name: "warrior unit",
                data: synthetic_unit_bytes(MONS_WARRIOR_ID),
            },
            SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_ARCHER_ID.0,
                name: "archer unit",
                data: synthetic_unit_bytes(MONS_ARCHER_ID),
            },
            SynthTag {
                tag_type: *b"scen",
                tag_id: SCEN_KOTH_FLAG_ID.0,
                name: "koth flag",
                data: synthetic_flag_scenery_bytes(GAME_TYPE_KING_OF_THE_HILL),
            },
            SynthTag {
                tag_type: *b"scen",
                tag_id: SCEN_LMOTH_FLAG_ID.0,
                name: "lmoth flag",
                data: synthetic_flag_scenery_bytes(GAME_TYPE_LAST_MAN_ON_THE_HILL),
            },
            SynthTag {
                tag_type: *b"mesh",
                tag_id: MESH_THREE_HILLS_ID,
                name: "Three Hills",
                data: synthetic_tactical_mesh_bytes(3),
            },
        ];
        let entries = [(MESH_THREE_HILLS_ID, "Three Hills")];
        write_monolith(
            &tags_dir.join("small install"),
            TYPE_FOUNDATION,
            0,
            "small install",
            0x3344_5566,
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

    fn config(&self, game_type: i16) -> Config {
        Config::parse(
            &format!(
                "data_dir = {:?}\nfilms_dir = {:?}\nname = \"Bot Match Server\"\n[game]\n\
                 map = \"3hil\"\ngame_type = {game_type}\nmax_players = 16\n\
                 time_limit_minutes = 1\n",
                self.root.display(),
                self.films.display()
            ),
            Path::new("/"),
        )
        .unwrap()
    }
}

impl Drop for SynthMatchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn spawn_match_server(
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
    let deadline = Instant::now() + Duration::from_secs(5);
    while !signal.ready.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for dedicated server listener"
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

fn join_request(name: &[u8]) -> JoinRequest {
    JoinRequest {
        name: name.to_vec(),
        password: Vec::new(),
        player: PlayerData::new(name, b"Vanguard", [0x4000, 0x7000, 0xd000, 0, 0, 0, 0, 0]),
    }
}

fn wait_owner_ready_in_lobby(ep: &mut Endpoint, clock: Instant) {
    let mut joined = false;
    let mut described = false;
    let mut owned = false;
    let mut saw_welcome = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for ev in ep.poll(clock.elapsed().as_millis() as u64) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(_) => described = true,
                Event::Owner => owned = true,
                Event::Chat { chat, .. } => {
                    assert!(
                        !chat.text.contains(&b'|'),
                        "server lobby chat must not contain Myth II pipe escape bytes: {:?}",
                        String::from_utf8_lossy(&chat.text)
                    );
                    if chat.text == mandrake_server::game::BOT_WELCOME_CHAT.as_bytes() {
                        assert!(
                            mandrake_server::game::BOT_WELCOME_CHAT.contains("(easy/normal/hard)")
                        );
                        saw_welcome = true;
                    }
                }
                _ => {}
            }
        }
        if joined && described && owned && saw_welcome {
            return;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    panic!(
        "human client did not complete lobby handshake (joined={joined}, described={described}, owned={owned}, saw_welcome={saw_welcome})"
    );
}

fn replay_film_from_disk(film_path: &Path, game_dir: &Path) -> (Recording, Simulation) {
    let film_bytes = std::fs::read(film_path).expect("read written .m2rec film");
    let recording = Recording::from_bytes(&film_bytes).expect("parse .m2rec recording");
    let plugins: Vec<&str> = recording
        .header
        .active_plugins
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let files = engine_tag_files(game_dir, &plugins);
    assert!(
        files.missing_plugins.is_empty(),
        "missing plugins for film replay: {:?}",
        files.missing_plugins
    );
    let vfs = NativeVfs::new(".");
    let archives: Vec<TagArchive> = files
        .paths
        .iter()
        .map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).expect("open archive"))
        .collect();
    let refs: Vec<&TagArchive> = archives.iter().collect();
    let mesh_id = recording.header.mesh_tag_id;
    let mesh_data = refs
        .iter()
        .rev()
        .find_map(|a| {
            a.find_tag_by_id(FourCC::new(*b"mesh"), mesh_id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
        .expect("mesh tag in synthetic archive");
    let mesh = MeshTag::from_bytes(&mesh_data).expect("parse mesh tag");
    let tags = |g: [u8; 4], id: FourCC| {
        refs.iter().rev().find_map(|a| {
            a.find_tag_by_id(FourCC::new(g), id)
                .and_then(|e| a.get_tag_data(e).ok())
        })
    };
    let params = GameParameters::from_film(&film_bytes).unwrap_or(GameParameters::COMMAND_LINE);
    let map = MapSource {
        mesh_data: &mesh_data,
        mesh: &mesh,
        tags: &tags,
        params,
    };

    let mut sim = Simulation::from_film(&film_bytes).expect("Simulation::from_film");
    let setup = sim.set_up_map(&map, SetupRole::Game { live: false });
    assert!(
        setup.load.is_ok(),
        "replay map load failed: {:?}",
        setup.load.err()
    );
    sim.load_combat_definitions(&refs);

    let target_end = recording.header.end_tick;
    let mut safety_steps = 0u32;
    while sim.current_tick < target_end && safety_steps < target_end + 32 {
        if sim.engine.game.carnage_report_open {
            sim.close_carnage_report();
        }
        assert!(
            sim.engine_stop.is_none(),
            "replay hit engine_stop at tick {}: {:?}",
            sim.current_tick,
            sim.engine_stop
        );
        sim.step();
        safety_steps += 1;
    }

    (recording, sim)
}

struct MatchOutcome {
    game_type: i16,
    bot_net_ids: Vec<u8>,
    end_tick: u32,
    client_sim: Simulation,
    recording: Recording,
    replay_sim: Simulation,
}

fn run_end_to_end_bot_match(
    label: &str,
    game_type: i16,
    bot_count: usize,
    time_limit_ticks: i32,
    human_goal: (i32, i32),
    hold_after_move: bool,
) -> MatchOutcome {
    let dir = SynthMatchDir::new(label);
    let mut server = Server::new(dir.config(game_type)).expect("create Server");
    server.max_games = Some(1);
    let (addr, _signal, server_handle) = spawn_match_server(server, Duration::from_secs(20));
    let clock = Instant::now();

    let mut human_ep = Endpoint::join(addr, join_request(b"HumanOwner"), 0).expect("join server");
    wait_owner_ready_in_lobby(&mut human_ep, clock);

    let dot_cmd = format!(".bot {bot_count}");
    assert!(
        human_ep
            .joiner_mut()
            .chat(ChatTo::Player(0), dot_cmd.as_bytes())
    );
    human_ep.flush();

    let bot_deadline = Instant::now() + Duration::from_secs(5);
    let bot_net_ids: Vec<u8> = loop {
        let _ = human_ep.poll(clock.elapsed().as_millis() as u64);
        let ids: Vec<u8> = human_ep
            .joiner()
            .players()
            .into_iter()
            .filter(|p| is_bot_record(&p.data))
            .map(|p| p.id as u8)
            .collect();
        if ids.len() == bot_count {
            break ids;
        }
        assert!(
            Instant::now() < bot_deadline,
            "timed out waiting for {bot_count} bots in lobby; got {ids:?}"
        );
        std::thread::sleep(Duration::from_millis(4));
    };

    let mut desc: GameDescription = human_ep.joiner().description().unwrap().clone();
    desc.parameters.game_type = game_type;
    desc.parameters.time_limit = time_limit_ticks;
    assert!(
        human_ep
            .joiner_mut()
            .send_ours(Ours::Description(desc.to_bytes()))
    );
    human_ep.flush();

    let desc_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut updated = false;
        for ev in human_ep.poll(clock.elapsed().as_millis() as u64) {
            if let Event::Description(d) = ev
                && d.parameters.time_limit == time_limit_ticks
                && d.parameters.game_type == game_type
            {
                updated = true;
            }
        }
        if updated {
            break;
        }
        assert!(
            Instant::now() < desc_deadline,
            "timed out waiting for updated GameDescription"
        );
        std::thread::sleep(Duration::from_millis(4));
    }

    assert!(human_ep.joiner_mut().owner_configure(code::START, 0));
    human_ep.flush();

    let start_deadline = Instant::now() + Duration::from_secs(8);
    let client_new_game = loop {
        let mut started = None;
        for ev in human_ep.poll(clock.elapsed().as_millis() as u64) {
            if let Event::Configuration {
                flags: 0,
                code: code::START,
                ..
            } = ev
            {
                let g = human_ep
                    .joiner()
                    .new_game_data()
                    .expect("new_game_data option")
                    .expect("valid new_game_data");
                human_ep.joiner_mut().new_map();
                started = Some(g);
                break;
            }
        }
        if let Some(g) = started {
            break g;
        }
        assert!(
            Instant::now() < start_deadline,
            "timed out waiting for match START configuration broadcast"
        );
        std::thread::sleep(Duration::from_millis(4));
    };

    let human_net_id = human_ep.joiner().local_id().expect("human local net_id");
    let client_film = mandrake_net::client::film(client_new_game, &[], 0, b"Client Game");
    let mut client_sim =
        start_sim_as(&client_film, &dir.root, &[], NetRole::Joiner).expect("start client sim");
    client_sim.recorded_commands = Some(Vec::new());
    assert_eq!(
        client_sim.engine.monsters.len(),
        (1 + bot_count) * 5,
        "every human and bot army must spawn its 5 solo-army units"
    );

    let mut client_net = NetLoop::new(
        human_ep,
        Box::new(move || clock.elapsed()),
        "bot-match-client",
    );
    client_net.map_loaded();
    let mut speed = GameSpeed::new(GameMode::Network, false, NORMAL_INDEX);
    let mut gate = NetGate::new_map();
    let mut poll_clock = PollClock::new(client_net.elapsed());
    let mut human_move_sent = false;
    let mut human_hold_sent = false;
    let mut over_notified = false;

    let match_deadline = Instant::now() + Duration::from_secs(60);
    while !client_net.ended {
        assert!(
            Instant::now() < match_deadline,
            "match {label} timed out at client tick {}",
            client_sim.current_tick
        );
        let (news, _events) = client_net.poll_events(Some(&mut SimNet(&mut client_sim)), |_| {});
        client_net.end_poll(Some(&mut SimNet(&mut client_sim)));
        if news.started {
            poll_clock = PollClock::new(client_net.elapsed());
        }

        let polls = if client_net.started {
            poll_clock.polls(client_net.elapsed())
        } else {
            0
        };
        let mut frame = client_net.frame(
            &mut SimNet(&mut client_sim),
            &mut Pace {
                speed: &mut speed,
                gate: &mut gate,
            },
            polls,
        );
        while frame.next_body(&mut SimNet(&mut client_sim)) {
            client_sim.step();
        }
        client_sim.net_end_of_batch(frame.step.requested);

        let mut extra_commands = Vec::new();
        if client_net.started && !human_move_sent && client_sim.current_tick >= 15 {
            let local_player = client_sim.engine.local_player;
            let mut sum_x = 0i64;
            let mut sum_y = 0i64;
            let mut human_units: Vec<u16> = Vec::new();
            for m in &client_sim.engine.monsters {
                if m.identifier != 0 && m.owner == local_player {
                    human_units.push(m.identifier as u16);
                    sum_x += i64::from(m.position.0);
                    sum_y += i64::from(m.position.1);
                }
            }
            let effective_goal = if hold_after_move && !human_units.is_empty() {
                let cx = (sum_x / human_units.len() as i64) as i32;
                let cy = (sum_y / human_units.len() as i64) as i32;
                let dx = i64::from(cx - human_goal.0);
                let dy = i64::from(cy - human_goal.1);
                let dist = ((dx * dx + dy * dy) as f64).sqrt().max(1.0) as i64;
                let radial = i64::from(8 * WORLD_UNITS_PER_CELL);
                let tangent = i64::from(2 * WORLD_UNITS_PER_CELL);
                (
                    human_goal.0 + ((dx * radial - dy * tangent) / dist) as i32,
                    human_goal.1 + ((dy * radial + dx * tangent) / dist) as i32,
                )
            } else {
                human_goal
            };
            if let Some(pkt) = encode_movement(
                &client_sim.engine,
                human_net_id,
                &FormationDefinition::STATIC_DEFAULT,
                &human_units,
                &[effective_goal],
                Some(FORMATION_SHORT_LINE),
                None,
            ) {
                extra_commands.push(pkt);
                human_move_sent = true;
            }
        }
        if hold_after_move && human_move_sent && !human_hold_sent && client_sim.current_tick >= 45 {
            let local_player = client_sim.engine.local_player;
            let human_units: Vec<u16> = client_sim
                .engine
                .monsters
                .iter()
                .filter(|m| m.identifier != 0 && m.owner == local_player)
                .map(|m| m.identifier as u16)
                .collect();
            if let Some(pkt) = encode_general(human_net_id, GENERAL_HOLD, &human_units) {
                extra_commands.push(pkt);
                human_hold_sent = true;
            }
        }
        client_net.send_outgoing(&mut SimNet(&mut client_sim), extra_commands, |_| {});

        assert!(
            client_sim.engine_stop.is_none(),
            "client sim stopped at tick {}: {:?}",
            client_sim.current_tick,
            client_sim.engine_stop
        );
        if client_sim.game_over() && !over_notified {
            over_notified = true;
            client_net.map_over();
        }
        client_net.endpoint.wait(Duration::from_millis(3));
    }

    let hosted = server_handle
        .join()
        .expect("server thread panicked")
        .expect("Server::host_one returned error");
    client_net.endpoint.leave();

    assert_eq!(hosted.games.len(), 1);
    let game_res = &hosted.games[0];
    assert!(
        game_res.stopped.is_none(),
        "server sim stopped unexpectedly: {:?}",
        game_res.stopped
    );
    assert_eq!(
        game_res.out_of_sync, 0,
        "server sim reported out_of_sync={} in {label}",
        game_res.out_of_sync
    );
    assert!(
        game_res.end_tick >= 600,
        "expected match to run >= 600 ticks (crossing SYNC_SNAPSHOT_TICKS=512), got {}",
        game_res.end_tick
    );
    assert!(
        client_sim.out_of_sync.is_empty() && !client_sim.is_out_of_sync(),
        "human client sim went out of sync: {:?}",
        client_sim.out_of_sync
    );
    assert_eq!(
        client_sim.current_tick, game_res.end_tick,
        "human client end tick must match server end tick"
    );
    assert!(
        human_move_sent,
        "human client must have sent its move order"
    );

    let film_path = game_res
        .film
        .as_ref()
        .expect("server must write .m2rec film");
    assert!(film_path.is_file(), "film file must exist on disk");

    let (recording, replay_sim) = replay_film_from_disk(film_path, &dir.root);
    assert_eq!(recording.header.end_tick, game_res.end_tick);
    assert_eq!(replay_sim.current_tick, game_res.end_tick);
    assert!(replay_sim.game_over(), "replayed film must reach game_over");
    assert!(
        replay_sim.engine_stop.is_none(),
        "replayed film hit engine_stop: {:?}",
        replay_sim.engine_stop
    );
    assert!(
        replay_sim.out_of_sync.is_empty() && !replay_sim.is_out_of_sync(),
        "replayed film reported out_of_sync: {:?}",
        replay_sim.out_of_sync
    );
    assert_eq!(
        replay_sim.rng.state, client_sim.rng.state,
        "replayed film final RNG state must match live lockstep client"
    );
    assert_eq!(
        replay_sim.state_checksum, client_sim.state_checksum,
        "replayed film state_checksum must match live lockstep client"
    );

    MatchOutcome {
        game_type,
        bot_net_ids,
        end_tick: game_res.end_tick,
        client_sim,
        recording,
        replay_sim,
    }
}

fn assert_bot_commands_and_sync_packets(outcome: &MatchOutcome) {
    let mut bot_wire_ids = BTreeSet::new();
    for &bot_net_id in &outcome.bot_net_ids {
        let idx = outcome
            .replay_sim
            .engine
            .players
            .players
            .iter()
            .position(|p| p.id == i32::from(bot_net_id))
            .expect("bot net_id present in sim players");
        let team = outcome.replay_sim.engine.players.players[idx].team;
        assert!(team >= 0, "each bot must own an active solo army team");
        assert_eq!(
            outcome.replay_sim.engine.players.teams[team as usize].players, 1,
            "bot army team must have exactly 1 player (solo army rule)"
        );
        bot_wire_ids.insert(bot_net_id);
    }

    let all_commands: Vec<_> = outcome
        .recording
        .tick_commands
        .iter()
        .flat_map(|tc| tc.commands.iter())
        .collect();

    let sync_512_count = all_commands
        .iter()
        .filter(|c| match &c.payload {
            CommandPayload::Sync(s) => s.snapshot_tick == SYNC_SNAPSHOT_TICKS,
            _ => false,
        })
        .count();
    assert!(
        sync_512_count >= 1,
        "film must record host SYNC packet(s) checking SYNC_SNAPSHOT_TICKS=512 (end_tick={})",
        outcome.end_tick
    );

    for &bot_id in &bot_wire_ids {
        let has_sync_formation = all_commands
            .iter()
            .any(|c| c.player_index == bot_id && c.command_type == CommandType::SyncFormation);
        assert!(
            has_sync_formation,
            "bot net_id={bot_id} must record a stamped SyncFormation command"
        );

        let move_count = all_commands
            .iter()
            .filter(|c| c.player_index == bot_id && c.command_type == CommandType::Movement)
            .count();
        assert!(
            move_count >= 1,
            "bot net_id={bot_id} must record stamped tactical Movement command(s)"
        );

        let target_count = all_commands
            .iter()
            .filter(|c| c.player_index == bot_id && c.command_type == CommandType::Target)
            .count();
        assert!(
            target_count >= 1,
            "bot net_id={bot_id} must record stamped tactical Target focus-fire command(s)"
        );

        for cmd in all_commands.iter().filter(|c| c.player_index == bot_id) {
            assert!(
                cmd.tick <= outcome.end_tick,
                "no bot command may be stamped past end_tick ({} > {})",
                cmd.tick,
                outcome.end_tick
            );
        }
    }

    let initial_total_hp = (1 + outcome.bot_net_ids.len() as i32) * 5 * 4_500;
    let remaining_total_hp: i32 = outcome
        .replay_sim
        .engine
        .monsters
        .iter()
        .filter(|m| m.identifier != 0 && m.mode != 14)
        .map(|m| m.object.vitality.max(0))
        .sum();
    assert!(
        remaining_total_hp < initial_total_hp,
        "armies must have engaged and dealt real combat damage ({remaining_total_hp} < {initial_total_hp})"
    );
}

#[test]
fn end_to_end_body_count_two_bots_lockstep_and_film_replay() {
    let center = (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    let outcome =
        run_end_to_end_bot_match("body-count", GAME_TYPE_BODY_COUNT, 2, 420, center, false);
    assert_eq!(outcome.game_type, GAME_TYPE_BODY_COUNT);
    assert_bot_commands_and_sync_packets(&outcome);
    assert_eq!(outcome.client_sim.out_of_sync.len(), 0);
}

#[test]
fn end_to_end_king_of_the_hill_two_bots_contest_hill_and_replay_cleanly() {
    let center = (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    let outcome = run_end_to_end_bot_match(
        "king-of-the-hill",
        GAME_TYPE_KING_OF_THE_HILL,
        2,
        420,
        center,
        false,
    );
    assert_eq!(outcome.game_type, GAME_TYPE_KING_OF_THE_HILL);
    assert_bot_commands_and_sync_packets(&outcome);

    let hill_flags: Vec<_> = outcome
        .replay_sim
        .engine
        .flag_data
        .records
        .iter()
        .flatten()
        .collect();
    assert_eq!(hill_flags.len(), 1, "KOTH map must have 1 active hill flag");
    let near_hill = outcome
        .replay_sim
        .engine
        .monsters
        .iter()
        .filter(|m| m.identifier != 0)
        .any(|m| {
            let dx = (m.position.0 - 16 * WORLD_UNITS_PER_CELL).abs();
            let dy = (m.position.1 - 16 * WORLD_UNITS_PER_CELL).abs();
            dx <= 5 * WORLD_UNITS_PER_CELL && dy <= 5 * WORLD_UNITS_PER_CELL
        });
    assert!(near_hill, "armies must converge onto the KOTH hill ring");
}

#[test]
fn end_to_end_last_man_on_the_hill_bot_commits_hill_and_replays_cleanly() {
    let hill_center = (16 * WORLD_UNITS_PER_CELL, 16 * WORLD_UNITS_PER_CELL);
    let outcome = run_end_to_end_bot_match(
        "last-man-on-the-hill",
        GAME_TYPE_LAST_MAN_ON_THE_HILL,
        1,
        420,
        hill_center,
        true,
    );
    assert_eq!(outcome.game_type, GAME_TYPE_LAST_MAN_ON_THE_HILL);
    assert_bot_commands_and_sync_packets(&outcome);

    let bot_net_id = outcome.bot_net_ids[0];
    let bot_team = i16::from(
        outcome
            .replay_sim
            .engine
            .players
            .players
            .iter()
            .find(|p| p.id == i32::from(bot_net_id))
            .expect("bot player")
            .team,
    );

    let hill_flags: Vec<_> = outcome
        .replay_sim
        .engine
        .flag_data
        .records
        .iter()
        .flatten()
        .collect();
    assert_eq!(
        hill_flags.len(),
        1,
        "LMOTH map must have 1 active hill flag"
    );
    assert_eq!(
        hill_flags[0].team, bot_team,
        "bot must capture and hold the LMOTH hill flag"
    );
    assert_eq!(
        outcome.replay_sim.engine.game.winner, bot_team,
        "bot holding the LMOTH hill at time expiry must win the match"
    );
}

#[test]
fn headless_arena_mirrored_bench_nes_micro_train_and_film_replay() {
    use mandrake_server::bot::arena::{
        ArenaEnvironment, ArenaMatchSpec, BenchConfig, TrainConfig, run_bot_match_with_env,
        run_mirrored_benchmark, run_nes_training,
    };
    use mandrake_server::bot::{BotDifficulty, BotParams};

    let dir = SynthMatchDir::new("headless-arena");
    let map_id = FourCC(MESH_THREE_HILLS_ID);
    let env = ArenaEnvironment::load(&dir.root, None, &[map_id]).expect("load synthetic arena env");

    let spec = ArenaMatchSpec {
        map: map_id,
        game_type: GAME_TYPE_BODY_COUNT,
        seed: 0x1357_9bdf,
        max_ticks: 600,
        sides: vec![BotParams::HARD, BotParams::EASY],
        record_film: true,
    };
    let match_a = run_bot_match_with_env(&env, &spec).expect("run headless arena match");
    let match_b = run_bot_match_with_env(&env, &spec).expect("run deterministic mirror check");
    assert_eq!(match_a.end_tick, match_b.end_tick);
    assert_eq!(match_a.winner_side, match_b.winner_side);
    assert_eq!(match_a.sides, match_b.sides);
    assert_eq!(match_a.stopped, None);
    assert_eq!(match_a.out_of_sync, 0);
    assert!(match_a.end_tick >= 512);

    let film_bytes = match_a.film_bytes.as_ref().expect("recorded .m2rec bytes");
    let film_path = dir.films.join("arena-headless.m2rec");
    std::fs::write(&film_path, film_bytes).expect("write arena film");
    let (recording, replay_sim) = replay_film_from_disk(&film_path, &dir.root);
    assert_eq!(recording.header.end_tick, match_a.end_tick);
    assert_eq!(replay_sim.current_tick, match_a.end_tick);
    assert_eq!(replay_sim.engine_stop, None);
    assert!(replay_sim.out_of_sync.is_empty());

    let bench = run_mirrored_benchmark(
        &env,
        &BenchConfig {
            maps: vec![map_id],
            modes: vec![GAME_TYPE_BODY_COUNT, GAME_TYPE_KING_OF_THE_HILL],
            pairs: 2,
            seed_base: 1001,
            max_ticks: 360,
            threads: 2,
            candidate: BotDifficulty::Hard.params(),
            baseline: BotDifficulty::Easy.params(),
        },
    )
    .expect("mirrored benchmark");
    assert_eq!(bench.total_games, 4);
    assert_eq!(bench.stops, 0);
    assert_eq!(bench.out_of_sync, 0);

    let out_toml = dir.root.join("trained_hard.toml");
    let trained = run_nes_training(
        &env,
        &TrainConfig {
            maps: vec![map_id],
            modes: vec![GAME_TYPE_BODY_COUNT],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 300,
            seed: 4242,
            threads: 2,
            initial: BotParams::HARD,
            checkpoint_path: Some(out_toml.clone()),
        },
    )
    .expect("1-gen NES micro-train");
    assert_eq!(trained.history.len(), 1);
    assert!(trained.best_params.max_commands_per_second <= 3);
    assert!(trained.best_params.reaction_delay_ticks >= 9);
    assert_eq!(trained.final_vs_initial.stops, 0);
    assert_eq!(trained.final_vs_initial.out_of_sync, 0);
    let reloaded = BotParams::load_toml(&out_toml).expect("reload trained TOML");
    assert_eq!(reloaded, trained.best_params);

    use mandrake_server::bot::TacticalPolicyNet;
    use mandrake_server::bot::arena::{RefinePolicyConfig, run_policy_refinement};
    use mandrake_server::bot::imitation::{
        ImitationTrainConfig, extract_imitation_dataset, train_imitation_policy,
    };

    let bot_only = extract_imitation_dataset(&dir.root, &dir.films, None, 1)
        .expect("extract synthetic bot-only film");
    assert_eq!(bot_only.stats.films_replayed, 1);
    assert_eq!(
        bot_only.stats.total_movement_samples, 0,
        "bot-only film must yield zero imitation Movement samples"
    );

    let mut human_film_bytes = film_bytes.clone();
    let mut i = 0;
    while i + 6 <= human_film_bytes.len() {
        if &human_film_bytes[i..i + 6] == b"[Bot] " {
            human_film_bytes[i..i + 6].copy_from_slice(b"Human ");
            i += 6;
        } else {
            i += 1;
        }
    }
    std::fs::write(&film_path, &human_film_bytes).expect("write human-named arena film");

    let extracted =
        extract_imitation_dataset(&dir.root, &dir.films, None, 1).expect("extract synthetic film");
    assert_eq!(extracted.stats.films_replayed, 1);
    assert!(
        extracted.stats.total_movement_samples > 0,
        "recorded human-named match film must yield post-planning Movement samples"
    );

    let imitated = train_imitation_policy(
        &extracted.films,
        &ImitationTrainConfig {
            epochs: 12,
            batch_size: 16,
            learning_rate: 0.01,
            weight_decay: 0.001,
            val_fraction_pct: 0,
            seed: 99,
        },
    );
    let imitated_toml = dir.root.join("imitated_policy.toml");
    imitated
        .policy
        .save_toml(&imitated_toml)
        .expect("save imitated policy TOML");
    let loaded_policy =
        TacticalPolicyNet::load_toml(&imitated_toml).expect("load imitated policy TOML");
    assert_eq!(loaded_policy, imitated.policy);

    let refined_toml = dir.root.join("refined_policy.toml");
    let refined = run_policy_refinement(
        &env,
        &RefinePolicyConfig {
            maps: vec![map_id],
            modes: vec![GAME_TYPE_BODY_COUNT],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 240,
            anchor_l2: 0.05,
            seed: 7777,
            threads: 2,
            initial: loaded_policy,
            checkpoint_path: Some(refined_toml.clone()),
        },
    )
    .expect("1-gen anchored policy refinement");
    assert_eq!(refined.history.len(), 1);
    assert_eq!(refined.final_vs_initial.stops, 0);
    assert_eq!(refined.final_vs_initial.out_of_sync, 0);
    let reloaded_refined =
        TacticalPolicyNet::load_toml(&refined_toml).expect("reload refined policy TOML");
    assert_eq!(reloaded_refined, refined.best_policy);
}
