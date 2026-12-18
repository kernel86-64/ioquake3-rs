use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::music::{
    ChannelLayout, DEFAULT_MUSIC_VOLUME, DEFAULT_SAMPLE_RATE, DopplerMode, LoopClearMode,
    LoopSoundKind, LoopSoundManager, MAX_CHANNELS, MAX_DOPPLER_SCALE, MAX_LOOP_SOUNDS,
    MAX_MUSIC_VOLUME, MAX_RAW_SAMPLES, MIN_DOPPLER_SCALE, MusicPhase, MusicTrackPlayer,
    REAL_LOOP_MASTER_VOL, RawSampleStream, SOUND_ATTENUATE, SOUND_FULLVOLUME, SPEED_OF_SOUND,
    STANDARD_LOOP_MASTER_VOL, SampleWidth, SfxHandle, SoundError, compute_doppler_scale,
};
use ioq3_sound::wav::{WAV_FORMAT_PCM, parse_wav};

fn build_pcm_wav_16(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut pcm_bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        pcm_bytes.extend_from_slice(&sample.to_le_bytes());
    }
    build_raw_wav(channels, rate, 16, &pcm_bytes)
}

fn build_pcm_wav_8(channels: u16, rate: u32, samples: &[u8]) -> Vec<u8> {
    build_raw_wav(channels, rate, 8, samples)
}

