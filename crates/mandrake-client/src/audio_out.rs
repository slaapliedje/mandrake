#[cfg(not(target_arch = "wasm32"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(not(target_arch = "wasm32"))]
use cpal::{FromSample, SampleFormat, SizedSample, Stream};
use mandrake_audio::SharedAudio;
use mandrake_common::FourCC;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

macro_rules! alog {
    ($($t:tt)*) => { eprintln!("[audio] {}", format!($($t)*)) };
}

pub const MAX_MASTER_VOLUME: f32 = 16.0;
pub const VOLUME_UNIT_MAX: i32 = 256;
pub const VOLUME_STRINGS_ID: FourCC = FourCC(*b"insv");
pub const VOLUME_DOWN_KEY: crate::controls::MythKey = crate::controls::MythKey(0x03);
pub const VOLUME_UP_KEY: crate::controls::MythKey = crate::controls::MythKey(0x04);

const VOLUME_RAMP_MS: f32 = 666.0;
const VOLUME_RAMP_UNITS: f32 = 64.0;

pub fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, MAX_MASTER_VOLUME)
    } else {
        0.0
    }
}

pub fn volume_to_units(volume: f32) -> i32 {
    if !volume.is_finite() {
        return 0;
    }
    (volume * VOLUME_UNIT_MAX as f32)
        .round()
        .clamp(0.0, VOLUME_UNIT_MAX as f32) as i32
}

pub fn units_to_volume(units: i32) -> f32 {
    units.clamp(0, VOLUME_UNIT_MAX) as f32 / VOLUME_UNIT_MAX as f32
}

