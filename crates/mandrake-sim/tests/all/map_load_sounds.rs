use crate::support::param;
use mandrake_common::{FourCC, game_options};
use mandrake_math::BungieRng;
use mandrake_rec::{CommandPacket, CommandType};
use mandrake_sim::Simulation;
use mandrake_sim::ally::{GAME_OPTION_ALLIANCES, GAME_SOUND_ALLIANCE_BROKEN, ally_command_data};
use mandrake_sim::engine_rng::{
    EngineWorld, GameParameters, MapActionOptions, map_load_with_options,
};
use mandrake_sim::formations::FormationDefinition;
use mandrake_sim::game_state::{
    GAME_SOUND_CASUALTY, GAME_SOUND_PREGAME_OVER, GAME_SOUND_UNIT_LOST, GameState,
};
use mandrake_sim::map_actions::{
    FLAG_ACTIVE, FLAG_INITIALLY_ACTIVE, FLAG_NO_ACTIVATION_DELAY, MovementOrder, TYPE_ACTIONS,
    TYPE_INTEGER, TYPE_MONSTERS,
};
use mandrake_sim::players::{GameSetup, Player, SOLO_GAME_OPTIONS, SoloGame, Team};
use mandrake_sim::statistics::Statistics;
use mandrake_sim::{MapSource, SetupRole};
use mandrake_tag::{MapActionRecord, MeshMapActions, MeshTag};

const UNIT: FourCC = FourCC::new(*b"unit");
const MONS: FourCC = FourCC::new(*b"mons");
const CORE: FourCC = FourCC::new(*b"core");
const OBJE: FourCC = FourCC::new(*b"obje");
const COLL: FourCC = FourCC::new(*b"coll");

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
    data[0x04..0x08].copy_from_slice(&COLL.0);
    for off in [
        0x0a, 0x0c, 0x0e, 0x10, 0x12, 0x14, 0x16, 0x18, 0x1a, 0x1c, 0x1e, 0x20, 0x22, 0x24, 0x26,
        0x28, 0x2a, 0x2c, 0x2e,
    ] {
        data[off..off + 2].copy_from_slice(&(-1i16).to_be_bytes());
    }
    data[0x08..0x0a].copy_from_slice(&0i16.to_be_bytes());
    data[0x72..0x74].copy_from_slice(&0x0100i16.to_be_bytes());
    data[0x84..0x88].copy_from_slice(&OBJE.0);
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

fn mesh_with_units_and_actions(marker_ids: &[i16], actions: &MeshMapActions) -> Vec<u8> {
    let submesh_w = 1u16;
    let submesh_h = 1u16;
    let total_cells = 32usize * 32usize;
    let cells_len = total_cells * 12;
    let header_size = 1024usize;
    let palette_offset = cells_len;
    let palette_len = 32usize;
    let marker_offset = palette_offset + palette_len;
    let marker_len = marker_ids.len() * 64;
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

    data[36..40].copy_from_slice(&1u32.to_be_bytes());
    data[40..44].copy_from_slice(&(palette_offset as u32).to_be_bytes());

    data[52..56].copy_from_slice(&(marker_ids.len() as u32).to_be_bytes());
    data[56..60].copy_from_slice(&(marker_offset as u32).to_be_bytes());

    data[0x80..0x84].copy_from_slice(&(actions.actions.len() as u32).to_be_bytes());
    data[0x84..0x88].copy_from_slice(&(action_offset as u32).to_be_bytes());
    data[0x88..0x8c].copy_from_slice(&(action_bytes.len() as u32).to_be_bytes());

    let p = header_size + palette_offset;
    data[p..p + 2].copy_from_slice(&3u16.to_be_bytes());
    data[p + 2..p + 4].copy_from_slice(&0u16.to_be_bytes());
    data[p + 4..p + 8].copy_from_slice(&UNIT.0);
    data[p + 8..p + 10].copy_from_slice(&0i16.to_be_bytes());
    data[p + 10..p + 12].copy_from_slice(&(marker_ids.len() as u16).to_be_bytes());

    for (k, &id) in marker_ids.iter().enumerate() {
        let m = header_size + marker_offset + k * 64;
        data[m..m + 4].copy_from_slice(&0u32.to_be_bytes());
        data[m + 4..m + 6].copy_from_slice(&3u16.to_be_bytes());
        data[m + 6..m + 8].copy_from_slice(&0u16.to_be_bytes());
        data[m + 8..m + 10].copy_from_slice(&id.to_be_bytes());
        data[m + 12..m + 16].copy_from_slice(&(2048 + k as i32 * 512).to_be_bytes());
        data[m + 16..m + 20].copy_from_slice(&2048i32.to_be_bytes());
        data[m + 20..m + 24].copy_from_slice(&0i32.to_be_bytes());
    }

    data[header_size + action_offset..].copy_from_slice(&action_bytes);
    data
}