fn build_raw_wav(channels: u16, rate: u32, bits_per_sample: u16, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(36 + payload.len());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    let byte_rate = rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());

    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(payload.len()) else {
        panic!("test WAV payload length fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(payload);

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("test RIFF payload length fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn assert_approx_eq(actual: f32, expected: f32, eps: f32, context: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= eps,
        "{context}: expected {expected} +/- {eps}, got {actual} (diff = {diff})"
    );
}

// ============================================================================
// 1. MusicTrackPlayer Tests
// ============================================================================

#[test]
fn music_seamless_intro_to_loop_exact_sample_continuity() {
    let intro: [i16; 8] = [100, -100, 200, -200, 300, -300, 400, -400];
    let loop_pcm: [i16; 6] = [500, -500, 600, -600, 700, -700];

    // Single contiguous mix of 10 stereo frames at native 1:1 rate.
    let mut single = MusicTrackPlayer::new();
    single.set_volume(1.0);
    single.start_track(&intro, &loop_pcm, 22_050);
    assert!(
        single.is_playing(),
        "player should report playing after start_track"
    );
    assert_eq!(
        single.phase(),
        MusicPhase::Intro,
        "initial phase with non-empty intro must be Intro"
    );
    assert_eq!(
        single.intro_frame_count(),
        4,
        "intro should have 4 stereo frames"
    );
    assert_eq!(
        single.loop_frame_count(),
        3,
        "loop should have 3 stereo frames"
    );

    let mut one_shot = vec![0_i16; 20];
    single.mix_into_stereo_i16(&mut one_shot, 22_050);
    assert_eq!(
        single.phase(),
        MusicPhase::Looping,
        "phase must advance to Looping after intro frames are consumed"
    );

    let expected: Vec<i16> = vec![
        100, -100, 200, -200, 300, -300, 400, -400, // intro
        500, -500, 600, -600, 700, -700, // loop pass 1
        500, -500, 600, -600, 700, -700, // loop pass 2
    ];
    assert_eq!(
        one_shot, expected,
        "intro -> loop -> loop transition must have exact zero-gap sample continuity"
    );

    // Split across odd chunk sizes (3, 1, 2, 4 stereo frames) and verify identical PCM.
    let mut chunked = MusicTrackPlayer::new();
    chunked.set_volume(1.0);
    chunked.start_track(&intro, &loop_pcm, 22_050);

    let mut stitched = Vec::new();
    for (chunk_idx, frames) in [3_usize, 1, 2, 4].into_iter().enumerate() {
        let mut buf = vec![0_i16; frames * 2];
        chunked.mix_into_stereo_i16(&mut buf, 22_050);
        if chunk_idx == 0 {
            assert_eq!(
                chunked.phase(),
                MusicPhase::Intro,
                "after 3 of 4 intro frames, phase should still be Intro"
            );
        } else {
            assert_eq!(
                chunked.phase(),
                MusicPhase::Looping,
                "once all 4 intro frames are consumed, phase must be Looping"
            );
        }
        stitched.extend_from_slice(&buf);
    }

    assert_eq!(
        stitched, expected,
        "chunked mixing across intro/loop boundary must match contiguous mixing sample-for-sample"
    );
}

#[test]
fn music_empty_loop_repeats_intro_indefinitely() {
    let intro: [i16; 6] = [1000, 2000, 3000, 4000, 5000, 6000];
    let mut player = MusicTrackPlayer::new();
    player.set_volume(1.0);
    player.start_track(&intro, &[], 22_050);

    assert_eq!(
        player.phase(),
        MusicPhase::Intro,
        "empty loop should begin in Intro phase on first pass"
    );
    assert_eq!(
        player.loop_frame_count(),
        3,
        "empty loop should reuse intro's 3 frames as the loop segment"
    );

    let mut out = vec![0_i16; 18]; // 9 frames = 3 full repetitions
    player.mix_into_stereo_i16(&mut out, 22_050);
    assert_eq!(
        player.phase(),
        MusicPhase::Looping,
        "after pass 1 of intro-only track, phase should transition to Looping"
    );

    let expected = [
        1000, 2000, 3000, 4000, 5000, 6000, // pass 1
        1000, 2000, 3000, 4000, 5000, 6000, // pass 2
        1000, 2000, 3000, 4000, 5000, 6000, // pass 3
    ];
    assert_eq!(
        out, expected,
        "empty loop track should repeat intro seamlessly without gap"
    );
}

#[test]
fn music_volume_scaling_clamping_and_saturating_addition() {
    let mut player = MusicTrackPlayer::new();
    assert_approx_eq(
        player.volume(),
        DEFAULT_MUSIC_VOLUME,
        1e-6,
        "default music volume must match s_musicvolume (0.25)",
    );

    player.set_volume(-3.5);
    assert_approx_eq(
        player.volume(),
        0.0,
        1e-6,
        "negative volume must clamp to 0.0",
    );

    player.set_volume(9.0);
    assert_approx_eq(
        player.volume(),
        MAX_MUSIC_VOLUME,
        1e-6,
        "excessive volume must clamp to 2.0",
    );

    player.set_volume(f32::NAN);
    assert_approx_eq(
        player.volume(),
        0.0,
        1e-6,
        "NaN volume must sanitize to 0.0",
    );

    player.set_volume(f32::INFINITY);
    assert_approx_eq(
        player.volume(),
        0.0,
        1e-6,
        "infinite volume must sanitize to 0.0",
    );

    // Half volume scaling
    let track: [i16; 4] = [2000, -4000, 10_000, -10_000];
    player.start_track(&track, &[], 22_050);
    player.set_volume(0.5);
    let mut half_out = vec![0_i16; 4];
    player.mix_into_stereo_i16(&mut half_out, 22_050);
    assert_eq!(
        half_out,
        vec![1000, -2000, 5000, -5000],
        "volume 0.5 should halve sample amplitude"
    );

    // Zero volume leaves existing output unchanged
    player.set_volume(0.0);
    let mut preserved = vec![123, -456, 789, -321];
    player.mix_into_stereo_i16(&mut preserved, 22_050);
    assert_eq!(
        preserved,
        vec![123, -456, 789, -321],
        "volume 0.0 must not alter pre-existing output buffer"
    );

    // Saturating i16 addition with volume 2.0 into near-full-scale output
    let loud: [i16; 4] = [20_000, -20_000, 1000, -1000];
    player.start_track(&loud, &[], 22_050);
    player.set_volume(2.0);
    let mut mix_buf = vec![10_000_i16, -10_000, 500, -500];
    player.mix_into_stereo_i16(&mut mix_buf, 22_050);
    assert_eq!(
        mix_buf,
        vec![i16::MAX, i16::MIN, 2500, -2500],
        "mix_into_stereo_i16 must saturate cleanly without wrapping"
    );
}

#[test]
fn music_stop_and_restart_behavior() {
    let track_a: [i16; 4] = [1000, -1000, 2000, -2000];
    let track_b: [i16; 4] = [7000, -7000, 8000, -8000];

    let mut player = MusicTrackPlayer::new();
    player.set_volume(1.0);
    assert!(!player.is_playing(), "new player must not be playing");
    assert_eq!(
        player.phase(),
        MusicPhase::Stopped,
        "new player must start in Stopped phase"
    );

    player.start_track(&track_a, &[], 22_050);
    assert!(
        player.is_playing(),
        "player must be playing after start_track"
    );
    let mut buf = vec![0_i16; 2];
    player.mix_into_stereo_i16(&mut buf, 22_050);
    assert_eq!(
        buf,
        vec![1000, -1000],
        "first frame of track A should mix cleanly"
    );

    player.stop();
    assert!(!player.is_playing(), "stopped player must not be playing");
    assert_eq!(
        player.phase(),
        MusicPhase::Stopped,
        "stop() must transition to Stopped phase"
    );
    assert_eq!(
        player.sample_rate(),
        None,
        "stopped player should report None sample rate"
    );

    let mut untouched = vec![42_i16, -42, 99, -99];
    player.mix_into_stereo_i16(&mut untouched, 22_050);
    assert_eq!(
        untouched,
        vec![42, -42, 99, -99],
        "stopped player must leave output buffer untouched"
    );

    // Restart with track B and verify cursor starts at frame 0 in Intro phase.
    player.start_track(&track_b, &[], 22_050);
    assert!(
        player.is_playing(),
        "restarted player must report playing again"
    );
    assert_eq!(
        player.phase(),
        MusicPhase::Intro,
        "restarted player must reset phase to Intro"
    );
    let mut restarted_out = vec![0_i16; 4];
    player.mix_into_stereo_i16(&mut restarted_out, 22_050);
    assert_eq!(
        restarted_out,
        vec![7000, -7000, 8000, -8000],
        "restarted track must begin cleanly from frame 0"
    );

    // Empty track or zero sample rate stops playback cleanly.
    player.start_track(&[], &[], 22_050);
    assert_eq!(
        player.phase(),
        MusicPhase::Stopped,
        "starting empty intro and empty loop must stop playback"
    );
    player.start_track(&track_a, &[], 0);
    assert_eq!(
        player.phase(),
        MusicPhase::Stopped,
        "starting track with sample_rate == 0 must stop playback"
    );
}

#[test]
fn music_linear_resampling_22050_to_44100_and_cross_boundary() {
    // 2 stereo intro frames + 2 stereo loop frames at 22050 Hz -> 44100 Hz (exact 2x upsample)
    let intro: [i16; 4] = [0, 1000, 1000, 2000];
    let loop_pcm: [i16; 4] = [2000, 3000, 0, 1000];

    let mut player = MusicTrackPlayer::new();
    player.set_volume(1.0);
    player.start_track(&intro, &loop_pcm, 22_050);

    // 8 output stereo frames at 44100 Hz cover all 2 intro frames + all 2 loop frames.
    let mut out = vec![0_i16; 16];
    player.mix_into_stereo_i16(&mut out, 44_100);

    let expected = vec![
        0, 1000, // pos 0.0 -> intro[0]
        500, 1500, // pos 0.5 -> midpoint(intro[0], intro[1])
        1000, 2000, // pos 1.0 -> intro[1]
        1500, 2500, // pos 1.5 -> midpoint(intro[1], loop[0]) seamless cross-boundary
        2000, 3000, // pos 0.0 (loop) -> loop[0]
        1000, 2000, // pos 0.5 (loop) -> midpoint(loop[0], loop[1])
        0, 1000, // pos 1.0 (loop) -> loop[1]
        1000, 2000, // pos 1.5 (loop) -> midpoint(loop[1], loop[0]) seamless wraparound
    ];
    assert_eq!(
        out, expected,
        "22050 -> 44100 linear resampling must produce exact midpoints including intro->loop and loop wrap"
    );
    assert_eq!(
        player.phase(),
        MusicPhase::Looping,
        "player should be in Looping phase after 8 upsampled output frames"
    );
}

#[test]
fn music_start_from_wav_bytes_stereo_mono_and_error_isolation() {
    let intro_wav = build_pcm_wav_16(2, 22_050, &[1000, -1000, 2000, -2000]);
    let loop_wav = build_pcm_wav_8(1, 22_050, &[128, 192]); // mono 8-bit: [0, 16384]

    let mut player = MusicTrackPlayer::new();
    player.set_volume(1.0);
    let Ok(()) = player.start_from_wav_bytes(&intro_wav, Some(&loop_wav)) else {
        panic!("valid intro + loop WAV bytes should decode cleanly");
    };
    assert_eq!(
        player.phase(),
        MusicPhase::Intro,
        "WAV track pair should begin in Intro"
    );

    // Invalid WAV must return Err and NOT clobber the active track.
    let bad = player.start_from_wav_bytes(b"NOT_A_WAV", None);
    assert_eq!(
        bad,
        Err(SoundError::InvalidRiffHeader),
        "malformed WAV must return InvalidRiffHeader"
    );
    assert_eq!(
        player.phase(),
        MusicPhase::Intro,
        "failed start_from_wav_bytes must leave active track intact"
    );

    let mut out = vec![0_i16; 8];
    player.mix_into_stereo_i16(&mut out, 22_050);
    assert_eq!(
        out,
        vec![1000, -1000, 2000, -2000, 0, 0, 16_384, 16_384],
        "stereo 16-bit intro should transition cleanly into mono 8-bit loop expanded to stereo"
    );
}

struct LoadedAssetPair {
    name: &'static str,
    intro: Vec<u8>,
    loop_bytes: Option<Vec<u8>>,
}

#[test]
fn music_empty_intro_with_non_empty_loop_and_mono_downsampling() {
    let loop_pcm: [i16; 6] = [100, -100, 200, -200, 300, -300];
    let mut player = MusicTrackPlayer::new();
    player.set_volume(1.0);
    player.start_track(&[], &loop_pcm, 22_050);

    assert!(
        player.is_playing(),
        "empty intro with non-empty loop should still play"
    );
    assert_eq!(
        player.phase(),
        MusicPhase::Looping,
        "empty intro with non-empty loop must start directly in Looping phase"
    );
    let mut out = vec![0_i16; 8];
    player.mix_into_stereo_i16(&mut out, 22_050);
    assert_eq!(
        out,
        vec![100, -100, 200, -200, 300, -300, 100, -100],
        "loop-only track should wrap seamlessly"
    );

    // Mono track downsampling 44100 Hz -> 22050 Hz (step = 2.0) across odd-length intro.
    player.start_mono_track(&[100, 200, 300], &[400, 500, 600], 44_100);
    assert_eq!(
        player.sample_rate(),
        Some(44_100),
        "sample_rate should report 44100 Hz"
    );
    let mut down = vec![0_i16; 8];
    player.mix_into_stereo_i16(&mut down, 22_050);
    assert_eq!(
        down,
        vec![100, 100, 300, 300, 500, 500, 400, 400],
        "44100 -> 22050 downsampling across odd-length intro must preserve phase overshoot into loop"
    );
}

#[test]
fn music_real_q3a_asset_decode_and_multi_frame_stereo_mix() {
    let baseq3 = Path::new("/mnt/TOSHIBA2TB/Games/q3a/baseq3");
    if !baseq3.is_dir() {
        return;
    }

    let Ok(pak) = PakSet::open(baseq3) else {
        panic!("should open baseq3 pk3 archives");
    };

    // Prefer authentic Q3A background music tracks when present in retail pak0.pk3,
    // falling back to real ambient/intro WAVs from the same pak0.pk3 if stripped.
    let music_candidates = [
        ("music/sonic1.wav", None),
        ("music/fla22k_02.wav", None),
        (
            "music/fla22k_01_intro.wav",
            Some("music/fla22k_01_loop.wav"),
        ),
        (
            "sound/feedback/intro_01.wav",
            Some("sound/world/ambience03.wav"),
        ),
        ("sound/world/lava1.wav", None),
    ];

    let mut loaded_pair: Option<LoadedAssetPair> = None;
    for (intro_path, loop_path) in music_candidates {
        let Ok(maybe_intro) = pak.read_file(intro_path) else {
            panic!("pk3 read should not error for {intro_path}");
        };
        let Some(intro_bytes) = maybe_intro else {
            continue;
        };
        let loop_bytes = match loop_path {
            Some(lp) => {
                let Ok(maybe_lp) = pak.read_file(lp) else {
                    panic!("pk3 read should not error for {lp}");
                };
                maybe_lp
            }
            None => None,
        };
        loaded_pair = Some(LoadedAssetPair {
            name: intro_path,
            intro: intro_bytes,
            loop_bytes,
        });
        break;
    }

    let Some(LoadedAssetPair {
        name: chosen_name,
        intro: intro_bytes,
        loop_bytes,
    }) = loaded_pair
    else {
        return;
    };

    let Ok((info, _)) = parse_wav(&intro_bytes) else {
        panic!("real Q3A asset {chosen_name} should parse as valid WAV");
    };
    assert!(
        info.samples > 0 && info.rate > 0,
        "real Q3A asset {chosen_name} should have positive frame count and sample rate"
    );

    let mut player = MusicTrackPlayer::new();
    player.set_volume(DEFAULT_MUSIC_VOLUME);
    let Ok(()) = player.start_from_wav_bytes(&intro_bytes, loop_bytes.as_deref()) else {
        panic!("MusicTrackPlayer should load real Q3A asset {chosen_name}");
    };
    assert!(
        player.is_playing(),
        "MusicTrackPlayer should be playing after loading {chosen_name}"
    );

    // Mix multiple stereo frames at 44100 Hz (resampling from 22050 Hz) and verify audio energy
    // without hard clipping at default s_musicvolume (0.25).
    let mut non_zero_samples: usize = 0;
    let mut peak_abs: u16 = 0;
    let mut clipped_samples: usize = 0;
    let mut buf = vec![0_i16; 2048]; // 1024 stereo frames per slice

    for _ in 0..8 {
        buf.fill(0);
        player.mix_into_stereo_i16(&mut buf, 44_100);
        for &sample in &buf {
            if sample != 0 {
                non_zero_samples += 1;
            }
            let mag = sample.unsigned_abs();
            if mag > peak_abs {
                peak_abs = mag;
            }
            if sample == i16::MAX || sample == i16::MIN {
                clipped_samples += 1;
            }
        }
    }

    assert!(
        non_zero_samples > 0,
        "multi-frame stereo mix of real Q3A asset {chosen_name} must produce non-zero audio"
    );
    assert!(
        peak_abs > 0 && peak_abs <= 16_384,
        "at s_musicvolume=0.25, peak amplitude of {chosen_name} ({peak_abs}) should stay well within i16 headroom"
    );
    assert_eq!(
        clipped_samples, 0,
        "at s_musicvolume=0.25, real Q3A asset {chosen_name} should mix without clipping"
    );
}

// ============================================================================
// 2. LoopSoundManager Tests
// ============================================================================

#[test]
fn loop_manager_add_clear_and_stop_respect_standard_vs_real_kinds() {
    let mut mgr = LoopSoundManager::new();
    assert_eq!(
        mgr.entries().len(),
        MAX_LOOP_SOUNDS,
        "manager must allocate MAX_LOOP_SOUNDS (1024) slots"
    );
    assert_eq!(
        mgr.active_count(),
        0,
        "new manager should have 0 active loops"
    );

    mgr.add_looping_sound(
        10,
        [20.0, 0.0, 0.0],
        [0.0; 3],
        SfxHandle(1),
        LoopSoundKind::Standard,
    );
    mgr.add_looping_sound(
        20,
        [30.0, 0.0, 0.0],
        [0.0; 3],
        SfxHandle(2),
        LoopSoundKind::Real,
    );
    // Out-of-range entities must be ignored safely.
    mgr.add_looping_sound(
        -1,
        [0.0; 3],
        [0.0; 3],
        SfxHandle(3),
        LoopSoundKind::Standard,
    );
    mgr.add_looping_sound(
        1024,
        [0.0; 3],
        [0.0; 3],
        SfxHandle(3),
        LoopSoundKind::Standard,
    );

    assert_eq!(
        mgr.active_count(),
        2,
        "only valid in-range entities should be active"
    );

    // TransientOnly clears Standard but preserves Real.
    mgr.clear_looping_sounds(LoopClearMode::TransientOnly);
    assert_eq!(
        mgr.active_count(),
        1,
        "TransientOnly clear must remove Standard loop and keep Real loop"
    );
    let Some(e10) = mgr.entry(10) else {
        panic!("entity 10 should exist");
    };
    let Some(e20) = mgr.entry(20) else {
        panic!("entity 20 should exist");
    };
    assert!(
        !e10.active,
        "Standard entity 10 must be inactive after TransientOnly"
    );
    assert!(
        e20.active,
        "Real entity 20 must remain active after TransientOnly"
    );

    // stop_looping_sound stops a specific Real loop.
    mgr.stop_looping_sound(20);
    assert_eq!(
        mgr.active_count(),
        0,
        "stop_looping_sound must deactivate entity 20"
    );

    // KillAll clears both Standard and Real.
    mgr.add_looping_sound(
        5,
        [10.0, 0.0, 0.0],
        [0.0; 3],
        SfxHandle(1),
        LoopSoundKind::Standard,
    );
    mgr.add_looping_sound(
        6,
        [10.0, 0.0, 0.0],
        [0.0; 3],
        SfxHandle(2),
        LoopSoundKind::Real,
    );
    mgr.clear_looping_sounds(LoopClearMode::KillAll);
    assert_eq!(
        mgr.active_count(),
        0,
        "KillAll must clear both Standard and Real looping sounds"
    );
}

#[test]
fn loop_manager_merges_same_sfx_choosing_loudest_and_closest_origin() {
    let mut mgr = LoopSoundManager::new();
    let shared_sfx = SfxHandle(7);
    let other_sfx = SfxHandle(9);

    // Entity 1: far away (quieter)
    mgr.add_looping_sound(
        1,
        [600.0, 0.0, 0.0],
        [0.0; 3],
        shared_sfx,
        LoopSoundKind::Standard,
    );
    // Entity 2: close on the right (loudest!)
    mgr.add_looping_sound(
        2,
        [0.0, -50.0, 0.0],
        [0.0; 3],
        shared_sfx,
        LoopSoundKind::Standard,
    );
    // Entity 3: close on the left (same loudness as entity 2, slightly farther at 60 units)
    mgr.add_looping_sound(
        3,
        [0.0, 60.0, 0.0],
        [0.0; 3],
        shared_sfx,
        LoopSoundKind::Standard,
    );
    // Entity 4: distinct sfx, should NOT merge with shared_sfx
    mgr.add_looping_sound(
        4,
        [40.0, 0.0, 0.0],
        [0.0; 3],
        other_sfx,
        LoopSoundKind::Real,
    );

    // Listener at origin facing +X, right = -Y (`[0, -1, 0]`).
    let loops = mgr.spatialize_looping_sounds(
        [0.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0; 3],
        DopplerMode::Enabled,
    );

    assert_eq!(
        loops.len(),
        2,
        "three stationary same-sfx loops plus one distinct sfx must yield 2 merged channels"
    );

    let Some(merged) = loops.iter().find(|l| l.sfx_id == shared_sfx) else {
        panic!("merged channel for shared_sfx must be present");
    };
    assert_eq!(
        merged.merge_count, 3,
        "all three stationary instances of shared_sfx must merge"
    );
    assert_eq!(
        merged.entity_num, 2,
        "tie-broken closest full-volume emitter (entity 2 at 50u vs entity 3 at 60u) must win representative"
    );
    assert_eq!(
        merged.origin,
        [0.0, -50.0, 0.0],
        "merged origin must match the closest/loudest representative"
    );
    assert!(
        merged.left_vol > STANDARD_LOOP_MASTER_VOL && merged.right_vol > STANDARD_LOOP_MASTER_VOL,
        "merged stereo gains must sum contributions from all three emitters (L={}, R={})",
        merged.left_vol,
        merged.right_vol
    );
    assert!(
        merged.left_vol <= 255 && merged.right_vol <= 255,
        "merged stereo gains must clamp to 0..=255"
    );

    let Some(distinct) = loops.iter().find(|l| l.sfx_id == other_sfx) else {
        panic!("distinct other_sfx channel must be present");
    };
    assert_eq!(
        distinct.merge_count, 1,
        "distinct sfx should have merge_count == 1"
    );
    // Verify seamless conversion to crate::dma::LoopChannel.
    let dma_ch = distinct.to_loop_channel();
    assert_eq!(
        dma_ch.sfx, other_sfx,
        "to_loop_channel must preserve sfx handle"
    );
    assert_eq!(
        dma_ch.left_vol, distinct.left_vol,
        "to_loop_channel must preserve left_vol"
    );
}

#[test]
fn loop_manager_stereo_panning_left_right_and_center() {
    let listener_origin = [0.0_f32, 0.0, 0.0];
    let listener_right = [0.0_f32, -1.0, 0.0]; // Q3A +X forward, +Y left, -Y right

    // Hard right (+listener_right) within SOUND_FULLVOLUME
    let mut mgr = LoopSoundManager::new();
    mgr.add_looping_sound(
        1,
        [0.0, -40.0, 0.0],
        [0.0; 3],
        SfxHandle(1),
        LoopSoundKind::Standard,
    );
    let right_only = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Disabled,
    );
    assert_eq!(right_only.len(), 1, "right-pan source should be audible");
    assert_eq!(
        right_only[0].left_vol, 0,
        "hard-right source should have 0 left gain"
    );
    assert_eq!(
        right_only[0].right_vol, STANDARD_LOOP_MASTER_VOL,
        "hard-right Standard source within SOUND_FULLVOLUME should hit full 127 right gain"
    );

    // Hard left (-listener_right) with Real loop (master volume 90)
    mgr.clear_looping_sounds(LoopClearMode::KillAll);
    mgr.add_looping_sound(
        2,
        [0.0, 40.0, 0.0],
        [0.0; 3],
        SfxHandle(2),
        LoopSoundKind::Real,
    );
    let left_only = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Disabled,
    );
    assert_eq!(left_only.len(), 1, "left-pan source should be audible");
    assert_eq!(
        left_only[0].left_vol, REAL_LOOP_MASTER_VOL,
        "hard-left Real source within SOUND_FULLVOLUME should hit full 90 left gain"
    );
    assert_eq!(
        left_only[0].right_vol, 0,
        "hard-left source should have 0 right gain"
    );
}

