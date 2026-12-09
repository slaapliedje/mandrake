use super::*;
#[cfg(feature = "slow-tests")]
use mandrake_audio::SoundVolumes;
#[cfg(feature = "slow-tests")]
use mandrake_audio::sound_manager::AMBIENT_CHANNELS;
#[cfg(feature = "slow-tests")]
use mandrake_audio::sound_manager::ObjectPlace;

#[cfg(feature = "slow-tests")]
#[test]
fn tfl_levels_play_at_tfl_15s_gains() {
    use mandrake_audio::dsound::{millibels_to_gain, volume_table};
    let level =
        |dsound: &mut [DsoundChannel; CHANNEL_COUNT], sound_3d: bool, volumes: SoundVolumes| {
            let audio = SharedAudio::new(44100, 1.0);
            let mut resampled = HashMap::new();
            let mut pitch = [FULL_VOLUME; CHANNEL_COUNT];
            let mut sources = [DeviceSource::default(); CHANNEL_COUNT];
            let mut backend = DeviceBackend {
                audio: &audio,
                pcm: &[],
                resampled: &mut resampled,
                pitch: &mut pitch,
                sources: &mut sources,
                sound_3d,
                dsound: Some(dsound),
            };
            backend.set_channel_volume(0, &volumes, FULL_VOLUME);
            audio.channel_queue_resampled(
                0,
                Arc::new(SoundBuffer::from_f32_mono(vec![0.5; 4096], 44100)),
            );
            let mut out = vec![0.0f32; 2 * 256];
            audio.fill_stereo(&mut out);
            (out[200] / 0.5, out[201] / 0.5)
        };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
    let mut ds = [DsoundChannel::default(); CHANNEL_COUNT];
    let quiet = millibels_to_gain(-530);
    assert_eq!(volume_table(100), -530);
    let (l, r) = level(&mut ds, false, SoundVolumes::flat(100));
    assert!(near(l, quiet) && near(r, quiet), "{l} {r}");
    assert!(device_gain(100) < quiet * 0.9, "OpenAL's curve is lower");
    let (l, _) = level(&mut ds, false, SoundVolumes::flat(FULL_VOLUME));
    assert!(near(l, quiet), "the refused volume stays: {l}");
    let mut fresh = [DsoundChannel::default(); CHANNEL_COUNT];
    let panned = SoundVolumes {
        volume: FULL_VOLUME,
        attenuated: 150,
        left: 150 / 8,
        right: 150,
    };
    let entry = volume_table(150);
    let (l, r) = level(&mut fresh, false, panned);
    assert!(near(l, millibels_to_gain(entry)), "{l}");
    let pan = volume_table(18 * 0x180 / 150);
    assert_eq!(pan, -1215);
    assert!(near(r, millibels_to_gain(entry + pan)), "{r}");
    let mut three_d = [DsoundChannel::default(); CHANNEL_COUNT];
    let (l, r) = level(&mut three_d, true, SoundVolumes::flat(100));
    assert!(near(l, quiet) && near(r, quiet), "{l} {r}");
}

fn empty_mesh(cells: u16) -> MeshTag {
    MeshTag {
        mesh_id: FourCC::new(*b"test"),
        landscape_tag: FourCC::new(*b"test"),
        media_tag: FourCC::new(*b"test"),
        submesh_w: 3,
        submesh_h: 3,
        cell_width: cells,
        cell_height: cells,
        total_cells: 0,
        mesh_offset: 0,
        mesh_size: 0,
        cells: Vec::new(),
        palette_count: 0,
        palette_offset: 0,
        marker_count: 0,
        marker_offset: 0,
        palettes: Vec::new(),
        markers: Vec::new(),
        string_list_tag: None,
        overhead_tag: None,
        pregame_story_tag: None,
        postgame_tag: None,
        next_mesh_id: None,
        landscape_shading: Default::default(),
        reverb: None,
    }
}

