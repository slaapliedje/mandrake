use std::f64::consts::PI as F64_PI;
use std::sync::{Arc, OnceLock};

use super::{MAX_KEMAR_EL_DEG, MIN_KEMAR_EL_DEG, sanitize_sample_rate};

pub(super) static KEMAR_COMPACT_BIN: &[u8] = include_bytes!("../../data/kemar_compact.bin");

const MAGIC: &[u8; 4] = b"MKHR";
const FORMAT_VERSION: u16 = 1;
const BASE_SAMPLE_RATE: u32 = 44_100;
const EXPECTED_ELEV_COUNT: usize = 14;
const EXPECTED_TOTAL_POSITIONS: usize = 368;
const HEADER_BYTES: usize = 28;
const RING_DESC_BYTES: usize = 8;

fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash = 0x811C_9DC5_u32;
    for &b in data {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[derive(Debug, Clone, Copy)]
pub(super) struct KemarRing {
    pub(super) full_az_count: usize,
    pub(super) stored_az_count: usize,
    pub(super) first_pos_index: usize,
}

#[derive(Debug)]
pub(super) struct KemarRaw {
    pub(super) sample_rate: u32,
    pub(super) taps: usize,
    pub(super) rings: Vec<KemarRing>,
    pub(super) itd_samples: Vec<f32>,
    pub(super) ipsi_taps: Vec<f32>,
    pub(super) contra_taps: Vec<f32>,
}

impl KemarRaw {
    pub(super) fn get() -> &'static Self {
        static RAW: OnceLock<KemarRaw> = OnceLock::new();
        RAW.get_or_init(|| Self::parse(KEMAR_COMPACT_BIN))
    }

    fn parse(bytes: &[u8]) -> Self {
        assert!(
            bytes.len() >= HEADER_BYTES,
            "kemar_compact.bin truncated header"
        );
        assert_eq!(&bytes[0..4], MAGIC, "kemar_compact.bin invalid magic");
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        assert_eq!(
            version, FORMAT_VERSION,
            "unsupported kemar_compact.bin version"
        );
        let sample_rate = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        assert_eq!(sample_rate, BASE_SAMPLE_RATE, "unexpected KEMAR base rate");
        let taps = u16::from_le_bytes([bytes[12], bytes[13]]) as usize;
        let elev_count = u16::from_le_bytes([bytes[14], bytes[15]]) as usize;
        let total_positions = u16::from_le_bytes([bytes[16], bytes[17]]) as usize;
        let tap_scale = f32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let expected_checksum = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);

        assert!(taps > 0, "KEMAR tap count must be non-zero");
        assert_eq!(elev_count, EXPECTED_ELEV_COUNT);
        assert_eq!(total_positions, EXPECTED_TOTAL_POSITIONS);
        assert!(tap_scale.is_finite() && tap_scale > 0.0);

        let payload = &bytes[HEADER_BYTES..];
        let entry_bytes = 2 + 2 * taps * 2;
        let expected_payload = elev_count * RING_DESC_BYTES + total_positions * entry_bytes;
        assert_eq!(
            payload.len(),
            expected_payload,
            "kemar_compact.bin length mismatch"
        );
        assert_eq!(
            fnv1a_32(payload),
            expected_checksum,
            "kemar_compact.bin checksum mismatch"
        );

        let mut offset = 0usize;
        let mut rings = Vec::with_capacity(elev_count);
        for i in 0..elev_count {
            let elev_deg = i16::from_le_bytes([payload[offset], payload[offset + 1]]);
            assert_eq!(
                elev_deg,
                -40 + (i as i16) * 10,
                "unexpected KEMAR ring elevation"
            );
            let full_az_count =
                u16::from_le_bytes([payload[offset + 2], payload[offset + 3]]) as usize;
            let stored_az_count =
                u16::from_le_bytes([payload[offset + 4], payload[offset + 5]]) as usize;
            let first_pos_index =
                u16::from_le_bytes([payload[offset + 6], payload[offset + 7]]) as usize;
            assert!(full_az_count > 0 && stored_az_count > 0);
            assert!(first_pos_index + stored_az_count <= total_positions);
            rings.push(KemarRing {
                full_az_count,
                stored_az_count,
                first_pos_index,
            });
            offset += RING_DESC_BYTES;
        }

        let mut itd_samples = Vec::with_capacity(total_positions);
        let mut ipsi_taps = Vec::with_capacity(total_positions * taps);
        let mut contra_taps = Vec::with_capacity(total_positions * taps);

        for _ in 0..total_positions {
            let itd_q8 = u16::from_le_bytes([payload[offset], payload[offset + 1]]);
            itd_samples.push(f32::from(itd_q8) / 256.0);
            offset += 2;
            for _ in 0..taps {
                let s = i16::from_le_bytes([payload[offset], payload[offset + 1]]);
                ipsi_taps.push(f32::from(s) * tap_scale);
                offset += 2;
            }
            for _ in 0..taps {
                let s = i16::from_le_bytes([payload[offset], payload[offset + 1]]);
                contra_taps.push(f32::from(s) * tap_scale);
                offset += 2;
            }
        }

        Self {
            sample_rate,
            taps,
            rings,
            itd_samples,
            ipsi_taps,
            contra_taps,
        }
    }
}