#[test]
fn loop_manager_distance_falloff_to_zero_past_cutoff_and_max_channel_cap() {
    let listener_origin = [0.0_f32, 0.0, 0.0];
    let listener_right = [0.0_f32, -1.0, 0.0];
    let mut mgr = LoopSoundManager::new();

    // Monotonic decay from SOUND_FULLVOLUME (80) down to cutoff (80 + 1/0.0008 = 1330).
    let cutoff = SOUND_FULLVOLUME + (1.0 / SOUND_ATTENUATE);
    let mut prev_vol = i32::MAX;
    for dist in [40.0_f32, 80.0, 300.0, 700.0, 1100.0] {
        mgr.clear_looping_sounds(LoopClearMode::KillAll);
        mgr.add_looping_sound(
            3,
            [dist, 0.0, 0.0],
            [0.0; 3],
            SfxHandle(3),
            LoopSoundKind::Standard,
        );
        let res = mgr.spatialize_looping_sounds(
            listener_origin,
            listener_right,
            [0.0; 3],
            DopplerMode::Disabled,
        );
        assert_eq!(
            res.len(),
            1,
            "source at distance {dist} (< cutoff {cutoff}) must be audible"
        );
        assert_eq!(
            res[0].left_vol, res[0].right_vol,
            "dead-ahead source at {dist} must have equal stereo gains"
        );
        assert!(
            res[0].left_vol <= prev_vol,
            "volume must decrease monotonically with distance (at {dist}: {} > {prev_vol})",
            res[0].left_vol
        );
        prev_vol = res[0].left_vol;
    }

    // At and beyond cutoff (>= 1330.0 units), sound attenuates to zero and is culled.
    for dist in [cutoff, cutoff + 500.0] {
        mgr.clear_looping_sounds(LoopClearMode::KillAll);
        mgr.add_looping_sound(
            4,
            [dist, 0.0, 0.0],
            [0.0; 3],
            SfxHandle(4),
            LoopSoundKind::Standard,
        );
        let res = mgr.spatialize_looping_sounds(
            listener_origin,
            listener_right,
            [0.0; 3],
            DopplerMode::Disabled,
        );
        assert!(
            res.is_empty(),
            "source at distance {dist} (>= cutoff {cutoff}) must fall to zero and be culled"
        );
    }

    // More than MAX_CHANNELS distinct audible sfx handles must cap output at MAX_CHANNELS.
    mgr.clear_looping_sounds(LoopClearMode::KillAll);
    for idx in 0..(MAX_CHANNELS + 20) {
        let Ok(ent) = i32::try_from(idx) else {
            panic!("channel index fits in i32");
        };
        mgr.add_looping_sound(
            ent,
            [50.0, 0.0, 0.0],
            [0.0; 3],
            SfxHandle(idx + 1),
            LoopSoundKind::Standard,
        );
    }
    let capped = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Disabled,
    );
    assert_eq!(
        capped.len(),
        MAX_CHANNELS,
        "spatialized loop output must cap at MAX_CHANNELS (96)"
    );
}

