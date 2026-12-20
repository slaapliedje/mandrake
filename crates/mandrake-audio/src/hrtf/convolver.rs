use std::sync::Arc;

use crate::device3d::{Listener3d, relative_angles};

use super::kemar::KemarTable;
use super::{
    DEFAULT_SAMPLE_RATE, fade_len_for_rate, flush_state, project_rts_elevation,
    sanitize_sample_rate, slew_alpha,
};

#[inline]
fn dot_fir(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += ca[0] * cb[0];
        s1 += ca[1] * cb[1];
        s2 += ca[2] * cb[2];
        s3 += ca[3] * cb[3];
    }
    let mut tail = 0.0_f32;
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        tail += x * y;
    }
    (s0 + s1) + (s2 + s3) + tail
}

#[inline]
fn read_fractional_doubled(ring: &[f32], write_idx: usize, half_len: usize, delay: f32) -> f32 {
    let clamped = delay.clamp(0.0, (half_len - 2) as f32);
    let int_delay = clamped.floor() as usize;
    let frac = clamped - int_delay as f32;
    let idx = write_idx + half_len - int_delay;
    let s0 = ring[idx];
    let s1 = ring[idx - 1];
    s0 + (s1 - s0) * frac
}

/// Per-channel binaural HRTF FIR convolver and fractional-delay ITD state.
#[derive(Debug, Clone)]
pub struct ChannelHrtf {
    table: Arc<KemarTable>,
    sample_rate: u32,
    slew: f32,
    fade_len: usize,
    fade_pos: usize,
    hist: Vec<f32>,
    hist_len: usize,
    hist_mask: usize,
    hist_write: usize,
    delay_ring_l: Vec<f32>,
    delay_ring_r: Vec<f32>,
    delay_len: usize,
    delay_mask: usize,
    delay_write: usize,
    prev_l: Vec<f32>,
    prev_r: Vec<f32>,
    curr_l: Vec<f32>,
    curr_r: Vec<f32>,
    cur_delay_l: f32,
    cur_delay_r: f32,
    target_delay_l: f32,
    target_delay_r: f32,
    last_angles: Option<(f32, f32)>,
    initialized: bool,
    tail_remaining: usize,
}

impl Default for ChannelHrtf {
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE)
    }
}