#[test]
fn sim_events_ask_for_their_tags_sounds() {
    let mut catalog = ProjectileCatalog::default();
    let mut raw = vec![0u8; 256];
    raw[0x04..0x08].copy_from_slice(b"dwm2");
    raw[0x3c..0x40].copy_from_slice(b"dwbf");
    let dwbl = FourCC::new(*b"dwbl");
    catalog.projectiles.insert(
        dwbl,
        mandrake_tag::ProjectileDefinition::from_bytes(dwbl, &raw).unwrap(),
    );
    let tags = SimSoundTags::from_catalog(&catalog);
    let created = CombatEvent::ProjectileCreated {
        tick: 3,
        definition: dwbl,
        object: 1,
        identifier: -1,
        point: [1, 2, 3],
        facing: 0,
        velocity: [4, -5, 6],
    };
    assert_eq!(
        tags.event_request(&created),
        Some(SoundRequest {
            sound: FourCC::new(*b"dwbf"),
            world: [1, 2, 3],
            flags: 0,
            object: Some(ChannelObject {
                index: 1,
                identifier: -1,
            }),
            velocity: [4, -5, 6],
        })
    );
    let hit = CombatEvent::HitReaction {
        tick: 0,
        unit_id: 1,
    };
    assert_eq!(tags.event_request(&hit), None);
}

#[test]
fn a_sequence_plays_first_last_key() {
    let mut c = vec![0u8; 320 + 0x400];
    c[0x80..0x84].copy_from_slice(&1i32.to_be_bytes());
    c[0x84..0x88].copy_from_slice(&0i32.to_be_bytes());
    c[320 + 64..320 + 68].copy_from_slice(&0x100i32.to_be_bytes());
    c[320 + 0x100 + 0x18..320 + 0x100 + 0x1c].copy_from_slice(b"frst");
    c[320 + 0x100 + 0x1c..320 + 0x100 + 0x20].copy_from_slice(b"keyf");
    c[320 + 0x100 + 0x20..320 + 0x100 + 0x24].copy_from_slice(&[0xff; 4]);
    let id = FourCC::new(*b"coll");
    let mut tags = SimSoundTags::default();
    tags.add_collection(id, || Some(c));
    let s = SequenceSound {
        tick: 1,
        object: 1,
        identifier: -1,
        collection: id,
        sounds: mandrake_sim::engine_rng::AnimSounds {
            sequence: 0,
            first: true,
            key: true,
            last: true,
        },
        world: [0; 3],
        request_flags: 1,
        velocity: [0; 3],
    };
    let got: Vec<FourCC> = tags.sequence_requests(&s).iter().map(|r| r.sound).collect();
    assert_eq!(got, [FourCC::new(*b"frst"), FourCC::new(*b"keyf")]);
}

#[test]
fn the_sequence_sound_gate_reads_the_rest_of_the_word() {
    let mesh = (32, 2);
    let at = |cell: i32| (cell * 512 + 5, 512 + 5);
    let gate = |visible: &[u32], options, (x, y)| sequence_sound_gate(visible, mesh, options, x, y);
    let mut visible = [0u32; 4];
    assert!(!gate(&visible, 0, at(3)));
    assert!(gate(&visible, 0x20_0000, at(3)));
    assert!(gate(&visible, 0x20_0000, (-1, -1)));
    visible[2] = 1 << (2 * 3);
    assert!(gate(&visible, 0, at(3)));
    assert!(gate(&visible, 0, at(1)), "a later cell of the word");
    assert!(!gate(&visible, 0, at(4)), "an earlier cell of the word");
    assert!(!gate(&visible, 0, at(16)), "the next word");
    assert!(!gate(&visible, 0, (-1, 517)));
    assert!(!gate(&visible, 0, (33 * 512, 517)));
}