#[test]
fn loop_manager_doppler_approaching_receding_and_real_exemption() {
    let listener_origin = [0.0_f32, 0.0, 0.0];
    let listener_right = [0.0_f32, -1.0, 0.0];

    let mut mgr = LoopSoundManager::new();
    let rocket_sfx = SfxHandle(10);

    // Entity 1: approaching rocket at +400 X moving at -1200 X (toward listener)
    mgr.add_looping_sound(
        1,
        [400.0, 0.0, 0.0],
        [-1200.0, 0.0, 0.0],
        rocket_sfx,
        LoopSoundKind::Standard,
    );
    // Entity 2: receding rocket at +400 X moving at +1200 X (away from listener)
    // Same sfx_id as entity 1, yet Doppler-active emitters must NOT merge with each other!
    mgr.add_looping_sound(
        2,
        [400.0, 0.0, 0.0],
        [1200.0, 0.0, 0.0],
        rocket_sfx,
        LoopSoundKind::Standard,
    );
    // Entity 3: Real loop with velocity — Real loops must ignore Doppler (scale == 1.0)
    mgr.add_looping_sound(
        3,
        [200.0, 0.0, 0.0],
        [-2000.0, 0.0, 0.0],
        SfxHandle(11),
        LoopSoundKind::Real,
    );

    let spatialized = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Enabled,
    );
    assert_eq!(
        spatialized.len(),
        3,
        "approaching and receding Doppler loops with same sfx_id must remain distinct"
    );

    let Some(approaching) = spatialized.iter().find(|l| l.entity_num == 1) else {
        panic!("approaching entity 1 must be present");
    };
    let Some(receding) = spatialized.iter().find(|l| l.entity_num == 2) else {
        panic!("receding entity 2 must be present");
    };
    let Some(real_loop) = spatialized.iter().find(|l| l.entity_num == 3) else {
        panic!("Real entity 3 must be present");
    };

    let expected_approach = SPEED_OF_SOUND / (SPEED_OF_SOUND - 1200.0);
    let expected_recede = SPEED_OF_SOUND / (SPEED_OF_SOUND + 1200.0);
    assert!(
        approaching.doppler_scale > 1.0,
        "approaching emitter must raise pitch (> 1.0), got {}",
        approaching.doppler_scale
    );
    assert_approx_eq(
        approaching.doppler_scale,
        expected_approach,
        1e-5,
        "approaching Doppler scale must match SPEED_OF_SOUND / (c - v)",
    );
    assert!(
        receding.doppler_scale < 1.0,
        "receding emitter must lower pitch (< 1.0), got {}",
        receding.doppler_scale
    );
    assert_approx_eq(
        receding.doppler_scale,
        expected_recede,
        1e-5,
        "receding Doppler scale must match SPEED_OF_SOUND / (c + v)",
    );
    assert_approx_eq(
        real_loop.doppler_scale,
        1.0,
        1e-6,
        "Real looping sounds must keep doppler_scale == 1.0",
    );
}