impl ChannelHrtf {
    /// Create a new spatializer configured for `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        Self::with_table(KemarTable::for_sample_rate(sample_rate))
    }

    pub(crate) fn with_table(table: Arc<KemarTable>) -> Self {
        let sample_rate = table.sample_rate;
        let taps = table.taps;
        let hist_len = (taps + 4).next_power_of_two();
        let delay_len = (table.max_delay_samples.ceil() as usize + 4)
            .max(4)
            .next_power_of_two();
        let fade_len = fade_len_for_rate(sample_rate);
        let mut curr_l = vec![0.0_f32; taps];
        let mut curr_r = vec![0.0_f32; taps];
        let (target_delay_l, target_delay_r) =
            table.lookup_into(0.0, 0.0, &mut curr_l, &mut curr_r);
        let prev_l = curr_l.clone();
        let prev_r = curr_r.clone();
        Self {
            table,
            sample_rate,
            slew: slew_alpha(sample_rate),
            fade_len,
            fade_pos: fade_len,
            hist: vec![0.0_f32; hist_len * 2],
            hist_len,
            hist_mask: hist_len - 1,
            hist_write: 0,
            delay_ring_l: vec![0.0_f32; delay_len * 2],
            delay_ring_r: vec![0.0_f32; delay_len * 2],
            delay_len,
            delay_mask: delay_len - 1,
            delay_write: 0,
            prev_l,
            prev_r,
            curr_l,
            curr_r,
            cur_delay_l: target_delay_l,
            cur_delay_r: target_delay_r,
            target_delay_l,
            target_delay_r,
            last_angles: None,
            initialized: false,
            tail_remaining: 0,
        }
    }

    /// Configured device sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Update the device sample rate, resetting delay and filter state if it changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sanitized = sanitize_sample_rate(sample_rate);
        if self.sample_rate != sanitized {
            self.set_table(KemarTable::for_sample_rate(sanitized));
        }
    }

    pub(crate) fn set_table(&mut self, table: Arc<KemarTable>) {
        if Arc::ptr_eq(&self.table, &table) {
            return;
        }
        let sample_rate = table.sample_rate;
        let taps = table.taps;
        let hist_len = (taps + 4).next_power_of_two();
        let delay_len = (table.max_delay_samples.ceil() as usize + 4)
            .max(4)
            .next_power_of_two();
        self.table = table;
        self.sample_rate = sample_rate;
        self.slew = slew_alpha(sample_rate);
        self.fade_len = fade_len_for_rate(sample_rate);
        self.hist_len = hist_len;
        self.hist_mask = hist_len - 1;
        self.hist.resize(hist_len * 2, 0.0);
        self.delay_len = delay_len;
        self.delay_mask = delay_len - 1;
        self.delay_ring_l.resize(delay_len * 2, 0.0);
        self.delay_ring_r.resize(delay_len * 2, 0.0);
        self.prev_l.resize(taps, 0.0);
        self.prev_r.resize(taps, 0.0);
        self.curr_l.resize(taps, 0.0);
        self.curr_r.resize(taps, 0.0);
        let (dl, dr) = self
            .table
            .lookup_into(0.0, 0.0, &mut self.curr_l, &mut self.curr_r);
        self.prev_l.copy_from_slice(&self.curr_l);
        self.prev_r.copy_from_slice(&self.curr_r);
        self.target_delay_l = dl;
        self.target_delay_r = dr;
        self.cur_delay_l = dl;
        self.cur_delay_r = dr;
        self.reset();
    }

    #[cfg(test)]
    pub(crate) fn table_arc(&self) -> &Arc<KemarTable> {
        &self.table
    }

    /// Clear delay memory, filter state, and active tail so no audio bleeds into the next sound.
    pub fn reset(&mut self) {
        self.hist.fill(0.0);
        self.hist_write = 0;
        self.delay_ring_l.fill(0.0);
        self.delay_ring_r.fill(0.0);
        self.delay_write = 0;
        self.fade_pos = self.fade_len;
        self.last_angles = None;
        self.initialized = false;
        self.tail_remaining = 0;
    }

    /// Set target HRTF parameters from relative `(azimuth, elevation)` in radians.
    pub fn update(&mut self, azimuth: f32, elevation: f32) {
        let (az, el) = if azimuth.is_finite() && elevation.is_finite() {
            (azimuth, elevation)
        } else {
            (0.0, 0.0)
        };
        if let Some((prev_az, prev_el)) = self.last_angles
            && (az - prev_az).abs() < 1e-5
            && (el - prev_el).abs() < 1e-5
        {
            return;
        }
        self.last_angles = Some((az, el));

        if self.initialized {
            if self.fade_pos < self.fade_len {
                let w = self.fade_pos as f32 / self.fade_len as f32;
                for (p, &c) in self.prev_l.iter_mut().zip(&self.curr_l) {
                    *p += (c - *p) * w;
                }
                for (p, &c) in self.prev_r.iter_mut().zip(&self.curr_r) {
                    *p += (c - *p) * w;
                }
            } else {
                self.prev_l.copy_from_slice(&self.curr_l);
                self.prev_r.copy_from_slice(&self.curr_r);
            }
            self.fade_pos = 0;
        }

        let (dl, dr) = self
            .table
            .lookup_into(az, el, &mut self.curr_l, &mut self.curr_r);
        self.target_delay_l = dl;
        self.target_delay_r = dr;
    }

    /// Set target HRTF parameters for a source at `position` heard by `listener`.
    pub fn update_for_listener(&mut self, listener: &Listener3d, position: [f32; 3]) {
        let (azimuth, elevation) = relative_angles(listener, position);
        self.update(azimuth, project_rts_elevation(elevation));
    }

    /// Whether unread contralateral ITD delay or filter tail samples remain after input stops.
    pub fn has_tail(&self) -> bool {
        self.tail_remaining > 0
    }

    /// Process one mono input sample into a binaural `(left, right)` stereo pair.
    pub fn process(&mut self, mono: f32) -> (f32, f32) {
        let out = self.process_inner(mono);
        let max_delay = self
            .cur_delay_l
            .max(self.cur_delay_r)
            .max(self.target_delay_l)
            .max(self.target_delay_r);
        self.tail_remaining = self.table.taps + (max_delay.ceil() as usize) + 2;
        out
    }

    /// Drain one sample of post-input delay/filter tail, returning `None` once drained.
    pub fn process_tail(&mut self) -> Option<(f32, f32)> {
        if self.tail_remaining == 0 {
            return None;
        }
        let out = self.process_inner(0.0);
        self.tail_remaining -= 1;
        if self.tail_remaining == 0 {
            self.reset();
        }
        Some(out)
    }

    #[inline]
    fn process_inner(&mut self, mono: f32) -> (f32, f32) {
        let x = if mono.is_finite() {
            flush_state(mono)
        } else {
            0.0
        };
        if !self.initialized {
            // Snap on the very first active sample so attacks do not chirp from centre.
            self.prev_l.copy_from_slice(&self.curr_l);
            self.prev_r.copy_from_slice(&self.curr_r);
            self.cur_delay_l = self.target_delay_l;
            self.cur_delay_r = self.target_delay_r;
            self.fade_pos = self.fade_len;
            self.initialized = true;
        } else {
            self.cur_delay_l += (self.target_delay_l - self.cur_delay_l) * self.slew;
            self.cur_delay_r += (self.target_delay_r - self.cur_delay_r) * self.slew;
        }

        let hw = self.hist_write;
        self.hist[hw] = x;
        self.hist[hw + self.hist_len] = x;
        let taps = self.table.taps;
        let end = hw + self.hist_len + 1;
        let window = &self.hist[end - taps..end];
        self.hist_write = (hw + 1) & self.hist_mask;

        let (yl, yr) = if self.fade_pos < self.fade_len {
            let w = self.fade_pos as f32 / self.fade_len as f32;
            let yl0 = dot_fir(window, &self.prev_l);
            let yl1 = dot_fir(window, &self.curr_l);
            let yr0 = dot_fir(window, &self.prev_r);
            let yr1 = dot_fir(window, &self.curr_r);
            self.fade_pos += 1;
            (yl0 + (yl1 - yl0) * w, yr0 + (yr1 - yr0) * w)
        } else {
            (dot_fir(window, &self.curr_l), dot_fir(window, &self.curr_r))
        };

        let dw = self.delay_write;
        self.delay_ring_l[dw] = flush_state(yl);
        self.delay_ring_l[dw + self.delay_len] = self.delay_ring_l[dw];
        self.delay_ring_r[dw] = flush_state(yr);
        self.delay_ring_r[dw + self.delay_len] = self.delay_ring_r[dw];

        let out_l =
            read_fractional_doubled(&self.delay_ring_l, dw, self.delay_len, self.cur_delay_l);
        let out_r =
            read_fractional_doubled(&self.delay_ring_r, dw, self.delay_len, self.cur_delay_r);
        self.delay_write = (dw + 1) & self.delay_mask;
        (flush_state(out_l), flush_state(out_r))
    }
}
