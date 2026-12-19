//! Background music streaming, 3D looping sound manager, and raw PCM sample resampling
//! (`code/client/snd_main.c`, `code/client/snd_dma.c`, `code/client/snd_mix.c`).
//!
//! This module implements three composable audio pipeline components that integrate
//! directly with [`crate::wav`], [`crate::mixer`], and [`crate::dma`]:
//!
//! - [`MusicTrackPlayer`]: gapless `(intro, loop)` background music streamer
//!   (`S_StartBackgroundTrack` / `S_UpdateBackgroundTrack`) with linear resampling,
//!   `s_musicvolume` scaling, and saturating stereo `i16` mixing.
//! - [`LoopSoundManager`]: 3D looping sound registry (`MAX_LOOP_SOUNDS = 1024`) with
//!   `Standard` / `Real` persistence (`S_AddLoopingSound` / `S_AddRealLoopingSound`),
//!   same-SFX merging (`S_AddLoopSounds`), distance attenuation, stereo panning, and
//!   physical Quake III Doppler pitch scaling (`SPEED_OF_SOUND = 12_000.0` units/sec).
//! - [`RawSampleStream`]: `MAX_RAW_SAMPLES` (`16384`-frame) ring buffer (`S_RawSamples`)
//!   accepting arbitrary sample rates and 8-bit/16-bit mono/stereo PCM (such as `RoQ`
//!   cinematic audio frames), linearly resampling to the target output rate.

pub use crate::dma::{DEFAULT_SAMPLE_RATE, DopplerMode, LoopClearMode};
pub use crate::mixer::{MAX_CHANNELS, SfxHandle};
pub use crate::wav::SoundError;

use crate::dma::LoopChannel;
use crate::mixer::SoundSystem as Mixer;
use crate::vorbis::{AudioDecodeError, DecodedPcm, decode_audio_bytes};
use crate::wav::parse_wav;

/// Default background music volume multiplier (`s_musicvolume` default `"0.25"` in `snd_main.c`).
pub const DEFAULT_MUSIC_VOLUME: f32 = 0.25;

/// Maximum permitted background music volume multiplier (`set_volume` upper bound).
pub const MAX_MUSIC_VOLUME: f32 = 2.0;

/// Maximum number of entity looping sound slots (`MAX_GENTITIES` in `snd_dma.c`).
pub const MAX_LOOP_SOUNDS: usize = 1024;

/// Distance in Quake units within which a 3D sound plays at full volume
/// (`SOUND_FULLVOLUME` in `snd_dma.c`).
pub const SOUND_FULLVOLUME: f32 = 80.0;

/// Linear distance attenuation slope beyond [`SOUND_FULLVOLUME`]
/// (`SOUND_ATTENUATE` in `snd_dma.c`).
pub const SOUND_ATTENUATE: f32 = 0.0008;

/// Acoustic speed of sound in Quake III world units per second for Doppler scaling.
pub const SPEED_OF_SOUND: f32 = 12_000.0;

/// Minimum clamped Doppler playback pitch scale (`0.5` = one octave down).
pub const MIN_DOPPLER_SCALE: f32 = 0.5;

/// Maximum clamped Doppler playback pitch scale (`2.0` = one octave up).
pub const MAX_DOPPLER_SCALE: f32 = 2.0;

/// Master volume (`0..=255`) for transient [`LoopSoundKind::Standard`] looping sounds
/// (`127` in `S_AddLoopSounds`).
pub const STANDARD_LOOP_MASTER_VOL: i32 = 127;

/// Master volume (`0..=255`) for persistent [`LoopSoundKind::Real`] looping sounds
/// (`90` in `S_AddLoopSounds`).
pub const REAL_LOOP_MASTER_VOL: i32 = 90;

/// Ring buffer capacity in stereo frames for [`RawSampleStream`]
/// (`MAX_RAW_SAMPLES` in `snd_local.h`).
pub const MAX_RAW_SAMPLES: usize = 16_384;

/// Bitmask for power-of-two ring buffer wraparound (`MAX_RAW_SAMPLES - 1`).
const RAW_BUFFER_MASK: usize = MAX_RAW_SAMPLES - 1;

/// Maximum clamped volume multiplier accepted by [`RawSampleStream`] pushes.
const MAX_RAW_VOLUME: f32 = 4.0;

/// Threshold around `1.0` above which a looping sound is considered Doppler-shifted
/// and kept unmerged so its distinct pitch shift is preserved.
const DOPPLER_ACTIVE_EPSILON: f32 = 1.0e-4;

/// Minimum listener-to-source distance before direction is treated as degenerate.
const MIN_DOPPLER_DISTANCE: f32 = 1.0e-6;

// ============================================================================
// 1. Background Music Streamer
// ============================================================================

/// Playback stage of [`MusicTrackPlayer`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MusicPhase {
    /// No background track is active.
    #[default]
    Stopped,
    /// Playing the one-shot intro segment before transitioning to the loop segment.
    Intro,
    /// Repeating the loop segment indefinitely.
    Looping,
}

#[derive(Debug, Clone)]
struct StereoSegment {
    frames: Vec<[i16; 2]>,
    sample_rate: u32,
}

#[derive(Debug, Clone)]
enum LoopTrackSource {
    /// Loop reuses the intro segment directly without duplicating sample memory.
    RepeatIntro,
    /// Loop plays a distinct stereo PCM segment.
    Separate(StereoSegment),
}

#[derive(Debug, Clone)]
struct ActiveMusicTrack {
    intro: StereoSegment,
    loop_source: LoopTrackSource,
    phase: MusicPhase,
    cursor_frames: f64,
}

impl ActiveMusicTrack {
    fn loop_segment(&self) -> &StereoSegment {
        match &self.loop_source {
            LoopTrackSource::RepeatIntro => &self.intro,
            LoopTrackSource::Separate(seg) => seg,
        }
    }

    fn active_segment(&self) -> &StereoSegment {
        match self.phase {
            MusicPhase::Intro => &self.intro,
            MusicPhase::Looping | MusicPhase::Stopped => self.loop_segment(),
        }
    }
}

