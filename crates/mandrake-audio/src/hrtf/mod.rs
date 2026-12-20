//! Pure-Rust sample-rate-adaptive binaural HRTF spatializer driven by measured
//! MIT Media Lab KEMAR diffuse-field equalized HRIRs.
//!
//! Each direction resolves via spherical bilinear interpolation over the symmetric
//! half-sphere (`0°..=180°` azimuth across 14 elevations `-40°..=+90°`) into:
//! - **Measured onset-aligned minimum-phase HRIR pairs** resampled cleanly to the
//!   active device sample rate and convolved with zero-allocation block crossfading.
//! - **Measured fractional ITD** on the contralateral ear with linear fractional
//!   interpolation and per-sample exponential slew.

mod convolver;
mod kemar;
#[cfg(test)]
mod tests;

use std::f32::consts::FRAC_PI_2;

pub use convolver::ChannelHrtf;
pub(crate) use kemar::KemarTable;

pub(super) const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 384_000;
const SLEW_TAU_SECS: f32 = 0.012;
const FADE_SECS: f32 = 0.002;
const MIN_FADE_SAMPLES: usize = 32;
const MAX_FADE_SAMPLES: usize = 128;
const ANTI_DENORMAL: f32 = 1e-18;

const RTS_DOWNWARD_EL_SCALE: f32 = 0.45;
pub(super) const MIN_KEMAR_EL_DEG: f32 = -40.0;
pub(super) const MAX_KEMAR_EL_DEG: f32 = 90.0;

#[inline]
pub(super) fn sanitize_sample_rate(sample_rate: u32) -> u32 {
    if sample_rate == 0 {
        DEFAULT_SAMPLE_RATE
    } else {
        sample_rate.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE)
    }
}

#[inline]
pub(super) fn slew_alpha(sample_rate: u32) -> f32 {
    1.0 - (-1.0 / (SLEW_TAU_SECS * sample_rate as f32)).exp()
}

#[inline]
pub(super) fn fade_len_for_rate(sample_rate: u32) -> usize {
    ((FADE_SECS * sample_rate as f32).round() as usize).clamp(MIN_FADE_SAMPLES, MAX_FADE_SAMPLES)
}

#[inline]
pub(super) fn flush_state(v: f32) -> f32 {
    if !v.is_finite() || v.abs() < ANTI_DENORMAL {
        0.0
    } else {
        v
    }
}

/// Compress steep downward RTS camera elevations so ground battles below Myth's overhead
/// observer camera stay in the horizontal binaural sweet spot instead of collapsing straight
/// beneath the head.
#[inline]
pub(crate) fn project_rts_elevation(elevation: f32) -> f32 {
    if !elevation.is_finite() {
        return 0.0;
    }
    let projected = if elevation < 0.0 {
        elevation * RTS_DOWNWARD_EL_SCALE
    } else {
        elevation
    };
    projected.clamp(MIN_KEMAR_EL_DEG.to_radians(), FRAC_PI_2)
}
