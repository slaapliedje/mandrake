use std::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::device3d::{Listener3d, relative_angles};

use super::kemar::{KEMAR_COMPACT_BIN, KemarRaw, KemarTable};
use super::{ChannelHrtf, project_rts_elevation};

fn render_white_noise(sample_rate: u32, az: f32, el: f32, frames: usize) -> Vec<(f32, f32)> {
    let mut hrtf = ChannelHrtf::new(sample_rate);
    hrtf.update(az, el);
    let mut seed = 0x1234_5678_u32;
    (0..frames)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let u = ((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0;
            hrtf.process(u * 0.5)
        })
        .collect()
}

fn rms(samples: &[(f32, f32)], right: bool) -> f32 {
    let sum: f32 = samples
        .iter()
        .map(|&(l, r)| {
            let s = if right { r } else { l };
            s * s
        })
        .sum();
    (sum / samples.len() as f32).sqrt()
}

fn dft_mag_mono(samples: &[f32], sample_rate: u32, freq_hz: f32) -> f32 {
    let w = TAU * freq_hz / sample_rate as f32;
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (n, &x) in samples.iter().enumerate() {
        let phase = f64::from(w) * n as f64;
        re += f64::from(x) * phase.cos();
        im -= f64::from(x) * phase.sin();
    }
    (re.hypot(im) / samples.len() as f64) as f32
}

fn impulse_response(sample_rate: u32, az: f32, el: f32, len: usize) -> (Vec<f32>, Vec<f32>) {
    let mut hrtf = ChannelHrtf::new(sample_rate);
    hrtf.update(az, el);
    let mut left = Vec::with_capacity(len);
    let mut right = Vec::with_capacity(len);
    for i in 0..len {
        let x = if i == 16 { 1.0 } else { 0.0 };
        let (l, r) = hrtf.process(x);
        left.push(l);
        right.push(r);
    }
    (left, right)
}

fn lowpass_2k_lag_ms(left: &[f32], right: &[f32], sample_rate: u32) -> f32 {
    // Second-order zero-phase-matched lowpass (~1.8 kHz) isolates duplex-theory ITD.
    let rc = 1.0 / (TAU * 1_800.0);
    let dt = 1.0 / sample_rate as f32;
    let alpha = dt / (rc + dt);
    let filter = |sig: &[f32]| -> Vec<f32> {
        let mut y = vec![0.0_f32; sig.len()];
        let mut prev = 0.0_f32;
        for (i, &x) in sig.iter().enumerate() {
            prev += alpha * (x - prev);
            y[i] = prev;
        }
        y
    };
    let fl = filter(left);
    let fr = filter(right);
    let max_lag = ((0.0012 * sample_rate as f32).ceil() as isize).max(16);
    let mut best_lag = 0_isize;
    let mut best_corr = f32::NEG_INFINITY;
    for lag in -max_lag..=max_lag {
        let mut corr = 0.0_f32;
        for i in 0..fl.len() as isize {
            let j = i + lag;
            if (0..fr.len() as isize).contains(&j) {
                corr += fl[i as usize] * fr[j as usize];
            }
        }
        if corr > best_corr {
            best_corr = corr;
            best_lag = lag;
        }
    }
    best_lag as f32 * 1000.0 / sample_rate as f32
}