/// Gapless `(intro, loop)` background music streamer (`S_StartBackgroundTrack` /
/// `S_UpdateBackgroundTrack`).
///
/// Plays an optional intro segment once, transitions seamlessly with zero gap into a
/// repeating loop segment (or loops the intro when no separate loop is given), linearly
/// resamples to the caller's target output rate, applies `s_musicvolume`, and mixes into
/// interleaved stereo `i16` buffers with saturating addition.
#[derive(Debug, Clone)]
pub struct MusicTrackPlayer {
    volume: f32,
    active: Option<ActiveMusicTrack>,
}

impl Default for MusicTrackPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicTrackPlayer {
    /// Construct a stopped [`MusicTrackPlayer`] initialized to [`DEFAULT_MUSIC_VOLUME`].
    pub fn new() -> Self {
        Self {
            volume: DEFAULT_MUSIC_VOLUME,
            active: None,
        }
    }

    /// Start streaming an `(intro_pcm, loop_pcm)` interleaved stereo `[L, R, ...]` track pair
    /// sampled at `sample_rate` Hz (`S_StartBackgroundTrack`).
    ///
    /// When `loop_pcm` contains zero complete stereo frames, `intro_pcm` loops indefinitely.
    /// When `intro_pcm` is empty and `loop_pcm` is non-empty, playback starts directly in
    /// [`MusicPhase::Looping`]. When both are empty or `sample_rate == 0`, playback stops.
    pub fn start_track(&mut self, intro_pcm: &[i16], loop_pcm: &[i16], sample_rate: u32) {
        if sample_rate == 0 {
            self.stop();
            return;
        }
        let intro_frames = interleaved_stereo_to_frames(intro_pcm);
        let loop_frames = interleaved_stereo_to_frames(loop_pcm);
        self.install_segments(
            StereoSegment {
                frames: intro_frames,
                sample_rate,
            },
            if loop_frames.is_empty() {
                None
            } else {
                Some(StereoSegment {
                    frames: loop_frames,
                    sample_rate,
                })
            },
        );
    }

    /// Start streaming an `(intro_pcm, loop_pcm)` mono track pair sampled at `sample_rate` Hz.
    ///
    /// Each mono sample is duplicated identically to both left and right stereo channels.
    pub fn start_mono_track(&mut self, intro_pcm: &[i16], loop_pcm: &[i16], sample_rate: u32) {
        if sample_rate == 0 {
            self.stop();
            return;
        }
        let intro_frames = mono_to_stereo_frames(intro_pcm);
        let loop_frames = mono_to_stereo_frames(loop_pcm);
        self.install_segments(
            StereoSegment {
                frames: intro_frames,
                sample_rate,
            },
            if loop_frames.is_empty() {
                None
            } else {
                Some(StereoSegment {
                    frames: loop_frames,
                    sample_rate,
                })
            },
        );
    }

    /// Decode and start streaming an `(intro_wav, loop_wav)` RIFF/WAVE track pair via
    /// [`crate::wav::parse_wav`].
    ///
    /// Both 8-bit and 16-bit, mono and stereo PCM WAV files are supported. When `loop_wav`
    /// is `None` or `Some(&[])`, the decoded intro track loops indefinitely. If parsing
    /// fails, the existing playback state is left unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`SoundError`] if `intro_wav` or a non-empty `loop_wav` fails WAV decoding.
    pub fn start_from_wav_bytes(
        &mut self,
        intro_wav: &[u8],
        loop_wav: Option<&[u8]>,
    ) -> Result<(), SoundError> {
        let intro_seg = decode_wav_segment(intro_wav)?;
        let loop_seg = match loop_wav {
            Some(bytes) if !bytes.is_empty() => Some(decode_wav_segment(bytes)?),
            _ => None,
        };
        self.install_segments(intro_seg, loop_seg);
        Ok(())
    }

    /// Decode and start streaming an `(intro_bytes, loop_bytes)` WAV or Ogg Vorbis track pair
    /// via [`crate::vorbis::decode_audio_bytes`].
    ///
    /// Both mono and stereo RIFF/WAVE and Ogg Vorbis streams (including mixed WAV/OGG pairs)
    /// are supported. When `loop_bytes` is `None` or `Some(&[])`, the decoded intro track
    /// loops indefinitely. If decoding fails, existing playback state is left unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`AudioDecodeError`] if `intro_bytes` or a non-empty `loop_bytes` fails decoding.
    pub fn start_from_audio_bytes(
        &mut self,
        intro_bytes: &[u8],
        loop_bytes: Option<&[u8]>,
    ) -> Result<(), AudioDecodeError> {
        let intro_decoded = decode_audio_bytes(intro_bytes)?;
        let loop_decoded = match loop_bytes {
            Some(bytes) if !bytes.is_empty() => Some(decode_audio_bytes(bytes)?),
            _ => None,
        };
        self.start_from_decoded_pcm(&intro_decoded, loop_decoded.as_ref());
        Ok(())
    }

    /// Start streaming from pre-decoded [`DecodedPcm`] intro and optional loop segments.
    ///
    /// When `loop_pcm` is `None` or empty, `intro_pcm` loops indefinitely.
    pub fn start_from_decoded_pcm(
        &mut self,
        intro_pcm: &DecodedPcm,
        loop_pcm: Option<&DecodedPcm>,
    ) {
        let intro_seg = decoded_pcm_to_segment(intro_pcm);
        let loop_seg = loop_pcm
            .map(decoded_pcm_to_segment)
            .filter(|seg| !seg.frames.is_empty());
        self.install_segments(intro_seg, loop_seg);
    }

    /// Stop background music playback and release loaded track buffers (`S_StopBackgroundTrack`).
    pub fn stop(&mut self) {
        self.active = None;
    }

    /// Return `true` when a background track is actively playing (`Intro` or `Looping`).
    pub fn is_playing(&self) -> bool {
        self.phase() != MusicPhase::Stopped
    }

    /// Return the current [`MusicPhase`].
    pub fn phase(&self) -> MusicPhase {
        self.active
            .as_ref()
            .map_or(MusicPhase::Stopped, |track| track.phase)
    }