fn action_record(
    identifier: u16,
    tag: &[u8; 4],
    flags: u32,
    parameters: Vec<mandrake_tag::MapActionParameter>,
) -> MapActionRecord {
    MapActionRecord {
        identifier,
        kind: 0,
        tag: u32::from_be_bytes(*tag),
        flags,
        delay: 0,
        delay_range: 0,
        field_1c: 0,
        time: 0,
        param_offset: 0,
        param_size: 0,
        parameters,
    }
}

fn minimal_sim_world(mode: i16) -> EngineWorld {
    let mut world = EngineWorld::default();
    world.mode = mode;
    world.local_player = 0;
    world.game_options = GAME_OPTION_ALLIANCES;
    world.players.teams.push(Team::default());
    world.players.teams.push(Team::default());
    world.players.players.push(Player {
        flags: 0,
        field_09: 0,
        team: 0,
        field_0b: 0,
        id: 0,
    });
    world.statistics = Statistics::new_map(&world.players, &[]);
    world
}

#[test]
fn map_load_ctrl_dele_suppresses_casualty_sounds_while_deleting_units_and_updating_stats() {
    let actions = MeshMapActions {
        actions: vec![
            action_record(
                0x8001,
                b"tuni",
                FLAG_INITIALLY_ACTIVE | FLAG_NO_ACTIVATION_DELAY,
                vec![
                    param(b">dif", TYPE_INTEGER, &[1]),
                    param(b"acos", TYPE_ACTIONS, &[0x8002u16 as i16 as i32]),
                ],
            ),
            action_record(
                0x8002,
                b"ctrl",
                FLAG_NO_ACTIVATION_DELAY,
                vec![
                    param(b"subj", TYPE_MONSTERS, &[100, 101]),
                    param(b"invi", 0, &[]),
                    param(b"dele", 0, &[]),
                ],
            ),
            action_record(
                0x8003,
                b"ctrl",
                FLAG_NO_ACTIVATION_DELAY,
                vec![
                    param(b"subj", TYPE_MONSTERS, &[102]),
                    param(b"dele", 0, &[]),
                ],
            ),
        ],
        param_buffer_le: Vec::new(),
    };
    let mesh_bytes = mesh_with_units_and_actions(&[100, 101, 102], &actions);
    let mut unit_bytes = [0u8; 8];
    unit_bytes[0..4].copy_from_slice(&MONS.0);
    unit_bytes[4..8].copy_from_slice(&CORE.0);
    let mut core_bytes = [0u8; 16];
    core_bytes[0..4].copy_from_slice(&COLL.0);
    core_bytes[4..6].copy_from_slice(&1i16.to_be_bytes());
    let mons_bytes = minimal_monster_bytes();
    let obje_bytes = minimal_object_bytes(100);
    let coll_bytes = minimal_collection_bytes();

    let tags = |group: [u8; 4], id: FourCC| -> Option<Vec<u8>> {
        match (group, id) {
            (g, i) if g == *b"unit" && i == UNIT => Some(unit_bytes.to_vec()),
            (g, i) if g == *b"core" && i == CORE => Some(core_bytes.to_vec()),
            (g, i) if g == *b"mons" && i == MONS => Some(mons_bytes.clone()),
            (g, i) if g == *b"obje" && i == OBJE => Some(obje_bytes.clone()),
            (g, i) if g == *b".256" && i == COLL => Some(coll_bytes.clone()),
            _ => None,
        }
    };

    let solo = SoloGame {
        seed: 7,
        difficulty: 2,
        options: SOLO_GAME_OPTIONS,
    };
    let options = MapActionOptions {
        setup: Some(GameSetup::solo(solo)),
        ..MapActionOptions::default()
    };

    let mut rng = BungieRng::new(solo.seed);
    let load = map_load_with_options(
        &mut rng,
        &mesh_bytes,
        &tags,
        GameParameters::solo(2),
        &options,
    )
    .expect("synthetic map load succeeds");
    assert!(
        load.unmodelled.is_empty(),
        "unexpected stops during map load: {:?}",
        load.unmodelled
    );
    assert!(
        load.world.game.game_sound_requests.is_empty(),
        "map-load actions must not leave queued game sounds"
    );

    let live_ids: Vec<i16> = load
        .world
        .monsters
        .iter()
        .filter(|m| m.identifier != 0)
        .map(|m| m.identifier)
        .collect();
    assert_eq!(live_ids, vec![102]);

    let row = load
        .world
        .statistics
        .units
        .iter()
        .find(|u| u.owner == 0 && u.tag == u32::from_be_bytes(UNIT.0))
        .expect("local player unit statistics row created");
    assert_eq!(row.totals.total, 3);
    assert_eq!(row.totals.alive, 1);
    assert!(
        row.totals.damage_taken > 0,
        "map-load ctrl dele must still record deletion statistics"
    );

    let mut sim = Simulation::solo_game(solo);
    sim.load_engine_map_with_options(&mesh_bytes, &tags, GameParameters::solo(2), &options)
        .expect("simulation map load succeeds");
    assert!(sim.engine.game.game_sound_requests.is_empty());

    // Activate the third action so it executes during tick 0's body after first_body unmutes sound.
    sim.engine.map_actions.as_mut().unwrap().actions[2].flags |= FLAG_ACTIVE;
    sim.step_with_commands();

    assert!(sim.engine.monsters.iter().all(|m| m.identifier == 0));
    assert_eq!(
        sim.engine.game.game_sound_requests,
        vec![GAME_SOUND_CASUALTY]
    );
}