#[test]
fn loop_manager_doppler_continuity_disabled_mode_and_clamping() {
    let listener_origin = [0.0_f32, 0.0, 0.0];
    let listener_right = [0.0_f32, -1.0, 0.0];
    let rocket_sfx = SfxHandle(10);

    let mut mgr = LoopSoundManager::new();
    mgr.add_looping_sound(
        1,
        [400.0, 0.0, 0.0],
        [-1200.0, 0.0, 0.0],
        rocket_sfx,
        LoopSoundKind::Standard,
    );
    let _ = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Enabled,
    );

    // Frame 2 continuity: TransientOnly clear + re-add preserves previous doppler_scale in old_doppler_scale.
    let expected_frame1 = SPEED_OF_SOUND / (SPEED_OF_SOUND - 1200.0);
    mgr.clear_looping_sounds(LoopClearMode::TransientOnly);
    mgr.add_looping_sound(
        1,
        [300.0, 0.0, 0.0],
        [-2400.0, 0.0, 0.0],
        rocket_sfx,
        LoopSoundKind::Standard,
    );
    let frame2 = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [0.0; 3],
        DopplerMode::Enabled,
    );
    let Some(ent1_f2) = frame2.iter().find(|l| l.entity_num == 1) else {
        panic!("entity 1 must be present on frame 2");
    };
    assert_approx_eq(
        ent1_f2.old_doppler_scale,
        expected_frame1,
        1e-5,
        "old_doppler_scale must carry over frame 1's doppler_scale",
    );
    assert_approx_eq(
        ent1_f2.doppler_scale,
        SPEED_OF_SOUND / (SPEED_OF_SOUND - 2400.0),
        1e-5,
        "frame 2 doppler_scale must reflect updated velocity",
    );

    // DopplerMode::Disabled forces 1.0 regardless of velocity.
    let disabled = mgr.spatialize_looping_sounds(
        listener_origin,
        listener_right,
        [1000.0, 0.0, 0.0],
        DopplerMode::Disabled,
    );
    for ch in &disabled {
        assert_approx_eq(
            ch.doppler_scale,
            1.0,
            1e-6,
            "DopplerMode::Disabled must force doppler_scale == 1.0",
        );
    }

    // Pure helper edge cases: clamping [0.5, 2.0], perpendicular, co-moving, listener motion.
    assert_approx_eq(
        compute_doppler_scale([0.0; 3], [0.0; 3], [500.0, 0.0, 0.0], [-20_000.0, 0.0, 0.0]),
        MAX_DOPPLER_SCALE,
        1e-6,
        "supersonic approach must clamp to MAX_DOPPLER_SCALE (2.0)",
    );
    assert_approx_eq(
        compute_doppler_scale([0.0; 3], [0.0; 3], [500.0, 0.0, 0.0], [20_000.0, 0.0, 0.0]),
        MIN_DOPPLER_SCALE,
        1e-6,
        "extreme recession must clamp to MIN_DOPPLER_SCALE (0.5)",
    );
    assert_approx_eq(
        compute_doppler_scale([0.0; 3], [0.0; 3], [500.0, 0.0, 0.0], [0.0, 5000.0, 0.0]),
        1.0,
        1e-6,
        "perpendicular motion must produce zero Doppler shift (1.0)",
    );
    assert_approx_eq(
        compute_doppler_scale(
            [0.0; 3],
            [1000.0, 0.0, 0.0],
            [500.0, 0.0, 0.0],
            [1000.0, 0.0, 0.0],
        ),
        1.0,
        1e-6,
        "co-moving listener and source must produce zero Doppler shift (1.0)",
    );
    assert!(
        compute_doppler_scale([0.0; 3], [1500.0, 0.0, 0.0], [500.0, 0.0, 0.0], [0.0; 3]) > 1.0,
        "listener approaching stationary emitter must produce scale > 1.0"
    );
    assert!(
        compute_doppler_scale([0.0; 3], [-1500.0, 0.0, 0.0], [500.0, 0.0, 0.0], [0.0; 3]) < 1.0,
        "listener receding from stationary emitter must produce scale < 1.0"
    );
}

