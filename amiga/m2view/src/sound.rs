//! The map's sounds on the V4: the PC client's `MapSound` (ambient sounds, the sim's combat and
//! projectile sounds, map actions, unit voices) playing on Arne's voices. As the client's
//! `app/sound.rs`, without the 3D device or reverb, which Arne does not have.

use std::path::Path;

use mandrake_audio::ReverbMode;
use mandrake_audio::sound_manager::DEFAULT_SOUND_PREFERENCE_FLAGS;
use mandrake_common::NativeVfs;
use mandrake_hud::map_sound::{self, MapSound};
use mandrake_tag::{MeshTag, MonsterSoundType, TagArchive};
use mandrake_view::camera::Camera;

use crate::arne::ArneDevice;

const SOUND_ARCHIVE_NAMES: [&str; 2] =
    ["international small install", "international large install"];

pub struct Sound {
    map: MapSound<ArneDevice>,
    device: ArneDevice,
    extra: Vec<TagArchive>,
}

impl Sound {
    pub fn load(data: &Path, game: &m2replay::Game, camera: &Camera, seed: u32) -> Self {
        let t0 = std::time::Instant::now();
        let vfs = NativeVfs::default_cwd();
        let extra: Vec<TagArchive> = SOUND_ARCHIVE_NAMES
            .iter()
            .map(|n| data.join("tags").join(n))
            .filter_map(|p| TagArchive::open(&vfs, &p.to_string_lossy()).ok())
            .collect();
        let archives: Vec<&TagArchive> = [&game.small, &game.large]
            .into_iter()
            .chain(&extra)
            .collect();
        let ambient = MeshTag::ambient_sound_tag_from_bytes(&game.mesh_data);
        let mut map = MapSound::load(&game.mesh, ambient, &archives, camera.distance, seed);
        map.apply_sound_preferences(DEFAULT_SOUND_PREFERENCE_FLAGS);
        map.apply_sound_config(false, ReverbMode::Off);
        let loaded = map.load_map_sounds(&game.sim, &game.small, &archives);
        // The PC client loads a collection's sequence sounds the first time one plays; on the
        // V4 that read and decode stalls the game for up to a second, so the collections
        // already on the map load now.
        let world = &game.sim.engine;
        let mut collections: Vec<mandrake_common::FourCC> = world
            .monsters
            .iter()
            .map(|m| m.object.collection)
            .chain(world.scenery.iter().map(|s| s.object.collection))
            .chain(world.catalog.collection_table0.keys().copied())
            .collect();
        collections.sort_unstable_by_key(|c| c.as_u32());
        collections.dedup();
        for c in collections {
            map.load_sequence_sounds(c, &archives);
        }
        for (arch, id) in &loaded.missing_voices {
            println!("sound: unit '{arch}' voice 'soun/{id}' not found");
        }
        for id in loaded.missing_combat.iter().chain(&loaded.missing_actions) {
            println!("sound: 'soun/{id}' not found");
        }
        let device = ArneDevice::new();
        println!(
            "sound: {}; {} voiced unit types; Arne channels {:?}; loaded in {:.1} s",
            map.summary(),
            loaded.voiced,
            device.hardware_channels(),
            t0.elapsed().as_secs_f32()
        );
        Self { map, device, extra }
    }

    /// After each tick: the sim's sounds, the map actions' sounds, and the ambient sounds.
    pub fn after_tick(
        &mut self,
        game: &mut m2replay::Game,
        plays: &[mandrake_sim::map_actions::SoundActionPlay],
        visible: Option<&[u32]>,
        camera: &Camera,
    ) {
        let events = game.sim.drain_combat_events();
        let mut sequences = game.sim.drain_sequence_sounds();
        if let Some(visible) = visible {
            let world = &game.sim.engine;
            let (cells, options) = (world.mesh_cells, world.game_options);
            sequences.retain(|s| {
                map_sound::sequence_sound_gate(visible, cells, options, s.world[0], s.world[1])
            });
        }
        if !sequences.is_empty() {
            let archives: Vec<&TagArchive> = [&game.small, &game.large]
                .into_iter()
                .chain(&self.extra)
                .collect();
            for s in &sequences {
                self.map.load_sequence_sounds(s.collection, &archives);
            }
        }
        let listener = self.map.listener(camera);
        self.map
            .play_sim_sounds(&events, &sequences, &listener, &self.device);
        self.map.follow_objects(&game.sim, &self.device);
        self.map.read_fire(&game.sim);
        if !plays.is_empty() {
            self.map
                .play_action_sounds(plays, &game.sim.engine, &listener, &self.device);
        }
        self.map.update(1, &listener, &self.device);
    }

    /// Places the map actions' sounds that go to the nearest visible subject, as the client
    /// does before printing their subtitles.
    pub fn resolve(
        &self,
        plays: &mut [mandrake_sim::map_actions::SoundActionPlay],
        sim: &mandrake_sim::Simulation,
        visible: Option<&[u32]>,
        camera: &Camera,
    ) {
        let listener = self.map.listener(camera);
        map_sound::resolve_nearest_visible(plays, &sim.engine, visible, Some(&listener));
    }

    /// The selected or ordered units answer.
    pub fn voices(
        &mut self,
        sim: &mandrake_sim::Simulation,
        units: &[u32],
        kind: MonsterSoundType,
        camera: &Camera,
    ) {
        let sources = self.map.voice_sources(sim, units);
        if !sources.is_empty() {
            let listener = self.map.listener(camera);
            self.map
                .play_monsters_sound(&sources, kind, &listener, &self.device);
        }
    }

    /// Silences every voice (before the program's buffers go).
    pub fn stop(&mut self) {
        println!("sound: {} sounds started", self.device.started());
        self.map.stop_all(&self.device);
    }
}