/// Resampled KEMAR HRIR lookup table shared across all channels at a given sample rate.
#[derive(Debug)]
pub(crate) struct KemarTable {
    pub(super) sample_rate: u32,
    pub(super) taps: usize,
    pub(super) max_delay_samples: f32,
    rings: Vec<KemarRing>,
    itd_samples: Vec<f32>,
    ipsi_rev: Vec<f32>,
    contra_rev: Vec<f32>,
}

impl KemarTable {
    pub(crate) fn for_sample_rate(sample_rate: u32) -> Arc<Self> {
        let rate = sanitize_sample_rate(sample_rate);
        if rate == 44_100 {
            static TABLE_44K: OnceLock<Arc<KemarTable>> = OnceLock::new();
            return Arc::clone(TABLE_44K.get_or_init(|| Arc::new(Self::build(44_100))));
        }
        if rate == 48_000 {
            static TABLE_48K: OnceLock<Arc<KemarTable>> = OnceLock::new();
            return Arc::clone(TABLE_48K.get_or_init(|| Arc::new(Self::build(48_000))));
        }
        Arc::new(Self::build(rate))
    }

    fn build(sample_rate: u32) -> Self {
        let raw = KemarRaw::get();
        let total_positions = raw.itd_samples.len();

        if sample_rate == raw.sample_rate {
            let taps = raw.taps;
            let mut ipsi_rev = Vec::with_capacity(total_positions * taps);
            let mut contra_rev = Vec::with_capacity(total_positions * taps);
            for pos in 0..total_positions {
                let base = pos * taps;
                ipsi_rev.extend(raw.ipsi_taps[base..base + taps].iter().rev().copied());
                contra_rev.extend(raw.contra_taps[base..base + taps].iter().rev().copied());
            }
            let max_delay_samples = raw.itd_samples.iter().copied().fold(0.0_f32, f32::max);
            return Self {
                sample_rate,
                taps,
                max_delay_samples,
                rings: raw.rings.clone(),
                itd_samples: raw.itd_samples.clone(),
                ipsi_rev,
                contra_rev,
            };
        }

        let ratio = f64::from(sample_rate) / f64::from(raw.sample_rate);
        let cutoff = ratio.min(1.0) * 0.90;
        let half_lobes = 8.0 / ratio.min(1.0);
        // 4 input samples (~0.09 ms) pre-delay applied identically to both ears preserves the
        // causal onset's sinc pre-ringing during resampling while leaving ITD unchanged.
        let pre_in = 4.0_f64;
        let taps = (((raw.taps as f64 + pre_in) * ratio).ceil() as usize).clamp(16, 1024);

        let mut rows: Vec<(usize, Vec<f32>)> = Vec::with_capacity(taps);
        for m in 0..taps {
            let t = (m as f64) / ratio - pre_in;
            let k0 = ((t - half_lobes).floor().max(0.0)) as usize;
            let k1 = ((t + half_lobes).ceil() as isize).clamp(-1, (raw.taps - 1) as isize);
            let mut weights = Vec::new();
            if k1 >= k0 as isize {
                let k1 = k1 as usize;
                weights.reserve(k1 - k0 + 1);
                for k in k0..=k1 {
                    let d = t - k as f64;
                    let x = d * cutoff;
                    let sinc = if x.abs() < 1e-9 {
                        1.0
                    } else {
                        (F64_PI * x).sin() / (F64_PI * x)
                    };
                    let u = d / half_lobes;
                    let win = if u.abs() < 1.0 {
                        0.42 + 0.5 * (F64_PI * u).cos() + 0.08 * (2.0 * F64_PI * u).cos()
                    } else {
                        0.0
                    };
                    weights.push(((cutoff * sinc * win) / ratio) as f32);
                }
            }
            rows.push((k0, weights));
        }

        let mut ipsi_rev = vec![0.0_f32; total_positions * taps];
        let mut contra_rev = vec![0.0_f32; total_positions * taps];
        let mut itd_samples = Vec::with_capacity(total_positions);
        let mut max_delay_samples = 0.0_f32;

        for pos in 0..total_positions {
            let itd = raw.itd_samples[pos] * ratio as f32;
            max_delay_samples = max_delay_samples.max(itd);
            itd_samples.push(itd);

            let src_base = pos * raw.taps;
            let dst_base = pos * taps;
            let src_i = &raw.ipsi_taps[src_base..src_base + raw.taps];
            let src_c = &raw.contra_taps[src_base..src_base + raw.taps];

            for (m, (k0, weights)) in rows.iter().enumerate() {
                let rev_idx = dst_base + (taps - 1 - m);
                let mut si = 0.0_f32;
                let mut sc = 0.0_f32;
                for (offset, &w) in weights.iter().enumerate() {
                    let k = k0 + offset;
                    si += src_i[k] * w;
                    sc += src_c[k] * w;
                }
                ipsi_rev[rev_idx] = si;
                contra_rev[rev_idx] = sc;
            }
        }

        Self {
            sample_rate,
            taps,
            max_delay_samples,
            rings: raw.rings.clone(),
            itd_samples,
            ipsi_rev,
            contra_rev,
        }
    }

