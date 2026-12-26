use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mandrake_common::FourCC;
use mandrake_m3_sim::data::{DAMAGE_FLAG_AREA, PROJ_FLAG_DETONATES_AT_CREATION};
use mandrake_net::game_kind::GameKind;
use mandrake_rec::WORLD_UNITS_PER_CELL;
use mandrake_rec::m3::M3Recording;
use mandrake_rec::tfl::TflRecording;
use mandrake_server::bot::arena::{
    ArenaEnvironment, ArenaMatchSpec, BenchConfig, RefinePolicyConfig, TrainConfig,
    default_arena_maps, default_arena_modes, film_extension_for_game, game_slug,
    params_const_name_for_game, parse_arena_game_kind, parse_arena_game_types, parse_arena_plugins,
    policy_const_name_for_game, run_bot_match_with_env, run_mirrored_policy_benchmark_with_films,
    run_nes_training, run_policy_refinement,
};
use mandrake_server::bot::{
    BotBrain, BotDifficulty, BotMatchRoster, BotOverrides, BotParams, TacticalPolicyNet,
    resolve_bot_overrides,
};
use mandrake_tag::header::{SBEntryTag, SBMonoHeader, SBTagHeader, encode_c_string};
use mandrake_tag::m3::M3MeshHeader;
use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};
use mandrake_tag::{MapActionParameter, MapActionRecord, MeshMapActions};

const COLL_ID: FourCC = FourCC(*b"coll");
const CORE_ID: FourCC = FourCC(*b"core");
const OBJE_ID: FourCC = FourCC(*b"obje");
const UNIT_MELEE: FourCC = FourCC(*b"umel");
const UNIT_ARCHER: FourCC = FourCC(*b"uarc");
const MONS_MELEE: FourCC = FourCC(*b"mmel");
const MONS_ARCHER: FourCC = FourCC(*b"marc");
const PROJ_SWORD: FourCC = FourCC(*b"pswd");
const PROJ_ARROW: FourCC = FourCC(*b"parw");

#[test]
fn arena_game_kind_helpers_presets_and_policies_cover_all_games() {
    assert_eq!(parse_arena_game_kind("myth2").unwrap(), GameKind::Myth2);
    assert_eq!(parse_arena_game_kind("M2").unwrap(), GameKind::Myth2);
    assert_eq!(parse_arena_game_kind("tfl").unwrap(), GameKind::Tfl);
    assert_eq!(parse_arena_game_kind("myth1").unwrap(), GameKind::Tfl);
    assert_eq!(parse_arena_game_kind("m1").unwrap(), GameKind::Tfl);
    assert_eq!(parse_arena_game_kind("myth3").unwrap(), GameKind::Myth3);
    assert_eq!(parse_arena_game_kind("M3").unwrap(), GameKind::Myth3);
    assert!(parse_arena_game_kind("unknown").is_err());

    assert_eq!(game_slug(GameKind::Myth2), "myth2");
    assert_eq!(game_slug(GameKind::Tfl), "tfl");
    assert_eq!(game_slug(GameKind::Myth3), "myth3");

    assert_eq!(default_arena_maps(GameKind::Myth2), "85gi,10ph,50gu");
    assert_eq!(default_arena_maps(GameKind::Tfl), "58cm");
    assert_eq!(default_arena_maps(GameKind::Myth3), "20ca");
    assert_eq!(default_arena_modes(GameKind::Tfl), "0,2,9");
    assert_eq!(default_arena_modes(GameKind::Myth3), "0,2,9");

    assert_eq!(film_extension_for_game(GameKind::Myth2), "m2rec");
    assert_eq!(film_extension_for_game(GameKind::Tfl), "tflrec");
    assert_eq!(film_extension_for_game(GameKind::Myth3), "m3rec");

    assert_eq!(params_const_name_for_game(GameKind::Myth2), "HARD");
    assert_eq!(params_const_name_for_game(GameKind::Tfl), "TFL_HARD");
    assert_eq!(params_const_name_for_game(GameKind::Myth3), "M3_HARD");

    assert_eq!(policy_const_name_for_game(GameKind::Myth2), "TRAINED_V3");
    assert_eq!(policy_const_name_for_game(GameKind::Tfl), "TFL_TRAINED_V3");
    assert_eq!(policy_const_name_for_game(GameKind::Myth3), "M3_TRAINED_V3");

    for game in [GameKind::Myth2, GameKind::Tfl, GameKind::Myth3] {
        assert_eq!(
            BotDifficulty::Easy.params_for(game),
            BotParams::for_game(game, BotDifficulty::Easy)
        );
        assert_eq!(
            BotDifficulty::Normal.params_for(game),
            BotParams::for_game(game, BotDifficulty::Normal)
        );
        assert_eq!(
            BotDifficulty::Hard.params_for(game),
            BotParams::for_game(game, BotDifficulty::Hard)
        );
        let pol = TacticalPolicyNet::default_for(game);
        assert_eq!(pol, TacticalPolicyNet::TRAINED_V3);

        let brain = BotBrain::with_game_difficulty(42, 1, 0, game, BotDifficulty::Hard);
        assert_eq!(*brain.params(), BotDifficulty::Hard.params_for(game));
        assert_eq!(*brain.policy(), TacticalPolicyNet::default_for(game));

        let roster = BotMatchRoster::with_game_difficulty(42, &[2, 1], game, BotDifficulty::Normal);
        assert_eq!(roster.len(), 2);
        assert_eq!(
            *roster.bots()[0].params(),
            BotDifficulty::Normal.params_for(game)
        );
    }

    assert_eq!(
        BotDifficulty::Hard.params_for(GameKind::Myth3),
        BotParams::M3_HARD
    );
    assert_ne!(BotParams::M3_HARD, BotParams::HARD);
}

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