#[test]
fn kemar_binary_table_integrity_and_front_center_loudness() {
    let raw = KemarRaw::get();
    assert_eq!(raw.sample_rate, 44_100);
    assert_eq!(raw.taps, 96);
    assert_eq!(raw.rings.len(), 14);
    assert_eq!(raw.itd_samples.len(), 368);
    assert!(KEMAR_COMPACT_BIN.len() <= 200 * 1024);

    let table_44k = KemarTable::for_sample_rate(44_100);
    let mut l = vec![0.0; table_44k.taps()];
    let mut r = vec![0.0; table_44k.taps()];
    let (dl, dr) = table_44k.lookup_into(0.0, 0.0, &mut l, &mut r);
    assert_eq!(dl, 0.0);
    assert_eq!(dr, 0.0);
    assert_eq!(l, r);
    let l2: f32 = l.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((l2 - 1.0).abs() < 0.01, "front center L2 norm = {l2}");

    let white_44k = render_white_noise(44_100, 0.0, 0.0, 8192);
    let white_in_rms = {
        let mut seed = 0x1234_5678_u32;
        let sum: f32 = (0..8192)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let u = ((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0;
                (u * 0.5) * (u * 0.5)
            })
            .sum();
        (sum / 8192.0).sqrt()
    };
    let white_out_rms = rms(&white_44k[512..], false);
    assert!(
        (white_out_rms - white_in_rms).abs() / white_in_rms < 0.03,
        "44.1 kHz front center white-noise RMS {white_out_rms} vs input {white_in_rms}"
    );

    for &rate in &[22_050_u32, 44_100, 48_000, 96_000] {
        let mut hrtf = ChannelHrtf::new(rate);
        hrtf.update(0.0, 0.0);
        let frames = (rate as usize) / 4;
        let mut in_sq = 0.0_f32;
        let mut rendered = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let x = 0.15
                * ((TAU * 250.0 * t).sin()
                    + (TAU * 500.0 * t).sin()
                    + (TAU * 1_000.0 * t).sin()
                    + (TAU * 2_000.0 * t).sin()
                    + (TAU * 4_000.0 * t).sin());
            if i >= 512 {
                in_sq += x * x;
            }
            rendered.push(hrtf.process(x));
        }
        let in_rms = (in_sq / (frames - 512) as f32).sqrt();
        let out_rms = rms(&rendered[512..], false);
        assert!(
            (out_rms - in_rms).abs() / in_rms < 0.10,
            "rate {rate}: front center SFX chord RMS {out_rms} vs input {in_rms}"
        );
    }
}

#[test]
fn left_and_right_sources_produce_strong_measured_ild_and_itd_across_rates() {
    for &rate in &[22_050_u32, 44_100, 48_000, 96_000] {
        let (left, right) = impulse_response(rate, FRAC_PI_2, 0.0, 1024);
        let itd_ms = lowpass_2k_lag_ms(&left, &right, rate);
        assert!(
            (0.60..=0.80).contains(&itd_ms),
            "rate {rate}: expected 90-deg ITD ~0.71 ms, got {itd_ms} ms"
        );

        let left_noise = render_white_noise(rate, FRAC_PI_2, 0.0, 8192);
        let rms_l = rms(&left_noise[512..], false);
        let rms_r = rms(&left_noise[512..], true);
        let ild_db = 20.0 * (rms_l / rms_r).log10();
        assert!(
            ild_db > 6.0,
            "rate {rate}: expected strong lateral ILD > 6 dB, got {ild_db:.2} dB"
        );

        let right_noise = render_white_noise(rate, -FRAC_PI_2, 0.0, 8192);
        let r_ild_db =
            20.0 * (rms(&right_noise[512..], true) / rms(&right_noise[512..], false)).log10();
        assert!(
            (r_ild_db - ild_db).abs() < 0.1,
            "rate {rate}: asymmetric mirror ILD {ild_db} vs {r_ild_db}"
        );
    }
}

#[test]
fn median_plane_is_symmetric_and_differentiates_front_back_and_elevation() {
    for &(az, el) in &[
        (0.0_f32, 0.0_f32),
        (PI, 0.0),
        (PI, 50.0_f32.to_radians()),
        (0.0, FRAC_PI_2),
        (0.0, -FRAC_PI_2),
        (FRAC_PI_2, FRAC_PI_2),
    ] {
        let samples = render_white_noise(48_000, az, el, 1024);
        for (i, &(l, r)) in samples.iter().enumerate() {
            assert!(
                (l - r).abs() < 1e-6,
                "median plane asymmetry at ({az}, {el}) sample {i}: {l} vs {r}"
            );
        }
    }

    let front_noise = render_white_noise(48_000, 0.0, 0.0, 16_384);
    let rear_noise = render_white_noise(48_000, PI, 0.0, 16_384);
    let front_l: Vec<f32> = front_noise.iter().map(|s| s.0).collect();
    let rear_l: Vec<f32> = rear_noise.iter().map(|s| s.0).collect();

    let front_4k = dft_mag_mono(&front_l[512..], 48_000, 4_000.0);
    let rear_4k = dft_mag_mono(&rear_l[512..], 48_000, 4_000.0);
    let front_8k = dft_mag_mono(&front_l[512..], 48_000, 8_000.0);
    let rear_8k = dft_mag_mono(&rear_l[512..], 48_000, 8_000.0);
    assert!(
        front_4k > rear_4k * 1.4 && rear_8k > front_8k * 1.6,
        "expected front/back KEMAR spectral differentiation: 4k ({front_4k} vs {rear_4k}), 8k ({front_8k} vs {rear_8k})"
    );

    let low_noise = render_white_noise(48_000, 0.0, -40.0_f32.to_radians(), 16_384);
    let high_noise = render_white_noise(48_000, 0.0, 60.0_f32.to_radians(), 16_384);
    let low_l: Vec<f32> = low_noise.iter().map(|s| s.0).collect();
    let high_l: Vec<f32> = high_noise.iter().map(|s| s.0).collect();

    let low_7k = dft_mag_mono(&low_l[512..], 48_000, 7_000.0);
    let high_7k = dft_mag_mono(&high_l[512..], 48_000, 7_000.0);
    let low_6k = dft_mag_mono(&low_l[512..], 48_000, 6_000.0);
    let high_6k = dft_mag_mono(&high_l[512..], 48_000, 6_000.0);
    assert!(
        high_7k > low_7k * 2.0 && high_6k > low_6k * 1.8,
        "expected KEMAR elevation cues: 6k ({low_6k} vs {high_6k}), 7k ({low_7k} vs {high_7k})"
    );
}