#[test]
fn map_sound_defaults_dry_and_clears_reverb_on_stop_and_drop() {
    let audio = SharedAudio::new(44_100, 1.0);
    audio.set_reverb(Some(&REVERB_PRESETS[0]));

    let mut dry_map: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 1);
    dry_map.mesh_reverb = Some(13);
    assert!(!dry_map.manager.sound_3d);
    dry_map.sync_reverb(&audio);
    assert_eq!(audio.reverb_preset(), None);

    let mut reverb_map: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 2);
    reverb_map.mesh_reverb = Some(13);
    reverb_map.apply_sound_preferences(SOUND_PREFERENCE_3D | SOUND_PREFERENCE_AMBIENT);
    reverb_map.sync_reverb(&audio);
    assert_eq!(audio.reverb_preset(), Some(REVERB_PRESETS[13]));

    reverb_map.stop_all(&audio);
    assert_eq!(audio.reverb_preset(), None);

    reverb_map.sync_reverb(&audio);
    assert_eq!(audio.reverb_preset(), Some(REVERB_PRESETS[13]));
    drop(reverb_map);
    assert_eq!(audio.reverb_preset(), None);

    let mut first: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 3);
    first.mesh_reverb = Some(8);
    first.apply_sound_preferences(SOUND_PREFERENCE_3D | SOUND_PREFERENCE_AMBIENT);
    first.sync_reverb(&audio);
    assert_eq!(audio.reverb_preset(), Some(REVERB_PRESETS[8]));

    let mut second: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 4);
    second.mesh_reverb = Some(13);
    second.apply_sound_preferences(SOUND_PREFERENCE_3D | SOUND_PREFERENCE_AMBIENT);
    second.sync_reverb(&audio);
    assert_eq!(audio.reverb_preset(), Some(REVERB_PRESETS[13]));

    drop(first);
    assert_eq!(audio.reverb_preset(), Some(REVERB_PRESETS[13]));
    drop(second);
    assert_eq!(audio.reverb_preset(), None);
}

fn synthetic_soun_bytes() -> Vec<u8> {
    let mut raw = vec![0u8; 64 + 32 + 32 + 34];
    raw[0x06..0x08].copy_from_slice(&0xffffu16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x0e..0x10].copy_from_slice(&0x0100i16.to_be_bytes());
    raw[0x14..0x18].copy_from_slice(&96u32.to_be_bytes());
    raw[0x18..0x1c].copy_from_slice(&66u32.to_be_bytes());
    raw[0x24..0x28].copy_from_slice(&1u32.to_be_bytes());
    raw[0x28..0x2c].copy_from_slice(&64u32.to_be_bytes());
    raw[0x2c..0x30].copy_from_slice(&32u32.to_be_bytes());
    let hdr = 96;
    raw[hdr..hdr + 4].copy_from_slice(&1u32.to_be_bytes());
    raw[hdr + 4..hdr + 6].copy_from_slice(&16u16.to_be_bytes());
    raw[hdr + 6..hdr + 8].copy_from_slice(&1u16.to_be_bytes());
    raw[hdr + 8..hdr + 10].copy_from_slice(&1u16.to_be_bytes());
    raw[hdr + 12..hdr + 16].copy_from_slice(&0x5622_0000u32.to_be_bytes());
    raw[hdr + 16..hdr + 20].copy_from_slice(&1u32.to_be_bytes());
    raw[hdr + 32..hdr + 66].fill(0x5a);
    raw
}

fn synthetic_soun_archive(id: FourCC) -> TagArchive {
    let header = mandrake_tag::tfl::GorTagHeader {
        name: "test".to_owned(),
        name_bytes: [0; 32],
        group: FourCC(*b"soun"),
        id,
        reserved: 0,
        version: 1,
        unknown_2c: 0,
        flags: 0,
        offset: 0,
        size: 0,
        user_data: 0,
    };
    TagArchive::from_tfl_tags("synth", vec![(header, synthetic_soun_bytes())])
}