fn minimal_tfl_proj(flags: u32, speed: i16, amount: i16) -> Vec<u8> {
    let mut data = vec![0u8; 0xa0];
    data[0..4].copy_from_slice(&flags.to_be_bytes());
    for off in [0x04, 0x10, 0x14, 0x40, 0x64] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x0a..0x0c].copy_from_slice(&(-1i16).to_be_bytes());
    data[0x0c..0x0e].copy_from_slice(&(-1i16).to_be_bytes());
    data[0x1c..0x20].copy_from_slice(&OBJE_ID.0);
    data[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    data[0x6c..0x6e].copy_from_slice(&1i16.to_be_bytes());
    data[0x70..0x72].copy_from_slice(&amount.to_be_bytes());
    data
}

#[allow(clippy::too_many_arguments)]
fn minimal_tfl_mons(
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
    data[0x7c..0x7e].copy_from_slice(&(6 * WORLD_UNITS_PER_CELL as i16).to_be_bytes());
    data[0x88..0x8a].copy_from_slice(&0x0400u16.to_be_bytes());
    data[0x8a..0x8c].copy_from_slice(&speed.to_be_bytes());
    data[0x90..0x94].copy_from_slice(&OBJE_ID.0);
    data[0x94..0x96].copy_from_slice(&1i16.to_be_bytes());
    let atk = 0x98;
    data[atk..atk + 2].copy_from_slice(&0xffffu16.to_be_bytes());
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

fn synthetic_tfl_mesh(units: &[(i16, FourCC, (i32, i32))]) -> Vec<u8> {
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
    let end_px = (cw * 16) as i16;
    let media_words = vec![end_px; media_rows];
    let media_len = media_words.len() * 2;

    let mut data = vec![0u8; header_size + media_offset + media_len];
    data[0..4].copy_from_slice(b"test");
    for off in [0x04, 0x48, 0x50, 0x90, 0x94, 0x98, 0x9c, 0xa0] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[8..10].copy_from_slice(&1u16.to_be_bytes());
    data[10..12].copy_from_slice(&1u16.to_be_bytes());
    data[0x10..0x14].copy_from_slice(&(cells_len as u32).to_be_bytes());
    data[0x24..0x28].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x28..0x2c].copy_from_slice(&(palette_offset as u32).to_be_bytes());
    data[0x2c..0x30].copy_from_slice(&(palette_len as u32).to_be_bytes());
    data[0x34..0x38].copy_from_slice(&(units.len() as u32).to_be_bytes());
    data[0x38..0x3c].copy_from_slice(&(marker_offset as u32).to_be_bytes());
    data[0x3c..0x40].copy_from_slice(&(marker_len as u32).to_be_bytes());
    data[0xc0..0xc4].copy_from_slice(&(media_offset as u32).to_be_bytes());
    data[0xc4..0xc8].copy_from_slice(&(media_len as u32).to_be_bytes());

    for (idx, &(team, unit_id, (x, y))) in units.iter().enumerate() {
        let p = header_size + palette_offset + idx * 32;
        data[p..p + 2].copy_from_slice(&3i16.to_be_bytes());
        data[p + 4..p + 8].copy_from_slice(&unit_id.0);
        data[p + 8..p + 10].copy_from_slice(&team.to_be_bytes());
        data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());

        let m = header_size + marker_offset + idx * 64;
        data[m + 4..m + 6].copy_from_slice(&3i16.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&(idx as i16).to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&(100 + idx as i16).to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&x.to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&y.to_be_bytes());
    }

    let media_start = header_size + media_offset;
    for (i, &w) in media_words.iter().enumerate() {
        data[media_start + 2 * i..media_start + 2 * i + 2].copy_from_slice(&w.to_be_bytes());
    }
    data
}

