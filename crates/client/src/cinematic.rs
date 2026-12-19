//! Fullscreen `RoQ` cinematic playback controller (`code/client/cl_cin.c`).
//!
//! Wraps [`ioq3_cgame::cin::RoqDecoder`] for real-time 30 FPS video decoding,
//! synchronized 22050 Hz DPCM audio extraction (`S_RawSamples`), 4:3 aspect-preserving
//! letterboxing on widescreen viewports, and authentic `nextmap` chaining for startup
//! logos (`idlogo.RoQ` -> `intro.RoQ`) and the `ui.qvm` Cinematics menu.

use ioq3_cgame::cin::{
    CinStatus, LoopMode, ROQ_DEFAULT_FPS, RoqAudioChannels, RoqAudioFrame, RoqDecoder, RoqStep,
};
use ioq3_qcommon::pak::PakSet;

/// Startup logo played on launch (`CINEMATICS_LOGO` in `code/qcommon/q_shared.h`).
pub(crate) const STARTUP_LOGO_CINEMATIC: &str = "idlogo.RoQ";

/// First-run intro movie chained after [`STARTUP_LOGO_CINEMATIC`] (`CINEMATICS_INTRO`).
pub(crate) const STARTUP_INTRO_CINEMATIC: &str = "intro.RoQ";

/// Maximum video frames decoded in a single render tick to prevent spiral-of-death stalls
/// after a window move or hitch while still catching up smoothly.
const MAX_CATCHUP_FRAMES_PER_STEP: usize = 8;

/// Maximum metadata/audio chunks pumped while waiting for a video frame.
const MAX_CHUNKS_PER_VIDEO_FRAME: usize = 64;

/// Active playback status returned by [`CinematicPlayer::step`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CinematicStatus {
    /// Actively advancing video frames and audio chunks.
    Playing,
    /// Reached end-of-stream in [`LoopMode::HoldAtEnd`]; holds last frame until skipped.
    Holding,
    /// Reached end-of-stream in [`LoopMode::Once`] (or encountered a fatal decode error).
    Finished,
}

/// Output of a single [`CinematicPlayer::step`] update.
#[derive(Debug)]
pub(crate) struct CinematicStep {
    /// Current playback status after advancing to `now_ms`.
    pub status: CinematicStatus,
    /// Decoded PCM audio chunks to push into `ClientAudio::push_cinematic_audio`.
    pub audio_chunks: Vec<RoqAudioFrame>,
}

/// Live fullscreen `RoQ` cinematic playback state (`cinematic_t` in `cl_cin.c`).
#[derive(Debug)]
pub(crate) struct CinematicPlayer {
    name: String,
    decoder: RoqDecoder,
    start_time_ms: i32,
    frame_tick: u64,
    initial_audio: Vec<RoqAudioFrame>,
}

impl CinematicPlayer {
    /// Open a `RoQ` cinematic from `paks`, resolving `video/<name>` (with optional `.RoQ`
    /// extension) case-insensitively and pre-decoding the first video frame just like
    /// `CL_PlayCinematic_f` (`code/client/cl_cin.c:1610-1637`).
    pub(crate) fn open(
        paks: &PakSet,
        name: &str,
        mode: LoopMode,
        now_ms: i32,
    ) -> Result<Self, String> {
        let trimmed = name.trim().trim_matches('"');
        if trimmed.is_empty() {
            return Err("empty cinematic name".to_owned());
        }

        let candidates = resolve_cinematic_candidates(trimmed);
        let mut loaded: Option<(String, Vec<u8>)> = None;
        for candidate in &candidates {
            if let Ok(Some(bytes)) = paks.read_file(candidate) {
                loaded = Some((candidate.clone(), bytes));
                break;
            }
        }
        let Some((resolved_path, bytes)) = loaded else {
            return Err(format!("cinematic '{trimmed}' not found in pk3/basedir"));
        };

        let mut decoder = RoqDecoder::from_vec(bytes)
            .map_err(|err| format!("failed to open {resolved_path}: {err}"))?;
        decoder.set_loop_mode(mode);

        let mut initial_audio = Vec::new();
        for _ in 0..MAX_CHUNKS_PER_VIDEO_FRAME {
            match decoder.decode_next_frame() {
                Ok(Some(RoqStep::Audio(audio))) => initial_audio.push(audio),
                Ok(Some(RoqStep::Video(_) | RoqStep::Looped) | None) => break,
                Err(err) => {
                    return Err(format!(
                        "failed to decode first frame of {resolved_path}: {err}"
                    ));
                }
            }
        }

        Ok(Self {
            name: resolved_path,
            decoder,
            start_time_ms: now_ms,
            frame_tick: 1,
            initial_audio,
        })
    }

    /// Resolved VFS path of the active cinematic (e.g. `"video/idlogo.RoQ"`).
    #[must_use]
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Current `(width, height)` in pixels of the decoded video frame, if ready.
    #[must_use]
    pub(crate) fn dimensions(&self) -> Option<(u32, u32)> {
        self.decoder.dimensions()
    }

