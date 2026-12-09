//! The engine's eight sound channels on Arne's hardware voices (SAGA audio, channels 4-15), one
//! voice per channel: Arne does each sound's rate, pitch and left/right volume, so the CPU mixes
//! nothing. Rules from the V4 notes (`arne.md`) and VCMI's port: lengths count two frames and are
//! never 0, periods stay in 59..=65535, a pointer and length written while a block plays take
//! effect at the next block start, and a stopped channel needs about four sample periods before
//! it can start a new block. Channel 7 is AHI's and any channel already running is left alone.
//!
//! Every voice loops. When a sound starts, a short silent block is latched behind it, so the
//! voice falls silent at the sound's end until the next poll stops it; a sound queued behind
//! one that is playing is latched in the silence's place, so it follows without a gap.
//! Where Arne is absent (the PC build), the same bookkeeping runs without the registers.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mandrake_audio::sound_manager::CHANNEL_COUNT;
use mandrake_audio::{
    AudioDevice, ChannelSpace, Channels, EngineChannelStatus, Listener3d, ReverbPreset, SoundBuffer,
};

const PAL_CLOCK: u64 = 3_546_895;

/// 16 zero bytes, 8-byte aligned: the block latched behind every sound.
static SILENCE: [u64; 2] = [0; 2];

#[derive(Clone)]
struct Block {
    _buffer: Arc<SoundBuffer>,
    address: u32,
    counts: u32,
    ctrl: u16,
    period: u16,
    length: Duration,
}

impl Block {
    fn new(buffer: Arc<SoundBuffer>, pitch: f32) -> Option<Self> {
        let SoundBuffer::Pcm16 {
            channels,
            sample_rate,
            samples,
        } = &*buffer
        else {
            return None;
        };
        let per_frame = if *channels == Channels::Stereo { 2 } else { 1 };
        // Arne reads from an 8-byte boundary: skip the few frames before it.
        let base = samples.as_ptr() as usize;
        let skip_bytes = (8 - base % 8) % 8;
        let skip = skip_bytes.div_ceil(2 * per_frame) * per_frame;
        let frames = samples.len().saturating_sub(skip) / per_frame;
        let counts = (frames / 2) as u32;
        if counts == 0 {
            return None;
        }
        let rate = (*sample_rate as f32 * pitch.max(0.01)).max(1.0);
        let period = ((PAL_CLOCK as f32 / rate).round() as u32).clamp(59, 65535) as u16;
        let length = Duration::from_nanos(
            u64::from(counts) * 2 * u64::from(period) * 1_000_000_000 / PAL_CLOCK,
        );
        Some(Self {
            address: (base + skip * 2) as u32,
            counts,
            ctrl: if per_frame == 2 { 0x0005 } else { 0x0001 },
            period,
            length,
            _buffer: buffer,
        })
    }
}

#[derive(Default)]
struct Voice {
    /// Arne channel 4-15, or none (no Arne).
    hw: Option<u8>,
    playing: Option<(Block, Instant)>,
    queue: VecDeque<Block>,
    /// Whether the front of the queue is latched in the hardware.
    latched: bool,
    volume: u16,
    stopped: Option<(Instant, u16)>,
}

struct Arne {
    voices: [Voice; CHANNEL_COUNT],
    touched: u16,
    started: u32,
}

#[cfg(target_arch = "m68k")]
mod regs {
    use std::ptr::{read_volatile, write_volatile};

    pub const DMACON2: usize = 0xDFF296;
    pub const DMACON2R: usize = 0xDFF202;
    pub const INTREQ2: usize = 0xDFF29C;

    pub fn w16(a: usize, v: u16) {
        unsafe { write_volatile(a as *mut u16, v) }
    }
    pub fn w32(a: usize, v: u32) {
        unsafe { write_volatile(a as *mut u32, v) }
    }
    pub fn r16(a: usize) -> u16 {
        unsafe { read_volatile(a as *const u16) }
    }
    pub fn base(ch: u8) -> usize {
        0xDFF400 + usize::from(ch) * 0x10
    }