struct SynthTflArenaDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthTflArenaDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-tfl-arena-{label}-{}-{stamp}",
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
        let p_swd = minimal_tfl_proj(0x0000_2000, 0, 25);
        let p_arw = minimal_tfl_proj(0, 240, 20);
        let m_mel = minimal_tfl_mons(PROJ_SWORD, 0, WORLD_UNITS_PER_CELL as i16, 0, 2, 200, 22);
        let m_arc = minimal_tfl_mons(
            PROJ_ARROW,
            2 * WORLD_UNITS_PER_CELL as i16,
            10 * WORLD_UNITS_PER_CELL as i16,
            240,
            3,
            140,
            20,
        );
        let mesh_58cm = synthetic_tfl_mesh(&[
            (0, UNIT_MELEE, (5 * 1024, 5 * 1024)),
            (0, UNIT_ARCHER, (5 * 1024 + 512, 5 * 1024)),
            (1, UNIT_MELEE, (10 * 1024, 10 * 1024)),
            (1, UNIT_ARCHER, (10 * 1024 - 512, 10 * 1024)),
        ]);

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
                (*b"proj", PROJ_SWORD.0, "pswd", &p_swd),
                (*b"proj", PROJ_ARROW.0, "parw", &p_arw),
                (*b"mons", MONS_MELEE.0, "mmel", &m_mel),
                (*b"mons", MONS_ARCHER.0, "marc", &m_arc),
                (*b"mesh", *b"58cm", "Arena", &mesh_58cm),
            ],
        );
        std::fs::write(
            tags_dir.join("ARTSOUND.GOR"),
            build_gor("ARTSOUND.GOR", 0x1111_2222, 0, &[]),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("PRIVATE.GOR"),
            build_gor("PRIVATE.GOR", 0x3333_4444, 0, &[]),
        )
        .unwrap();
        std::fs::write(tags_dir.join("TAGS.GOR"), gor).unwrap();
        Self { root, films }
    }
}

impl Drop for SynthTflArenaDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn tfl_headless_arena_runs_match_bench_films_train_and_refine_policy() {
    let dir = SynthTflArenaDir::new("e2e");
    let map_id = FourCC(*b"58cm");
    let env = ArenaEnvironment::load_for_game(GameKind::Tfl, &dir.root, None, &[map_id])
        .expect("load synthetic TFL arena env");
    assert_eq!(env.game_kind(), GameKind::Tfl);
    assert!(env.map_supports_mode(map_id, 0, 2));
    assert!(!env.map_supports_mode(map_id, 9, 2));
    assert!(!env.map_supports_mode(map_id, 0, 3));

    let single = run_bot_match_with_env(
        &env,
        &ArenaMatchSpec {
            map: map_id,
            game_type: 0,
            seed: 0x1357_2468,
            max_ticks: 240,
            sides: vec![
                BotDifficulty::Hard.params_for(GameKind::Tfl),
                BotDifficulty::Normal.params_for(GameKind::Tfl),
            ],
            record_film: true,
        },
    )
    .expect("run single TFL arena match");
    assert!(single.stopped.is_none(), "TFL stop: {:?}", single.stopped);
    assert_eq!(single.out_of_sync, 0);
    assert_eq!(single.sides.len(), 2);
    assert!(
        single.sides.iter().any(|s| s.commands_sent > 0),
        "expected TFL bots to issue commands"
    );
    let film_bytes = single.film_bytes.as_deref().expect("recorded TFL film");
    let rec = TflRecording::from_bytes(film_bytes).expect("parse recorded .tflrec");
    assert_eq!(rec.header.mesh_tag_id, map_id);