    /// Borrow the RGBA8888 pixel buffer of the current video frame, if ready.
    #[must_use]
    pub(crate) fn current_frame_rgba(&self) -> Option<&[u8]> {
        self.decoder.current_frame_rgba()
    }

    /// Monotonic frame counter incremented each time a new video frame is decoded.
    #[must_use]
    pub(crate) const fn frame_tick(&self) -> u64 {
        self.frame_tick
    }

    /// Nominal playback frame rate from the `RoQ` header (default 30 FPS).
    #[must_use]
    pub(crate) fn fps(&self) -> u32 {
        let raw = self.decoder.fps();
        if raw == 0 {
            u32::from(ROQ_DEFAULT_FPS)
        } else {
            u32::from(raw)
        }
    }

    /// Advance decoding to `now_ms` according to the stream's nominal FPS, returning any
    /// newly decoded PCM audio chunks and the updated [`CinematicStatus`].
    pub(crate) fn step(&mut self, now_ms: i32) -> CinematicStep {
        let mut audio_chunks = std::mem::take(&mut self.initial_audio);

        match self.decoder.status() {
            CinStatus::Eof => {
                return CinematicStep {
                    status: CinematicStatus::Finished,
                    audio_chunks,
                };
            }
            CinStatus::Idle => {
                return CinematicStep {
                    status: CinematicStatus::Holding,
                    audio_chunks,
                };
            }
            CinStatus::Play | CinStatus::Loop => {}
        }

        let elapsed_ms =
            u64::try_from(now_ms.saturating_sub(self.start_time_ms).max(0)).unwrap_or(0);
        let fps = u64::from(self.fps());
        let target_frames = 1_u64.saturating_add(elapsed_ms.saturating_mul(fps) / 1_000);

        let mut caught_up = 0_usize;
        while self.decoder.frames_decoded() < target_frames
            && caught_up < MAX_CATCHUP_FRAMES_PER_STEP
        {
            let mut decoded_video = false;
            for _ in 0..MAX_CHUNKS_PER_VIDEO_FRAME {
                match self.decoder.decode_next_frame() {
                    Ok(Some(RoqStep::Audio(audio))) => audio_chunks.push(audio),
                    Ok(Some(RoqStep::Video(_))) => {
                        self.frame_tick = self.frame_tick.saturating_add(1);
                        decoded_video = true;
                        break;
                    }
                    Ok(Some(RoqStep::Looped)) => {
                        self.start_time_ms = now_ms;
                        self.frame_tick = self.frame_tick.saturating_add(1);
                        return CinematicStep {
                            status: CinematicStatus::Playing,
                            audio_chunks,
                        };
                    }
                    Ok(None) => {
                        let status = if self.decoder.status() == CinStatus::Idle {
                            CinematicStatus::Holding
                        } else {
                            CinematicStatus::Finished
                        };
                        return CinematicStep {
                            status,
                            audio_chunks,
                        };
                    }
                    Err(_) => {
                        self.decoder.stop();
                        return CinematicStep {
                            status: CinematicStatus::Finished,
                            audio_chunks,
                        };
                    }
                }
            }
            if !decoded_video {
                break;
            }
            caught_up += 1;
        }

        let status = match self.decoder.status() {
            CinStatus::Eof => CinematicStatus::Finished,
            CinStatus::Idle => CinematicStatus::Holding,
            CinStatus::Play | CinStatus::Loop => CinematicStatus::Playing,
        };
        CinematicStep {
            status,
            audio_chunks,
        }
    }
}

/// Convert [`RoqAudioChannels`] into a channel count (`1` or `2`).
#[must_use]
pub(crate) const fn roq_audio_channel_count(channels: RoqAudioChannels) -> usize {
    match channels {
        RoqAudioChannels::Mono => 1,
        RoqAudioChannels::Stereo => 2,
    }
}

/// Parse `cinematic <filename> [mode]` arguments matching `CL_PlayCinematic_f`
/// (`code/client/cl_cin.c:1619-1627`):
/// - `"1"` or `demoend.roq` / `end.roq` -> [`LoopMode::HoldAtEnd`]
/// - `"2"` -> [`LoopMode::Loop`]
/// - otherwise -> [`LoopMode::Once`]
#[must_use]
pub(crate) fn parse_cinematic_args(rest: &str) -> Option<(String, LoopMode)> {
    let mut parts = rest.split_whitespace();
    let raw_name = parts.next()?.trim_matches('"');
    if raw_name.is_empty() {
        return None;
    }
    let flag = parts.next().unwrap_or("");
    let lower = raw_name.to_ascii_lowercase();
    let mode = if flag.starts_with('2') {
        LoopMode::Loop
    } else if flag.starts_with('1')
        || lower == "demoend.roq"
        || lower == "end.roq"
        || lower.ends_with("/demoend.roq")
        || lower.ends_with("/end.roq")
    {
        LoopMode::HoldAtEnd
    } else {
        LoopMode::Once
    };
    Some((raw_name.to_owned(), mode))
}