    /// Return the current music volume multiplier (`0.0..=2.0`).
    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Set the music volume multiplier (`s_musicvolume`), clamped to `0.0..=2.0`.
    ///
    /// Non-finite values (`NaN`, infinities) map safely to `0.0`.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = sanitize_clamped(volume, 0.0, MAX_MUSIC_VOLUME);
    }

    /// Return the sample rate in Hz of the currently playing track segment, if active.
    pub fn sample_rate(&self) -> Option<u32> {
        self.active
            .as_ref()
            .map(|track| track.active_segment().sample_rate)
    }

    /// Return the number of stereo frames in the loaded intro segment (`0` when stopped).
    pub fn intro_frame_count(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |track| track.intro.frames.len())
    }

    /// Return the number of stereo frames in the loaded loop segment (`0` when stopped).
    pub fn loop_frame_count(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |track| track.loop_segment().frames.len())
    }

    /// Linearly resample the active music track to `target_rate` Hz and mix it into
    /// interleaved stereo `output` (`[L0, R0, L1, R1, ...]`) using saturating `i16` addition.
    ///
    /// Does nothing if playback is stopped, `target_rate == 0`, or `output` holds fewer than
    /// one complete stereo frame.
    pub fn mix_into_stereo_i16(&mut self, output: &mut [i16], target_rate: u32) {
        if target_rate == 0 || output.len() < 2 {
            return;
        }
        let Some(track) = self.active.as_mut() else {
            return;
        };
        if track.phase == MusicPhase::Stopped {
            return;
        }

        let target_rate_f64 = f64::from(target_rate);
        let volume_f64 = f64::from(self.volume);

        for pair in output.as_chunks_mut::<2>().0 {
            let (sample_l, sample_r) = sample_and_advance_music(track, target_rate_f64);

            if volume_f64 > 0.0 {
                let add_l = f64_to_i32_round(sample_l * volume_f64);
                let add_r = f64_to_i32_round(sample_r * volume_f64);
                pair[0] = clamp_i32_to_i16(i32::from(pair[0]).saturating_add(add_l));
                pair[1] = clamp_i32_to_i16(i32::from(pair[1]).saturating_add(add_r));
            }
        }
    }

    fn install_segments(&mut self, intro: StereoSegment, loop_seg: Option<StereoSegment>) {
        let intro_non_empty = !intro.frames.is_empty();
        match (intro_non_empty, loop_seg) {
            (true, Some(lp)) if !lp.frames.is_empty() => {
                self.active = Some(ActiveMusicTrack {
                    intro,
                    loop_source: LoopTrackSource::Separate(lp),
                    phase: MusicPhase::Intro,
                    cursor_frames: 0.0,
                });
            }
            (true, _) => {
                self.active = Some(ActiveMusicTrack {
                    intro,
                    loop_source: LoopTrackSource::RepeatIntro,
                    phase: MusicPhase::Intro,
                    cursor_frames: 0.0,
                });
            }
            (false, Some(lp)) if !lp.frames.is_empty() => {
                self.active = Some(ActiveMusicTrack {
                    intro: StereoSegment {
                        frames: Vec::new(),
                        sample_rate: lp.sample_rate,
                    },
                    loop_source: LoopTrackSource::Separate(lp),
                    phase: MusicPhase::Looping,
                    cursor_frames: 0.0,
                });
            }
            (false, _) => {
                self.active = None;
            }
        }
    }
}

fn decode_wav_segment(wav_bytes: &[u8]) -> Result<StereoSegment, SoundError> {
    let (info, pcm) = parse_wav(wav_bytes)?;
    let frames = if info.channels == 2 {
        interleaved_stereo_to_frames(&pcm)
    } else {
        mono_to_stereo_frames(&pcm)
    };
    Ok(StereoSegment {
        frames,
        sample_rate: info.rate,
    })
}

fn decoded_pcm_to_segment(decoded: &DecodedPcm) -> StereoSegment {
    let frames = if decoded.channels == 2 {
        interleaved_stereo_to_frames(&decoded.samples)
    } else {
        mono_to_stereo_frames(&decoded.samples)
    };
    StereoSegment {
        frames,
        sample_rate: decoded.sample_rate,
    }
}

fn interleaved_stereo_to_frames(samples: &[i16]) -> Vec<[i16; 2]> {
    samples.as_chunks::<2>().0.to_vec()
}

fn mono_to_stereo_frames(samples: &[i16]) -> Vec<[i16; 2]> {
    samples.iter().map(|&s| [s, s]).collect()
}

/// Sample one linearly-interpolated stereo frame from `track` and advance its cursor,
/// handling seamless `Intro -> Looping` and loop-end wraparound interpolation.
fn sample_and_advance_music(track: &mut ActiveMusicTrack, target_rate_f64: f64) -> (f64, f64) {
    match track.phase {
        MusicPhase::Stopped => (0.0, 0.0),
        MusicPhase::Intro => {
            let intro_len = track.intro.frames.len();
            if intro_len == 0 {
                track.phase = MusicPhase::Looping;
                track.cursor_frames = 0.0;
                return sample_and_advance_music(track, target_rate_f64);
            }

            let idx = f64_to_usize_trunc(track.cursor_frames).min(intro_len - 1);
            let frac = (track.cursor_frames - usize_to_f64(idx)).clamp(0.0, 1.0);
            let s0 = track.intro.frames[idx];
            let s1 = if idx + 1 < intro_len {
                track.intro.frames[idx + 1]
            } else {
                // Bridge the final intro sample smoothly into the first loop sample.
                track.loop_segment().frames.first().copied().unwrap_or(s0)
            };

            let out = lerp_stereo_frame(s0, s1, frac);

            let intro_rate = f64::from(track.intro.sample_rate);
            let step = intro_rate / target_rate_f64;
            let next_pos = track.cursor_frames + step;
            let intro_len_f64 = usize_to_f64(intro_len);

            if next_pos >= intro_len_f64 {
                let overshoot_intro = next_pos - intro_len_f64;
                let loop_seg = track.loop_segment();
                let loop_len = loop_seg.frames.len();
                let loop_rate = f64::from(loop_seg.sample_rate);
                let overshoot_loop = if intro_rate > 0.0 {
                    overshoot_intro * (loop_rate / intro_rate)
                } else {
                    0.0
                };

                track.phase = MusicPhase::Looping;
                if loop_len == 0 {
                    track.phase = MusicPhase::Stopped;
                    track.cursor_frames = 0.0;
                } else {
                    let loop_len_f64 = usize_to_f64(loop_len);
                    track.cursor_frames = overshoot_loop % loop_len_f64;
                }
            } else {
                track.cursor_frames = next_pos;
            }

            out
        }
        MusicPhase::Looping => {
            let loop_seg = track.loop_segment();
            let loop_len = loop_seg.frames.len();
            if loop_len == 0 {
                track.phase = MusicPhase::Stopped;
                track.cursor_frames = 0.0;
                return (0.0, 0.0);
            }

            let idx = f64_to_usize_trunc(track.cursor_frames) % loop_len;
            let frac = (track.cursor_frames - usize_to_f64(idx)).clamp(0.0, 1.0);
            let s0 = loop_seg.frames[idx];
            let s1 = loop_seg.frames[(idx + 1) % loop_len];
            let out = lerp_stereo_frame(s0, s1, frac);

            let step = f64::from(loop_seg.sample_rate) / target_rate_f64;
            let loop_len_f64 = usize_to_f64(loop_len);
            let next_pos = track.cursor_frames + step;
            track.cursor_frames = if next_pos >= loop_len_f64 {
                next_pos % loop_len_f64
            } else {
                next_pos
            };

            out
        }
    }
}