    let summary = run_mirrored_policy_benchmark_with_films(
        &env,
        &BenchConfig {
            maps: vec![map_id],
            modes: vec![0],
            pairs: 1,
            seed_base: 77,
            max_ticks: 180,
            threads: 2,
            candidate: BotDifficulty::Hard.params_for(GameKind::Tfl),
            baseline: BotDifficulty::Normal.params_for(GameKind::Tfl),
        },
        TacticalPolicyNet::default_for(GameKind::Tfl),
        TacticalPolicyNet::default_for(GameKind::Tfl),
        Some(&dir.films),
    )
    .expect("run TFL mirrored benchmark");
    assert_eq!(summary.total_games, 2);
    assert_eq!(summary.stops, 0);
    assert_eq!(summary.out_of_sync, 0);
    assert!(summary.elo_delta.is_finite());
    assert!(summary.elo_ci95_low.is_finite() && summary.elo_ci95_high.is_finite());
    let written_films: Vec<_> = std::fs::read_dir(&dir.films)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tflrec"))
        .collect();
    assert_eq!(written_films.len(), 2);

    let trained = run_nes_training(
        &env,
        &TrainConfig {
            maps: vec![map_id],
            modes: vec![0],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 120,
            seed: 99,
            threads: 2,
            initial: BotDifficulty::Hard.params_for(GameKind::Tfl),
            checkpoint_path: None,
        },
    )
    .expect("run TFL NES training");
    assert_eq!(trained.history.len(), 1);
    assert_eq!(trained.final_vs_initial.stops, 0);

    let refined = run_policy_refinement(
        &env,
        &RefinePolicyConfig {
            maps: vec![map_id],
            modes: vec![0],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 120,
            anchor_l2: 0.05,
            seed: 101,
            threads: 2,
            initial: TacticalPolicyNet::default_for(GameKind::Tfl),
            checkpoint_path: None,
        },
    )
    .expect("run TFL policy refinement");
    assert_eq!(refined.history.len(), 1);
    assert_eq!(refined.final_vs_initial.stops, 0);
    assert!(refined.anchor_rms_drift.is_finite());
}

struct M3SynthTag {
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
    tags: &[M3SynthTag],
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

fn minimal_m3_proj(flags: u32, speed: i16, damage_flags: u16, damage_min: i16) -> Vec<u8> {
    let mut data = vec![0u8; 256];
    data[0..4].copy_from_slice(&flags.to_be_bytes());
    for off in [0x04, 0x10, 0x14, 0x34, 0x3c, 0x40, 0x60, 0x64, 0x78] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x1c..0x20].copy_from_slice(&OBJE_ID.0);
    data[0x20..0x22].copy_from_slice(&speed.to_be_bytes());
    data[0x68..0x6a].copy_from_slice(&1i16.to_be_bytes());
    data[0x6a..0x6c].copy_from_slice(&damage_flags.to_be_bytes());
    data[0x6c..0x6e].copy_from_slice(&damage_min.to_be_bytes());
    data
}

fn minimal_m3_mons(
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
    data[atk + 4..atk + 8].copy_from_slice(&proj.0);
    data[atk + 8..atk + 10].copy_from_slice(&min_range.to_be_bytes());
    data[atk + 10..atk + 12].copy_from_slice(&max_range.to_be_bytes());
    data[atk + 0x2e..atk + 0x30].copy_from_slice(&velocity.to_be_bytes());
    data[atk + 0x34..atk + 0x36].copy_from_slice(&15i16.to_be_bytes());
    data[0x1f6..0x1f8].copy_from_slice(&cost.to_be_bytes());
    data
}