    /// A 68080 on a V4 board: only then may the SAGA registers be touched.
    pub fn present() -> bool {
        let sysbase = unsafe { read_volatile(4 as *const u32) } as usize;
        let attn = unsafe { read_volatile((sysbase + 0x128) as *const u16) };
        if attn & (1 << 10) == 0 {
            return false;
        }
        matches!(r16(0xDFF3FC) >> 8, 3 | 4 | 5 | 7 | 8)
    }
}

/// No Arne off the V4: the voices keep their timing without registers.
#[cfg(not(target_arch = "m68k"))]
mod regs {
    pub const DMACON2: usize = 0;
    pub const DMACON2R: usize = 0;
    pub const INTREQ2: usize = 0;
    pub fn w16(_a: usize, _v: u16) {}
    pub fn w32(_a: usize, _v: u32) {}
    pub fn r16(_a: usize) -> u16 {
        0
    }
    pub fn base(_ch: u8) -> usize {
        0
    }
    pub fn present() -> bool {
        false
    }
}

impl Arne {
    fn new() -> Self {
        let mut arne = Self {
            voices: Default::default(),
            touched: 0,
            started: 0,
        };
        if regs::present() && std::env::var_os("M2VIEW_NOARNE").is_none() {
            let busy = regs::r16(regs::DMACON2R);
            let free = (4u8..16).filter(|&ch| ch != 7 && busy & (1 << (ch - 4)) == 0);
            for (voice, ch) in arne.voices.iter_mut().zip(free) {
                voice.hw = Some(ch);
            }
        }
        arne
    }

    fn hw_stop(&mut self, c: usize) {
        let v = &mut self.voices[c];
        let period = v.playing.as_ref().map_or(0, |(b, _)| b.period);
        v.stopped = Some((Instant::now(), period));
        if let Some(ch) = v.hw {
            let bit = 1 << (ch - 4);
            regs::w16(regs::DMACON2, bit);
            regs::w16(regs::base(ch) + 8, 0);
            regs::w16(regs::INTREQ2, bit);
        }
    }

    fn hw_start(&mut self, c: usize, block: &Block) {
        let v = &mut self.voices[c];
        // A stopped voice resumes its old block if started again too soon.
        if let Some((at, period)) = v.stopped.take() {
            let settle = Duration::from_nanos(u64::from(period) * 4 * 1_000_000_000 / PAL_CLOCK)
                + Duration::from_micros(100);
            while at.elapsed() < settle {}
        }
        if let Some(ch) = v.hw {
            let bit = 1 << (ch - 4);
            let base = regs::base(ch);
            regs::w16(regs::DMACON2, bit);
            regs::w32(base, block.address);
            regs::w32(base + 4, block.counts);
            regs::w16(base + 8, v.volume);
            regs::w16(base + 10, block.ctrl);
            regs::w16(base + 12, block.period);
            regs::w16(regs::INTREQ2, bit);
            regs::w16(regs::DMACON2, 0x8000 | bit);
            self.touched |= bit;
        }
        self.latch_silence(c);
    }

    /// Latch `block` (or the silence) to follow the block now playing.
    fn hw_latch(&mut self, c: usize, block: Option<&Block>) {
        if let Some(ch) = self.voices[c].hw {
            let (address, counts) = match block {
                Some(b) => (b.address, b.counts),
                None => (SILENCE.as_ptr() as u32, 4),
            };
            regs::w32(regs::base(ch), address);
            regs::w32(regs::base(ch) + 4, counts);
        }
    }

    fn latch_silence(&mut self, c: usize) {
        self.hw_latch(c, None);
        self.voices[c].latched = false;
    }

    /// A queued block can follow seamlessly only with the playing block's rate and format,
    /// because the period and control words take effect at once rather than at the boundary.
    fn latch_next(&mut self, c: usize) {
        let v = &self.voices[c];
        let (Some((playing, _)), Some(next)) = (&v.playing, v.queue.front()) else {
            return;
        };
        if v.latched || next.period != playing.period || next.ctrl != playing.ctrl {
            return;
        }
        let next = next.clone();
        self.hw_latch(c, Some(&next));
        self.voices[c].latched = true;
    }

