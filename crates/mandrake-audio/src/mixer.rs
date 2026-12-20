//! Myth II's audio mixer: the engine's eight hardware channels, each a gapless queue of buffers
//! played with the gains the game's sound manager gives it (`crate::sound_manager`), or panned,
//! pitched and sent to the reverb on the 3D device (`crate::device3d`).

use std::collections::VecDeque;
use std::sync::Arc;

use crate::device3d::{FLAT_MONO_GAIN, Listener3d, Place3d, doppler, pan, relative_angles};
use crate::hrtf::{ChannelHrtf, KemarTable, project_rts_elevation};
use crate::reverb::Reverb;

/// Number of engine hardware channels (Myth II's sound manager drives eight: five one-shot
/// channels, two ambient loops and the stereo background bed).
pub const ENGINE_CHANNEL_COUNT: usize = 8;

/// Maximum stereo frames mixed per internal pass so the audio callback runs with fixed scratch.
pub const MIX_CHUNK_FRAMES: usize = 1024;

const INITIAL_QUEUE_CAPACITY: usize = 16;
const RETIRE_BUFFER_CAPACITY: usize = 256;
const UNITY_CENTRE_LATERAL_GAIN: f32 = 0.43;

/// One engine hardware channel: a queue of buffers played back to back with explicit per-side
/// gains, which the game-side sound manager computes (`crate::sound_manager`), or a source on the
/// 3D device.
#[derive(Debug, Clone)]
pub(crate) struct QueuedBuffer {
    buffer: Arc<SoundBuffer>,
    pitch: f32,
}

#[derive(Debug, Clone)]
struct EngineChannel {
    queue: VecDeque<QueuedBuffer>,
    cursor_frame: usize,
    gains: (f32, f32),
    target: (f32, f32),
    cursor_fraction: f32,
    space: Option<ChannelSpace>,
}

impl Default for EngineChannel {
    fn default() -> Self {
        Self {
            queue: VecDeque::with_capacity(INITIAL_QUEUE_CAPACITY),
            cursor_frame: 0,
            gains: (0.0, 0.0),
            target: (0.0, 0.0),
            cursor_fraction: 0.0,
            space: None,
        }
    }
}

/// A channel's source on the 3D device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelSpace {
    /// `AL_GAIN`.
    pub gain: f32,
    pub place: Place3d,
    /// Whether the source feeds the reverb auxiliary send (located sources only).
    pub send: bool,
    /// The pan scaled so that a centred mono source is at `gain` on both sides and no side above
    /// it: The Fallen Lords' levels on the 3D device, at the level of its own unpanned DirectSound
    /// buffers. OpenAL's own centre ([`FLAT_MONO_GAIN`]) is 4.5 dB lower.
    pub unity_centre: bool,
}

impl EngineChannel {
    /// The gains and playback ratio `space` gives the front buffer for `listener`.
    fn spatial(space: &ChannelSpace, stereo: bool, listener: &Listener3d) -> ((f32, f32), f32) {
        let g = if space.gain.is_finite() {
            space.gain.max(0.0)
        } else {
            0.0
        };
        let side = |p: f32| {
            if space.unity_centre {
                g * (p / FLAT_MONO_GAIN).min(1.0)
            } else {
                g * p
            }
        };
        match space.place {
            // OpenAL plays a multichannel buffer unpanned.
            _ if stereo => ((g, g), 1.0),
            Place3d::Flat => ((side(FLAT_MONO_GAIN), side(FLAT_MONO_GAIN)), 1.0),
            Place3d::At { position, velocity } => {
                let (l, r) = pan(listener, position);
                ((side(l), side(r)), doppler(listener, position, velocity))
            }
        }
    }

    fn spatial_hrtf_gain(space: &ChannelSpace, listener: &Listener3d) -> f32 {
        let g = if space.gain.is_finite() {
            space.gain.max(0.0)
        } else {
            0.0
        };
        if space.unity_centre {
            let lateral = match space.place {
                Place3d::At { position, .. } => {
                    let (az, el) = relative_angles(listener, position);
                    if az.is_finite() && el.is_finite() {
                        (az.sin().abs() * project_rts_elevation(el).cos().max(0.0)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                }
                Place3d::Flat => 0.0,
            };
            let headroom = 1.0 - (1.0 - UNITY_CENTRE_LATERAL_GAIN) * lateral.sqrt();
            g * headroom
        } else {
            g * FLAT_MONO_GAIN
        }
    }

    #[inline]
    fn retire_buffer(retired: &mut Vec<Arc<SoundBuffer>>, buffer: Arc<SoundBuffer>) {
        if retired.len() < retired.capacity() {
            retired.push(buffer);
        }
    }

    fn frame_ahead(&self, ahead: usize) -> (f32, f32) {
        let mut index = self.cursor_frame + ahead;
        for queued in &self.queue {
            if index < queued.buffer.frame_count() {
                return queued.buffer.get_frame(index);
            }
            index -= queued.buffer.frame_count();
        }
        (0.0, 0.0)
    }

    fn advance(&mut self, frames: usize, retired: &mut Vec<Arc<SoundBuffer>>) {
        self.cursor_frame += frames;
        while let Some(front) = self.queue.front() {
            if self.cursor_frame < front.buffer.frame_count() {
                break;
            }
            self.cursor_frame -= front.buffer.frame_count();
            if let Some(done) = self.queue.pop_front() {
                Self::retire_buffer(retired, done.buffer);
            }
        }
        if self.queue.is_empty() {
            self.cursor_frame = 0;
            self.cursor_fraction = 0.0;
        }
    }

    #[inline]
    fn next_sample(
        &mut self,
        spatial_rate: f32,
        all_unity: bool,
        retired: &mut Vec<Arc<SoundBuffer>>,
    ) -> Option<(f32, f32)> {
        let front = self.queue.front()?;
        if all_unity {
            let sample = front.buffer.get_frame(self.cursor_frame);
            self.cursor_frame += 1;
            if self.cursor_frame >= front.buffer.frame_count() {
                if let Some(done) = self.queue.pop_front() {
                    Self::retire_buffer(retired, done.buffer);
                }
                self.cursor_frame = 0;
            }
            Some(sample)
        } else {
            let rate = spatial_rate * front.pitch;
            let rate = if rate.is_finite() { rate.max(0.0) } else { 1.0 };
            let (a, b) = (self.frame_ahead(0), self.frame_ahead(1));
            let u = self.cursor_fraction;
            let sample = (a.0 + (b.0 - a.0) * u, a.1 + (b.1 - a.1) * u);
            let next = self.cursor_fraction + rate;
            let whole = next.floor();
            self.cursor_fraction = next - whole;
            self.advance(whole as usize, retired);
            Some(sample)
        }
    }
}

/// Playback state of an engine channel, matching the engine backend's status codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineChannelStatus {
    /// Nothing playing.
    Idle = 0,
    /// One buffer playing, nothing queued behind it.
    Playing = 1,
    /// One buffer playing and at least one queued.
    Queued = 2,
}

/// Audio channel configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channels {
    Mono = 1,
    Stereo = 2,
}