fn synthetic_m3_mesh(
    starting_locations: i32,
    units: &[(i16, FourCC, (i32, i32))],
    actions: &MeshMapActions,
) -> Vec<u8> {
    let cw = 32usize;
    let ch = 32usize;
    let cells_len = cw * ch * 12;
    let header_size = M3MeshHeader::HEADER_SIZE;
    let palette_offset = cells_len;
    let palette_len = units.len() * 32;
    let marker_offset = palette_offset + palette_len;
    let marker_len = units.len() * 64;
    let action_offset = marker_offset + marker_len;
    let action_bytes = actions.to_bytes().expect("encode synthetic M3 actions");
    let mut data = vec![0u8; header_size + action_offset + action_bytes.len()];

    for off in [
        0x00, 0x04, 0x44, 0x48, 0x50, 0x7c, 0x8c, 0x90, 0x94, 0x98, 0x9c, 0xa0, 0xb0, 0xe4, 0x1ec,
        0x204, 0x20c, 0x210, 0x228, 0x22c, 0x230, 0x234, 0x238, 0x23c, 0x244, 0x248, 0x24c,
    ] {
        data[off..off + 4].copy_from_slice(&[0xff; 4]);
    }
    data[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    data[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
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

    for (idx, &(team, unit_id, (x, y))) in units.iter().enumerate() {
        let p = header_size + palette_offset + idx * 32;
        data[p..p + 2].copy_from_slice(&3i16.to_be_bytes());
        data[p + 4..p + 8].copy_from_slice(&unit_id.0);
        data[p + 8..p + 10].copy_from_slice(&team.to_be_bytes());
        data[p + 10..p + 12].copy_from_slice(&1u16.to_be_bytes());

        let m = header_size + marker_offset + idx * 64;
        data[m + 4..m + 6].copy_from_slice(&3i16.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&(idx as i16).to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&(100 + idx as i16).to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&x.to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&y.to_be_bytes());
    }

    data[header_size + action_offset..].copy_from_slice(&action_bytes);
    data
}

struct SynthM3ArenaDir {
    root: PathBuf,
    films: PathBuf,
}

impl SynthM3ArenaDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "mandrake-m3-arena-{label}-{}-{stamp}",
            std::process::id()
        ));
        let tags_dir = root.join("tags");
        let films = root.join("films");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::create_dir_all(&films).unwrap();

        let empty_actions = MeshMapActions {
            actions: Vec::new(),
            param_buffer_le: Vec::new(),
        };
        let reserved_actions = MeshMapActions {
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
                    values: vec![0, 2],
                }],
            }],
            param_buffer_le: Vec::new(),
        };

        let mesh_20ca = synthetic_m3_mesh(
            3,
            &[
                (0, UNIT_MELEE, (8 * 512, 8 * 512)),
                (0, UNIT_ARCHER, (8 * 512 + 512, 8 * 512)),
                (1, UNIT_MELEE, (20 * 512, 20 * 512)),
                (1, UNIT_ARCHER, (20 * 512 - 512, 20 * 512)),
                (2, UNIT_MELEE, (20 * 512, 8 * 512)),
            ],
            &reserved_actions,
        );
        let mesh_open = synthetic_m3_mesh(
            2,
            &[
                (0, UNIT_MELEE, (8 * 512, 8 * 512)),
                (1, UNIT_MELEE, (20 * 512, 20 * 512)),
            ],
            &empty_actions,
        );

        let tags = vec![
            M3SynthTag {
                tag_type: *b"obje",
                tag_id: OBJE_ID.0,
                name: "obje",
                data: minimal_m3_object(-2),
            },
            M3SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_MELEE.0,
                name: "umel",
                data: minimal_m3_unit(MONS_MELEE),
            },
            M3SynthTag {
                tag_type: *b"unit",
                tag_id: UNIT_ARCHER.0,
                name: "uarc",
                data: minimal_m3_unit(MONS_ARCHER),
            },
            M3SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_SWORD.0,
                name: "pswd",
                data: minimal_m3_proj(PROJ_FLAG_DETONATES_AT_CREATION, 0, 0, 25),
            },
            M3SynthTag {
                tag_type: *b"proj",
                tag_id: PROJ_ARROW.0,
                name: "parw",
                data: minimal_m3_proj(0, 240, DAMAGE_FLAG_AREA, 20),
            },
            M3SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_MELEE.0,
                name: "mmel",
                data: minimal_m3_mons(PROJ_SWORD, 0, WORLD_UNITS_PER_CELL as i16, 0, 2, 22),
            },
            M3SynthTag {
                tag_type: *b"mons",
                tag_id: MONS_ARCHER.0,
                name: "marc",
                data: minimal_m3_mons(
                    PROJ_ARROW,
                    2 * WORLD_UNITS_PER_CELL as i16,
                    10 * WORLD_UNITS_PER_CELL as i16,
                    240,
                    3,
                    20,
                ),
            },
            M3SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"20ca",
                name: "Arena",
                data: mesh_20ca,
            },
            M3SynthTag {
                tag_type: *b"mesh",
                tag_id: *b"open",
                name: "Open",
                data: mesh_open,
            },
        ];

        write_dng2_monolith(
            &tags_dir.join("small.tag"),
            "small.tag",
            0x1234_5678,
            &[(*b"20ca", "Arena"), (*b"open", "Open")],
            &tags,
        );
        Self { root, films }
    }
}

