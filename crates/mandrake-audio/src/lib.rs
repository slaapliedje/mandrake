//! Myth II sound playback: the engine's eight channels mixed to stereo, with the 3D device's
//! panning, Doppler and reverb, for 16-bit PCM and 32-bit float buffers.

pub mod device;
pub mod device3d;
pub mod dsound;
pub mod hrtf;
pub mod mixer;
pub mod mp3;
pub mod output;
mod pan_table;
pub mod reverb;
#[cfg(test)]
mod reverb_analysis;
pub mod reverb_presets;
pub mod sound_manager;

pub use device::{AudioDevice, ReverbMode};
pub use device3d::{Listener3d, Place3d};
pub use hrtf::ChannelHrtf;
pub use mp3::{DecodedMp3, Mp3Error, Mp3Stream, decode_mp3_bytes, decode_mp3_file};
pub use output::{SharedAudio, resample_buffer, resample_buffer_with_pitch};
pub use reverb::ReverbPreset;
pub use reverb_presets::REVERB_PRESETS;
pub use sound_manager::{
    AmbientDefinition, AmbientSoundSource, ChannelStatus, SoundChannelBackend, SoundDefinition,
    SoundListener, SoundManager, SoundVolumes, WorldPoint,
};

pub use mixer::{
    ChannelSpace, Channels, ENGINE_CHANNEL_COUNT, EngineChannelStatus, SoundBuffer,
    SpatialAudioMixer,
};
