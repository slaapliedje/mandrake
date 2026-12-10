//! Cutscenes on the V4: the game's Smacker films (`DATA/cutscenes/NAME.smk`, as the Windows CD
//! has them), decoded by `mandrake-smacker` on the film's clock, shown through a 256-entry RGB565
//! table in the middle of the screen, with the first sound track on an Arne voice. Any key or
//! click ends one, as in the client.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use m2soft::fast::Frame16;
use mandrake_audio::{AudioDevice, SoundBuffer};

use crate::arne::ArneDevice;
use crate::input::{BUTTON_DOWN, KEY_DOWN};
use crate::screen::Screen as Display;

/// The voice the film's sound plays on (the client's cutscene channel).
const CHANNEL: usize = 7;

/// How a cutscene went.
pub struct Played {
    pub frames: u32,
    pub shown: u32,
    pub skipped: bool,
    pub decode: Duration,
    pub convert: Duration,
}

/// The film for a cutscene `name` as the session gives it ("01.smk", "prologue").
pub fn path(data: &Path, name: &str) -> Option<PathBuf> {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let p = data
        .join("cutscenes")
        .join(format!("{}.smk", stem.to_ascii_lowercase()));
    p.is_file().then_some(p)
}

/// Plays the cutscene `name` on `display` (when there is one: without, it is decoded as fast as
/// it goes), drawing into `frames` in turn from `back`. None when there is no such film.
pub fn play(
    data: &Path,
    name: &str,
    mut display: Option<&mut Display>,
    frames: &mut [Frame16; 3],
    back: &mut usize,
    arne: Option<&ArneDevice>,
) -> Result<Option<Played>, String> {
    let Some(file) = path(data, name) else {
        return Ok(None);
    };
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let smk = mandrake_smacker::Smacker::open(&bytes).map_err(|e| format!("{name}: {e:?}"))?;
    let h = smk.header().clone();
    let doubled = h.y_doubled || h.y_interlaced;
    let (w, rows) = (h.width as usize, h.height as usize);
    let shown_rows = if doubled { rows * 2 } else { rows };
    for f in frames.iter_mut() {
        f.pixels_mut().fill(0);
    }
    let fw = frames[0].width as usize;
    let fh = frames[0].screen_height() as usize;
    let (left, top) = (fw.saturating_sub(w) / 2, fh.saturating_sub(shown_rows) / 2);
    let track = h.audio_tracks.first().map(|t| t.index);
    let mut dec = smk.decoder();
    let mut lut = [0u16; 256];
    let mut played = Played {
        frames: 0,
        shown: 0,
        skipped: false,
        decode: Duration::ZERO,
        convert: Duration::ZERO,
    };
    let frame_time = Duration::from_micros(u64::from(h.frame_micros.max(1)));
    let start = Instant::now();
    'film: loop {
        let t = Instant::now();
        let Some(frame) = dec.next_frame().map_err(|e| format!("{name}: {e:?}"))? else {
            break;
        };
        played.decode += t.elapsed();
        played.frames += 1;
        if let Some(a) = arne {
            for chunk in frame.audio.iter().filter(|c| Some(c.track) == track) {
                if let Some(buffer) = SoundBuffer::from_pcm16_interleaved(
                    u16::from(chunk.channels),
                    chunk.sample_rate,
                    chunk.samples.to_i16(),
                ) {
                    a.channel_queue_prepared(CHANNEL, Arc::new(buffer), 1.0);
                }
            }
        }
        if frame.palette_changed || frame.index == 0 {
            for (d, &[r, g, b]) in lut.iter_mut().zip(dec.palette()) {
                *d = (u16::from(r) >> 3) << 11 | (u16::from(g) >> 2) << 5 | u16::from(b) >> 3;
            }
        }
        // A frame already a whole frame late is decoded (each depends on the last) but not shown.
        let due = frame_time * frame.index;
        let late = start.elapsed() > due + frame_time;
        if !late {
            let t = Instant::now();
            *back = (*back + 1) % 3;
            let dst = frames[*back].pixels_mut();
            let n = w.min(fw - left);
            let reps = if doubled { 2 } else { 1 };
            for (y, src) in dec.pixels().chunks_exact(w).take(rows).enumerate() {
                let at = (top + y * reps) * fw + left;
                convert_row(&src[..n], &mut dst[at..at + n], &lut);
                if doubled {
                    dst.copy_within(at..at + n, at + fw);
                }
            }
            played.convert += t.elapsed();
            // Wait for the frame's time, keeping Arne's queue fed and watching for a skip.
            loop {
                if let Some(a) = arne {
                    a.channel_status(CHANNEL);
                }
                if let Some(d) = display.as_deref_mut() {
                    if d.poll() & 1 != 0 {
                        played.skipped = true;
                        break 'film;
                    }
                    while let Some(e) = d.event() {
                        if e.kind == KEY_DOWN || e.kind == BUTTON_DOWN {
                            played.skipped = true;
                            break 'film;
                        }
                    }
                } else {
                    break;
                }
                let now = start.elapsed();
                if now >= due {
                    break;
                }
                std::thread::sleep((due - now).min(Duration::from_millis(10)));
            }
            if let Some(d) = display.as_deref_mut() {
                d.present(&frames[*back]);
            }
            played.shown += 1;
        }
    }
    if let Some(a) = arne {
        if !played.skipped {
            // Let the sound queued past the last picture finish.
            let end = Instant::now() + Duration::from_secs(3);
            while a.channel_status(CHANNEL) != mandrake_audio::EngineChannelStatus::Idle
                && Instant::now() < end
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        a.channel_stop(CHANNEL);
    }
    Ok(Some(played))
}

/// One row of palette indices to RGB565, four pixels to a pair of long writes.
fn convert_row(src: &[u8], dst: &mut [u16], lut: &[u16; 256]) {
    let (s4, st) = src.as_chunks::<4>();
    let (d4, dt) = dst.as_chunks_mut::<4>();
    for (d, s) in d4.iter_mut().zip(s4) {
        *d = [
            lut[usize::from(s[0])],
            lut[usize::from(s[1])],
            lut[usize::from(s[2])],
            lut[usize::from(s[3])],
        ];
    }
    for (d, &s) in dt.iter_mut().zip(st) {
        *d = lut[usize::from(s)];
    }
}

/// Decodes a cutscene without showing it and prints an FNV-1a checksum of each frame's pixels,
/// palette and sound, then of the whole film.
pub fn hash(data: &Path, name: &str) -> Result<(), String> {
    let file = path(data, name).ok_or_else(|| format!("no film {name}"))?;
    let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let smk = mandrake_smacker::Smacker::open(&bytes).map_err(|e| format!("{name}: {e:?}"))?;
    let mut dec = smk.decoder();
    let fnv = |h: u32, b: &[u8]| {
        b.iter()
            .fold(h, |h, &x| (h ^ u32::from(x)).wrapping_mul(16_777_619))
    };
    let mut all = 2_166_136_261u32;
    while let Some(frame) = dec.next_frame().map_err(|e| format!("{name}: {e:?}"))? {
        let mut h = fnv(2_166_136_261, dec.pixels());
        h = fnv(h, dec.palette().as_flattened());
        for c in &frame.audio {
            for s in c.samples.to_i16() {
                h = fnv(h, &s.to_be_bytes());
            }
        }
        println!("frame {} {h:08x}", frame.index);
        all = fnv(all, &h.to_be_bytes());
    }
    println!("film {name} {all:08x}");
    Ok(())
}