impl Drop for SynthM3ArenaDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn m3_headless_arena_runs_match_bench_films_train_and_refine_policy() {
    let dir = SynthM3ArenaDir::new("e2e");
    let map_id = FourCC(*b"20ca");
    let env = ArenaEnvironment::load_for_game(GameKind::Myth3, &dir.root, None, &[map_id])
        .expect("load synthetic M3 arena env");
    assert_eq!(env.game_kind(), GameKind::Myth3);
    assert!(env.map_supports_mode(map_id, 0, 2));
    assert!(
        !env.map_supports_mode(map_id, 0, 3),
        "prta reserves team 2 so only 2 open slots remain"
    );
    assert!(!env.map_supports_mode(map_id, 9, 2));

    let single = run_bot_match_with_env(
        &env,
        &ArenaMatchSpec {
            map: map_id,
            game_type: 0,
            seed: 0x2468_1357,
            max_ticks: 240,
            sides: vec![
                BotDifficulty::Hard.params_for(GameKind::Myth3),
                BotDifficulty::Normal.params_for(GameKind::Myth3),
            ],
            record_film: true,
        },
    )
    .expect("run single M3 arena match");
    assert!(single.stopped.is_none(), "M3 stop: {:?}", single.stopped);
    assert_eq!(single.out_of_sync, 0);
    assert_eq!(single.sides.len(), 2);
    assert!(
        single.sides.iter().any(|s| s.commands_sent > 0),
        "expected M3 bots to issue commands"
    );
    let film_bytes = single.film_bytes.as_deref().expect("recorded M3 film");
    let rec = M3Recording::from_bytes(film_bytes).expect("parse recorded .m3rec");
    assert_eq!(rec.header.mesh_tag_id, map_id);

    let summary = run_mirrored_policy_benchmark_with_films(
        &env,
        &BenchConfig {
            maps: vec![map_id],
            modes: vec![0],
            pairs: 1,
            seed_base: 88,
            max_ticks: 180,
            threads: 2,
            candidate: BotDifficulty::Hard.params_for(GameKind::Myth3),
            baseline: BotDifficulty::Normal.params_for(GameKind::Myth3),
        },
        TacticalPolicyNet::default_for(GameKind::Myth3),
        TacticalPolicyNet::default_for(GameKind::Myth3),
        Some(&dir.films),
    )
    .expect("run M3 mirrored benchmark");
    assert_eq!(summary.total_games, 2);
    assert_eq!(summary.stops, 0);
    assert_eq!(summary.out_of_sync, 0);
    assert!(summary.elo_delta.is_finite());
    assert!(summary.elo_ci95_low.is_finite() && summary.elo_ci95_high.is_finite());
    let written_films: Vec<_> = std::fs::read_dir(&dir.films)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("m3rec"))
        .collect();
    assert_eq!(written_films.len(), 2);

    let trained = run_nes_training(
        &env,
        &TrainConfig {
            maps: vec![map_id],
            modes: vec![0],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 120,
            seed: 109,
            threads: 2,
            initial: BotDifficulty::Hard.params_for(GameKind::Myth3),
            checkpoint_path: None,
        },
    )
    .expect("run M3 NES training");
    assert_eq!(trained.history.len(), 1);
    assert_eq!(trained.final_vs_initial.stops, 0);

    let refined = run_policy_refinement(
        &env,
        &RefinePolicyConfig {
            maps: vec![map_id],
            modes: vec![0],
            generations: 1,
            population: 4,
            eval_pairs_per_candidate: 1,
            validation_pairs: 1,
            max_ticks: 120,
            anchor_l2: 0.05,
            seed: 111,
            threads: 2,
            initial: TacticalPolicyNet::default_for(GameKind::Myth3),
            checkpoint_path: None,
        },
    )
    .expect("run M3 policy refinement");
    assert_eq!(refined.history.len(), 1);
    assert_eq!(refined.final_vs_initial.stops, 0);
    assert!(refined.anchor_rms_drift.is_finite());
}

