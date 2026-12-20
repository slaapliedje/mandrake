//! The menus' sounds: music, narration and ambient loops cued by the session, on one stereo
//! channel of an audio output ([`MenuAudio`]: the shared mixer on the PC, an Arne voice on the
//! V4).

use mandrake_audio::sound_manager::{FULL_VOLUME, device_gain};
use mandrake_audio::{EngineChannelStatus, SharedAudio, SoundBuffer};
use mandrake_common::{FourCC, LocalRandom};
use mandrake_session::SoundCue;
use mandrake_tag::sound::PermutationHistory;
use mandrake_tag::tag_files::engine_interface_tag_files_with_options;
use mandrake_tag::{AmbientSoundTag, SoundTag, TagArchive, TagLookup};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{debug, warn};

const STEREO_CHANNEL: usize = 7;

/// What the menu sound needs of an audio output.
pub trait MenuAudio {
    fn sounding_channel_count(&self) -> usize;
    fn channel_status(&self, channel: usize) -> EngineChannelStatus;
    fn channel_stop(&self, channel: usize);
    fn channel_set_gains(&self, channel: usize, left: f32, right: f32);
    /// Queue a buffer already at [`Self::device_rate`].
    fn channel_queue_resampled(&self, channel: usize, buffer: Arc<SoundBuffer>);
    fn device_rate(&self) -> u32;
}

impl MenuAudio for SharedAudio {
    fn sounding_channel_count(&self) -> usize {
        SharedAudio::sounding_channel_count(self)
    }
    fn channel_status(&self, channel: usize) -> EngineChannelStatus {
        SharedAudio::channel_status(self, channel)
    }
    fn channel_stop(&self, channel: usize) {
        SharedAudio::channel_stop(self, channel);
    }
    fn channel_set_gains(&self, channel: usize, left: f32, right: f32) {
        SharedAudio::channel_set_gains(self, channel, left, right);
    }
    fn channel_queue_resampled(&self, channel: usize, buffer: Arc<SoundBuffer>) {
        SharedAudio::channel_queue_resampled(self, channel, buffer);
    }
    fn device_rate(&self) -> u32 {
        SharedAudio::device_rate(self)
    }
}
const MS_PER_TICK: u64 = 1000 / 30;
pub const NO_MENU_MUSIC: u16 = 8;

trait SoundSource {
    fn sound(&mut self, plugins: &[String], id: FourCC, rate: u32) -> Reading;
    fn ambient(&mut self, plugins: &[String], id: FourCC) -> Option<FourCC>;
}

pub enum Reading {
    Sound(Loaded),
    NotThisTime,
    Failed,
}

pub struct Loaded {
    pub buffer: Arc<SoundBuffer>,
    pub gain: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Fade {
    from_ms: u64,
    length_ms: u64,
}

impl Fade {
    pub fn merge(current: Option<Self>, ticks: u16, now_ms: u64) -> Self {
        let candidate = Self {
            from_ms: now_ms,
            length_ms: u64::from(ticks) * MS_PER_TICK,
        };
        match current {
            Some(existing)
                if existing.from_ms.saturating_add(existing.length_ms)
                    <= candidate.from_ms.saturating_add(candidate.length_ms) =>
            {
                existing
            }
            _ => candidate,
        }
    }

    pub fn gain_at(self, base_gain: f32, now_ms: u64) -> Option<f32> {
        let elapsed = now_ms.saturating_sub(self.from_ms);
        if elapsed >= self.length_ms {
            return None;
        }
        Some(base_gain * (1.0 - elapsed as f32 / self.length_ms as f32))
    }
}

pub struct MenuSound<A: MenuAudio = SharedAudio> {
    link: Option<A>,
    source: Box<dyn SoundSource>,
    plugins: Vec<String>,
    failed: HashSet<(Vec<String>, FourCC)>,
    playing: Option<FourCC>,
    gain: f32,
    looping: Option<Arc<SoundBuffer>>,
    fade: Option<Fade>,
}

impl<A: MenuAudio> MenuSound<A> {
    pub fn new(
        link: Option<A>,
        game_dir: PathBuf,
        interface_plugin: Option<String>,
        seed: u32,
    ) -> Self {
        Self::new_with_metaserver(link, game_dir, interface_plugin, None, seed)
    }