fn lerp_stereo_frame(a: [i16; 2], b: [i16; 2], frac: f64) -> (f64, f64) {
    let a_l = f64::from(a[0]);
    let a_r = f64::from(a[1]);
    let b_l = f64::from(b[0]);
    let b_r = f64::from(b[1]);
    (a_l + (b_l - a_l) * frac, a_r + (b_r - a_r) * frac)
}

// ============================================================================
// 2. 3D Looping Sound Manager
// ============================================================================

/// Lifetime and volume class of a 3D looping sound (`S_AddLoopingSound` vs
/// `S_AddRealLoopingSound`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LoopSoundKind {
    /// Per-frame transient looping sound (master volume `127`, supports Doppler shift,
    /// cleared by [`LoopClearMode::TransientOnly`]).
    #[default]
    Standard,
    /// Persistent ambient looping sound (master volume `90`, no Doppler shift, survives
    /// [`LoopClearMode::TransientOnly`] until explicitly stopped or killed).
    Real,
}

impl LoopSoundKind {
    /// Return the pre-spatialization master volume (`0..=255`) for this looping sound kind.
    pub const fn master_volume(self) -> i32 {
        match self {
            Self::Standard => STANDARD_LOOP_MASTER_VOL,
            Self::Real => REAL_LOOP_MASTER_VOL,
        }
    }
}

/// Entity-indexed looping sound slot managed by [`LoopSoundManager`]
/// (`loopSound_t` in `snd_local.h`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopSoundEntry {
    /// Game entity index owning this slot (`0..MAX_LOOP_SOUNDS`).
    pub entity_num: i32,
    /// World-space source origin.
    pub origin: [f32; 3],
    /// World-space source velocity in Quake units per second.
    pub velocity: [f32; 3],
    /// Registered sound effect handle for this loop.
    pub sfx_id: SfxHandle,
    /// Whether this entity currently has an active looping sound.
    pub active: bool,
    /// Persistence and volume class ([`LoopSoundKind::Standard`] or [`LoopSoundKind::Real`]).
    pub kind: LoopSoundKind,
    /// Current Doppler playback pitch multiplier (`0.5..=2.0`, `1.0` when inactive).
    pub doppler_scale: f32,
    /// Previous frame's Doppler pitch multiplier for smooth pitch transitions.
    pub old_doppler_scale: f32,
    /// Number of active looping entries merged into this representative entry on the last
    /// spatialization pass (`0` when inactive or absorbed into a louder/closer entry).
    pub merge_count: usize,
}

impl LoopSoundEntry {
    fn inactive(entity_num: i32) -> Self {
        Self {
            entity_num,
            origin: [0.0; 3],
            velocity: [0.0; 3],
            sfx_id: SfxHandle(0),
            active: false,
            kind: LoopSoundKind::Standard,
            doppler_scale: 1.0,
            old_doppler_scale: 1.0,
            merge_count: 0,
        }
    }
}

/// Output of [`LoopSoundManager::spatialize_looping_sounds`] ready for stereo mixing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatializedLoop {
    /// Representative entity index (the loudest/closest source in a merged group).
    pub entity_num: i32,
    /// Registered sound effect handle to loop continuously.
    pub sfx_id: SfxHandle,
    /// Representative world-space origin (the loudest/closest source in a merged group).
    pub origin: [f32; 3],
    /// Spatialized left-channel gain (`0..=255`).
    pub left_vol: i32,
    /// Spatialized right-channel gain (`0..=255`).
    pub right_vol: i32,
    /// Doppler pitch multiplier (`0.5..=2.0`, `1.0` when Doppler is inactive).
    pub doppler_scale: f32,
    /// Previous frame's Doppler pitch multiplier.
    pub old_doppler_scale: f32,
    /// Total number of active entity entries merged into this output channel (`>= 1`).
    pub merge_count: usize,
}

impl SpatializedLoop {
    /// Convert this spatialized loop into a [`LoopChannel`] compatible with [`crate::dma`].
    pub const fn to_loop_channel(self) -> LoopChannel {
        LoopChannel {
            sfx: self.sfx_id,
            left_vol: self.left_vol,
            right_vol: self.right_vol,
            doppler_scale: self.doppler_scale,
        }
    }
}