#[test]
fn arena_plugins_and_game_types_parsing_validates_range() {
    assert_eq!(
        parse_arena_plugins(" MyMod , Patch2 , , Extra.tag "),
        vec![
            String::from("MyMod"),
            String::from("Patch2"),
            String::from("Extra.tag")
        ]
    );
    assert!(parse_arena_plugins(" , ").is_empty());

    assert_eq!(parse_arena_game_types("0").unwrap(), vec![0]);
    assert_eq!(
        parse_arena_game_types("0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12").unwrap(),
        (0..=12).collect::<Vec<i16>>()
    );
    assert!(parse_arena_game_types("").is_err());
    assert!(parse_arena_game_types(" , ").is_err());
    assert!(parse_arena_game_types("-1").is_err());
    assert!(parse_arena_game_types("13").is_err());
    assert!(parse_arena_game_types("0,99").is_err());
    assert!(parse_arena_game_types("bc").is_err());
}

struct TempOverrideDir {
    root: PathBuf,
    game: PathBuf,
}

impl TempOverrideDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("mandrake_{tag}_{}_{nanos}", std::process::id()));
        let game = root.join("game");
        std::fs::create_dir_all(&game).unwrap();
        Self { root, game }
    }
}

impl Drop for TempOverrideDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn bot_override_sidecar_priority_and_graceful_fallback() {
    let dir = TempOverrideDir::new("bot_overrides");
    let plugins_dir = dir.game.join("plugins");
    let bots_dir = dir.game.join("bots");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::create_dir_all(&bots_dir).unwrap();

    let mut params_map = BotParams::NORMAL;
    params_map.juke_chance_pct = 11;
    let mut params_plug_low = BotParams::NORMAL;
    params_plug_low.juke_chance_pct = 22;
    let mut params_plug_high_stem = BotParams::NORMAL;
    params_plug_high_stem.juke_chance_pct = 33;
    let mut params_plug_high_exact = BotParams::NORMAL;
    params_plug_high_exact.juke_chance_pct = 44;
    let mut params_explicit = BotParams::NORMAL;
    params_explicit.juke_chance_pct = 55;

    let mut policy_map = TacticalPolicyNet::TRAINED_V3;
    policy_map.b1[0] = 11;
    let mut policy_plug_high = TacticalPolicyNet::TRAINED_V3;
    policy_plug_high.b1[0] = 22;
    let mut policy_explicit = TacticalPolicyNet::TRAINED_V3;
    policy_explicit.b1[0] = 33;

    let plug_low = plugins_dir.join("low_mod.tag");
    let plug_high = plugins_dir.join("high_mod.tag");
    std::fs::write(&plug_low, b"").unwrap();
    std::fs::write(&plug_high, b"").unwrap();
    let plugin_paths = vec![plug_low.clone(), plug_high.clone()];
    let mesh = FourCC::new(*b"85gi");

    let map_params_path = bots_dir.join("85gi.bot.toml");
    let map_policy_path = bots_dir.join("85gi.policy.toml");
    params_map.save_toml(&map_params_path).unwrap();
    policy_map.save_toml(&map_policy_path).unwrap();

    let resolved = resolve_bot_overrides(&dir.game, mesh, &plugin_paths, None, None);
    assert_eq!(resolved.params, Some(params_map));
    assert_eq!(resolved.policy, Some(policy_map));

    let low_params_path = plugins_dir.join("low_mod.bot.toml");
    params_plug_low.save_toml(&low_params_path).unwrap();
    let resolved = resolve_bot_overrides(&dir.game, mesh, &plugin_paths, None, None);
    assert_eq!(resolved.params, Some(params_plug_low));
    assert_eq!(resolved.policy, Some(policy_map));