#[test]
fn first_body_clears_pre_start_game_sounds_and_preserves_subsequent_sounds() {
    let solo = SoloGame {
        seed: 1,
        difficulty: 2,
        options: SOLO_GAME_OPTIONS,
    };
    let mut sim = Simulation::solo_game(solo);
    let mut world = minimal_sim_world(2);
    world.game = GameState::new(60, 1);
    world.game.game_sound_requests.push(GAME_SOUND_CASUALTY);
    world.game.game_sound_requests.push(GAME_SOUND_UNIT_LOST);
    sim.set_engine_world(world);
    sim.local_formation_definition = Some(FormationDefinition::STATIC_DEFAULT);
    sim.commands_by_tick
        .entry(0)
        .or_default()
        .push(CommandPacket::parse(
            0,
            0,
            CommandType::Ally.to_u8(),
            &ally_command_data(0, 1),
        ));
    sim.commands_by_tick
        .entry(1)
        .or_default()
        .push(CommandPacket::parse(
            1,
            0,
            CommandType::Ally.to_u8(),
            &ally_command_data(0, 1),
        ));

    let dispatched = sim.run_command_stage();
    assert_eq!(dispatched, 1);
    assert!(
        sim.engine.teams_are_allied(0, 1),
        "tick 0 command must still take effect"
    );
    assert!(
        sim.engine.game.game_sound_requests.is_empty(),
        "first_body must clear game sounds queued before or during tick 0 command dispatch"
    );
    assert_eq!(
        sim.local_commands.len(),
        1,
        "live first_body must still broadcast local formation definition"
    );

    sim.finish_tick_body(dispatched);
    assert_eq!(
        sim.engine.game.game_sound_requests,
        vec![GAME_SOUND_PREGAME_OVER],
        "game sounds queued during tick 0 body after first_body must be preserved"
    );

    sim.engine.game.game_sound_requests.clear();
    let dispatched = sim.run_command_stage();
    assert_eq!(dispatched, 2);
    assert!(!sim.engine.teams_are_allied(0, 1));
    assert_eq!(
        sim.engine.game.game_sound_requests,
        vec![GAME_SOUND_ALLIANCE_BROKEN],
        "subsequent ticks must preserve game sounds emitted during command dispatch"
    );
    sim.finish_tick_body(dispatched);
    assert_eq!(
        sim.engine.game.game_sound_requests,
        vec![GAME_SOUND_ALLIANCE_BROKEN]
    );

    let mut replay = Simulation::new(1);
    let mut replay_world = minimal_sim_world(0);
    replay_world
        .game
        .game_sound_requests
        .push(GAME_SOUND_CASUALTY);
    replay.set_engine_world(replay_world);
    replay.local_formation_definition = Some(FormationDefinition::STATIC_DEFAULT);

    replay.run_command_stage();
    assert!(
        replay.engine.game.game_sound_requests.is_empty(),
        "replay first_body must also clear pre-start game sounds"
    );
    assert!(
        replay.local_commands.is_empty(),
        "replay first_body must not broadcast formation definition"
    );
}