/// Compute the acoustic Quake III Doppler pitch multiplier (`0.5..=2.0`) using
/// [`SPEED_OF_SOUND`] (`12_000.0` units/sec).
///
/// Uses the classical radial velocity ratio `(c + v_listener) / (c + v_source)` projected
/// onto the listener-to-source unit vector `u`:
/// - Approaching emitters (or a listener moving toward the emitter) return `> 1.0`.
/// - Receding emitters (or a listener moving away from the emitter) return `< 1.0`.
/// - Stationary, co-moving, perpendicular, coincident, or non-finite inputs return `1.0`.
pub fn compute_doppler_scale(
    listener_origin: [f32; 3],
    listener_velocity: [f32; 3],
    source_origin: [f32; 3],
    source_velocity: [f32; 3],
) -> f32 {
    let dx = source_origin[0] - listener_origin[0];
    let dy = source_origin[1] - listener_origin[1];
    let dz = source_origin[2] - listener_origin[2];

    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !dist_sq.is_finite() || dist_sq <= MIN_DOPPLER_DISTANCE * MIN_DOPPLER_DISTANCE {
        return 1.0;
    }

    let inv_dist = 1.0 / dist_sq.sqrt();
    let ux = dx * inv_dist;
    let uy = dy * inv_dist;
    let uz = dz * inv_dist;

    // Positive v_listener: listener moves toward source (raises observed frequency).
    let v_listener =
        listener_velocity[0] * ux + listener_velocity[1] * uy + listener_velocity[2] * uz;
    // Positive v_source: source moves away from listener (lowers observed frequency).
    let v_source = source_velocity[0] * ux + source_velocity[1] * uy + source_velocity[2] * uz;

    if !v_listener.is_finite() || !v_source.is_finite() {
        return 1.0;
    }

    let num = SPEED_OF_SOUND + v_listener;
    let den = SPEED_OF_SOUND + v_source;

    if den <= 0.0 && num > 0.0 {
        return MAX_DOPPLER_SCALE;
    }
    if num <= 0.0 && den > 0.0 {
        return MIN_DOPPLER_SCALE;
    }
    if num <= 0.0 && den <= 0.0 {
        return if v_listener > v_source {
            MAX_DOPPLER_SCALE
        } else if v_listener < v_source {
            MIN_DOPPLER_SCALE
        } else {
            1.0
        };
    }

    let ratio = num / den;
    if ratio.is_finite() {
        ratio.clamp(MIN_DOPPLER_SCALE, MAX_DOPPLER_SCALE)
    } else {
        1.0
    }
}

/// 3D looping sound manager supporting up to [`MAX_LOOP_SOUNDS`] entity slots,
/// same-SFX merging, stereo panning, distance attenuation, and Doppler pitch shift.
#[derive(Debug, Clone)]
pub struct LoopSoundManager {
    entries: Vec<LoopSoundEntry>,
    last_frame: Vec<u64>,
    frame_counter: u64,
}

impl Default for LoopSoundManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopSoundManager {
    /// Create an empty [`LoopSoundManager`] with [`MAX_LOOP_SOUNDS`] inactive entity slots.
    pub fn new() -> Self {
        let entries = (0..MAX_LOOP_SOUNDS)
            .map(|idx| LoopSoundEntry::inactive(i32::try_from(idx).unwrap_or(0)))
            .collect();
        Self {
            entries,
            last_frame: vec![0; MAX_LOOP_SOUNDS],
            frame_counter: 1,
        }
    }