/// Sound buffer containing audio samples in PCM 16-bit or 32-bit float format.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundBuffer {
    /// 16-bit signed integer linear PCM.
    Pcm16 {
        channels: Channels,
        sample_rate: u32,
        samples: Vec<i16>,
    },
    /// 32-bit IEEE float linear PCM normalized in [-1.0, 1.0].
    F32 {
        channels: Channels,
        sample_rate: u32,
        samples: Vec<f32>,
    },
}

impl SoundBuffer {
    /// Create a mono 16-bit signed PCM buffer.
    pub fn from_pcm16_mono(samples: Vec<i16>, sample_rate: u32) -> Self {
        Self::Pcm16 {
            channels: Channels::Mono,
            sample_rate,
            samples,
        }
    }

    /// Create an interleaved stereo 16-bit signed PCM buffer.
    pub fn from_pcm16_stereo(samples: Vec<i16>, sample_rate: u32) -> Self {
        Self::Pcm16 {
            channels: Channels::Stereo,
            sample_rate,
            samples,
        }
    }

    /// Create a 16-bit PCM buffer from a channel count and interleaved samples, e.g. the
    /// `channels`/`sample_rate`/`samples` of a decoded `soun` permutation
    /// (`mandrake_tag::DecodedSound`). Returns `None` for channel counts other than 1 or 2.
    pub fn from_pcm16_interleaved(
        channels: u16,
        sample_rate: u32,
        samples: Vec<i16>,
    ) -> Option<Self> {
        let channels = match channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            _ => return None,
        };
        Some(Self::Pcm16 {
            channels,
            sample_rate,
            samples,
        })
    }

    /// Create a mono 32-bit float buffer.
    pub fn from_f32_mono(samples: Vec<f32>, sample_rate: u32) -> Self {
        Self::F32 {
            channels: Channels::Mono,
            sample_rate,
            samples,
        }
    }

    /// Create an interleaved stereo 32-bit float buffer.
    pub fn from_f32_stereo(samples: Vec<f32>, sample_rate: u32) -> Self {
        Self::F32 {
            channels: Channels::Stereo,
            sample_rate,
            samples,
        }
    }

    /// Channel configuration (Mono or Stereo).
    #[inline]
    pub fn channels(&self) -> Channels {
        match self {
            Self::Pcm16 { channels, .. } | Self::F32 { channels, .. } => *channels,
        }
    }

    /// Audio sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> u32 {
        match self {
            Self::Pcm16 { sample_rate, .. } | Self::F32 { sample_rate, .. } => *sample_rate,
        }
    }

    /// Total number of sample frames.
    #[inline]
    pub fn frame_count(&self) -> usize {
        match self {
            Self::Pcm16 {
                channels, samples, ..
            } => match channels {
                Channels::Mono => samples.len(),
                Channels::Stereo => samples.len() / 2,
            },
            Self::F32 {
                channels, samples, ..
            } => match channels {
                Channels::Mono => samples.len(),
                Channels::Stereo => samples.len() / 2,
            },
        }
    }

    /// Read a stereo sample frame (left, right) in `[-1.0, 1.0]` at the given frame index.
    #[inline]
    pub fn get_frame(&self, frame: usize) -> (f32, f32) {
        match self {
            Self::Pcm16 {
                channels, samples, ..
            } => match channels {
                Channels::Mono => {
                    if frame < samples.len() {
                        let s = samples[frame] as f32 / 32768.0;
                        (s, s)
                    } else {
                        (0.0, 0.0)
                    }
                }
                Channels::Stereo => {
                    let idx = frame * 2;
                    if idx + 1 < samples.len() {
                        (
                            samples[idx] as f32 / 32768.0,
                            samples[idx + 1] as f32 / 32768.0,
                        )
                    } else {
                        (0.0, 0.0)
                    }
                }
            },
            Self::F32 {
                channels, samples, ..
            } => match channels {
                Channels::Mono => {
                    if frame < samples.len() {
                        let s = samples[frame];
                        (s, s)
                    } else {
                        (0.0, 0.0)
                    }
                }
                Channels::Stereo => {
                    let idx = frame * 2;
                    if idx + 1 < samples.len() {
                        (samples[idx], samples[idx + 1])
                    } else {
                        (0.0, 0.0)
                    }
                }
            },
        }
    }
}

/// The mixer of the engine channels into the device's stereo output.
pub struct SpatialAudioMixer {
    pub master_volume: f32,
    sample_rate: u32,
    hrtf_enabled: bool,
    hrtf_table: Arc<KemarTable>,
    engine_channels: [EngineChannel; ENGINE_CHANNEL_COUNT],
    hrtf_channels: [ChannelHrtf; ENGINE_CHANNEL_COUNT],
    /// The 3D device's listener ([`Self::engine_channel_set_space`]).
    listener3d: Listener3d,
    /// The map's reverb, fed by the located channels on the 3D device.
    reverb: Option<Reverb>,
    /// Pre-allocated reverb input for one fixed mixing chunk.
    send: Box<[f32; MIX_CHUNK_FRAMES]>,
    /// Finished buffers popped on the audio thread and freed on the game thread.
    retired_buffers: Vec<Arc<SoundBuffer>>,
}

impl Default for SpatialAudioMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpatialAudioMixer {
    /// A mixer with idle channels, no reverb, 48 kHz rate, HRTF off, and master volume 1.0.
    pub fn new() -> Self {
        Self::with_sample_rate(48_000)
    }