    pub fn new_with_metaserver(
        link: Option<A>,
        game_dir: PathBuf,
        interface_plugin: Option<String>,
        metaserver_plugin: Option<String>,
        seed: u32,
    ) -> Self {
        Self::with_source(
            link,
            Box::new(GameSounds {
                game_dir,
                interface_plugin,
                metaserver_plugin,
                lookup: None,
                draw: Draw::new(seed),
            }),
        )
    }

    pub fn tfl(link: Option<A>, archive: Arc<TagArchive>, seed: u32) -> Self {
        Self::with_source(
            link,
            Box::new(TflSounds {
                archive,
                draw: Draw::new(seed),
            }),
        )
    }

    fn with_source(link: Option<A>, source: Box<dyn SoundSource>) -> Self {
        Self {
            link,
            source,
            plugins: Vec::new(),
            failed: HashSet::new(),
            playing: None,
            gain: 0.0,
            looping: None,
            fade: None,
        }
    }

    /// Upstream reads menu sounds on a worker thread from here on; this port has no threads on
    /// the 68k and reads them when asked, so it stays as it is.
    pub fn into_async(self) -> Self {
        self
    }

    pub fn set_plugins(&mut self, plugins: &[String]) {
        if self.plugins != plugins {
            self.plugins = plugins.to_vec();
        }
    }

    pub fn busy(&self) -> bool {
        self.link
            .as_ref()
            .is_some_and(|link| link.sounding_channel_count() > 0)
    }

    pub fn cue(&mut self, cue: SoundCue, now_ms: u64) {
        if self.link.is_none() {
            return;
        }
        debug!("menu sound: {cue:?}");
        match cue {
            SoundCue::Music(tag) | SoundCue::Narration(tag) => self.play(tag),
            SoundCue::Ambient(tag) => self.play_ambient(tag),
            SoundCue::FadeOut { ticks } => self.fade_out(ticks, now_ms),
            SoundCue::Stop => self.stop(),
        }
    }

    pub fn update(&mut self, now_ms: u64) {
        let Some(link) = &self.link else { return };
        if let Some(fade) = self.fade {
            let Some(gain) = fade.gain_at(self.gain, now_ms) else {
                self.stop();
                return;
            };
            link.channel_set_gains(STEREO_CHANNEL, gain, gain);
        }
        if self.playing.is_none() {
            return;
        }
        match link.channel_status(STEREO_CHANNEL) {
            EngineChannelStatus::Queued => {}
            status => match &self.looping {
                Some(buffer) => link.channel_queue_resampled(STEREO_CHANNEL, buffer.clone()),
                None if status == EngineChannelStatus::Idle => self.playing = None,
                None => {}
            },
        }
    }

    fn fade_out(&mut self, ticks: u16, now_ms: u64) {
        if self.playing.is_none() {
            return;
        }
        self.fade = Some(Fade::merge(self.fade, ticks, now_ms));
    }

    pub fn stop(&mut self) {
        self.fade = None;
        self.looping = None;
        if self.playing.take().is_some()
            && let Some(link) = &self.link
        {
            link.channel_stop(STEREO_CHANNEL);
        }
    }

    pub fn end_ambient(&mut self) {
        if self.looping.is_some() {
            self.stop();
        }
    }

    fn play(&mut self, tag: FourCC) {
        if self.playing == Some(tag) && self.fade.is_none() {
            return;
        }
        let Some(sound) = self.load(tag) else {
            return;
        };
        self.start(tag, sound, false);
    }

    fn play_ambient(&mut self, tag: FourCC) {
        let continuous = self.source.ambient(&self.plugins, tag);
        let Some(sound) = continuous.and_then(|id| self.load(id)) else {
            warn!("menu sound: no ambient {}", tag.as_str());
            return;
        };
        self.start(tag, sound, true);
    }