    /// Clear looping sounds according to `mode` (`S_Base_ClearLoopingSounds`).
    ///
    /// - [`LoopClearMode::TransientOnly`] deactivates [`LoopSoundKind::Standard`] loops
    ///   while preserving [`LoopSoundKind::Real`] loops and advancing the frame counter for
    ///   Doppler continuity tracking.
    /// - [`LoopClearMode::KillAll`] deactivates every looping sound and resets Doppler state.
    pub fn clear_looping_sounds(&mut self, mode: LoopClearMode) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            match mode {
                LoopClearMode::KillAll => {
                    entry.active = false;
                    entry.doppler_scale = 1.0;
                    entry.old_doppler_scale = 1.0;
                    entry.merge_count = 0;
                    self.last_frame[idx] = 0;
                }
                LoopClearMode::TransientOnly => {
                    if entry.kind == LoopSoundKind::Standard {
                        entry.active = false;
                        entry.merge_count = 0;
                    }
                }
            }
        }
    }

    /// Stop the looping sound on `entity_num` (`S_Base_StopLoopingSound`).
    ///
    /// Out-of-range entity numbers are ignored safely.
    pub fn stop_looping_sound(&mut self, entity_num: i32) {
        let Some(idx) = loop_entity_index(entity_num) else {
            return;
        };
        let entry = &mut self.entries[idx];
        entry.active = false;
        entry.doppler_scale = 1.0;
        entry.old_doppler_scale = 1.0;
        entry.merge_count = 0;
        self.last_frame[idx] = 0;
    }

    /// Register or update a 3D looping sound for `entity_num` (`S_AddLoopingSound` /
    /// `S_AddRealLoopingSound`).
    ///
    /// Out-of-range entity numbers (`< 0` or `>= MAX_LOOP_SOUNDS`) are ignored safely.
    /// Continuous per-frame updates for the same entity and `sfx_id` preserve the previous
    /// Doppler scale so [`Self::spatialize_looping_sounds`] records `old_doppler_scale`.
    pub fn add_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx_id: SfxHandle,
        kind: LoopSoundKind,
    ) {
        let Some(idx) = loop_entity_index(entity_num) else {
            return;
        };

        let continuous = self.entries[idx].sfx_id == sfx_id
            && (self.last_frame[idx].saturating_add(1) == self.frame_counter
                || self.last_frame[idx] == self.frame_counter);

        let entry = &mut self.entries[idx];
        entry.entity_num = entity_num;
        entry.origin = origin;
        entry.velocity = velocity;
        entry.sfx_id = sfx_id;
        entry.active = true;
        entry.kind = kind;
        entry.merge_count = 1;

        if kind == LoopSoundKind::Real || !continuous {
            entry.doppler_scale = 1.0;
            entry.old_doppler_scale = 1.0;
        }

        self.last_frame[idx] = self.frame_counter;
    }

    /// Spatialize all active looping sounds relative to the listener, merging same-`sfx_id`
    /// non-Doppler emitters and returning audible channels (`S_AddLoopSounds` /
    /// `S_MergeLoopSounds`).
    ///
    /// - Distance attenuation uses [`SOUND_FULLVOLUME`] (`80.0`) and [`SOUND_ATTENUATE`]
    ///   (`0.0008`), falling smoothly to zero beyond `1330.0` units.
    /// - Left/right stereo panning follows `listener_right` (`0..=255` clamped gains).
    /// - Same-`sfx_id` non-Doppler loops sum stereo gains (capped at `255`), record the total
    ///   `merge_count`, and pick the loudest (tie-broken by closest) emitter's `entity_num`
    ///   and `origin` as the representative.
    /// - Active Doppler-shifted loops are emitted individually to preserve their pitch shift.
    pub fn spatialize_looping_sounds(
        &mut self,
        listener_origin: [f32; 3],
        listener_right: [f32; 3],
        listener_velocity: [f32; 3],
        doppler_mode: DopplerMode,
    ) -> Vec<SpatializedLoop> {
        let mut computed_vol = [(0_i32, 0_i32); MAX_LOOP_SOUNDS];
        let mut computed_dist_sq = [f32::INFINITY; MAX_LOOP_SOUNDS];
        let mut has_doppler = [false; MAX_LOOP_SOUNDS];

        // Pass 1: spatialize and update Doppler state for every active entry.
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if !entry.active {
                entry.merge_count = 0;
                continue;
            }

            let (left, right) = Mixer::spatialize_origin(
                listener_origin,
                listener_right,
                entry.origin,
                entry.kind.master_volume(),
            );
            computed_vol[idx] = (left, right);
            computed_dist_sq[idx] = distance_sq(listener_origin, entry.origin);

            let new_scale = match (doppler_mode, entry.kind) {
                (DopplerMode::Enabled, LoopSoundKind::Standard) => compute_doppler_scale(
                    listener_origin,
                    listener_velocity,
                    entry.origin,
                    entry.velocity,
                ),
                (DopplerMode::Disabled, _) | (_, LoopSoundKind::Real) => 1.0,
            };

            entry.old_doppler_scale = entry.doppler_scale;
            entry.doppler_scale = new_scale;
            entry.merge_count = 1;
            has_doppler[idx] = (new_scale - 1.0).abs() > DOPPLER_ACTIVE_EPSILON;
        }

        // Pass 2: merge same-sfx non-Doppler loops and collect audible channels.
        let mut merged = [false; MAX_LOOP_SOUNDS];
        let mut out = Vec::new();

        for i in 0..MAX_LOOP_SOUNDS {
            if !self.entries[i].active || merged[i] {
                continue;
            }
            merged[i] = true;

            let sfx_id = self.entries[i].sfx_id;
            let (mut left_total, mut right_total) = computed_vol[i];
            let mut best_idx = i;
            let mut best_loudness = left_total.saturating_add(right_total);
            let mut best_dist_sq = computed_dist_sq[i];
            let mut count: usize = 1;

            if !has_doppler[i] {
                for j in (i + 1)..MAX_LOOP_SOUNDS {
                    if !self.entries[j].active
                        || merged[j]
                        || has_doppler[j]
                        || self.entries[j].sfx_id != sfx_id
                    {
                        continue;
                    }
                    merged[j] = true;
                    count += 1;

                    let (left_j, right_j) = computed_vol[j];
                    let loudness_j = left_j.saturating_add(right_j);
                    let dist_sq_j = computed_dist_sq[j];
                    left_total = left_total.saturating_add(left_j);
                    right_total = right_total.saturating_add(right_j);

                    if loudness_j > best_loudness
                        || (loudness_j == best_loudness && dist_sq_j < best_dist_sq)
                    {
                        self.entries[best_idx].merge_count = 0;
                        best_idx = j;
                        best_loudness = loudness_j;
                        best_dist_sq = dist_sq_j;
                    } else {
                        self.entries[j].merge_count = 0;
                    }
                }
            }

            self.entries[best_idx].merge_count = count;

            if left_total == 0 && right_total == 0 {
                continue;
            }

            let rep = self.entries[best_idx];
            out.push(SpatializedLoop {
                entity_num: rep.entity_num,
                sfx_id,
                origin: rep.origin,
                left_vol: left_total.clamp(0, 255),
                right_vol: right_total.clamp(0, 255),
                doppler_scale: rep.doppler_scale,
                old_doppler_scale: rep.old_doppler_scale,
                merge_count: count,
            });

            if out.len() == MAX_CHANNELS {
                break;
            }
        }

        out
    }

    /// Borrow the [`LoopSoundEntry`] for `entity_num`, if within `0..MAX_LOOP_SOUNDS`.
    pub fn entry(&self, entity_num: i32) -> Option<&LoopSoundEntry> {
        loop_entity_index(entity_num).map(|idx| &self.entries[idx])
    }

    /// Borrow all [`MAX_LOOP_SOUNDS`] entity slots.
    pub fn entries(&self) -> &[LoopSoundEntry] {
        &self.entries
    }

    /// Count currently active looping sound entries.
    pub fn active_count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.active).count()
    }
}

fn loop_entity_index(entity_num: i32) -> Option<usize> {
    let idx = usize::try_from(entity_num).ok()?;
    (idx < MAX_LOOP_SOUNDS).then_some(idx)
}

fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

// ============================================================================
// 3. Raw Sample Stream (S_RawSamples)
// ============================================================================

/// Channel layout of raw PCM data pushed into [`RawSampleStream`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelLayout {
    /// Single-channel mono PCM duplicated equally to left and right channels.
    Mono,
    /// Interleaved two-channel `[L, R, L, R, ...]` stereo PCM.
    Stereo,
}

impl ChannelLayout {
    /// Number of interleaved samples per frame (`1` for mono, `2` for stereo).
    pub const fn count(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }

    /// Convert a numeric channel count (`1` or `2`) into a [`ChannelLayout`].
    pub const fn from_count(channels: u16) -> Option<Self> {
        match channels {
            1 => Some(Self::Mono),
            2 => Some(Self::Stereo),
            _ => None,
        }
    }
}

/// Bit depth of raw PCM bytes pushed into [`RawSampleStream`] (`width` in `S_Base_RawSamples`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleWidth {
    /// Unsigned 8-bit PCM (`1` byte per sample, centered at `128`).
    Bits8,
    /// Signed 16-bit little-endian PCM (`2` bytes per sample).
    Bits16,
}

impl SampleWidth {
    /// Number of bytes occupied by a single channel sample (`1` or `2`).
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Bits8 => 1,
            Self::Bits16 => 2,
        }
    }

    /// Convert a byte width (`1` or `2`) into a [`SampleWidth`].
    pub const fn from_bytes(width: u16) -> Option<Self> {
        match width {
            1 => Some(Self::Bits8),
            2 => Some(Self::Bits16),
            _ => None,
        }
    }
}

/// Streaming stereo PCM ring buffer (`S_Base_RawSamples`) with [`MAX_RAW_SAMPLES`]
/// (`16384`) frames of capacity and linear sample-rate resampling.
///
/// Accepts arbitrary source sample rates (`11025`, `22050`, `44100`, etc.) and 8-bit or
/// 16-bit mono/stereo PCM chunks (including `RoQ` cinematic audio frames from
/// `crates/cgame/src/cin.rs`), resamples linearly to `target_rate`, applies volume scaling,
/// and drains or mixes into interleaved stereo `i16` output buffers.
#[derive(Debug, Clone)]
pub struct RawSampleStream {
    target_rate: u32,
    ring: Vec<[i16; 2]>,
    read_pos: u64,
    write_pos: u64,
}