    let high_stem_params_path = plugins_dir.join("high_mod.bot.toml");
    params_plug_high_stem
        .save_toml(&high_stem_params_path)
        .unwrap();
    let resolved = resolve_bot_overrides(&dir.game, mesh, &plugin_paths, None, None);
    assert_eq!(resolved.params, Some(params_plug_high_stem));

    let high_exact_params_path = plugins_dir.join("high_mod.tag.bot.toml");
    let high_exact_policy_path = plugins_dir.join("high_mod.tag.policy.toml");
    params_plug_high_exact
        .save_toml(&high_exact_params_path)
        .unwrap();
    policy_plug_high.save_toml(&high_exact_policy_path).unwrap();
    let resolved = resolve_bot_overrides(&dir.game, mesh, &plugin_paths, None, None);
    assert_eq!(resolved.params, Some(params_plug_high_exact));
    assert_eq!(resolved.policy, Some(policy_plug_high));

    let explicit_params_path = dir.root.join("explicit.bot.toml");
    let explicit_policy_path = dir.root.join("explicit.policy.toml");
    params_explicit.save_toml(&explicit_params_path).unwrap();
    policy_explicit.save_toml(&explicit_policy_path).unwrap();
    let resolved = resolve_bot_overrides(
        &dir.game,
        mesh,
        &plugin_paths,
        Some(&explicit_params_path),
        Some(&explicit_policy_path),
    );
    assert_eq!(resolved.params, Some(params_explicit));
    assert_eq!(resolved.policy, Some(policy_explicit));

    std::fs::write(&explicit_params_path, "not valid = [toml").unwrap();
    std::fs::write(&high_exact_params_path, "unknown_key = 999\n").unwrap();
    let missing_policy = dir.root.join("does_not_exist.policy.toml");
    let resolved = resolve_bot_overrides(
        &dir.game,
        mesh,
        &plugin_paths,
        Some(&explicit_params_path),
        Some(&missing_policy),
    );
    assert_eq!(resolved.params, Some(params_plug_high_stem));
    assert_eq!(resolved.policy, Some(policy_plug_high));

    let empty = resolve_bot_overrides(&dir.game, FourCC::new(*b"zzzz"), &[], None, None);
    assert_eq!(empty, BotOverrides::default());
}

#[test]
fn bot_match_roster_applies_overrides_and_preserves_fallbacks() {
    let mut custom_params = BotParams::HARD;
    custom_params.juke_chance_pct = 65;
    let mut custom_policy = TacticalPolicyNet::TRAINED_V3;
    custom_policy.b1[0] = 42;

    let overrides = BotOverrides {
        params: Some(custom_params),
        policy: Some(custom_policy),
    };
    let roster = BotMatchRoster::with_overrides(
        99,
        &[3, 1],
        GameKind::Myth2,
        BotDifficulty::Easy,
        &overrides,
    );
    assert_eq!(roster.len(), 2);
    for bot in roster.bots() {
        assert_eq!(bot.difficulty(), BotDifficulty::Easy);
        assert_eq!(*bot.params(), custom_params.clamped());
        assert_eq!(*bot.policy(), custom_policy);
    }

    let partial = BotOverrides {
        params: None,
        policy: Some(custom_policy),
    };
    let roster_partial =
        BotMatchRoster::with_overrides(99, &[1], GameKind::Myth3, BotDifficulty::Hard, &partial);
    assert_eq!(
        *roster_partial.bots()[0].params(),
        BotDifficulty::Hard.params_for(GameKind::Myth3)
    );
    assert_eq!(*roster_partial.bots()[0].policy(), custom_policy);
}

#[test]
fn arena_missing_plugin_errors_cleanly() {
    let dir = TempOverrideDir::new("missing_plugin");
    let missing = vec![String::from("NonExistentModPlugin")];
    for game in [GameKind::Myth2, GameKind::Tfl, GameKind::Myth3] {
        let err = ArenaEnvironment::load_for_game_with_plugins(
            game,
            &dir.game,
            None,
            &[FourCC::new(*b"85gi")],
            &missing,
        )
        .err()
        .expect("missing plugin should return an error");
        let msg = err.to_string();
        assert!(
            msg.contains("NonExistentModPlugin"),
            "expected missing plugin name in error for {game:?}, got: {msg}"
        );
    }
}