    fn start(&mut self, tag: FourCC, sound: Loaded, looping: bool) {
        let Some(link) = &self.link else { return };
        link.channel_stop(STEREO_CHANNEL);
        link.channel_set_gains(STEREO_CHANNEL, sound.gain, sound.gain);
        link.channel_queue_resampled(STEREO_CHANNEL, sound.buffer.clone());
        self.playing = Some(tag);
        self.gain = sound.gain;
        self.fade = None;
        self.looping = looping.then_some(sound.buffer);
    }

    fn load(&mut self, id: FourCC) -> Option<Loaded> {
        let key = (self.plugins.clone(), id);
        if self.failed.contains(&key) {
            return None;
        }
        let rate = self.link.as_ref()?.device_rate();
        let started = mandrake_sprites::clock::Instant::now();
        let reading = self.source.sound(&self.plugins, id, rate);
        debug!(
            "menu sound: {} read in {} ms",
            id.as_str(),
            started.elapsed().as_millis()
        );
        match reading {
            Reading::Sound(sound) => Some(sound),
            Reading::NotThisTime => None,
            Reading::Failed => {
                warn!("menu sound: sound {} won't read", id.as_str());
                self.failed.insert(key);
                None
            }
        }
    }
}

struct GameSounds {
    game_dir: PathBuf,
    interface_plugin: Option<String>,
    metaserver_plugin: Option<String>,
    lookup: Option<(Vec<String>, TagLookup)>,
    draw: Draw,
}

pub struct Draw {
    random: LocalRandom,
    histories: HashMap<FourCC, PermutationHistory>,
}

impl Draw {
    pub fn new(seed: u32) -> Self {
        Self {
            random: LocalRandom::new(seed),
            histories: HashMap::new(),
        }
    }

    pub fn play(&mut self, id: FourCC, tag: Option<SoundTag>, rate: u32) -> Reading {
        let Some(tag) = tag else {
            return Reading::Failed;
        };
        let random = &mut self.random;
        let mut draw = |low: i16, delta: i16| {
            if delta > 0 {
                low as i32 + ((random.next_u16() as i32 * delta as i32) >> 16)
            } else {
                low as i32
            }
        };
        let pitch = draw(tag.pitch_lower_bound, tag.pitch_delta);
        let volume = draw(tag.volume_lower_bound, tag.volume_delta);
        let history = self.histories.entry(id).or_default();
        let Some(permutation) = tag.choose_permutation(history, || random.next_u16()) else {
            return Reading::NotThisTime;
        };
        let Some(buffer) = tag.decode_permutation(permutation).and_then(|pcm| {
            SoundBuffer::from_pcm16_interleaved(pcm.channels, pcm.sample_rate, pcm.samples)
        }) else {
            return Reading::Failed;
        };
        let pitch = pitch.max(1) as f32 / f32::from(FULL_VOLUME);
        // At the device's own rate and pitch the samples are kept as they are (an output that
        // plays the game's rate, as Arne does, then converts nothing).
        let buffer = if buffer.sample_rate() == rate && (pitch - 1.0).abs() < 1e-6 {
            buffer
        } else {
            mandrake_audio::resample_buffer_with_pitch(&buffer, rate, pitch)
        };
        Reading::Sound(Loaded {
            buffer: Arc::new(buffer),
            gain: device_gain(volume as i16),
        })
    }
}

impl GameSounds {
    fn tag(&mut self, plugins: &[String], group: FourCC, id: FourCC) -> Option<Vec<u8>> {
        let matches = self
            .lookup
            .as_ref()
            .is_some_and(|(keys, _)| keys.as_slice() == plugins);
        if !matches {
            let names: Vec<&str> = plugins.iter().map(String::as_str).collect();
            self.lookup = Some((
                plugins.to_vec(),
                TagLookup::open(&engine_interface_tag_files_with_options(
                    &self.game_dir,
                    &names,
                    self.interface_plugin.as_deref(),
                    self.metaserver_plugin.as_deref(),
                )),
            ));
        }
        self.lookup.as_ref()?.1.get(group, id)
    }
}

impl SoundSource for GameSounds {
    fn sound(&mut self, plugins: &[String], id: FourCC, rate: u32) -> Reading {
        let tag = self
            .tag(plugins, FourCC(*b"soun"), id)
            .and_then(|data| SoundTag::from_bytes(&data).ok());
        self.draw.play(id, tag, rate)
    }

