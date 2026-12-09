//! The sound device a map's sounds play on: the PC's [`SharedAudio`] mixer, or a hardware
//! device with its own voices (the Apollo V4's Arne).

use std::sync::Arc;

use crate::mixer::{ChannelSpace, EngineChannelStatus, SoundBuffer};
use crate::output::{SharedAudio, resample_buffer};
use crate::{Listener3d, ReverbPreset};

/// The reverb setting: `auto` uses the map's reverb only where the original 3D device would.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum ReverbMode {
    #[default]
    Auto,
    On,
    Off,
}

/// What a map's sound code needs from the device behind the engine's channels.
pub trait AudioDevice: Clone {
    fn channel_status(&self, channel: usize) -> EngineChannelStatus;
    fn channel_stop(&self, channel: usize);
    fn channel_set_gains(&self, channel: usize, left: f32, right: f32);
    fn channel_set_space(&self, channel: usize, space: ChannelSpace);
    /// The buffer as the device wants it queued, made once per sound permutation and kept.
    fn prepare(&self, buffer: &SoundBuffer) -> SoundBuffer;
    /// Queue a buffer from [`Self::prepare`], played at `pitch` times its rate.
    fn channel_queue_prepared(&self, channel: usize, buffer: Arc<SoundBuffer>, pitch: f32);
    fn set_listener_3d(&self, listener: Listener3d);
    fn set_reverb(&self, preset: Option<&ReverbPreset>);
    fn set_reverb_tracked(&self, preset: Option<&ReverbPreset>) -> u64;
    fn clear_reverb_if_generation(&self, generation: u64);
    fn stop_all(&self);
}

impl AudioDevice for SharedAudio {
    fn channel_status(&self, channel: usize) -> EngineChannelStatus {
        SharedAudio::channel_status(self, channel)
    }
    fn channel_stop(&self, channel: usize) {
        SharedAudio::channel_stop(self, channel);
    }
    fn channel_set_gains(&self, channel: usize, left: f32, right: f32) {
        SharedAudio::channel_set_gains(self, channel, left, right);
    }
    fn channel_set_space(&self, channel: usize, space: ChannelSpace) {
        SharedAudio::channel_set_space(self, channel, space);
    }
    fn prepare(&self, buffer: &SoundBuffer) -> SoundBuffer {
        resample_buffer(buffer, self.device_rate())
    }
    fn channel_queue_prepared(&self, channel: usize, buffer: Arc<SoundBuffer>, pitch: f32) {
        if pitch == 1.0 {
            self.channel_queue_resampled(channel, buffer);
        } else {
            self.channel_queue_resampled_pitched(channel, buffer, pitch);
        }
    }
    fn set_listener_3d(&self, listener: Listener3d) {
        SharedAudio::set_listener_3d(self, listener);
    }
    fn set_reverb(&self, preset: Option<&ReverbPreset>) {
        SharedAudio::set_reverb(self, preset);
    }
    fn set_reverb_tracked(&self, preset: Option<&ReverbPreset>) -> u64 {
        SharedAudio::set_reverb_tracked(self, preset)
    }
    fn clear_reverb_if_generation(&self, generation: u64) {
        SharedAudio::clear_reverb_if_generation(self, generation);
    }
    fn stop_all(&self) {
        SharedAudio::stop_all(self);
    }
}