    #[cfg(test)]
    pub(crate) fn taps(&self) -> usize {
        self.taps
    }

    fn add_entry(
        &self,
        ring_idx: usize,
        full_idx: usize,
        weight: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
        signed_itd: &mut f32,
    ) {
        let ring = self.rings[ring_idx];
        let n = ring.full_az_count;
        let half = n / 2;
        if full_idx == 0 || (n.is_multiple_of(2) && full_idx == half) {
            let pos = ring.first_pos_index + full_idx;
            let start = pos * self.taps;
            let ipsi = &self.ipsi_rev[start..start + self.taps];
            for ((dl, dr), &h) in out_l.iter_mut().zip(out_r.iter_mut()).zip(ipsi) {
                let v = h * weight;
                *dl += v;
                *dr += v;
            }
        } else if full_idx <= half {
            // Positive azimuth is counterclockwise (left ear is ipsilateral, right is delayed).
            let pos = ring.first_pos_index + full_idx;
            let start = pos * self.taps;
            let ipsi = &self.ipsi_rev[start..start + self.taps];
            let contra = &self.contra_rev[start..start + self.taps];
            for ((dl, dr), (&hi, &hc)) in out_l
                .iter_mut()
                .zip(out_r.iter_mut())
                .zip(ipsi.iter().zip(contra))
            {
                *dl += hi * weight;
                *dr += hc * weight;
            }
            *signed_itd += self.itd_samples[pos] * weight;
        } else {
            let mirror = n - full_idx;
            debug_assert!(mirror < ring.stored_az_count);
            let pos = ring.first_pos_index + mirror;
            let start = pos * self.taps;
            let ipsi = &self.ipsi_rev[start..start + self.taps];
            let contra = &self.contra_rev[start..start + self.taps];
            for ((dl, dr), (&hi, &hc)) in out_l
                .iter_mut()
                .zip(out_r.iter_mut())
                .zip(ipsi.iter().zip(contra))
            {
                *dl += hc * weight;
                *dr += hi * weight;
            }
            *signed_itd -= self.itd_samples[pos] * weight;
        }
    }

    fn add_ring(
        &self,
        ring_idx: usize,
        az_deg: f32,
        weight: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
        signed_itd: &mut f32,
    ) {
        let n = self.rings[ring_idx].full_az_count;
        if n == 1 {
            self.add_entry(ring_idx, 0, weight, out_l, out_r, signed_itd);
            return;
        }
        let u = az_deg * (n as f32 / 360.0);
        let floor_u = u.floor();
        let k0 = (floor_u as usize) % n;
        let k1 = (k0 + 1) % n;
        let frac = (u - floor_u).clamp(0.0, 1.0);
        if frac <= 1e-6 {
            self.add_entry(ring_idx, k0, weight, out_l, out_r, signed_itd);
        } else if frac >= 1.0 - 1e-6 {
            self.add_entry(ring_idx, k1, weight, out_l, out_r, signed_itd);
        } else {
            self.add_entry(
                ring_idx,
                k0,
                (1.0 - frac) * weight,
                out_l,
                out_r,
                signed_itd,
            );
            self.add_entry(ring_idx, k1, frac * weight, out_l, out_r, signed_itd);
        }
    }

    pub(super) fn lookup_into(
        &self,
        azimuth: f32,
        elevation: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> (f32, f32) {
        let (az, el) = if azimuth.is_finite() && elevation.is_finite() {
            (azimuth, elevation)
        } else {
            (0.0, 0.0)
        };
        let el_deg = el.to_degrees().clamp(MIN_KEMAR_EL_DEG, MAX_KEMAR_EL_DEG);
        let az_deg = az.to_degrees().rem_euclid(360.0);

        let el_pos = ((el_deg - MIN_KEMAR_EL_DEG) / 10.0).clamp(0.0, 13.0);
        let e0 = (el_pos.floor() as usize).min(13);
        let e1 = (e0 + 1).min(13);
        let et = (el_pos - e0 as f32).clamp(0.0, 1.0);

        out_l.fill(0.0);
        out_r.fill(0.0);
        let mut signed_itd = 0.0_f32;

        if et <= 1e-6 || e0 == e1 {
            self.add_ring(e0, az_deg, 1.0, out_l, out_r, &mut signed_itd);
        } else if et >= 1.0 - 1e-6 {
            self.add_ring(e1, az_deg, 1.0, out_l, out_r, &mut signed_itd);
        } else {
            self.add_ring(e0, az_deg, 1.0 - et, out_l, out_r, &mut signed_itd);
            self.add_ring(e1, az_deg, et, out_l, out_r, &mut signed_itd);
        }

        if signed_itd >= 0.0 {
            (0.0, signed_itd)
        } else {
            (-signed_itd, 0.0)
        }
    }
}