    fn ambient(&mut self, plugins: &[String], id: FourCC) -> Option<FourCC> {
        self.tag(plugins, FourCC(*b"amso"), id)
            .and_then(|data| AmbientSoundTag::from_bytes(&data).ok())
            .and_then(|tag| tag.continuous_sound())
    }
}

struct TflSounds {
    archive: Arc<TagArchive>,
    draw: Draw,
}

impl SoundSource for TflSounds {
    fn sound(&mut self, _: &[String], id: FourCC, rate: u32) -> Reading {
        let tag = mandrake_session::tfl::tfl_tag(&self.archive, b"soun", id).and_then(
            |(version, data)| mandrake_tag::tfl::menus::tfl_menu_sound(id, version, &data).ok(),
        );
        self.draw.play(id, tag, rate)
    }

    fn ambient(&mut self, _: &[String], id: FourCC) -> Option<FourCC> {
        let (_, data) = mandrake_session::tfl::tfl_tag(&self.archive, b"amso", id)?;
        AmbientSoundTag::from_bytes(&data)
            .ok()
            .and_then(|tag| tag.continuous_sound())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    struct Fake {
        frames: usize,
    }

    impl SoundSource for Fake {
        fn sound(&mut self, _: &[String], id: FourCC, _: u32) -> Reading {
            if id == FourCC(*b"none") {
                return Reading::Failed;
            }
            Reading::Sound(Loaded {
                buffer: Arc::new(SoundBuffer::from_f32_stereo(
                    vec![0.25; self.frames * 2],
                    RATE,
                )),
                gain: 1.0,
            })
        }

        fn ambient(&mut self, _: &[String], _: FourCC) -> Option<FourCC> {
            Some(FourCC(*b"loop"))
        }
    }

    fn rig(frames: usize) -> (MenuSound, SharedAudio) {
        let audio = SharedAudio::new(RATE, 1.0);
        let link = audio.clone();
        (
            MenuSound::with_source(Some(link), Box::new(Fake { frames })),
            audio,
        )
    }

    const TRACK: FourCC = FourCC(*b"mamm");

    fn mix(audio: &SharedAudio, frames: usize) -> f32 {
        let mut out = vec![0.0; frames * 2];
        audio.fill_stereo(&mut out);
        out.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    #[test]
    fn a_cue_plays_on_the_stereo_channel_until_it_ends() {
        let (mut sound, audio) = rig(RATE as usize / 10);
        assert!(!sound.busy());
        sound.cue(SoundCue::Music(TRACK), 0);
        assert!(sound.busy());
        assert_eq!(
            audio.channel_status(STEREO_CHANNEL),
            EngineChannelStatus::Playing
        );
        assert!(mix(&audio, 100) > 0.0, "it reaches the mixer");
        mix(&audio, RATE as usize);
        sound.update(100);
        assert!(!sound.busy(), "over, and another may be picked");
    }

    #[test]
    fn a_fade_runs_down_and_stops() {
        let (mut sound, audio) = rig(RATE as usize * 10);
        sound.cue(SoundCue::Narration(TRACK), 0);
        mix(&audio, 512);
        let full = mix(&audio, 512);
        sound.cue(SoundCue::FadeOut { ticks: 15 }, 1000);
        sound.update(1000 + 250);
        mix(&audio, 512);
        let half = mix(&audio, 512);
        assert!(half < full * 0.6 && half > full * 0.4, "{half} of {full}");
        assert!(sound.busy(), "it's still sounding");
        sound.update(1000 + 15 * MS_PER_TICK);
        assert!(!sound.busy());
    }

    #[test]
    fn the_sooner_fade_wins() {
        let (mut sound, _audio) = rig(RATE as usize * 10);
        sound.cue(SoundCue::Narration(TRACK), 0);
        sound.cue(SoundCue::FadeOut { ticks: 15 }, 0);
        sound.cue(SoundCue::FadeOut { ticks: 60 }, 16);
        sound.update(15 * MS_PER_TICK);
        assert!(!sound.busy());
    }

    #[test]
    fn a_fade_leaves_a_maps_sound_alone() {
        let (mut sound, audio) = rig(RATE as usize);
        let buffer = Arc::new(SoundBuffer::from_f32_stereo(vec![0.1; 48_000], RATE));
        audio.channel_queue_resampled(STEREO_CHANNEL, buffer);
        sound.cue(SoundCue::FadeOut { ticks: 60 }, 0);
        sound.update(3000);
        assert!(sound.busy(), "still playing");
        sound.stop();
        assert!(sound.busy(), "stop too");
    }

    #[test]
    fn a_missing_tag_is_asked_for_once() {
        let (mut sound, _audio) = rig(100);
        let none = FourCC(*b"none");
        sound.cue(SoundCue::Music(none), 0);
        assert!(!sound.busy());
        assert_eq!(sound.failed.len(), 1);
        sound.cue(SoundCue::Music(none), 0);
        assert!(!sound.busy());
    }

    #[test]
    fn no_device_is_never_busy() {
        let mut sound = MenuSound::<SharedAudio>::new(None, PathBuf::new(), None, 0);
        sound.cue(SoundCue::Music(TRACK), 0);
        sound.update(1);
        assert!(!sound.busy());
    }

    #[test]
    fn a_new_sound_cuts_the_last() {
        let (mut sound, audio) = rig(RATE as usize * 10);
        sound.cue(SoundCue::Music(TRACK), 0);
        mix(&audio, 512);
        sound.cue(SoundCue::Narration(FourCC(*b"na01")), 0);
        assert_eq!(sound.playing, Some(FourCC(*b"na01")));
        assert_eq!(
            audio.channel_status(STEREO_CHANNEL),
            EngineChannelStatus::Playing,
            "not queued behind it"
        );
    }

    #[test]
    fn an_ambient_loops() {
        let (mut sound, audio) = rig(4800);
        sound.cue(SoundCue::Ambient(FourCC(*b"wisc")), 0);
        for at in 0..20 {
            sound.update(at);
            assert!(mix(&audio, 960) > 0.0, "still going at {at}");
        }
        sound.cue(SoundCue::Stop, 20);
        assert!(!sound.busy());
    }

    struct TempGameDir(PathBuf);

    impl TempGameDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mandrake-menu-sound-{label}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("tags")).unwrap();
            std::fs::create_dir_all(dir.join("plugins")).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempGameDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn synthetic_soun(volume: i16) -> Vec<u8> {
        let perm_off = 0x40usize;
        let data_off = perm_off + 32;
        let data_size = 32 + 34;
        let mut d = vec![0u8; data_off + data_size];
        d[0..4].copy_from_slice(&1u32.to_be_bytes());
        d[4..6].copy_from_slice(&2i16.to_be_bytes());
        d[6..8].copy_from_slice(&0xffffu16.to_be_bytes());
        d[8..10].copy_from_slice(&FULL_VOLUME.to_be_bytes());
        d[10..12].copy_from_slice(&FULL_VOLUME.to_be_bytes());
        d[14..16].copy_from_slice(&volume.to_be_bytes());
        d[18..20].copy_from_slice(&(-2i16).to_be_bytes());
        d[20..24].copy_from_slice(&(data_off as u32).to_be_bytes());
        d[24..28].copy_from_slice(&(data_size as u32).to_be_bytes());
        d[28..32].copy_from_slice(&[0xff; 4]);
        d[36..40].copy_from_slice(&1u32.to_be_bytes());
        d[40..44].copy_from_slice(&(perm_off as u32).to_be_bytes());
        d[44..48].copy_from_slice(&32u32.to_be_bytes());
        d[perm_off + 6..perm_off + 10].copy_from_slice(b"tone");
        d[data_off..data_off + 4].copy_from_slice(&1u32.to_be_bytes());
        d[data_off + 4..data_off + 6].copy_from_slice(&16u16.to_be_bytes());
        d[data_off + 6..data_off + 8].copy_from_slice(&1u16.to_be_bytes());
        d[data_off + 8..data_off + 10].copy_from_slice(&1u16.to_be_bytes());
        d[data_off + 12..data_off + 16].copy_from_slice(&0x5622_0000u32.to_be_bytes());
        d[data_off + 16..data_off + 20].copy_from_slice(&1u32.to_be_bytes());
        d[data_off + 32..data_off + 34].copy_from_slice(&0x2000u16.to_be_bytes());
        d
    }

    fn write_soun_archive(path: &std::path::Path, file_type: i16, id: FourCC, payload: Vec<u8>) {
        let header = mandrake_tag::SBMonoHeader {
            r#type: file_type,
            version: 1,
            name: mandrake_tag::encode_c_string("synthetic"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: mandrake_tag::SBMonoHeader::SIG_MTH2,
        };
        let tag = mandrake_tag::MonolithTag {
            header: mandrake_tag::SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: mandrake_tag::encode_c_string("menu music"),
                tag_type: FourCC(*b"soun"),
                tag_id: id,
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: -1,
                owner_index: -1,
                signature: mandrake_tag::SBTagHeader::SIGNATURE,
            },
            data: payload,
        };
        let bytes = mandrake_tag::write_monolith(&header, &[], &[tag]).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn game_rig(
        game_dir: &std::path::Path,
        interface_plugin: Option<&str>,
    ) -> (MenuSound, SharedAudio) {
        let audio = SharedAudio::new(RATE, 1.0);
        let link = audio.clone();
        (
            MenuSound::new(
                Some(link),
                game_dir.to_path_buf(),
                interface_plugin.map(str::to_owned),
                1,
            ),
            audio,
        )
    }

    #[test]
    fn interface_plugin_overrides_stock_menu_sound() {
        let dir = TempGameDir::new("iface-override");
        let stock_vol: i16 = 0x0040;
        let iface_vol: i16 = 0x00c0;
        write_soun_archive(
            &dir.0.join("tags/small install"),
            0,
            TRACK,
            synthetic_soun(stock_vol),
        );
        write_soun_archive(
            &dir.0.join("plugins/Custom Interface"),
            mandrake_tag::tag_files::TYPE_INTERFACE,
            TRACK,
            synthetic_soun(iface_vol),
        );

        let (mut stock, stock_audio) = game_rig(&dir.0, None);
        stock.cue(SoundCue::Music(TRACK), 0);
        assert!(stock.busy());
        assert_eq!(stock.gain, device_gain(stock_vol));
        assert!(mix(&stock_audio, 64) > 0.0);

        let (mut custom, custom_audio) = game_rig(&dir.0, Some("Custom Interface"));
        custom.cue(SoundCue::Music(TRACK), 0);
        assert!(custom.busy());
        assert_eq!(custom.gain, device_gain(iface_vol));
        assert!(mix(&custom_audio, 64) > 0.0);
    }

    #[test]
    fn campaign_plugin_overrides_interface_plugin_when_active() {
        let dir = TempGameDir::new("campaign-override");
        let stock_vol: i16 = 0x0040;
        let iface_vol: i16 = 0x00a0;
        let campaign_vol: i16 = 0x0100;
        write_soun_archive(
            &dir.0.join("tags/small install"),
            0,
            TRACK,
            synthetic_soun(stock_vol),
        );
        write_soun_archive(
            &dir.0.join("plugins/Custom Interface"),
            mandrake_tag::tag_files::TYPE_INTERFACE,
            TRACK,
            synthetic_soun(iface_vol),
        );
        write_soun_archive(
            &dir.0.join("plugins/Campaign Mod"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            TRACK,
            synthetic_soun(campaign_vol),
        );

        let (mut sound, audio) = game_rig(&dir.0, Some("Custom Interface"));
        sound.cue(SoundCue::Music(TRACK), 0);
        assert_eq!(sound.gain, device_gain(iface_vol));
        assert!(mix(&audio, 64) > 0.0);

        sound.set_plugins(&["Campaign Mod".to_owned()]);
        sound.stop();
        sound.cue(SoundCue::Music(TRACK), 1);
        assert_eq!(sound.gain, device_gain(campaign_vol));
        assert!(mix(&audio, 64) > 0.0);

        sound.set_plugins(&[]);
        sound.stop();
        sound.cue(SoundCue::Music(TRACK), 2);
        assert_eq!(sound.gain, device_gain(iface_vol));
    }
}