    /// A mixer initialized for `sample_rate` Hz.
    pub fn with_sample_rate(sample_rate: u32) -> Self {
        let sample_rate = if sample_rate == 0 {
            48_000
        } else {
            sample_rate
        };
        let hrtf_table = KemarTable::for_sample_rate(sample_rate);
        Self {
            master_volume: 1.0,
            sample_rate,
            hrtf_enabled: false,
            hrtf_channels: std::array::from_fn(|_| {
                ChannelHrtf::with_table(Arc::clone(&hrtf_table))
            }),
            hrtf_table,
            engine_channels: std::array::from_fn(|_| EngineChannel::default()),
            listener3d: Listener3d::default(),
            reverb: None,
            send: Box::new([0.0; MIX_CHUNK_FRAMES]),
            retired_buffers: Vec::with_capacity(RETIRE_BUFFER_CAPACITY),
        }
    }

    /// Configured output sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Update the output sample rate for rate-adaptive DSP such as HRTF.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate == 0 {
            return;
        }
        if self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            self.hrtf_table = KemarTable::for_sample_rate(sample_rate);
            for hrtf in &mut self.hrtf_channels {
                hrtf.set_table(Arc::clone(&self.hrtf_table));
            }
        }
    }

    /// Enable or disable binaural HRTF processing on located mono 3D channels.
    pub fn set_hrtf(&mut self, enabled: bool) {
        if self.hrtf_enabled == enabled {
            return;
        }
        self.hrtf_enabled = enabled;
        for (ch, hrtf) in self.engine_channels.iter_mut().zip(&mut self.hrtf_channels) {
            if !enabled || ch.queue.is_empty() {
                hrtf.reset();
            }
            if ch.queue.is_empty()
                && let Some(space) = ch.space
            {
                ch.target =
                    Self::channel_target_gains(&space, false, &self.listener3d, self.hrtf_enabled);
                ch.gains = ch.target;
            }
        }
    }

    /// Whether binaural HRTF processing is enabled on located mono 3D channels.
    pub fn hrtf(&self) -> bool {
        self.hrtf_enabled
    }

    fn channel_target_gains(
        space: &ChannelSpace,
        stereo: bool,
        listener: &Listener3d,
        hrtf_enabled: bool,
    ) -> (f32, f32) {
        if hrtf_enabled && !stereo && matches!(space.place, Place3d::At { .. }) {
            let g = EngineChannel::spatial_hrtf_gain(space, listener);
            (g, g)
        } else {
            EngineChannel::spatial(space, stereo, listener).0
        }
    }

    /// The 3D device's listener.
    pub fn set_listener_3d(&mut self, listener: Listener3d) {
        self.listener3d = listener;
    }

    /// The reverb the located 3D channels feed, or none.
    pub fn set_reverb(&mut self, reverb: Option<Reverb>) {
        let _ = self.replace_reverb(reverb);
    }

    pub(crate) fn replace_reverb(&mut self, reverb: Option<Reverb>) -> Option<Reverb> {
        std::mem::replace(&mut self.reverb, reverb)
    }

    pub(crate) fn drain_retired<const N: usize>(
        &mut self,
        inline: &mut [Option<Arc<SoundBuffer>>; N],
        overflow: &mut Vec<Arc<SoundBuffer>>,
    ) {
        let mut slot = 0;
        while slot < N {
            let Some(buf) = self.retired_buffers.pop() else {
                return;
            };
            inline[slot] = Some(buf);
            slot += 1;
        }
        if !self.retired_buffers.is_empty() {
            overflow.append(&mut self.retired_buffers);
        }
    }

    #[cfg(test)]
    pub(crate) fn retired_buffer_count(&self) -> usize {
        self.retired_buffers.len()
    }

    #[cfg(test)]
    pub(crate) fn retired_buffer_capacity(&self) -> usize {
        self.retired_buffers.capacity()
    }

    /// The reverb, if any.
    pub fn reverb(&self) -> Option<&Reverb> {
        self.reverb.as_ref()
    }

    /// Put engine channel `channel` on the 3D device: the mixer pans it, pitches it by Doppler and
    /// sends it to the reverb itself, from the listener of each block. [`Self::engine_channel_set_gains`]
    /// takes it off again.
    pub fn engine_channel_set_space(&mut self, channel: usize, space: ChannelSpace) {
        let listener = self.listener3d;
        let hrtf_enabled = self.hrtf_enabled;
        if let Some(ch) = self.engine_channels.get_mut(channel) {
            ch.space = Some(space);
            if !matches!(space.place, Place3d::At { .. }) {
                self.hrtf_channels[channel].reset();
            }
            if ch.queue.is_empty() {
                // Mono until a buffer says otherwise; the first block corrects a stereo one.
                ch.target = Self::channel_target_gains(&space, false, &listener, hrtf_enabled);
                ch.gains = ch.target;
            }
        }
    }

    /// The 3D device's source of engine channel `channel`, if it is on that device.
    pub fn engine_channel_space(&self, channel: usize) -> Option<ChannelSpace> {
        self.engine_channels.get(channel).and_then(|c| c.space)
    }

    /// Stop every engine channel with its queue.
    pub fn stop_all(&mut self) {
        let _ = self.take_all_queues_and_stop();
    }

    pub(crate) fn take_all_queues_and_stop(
        &mut self,
    ) -> [VecDeque<QueuedBuffer>; ENGINE_CHANNEL_COUNT] {
        let taken = std::array::from_fn(|i| {
            let ch = &mut self.engine_channels[i];
            ch.cursor_frame = 0;
            ch.cursor_fraction = 0.0;
            ch.gains = (0.0, 0.0);
            ch.target = (0.0, 0.0);
            ch.space = None;
            if ch.queue.is_empty() {
                VecDeque::new()
            } else {
                std::mem::replace(
                    &mut ch.queue,
                    VecDeque::with_capacity(INITIAL_QUEUE_CAPACITY),
                )
            }
        });
        for hrtf in &mut self.hrtf_channels {
            hrtf.reset();
        }
        if let Some(reverb) = &mut self.reverb {
            reverb.clear();
        }
        taken
    }

    /// Status of engine channel `channel` (out-of-range channels are always idle).
    pub fn engine_channel_status(&self, channel: usize) -> EngineChannelStatus {
        match self
            .engine_channels
            .get(channel)
            .map_or(0, |c| c.queue.len())
        {
            0 => EngineChannelStatus::Idle,
            1 => EngineChannelStatus::Playing,
            _ => EngineChannelStatus::Queued,
        }
    }

    /// Queue `buffer` behind whatever engine channel `channel` is playing. The buffer must
    /// already be at the output sample rate.
    pub fn engine_channel_queue(&mut self, channel: usize, buffer: Arc<SoundBuffer>) {
        self.engine_channel_queue_pitched(channel, buffer, 1.0);
    }

    /// Queue `buffer` (already at the output sample rate) to play at `pitch` times its rate.
    pub fn engine_channel_queue_pitched(
        &mut self,
        channel: usize,
        buffer: Arc<SoundBuffer>,
        pitch: f32,
    ) {
        let pitch = if !pitch.is_finite() || pitch <= 0.0 || (pitch - 1.0).abs() < 1e-6 {
            1.0
        } else {
            pitch
        };
        if let Some(ch) = self.engine_channels.get_mut(channel)
            && buffer.frame_count() > 0
        {
            if ch.queue.is_empty() {
                ch.cursor_frame = 0;
                ch.cursor_fraction = 0.0;
                self.hrtf_channels[channel].reset();
                if let Some(space) = ch.space {
                    let stereo = buffer.channels() == Channels::Stereo;
                    ch.target = Self::channel_target_gains(
                        &space,
                        stereo,
                        &self.listener3d,
                        self.hrtf_enabled,
                    );
                }
                ch.gains = ch.target;
            }
            ch.queue.push_back(QueuedBuffer { buffer, pitch });
        }
    }

    /// Set engine channel `channel`'s left/right gains. A playing channel ramps to them over the
    /// next mixed block; an idle one takes them immediately.
    pub fn engine_channel_set_gains(&mut self, channel: usize, left: f32, right: f32) {
        if let Some(ch) = self.engine_channels.get_mut(channel) {
            ch.space = None;
            self.hrtf_channels[channel].reset();
            let l = if left.is_finite() { left.max(0.0) } else { 0.0 };
            let r = if right.is_finite() {
                right.max(0.0)
            } else {
                0.0
            };
            ch.target = (l, r);
            if ch.queue.is_empty() {
                ch.gains = ch.target;
            }
        }
    }

    /// Stop engine channel `channel` and drop its queue.
    pub fn engine_channel_stop(&mut self, channel: usize) {
        let _ = self.take_channel_queue_and_stop(channel);
    }

    pub(crate) fn take_channel_queue_and_stop(&mut self, channel: usize) -> VecDeque<QueuedBuffer> {
        if let Some(ch) = self.engine_channels.get_mut(channel) {
            ch.cursor_frame = 0;
            ch.cursor_fraction = 0.0;
            self.hrtf_channels[channel].reset();
            if ch.queue.is_empty() {
                VecDeque::new()
            } else {
                std::mem::replace(
                    &mut ch.queue,
                    VecDeque::with_capacity(INITIAL_QUEUE_CAPACITY),
                )
            }
        } else {
            VecDeque::new()
        }
    }

    fn mix_engine_channels_chunk(&mut self, output: &mut [f32]) {
        let num_frames = output.len() / 2;
        debug_assert!(num_frames <= MIX_CHUNK_FRAMES);
        let listener = self.listener3d;
        let reverb = self.reverb.is_some();
        let mut send_ready = false;
        let send_buf = &mut self.send[..num_frames];
        let retired = &mut self.retired_buffers;
        for (ch, hrtf) in self.engine_channels.iter_mut().zip(&mut self.hrtf_channels) {
            if ch.queue.is_empty() {
                ch.gains = ch.target;
                if self.hrtf_enabled && hrtf.has_tail() {
                    for f in 0..num_frames {
                        let Some((l, r)) = hrtf.process_tail() else {
                            break;
                        };
                        output[f * 2] += l;
                        output[f * 2 + 1] += r;
                    }
                } else {
                    hrtf.reset();
                }
                continue;
            }
            let mut spatial_rate = 1.0f32;
            let mut send = None;
            let mut use_hrtf = false;
            if let Some(space) = ch.space {
                let stereo = ch
                    .queue
                    .front()
                    .is_some_and(|q| q.buffer.channels() == Channels::Stereo);
                if self.hrtf_enabled
                    && !stereo
                    && let Place3d::At { position, velocity } = space.place
                {
                    use_hrtf = true;
                    let mono_gain = EngineChannel::spatial_hrtf_gain(&space, &listener);
                    ch.target = (mono_gain, mono_gain);
                    let ratio = doppler(&listener, position, velocity);
                    spatial_rate = if ratio.is_finite() {
                        ratio.max(0.0)
                    } else {
                        1.0
                    };
                    hrtf.update_for_listener(&listener, position);
                } else {
                    hrtf.reset();
                    let (target, ratio) = EngineChannel::spatial(&space, stereo, &listener);
                    ch.target = target;
                    spatial_rate = if ratio.is_finite() {
                        ratio.max(0.0)
                    } else {
                        1.0
                    };
                }
                send = (space.send && reverb && space.gain.is_finite() && space.gain > 0.0)
                    .then_some(space.gain);
            } else {
                hrtf.reset();
            }
            if send.is_some() && !send_ready {
                send_buf.fill(0.0);
                send_ready = true;
            }
            let (l0, r0) = ch.gains;
            let (l1, r1) = ch.target;
            let step = 1.0 / num_frames as f32;
            let all_unity = spatial_rate == 1.0
                && ch.cursor_fraction == 0.0
                && ch.queue.iter().all(|q| q.pitch == 1.0);
            if use_hrtf {
                let g0 = (l0 + r0) * 0.5;
                let g1 = l1;
                for f in 0..num_frames {
                    if let Some((mono, _)) = ch.next_sample(spatial_rate, all_unity, retired) {
                        let t = (f + 1) as f32 * step;
                        let gain_t = g0 + (g1 - g0) * t;
                        let (l, r) = hrtf.process(mono * gain_t);
                        output[f * 2] += l;
                        output[f * 2 + 1] += r;
                        if let Some(gain) = send {
                            send_buf[f] += mono * gain;
                        }
                    } else if let Some((l, r)) = hrtf.process_tail() {
                        output[f * 2] += l;
                        output[f * 2 + 1] += r;
                    } else {
                        break;
                    }
                }
                ch.gains = ch.target;
                continue;
            }
            for f in 0..num_frames {
                let Some((s_l, s_r)) = ch.next_sample(spatial_rate, all_unity, retired) else {
                    break;
                };
                let t = (f + 1) as f32 * step;
                output[f * 2] += s_l * (l0 + (l1 - l0) * t);
                output[f * 2 + 1] += s_r * (r0 + (r1 - r0) * t);
                if let Some(gain) = send {
                    send_buf[f] += (s_l + s_r) * 0.5 * gain;
                }
            }
            ch.gains = ch.target;
        }
        if let Some(reverb) = &mut self.reverb {
            if send_ready {
                for (f, &x) in send_buf.iter().enumerate() {
                    let (l, r) = reverb.process(x);
                    output[f * 2] += l;
                    output[f * 2 + 1] += r;
                }
            } else if !reverb.is_idle() {
                for f in 0..num_frames {
                    let (l, r) = reverb.process(0.0);
                    output[f * 2] += l;
                    output[f * 2 + 1] += r;
                }
            }
        }
    }

    /// Mix the engine channels into an interleaved stereo output buffer `[L0, R0, L1, R1, ...]`,
    /// scaled by `master_volume` and sanitized for non-finite values without hard-clamping to
    /// `[-1.0, 1.0]`.
    pub fn mix_unclamped(&mut self, output: &mut [f32]) {
        output.fill(0.0);
        let num_frames = output.len() / 2;
        if num_frames == 0 {
            return;
        }
        let usable = num_frames * 2;
        for chunk in output[..usable].chunks_mut(MIX_CHUNK_FRAMES * 2) {
            self.mix_engine_channels_chunk(chunk);
        }
        let master = if self.master_volume.is_finite() {
            self.master_volume.max(0.0)
        } else {
            0.0
        };
        for sample in output[..usable].iter_mut() {
            let scaled = *sample * master;
            *sample = if scaled.is_finite() { scaled } else { 0.0 };
        }
    }

    /// Mix the engine channels into an interleaved stereo output buffer `[L0, R0, L1, R1, ...]`,
    /// clamped to `[-1.0, 1.0]`.
    pub fn mix(&mut self, output: &mut [f32]) {
        self.mix_unclamped(output);
        for sample in output.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pcm16_interleaved_constructor() {
        let mono = SoundBuffer::from_pcm16_interleaved(1, 22050, vec![1, 2, 3]).unwrap();
        assert_eq!(mono.channels(), Channels::Mono);
        assert_eq!(mono.frame_count(), 3);
        let stereo = SoundBuffer::from_pcm16_interleaved(2, 22050, vec![16384, -16384]).unwrap();
        assert_eq!(stereo.channels(), Channels::Stereo);
        assert_eq!(stereo.frame_count(), 1);
        assert_eq!(stereo.get_frame(0), (0.5, -0.5));
        assert!(SoundBuffer::from_pcm16_interleaved(0, 22050, vec![]).is_none());
        assert!(SoundBuffer::from_pcm16_interleaved(3, 22050, vec![]).is_none());
    }

    #[test]
    fn test_engine_channel_gain_ramp_and_gapless_queue() {
        let mut mixer = SpatialAudioMixer::new();
        let buf = Arc::new(SoundBuffer::from_f32_mono(vec![1.0; 4], 48000));
        mixer.engine_channel_set_gains(7, 1.0, 1.0);
        mixer.engine_channel_queue(7, buf.clone());
        mixer.engine_channel_queue(7, buf);
        assert_eq!(mixer.engine_channel_status(7), EngineChannelStatus::Queued);

        // Lower the gain while playing: it ramps over the block instead of jumping.
        mixer.engine_channel_set_gains(7, 0.0, 0.5);
        let mut out = vec![0.0f32; 8]; // 4 frames
        mixer.mix(&mut out);
        assert!((out[0] - 0.75).abs() < 1e-6 && (out[6] - 0.0).abs() < 1e-6);
        assert!((out[1] - 0.875).abs() < 1e-6 && (out[7] - 0.5).abs() < 1e-6);
        assert_eq!(mixer.engine_channel_status(7), EngineChannelStatus::Playing);

        // The next buffer plays at the new gain.
        mixer.mix(&mut out);
        assert_eq!(out, vec![0.0, 0.5, 0.0, 0.5, 0.0, 0.5, 0.0, 0.5]);
        assert_eq!(mixer.engine_channel_status(7), EngineChannelStatus::Idle);

        // Out-of-range channels are ignored.
        mixer.engine_channel_set_gains(99, 1.0, 1.0);
        assert_eq!(mixer.engine_channel_status(99), EngineChannelStatus::Idle);
    }

    fn mono(n: usize) -> Arc<SoundBuffer> {
        Arc::new(SoundBuffer::from_f32_mono(vec![0.5; n], 48000))
    }

    fn located(position: [f32; 3], velocity: [f32; 3], send: bool) -> ChannelSpace {
        ChannelSpace {
            gain: 0.8,
            place: Place3d::At { position, velocity },
            send,
            unity_centre: false,
        }
    }

    #[test]
    fn a_3d_channel_is_panned_by_the_measured_table_and_flat_at_the_listener() {
        let mut m = SpatialAudioMixer::new();
        m.set_listener_3d(Listener3d::default());
        // Facing +x, +y is 90 degrees to the left: the near ear at the source's gain, the far
        // one silent.
        m.engine_channel_set_space(0, located([0.0, 10.0, 0.0], [0.0; 3], false));
        m.engine_channel_queue(0, mono(4096));
        let mut out = vec![0.0; 512];
        m.mix(&mut out);
        assert!(
            (out[10] - 0.4).abs() < 1e-4 && out[11].abs() < 1e-4,
            "{:?}",
            &out[10..12]
        );
        // The listener turns to face the source: both ears at the table's straight ahead.
        m.set_listener_3d(Listener3d {
            facing: std::f32::consts::FRAC_PI_2,
            ..Listener3d::default()
        });
        m.mix(&mut out);
        m.mix(&mut out);
        let ahead = 0.4 * FLAT_MONO_GAIN;
        assert!((out[10] - ahead).abs() < 1e-4 && (out[11] - ahead).abs() < 1e-4);
        // A flat play is the same at any listener.
        m.engine_channel_stop(0);
        let flat = ChannelSpace {
            gain: 1.0,
            place: Place3d::Flat,
            send: false,
            unity_centre: false,
        };
        m.engine_channel_set_space(0, flat);
        m.engine_channel_queue(0, mono(4096));
        m.mix(&mut out);
        assert!((out[10] - 0.5 * FLAT_MONO_GAIN).abs() < 1e-4);
        assert_eq!(out[10], out[11]);
        // Explicit gains take it off the device again.
        m.engine_channel_set_gains(0, 1.0, 0.25);
        assert_eq!(m.engine_channel_space(0), None);
        m.mix(&mut out);
        m.mix(&mut out);
        assert!((out[10] - 0.5).abs() < 1e-4 && (out[11] - 0.125).abs() < 1e-4);
    }

    /// A unity-centre source is at its gain when centred or flat, and never above it to a side.
    #[test]
    fn a_unity_centre_source_is_at_its_gain_ahead_and_never_above_it() {
        let mut m = SpatialAudioMixer::new();
        let ahead = ChannelSpace {
            gain: 0.8,
            place: Place3d::At {
                position: [10.0, 0.0, 0.0],
                velocity: [0.0; 3],
            },
            send: false,
            unity_centre: true,
        };
        m.engine_channel_set_space(0, ahead);
        m.engine_channel_queue(0, mono(4096));
        let mut out = vec![0.0; 512];
        m.mix(&mut out);
        assert!((out[10] - 0.4).abs() < 1e-4 && (out[11] - 0.4).abs() < 1e-4);
        // Hard left: the near side at the gain, not 1/FLAT_MONO_GAIN above it.
        m.engine_channel_set_space(
            0,
            ChannelSpace {
                place: Place3d::At {
                    position: [0.0, 10.0, 0.0],
                    velocity: [0.0; 3],
                },
                ..ahead
            },
        );
        m.mix(&mut out);
        m.mix(&mut out);
        assert!((out[10] - 0.4).abs() < 1e-4 && out[11].abs() < 1e-4);
        // Flat: the gain on both sides.
        m.engine_channel_set_space(
            0,
            ChannelSpace {
                place: Place3d::Flat,
                ..ahead
            },
        );
        m.mix(&mut out);
        m.mix(&mut out);
        assert!((out[10] - 0.4).abs() < 1e-4 && out[10] == out[11]);
    }

    #[test]
    fn a_stereo_buffer_on_the_3d_device_is_not_panned() {
        let mut m = SpatialAudioMixer::new();
        m.engine_channel_set_space(7, located([0.0, 10.0, 0.0], [0.0; 3], false));
        m.engine_channel_queue(
            7,
            Arc::new(SoundBuffer::from_f32_stereo(vec![0.5; 2048], 48000)),
        );
        let mut out = vec![0.0; 256];
        m.mix(&mut out);
        assert!((out[10] - 0.4).abs() < 1e-4 && (out[11] - 0.4).abs() < 1e-4);
    }

    #[test]
    fn doppler_plays_an_approaching_source_faster() {
        // From 30 cells ahead at half the speed of sound: twice the rate.
        let v = crate::device3d::SPEED_OF_SOUND / 2.0;
        let mut m = SpatialAudioMixer::new();
        m.engine_channel_set_space(0, located([30.0, 0.0, 0.0], [-v, 0.0, 0.0], false));
        m.engine_channel_queue(0, mono(1000));
        m.engine_channel_set_gains(1, 1.0, 1.0);
        m.engine_channel_queue(1, mono(1000));
        let mut out = vec![0.0; 2 * 501];
        m.mix(&mut out);
        assert_eq!(m.engine_channel_status(0), EngineChannelStatus::Idle);
        assert_eq!(m.engine_channel_status(1), EngineChannelStatus::Playing);
        // A source at rest plays at its rate.
        m.engine_channel_set_space(2, located([30.0, 0.0, 0.0], [0.0; 3], false));
        m.engine_channel_queue(2, mono(1000));
        m.mix(&mut out);
        assert_eq!(m.engine_channel_status(2), EngineChannelStatus::Playing);
    }

    #[test]
    fn only_a_sent_source_leaves_a_reverb_tail() {
        let preset = crate::reverb_presets::REVERB_PRESETS[19];
        for send in [false, true] {
            let mut m = SpatialAudioMixer::new();
            m.set_reverb(Some(Reverb::new(preset, 48000)));
            m.engine_channel_set_space(0, located([5.0, 0.0, 0.0], [0.0; 3], send));
            m.engine_channel_queue(0, mono(480));
            let mut out = vec![0.0; 2 * 480];
            m.mix(&mut out);
            assert_eq!(m.engine_channel_status(0), EngineChannelStatus::Idle);
            // Preset 19 reflects from 0.18 s.
            let mut tail = vec![0.0; 2 * 48000];
            m.mix(&mut tail);
            let energy: f32 = tail.iter().map(|s| s * s).sum();
            assert_eq!(energy > 1e-6, send, "send {send}: {energy}");
        }
    }

    #[test]
    fn non_finite_spatial_state_does_not_freeze_channel_or_poison_reverb() {
        let mut m = SpatialAudioMixer::new();
        m.set_reverb(Some(Reverb::new(
            crate::reverb_presets::REVERB_PRESETS[19],
            48000,
        )));
        m.set_listener_3d(Listener3d {
            position: [f32::NAN, 0.0, 0.0],
            facing: f32::NAN,
            velocity: [f32::NAN, 0.0, 0.0],
        });
        m.engine_channel_set_space(
            0,
            ChannelSpace {
                gain: f32::NAN,
                place: Place3d::At {
                    position: [f32::NAN, 1.0, 0.0],
                    velocity: [f32::NAN, 0.0, 0.0],
                },
                send: true,
                unity_centre: false,
            },
        );
        m.engine_channel_queue(0, mono(128));
        let mut out = vec![0.0; 2 * 256];
        m.mix(&mut out);
        assert_eq!(m.engine_channel_status(0), EngineChannelStatus::Idle);
        assert!(out.iter().all(|s| s.is_finite()));

        // Reverb must still work cleanly afterwards.
        m.set_listener_3d(Listener3d::default());
        m.engine_channel_set_space(0, located([5.0, 0.0, 0.0], [0.0; 3], true));
        m.engine_channel_queue(0, mono(480));
        let mut out2 = vec![0.0; 2 * 480];
        m.mix(&mut out2);
        assert!(out2.iter().all(|s| s.is_finite()));
        let mut tail = vec![0.0; 2 * 48000];
        m.mix(&mut tail);
        assert!(tail.iter().all(|s| s.is_finite()));
        let energy: f32 = tail.iter().map(|s| s * s).sum();
        assert!(energy > 1e-6, "reverb poisoned: {energy}");
    }

    #[test]
    fn stop_all_clears_reverb_tail_in_place() {
        let preset = crate::reverb_presets::REVERB_PRESETS[19];
        let mut m = SpatialAudioMixer::new();
        m.set_reverb(Some(Reverb::new(preset, 48000)));
        m.engine_channel_set_space(0, located([5.0, 0.0, 0.0], [0.0; 3], true));
        m.engine_channel_queue(0, mono(480));
        let mut out = vec![0.0; 2 * 480];
        m.mix(&mut out);
        m.stop_all();
        assert_eq!(m.reverb().map(|r| *r.preset()), Some(preset));
        assert!(m.reverb().unwrap().is_idle());
        let mut tail = vec![0.0; 2 * 48000];
        m.mix(&mut tail);
        assert!(tail.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn clearing_reverb_silences_tail_and_negative_gain_sends_nothing() {
        let preset = crate::reverb_presets::REVERB_PRESETS[8];
        let mut m = SpatialAudioMixer::new();
        m.set_reverb(Some(Reverb::new(preset, 48000)));
        m.engine_channel_set_space(
            0,
            ChannelSpace {
                gain: -1.0,
                place: Place3d::At {
                    position: [5.0, 0.0, 0.0],
                    velocity: [0.0; 3],
                },
                send: true,
                unity_centre: false,
            },
        );
        m.engine_channel_queue(0, mono(480));
        let mut out = vec![0.0; 2 * 480];
        m.mix(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        assert!(m.reverb().unwrap().is_idle());

        m.engine_channel_set_space(0, located([5.0, 0.0, 0.0], [0.0; 3], true));
        m.engine_channel_queue(0, mono(480));
        m.mix(&mut out);
        assert!(!m.reverb().unwrap().is_idle());

        m.set_reverb(None);
        assert!(m.reverb().is_none());
        let mut tail = vec![0.0; 2 * 4800];
        m.mix(&mut tail);
        assert!(tail.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn hrtf_bypasses_flat_and_stereo_preserves_reverb_and_resets_on_stop() {
        let mut m = SpatialAudioMixer::with_sample_rate(48_000);
        m.set_hrtf(true);
        assert!(m.hrtf());

        // Place3d::Flat bypasses HRTF cleanly (identical L == R at FLAT_MONO_GAIN).
        let flat = ChannelSpace {
            gain: 0.8,
            place: Place3d::Flat,
            send: false,
            unity_centre: false,
        };
        m.engine_channel_set_space(0, flat);
        m.engine_channel_queue(0, mono(256));
        let mut out = vec![0.0; 512];
        m.mix(&mut out);
        assert!((out[10] - 0.4 * FLAT_MONO_GAIN).abs() < 1e-4);
        assert_eq!(out[10], out[11]);

        // Stereo buffer bypasses HRTF cleanly even when placed off-axis.
        m.engine_channel_set_space(7, located([0.0, 10.0, 0.0], [0.0; 3], false));
        m.engine_channel_queue(
            7,
            Arc::new(SoundBuffer::from_f32_stereo(vec![0.5; 512], 48_000)),
        );
        m.mix(&mut out);
        assert!((out[10] - 0.4).abs() < 1e-4 && out[10] == out[11]);

        // Centered mono source preserves unity_centre in-band RMS parity and exact L == R symmetry.
        m.engine_channel_set_space(
            1,
            ChannelSpace {
                gain: 0.8,
                place: Place3d::At {
                    position: [10.0, 0.0, 0.0],
                    velocity: [0.0; 3],
                },
                send: false,
                unity_centre: true,
            },
        );
        let sfx_chord: Vec<f32> = (0..4096)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                0.15 * ((std::f32::consts::TAU * 250.0 * t).sin()
                    + (std::f32::consts::TAU * 500.0 * t).sin()
                    + (std::f32::consts::TAU * 1_000.0 * t).sin()
                    + (std::f32::consts::TAU * 2_000.0 * t).sin()
                    + (std::f32::consts::TAU * 4_000.0 * t).sin())
            })
            .collect();
        let in_rms = (sfx_chord[512..].iter().map(|s| s * s).sum::<f32>() / 3584.0).sqrt();
        m.engine_channel_queue(1, Arc::new(SoundBuffer::from_f32_mono(sfx_chord, 48_000)));
        let mut center_out = vec![0.0; 2 * 4096];
        m.mix(&mut center_out);
        for f in 512..4096 {
            assert_eq!(center_out[f * 2], center_out[f * 2 + 1]);
        }
        let out_rms = (center_out[1024..]
            .iter()
            .step_by(2)
            .map(|s| s * s)
            .sum::<f32>()
            / 3584.0)
            .sqrt();
        let expected_rms = in_rms * 0.8;
        assert!(
            (out_rms - expected_rms).abs() / expected_rms < 0.10,
            "expected unity_centre RMS parity ~{expected_rms}, got {out_rms}"
        );

        // Reverb send works seamlessly alongside HRTF.
        let preset = crate::reverb_presets::REVERB_PRESETS[19];
        m.set_reverb(Some(Reverb::new(preset, 48_000)));
        m.engine_channel_set_space(2, located([0.0, 5.0, 0.0], [0.0; 3], true));
        m.engine_channel_queue(2, mono(480));
        let mut wet = vec![0.0; 2 * 480];
        m.mix(&mut wet);
        assert_eq!(m.engine_channel_status(2), EngineChannelStatus::Idle);
        let mut tail = vec![0.0; 2 * 48_000];
        m.mix(&mut tail);
        let energy: f32 = tail.iter().map(|s| s * s).sum();
        assert!(energy > 1e-6, "HRTF reverb tail missing: {energy}");

        // channel_stop resets HRTF delay/filter tail immediately.
        m.set_reverb(None);
        m.engine_channel_set_space(3, located([0.0, 10.0, 0.0], [0.0; 3], false));
        let mut impulse = vec![0.0; 16];
        impulse[0] = 0.8;
        m.engine_channel_queue(3, Arc::new(SoundBuffer::from_f32_mono(impulse, 48_000)));
        let mut head = vec![0.0; 2 * 8];
        m.mix(&mut head);
        m.engine_channel_stop(3);
        let mut post_stop = vec![0.0; 2 * 128];
        m.mix(&mut post_stop);
        assert!(
            post_stop.iter().all(|&s| s == 0.0),
            "stale HRTF tail leaked after channel_stop"
        );

        // Short 1-sample impulse still delivers delayed contralateral response across tail drain.
        let mut one_sample = vec![0.0; 4];
        one_sample[0] = 1.0;
        m.engine_channel_queue(3, Arc::new(SoundBuffer::from_f32_mono(one_sample, 48_000)));
        let mut impulse_out = vec![0.0; 2 * 96];
        m.mix(&mut impulse_out);
        let l_peak = impulse_out
            .iter()
            .step_by(2)
            .fold(0.0f32, |a, b| a.max(b.abs()));
        let r_peak = impulse_out
            .iter()
            .skip(1)
            .step_by(2)
            .fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(l_peak > r_peak && r_peak > 0.01, "l={l_peak} r={r_peak}");

        // All eight channels share one resampled Arc<KemarTable> across rate changes.
        for hrtf in &m.hrtf_channels {
            assert!(Arc::ptr_eq(&m.hrtf_table, hrtf.table_arc()));
        }
        m.set_sample_rate(96_000);
        assert_eq!(m.sample_rate(), 96_000);
        for hrtf in &m.hrtf_channels {
            assert_eq!(hrtf.sample_rate(), 96_000);
            assert!(Arc::ptr_eq(&m.hrtf_table, hrtf.table_arc()));
        }
    }

    #[test]
    fn unity_centre_lateral_hrtf_prevents_pinna_peak_clipping_across_azimuths() {
        let mut m = SpatialAudioMixer::with_sample_rate(48_000);
        m.set_hrtf(true);
        m.set_listener_3d(Listener3d::default());

        let sfx_burst: Vec<f32> = (0..2048)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                0.15 * ((std::f32::consts::TAU * 250.0 * t).sin()
                    + (std::f32::consts::TAU * 500.0 * t).sin()
                    + (std::f32::consts::TAU * 1_000.0 * t).sin()
                    + (std::f32::consts::TAU * 2_000.0 * t).sin()
                    + (std::f32::consts::TAU * 4_000.0 * t).sin())
            })
            .collect();

        for deg in [0_i32, 15, 30, 45, 60, 75, 90, 120, 180, -45, -90] {
            let rad = (deg as f32).to_radians();
            let pos = [rad.cos() * 10.0, rad.sin() * 10.0, 0.0];
            m.engine_channel_stop(0);
            m.engine_channel_set_space(
                0,
                ChannelSpace {
                    gain: 1.0,
                    place: Place3d::At {
                        position: pos,
                        velocity: [0.0; 3],
                    },
                    send: false,
                    unity_centre: true,
                },
            );
            m.engine_channel_queue(
                0,
                Arc::new(SoundBuffer::from_f32_mono(sfx_burst.clone(), 48_000)),
            );
            let mut out = vec![0.0; 2 * 2048];
            m.mix_unclamped(&mut out);
            let peak = out[256..].iter().fold(0.0_f32, |acc, s| acc.max(s.abs()));
            assert!(
                peak <= 1.0,
                "unity_centre lateral HRTF clipped at {deg} deg: unclamped peak {peak}"
            );
        }
    }

    #[test]
    fn chunked_mix_and_retired_buffers_preserve_preallocated_capacities() {
        let mut m = SpatialAudioMixer::with_sample_rate(48_000);
        let init_retired_cap = m.retired_buffer_capacity();
        let preset = crate::reverb_presets::REVERB_PRESETS[19];
        m.set_reverb(Some(Reverb::new(preset, 48_000)));
        m.engine_channel_set_space(0, located([5.0, 2.0, 0.0], [0.0; 3], true));

        let buf = Arc::new(SoundBuffer::from_f32_mono(vec![0.5; 1500], 48_000));
        let weak = Arc::downgrade(&buf);
        m.engine_channel_queue(0, buf);

        let mut large_out = vec![0.0_f32; (MIX_CHUNK_FRAMES * 3 + 137) * 2];
        m.mix(&mut large_out);
        assert_eq!(m.engine_channel_status(0), EngineChannelStatus::Idle);
        assert_eq!(m.retired_buffer_count(), 1);
        assert_eq!(m.retired_buffer_capacity(), init_retired_cap);
        assert!(
            weak.upgrade().is_some(),
            "finished buffer must not drop on the audio thread"
        );

        let mut inline: [Option<Arc<SoundBuffer>>; 16] = Default::default();
        let mut overflow = Vec::new();
        m.drain_retired(&mut inline, &mut overflow);
        assert_eq!(m.retired_buffer_count(), 0);
        drop(inline);
        drop(overflow);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn master_volume_scales_before_final_clamp_preserving_headroom() {
        let mut m = SpatialAudioMixer::with_sample_rate(48_000);
        m.master_volume = 0.5;
        let sine: Vec<f32> = (0..256).map(|i| (i as f32 * 0.25).sin() * 0.9).collect();
        m.engine_channel_set_gains(0, 1.0, 1.0);
        m.engine_channel_set_gains(1, 1.0, 1.0);
        m.engine_channel_queue(
            0,
            Arc::new(SoundBuffer::from_f32_mono(sine.clone(), 48_000)),
        );
        m.engine_channel_queue(
            1,
            Arc::new(SoundBuffer::from_f32_mono(sine.clone(), 48_000)),
        );
        let mut out = vec![0.0_f32; 2 * 256];
        m.mix(&mut out);
        for (f, &s) in sine.iter().enumerate() {
            let expected = s * 0.9_f32 / 0.9_f32;
            assert!(
                (out[f * 2] - expected).abs() < 1e-5,
                "frame {f}: expected unclipped {expected}, got {}",
                out[f * 2]
            );
        }
    }
}