// ============================================================================
// 3. RawSampleStream Tests (S_RawSamples)
// ============================================================================

#[test]
fn raw_stream_roq_22050_mono_and_stereo_push_to_44100_stereo_drain() {
    // Mono 22050 Hz RoQ-style 16-bit PCM -> 44100 Hz stereo
    let mut mono_stream = RawSampleStream::new(44_100);
    assert_eq!(
        mono_stream.target_rate(),
        44_100,
        "stream should store target_rate 44100"
    );
    assert_eq!(
        mono_stream.capacity_frames(),
        MAX_RAW_SAMPLES,
        "ring capacity must equal MAX_RAW_SAMPLES (16384)"
    );

    let mono_in: [i16; 4] = [0, 1000, 2000, 4000];
    let pushed = mono_stream.push_i16(&mono_in, 22_050, ChannelLayout::Mono, 1.0);
    assert_eq!(
        pushed, 8,
        "4 frames at 22050 Hz resampled to 44100 Hz must push 8 stereo frames"
    );
    assert_eq!(
        mono_stream.buffered_frames(),
        8,
        "buffered_frames should match pushed count"
    );

    let mut mono_out = vec![0_i16; 16];
    let drained = mono_stream.drain_stereo_i16(&mut mono_out);
    assert_eq!(drained, 8, "should drain all 8 queued stereo frames");
    assert!(
        mono_stream.is_empty(),
        "stream should be empty after draining all frames"
    );

    let expected_mono = vec![
        0, 0, // 0.0
        500, 500, // 0.5
        1000, 1000, // 1.0
        1500, 1500, // 1.5
        2000, 2000, // 2.0
        3000, 3000, // 2.5
        4000, 4000, // 3.0
        4000, 4000, // 3.5 (clamped at chunk end)
    ];
    assert_eq!(
        mono_out, expected_mono,
        "22050 Hz mono push -> 44100 Hz stereo drain must interpolate linearly and duplicate to L/R"
    );

    // Stereo 22050 Hz RoQ-style 16-bit PCM -> 44100 Hz stereo with volume 0.5
    let mut stereo_stream = RawSampleStream::new(44_100);
    let stereo_in: [i16; 6] = [1000, -1000, 3000, -3000, 5000, -5000];
    let pushed_st = stereo_stream.push_i16(&stereo_in, 22_050, ChannelLayout::Stereo, 0.5);
    assert_eq!(
        pushed_st, 6,
        "3 stereo frames at 22050 Hz resampled to 44100 Hz must push 6 stereo frames"
    );

    let mut stereo_out = vec![0_i16; 12];
    let drained_st = stereo_stream.drain_stereo_i16(&mut stereo_out);
    assert_eq!(drained_st, 6, "should drain all 6 stereo frames");
    let expected_stereo = vec![
        500, -500, // 0.0 * 0.5
        1000, -1000, // 0.5 * 0.5
        1500, -1500, // 1.0 * 0.5
        2000, -2000, // 1.5 * 0.5
        2500, -2500, // 2.0 * 0.5
        2500, -2500, // 2.5 * 0.5
    ];
    assert_eq!(
        stereo_out, expected_stereo,
        "22050 Hz stereo push with volume 0.5 must preserve L/R separation and linear interpolation"
    );
}

