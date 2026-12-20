use std::path::{Path, PathBuf};

pub(crate) const SIM_TICKS_PER_SECOND: u32 = 30;
pub(crate) const CAPTURE_AUDIO_RATE: u32 = 48_000;
pub(crate) const AUDIO_FRAMES_PER_TICK: usize =
    (CAPTURE_AUDIO_RATE / SIM_TICKS_PER_SECOND) as usize;
pub(crate) const AUDIO_SAMPLES_PER_TICK: usize = AUDIO_FRAMES_PER_TICK * 2;
pub(crate) const AUDIO_PREROLL_TICKS: u32 = 150;
pub(crate) const CAPTURE_AUDIO_SEED: u32 = 0x1234_5678;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureRange {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl CaptureRange {
    pub(crate) fn tick_count(self) -> u32 {
        self.end - self.start + 1
    }
}

pub(crate) fn parse_capture_range(text: &str) -> Result<CaptureRange, String> {
    let (start_s, end_s) = text
        .split_once(':')
        .ok_or_else(|| format!("invalid --capture-range '{text}': expected START:END"))?;
    let start: u32 = start_s
        .parse()
        .map_err(|e| format!("invalid --capture-range start '{start_s}': {e}"))?;
    let end: u32 = end_s
        .parse()
        .map_err(|e| format!("invalid --capture-range end '{end_s}': {e}"))?;
    if start > end {
        return Err(format!(
            "invalid --capture-range '{text}': START ({start}) must be <= END ({end})"
        ));
    }
    Ok(CaptureRange { start, end })
}

pub(crate) fn parse_capture_fps(text: &str) -> Result<u32, String> {
    let fps: u32 = text
        .parse()
        .map_err(|e| format!("invalid --capture-fps '{text}': {e}"))?;
    if fps == 0 || !fps.is_multiple_of(SIM_TICKS_PER_SECOND) {
        return Err(format!(
            "invalid --capture-fps '{text}': must be a positive multiple of {SIM_TICKS_PER_SECOND}"
        ));
    }
    Ok(fps)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaptureSpec {
    pub(crate) range: CaptureRange,
    pub(crate) fps: u32,
    pub(crate) output: PathBuf,
    pub(crate) audio_output: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SubTickFrame {
    pub(crate) sim_tick: u32,
    pub(crate) sub_index: u32,
    pub(crate) frame_index: u64,
    pub(crate) render_fraction: f32,
    pub(crate) wall_seconds: f64,
    pub(crate) dt_seconds: f32,
}

impl SubTickFrame {
    pub(crate) fn fog_seconds(self, fog_time_override: Option<f32>, fps: u32) -> f32 {
        match fog_time_override {
            Some(base) => base + (self.frame_index as f64 / f64::from(fps)) as f32,
            None => self.wall_seconds as f32,
        }
    }
}

impl CaptureSpec {
    pub(crate) fn sub_steps(&self) -> u32 {
        self.fps / SIM_TICKS_PER_SECOND
    }

    pub(crate) fn total_frames(&self) -> u64 {
        u64::from(self.range.tick_count()) * u64::from(self.sub_steps())
    }

    pub(crate) fn audio_preroll_start(&self) -> u32 {
        self.range.start.saturating_sub(AUDIO_PREROLL_TICKS)
    }

    pub(crate) fn frames_for_tick(&self, sim_tick: u32) -> impl Iterator<Item = SubTickFrame> {
        let sub_steps = self.sub_steps();
        let fps = self.fps;
        let tick_offset = u64::from(sim_tick.saturating_sub(self.range.start));
        let dt_seconds = 1.0 / fps as f32;
        (0..sub_steps).map(move |sub_index| {
            let frame_index = tick_offset * u64::from(sub_steps) + u64::from(sub_index);
            let render_fraction = sub_index as f32 / sub_steps as f32;
            let wall_seconds = f64::from(sim_tick) / f64::from(SIM_TICKS_PER_SECOND)
                + f64::from(sub_index) / f64::from(fps);
            SubTickFrame {
                sim_tick,
                sub_index,
                frame_index,
                render_fraction,
                wall_seconds,
                dt_seconds,
            }
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct FfmpegPipe {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    expected_bytes: usize,
    frames_written: u64,
    output: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl FfmpegPipe {
    pub(crate) fn spawn(width: u32, height: u32, fps: u32, output: &Path) -> anyhow::Result<Self> {
        use std::process::{Command, Stdio};

        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let size = format!("{width}x{height}");
        let rate = fps.to_string();
        let mut child = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &size,
                "-r",
                &rate,
                "-i",
                "-",
                "-c:v",
                "libx264",
                "-crf",
                "12",
                "-preset",
                "fast",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("failed to spawn ffmpeg: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("ffmpeg stdin was not piped"))?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            expected_bytes: (width as usize) * (height as usize) * 4,
            frames_written: 0,
            output: output.to_path_buf(),
        })
    }

    pub(crate) fn write_frame(&mut self, rgba: &[u8]) -> anyhow::Result<()> {
        use std::io::Write;

        anyhow::ensure!(
            rgba.len() == self.expected_bytes,
            "video frame size mismatch: got {} bytes, expected {}",
            rgba.len(),
            self.expected_bytes
        );
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("ffmpeg stdin already closed"))?;
        stdin.write_all(rgba).map_err(|e| {
            anyhow::anyhow!(
                "failed writing frame {} to ffmpeg: {e}",
                self.frames_written
            )
        })?;
        self.frames_written += 1;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> anyhow::Result<u64> {
        use std::io::Write;

        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.flush();
        }
        let out = self
            .child
            .wait_with_output()
            .map_err(|e| anyhow::anyhow!("failed waiting for ffmpeg: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!(
                "ffmpeg exited with {} while writing {}: {}",
                out.status,
                self.output.display(),
                stderr.trim()
            );
        }
        Ok(self.frames_written)
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct FfmpegPipe;

#[cfg(target_arch = "wasm32")]
impl FfmpegPipe {
    pub(crate) fn spawn(
        _width: u32,
        _height: u32,
        _fps: u32,
        _output: &Path,
    ) -> anyhow::Result<Self> {
        anyhow::bail!("headless video capture is not supported on wasm32")
    }

    pub(crate) fn write_frame(&mut self, _rgba: &[u8]) -> anyhow::Result<()> {
        unreachable!()
    }

    pub(crate) fn finish(self) -> anyhow::Result<u64> {
        unreachable!()
    }
}

fn wav_header(sample_rate: u32, data_bytes: u32) -> [u8; 44] {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let byte_rate: u32 = sample_rate * u32::from(block_align);
    let riff_size: u32 = 36u32.saturating_add(data_bytes);

    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes());
    hdr[22..24].copy_from_slice(&channels.to_le_bytes());
    hdr[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&bits_per_sample.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    hdr
}

fn f32_to_pcm16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

pub(crate) struct WavWriter {
    writer: std::io::BufWriter<std::fs::File>,
    sample_rate: u32,
    data_bytes: u64,
    pcm_scratch: Vec<u8>,
}

impl WavWriter {
    pub(crate) fn create(path: &Path, sample_rate: u32) -> anyhow::Result<Self> {
        use std::io::Write;

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::File::create(path)?;
        let mut writer = std::io::BufWriter::new(file);
        writer.write_all(&wav_header(sample_rate, 0))?;
        Ok(Self {
            writer,
            sample_rate,
            data_bytes: 0,
            pcm_scratch: Vec::new(),
        })
    }

    pub(crate) fn write_f32_samples(&mut self, interleaved_stereo: &[f32]) -> anyhow::Result<()> {
        use std::io::Write;

        anyhow::ensure!(
            interleaved_stereo.len().is_multiple_of(2),
            "stereo WAV expects an even number of interleaved samples, got {}",
            interleaved_stereo.len()
        );
        self.pcm_scratch.clear();
        self.pcm_scratch.reserve(interleaved_stereo.len() * 2);
        for &sample in interleaved_stereo {
            self.pcm_scratch
                .extend_from_slice(&f32_to_pcm16(sample).to_le_bytes());
        }
        self.writer.write_all(&self.pcm_scratch)?;
        self.data_bytes += self.pcm_scratch.len() as u64;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> anyhow::Result<u64> {
        use std::io::{Seek, SeekFrom, Write};

        anyhow::ensure!(
            self.data_bytes <= u64::from(u32::MAX - 36),
            "WAV payload exceeds 4 GiB RIFF limit ({} bytes)",
            self.data_bytes
        );
        self.writer.flush()?;
        let mut file = self.writer.into_inner()?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&wav_header(self.sample_rate, self.data_bytes as u32))?;
        file.flush()?;
        Ok(self.data_bytes / 4)
    }
}

pub(crate) fn write_stereo_wav(
    path: &Path,
    sample_rate: u32,
    interleaved_stereo: &[f32],
) -> anyhow::Result<u64> {
    let mut writer = WavWriter::create(path, sample_rate)?;
    writer.write_f32_samples(interleaved_stereo)?;
    writer.finish()
}

pub(crate) fn sound_buffer_to_stereo_f32(buf: &mandrake_audio::SoundBuffer) -> Vec<f32> {
    let frames = buf.frame_count();
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let (l, r) = buf.get_frame(i);
        out.push(l);
        out.push(r);
    }
    out
}

fn decode_sound_tag_to_stereo(
    tag: &mandrake_tag::SoundTag,
    permutation: usize,
) -> anyhow::Result<Vec<f32>> {
    let pcm = tag.decode_permutation(permutation).ok_or_else(|| {
        anyhow::anyhow!("sound tag permutation {permutation} could not be decoded")
    })?;
    let buf = mandrake_audio::SoundBuffer::from_pcm16_interleaved(
        pcm.channels,
        pcm.sample_rate,
        pcm.samples,
    )
    .ok_or_else(|| anyhow::anyhow!("sound tag permutation {permutation} produced invalid PCM"))?;
    let resampled = mandrake_audio::resample_buffer(&buf, CAPTURE_AUDIO_RATE);
    Ok(sound_buffer_to_stereo_f32(&resampled))
}

fn myth2_game_dir_from_archive(archive: &Path) -> PathBuf {
    match archive.parent().and_then(Path::parent) {
        Some(dir) if dir.as_os_str().is_empty() => PathBuf::from("."),
        Some(dir) => dir.to_path_buf(),
        None => mandrake_common::data_dirs::myth2_dir(),
    }
}

pub(crate) fn export_menu_music(args: &crate::args::Args, output: &Path) -> anyhow::Result<()> {
    use mandrake_common::FourCC;
    use mandrake_tag::tfl::Game;

    let (game, data_dir) = crate::tfl_game::chosen_game(args);
    let (game_label, track_id, index_used, stereo) = match game {
        Game::Myth2 => {
            let game_dir = myth2_game_dir_from_archive(&args.archive);
            let config = crate::interface_config::load(args.conf.as_deref(), true)
                .with_menu_art(args.menu_art.clone());
            let files = mandrake_tag::tag_files::engine_interface_tag_files_with_options(
                &game_dir,
                &[],
                config.menu_art.plugin_name(),
                args.metaserver_plugin.as_deref(),
            );
            let lookup = mandrake_tag::TagLookup::open(&files);
            let tracks = mandrake_session::catalog::MENU_MUSIC;
            let idx = args.music_index % tracks.len();
            let track = tracks[idx].tag;
            let raw = lookup.get(FourCC(*b"soun"), track).ok_or_else(|| {
                anyhow::anyhow!(
                    "Myth II menu music tag 'soun/{track}' not found in {}",
                    game_dir.display()
                )
            })?;
            let tag = mandrake_tag::SoundTag::from_bytes(&raw)
                .map_err(|e| anyhow::anyhow!("failed to parse Myth II sound '{track}': {e}"))?;
            let stereo = decode_sound_tag_to_stereo(&tag, 0)?;
            ("Myth II", track, idx, stereo)
        }
        Game::Tfl => {
            let dir = data_dir.unwrap_or_else(mandrake_common::data_dirs::tfl_dir);
            let archive = mandrake_tag::tag_files::open_tfl_tags(&dir).map_err(|e| {
                anyhow::anyhow!("failed to open TFL tags in {}: {e}", dir.display())
            })?;
            let track = mandrake_tag::tfl::menus::TFL_MAIN_MENU_MUSIC;
            let (version, raw) = mandrake_session::tfl::tfl_tag(&archive, b"soun", track)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "TFL menu music tag 'soun/{track}' not found in {}",
                        dir.display()
                    )
                })?;
            let tag = mandrake_tag::tfl::menus::tfl_menu_sound(track, version, &raw)
                .map_err(|e| anyhow::anyhow!("failed to parse TFL menu music '{track}': {e}"))?;
            let perm_count = tag.permutations.len().max(1);
            let idx = args.music_index % perm_count;
            let stereo = decode_sound_tag_to_stereo(&tag, idx)?;
            ("TFL", track, idx, stereo)
        }
        Game::Myth3 => {
            let dir = data_dir.unwrap_or_else(mandrake_common::data_dirs::myth3_dir);
            let tracks = crate::m3_audio::M3_MENU_MUSIC_TRACKS;
            let idx = args.music_index % tracks.len();
            let track = tracks[idx];
            let stereo = if let Some(mp3_path) = crate::m3_audio::resolve_m3_movie_mp3(&dir, track)
            {
                let buf = crate::m3_audio::decode_m3_mp3(&mp3_path, CAPTURE_AUDIO_RATE)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "failed to decode Myth III menu music MP3 {}",
                            mp3_path.display()
                        )
                    })?;
                sound_buffer_to_stereo_f32(&buf)
            } else {
                let archive = mandrake_tag::m3::open_m3_tags(&dir).map_err(|e| {
                    anyhow::anyhow!("failed to open Myth III tags in {}: {e}", dir.display())
                })?;
                let entry = archive
                    .find_tag_by_id(FourCC(*b"soun"), track)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Myth III menu music '{track}' not found in movies/ or tags of {}",
                            dir.display()
                        )
                    })?;
                let raw = archive.get_tag_data(entry)?;
                let tag = mandrake_tag::SoundTag::from_bytes(&raw).map_err(|e| {
                    anyhow::anyhow!("failed to parse Myth III sound '{track}': {e}")
                })?;
                decode_sound_tag_to_stereo(&tag, 0)?
            };
            ("Myth III", track, idx, stereo)
        }
    };

    let frames = write_stereo_wav(output, CAPTURE_AUDIO_RATE, &stereo)?;
    let duration_s = frames as f64 / f64::from(CAPTURE_AUDIO_RATE);
    tracing::info!(
        "{game_label} menu music export: track '{track_id}' (index {index_used}), {frames} frames ({duration_s:.2} s @ {CAPTURE_AUDIO_RATE} Hz stereo) -> {}",
        output.display()
    );
    eprintln!(
        "{game_label} menu music export: track '{track_id}' (index {index_used}), {frames} frames ({duration_s:.2} s @ {CAPTURE_AUDIO_RATE} Hz stereo) -> {}",
        output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::Args;
    use clap::Parser;

    #[test]
    fn parse_capture_range_accepts_valid_and_rejects_invalid() {
        assert_eq!(
            parse_capture_range("0:0").unwrap(),
            CaptureRange { start: 0, end: 0 }
        );
        assert_eq!(
            parse_capture_range("100:250").unwrap(),
            CaptureRange {
                start: 100,
                end: 250
            }
        );
        assert_eq!(
            CaptureRange {
                start: 100,
                end: 129
            }
            .tick_count(),
            30
        );
        assert!(parse_capture_range("250:100").is_err());
        assert!(parse_capture_range("100").is_err());
        assert!(parse_capture_range("100:").is_err());
        assert!(parse_capture_range(":100").is_err());
        assert!(parse_capture_range("-1:10").is_err());
        assert!(parse_capture_range("a:b").is_err());
    }

    #[test]
    fn parse_capture_fps_accepts_multiples_of_30() {
        assert_eq!(parse_capture_fps("30").unwrap(), 30);
        assert_eq!(parse_capture_fps("60").unwrap(), 60);
        assert_eq!(parse_capture_fps("120").unwrap(), 120);
        assert_eq!(parse_capture_fps("240").unwrap(), 240);
        assert!(parse_capture_fps("0").is_err());
        assert!(parse_capture_fps("24").is_err());
        assert!(parse_capture_fps("45").is_err());
        assert!(parse_capture_fps("61").is_err());
        assert!(parse_capture_fps("-30").is_err());
    }

    #[test]
    fn sub_tick_stepping_60fps_is_monotonic_and_smooth() {
        let spec = CaptureSpec {
            range: CaptureRange {
                start: 100,
                end: 102,
            },
            fps: 60,
            output: PathBuf::from("out.mp4"),
            audio_output: None,
        };
        assert_eq!(spec.sub_steps(), 2);
        assert_eq!(spec.total_frames(), 6);

        let frames: Vec<SubTickFrame> = (spec.range.start..=spec.range.end)
            .flat_map(|tick| spec.frames_for_tick(tick))
            .collect();
        assert_eq!(frames.len(), 6);

        let expected_fracs = [0.0, 0.5, 0.0, 0.5, 0.0, 0.5];
        for (i, (frame, &frac)) in frames.iter().zip(&expected_fracs).enumerate() {
            assert_eq!(frame.frame_index, i as u64);
            assert!((frame.render_fraction - frac).abs() < 1e-6);
            assert!((frame.dt_seconds - (1.0 / 60.0)).abs() < 1e-6);
            let expected_wall = 100.0 / 30.0 + (i as f64) / 60.0;
            assert!(
                (frame.wall_seconds - expected_wall).abs() < 1e-9,
                "frame {i}: got {}, expected {expected_wall}",
                frame.wall_seconds
            );
            let fog_override = frame.fog_seconds(Some(5.0), spec.fps);
            assert!((fog_override - (5.0 + i as f32 / 60.0)).abs() < 1e-5);
        }
    }

    #[test]
    fn sub_tick_stepping_30fps_and_120fps() {
        let spec30 = CaptureSpec {
            range: CaptureRange { start: 10, end: 11 },
            fps: 30,
            output: PathBuf::from("out.mp4"),
            audio_output: None,
        };
        let f30: Vec<_> = (10..=11).flat_map(|t| spec30.frames_for_tick(t)).collect();
        assert_eq!(f30.len(), 2);
        assert_eq!(f30[0].render_fraction, 0.0);
        assert_eq!(f30[1].render_fraction, 0.0);
        assert!((f30[1].wall_seconds - f30[0].wall_seconds - (1.0 / 30.0)).abs() < 1e-9);

        let spec120 = CaptureSpec {
            range: CaptureRange { start: 0, end: 0 },
            fps: 120,
            output: PathBuf::from("out.mp4"),
            audio_output: None,
        };
        let f120: Vec<_> = spec120.frames_for_tick(0).collect();
        assert_eq!(f120.len(), 4);
        assert_eq!(
            f120.iter().map(|f| f.render_fraction).collect::<Vec<_>>(),
            vec![0.0, 0.25, 0.5, 0.75]
        );
    }

    #[test]
    fn cli_args_parse_capture_flags_and_require_pair() {
        let ok = Args::try_parse_from([
            "mandrake",
            "--capture-range",
            "100:129",
            "--capture-video",
            "clip.mp4",
        ])
        .unwrap();
        assert_eq!(
            ok.capture_range,
            Some(CaptureRange {
                start: 100,
                end: 129
            })
        );
        assert_eq!(ok.capture_fps, 60);
        assert_eq!(ok.capture_video, Some(PathBuf::from("clip.mp4")));
        assert!(ok.is_headless());
        assert!(!crate::args::wants_menu(&ok));

        let custom_fps = Args::try_parse_from([
            "mandrake",
            "--capture-range",
            "10:20",
            "--capture-fps",
            "120",
            "--capture-video",
            "clip.mp4",
        ])
        .unwrap();
        assert_eq!(custom_fps.capture_fps, 120);

        assert!(Args::try_parse_from(["mandrake", "--capture-range", "10:20"]).is_err());
        assert!(Args::try_parse_from(["mandrake", "--capture-video", "clip.mp4"]).is_err());
        assert!(
            Args::try_parse_from([
                "mandrake",
                "--capture-range",
                "20:10",
                "--capture-video",
                "clip.mp4"
            ])
            .is_err()
        );
        assert!(
            Args::try_parse_from([
                "mandrake",
                "--capture-range",
                "10:20",
                "--capture-fps",
                "45",
                "--capture-video",
                "clip.mp4"
            ])
            .is_err()
        );
    }

    #[test]
    fn cli_args_parse_capture_audio_and_export_menu_music() {
        let with_audio = Args::try_parse_from([
            "mandrake",
            "--capture-range",
            "100:250",
            "--capture-video",
            "clip.mp4",
            "--capture-audio",
            "clip.wav",
        ])
        .unwrap();
        let spec = with_audio.capture_spec().unwrap();
        assert_eq!(spec.audio_output, Some(PathBuf::from("clip.wav")));
        assert_eq!(spec.audio_preroll_start(), 0);

        let late_spec = CaptureSpec {
            range: CaptureRange {
                start: 500,
                end: 600,
            },
            fps: 60,
            output: PathBuf::from("late.mp4"),
            audio_output: Some(PathBuf::from("late.wav")),
        };
        assert_eq!(late_spec.audio_preroll_start(), 350);

        assert!(Args::try_parse_from(["mandrake", "--capture-audio", "clip.wav"]).is_err());

        let export_default =
            Args::try_parse_from(["mandrake", "--export-menu-music", "theme.wav"]).unwrap();
        assert_eq!(
            export_default.export_menu_music,
            Some(PathBuf::from("theme.wav"))
        );
        assert_eq!(export_default.music_index, 0);
        assert!(export_default.is_headless());
        assert!(!crate::args::wants_menu(&export_default));

        let export_indexed = Args::try_parse_from([
            "mandrake",
            "--game",
            "myth3",
            "--export-menu-music",
            "m3_theme.wav",
            "--music-index",
            "2",
        ])
        .unwrap();
        assert_eq!(
            export_indexed.export_menu_music,
            Some(PathBuf::from("m3_theme.wav"))
        );
        assert_eq!(export_indexed.music_index, 2);
        assert!(export_indexed.is_headless());
        assert!(!crate::args::wants_menu(&export_indexed));
    }

    #[test]
    fn wav_writer_produces_valid_header_clamps_samples_and_matches_streaming() {
        let base =
            std::env::temp_dir().join(format!("mandrake-wav-writer-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let one_shot = base.join("nested").join("one_shot.wav");
        let streamed = base.join("streamed.wav");

        let samples = [-1.5_f32, 1.5, -1.0, 1.0, 0.0, 0.5, f32::NAN, f32::INFINITY];
        let frames_written = write_stereo_wav(&one_shot, CAPTURE_AUDIO_RATE, &samples).unwrap();
        assert_eq!(frames_written, 4);

        let bytes = std::fs::read(&one_shot).unwrap();
        let expected_data_bytes = (samples.len() * 2) as u32;
        assert_eq!(bytes.len(), 44 + expected_data_bytes as usize);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            36 + expected_data_bytes
        );
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 2);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            CAPTURE_AUDIO_RATE
        );
        assert_eq!(
            u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
            CAPTURE_AUDIO_RATE * 4
        );
        assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
            expected_data_bytes
        );

        let decoded: Vec<i16> = bytes[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i16::from_le_bytes(pair))
            .collect();
        assert_eq!(decoded, vec![-32767, 32767, -32767, 32767, 0, 16384, 0, 0]);

        let mut writer = WavWriter::create(&streamed, CAPTURE_AUDIO_RATE).unwrap();
        writer.write_f32_samples(&samples[0..4]).unwrap();
        writer.write_f32_samples(&samples[4..8]).unwrap();
        assert!(writer.write_f32_samples(&[0.0]).is_err());
        let streamed_frames = writer.finish().unwrap();
        assert_eq!(streamed_frames, 4);
        assert_eq!(std::fs::read(&streamed).unwrap(), bytes);

        let _ = std::fs::remove_dir_all(&base);
    }
}