/// Compute a centered 4:3 letterbox rectangle `[x, y, w, h]` inside `(viewport_w, viewport_h)`
/// so classic 4:3 Quake III Arena cinematics render undistorted with black bars on widescreen
/// displays (and fill the entire screen on 4:3 displays).
#[must_use]
pub(crate) fn letterbox_4_3_rect(viewport_w: f32, viewport_h: f32) -> [f32; 4] {
    if viewport_w <= 0.0 || viewport_h <= 0.0 {
        return [0.0, 0.0, viewport_w.max(0.0), viewport_h.max(0.0)];
    }
    let target_aspect = 4.0_f32 / 3.0_f32;
    let current_aspect = viewport_w / viewport_h;
    if current_aspect > target_aspect {
        let w = viewport_h * target_aspect;
        let x = (viewport_w - w) * 0.5_f32;
        [x, 0.0, w, viewport_h]
    } else {
        let h = viewport_w / target_aspect;
        let y = (viewport_h - h) * 0.5_f32;
        [0.0, y, viewport_w, h]
    }
}

fn resolve_cinematic_candidates(name: &str) -> Vec<String> {
    let normalized = name.replace('\\', "/");
    let clean = normalized.trim_start_matches('/');
    let has_dir = clean.contains('/');
    let has_ext = clean.to_ascii_lowercase().ends_with(".roq");

    let mut out = Vec::new();
    if has_dir {
        out.push(clean.to_owned());
        if !has_ext {
            out.push(format!("{clean}.RoQ"));
        }
    } else {
        out.push(format!("video/{clean}"));
        if !has_ext {
            out.push(format!("video/{clean}.RoQ"));
        }
        out.push(clean.to_owned());
        if !has_ext {
            out.push(format!("{clean}.RoQ"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ioq3_qcommon::pak::discover_game_basedir;

    #[test]
    fn parse_cinematic_args_matches_q3a_modes() {
        assert_eq!(
            parse_cinematic_args("idlogo.RoQ"),
            Some(("idlogo.RoQ".to_owned(), LoopMode::Once))
        );
        assert_eq!(
            parse_cinematic_args("demoEnd.RoQ 1"),
            Some(("demoEnd.RoQ".to_owned(), LoopMode::HoldAtEnd))
        );
        assert_eq!(
            parse_cinematic_args("end.RoQ"),
            Some(("end.RoQ".to_owned(), LoopMode::HoldAtEnd))
        );
        assert_eq!(
            parse_cinematic_args("intro.RoQ 2"),
            Some(("intro.RoQ".to_owned(), LoopMode::Loop))
        );
        assert_eq!(parse_cinematic_args("   "), None);
    }

    #[test]
    fn letterbox_4_3_rect_centers_on_widescreen_and_fills_4_3() {
        let [x, y, w, h] = letterbox_4_3_rect(1920.0, 1080.0);
        assert!((x - 240.0).abs() < 0.01);
        assert!(y.abs() < 0.01);
        assert!((w - 1440.0).abs() < 0.01);
        assert!((h - 1080.0).abs() < 0.01);

        let [x4, y4, w4, h4] = letterbox_4_3_rect(1024.0, 768.0);
        assert!(x4.abs() < 0.01 && y4.abs() < 0.01);
        assert!((w4 - 1024.0).abs() < 0.01 && (h4 - 768.0).abs() < 0.01);
    }

    #[test]
    fn real_pak0_idlogo_and_intro_decode_video_and_audio_cleanly() {
        let Ok(basedir) = discover_game_basedir(None) else {
            return;
        };
        let Ok(paks) = PakSet::open(&basedir) else {
            return;
        };

        for movie in [STARTUP_LOGO_CINEMATIC, STARTUP_INTRO_CINEMATIC] {
            let mut player =
                CinematicPlayer::open(&paks, movie, LoopMode::Once, 1_000).expect("open real RoQ");
            let (w, h) = player.dimensions().expect("RoQ dimensions");
            assert!(w > 0 && h > 0, "{movie} must report non-zero dimensions");
            let first = player.current_frame_rgba().expect("first RGBA frame");
            assert_eq!(
                first.len(),
                usize::try_from(w).unwrap_or(0) * usize::try_from(h).unwrap_or(0) * 4
            );

            let mut total_audio_samples = 0_usize;
            let mut last_tick = player.frame_tick();
            let mut advanced_frames = 0_usize;
            for step_idx in 1..=25_i32 {
                let step = player.step(1_000 + step_idx * 40);
                for chunk in &step.audio_chunks {
                    total_audio_samples += chunk.samples.len();
                }
                if player.frame_tick() > last_tick {
                    advanced_frames += 1;
                    last_tick = player.frame_tick();
                }
                if step.status == CinematicStatus::Finished {
                    break;
                }
            }
            assert!(
                advanced_frames >= 5,
                "{movie} must advance video frames over 1s (got {advanced_frames})"
            );
            assert!(
                total_audio_samples > 0,
                "{movie} must decode PCM audio samples"
            );
        }
    }
}