pub fn units_to_percent(units: i32) -> i32 {
    (units.clamp(0, VOLUME_UNIT_MAX) * 100) >> 8
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeAdjustment {
    pub units: i32,
    pub percent: i32,
    pub volume: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VolumeAdjuster {
    adjusting: bool,
    direction: i32,
    start_units: i32,
    start_ms: u32,
}

impl VolumeAdjuster {
    pub fn reset(&mut self) {
        self.adjusting = false;
    }

    pub fn update(
        &mut self,
        down: bool,
        up: bool,
        shift: bool,
        current_volume: f32,
        now_ms: u32,
    ) -> Option<VolumeAdjustment> {
        if down == up {
            self.adjusting = false;
            return None;
        }
        let dir = if down { -1 } else { 1 };
        let delta = if !self.adjusting || self.direction != dir {
            self.start_units = volume_to_units(current_volume);
            self.start_ms = now_ms;
            self.direction = dir;
            self.adjusting = true;
            if shift {
                let units = if dir > 0 { VOLUME_UNIT_MAX } else { 0 };
                return Some(VolumeAdjustment {
                    units,
                    percent: if dir > 0 { 100 } else { 0 },
                    volume: units_to_volume(units),
                });
            }
            dir
        } else if shift {
            let units = if dir > 0 { VOLUME_UNIT_MAX } else { 0 };
            return Some(VolumeAdjustment {
                units,
                percent: if dir > 0 { 100 } else { 0 },
                volume: units_to_volume(units),
            });
        } else {
            let elapsed = now_ms.wrapping_sub(self.start_ms) as f32;
            let t = elapsed / VOLUME_RAMP_MS;
            let curve = if t < 1.0 {
                0.5 * t * t * VOLUME_RAMP_UNITS
            } else {
                ((t - 1.0) + 0.5) * VOLUME_RAMP_UNITS
            };
            dir * (curve as i32).max(1)
        };

        let old_pct = units_to_percent(self.start_units);
        let mut raw = self.start_units + delta;
        let (units, percent) = loop {
            let clamped = raw.clamp(0, VOLUME_UNIT_MAX);
            let pct = units_to_percent(clamped);
            if pct != old_pct || raw <= 0 {
                break (clamped, pct);
            }
            if raw > VOLUME_UNIT_MAX - 1 {
                break (VOLUME_UNIT_MAX, 100);
            }
            raw += dir;
        };
        Some(VolumeAdjustment {
            units,
            percent,
            volume: units_to_volume(units),
        })
    }
}

fn format_percent_template(template: &[u8], percent: i32) -> Vec<u8> {
    let digits = percent.to_string();
    let mut out = Vec::with_capacity(template.len() + digits.len());
    let mut i = 0;
    while i < template.len() {
        if template[i] == b'%' && i + 1 < template.len() {
            match template[i + 1] {
                b'd' => {
                    out.extend_from_slice(digits.as_bytes());
                    i += 2;
                    continue;
                }
                b'%' => {
                    out.push(b'%');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(template[i]);
        i += 1;
    }
    out
}

pub fn volume_feedback_parts(
    strings: Option<&[Vec<u8>]>,
    adjustment: Option<VolumeAdjustment>,
) -> (Vec<u8>, Vec<u8>) {
    let entry = |index: usize| {
        strings
            .and_then(|list| list.get(index))
            .filter(|s| !s.is_empty())
            .map(Vec::as_slice)
    };
    let title = entry(0).unwrap_or(b"Sound Volume").to_vec();
    let value = match adjustment {
        None => b"(No Sound)".to_vec(),
        Some(adj) if adj.units <= 0 => entry(1).unwrap_or(b"Off").to_vec(),
        Some(adj) => match entry(2) {
            Some(fmt) => format_percent_template(fmt, adj.percent),
            None => format!("{}%", adj.percent).into_bytes(),
        },
    };
    (title, value)
}

#[cfg(not(target_arch = "wasm32"))]
const AUDIO_CHUNK_FRAMES: usize = mandrake_audio::mixer::MIX_CHUNK_FRAMES;

pub(crate) fn apply_master_volume(samples: &mut [f32], start_gain: f32, end_gain: f32) {
    let frames = samples.len() / 2;
    if frames == 0 {
        return;
    }
    if (start_gain - end_gain).abs() < f32::EPSILON {
        for s in samples.iter_mut() {
            let scaled = *s * end_gain;
            *s = if scaled.is_finite() {
                scaled.clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        return;
    }
    let delta = end_gain - start_gain;
    let inv = 1.0 / frames as f32;
    for (frame, pair) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let gain = start_gain + delta * ((frame + 1) as f32 * inv);
        let l = pair[0] * gain;
        let r = pair[1] * gain;
        pair[0] = if l.is_finite() {
            l.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        pair[1] = if r.is_finite() {
            r.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub struct CallbackStats {
    pub callbacks: AtomicU64,
    pub peak_bits: AtomicU32,
    master_volume_bits: AtomicU32,
}

impl Default for CallbackStats {
    fn default() -> Self {
        Self::with_volume(1.0)
    }
}

impl CallbackStats {
    pub(crate) fn with_volume(volume: f32) -> Self {
        Self {
            callbacks: AtomicU64::new(0),
            peak_bits: AtomicU32::new(0),
            master_volume_bits: AtomicU32::new(sanitize_volume(volume).to_bits()),
        }
    }

    pub fn master_volume(&self) -> f32 {
        sanitize_volume(f32::from_bits(
            self.master_volume_bits.load(Ordering::Relaxed),
        ))
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.master_volume_bits
            .store(sanitize_volume(volume).to_bits(), Ordering::Relaxed);
    }
}

#[cfg(target_os = "linux")]
pub(crate) unsafe fn point_alsa_at_host_plugins() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var_os("ALSA_PLUGIN_DIR").is_some() {
            return;
        }
        for dir in [
            "/usr/lib/alsa-lib",
            "/usr/lib64/alsa-lib",
            "/usr/lib/x86_64-linux-gnu/alsa-lib",
        ] {
            if std::path::Path::new(dir).is_dir() {
                alog!("ALSA_PLUGIN_DIR unset; using host plugins at {dir}");
                unsafe { std::env::set_var("ALSA_PLUGIN_DIR", dir) };
                return;
            }
        }
    });
}
#[cfg(not(target_os = "linux"))]
pub(crate) unsafe fn point_alsa_at_host_plugins() {}

#[cfg(target_os = "linux")]
unsafe extern "C" fn silent_alsa_error_handler(
    _file: *const std::ffi::c_char,
    _line: std::ffi::c_int,
    _function: *const std::ffi::c_char,
    _err: std::ffi::c_int,
    _fmt: *const std::ffi::c_char,
    _: ...
) {
}

#[cfg(target_os = "linux")]
fn silence_alsa_logging() {
    unsafe extern "C" {
        fn snd_lib_error_set_handler(
            handler: Option<
                unsafe extern "C" fn(
                    *const std::ffi::c_char,
                    std::ffi::c_int,
                    *const std::ffi::c_char,
                    std::ffi::c_int,
                    *const std::ffi::c_char,
                    ...
                ),
            >,
        ) -> std::ffi::c_int;
    }
    unsafe {
        snd_lib_error_set_handler(Some(silent_alsa_error_handler));
    }
}
#[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
fn silence_alsa_logging() {}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone)]
pub struct AudioLink {
    pub audio: SharedAudio,
    pub stats: Arc<CallbackStats>,
}

impl AudioLink {
    pub fn master_volume(&self) -> f32 {
        self.stats.master_volume()
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.stats.set_master_volume(volume);
    }
}

pub struct AudioOutput {
    link: AudioLink,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Stream,
}

#[cfg(not(target_arch = "wasm32"))]
fn mix_into_output_chunks<T>(
    data: &mut [T],
    channels: usize,
    scratch: &mut [f32; AUDIO_CHUNK_FRAMES * 2],
    audio: &SharedAudio,
    start_gain: f32,
    target_gain: f32,
) -> f32
where
    T: SizedSample + FromSample<f32>,
{
    if channels == 0 {
        return 0.0;
    }
    let total_frames = data.len() / channels;
    if total_frames == 0 {
        return 0.0;
    }
    let usable = total_frames * channels;
    let mut peak = 0.0_f32;
    let mut processed_frames = 0usize;
    for out_chunk in data[..usable].chunks_mut(AUDIO_CHUNK_FRAMES * channels) {
        let chunk_frames = out_chunk.len() / channels;
        let buf = &mut scratch[..chunk_frames * 2];
        audio.fill_stereo_unclamped(buf);
        let t0 = processed_frames as f32 / total_frames as f32;
        let t1 = (processed_frames + chunk_frames) as f32 / total_frames as f32;
        let g0 = start_gain + (target_gain - start_gain) * t0;
        let g1 = start_gain + (target_gain - start_gain) * t1;
        apply_master_volume(buf, g0, g1);
        for &s in buf.iter() {
            peak = peak.max(s.abs());
        }
        for (frame, st) in out_chunk
            .chunks_mut(channels)
            .zip(buf.as_chunks::<2>().0.iter())
        {
            for (c, out) in frame.iter_mut().enumerate() {
                *out = T::from_sample(if c < 2 { st[c] } else { 0.0 });
            }
        }
        processed_frames += chunk_frames;
    }
    peak
}

#[cfg(not(target_arch = "wasm32"))]
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    audio: SharedAudio,
    stats: Arc<CallbackStats>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut scratch = Box::new([0.0_f32; AUDIO_CHUNK_FRAMES * 2]);
    let mut current_gain = stats.master_volume();
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let target_gain = stats.master_volume();
            let peak = mix_into_output_chunks(
                data,
                channels,
                &mut scratch,
                &audio,
                current_gain,
                target_gain,
            );
            current_gain = target_gain;
            stats.callbacks.fetch_add(1, Ordering::Relaxed);
            stats.peak_bits.fetch_max(peak.to_bits(), Ordering::Relaxed);
        },
        |e| alog!("stream error: {e}"),
        None,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn first_usable<D, I, O>(
    default: Option<D>,
    others: impl FnOnce() -> I,
    mut try_one: impl FnMut(&D) -> Option<O>,
) -> Option<O>
where
    I: IntoIterator<Item = D>,
{
    if let Some(output) = default.and_then(|device| try_one(&device)) {
        return Some(output);
    }
    others().into_iter().find_map(|device| try_one(&device))
}

impl AudioOutput {
    pub fn link(&self) -> AudioLink {
        self.link.clone()
    }

    #[allow(dead_code)]
    pub fn master_volume(&self) -> f32 {
        self.link.master_volume()
    }

    #[allow(dead_code)]
    pub fn set_master_volume(&self, volume: f32) {
        self.link.set_master_volume(volume);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(volume: f32) -> Option<Self> {
        silence_alsa_logging();
        let host = cpal::default_host();
        alog!("host: {:?}", host.id());
        let output = first_usable(
            host.default_output_device(),
            || host.output_devices().into_iter().flatten(),
            |device| {
                let name = device
                    .id()
                    .map(|id| id.id().to_owned())
                    .unwrap_or_else(|_| "<unnamed>".into());
                match Self::try_device(device, volume) {
                    Ok(out) => {
                        alog!("playing through device '{name}'");
                        Some(out)
                    }
                    Err(e) => {
                        alog!("device '{name}' unusable: {e}");
                        None
                    }
                }
            },
        );
        if output.is_none() {
            alog!("WARNING: no usable audio output device; running silent");
        }
        output
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open(volume: f32) -> Option<Self> {
        let rate = WEB_RATE.with(std::cell::Cell::get);
        if rate == 0 {
            alog!("the page has no audio output; running silent");
            return None;
        }
        let volume = sanitize_volume(volume);
        let audio = SharedAudio::new(rate, 1.0);
        let stats = Arc::new(CallbackStats::with_volume(volume));
        let link = AudioLink { audio, stats };
        WEB_AUDIO.with(|a| *a.borrow_mut() = Some((link.clone(), volume)));
        alog!("the page's audio worklet: {rate} Hz, 2 ch, master volume {volume}");
        Some(Self { link })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn try_device(device: &cpal::Device, volume: f32) -> Result<Self, String> {
        let supported = device
            .default_output_config()
            .map_err(|e| format!("config error: {e}"))?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let volume = sanitize_volume(volume);
        let audio = SharedAudio::new(config.sample_rate, 1.0);
        let stats = Arc::new(CallbackStats::with_volume(volume));
        let (a, st) = (audio.clone(), stats.clone());
        let stream = match format {
            SampleFormat::F32 => build::<f32>(device, config, a, st),
            SampleFormat::I16 => build::<i16>(device, config, a, st),
            SampleFormat::U16 => build::<u16>(device, config, a, st),
            other => return Err(format!("unsupported sample format {other:?}")),
        }
        .map_err(|e| format!("build stream: {e}"))?;
        stream.play().map_err(|e| format!("play: {e}"))?;
        alog!(
            "stream open: {} Hz, {} ch, {:?}, master volume {volume}",
            config.sample_rate,
            config.channels,
            format
        );
        Ok(Self {
            link: AudioLink { audio, stats },
            _stream: stream,
        })
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WEB_RATE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static WEB_AUDIO: std::cell::RefCell<Option<(AudioLink, f32)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
pub fn set_web_rate(rate: u32) {
    WEB_RATE.with(|r| r.set(rate.clamp(8_000, 192_000)));
}

#[cfg(target_arch = "wasm32")]
pub fn web_mix(out: &mut [f32]) -> bool {
    WEB_AUDIO.with(|a| match a.borrow_mut().as_mut() {
        Some((link, current_gain)) => {
            link.audio.fill_stereo_unclamped(out);
            let target_gain = link.master_volume();
            apply_master_volume(out, *current_gain, target_gain);
            *current_gain = target_gain;
            true
        }
        None => {
            out.fill(0.0);
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::first_usable;
    use std::cell::Cell;

    struct TestDevice<'a> {
        id: u32,
        open: &'a Cell<u32>,
    }

    impl<'a> TestDevice<'a> {
        fn new(id: u32, open: &'a Cell<u32>) -> Self {
            open.set(open.get() + 1);
            Self { id, open }
        }
    }

    impl Drop for TestDevice<'_> {
        fn drop(&mut self) {
            self.open.set(self.open.get() - 1);
        }
    }

    #[test]
    fn a_working_default_never_opens_the_others() {
        let open = Cell::new(0);
        let found = first_usable(
            Some(TestDevice::new(0, &open)),
            || -> Vec<TestDevice> { panic!("enumerated with a working default") },
            |device| Some(device.id),
        );
        assert_eq!(found, Some(0));
    }

    #[test]
    fn a_failed_default_falls_back_with_one_device_open_at_a_time() {
        let open = Cell::new(0);
        let mut tried = Vec::new();
        let found = first_usable(
            Some(TestDevice::new(0, &open)),
            || (1..=3).map(|id| TestDevice::new(id, &open)),
            |device| {
                assert_eq!(open.get(), 1, "device {} opened beside another", device.id);
                tried.push(device.id);
                (device.id == 2).then_some(device.id)
            },
        );
        assert_eq!(found, Some(2));
        assert_eq!(tried, [0, 1, 2]);
    }

    #[test]
    fn no_usable_device_finds_nothing() {
        let open = Cell::new(0);
        let found: Option<u32> = first_usable(
            None,
            || (1..=2).map(|id| TestDevice::new(id, &open)),
            |_| None,
        );
        assert_eq!(found, None);
        assert_eq!(open.get(), 0);
        let found: Option<u32> = first_usable(None, Vec::<TestDevice>::new, |_| None);
        assert_eq!(found, None);
    }

    #[test]
    fn alsa_logging_can_be_silenced_without_error() {
        super::silence_alsa_logging();
    }

    #[test]
    fn live_master_volume_updates_and_clamps_atomically() {
        let stats = std::sync::Arc::new(super::CallbackStats::with_volume(0.75));
        let link = super::AudioLink {
            audio: mandrake_audio::SharedAudio::new(48_000, 1.0),
            stats,
        };
        assert!((link.master_volume() - 0.75).abs() < 1e-6);
        link.set_master_volume(0.25);
        assert!((link.master_volume() - 0.25).abs() < 1e-6);
        link.set_master_volume(-0.5);
        assert_eq!(link.master_volume(), 0.0);
        link.set_master_volume(f32::NAN);
        assert_eq!(link.master_volume(), 0.0);
        link.set_master_volume(f32::INFINITY);
        assert_eq!(link.master_volume(), 0.0);
        link.set_master_volume(99.0);
        assert_eq!(link.master_volume(), super::MAX_MASTER_VOLUME);
    }

    #[test]
    fn apply_master_volume_scales_ramps_and_clamps_samples() {
        let mut steady = [0.5, -0.5, 0.8, -0.8];
        super::apply_master_volume(&mut steady, 0.5, 0.5);
        assert_eq!(steady, [0.25, -0.25, 0.4, -0.4]);

        let mut muted = [0.5, -0.5, 0.8, -0.8];
        super::apply_master_volume(&mut muted, 0.0, 0.0);
        assert_eq!(muted, [0.0, 0.0, 0.0, 0.0]);

        let mut ramped = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
        super::apply_master_volume(&mut ramped, 0.0, 1.0);
        assert_eq!(ramped, [0.25, -0.25, 0.5, -0.5, 0.75, -0.75, 1.0, -1.0]);

        let mut boosted = [0.8, -0.8];
        super::apply_master_volume(&mut boosted, 2.0, 2.0);
        assert_eq!(boosted, [1.0, -1.0]);

        let mut unity_over = [1.6, -1.6];
        super::apply_master_volume(&mut unity_over, 1.0, 1.0);
        assert_eq!(unity_over, [1.0, -1.0]);

        let mut headroom = [1.6, -1.6];
        super::apply_master_volume(&mut headroom, 0.5, 0.5);
        assert_eq!(headroom, [0.8, -0.8]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn chunked_callback_mixes_large_buffers_with_preclamp_headroom() {
        let audio = mandrake_audio::SharedAudio::new(48_000, 1.0);
        let frames = super::AUDIO_CHUNK_FRAMES * 2 + 113;
        let loud = mandrake_audio::SoundBuffer::from_f32_mono(vec![0.8; frames], 48_000);
        audio.channel_set_gains(0, 1.0, 1.0);
        audio.channel_set_gains(1, 1.0, 1.0);
        audio.channel_queue(0, &loud, 1.0);
        audio.channel_queue(1, &loud, 1.0);

        let mut scratch = Box::new([0.0_f32; super::AUDIO_CHUNK_FRAMES * 2]);
        let mut out = vec![0.0_f32; frames * 2];
        let peak = super::mix_into_output_chunks(&mut out, 2, &mut scratch, &audio, 0.5, 0.5);
        assert!((peak - 0.8).abs() < 1e-5, "peak={peak}");
        assert!(out.iter().all(|&s| (s - 0.8).abs() < 1e-5));
    }

    #[test]
    fn volume_adjuster_steps_by_percent_ramps_and_snaps_with_shift() {
        let mut adj = super::VolumeAdjuster::default();
        let down = adj.update(true, false, false, 1.0, 1000).unwrap();
        assert_eq!(down.units, 255);
        assert_eq!(down.percent, 99);

        adj.reset();
        let down2 = adj.update(true, false, false, down.volume, 1050).unwrap();
        assert_eq!(down2.units, 253);
        assert_eq!(down2.percent, 98);

        let held = adj
            .update(true, false, false, down2.volume, 1050 + 666)
            .unwrap();
        assert_eq!(held.units, 255 - 32);
        assert_eq!(held.percent, super::units_to_percent(255 - 32));

        let mute = adj.update(true, false, true, held.volume, 2000).unwrap();
        assert_eq!((mute.units, mute.percent, mute.volume), (0, 0, 0.0));

        adj.reset();
        let at_zero = adj.update(true, false, false, 0.0, 2100).unwrap();
        assert_eq!(
            (at_zero.units, at_zero.percent, at_zero.volume),
            (0, 0, 0.0)
        );

        adj.reset();
        let up_from_zero = adj.update(false, true, false, 0.0, 2200).unwrap();
        assert_eq!(up_from_zero.units, 3);
        assert_eq!(up_from_zero.percent, 1);

        let full = adj
            .update(false, true, true, up_from_zero.volume, 2300)
            .unwrap();
        assert_eq!((full.units, full.percent, full.volume), (256, 100, 1.0));

        assert!(adj.update(true, true, false, 0.5, 2400).is_none());
        assert!(adj.update(false, false, false, 0.5, 2500).is_none());
    }

    #[test]
    fn volume_feedback_formats_string_list_off_percent_and_no_sound() {
        let list = vec![b"Sound Volume".to_vec(), b"Off".to_vec(), b"%d%%".to_vec()];
        assert_eq!(
            super::volume_feedback_parts(Some(&list), None),
            (b"Sound Volume".to_vec(), b"(No Sound)".to_vec())
        );
        assert_eq!(
            super::volume_feedback_parts(
                Some(&list),
                Some(super::VolumeAdjustment {
                    units: 0,
                    percent: 0,
                    volume: 0.0,
                })
            ),
            (b"Sound Volume".to_vec(), b"Off".to_vec())
        );
        assert_eq!(
            super::volume_feedback_parts(
                Some(&list),
                Some(super::VolumeAdjustment {
                    units: 192,
                    percent: 75,
                    volume: 0.75,
                })
            ),
            (b"Sound Volume".to_vec(), b"75%".to_vec())
        );
        assert_eq!(
            super::volume_feedback_parts(
                None,
                Some(super::VolumeAdjustment {
                    units: 256,
                    percent: 100,
                    volume: 1.0,
                })
            ),
            (b"Sound Volume".to_vec(), b"100%".to_vec())
        );
    }
}