#[test]
fn map_sound_matrix_of_sound_3d_and_reverb_modes() {
    let archive = synthetic_soun_archive(FourCC(*b"test"));
    let here = WorldPoint::new(48 * WORLD_ONE, 40 * WORLD_ONE, 256);
    let listener = SoundListener {
        location: WorldPoint::new(here.x, here.y + WORLD_ONE, 0),
        facing: 0,
    };

    let cases = [
        (true, ReverbMode::Auto, Some(0), None),
        (true, ReverbMode::Auto, Some(6), Some(REVERB_PRESETS[6])),
        (true, ReverbMode::Auto, Some(8), Some(REVERB_PRESETS[8])),
        (true, ReverbMode::Auto, Some(21), Some(REVERB_PRESETS[21])),
        (true, ReverbMode::Auto, Some(15), None),
        (true, ReverbMode::Auto, Some(18), None),
        (true, ReverbMode::Auto, Some(19), None),
        (true, ReverbMode::On, Some(0), Some(REVERB_PRESETS[19])),
        (true, ReverbMode::On, Some(6), Some(REVERB_PRESETS[6])),
        (true, ReverbMode::On, Some(8), Some(REVERB_PRESETS[8])),
        (true, ReverbMode::On, Some(15), Some(REVERB_PRESETS[15])),
        (true, ReverbMode::On, Some(18), Some(REVERB_PRESETS[18])),
        (true, ReverbMode::On, Some(19), Some(REVERB_PRESETS[19])),
        (true, ReverbMode::On, Some(21), Some(REVERB_PRESETS[21])),
        (true, ReverbMode::Off, Some(0), None),
        (true, ReverbMode::Off, Some(8), None),
        (true, ReverbMode::Off, Some(15), None),
        (true, ReverbMode::Off, Some(21), None),
        (false, ReverbMode::Auto, Some(0), None),
        (false, ReverbMode::Auto, Some(8), None),
        (false, ReverbMode::Auto, Some(15), None),
        (false, ReverbMode::On, Some(0), None),
        (false, ReverbMode::On, Some(8), None),
        (false, ReverbMode::On, Some(15), None),
        (false, ReverbMode::Off, Some(0), None),
        (false, ReverbMode::Off, Some(8), None),
    ];

    for (sound_3d, reverb_mode, mesh_reverb, expected_reverb) in cases {
        let audio = SharedAudio::new(44_100, 1.0);
        let mut sound: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 7);
        sound.mesh_reverb = mesh_reverb;
        sound.apply_sound_preferences(0);
        sound.apply_sound_config(sound_3d, reverb_mode);
        sound.sync_reverb(&audio);

        assert_eq!(
            audio.reverb_preset(),
            expected_reverb,
            "sound_3d={sound_3d} reverb={reverb_mode:?} mesh_reverb={mesh_reverb:?}"
        );
        assert_eq!(sound.manager.sound_3d, sound_3d);

        let idx = sound.load_sound(FourCC(*b"test"), &[&archive]).unwrap();
        let ch = sound
            .play_with_flags(idx, here, 1, &listener, &audio)
            .expect("sound queued");
        if sound_3d {
            let space = audio
                .channel_space(ch)
                .expect("3D channel space active when sound_3d=true");
            assert!(matches!(space.place, Place3d::At { .. }));
        } else {
            assert_eq!(audio.channel_space(ch), None);
        }
    }
}

#[test]
fn resolve_reverb_preset_activates_indoor_and_skips_outdoor_under_auto() {
    for id in (1..=14).chain(std::iter::once(21)) {
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::Auto, Some(id)),
            Some(id as usize),
            "indoor preset {id} should be active under Auto"
        );
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::On, Some(id)),
            Some(id as usize),
            "indoor preset {id} should be active under On"
        );
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::Off, Some(id)),
            None,
            "indoor preset {id} should be dry under Off"
        );
        for mode in [ReverbMode::Auto, ReverbMode::On, ReverbMode::Off] {
            assert_eq!(resolve_reverb_preset(false, mode, Some(id)), None);
        }
    }

    for id in 15..=20 {
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::Auto, Some(id)),
            None,
            "outdoor preset {id} should be dry under Auto"
        );
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::On, Some(id)),
            Some(id as usize),
            "outdoor preset {id} should be active under On"
        );
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::Off, Some(id)),
            None,
            "outdoor preset {id} should be dry under Off"
        );
        for mode in [ReverbMode::Auto, ReverbMode::On, ReverbMode::Off] {
            assert_eq!(resolve_reverb_preset(false, mode, Some(id)), None);
        }
    }

    for raw in [None, Some(-1), Some(0), Some(22), Some(25), Some(99)] {
        assert_eq!(resolve_reverb_preset(true, ReverbMode::Auto, raw), None);
        assert_eq!(resolve_reverb_preset(true, ReverbMode::Off, raw), None);
        assert_eq!(
            resolve_reverb_preset(true, ReverbMode::On, raw),
            raw.map(|_| 19)
        );
    }
}

#[test]
fn world_point_matches_marker_mapping() {
    let sound: MapSound = MapSound::load(&empty_mesh(96), None, &[], 10.0, 1);
    let p = sound.world_point([48.0 - 10.0, 0.5, 20.0 - 48.0]);
    assert_eq!(
        p,
        WorldPoint::new(10 * WORLD_ONE, 20 * WORLD_ONE, WORLD_ONE / 2)
    );
}