    fn refresh(&mut self, c: usize) {
        let now = Instant::now();
        loop {
            let v = &mut self.voices[c];
            let Some((_, end)) = v.playing.as_ref() else {
                if let Some(next) = v.queue.pop_front() {
                    self.start(c, next, now);
                    continue;
                }
                return;
            };
            if now < *end {
                return;
            }
            let end = *end;
            if v.latched {
                let next = v.queue.pop_front().expect("latched block is queued");
                v.latched = false;
                let next_end = end + next.length;
                v.playing = Some((next, next_end));
                self.latch_silence(c);
                self.latch_next(c);
            } else {
                self.hw_stop(c);
                self.voices[c].playing = None;
            }
        }
    }

    fn start(&mut self, c: usize, block: Block, now: Instant) {
        self.started += 1;
        self.hw_start(c, &block);
        let end = now + block.length;
        self.voices[c].playing = Some((block, end));
        self.latch_next(c);
    }

    fn stop(&mut self, c: usize) {
        if self.voices[c].playing.is_some() {
            self.hw_stop(c);
        }
        let v = &mut self.voices[c];
        v.playing = None;
        v.queue.clear();
        v.latched = false;
    }

    fn set_volume(&mut self, c: usize, left: f32, right: f32) {
        let level = |g: f32| (g.clamp(0.0, 1.0) * 255.0).round() as u16;
        let v = &mut self.voices[c];
        v.volume = level(left) << 8 | level(right);
        if let (Some(ch), Some(_)) = (v.hw, &v.playing) {
            regs::w16(regs::base(ch) + 8, v.volume);
        }
    }
}

impl Drop for Arne {
    fn drop(&mut self) {
        for c in 0..CHANNEL_COUNT {
            self.stop(c);
        }
        if self.touched != 0 {
            // Let the last DMA reads finish before the samples are freed.
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The handle the map's sound code plays through.
#[derive(Clone)]
pub struct ArneDevice(Rc<RefCell<Arne>>);

impl ArneDevice {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(Arne::new())))
    }

    /// Sounds started so far.
    pub fn started(&self) -> u32 {
        self.0.borrow().started
    }

    /// The Arne channels in use (empty without Arne).
    pub fn hardware_channels(&self) -> Vec<u8> {
        self.0.borrow().voices.iter().filter_map(|v| v.hw).collect()
    }
}

impl AudioDevice for ArneDevice {
    fn channel_status(&self, channel: usize) -> EngineChannelStatus {
        if channel >= CHANNEL_COUNT {
            return EngineChannelStatus::Idle;
        }
        let mut arne = self.0.borrow_mut();
        arne.refresh(channel);
        let v = &arne.voices[channel];
        match (&v.playing, v.queue.is_empty()) {
            (None, _) => EngineChannelStatus::Idle,
            (Some(_), true) => EngineChannelStatus::Playing,
            (Some(_), false) => EngineChannelStatus::Queued,
        }
    }

    fn channel_stop(&self, channel: usize) {
        if channel < CHANNEL_COUNT {
            self.0.borrow_mut().stop(channel);
        }
    }

    fn channel_set_gains(&self, channel: usize, left: f32, right: f32) {
        if channel < CHANNEL_COUNT {
            self.0.borrow_mut().set_volume(channel, left, right);
        }
    }

    fn channel_set_space(&self, channel: usize, space: ChannelSpace) {
        self.channel_set_gains(channel, space.gain, space.gain);
    }

    fn prepare(&self, buffer: &SoundBuffer) -> SoundBuffer {
        match buffer {
            SoundBuffer::Pcm16 { .. } => buffer.clone(),
            SoundBuffer::F32 {
                channels,
                sample_rate,
                samples,
            } => SoundBuffer::Pcm16 {
                channels: *channels,
                sample_rate: *sample_rate,
                samples: samples
                    .iter()
                    .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                    .collect(),
            },
        }
    }