#[test]
fn rts_elevation_projection_preserves_overhead_lateral_cues() {
    let listener = Listener3d {
        position: [0.0, 0.0, 14.3],
        facing: 0.0,
        velocity: [0.0; 3],
    };
    let target = [0.0, 10.0, 0.0];
    let (_, raw_el) = relative_angles(&listener, target);
    assert!(raw_el < -50.0_f32.to_radians());
    let projected = project_rts_elevation(raw_el);
    assert!(projected > -30.0_f32.to_radians() && projected < -20.0_f32.to_radians());

    let mut hrtf = ChannelHrtf::new(48_000);
    hrtf.update_for_listener(&listener, target);
    let mut seed = 0xCAFE_BABE_u32;
    let out: Vec<(f32, f32)> = (0..8192)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let u = ((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0;
            hrtf.process(u * 0.5)
        })
        .collect();
    let ild_db = 20.0 * (rms(&out[512..], false) / rms(&out[512..], true)).log10();
    assert!(
        ild_db > 10.0,
        "expected strong lateral ILD under overhead RTS camera, got {ild_db:.2} dB"
    );
}

#[test]
fn rapid_360_azimuth_sweep_is_finite_bounded_and_click_free() {
    for &rate in &[22_050_u32, 44_100, 48_000, 96_000] {
        let mut hrtf = ChannelHrtf::new(rate);
        let total = (rate as usize) / 2;
        let block = 64;
        let mut prev = (0.0_f32, 0.0_f32);
        let mut max_delta = 0.0_f32;
        let mut max_abs = 0.0_f32;
        let tone_step = TAU * 300.0 / rate as f32;
        for i in 0..total {
            if i % block == 0 {
                let az = (i as f32 / total as f32) * TAU * 2.0;
                let el = ((i as f32 / total as f32) * TAU).sin() * 0.7;
                hrtf.update(az, el);
            }
            let x = (i as f32 * tone_step).sin() * 0.5;
            let (l, r) = hrtf.process(x);
            assert!(l.is_finite() && r.is_finite(), "non-finite at rate {rate}");
            max_abs = max_abs.max(l.abs()).max(r.abs());
            if i > 0 {
                max_delta = max_delta.max((l - prev.0).abs()).max((r - prev.1).abs());
            }
            prev = (l, r);
        }
        assert!(
            max_abs <= 1.0,
            "rate {rate}: sample exceeded bound ({max_abs})"
        );
        assert!(
            max_delta < 0.09,
            "rate {rate}: click detected during sweep (max delta {max_delta})"
        );
    }
}

#[test]
fn non_finite_inputs_do_not_poison_channel_hrtf() {
    let mut hrtf = ChannelHrtf::new(48_000);
    hrtf.update(f32::NAN, f32::INFINITY);
    let (l, r) = hrtf.process(f32::NAN);
    assert!(l.is_finite() && r.is_finite());
    let (l2, r2) = hrtf.process(0.25);
    assert!(l2.is_finite() && r2.is_finite());
}