fn minimal_unit_tag(group: [u8; 4], id: FourCC) -> Option<Vec<u8>> {
    match (group, id) {
        (g, i) if g == *b"unit" && i == UNIT => Some([MONS.0, CORE.0].concat()),
        (g, i) if g == *b"core" && i == CORE => {
            let mut core = vec![0u8; 16];
            core[0..4].copy_from_slice(&COLL.0);
            core[4..6].copy_from_slice(&1i16.to_be_bytes());
            Some(core)
        }
        (g, i) if g == *b"mons" && i == MONS => Some(minimal_monster_bytes()),
        (g, i) if g == *b"obje" && i == OBJE => Some(minimal_object_bytes(100)),
        (g, i) if g == *b".256" && i == COLL => Some(minimal_collection_bytes()),
        _ => None,
    }
}

#[test]
fn units_are_put_on_hold_for_trading_after_the_orders_of_the_map_load() {
    let no_actions = MeshMapActions {
        actions: Vec::new(),
        param_buffer_le: Vec::new(),
    };
    let mesh_bytes = mesh_with_units_and_actions(&[100, 101], &no_actions);
    let mesh = MeshTag::from_bytes(&mesh_bytes).expect("synthetic mesh");
    let map = MapSource {
        mesh_data: &mesh_bytes,
        mesh: &mesh,
        tags: &minimal_unit_tag,
        params: GameParameters::solo(2),
    };
    let header = mandrake_rec::RecordingHeader {
        name: String::new(),
        tag_type: mandrake_rec::RecordingHeader::TAG_TYPE,
        version: 0,
        sub_version: 0,
        mode: 2,
        game_type: 13,
        game_options_flags: game_options::UNIT_TRADING,
        time_limit: 600,
        end_tick: 0,
        planning_time: 60,
        mesh_tag_id: FourCC::new(*b"test"),
        map_name: String::new(),
        version_id: 0,
        initial_seed: 0,
        seed: 0,
        active_plugins: Vec::new(),
        players: vec![mandrake_rec::PlayerInfo {
            team: 0,
            field_02: 0,
            name: "player".to_string(),
        }],
        teams: Vec::new(),
        monster_initializers: Vec::new(),
    };
    let mut sim = Simulation::from_recording(&mandrake_rec::Recording {
        header,
        tick_commands: Vec::new(),
    });
    sim.load_map(&map, SetupRole::Headless)
        .expect("synthetic map load succeeds");

    // What an ambient unit's map action does in the load's update of the map actions.
    let (x, y) = sim.engine.monsters[0].position;
    sim.engine.pending_orders.push(MovementOrder {
        monster: 0,
        waypoints: vec![(x + 512, y)],
        flags: 0,
        facing: 0,
        action: -2,
    });
    sim.populate_map(&map, SetupRole::Headless, None);

    assert!(sim.engine.pending_orders.is_empty());
    assert_eq!(sim.engine.monsters[0].flags & 0x1022, 0x1022, "ordered");
    for m in &sim.engine.monsters {
        assert_eq!(m.flags & 0x40_0040, 0x40_0040, "{} on hold", m.identifier);
    }
}

#[test]
fn a_marker_of_a_netgame_target_makes_a_netgame_target() {
    let no_actions = MeshMapActions {
        actions: Vec::new(),
        param_buffer_le: Vec::new(),
    };
    let mut mesh_bytes = mesh_with_units_and_actions(&[100, 101], &no_actions);
    // The markers' offset in the header, from the end of the header.
    let offset = u32::from_be_bytes(mesh_bytes[56..60].try_into().unwrap());
    let first_marker = 1024 + offset as usize;
    mesh_bytes[first_marker..first_marker + 4].copy_from_slice(&0x10u32.to_be_bytes());

    let mut sim = Simulation::solo_game(SoloGame {
        seed: 7,
        difficulty: 2,
        options: SOLO_GAME_OPTIONS,
    });
    sim.load_engine_map(&mesh_bytes, &minimal_unit_tag, GameParameters::solo(2))
        .expect("synthetic map load succeeds");
    let target = |i: usize| sim.engine.monsters[i].flags_8 & 0x800 != 0;
    assert!(target(0));
    assert!(!target(1));
}