#[test]
fn raw_stream_8bit_and_16bit_bytes_arbitrary_rates() {
    // 11025 Hz unsigned 8-bit stereo -> 44100 Hz (4x upsampling)
    let mut stream = RawSampleStream::new(44_100);
    // Frame 0: L=128 (0), R=255 (+32512); Frame 1: L=0 (-32768), R=128 (0)
    let raw_u8 = [128_u8, 255, 0, 128];
    let written = stream.push_raw_bytes(
        &raw_u8,
        11_025,
        SampleWidth::Bits8,
        ChannelLayout::Stereo,
        1.0,
    );
    assert_eq!(
        written, 8,
        "2 frames at 11025 Hz -> 44100 Hz must produce 8 stereo frames"
    );

    let mut out = vec![0_i16; 16];
    let drained = stream.drain_stereo_i16(&mut out);
    assert_eq!(drained, 8, "should drain all 8 upsampled 8-bit frames");
    assert_eq!(
        (out[0], out[1]),
        (0, 32_512),
        "first frame must match decoded unsigned 8-bit PCM"
    );
    assert_eq!(
        (out[8], out[9]),
        (-32_768, 0),
        "frame 4 (t=1.0) must match second input frame"
    );
    assert!(
        out[2] < 0 && out[2] > -32_768 && out[3] < 32_512 && out[3] > 0,
        "interpolated quarter-step frame must lie strictly between endpoints"
    );

    // 44100 Hz 16-bit LE mono -> 22050 Hz downsampling via push_raw_bytes
    let mut down = RawSampleStream::new(DEFAULT_SAMPLE_RATE);
    let src_i16: [i16; 6] = [100, 200, 300, 400, 500, 600];
    let mut raw_i16_bytes = Vec::with_capacity(src_i16.len() * 2);
    for s in src_i16 {
        raw_i16_bytes.extend_from_slice(&s.to_le_bytes());
    }
    let down_written = down.push_raw_bytes(
        &raw_i16_bytes,
        44_100,
        SampleWidth::Bits16,
        ChannelLayout::Mono,
        1.0,
    );
    assert_eq!(
        down_written, 3,
        "6 frames at 44100 Hz -> 22050 Hz must produce 3 stereo frames"
    );
    let mut down_out = vec![0_i16; 6];
    let down_drained = down.drain_stereo_i16(&mut down_out);
    assert_eq!(down_drained, 3, "should drain 3 downsampled frames");
    assert_eq!(
        down_out,
        vec![100, 100, 300, 300, 500, 500],
        "2x downsampling must pick even-indexed source frames"
    );
}