    fn channel_queue_prepared(&self, channel: usize, buffer: Arc<SoundBuffer>, pitch: f32) {
        let Some(block) = Block::new(buffer, pitch) else {
            return;
        };
        if channel >= CHANNEL_COUNT {
            return;
        }
        let mut arne = self.0.borrow_mut();
        arne.refresh(channel);
        if arne.voices[channel].playing.is_none() {
            arne.start(channel, block, Instant::now());
        } else {
            arne.voices[channel].queue.push_back(block);
            arne.latch_next(channel);
        }
    }

    fn set_listener_3d(&self, _listener: Listener3d) {}
    fn set_reverb(&self, _preset: Option<&ReverbPreset>) {}
    fn set_reverb_tracked(&self, _preset: Option<&ReverbPreset>) -> u64 {
        0
    }
    fn clear_reverb_if_generation(&self, _generation: u64) {}
    fn stop_all(&self) {
        let mut arne = self.0.borrow_mut();
        for c in 0..CHANNEL_COUNT {
            arne.stop(c);
        }
    }
}

/// The menus' music and narration on an Arne voice, as the client's mixer plays them.
impl mandrake_hud::menu_sound::MenuAudio for ArneDevice {
    fn sounding_channel_count(&self) -> usize {
        (0..CHANNEL_COUNT)
            .filter(|&c| AudioDevice::channel_status(self, c) != EngineChannelStatus::Idle)
            .count()
    }
    fn channel_status(&self, channel: usize) -> EngineChannelStatus {
        AudioDevice::channel_status(self, channel)
    }
    fn channel_stop(&self, channel: usize) {
        AudioDevice::channel_stop(self, channel);
    }
    fn channel_set_gains(&self, channel: usize, left: f32, right: f32) {
        AudioDevice::channel_set_gains(self, channel, left, right);
    }
    fn channel_queue_resampled(&self, channel: usize, buffer: Arc<SoundBuffer>) {
        let prepared = Arc::new(self.prepare(&buffer));
        self.channel_queue_prepared(channel, prepared, 1.0);
    }
    /// Arne plays any rate: the game's own (its sounds are 22,050 Hz), so nothing is resampled.
    fn device_rate(&self) -> u32 {
        22_050
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, rate: u32) -> Arc<SoundBuffer> {
        Arc::new(SoundBuffer::from_pcm16_mono(vec![1000; frames], rate))
    }

    #[test]
    fn a_sound_plays_for_its_length_then_the_voice_is_idle() {
        let arne = ArneDevice::new();
        arne.channel_queue_prepared(0, tone(441, 22_050), 1.0);
        assert_eq!(arne.channel_status(0), EngineChannelStatus::Playing);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(arne.channel_status(0), EngineChannelStatus::Idle);
    }

    #[test]
    fn a_queued_sound_follows_and_is_reported_as_queued() {
        let arne = ArneDevice::new();
        arne.channel_queue_prepared(1, tone(441, 22_050), 1.0);
        arne.channel_queue_prepared(1, tone(441, 22_050), 1.0);
        assert_eq!(arne.channel_status(1), EngineChannelStatus::Queued);
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(arne.channel_status(1), EngineChannelStatus::Playing);
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(arne.channel_status(1), EngineChannelStatus::Idle);
    }

    #[test]
    fn periods_follow_rate_and_pitch_and_stay_in_range() {
        let b = Block::new(tone(1000, 22_050), 1.0).unwrap();
        assert_eq!(b.period, 161);
        assert_eq!(Block::new(tone(1000, 22_050), 2.0).unwrap().period, 80);
        assert_eq!(Block::new(tone(1000, 22_050), 100.0).unwrap().period, 59);
        assert!(Block::new(tone(1, 22_050), 1.0).is_none());
        assert_eq!(b.address % 8, 0);
    }
}