#[cfg(feature = "slow-tests")]
#[test]
fn listener_maps_client_camera_to_world_units() {
    let mesh = MeshTag {
        mesh_id: FourCC::new(*b"test"),
        landscape_tag: FourCC::new(*b"test"),
        media_tag: FourCC::new(*b"test"),
        submesh_w: 3,
        submesh_h: 3,
        cell_width: 96,
        cell_height: 96,
        total_cells: 0,
        mesh_offset: 0,
        mesh_size: 0,
        cells: Vec::new(),
        palette_count: 0,
        palette_offset: 0,
        marker_count: 0,
        marker_offset: 0,
        palettes: Vec::new(),
        markers: Vec::new(),
        string_list_tag: None,
        overhead_tag: None,
        pregame_story_tag: None,
        postgame_tag: None,
        next_mesh_id: None,
        landscape_shading: Default::default(),
        reverb: None,
    };
    let sound: MapSound = MapSound::load(&mesh, None, &[], 10.0, 1);
    let camera = Camera::from_myth_observer([0.0, 8.0, 0.0], 0.0, -27f32.to_radians(), 0.0);
    let mut s = sound;
    s.observer_distance = camera.distance;
    let l = s.listener(&camera);
    assert!((l.location.x - (48 + 6) * 512).abs() <= 2, "{:?}", l);
    assert!((l.location.y - 48 * 512).abs() <= 2, "{:?}", l);
    assert_eq!(l.facing, 0, "{:?}", l);
}

mod game_sound_tests {
    use super::super::*;

    const SOLO: u32 = 0x200c_40fc;
    const NETWORK: u32 = 0x200c_407c;

    #[test]
    fn the_queue_plays_what_the_engine_played() {
        const FILM: u32 = 0x200c_40bc;
        const ASKED: [u32; 15] = [
            12156, 12356, 12474, 12573, 12717, 12809, 12827, 12827, 12897, 13011, 13140, 13303,
            13852, 13985, 14016,
        ];
        const PLAYED: [(u32, u16); 6] = [
            (12179, 7),
            (12448, 7),
            (12713, 8),
            (13015, 8),
            (13314, 8),
            (13875, 7),
        ];
        let mut s = GameSounds::default();
        let mut got = Vec::new();
        for tick in 12100..14017 {
            for _ in ASKED.iter().filter(|a| **a == tick) {
                s.queue(if tick == 14016 { 6 } else { 7 }, FILM, false);
            }
            let counter = tick + 1;
            let next = PLAYED.iter().find(|p| p.0 > counter).map(|p| p.0);
            let ended = next.is_some_and(|n| counter + 0x17 >= n);
            if let Some(id) = s.update(1, |_| !ended) {
                got.push((counter, id));
                s.started(1);
            }
        }
        assert_eq!(got, PLAYED);
    }

    #[test]
    fn a_solo_game_has_no_end_sound() {
        let mut s = GameSounds::default();
        s.queue(6, SOLO, false);
        s.queue(5, SOLO, false);
        assert_eq!(s.update(1, |_| false), None);
        s.queue(6, NETWORK, false);
        assert_eq!(s.update(1, |_| false), Some(6));
    }

    #[test]
    fn sounds_wait_their_turn_and_casualties_gather() {
        let mut s = GameSounds::default();
        s.queue(7, SOLO, false);
        s.queue(7, SOLO, false);
        s.queue(7, SOLO, false);
        for _ in 0..0x16 {
            assert_eq!(s.update(1, |_| false), None);
        }
        assert_eq!(s.update(1, |_| false), Some(8));
        s.started(3);
        s.queue(0x15, SOLO, false);
        assert_eq!(s.update(1, |_| true), None);
        assert_eq!(s.update(1, |_| false), None);
        for _ in 0..0x16 {
            assert_eq!(s.update(1, |_| false), None);
        }
        assert_eq!(s.update(1, |_| false), Some(0x15));
        let mut full = GameSounds::default();
        for id in [1, 2, 3, 4, 5] {
            full.queue(id, NETWORK, false);
        }
        assert_eq!(full.queue.len(), 4);
        full.queue(1, NETWORK, true);
    }
}