#[test]
fn raw_stream_ring_wraparound_and_overflow_retention() {
    let mut stream = RawSampleStream::new(22_050);

    // Push and drain across multiple wraparounds (> 2 * MAX_RAW_SAMPLES = 32768 frames).
    let chunk_frames = 5000_usize;
    let mut next_val: i32 = 1;
    for cycle in 0..8_usize {
        let mut input = Vec::with_capacity(chunk_frames * 2);
        for _ in 0..chunk_frames {
            let l = i16::try_from((next_val % 30_000) + 1).unwrap_or(1);
            let r = -l;
            input.push(l);
            input.push(r);
            next_val += 1;
        }
        let pushed = stream.push_i16(&input, 22_050, ChannelLayout::Stereo, 1.0);
        assert_eq!(
            pushed, chunk_frames,
            "cycle {cycle}: pushed count must equal chunk_frames"
        );

        let mut drained_buf = vec![0_i16; chunk_frames * 2];
        let drained = stream.drain_stereo_i16(&mut drained_buf);
        assert_eq!(
            drained, chunk_frames,
            "cycle {cycle}: drained count must equal chunk_frames"
        );
        assert_eq!(
            drained_buf, input,
            "cycle {cycle}: ring wraparound must preserve samples bit-for-bit"
        );
    }
    assert!(
        stream.total_written_frames() > u64::try_from(MAX_RAW_SAMPLES * 2).unwrap_or(0),
        "test must have exercised multiple full ring wraparounds"
    );

    // Overflow test: push MAX_RAW_SAMPLES + 512 frames without draining.
    stream.clear();
    let total_frames = MAX_RAW_SAMPLES + 512;
    let mut big_input = Vec::with_capacity(total_frames * 2);
    for idx in 0..total_frames {
        let sample = i16::try_from(idx % 32_000).unwrap_or(0);
        big_input.push(sample);
        big_input.push(-sample);
    }
    let pushed = stream.push_i16(&big_input, 22_050, ChannelLayout::Stereo, 1.0);
    assert_eq!(
        pushed, total_frames,
        "push_i16 should report all written frames"
    );
    assert_eq!(
        stream.buffered_frames(),
        MAX_RAW_SAMPLES,
        "buffered_frames must cap at MAX_RAW_SAMPLES on overflow"
    );

    let mut retained = vec![0_i16; MAX_RAW_SAMPLES * 2];
    let drained = stream.drain_stereo_i16(&mut retained);
    assert_eq!(
        drained, MAX_RAW_SAMPLES,
        "drain after overflow must return MAX_RAW_SAMPLES frames"
    );
    assert_eq!(
        retained,
        big_input[512 * 2..],
        "overflow must drop oldest 512 frames and retain the most recent MAX_RAW_SAMPLES frames"
    );
}

#[test]
fn raw_stream_empty_underrun_silence_and_saturating_mix() {
    let mut stream = RawSampleStream::new(44_100);

    // Empty stream drain must overwrite non-zero sentinel buffer with silence.
    let mut silence_out = vec![12_345_i16; 16];
    let drained = stream.drain_stereo_i16(&mut silence_out);
    assert_eq!(drained, 0, "empty stream must drain 0 frames");
    assert!(
        silence_out.iter().all(|&s| s == 0),
        "empty underrun drain must fill entire output with silence (0)"
    );

    // Partial drain: 2 queued frames drained into a 5-frame buffer -> trailing 3 frames are silence.
    let _ = stream.push_i16(
        &[1000, -1000, 2000, -2000],
        44_100,
        ChannelLayout::Stereo,
        1.0,
    );
    let mut partial = vec![999_i16; 10];
    let drained_partial = stream.drain_stereo_i16(&mut partial);
    assert_eq!(
        drained_partial, 2,
        "partial drain should report exactly 2 drained frames"
    );
    assert_eq!(
        partial,
        vec![1000, -1000, 2000, -2000, 0, 0, 0, 0, 0, 0],
        "partial drain must pad underrun tail with silence"
    );

    // mix_into_stereo_i16 saturates and leaves trailing frames untouched on underrun.
    let _ = stream.push_i16(&[25_000, -25_000], 44_100, ChannelLayout::Stereo, 1.0);
    let mut mix_target = vec![20_000_i16, -20_000, 777, -777];
    let mixed = stream.mix_into_stereo_i16(&mut mix_target);
    assert_eq!(mixed, 1, "mix_into_stereo_i16 should mix 1 buffered frame");
    assert_eq!(
        mix_target,
        vec![i16::MAX, i16::MIN, 777, -777],
        "mix_into_stereo_i16 must saturate active frames and leave underrun tail unchanged"
    );
}

#[test]
fn raw_stream_format_helpers_zero_rate_and_u8_push() {
    assert_eq!(
        ChannelLayout::from_count(1),
        Some(ChannelLayout::Mono),
        "1 channel maps to Mono"
    );
    assert_eq!(
        ChannelLayout::from_count(2),
        Some(ChannelLayout::Stereo),
        "2 channels maps to Stereo"
    );
    assert_eq!(
        ChannelLayout::from_count(4),
        None,
        "unsupported channel count returns None"
    );
    assert_eq!(
        SampleWidth::from_bytes(1),
        Some(SampleWidth::Bits8),
        "1 byte maps to Bits8"
    );
    assert_eq!(
        SampleWidth::from_bytes(2),
        Some(SampleWidth::Bits16),
        "2 bytes maps to Bits16"
    );
    assert_eq!(
        SampleWidth::from_bytes(4),
        None,
        "unsupported sample width returns None"
    );

    let mut stream = RawSampleStream::new(0);
    assert_eq!(
        stream.target_rate(),
        DEFAULT_SAMPLE_RATE,
        "zero target rate must fall back to DEFAULT_SAMPLE_RATE"
    );
    stream.set_target_rate(0);
    assert_eq!(
        stream.target_rate(),
        DEFAULT_SAMPLE_RATE,
        "set_target_rate(0) must be ignored"
    );
    stream.set_target_rate(44_100);
    assert_eq!(
        stream.target_rate(),
        44_100,
        "set_target_rate must update positive rate"
    );

    assert_eq!(
        stream.push_i16(&[100, 200], 0, ChannelLayout::Mono, 1.0),
        0,
        "zero source_rate must push 0 frames safely"
    );
    assert_eq!(
        stream.push_u8(&[128, 192], 44_100, ChannelLayout::Mono, 1.0),
        2,
        "push_u8 mono at native rate should queue 2 stereo frames"
    );
    let mut out = vec![0_i16; 4];
    let drained = stream.drain_stereo_i16(&mut out);
    assert_eq!(drained, 2, "should drain 2 u8-decoded frames");
    assert_eq!(
        out,
        vec![0, 0, 16_384, 16_384],
        "push_u8 should decode unsigned 8-bit samples identically to WAV"
    );
}