impl Default for RawSampleStream {
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE)
    }
}

impl RawSampleStream {
    /// Create an empty [`RawSampleStream`] resampling incoming audio to `target_rate` Hz.
    ///
    /// Falls back to [`DEFAULT_SAMPLE_RATE`] (`22050` Hz) if `target_rate == 0`.
    pub fn new(target_rate: u32) -> Self {
        let rate = if target_rate == 0 {
            DEFAULT_SAMPLE_RATE
        } else {
            target_rate
        };
        Self {
            target_rate: rate,
            ring: vec![[0, 0]; MAX_RAW_SAMPLES],
            read_pos: 0,
            write_pos: 0,
        }
    }

    /// Return the configured output sample rate in Hz.
    pub fn target_rate(&self) -> u32 {
        self.target_rate
    }

    /// Update the target output sample rate in Hz (ignored if `target_rate == 0`).
    pub fn set_target_rate(&mut self, target_rate: u32) {
        if target_rate > 0 {
            self.target_rate = target_rate;
        }
    }

    /// Discard all buffered frames and reset read/write cursors.
    pub fn clear(&mut self) {
        self.ring.fill([0, 0]);
        self.read_pos = 0;
        self.write_pos = 0;
    }

    /// Return the fixed ring capacity in stereo frames ([`MAX_RAW_SAMPLES`]).
    pub const fn capacity_frames(&self) -> usize {
        MAX_RAW_SAMPLES
    }

    /// Return the number of stereo frames currently queued for draining (`0..=MAX_RAW_SAMPLES`).
    pub fn buffered_frames(&self) -> usize {
        let delta = self.write_pos.wrapping_sub(self.read_pos);
        usize::try_from(delta)
            .unwrap_or(MAX_RAW_SAMPLES)
            .min(MAX_RAW_SAMPLES)
    }

    /// Return `true` if no stereo frames are currently queued.
    pub fn is_empty(&self) -> bool {
        self.write_pos == self.read_pos
    }

    /// Return the cumulative count of resampled stereo frames pushed into the ring.
    pub fn total_written_frames(&self) -> u64 {
        self.write_pos
    }

    /// Return the cumulative count of stereo frames consumed (or overwritten on overflow).
    pub fn total_read_frames(&self) -> u64 {
        self.read_pos
    }

    /// Push raw 8-bit unsigned or 16-bit signed little-endian PCM bytes (`S_Base_RawSamples`),
    /// linearly resampling from `source_rate` Hz to [`Self::target_rate`] and scaling by
    /// `volume` (clamped `0.0..=4.0`).
    ///
    /// Returns the number of stereo frames written to the ring buffer. If more than
    /// [`MAX_RAW_SAMPLES`] frames accumulate unread, the oldest frames are dropped cleanly so
    /// the ring always retains the most recent audio.
    pub fn push_raw_bytes(
        &mut self,
        data: &[u8],
        source_rate: u32,
        width: SampleWidth,
        channels: ChannelLayout,
        volume: f32,
    ) -> usize {
        if source_rate == 0 || data.is_empty() {
            return 0;
        }

        let frame_bytes = width.bytes_per_sample() * channels.count();
        let in_frames = data.len() / frame_bytes;
        if in_frames == 0 {
            return 0;
        }

        self.push_resampled_frames(in_frames, source_rate, volume, |frame_idx| {
            read_raw_byte_frame(data, frame_idx, width, channels)
        })
    }

    /// Push signed 16-bit PCM samples (`Mono` or interleaved `[L, R, ...]` `Stereo`),
    /// linearly resampling from `source_rate` Hz to [`Self::target_rate`] and scaling by
    /// `volume` (clamped `0.0..=4.0`).
    ///
    /// Designed to accept decoded `RoQ` cinematic audio buffers directly alongside general
    /// 16-bit PCM streams. Returns the number of stereo frames written.
    pub fn push_i16(
        &mut self,
        samples: &[i16],
        source_rate: u32,
        channels: ChannelLayout,
        volume: f32,
    ) -> usize {
        if source_rate == 0 || samples.is_empty() {
            return 0;
        }

        let ch = channels.count();
        let in_frames = samples.len() / ch;
        if in_frames == 0 {
            return 0;
        }

        self.push_resampled_frames(in_frames, source_rate, volume, |frame_idx| match channels {
            ChannelLayout::Mono => {
                let s = samples[frame_idx];
                [s, s]
            }
            ChannelLayout::Stereo => {
                let base = frame_idx * 2;
                [samples[base], samples[base + 1]]
            }
        })
    }

    /// Push unsigned 8-bit PCM samples (`Mono` or interleaved `[L, R, ...]` `Stereo`),
    /// linearly resampling from `source_rate` Hz to [`Self::target_rate`] and scaling by
    /// `volume`.
    ///
    /// Returns the number of stereo frames written.
    pub fn push_u8(
        &mut self,
        samples: &[u8],
        source_rate: u32,
        channels: ChannelLayout,
        volume: f32,
    ) -> usize {
        self.push_raw_bytes(samples, source_rate, SampleWidth::Bits8, channels, volume)
    }

    /// Drain queued stereo frames into interleaved `output` (`[L0, R0, L1, R1, ...]`),
    /// filling any trailing underrun frames with silence (`0`).
    ///
    /// Returns the number of queued stereo frames drained before underrun.
    pub fn drain_stereo_i16(&mut self, output: &mut [i16]) -> usize {
        output.fill(0);

        let requested_frames = output.len() / 2;
        if requested_frames == 0 {
            return 0;
        }

        let available = self.buffered_frames();
        let to_read = requested_frames.min(available);

        for pair in output.as_chunks_mut::<2>().0.iter_mut().take(to_read) {
            let slot = ring_index(self.read_pos);
            let frame = self.ring[slot];
            pair[0] = frame[0];
            pair[1] = frame[1];
            self.read_pos = self.read_pos.wrapping_add(1);
        }

        to_read
    }

    /// Drain queued stereo frames and add them into interleaved `output` (`[L0, R0, ...]`)
    /// using saturating `i16` addition (`S_PaintChannels` raw stream mixing).
    ///
    /// Trailing frames past the buffered count are left unmodified. Returns the number of
    /// stereo frames mixed from the ring buffer.
    pub fn mix_into_stereo_i16(&mut self, output: &mut [i16]) -> usize {
        let requested_frames = output.len() / 2;
        if requested_frames == 0 {
            return 0;
        }

        let available = self.buffered_frames();
        let to_read = requested_frames.min(available);

        for pair in output.as_chunks_mut::<2>().0.iter_mut().take(to_read) {
            let slot = ring_index(self.read_pos);
            let frame = self.ring[slot];
            pair[0] = pair[0].saturating_add(frame[0]);
            pair[1] = pair[1].saturating_add(frame[1]);
            self.read_pos = self.read_pos.wrapping_add(1);
        }

        to_read
    }

    fn push_resampled_frames<F>(
        &mut self,
        in_frames: usize,
        source_rate: u32,
        volume: f32,
        mut read_frame: F,
    ) -> usize
    where
        F: FnMut(usize) -> [i16; 2],
    {
        let vol = f64::from(sanitize_clamped(volume, 0.0, MAX_RAW_VOLUME));
        let src_rate_u128 = u128::from(source_rate);
        let dst_rate_u128 = u128::from(self.target_rate);
        let dst_rate_f64 = f64::from(self.target_rate);
        let limit_num = u128::try_from(in_frames)
            .unwrap_or(0)
            .saturating_mul(dst_rate_u128);

        let mut written: usize = 0;
        let mut out_idx: u128 = 0;

        loop {
            let num = out_idx.saturating_mul(src_rate_u128);
            if num >= limit_num {
                break;
            }

            let src_idx = usize::try_from(num / dst_rate_u128).unwrap_or(in_frames - 1);
            let rem = u32::try_from(num % dst_rate_u128).unwrap_or(0);
            let frac = f64::from(rem) / dst_rate_f64;

            let s0 = read_frame(src_idx);
            let s1 = if src_idx + 1 < in_frames {
                read_frame(src_idx + 1)
            } else {
                s0
            };

            let (interp_l, interp_r) = lerp_stereo_frame(s0, s1, frac);
            let out_l = clamp_i32_to_i16(f64_to_i32_round(interp_l * vol));
            let out_r = clamp_i32_to_i16(f64_to_i32_round(interp_r * vol));

            let slot = ring_index(self.write_pos);
            self.ring[slot] = [out_l, out_r];
            self.write_pos = self.write_pos.wrapping_add(1);
            written += 1;
            out_idx += 1;
        }

        let max_cap = u64::try_from(MAX_RAW_SAMPLES).unwrap_or(16_384);
        if self.write_pos.wrapping_sub(self.read_pos) > max_cap {
            self.read_pos = self.write_pos.wrapping_sub(max_cap);
        }

        written
    }
}

fn read_raw_byte_frame(
    data: &[u8],
    frame_idx: usize,
    width: SampleWidth,
    channels: ChannelLayout,
) -> [i16; 2] {
    match (width, channels) {
        (SampleWidth::Bits8, ChannelLayout::Mono) => {
            let s = u8_pcm_to_i16(data[frame_idx]);
            [s, s]
        }
        (SampleWidth::Bits8, ChannelLayout::Stereo) => {
            let base = frame_idx * 2;
            [u8_pcm_to_i16(data[base]), u8_pcm_to_i16(data[base + 1])]
        }
        (SampleWidth::Bits16, ChannelLayout::Mono) => {
            let base = frame_idx * 2;
            let s = i16::from_le_bytes([data[base], data[base + 1]]);
            [s, s]
        }
        (SampleWidth::Bits16, ChannelLayout::Stereo) => {
            let base = frame_idx * 4;
            let left = i16::from_le_bytes([data[base], data[base + 1]]);
            let right = i16::from_le_bytes([data[base + 2], data[base + 3]]);
            [left, right]
        }
    }
}

fn u8_pcm_to_i16(sample: u8) -> i16 {
    (i16::from(sample) - 128) << 8
}

fn ring_index(pos: u64) -> usize {
    let mask = u64::try_from(RAW_BUFFER_MASK).unwrap_or(0);
    usize::try_from(pos & mask).unwrap_or(0)
}

// ============================================================================
// Safe Numeric Helpers (zero `as`, zero panics)
// ============================================================================

fn sanitize_clamped(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        min
    }
}

fn clamp_i32_to_i16(val: i32) -> i16 {
    let clamped = val.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    i16::try_from(clamped).unwrap_or(if val < 0 { i16::MIN } else { i16::MAX })
}

fn usize_to_f64(value: usize) -> f64 {
    let u = u64::try_from(value).unwrap_or(u64::MAX);
    let hi = u32::try_from(u >> 32).unwrap_or(u32::MAX);
    let lo = u32::try_from(u & 0xffff_ffff).unwrap_or(u32::MAX);
    f64::from(hi) * 4_294_967_296.0 + f64::from(lo)
}

fn f64_to_i32_round(v: f64) -> i32 {
    f64_to_i32_trunc(v.round())
}

fn f64_to_i32_trunc(v: f64) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    let bits = v.to_bits();
    let negative = (bits >> 63) != 0;
    let biased_exp = (bits >> 52) & 0x7ff;
    if biased_exp < 1023 {
        return 0;
    }
    let exp = biased_exp - 1023;
    if exp >= 31 {
        return if negative { i32::MIN } else { i32::MAX };
    }
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (1_u64 << 52);
    let shift = 52 - exp;
    let mag = i64::try_from(mantissa >> shift).unwrap_or(i64::from(i32::MAX));
    let signed = if negative { -mag } else { mag };
    i32::try_from(signed).unwrap_or(if negative { i32::MIN } else { i32::MAX })
}

fn f64_to_usize_trunc(v: f64) -> usize {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let biased_exp = (bits >> 52) & 0x7ff;
    if biased_exp < 1023 {
        return 0;
    }
    let exp = biased_exp - 1023;
    if exp >= 52 {
        return usize::MAX;
    }
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (1_u64 << 52);
    let shift = 52 - exp;
    usize::try_from(mantissa >> shift).unwrap_or(usize::MAX)
}
