use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::adpcm::{
    ADPCM_CHUNK_SAMPLES, AdpcmState, INDEX_TABLE, MAX_STEP_INDEX, STEP_SIZE_TABLE, adpcm_decode,
    adpcm_decode_into, adpcm_decode_sound, adpcm_encode, adpcm_encode_into, adpcm_encode_sound,
    adpcm_get_samples, adpcm_memory_needed,
};
use ioq3_sound::dma::{
    DEFAULT_SAMPLE_RATE, DEFAULT_SFX_HANDLE, DopplerMode, ENTITYNUM_WORLD, LoopClearMode,
    MAX_CHANNELS, MuteState, PcmTrack, SoundChannelKind, SoundSystem, WaterState,
};
use ioq3_sound::wav::{SoundError, WAV_FORMAT_PCM, WavInfo, parse_wav};

fn build_pcm_wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut pcm_bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        pcm_bytes.extend_from_slice(&sample.to_le_bytes());
    }

    let mut body = Vec::with_capacity(36 + pcm_bytes.len());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    let byte_rate = rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&16_u16.to_le_bytes());

    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(pcm_bytes.len()) else {
        panic!("test WAV payload fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(&pcm_bytes);

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("test RIFF payload fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn compute_snr_db(reference: &[i16], decoded: &[i16]) -> f64 {
    assert_eq!(
        reference.len(),
        decoded.len(),
        "SNR inputs must have identical sample lengths"
    );
    let mut signal_energy = 0.0_f64;
    let mut noise_energy = 0.0_f64;
    for (&r, &d) in reference.iter().zip(decoded.iter()) {
        let rf = f64::from(r);
        let diff = rf - f64::from(d);
        signal_energy += rf * rf;
        noise_energy += diff * diff;
    }
    if noise_energy == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal_energy / noise_energy).log10()
}

fn channel_energy(interleaved_stereo: &[i16]) -> (u64, u64) {
    let mut left_sum = 0_u64;
    let mut right_sum = 0_u64;
    for &[l, r] in interleaved_stereo.as_chunks::<2>().0 {
        left_sum = left_sum.saturating_add(u64::from(l.unsigned_abs()));
        right_sum = right_sum.saturating_add(u64::from(r.unsigned_abs()));
    }
    (left_sum, right_sum)
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash = 2_166_136_261_u32;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn identity_axis() -> [[f32; 3]; 3] {
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
}

#[test]
fn adpcm_tables_match_ima_and_ioq3_spec() {
    assert_eq!(
        INDEX_TABLE[0..8],
        INDEX_TABLE[8..16],
        "INDEX_TABLE sign-bit halves must be symmetric"
    );
    assert_eq!(
        STEP_SIZE_TABLE.len(),
        89,
        "STEP_SIZE_TABLE must have 89 entries (0..=88)"
    );
    assert_eq!(
        STEP_SIZE_TABLE[0], 7,
        "initial IMA ADPCM step size must be 7"
    );
    assert_eq!(
        STEP_SIZE_TABLE[usize::try_from(MAX_STEP_INDEX).expect("max index fits in usize")],
        32_767,
        "maximum IMA ADPCM step size must be 32767"
    );
    for pair in STEP_SIZE_TABLE.windows(2) {
        assert!(
            pair[1] > pair[0],
            "STEP_SIZE_TABLE must be strictly increasing ({} <= {})",
            pair[1],
            pair[0]
        );
    }
}

#[test]
fn adpcm_bit_exact_step_index_and_nibble_progression() {
    // Hand-verified against `S_AdpcmEncode` and `S_AdpcmDecode` in `code/client/snd_adpcm.c`.
    let input: [i16; 7] = [0, 100, -100, 1000, -1000, 32_767, -32_768];
    let expected_bytes: [u8; 4] = [0x07, 0xf7, 0xf7, 0xf0];
    let expected_decoded: [i16; 7] = [0, 11, -19, 44, -92, 201, -430];
    let expected_final_state = AdpcmState {
        sample: -430,
        index: 48,
    };

    let mut enc_state = AdpcmState::default();
    let encoded = adpcm_encode(&input, &mut enc_state);
    assert_eq!(
        encoded, expected_bytes,
        "encoded ADPCM nibbles must match S_AdpcmEncode bit-for-bit"
    );
    assert_eq!(
        enc_state, expected_final_state,
        "encoder final state must match hand-traced step/index progression"
    );

    let mut dec_state = AdpcmState::default();
    let decoded = adpcm_decode(&encoded, input.len(), &mut dec_state);
    assert_eq!(
        decoded, expected_decoded,
        "decoded PCM samples must match S_AdpcmDecode bit-for-bit"
    );
    assert_eq!(
        dec_state, expected_final_state,
        "decoder final state must match encoder final state bit-for-bit"
    );

    // Upper clamp at i16::MAX and index clamp at 88.
    let mut hi_enc_state = AdpcmState::new(30_000, 88);
    let hi_encoded = adpcm_encode(&[32_767, -32_768], &mut hi_enc_state);
    assert_eq!(
        hi_encoded,
        vec![0x0f],
        "high-clamp encode must produce delta 0 then 0xF"
    );
    assert_eq!(
        hi_enc_state,
        AdpcmState {
            sample: -23_096,
            index: 88,
        },
        "step index must clamp at 88 after saturated negative delta"
    );

    let mut hi_dec_state = AdpcmState::new(30_000, 88);
    let hi_decoded = adpcm_decode(&hi_encoded, 2, &mut hi_dec_state);
    assert_eq!(
        hi_decoded,
        vec![32_767, -23_096],
        "decoder must clamp positive overflow to i16::MAX"
    );
    assert_eq!(
        hi_dec_state, hi_enc_state,
        "decoder state must match encoder state at upper bounds"
    );

    // Lower clamp at i16::MIN.
    let mut lo_enc_state = AdpcmState::new(-30_000, 88);
    let lo_encoded = adpcm_encode(&[-32_768], &mut lo_enc_state);
    let mut lo_dec_state = AdpcmState::new(-30_000, 88);
    let lo_decoded = adpcm_decode(&lo_encoded, 1, &mut lo_dec_state);
    assert_eq!(
        lo_decoded,
        vec![i16::MIN],
        "negative predictor overflow must clamp to i16::MIN"
    );
}

#[test]
fn adpcm_matches_c_reference_golden_hashes_on_5001_sample_lcg_corpus() {
    // 5001-sample full-range LCG corpus (odd length, spans multiple 4096-sample chunks).
    // Golden hashes verified directly against verbatim `S_AdpcmEncode` / `S_AdpcmDecode`
    // from `code/client/snd_adpcm.c`.
    let mut input = Vec::with_capacity(5001);
    let mut seed = 0x1234_5678_u32;
    for _ in 0..5001 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let top_u16 = u16::try_from((seed >> 16) & 0xffff).expect("top 16 bits fit in u16");
        input.push(i16::from_ne_bytes(top_u16.to_ne_bytes()));
    }

    let mut enc_state = AdpcmState::new(input[0], 0);
    let encoded = adpcm_encode(&input, &mut enc_state);
    assert_eq!(
        encoded.len(),
        2501,
        "5001 samples must encode into 2501 bytes"
    );
    assert_eq!(
        &encoded[..8],
        &[0x0f, 0xff, 0xff, 0xff, 0xff, 0xd6, 0x99, 0xf5],
        "first 8 encoded bytes must match C S_AdpcmEncode"
    );
    assert_eq!(
        &encoded[2497..2501],
        &[0x0b, 0x36, 0xd2, 0x20],
        "last 4 encoded bytes (including odd trailing nibble) must match C S_AdpcmEncode"
    );
    assert_eq!(
        fnv1a_32(&encoded),
        0x1747_a14d,
        "FNV-1a hash of all 2501 encoded bytes must match C S_AdpcmEncode bit-for-bit"
    );
    assert_eq!(
        enc_state,
        AdpcmState {
            sample: 23_143,
            index: 86,
        },
        "final encoder state must match C S_AdpcmEncode"
    );

    let mut dec_state = AdpcmState::new(input[0], 0);
    let decoded = adpcm_decode(&encoded, input.len(), &mut dec_state);
    let mut dec_le = Vec::with_capacity(decoded.len() * 2);
    for sample in &decoded {
        dec_le.extend_from_slice(&sample.to_le_bytes());
    }
    assert_eq!(
        fnv1a_32(&dec_le),
        0x2552_466f,
        "FNV-1a hash of all 5001 decoded samples must match C S_AdpcmDecode bit-for-bit"
    );
    assert_eq!(
        dec_state, enc_state,
        "final decoder state must match C S_AdpcmDecode"
    );

    // Chunked sound encode/decode must match the exact same 5001 decoded samples.
    let chunked = adpcm_encode_sound(&input);
    assert_eq!(
        adpcm_decode_sound(&chunked),
        decoded,
        "chunked S_AdpcmEncodeSound + S_AdpcmGetSamples must be bit-identical to streaming decode"
    );
}

#[test]
fn adpcm_round_trip_snr_and_determinism_on_sine_impulse_ramp() {
    // 1. Multi-chunk 440 Hz sine wave (9000 samples spans 3 chunks of 4096).
    let sine_len = ADPCM_CHUNK_SAMPLES * 2 + 808;
    let sine: Vec<i16> = (0..sine_len)
        .map(|i| {
            let i_u32 = u32::try_from(i).expect("sample index fits in u32");
            let phase = 2.0 * std::f64::consts::PI * 440.0 * f64::from(i_u32)
                / f64::from(DEFAULT_SAMPLE_RATE);
            let scaled = (phase.sin() * 24_000.0).round();
            let clamped = scaled.clamp(f64::from(i16::MIN), f64::from(i16::MAX));
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "test signal generator rounds and clamps into i16 range"
            )]
            {
                clamped as i16
            }
        })
        .collect();

    let sound_a = adpcm_encode_sound(&sine);
    let sound_b = adpcm_encode_sound(&sine);
    assert_eq!(sound_a, sound_b, "ADPCM encoding must be deterministic");
    assert_eq!(
        sound_a.chunks.len(),
        3,
        "9000 samples should produce 3 chunks (4096 + 4096 + 808)"
    );
    assert_eq!(
        sound_a.encoded_bytes(),
        sine_len.div_ceil(2),
        "packed ADPCM payload should be 4 bits per sample"
    );

    let decoded_chunked = adpcm_decode_sound(&sound_a);
    assert_eq!(
        decoded_chunked.len(),
        sine.len(),
        "chunked ADPCM decode must preserve exact sample count"
    );

    // Chunked encode+decode must match continuous streaming encode+decode bit-for-bit!
    let mut stream_enc_state = AdpcmState::new(sine[0], 0);
    let stream_bytes = adpcm_encode(&sine, &mut stream_enc_state);
    let mut stream_dec_state = AdpcmState::new(sine[0], 0);
    let decoded_stream = adpcm_decode(&stream_bytes, sine.len(), &mut stream_dec_state);
    assert_eq!(
        decoded_chunked, decoded_stream,
        "chunked ADPCM sound decode must match continuous decode sample-for-sample"
    );

    // Individual chunk random-access decode must match its slice of the full decode.
    let chunk1_decoded = adpcm_get_samples(&sound_a.chunks[1]);
    assert_eq!(
        chunk1_decoded,
        decoded_chunked[ADPCM_CHUNK_SAMPLES..ADPCM_CHUNK_SAMPLES * 2],
        "S_AdpcmGetSamples on chunk 1 must match full decode slice"
    );

    let sine_snr = compute_snr_db(&sine, &decoded_chunked);
    assert!(
        sine_snr > 30.0,
        "sine wave IMA ADPCM round-trip SNR should exceed 30 dB, got {sine_snr:.2} dB"
    );

    // 2. Triangle ramp signal.
    let mut ramp = Vec::with_capacity(2048);
    for i in 0..1024_i16 {
        ramp.push(i * 20 - 10_240);
    }
    for i in 0..1024_i16 {
        ramp.push(10_240 - i * 20);
    }
    let ramp_decoded = adpcm_encode_sound(&ramp).decode();
    let ramp_snr = compute_snr_db(&ramp, &ramp_decoded);
    assert!(
        ramp_snr > 35.0,
        "triangle ramp IMA ADPCM round-trip SNR should exceed 35 dB, got {ramp_snr:.2} dB"
    );

    // 3. Impulse train signal.
    let mut impulse = vec![0_i16; 1024];
    impulse[128] = 16_000;
    impulse[129] = 16_000;
    impulse[130] = 16_000;
    impulse[512] = -16_000;
    impulse[513] = -16_000;
    impulse[514] = -16_000;
    let imp_a = adpcm_encode_sound(&impulse).decode();
    let imp_b = adpcm_encode_sound(&impulse).decode();
    assert_eq!(imp_a, imp_b, "impulse decode must be deterministic");
    assert!(
        imp_a[128..140].iter().copied().max().unwrap_or(0) > 50,
        "positive impulse must produce positive response"
    );
    assert!(
        imp_a[512..524].iter().copied().min().unwrap_or(0) < -50,
        "negative impulse must produce negative response"
    );
}

#[test]
fn adpcm_handles_empty_single_and_odd_length_edge_cases() {
    // Empty input.
    let mut state = AdpcmState::new(42, 7);
    let empty_enc = adpcm_encode(&[], &mut state);
    assert!(empty_enc.is_empty(), "empty encode must return empty vec");
    assert_eq!(
        state,
        AdpcmState::new(42, 7),
        "empty encode must leave state unchanged"
    );
    let empty_dec = adpcm_decode(&[], 0, &mut state);
    assert!(empty_dec.is_empty(), "empty decode must return empty vec");
    let empty_sound = adpcm_encode_sound(&[]);
    assert!(empty_sound.is_empty(), "empty sound must report is_empty()");
    assert!(
        adpcm_decode_sound(&empty_sound).is_empty(),
        "decoding empty AdpcmSound must return empty vec"
    );

    // Single sample.
    let single = [12_345_i16];
    let single_sound = adpcm_encode_sound(&single);
    assert_eq!(
        single_sound.chunks.len(),
        1,
        "single sample should produce 1 chunk"
    );
    assert_eq!(
        single_sound.encoded_bytes(),
        1,
        "single sample should pack into 1 byte"
    );
    assert_eq!(
        adpcm_decode_sound(&single_sound),
        vec![12_345],
        "single sample round-trip should preserve starting sample"
    );

    // Odd lengths across chunk boundaries.
    for len in [3_usize, 4095, 4097, 8193] {
        let samples: Vec<i16> = (0..len)
            .map(|i| {
                let v = i32::try_from(i % 200).expect("mod 200 fits in i32") * 100 - 10_000;
                i16::try_from(v).expect("value fits in i16")
            })
            .collect();
        let encoded = adpcm_encode_sound(&samples);
        let decoded = encoded.decode();
        assert_eq!(
            decoded.len(),
            len,
            "odd length {len} must decode to exact sample count"
        );
    }
}

#[test]
fn adpcm_handles_truncated_buffers_clamped_indices_and_memory_estimate() {
    // Truncated output/input slices never panic.
    let mut small_out = [0_u8; 2];
    let mut enc_state = AdpcmState::default();
    let written_bytes = adpcm_encode_into(
        &[100, 200, 300, 400, 500, 600],
        &mut small_out,
        &mut enc_state,
    );
    assert_eq!(
        written_bytes, 2,
        "adpcm_encode_into must stop cleanly at output buffer capacity"
    );

    let mut big_pcm = [0_i16; 10];
    let mut dec_state = AdpcmState::default();
    let decoded_count = adpcm_decode_into(&small_out, &mut big_pcm, &mut dec_state);
    assert_eq!(
        decoded_count, 4,
        "adpcm_decode_into must stop cleanly at 2 * data.len() samples"
    );

    // Out-of-range caller indices are clamped without panicking.
    let mut wild_neg = AdpcmState {
        sample: 0,
        index: -50,
    };
    let mut wild_pos = AdpcmState {
        sample: 0,
        index: 127,
    };
    let _ = adpcm_encode(&[500, -500], &mut wild_neg);
    let _ = adpcm_decode(&[0x7f], 2, &mut wild_pos);
    assert!(
        (0..=MAX_STEP_INDEX).contains(&wild_neg.index),
        "negative caller index must be normalized into 0..=88"
    );
    assert!(
        (0..=MAX_STEP_INDEX).contains(&wild_pos.index),
        "oversized caller index must be normalized into 0..=88"
    );

    // Memory estimate helper (`S_AdpcmMemoryNeeded`).
    let info = WavInfo {
        format: WAV_FORMAT_PCM,
        rate: 44_100,
        width: 2,
        channels: 1,
        samples: 8192,
        data_offset: 44,
        data_size: 16_384,
    };
    let needed = adpcm_memory_needed(&info, 22_050);
    assert_eq!(
        needed,
        2048 + std::mem::size_of::<AdpcmState>(),
        "adpcm_memory_needed should match ioq3 block + nibble formula"
    );
    assert_eq!(
        adpcm_memory_needed(&info, 0),
        0,
        "zero target rate must return 0 bytes safely"
    );
}

#[test]
fn dma_registry_deduplication_and_default_fallback() {
    let mut sys = SoundSystem::new();
    assert_eq!(
        sys.sound_count(),
        1,
        "new SoundSystem must pre-register default fallback at slot 0"
    );
    assert!(
        sys.is_default_sound(DEFAULT_SFX_HANDLE),
        "slot 0 must be marked as default sound"
    );

    let wav = build_pcm_wav(1, 22_050, &[1000, 2000, 3000, 4000]);
    let h1 = sys
        .register_sound_wav("sound/weapons/rocket/rocklf1a.wav", &wav)
        .expect("valid WAV should register");
    assert_ne!(
        h1, DEFAULT_SFX_HANDLE,
        "loaded WAV should receive a non-default handle"
    );
    assert!(
        !sys.is_default_sound(h1),
        "loaded WAV must not be marked as default"
    );

    // Case-insensitive and backslash-normalized deduplication.
    let h2 = sys
        .register_sound_wav("SOUND\\Weapons\\Rocket\\ROCKLF1A.WAV", &wav)
        .expect("duplicate WAV lookup should succeed");
    assert_eq!(
        h1, h2,
        "duplicate registration with differing case/slashes must return the same handle"
    );
    assert_eq!(
        sys.sound_count(),
        2,
        "deduplicated registration must not allocate a new slot"
    );
    assert_eq!(
        sys.lookup_sound("sound/weapons/rocket/rocklf1a.wav"),
        Some(h1),
        "lookup_sound should locate registered sound"
    );
    assert_eq!(
        sys.lookup_sound("sound/nonexistent.wav"),
        None,
        "unknown sound should return None"
    );

    // PCM registration with 2x upsampling (11025 -> 22050).
    let pcm_h = sys.register_sound_pcm("sound/test/beep.wav", &[100, 200, 300], 11_025, 1);
    assert_eq!(
        sys.sound_frame_count(pcm_h),
        Some(6),
        "11025 Hz PCM should resample to 2x frames at 22050 Hz"
    );
    assert_eq!(
        sys.register_sound_pcm("SOUND/TEST/BEEP.WAV", &[999], 22_050, 1),
        pcm_h,
        "PCM registration must deduplicate by name"
    );

    // Missing / malformed fallback behavior.
    assert_eq!(
        sys.register_sound_wav("sound/broken.wav", b"NOT_A_WAV"),
        Err(SoundError::InvalidRiffHeader),
        "register_sound_wav must surface parse errors"
    );
    let missing_h = sys.register_sound_wav_or_default("sound/missing.wav", None);
    assert_eq!(
        missing_h, DEFAULT_SFX_HANDLE,
        "missing WAV fallback must return DEFAULT_SFX_HANDLE"
    );
    assert_eq!(
        sys.lookup_sound("sound/missing.wav"),
        Some(DEFAULT_SFX_HANDLE),
        "missing sound name should cache default fallback handle"
    );
    assert_eq!(
        sys.register_missing_sound("sound/also_missing.wav"),
        DEFAULT_SFX_HANDLE,
        "register_missing_sound must return DEFAULT_SFX_HANDLE"
    );
    assert_eq!(
        sys.register_sound_pcm("*death1.wav", &[100; 16], 22_050, 1),
        DEFAULT_SFX_HANDLE,
        "star-prefixed player sound aliases must fall back to default"
    );
    assert_eq!(
        sys.register_sound_pcm("", &[100; 16], 22_050, 1),
        DEFAULT_SFX_HANDLE,
        "empty sound names must fall back to default"
    );
}

#[test]
fn dma_local_sound_mixing_adpcm_and_volume_controls() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);

    let tone = vec![10_000_i16; 64];
    let sfx_pcm = sys.register_sound_pcm("sound/local/tone.wav", &tone, DEFAULT_SAMPLE_RATE, 1);
    sys.start_local_sound(sfx_pcm, SoundChannelKind::Local);

    let out = sys.update(32);
    assert_eq!(out.len(), 64, "32 stereo frames must return 64 i16 samples");
    // Expected: (10000 * (127 * 255) >> 8) >> 8 = (10000 * 32385 >> 8) >> 8 = 1265039 >> 8 = 4941.
    assert_eq!(
        out[0], 4941,
        "left sample should match snd_mix.c fixed-point volume scaling"
    );
    assert_eq!(
        out[1], 4941,
        "local sound should mix identically to left and right channels"
    );
    assert_eq!(
        sys.active_channel_count(),
        1,
        "channel should remain active with 32 frames remaining"
    );

    // Muting silences output while still advancing playback time to completion.
    sys.set_mute_state(MuteState::Muted);
    let muted_out = sys.update(40);
    assert!(
        muted_out.iter().all(|&s| s == 0),
        "muted SoundSystem must output all zeros"
    );
    assert_eq!(
        sys.active_channel_count(),
        0,
        "channel must still finish and free while muted"
    );
    assert_eq!(
        sys.painted_samples(),
        72,
        "painted_samples must advance even when muted"
    );

    // Half volume produces half the amplitude.
    sys.set_mute_state(MuteState::Active);
    sys.set_volume(0.5);
    sys.start_local_sound(sfx_pcm, SoundChannelKind::Local);
    let half_out = sys.update(16);
    assert!(
        half_out[0] > 2000 && half_out[0] < 2600,
        "0.5 volume should yield ~half amplitude, got {}",
        half_out[0]
    );

    // ADPCM-registered sound mixes cleanly through the same SoundSystem pipeline.
    sys.stop_all_sounds();
    sys.set_volume(1.0);
    let adpcm_sfx =
        sys.register_sound_adpcm("sound/local/adpcm_tone.wav", &tone, DEFAULT_SAMPLE_RATE);
    sys.start_local_sound(adpcm_sfx, SoundChannelKind::Local);
    let adpcm_out = sys.update(32);
    let (l_energy, r_energy) = channel_energy(&adpcm_out);
    assert!(
        l_energy > 0 && l_energy == r_energy,
        "ADPCM local sound must produce balanced non-zero stereo PCM"
    );

    // Disabling sounds silences and blocks new starts until begin_registration.
    sys.disable_sounds();
    sys.start_local_sound(sfx_pcm, SoundChannelKind::Local);
    assert_eq!(
        sys.active_channel_count(),
        0,
        "disabled SoundSystem must ignore new sounds"
    );
    sys.begin_registration();
    sys.start_local_sound(sfx_pcm, SoundChannelKind::Local);
    assert_eq!(
        sys.active_channel_count(),
        1,
        "begin_registration must re-enable sound playback"
    );
}

#[test]
fn dma_stereo_panning_via_respatialize_and_entity_tracking() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    let sfx = sys.register_sound_pcm("sound/pan.wav", &[12_000_i16; 256], DEFAULT_SAMPLE_RATE, 1);

    // Listener at origin facing +X, left = +Y, up = +Z.
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Underwater);
    assert_eq!(
        sys.listener_water(),
        WaterState::Underwater,
        "respatialize should record listener WaterState"
    );

    // Sound at +Y (listener's LEFT).
    sys.start_sound(
        Some([0.0, 60.0, 0.0]),
        ENTITYNUM_WORLD,
        SoundChannelKind::Auto,
        sfx,
    );
    let left_mix = sys.update(32);
    let (l_e, r_e) = channel_energy(&left_mix);
    assert!(
        l_e > 0 && r_e == 0,
        "sound on listener's left (+Y) must pan fully left (L={l_e}, R={r_e})"
    );

    // Rotate listener 180 degrees (facing -X, left = -Y, up = +Z): same world sound is now on RIGHT!
    let rotated_180 = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
    sys.respatialize(0, [0.0, 0.0, 0.0], rotated_180, WaterState::Dry);
    assert_eq!(
        sys.listener_water(),
        WaterState::Dry,
        "respatialize should update WaterState back to Dry"
    );
    let right_mix = sys.update(32);
    let (l_e2, r_e2) = channel_energy(&right_mix);
    assert!(
        l_e2 == 0 && r_e2 > 0,
        "after turning 180 deg, world sound must pan fully right (L={l_e2}, R={r_e2})"
    );

    // Entity-tracked sound dynamically moves from left to right.
    sys.stop_all_sounds();
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);
    sys.update_entity_position(7, [0.0, 60.0, 0.0]);
    sys.start_sound(None, 7, SoundChannelKind::Body, sfx);
    let tracked_left = sys.update(16);
    let (tl, tr) = channel_energy(&tracked_left);
    assert!(
        tl > 0 && tr == 0,
        "entity-tracked sound at +Y should pan left (L={tl}, R={tr})"
    );

    sys.update_entity_position(7, [0.0, -60.0, 0.0]);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);
    let tracked_right = sys.update(16);
    let (tl2, tr2) = channel_energy(&tracked_right);
    assert!(
        tl2 == 0 && tr2 > 0,
        "entity-tracked sound moved to -Y should pan right (L={tl2}, R={tr2})"
    );

    // First-person HearingThroughEntity (entity == listener_number, dist <= 48) is full centered volume.
    sys.stop_all_sounds();
    sys.start_sound(Some([0.0, 20.0, 0.0]), 0, SoundChannelKind::Weapon, sfx);
    let fp_mix = sys.update(16);
    let (fl, fr) = channel_energy(&fp_mix);
    assert!(
        fl > 0 && fl == fr,
        "first-person listener sound within 48 units must play centered at full volume (L={fl}, R={fr})"
    );
}

#[test]
fn dma_distance_attenuation_monotonic_falloff() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    let sfx = sys.register_sound_pcm("sound/dist.wav", &[20_000_i16; 64], DEFAULT_SAMPLE_RATE, 1);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);

    let mut measure_at = |x: f32| -> u64 {
        sys.stop_all_sounds();
        sys.start_sound(Some([x, 0.0, 0.0]), 10, SoundChannelKind::Auto, sfx);
        let out = sys.update(32);
        let (l, r) = channel_energy(&out);
        assert_eq!(l, r, "sound straight ahead at x={x} should have L == R");
        l
    };

    let e_near = measure_at(40.0); // within SOUND_FULLVOLUME (80)
    let e_mid = measure_at(400.0);
    let e_half = measure_at(705.0); // 80 + 625 -> 50% attenuation
    let e_far = measure_at(1400.0); // beyond 80 + 1250 = 1330 -> silent

    assert!(
        e_near > e_mid,
        "40 units ({e_near}) must be louder than 400 units ({e_mid})"
    );
    assert!(
        e_mid > e_half,
        "400 units ({e_mid}) must be louder than 705 units ({e_half})"
    );
    assert!(e_half > 0, "705 units must still be audible ({e_half})");
    assert_eq!(e_far, 0, "1400 units must attenuate completely to silence");
}

#[test]
fn dma_looping_sound_lifecycle_and_merging() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);

    let hum = sys.register_sound_pcm(
        "sound/world/hum.wav",
        &[6_000_i16; 32],
        DEFAULT_SAMPLE_RATE,
        1,
    );
    let ambient = sys.register_sound_pcm(
        "sound/world/ambient.wav",
        &[8_000_i16; 32],
        DEFAULT_SAMPLE_RATE,
        1,
    );

    // Add transient loop on entity 1 (left) and persistent real loop on entity 2 (right).
    sys.add_looping_sound(1, [0.0, 50.0, 0.0], [0.0, 0.0, 0.0], hum);
    sys.add_real_looping_sound(2, [0.0, -50.0, 0.0], [0.0, 0.0, 0.0], ambient);
    assert_eq!(
        sys.active_loop_sound_count(),
        2,
        "both transient and persistent loops should be active"
    );

    // Mix 128 frames (4x longer than the 32-frame sound) — must continuously wrap without ending!
    let mix_both = sys.update(128);
    let (l_both, r_both) = channel_energy(&mix_both);
    assert!(
        l_both > 0 && r_both > 0,
        "left transient loop and right persistent loop must both sound continuously"
    );

    // Clear transient loops only: entity 1 stops, entity 2 (persistent) continues.
    sys.clear_looping_sounds(LoopClearMode::TransientOnly);
    assert_eq!(
        sys.active_loop_sound_count(),
        1,
        "TransientOnly clear must preserve persistent real looping sound"
    );
    let mix_real_only = sys.update(64);
    let (l_real, r_real) = channel_energy(&mix_real_only);
    assert!(
        l_real == 0 && r_real > 0,
        "only right-side persistent loop should remain audible (L={l_real}, R={r_real})"
    );

    // Explicit stop_looping_sound halts persistent loop.
    sys.stop_looping_sound(2);
    assert_eq!(
        sys.active_loop_sound_count(),
        0,
        "stop_looping_sound must deactivate persistent loop"
    );
    let silent = sys.update(64);
    assert!(
        silent.iter().all(|&s| s == 0),
        "stopping last loop must yield silence"
    );

    // Duplicate non-doppler loops sharing the same SfxHandle merge into one LoopChannel.
    sys.set_doppler_mode(DopplerMode::Disabled);
    sys.add_looping_sound(10, [0.0, 50.0, 0.0], [0.0, 0.0, 0.0], hum);
    sys.add_looping_sound(11, [0.0, -50.0, 0.0], [0.0, 0.0, 0.0], hum);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);
    assert_eq!(
        sys.loop_channels().len(),
        1,
        "identical looping SFX across entities should merge into 1 LoopChannel"
    );
    assert_eq!(
        (
            sys.loop_channels()[0].left_vol,
            sys.loop_channels()[0].right_vol
        ),
        (127, 127),
        "merged left+right loops should sum to (127, 127)"
    );

    // KillAll clears persistent loops as well.
    sys.add_real_looping_sound(12, [50.0, 0.0, 0.0], [0.0, 0.0, 0.0], ambient);
    sys.clear_looping_sounds(LoopClearMode::KillAll);
    assert_eq!(
        sys.active_loop_sound_count(),
        0,
        "KillAll must stop every looping sound including persistent ones"
    );
}

#[test]
fn dma_channel_overflow_priority_eviction() {
    let mut sys = SoundSystem::new();
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);

    let sfx_announcer =
        sys.register_sound_pcm("sound/vo/quad.wav", &[500; 256], DEFAULT_SAMPLE_RATE, 1);
    let sfx_world =
        sys.register_sound_pcm("sound/world/exp.wav", &[500; 256], DEFAULT_SAMPLE_RATE, 1);
    let sfx_new = sys.register_sound_pcm(
        "sound/weapons/rail.wav",
        &[500; 256],
        DEFAULT_SAMPLE_RATE,
        1,
    );

    // Slot 0: oldest channel is an Announcer sound (must be protected!).
    sys.start_local_sound(sfx_announcer, SoundChannelKind::Announcer);
    // Slot 1: second oldest is a non-announcer listener sound (protected ahead of non-listener).
    sys.start_local_sound(sfx_world, SoundChannelKind::Weapon);
    // Slots 2..96: 94 non-listener entity channels (entity_num = 2..96).
    for ent in 2..i32::try_from(MAX_CHANNELS).expect("MAX_CHANNELS fits in i32") {
        sys.start_sound(
            Some([100.0, 0.0, 0.0]),
            ent,
            SoundChannelKind::Auto,
            sfx_world,
        );
    }
    assert_eq!(
        sys.active_channel_count(),
        MAX_CHANNELS,
        "all MAX_CHANNELS slots should be occupied"
    );

    // Entity 50 starts a new sound: Priority 1 must evict entity 50's own channel (slot 50),
    // NOT slot 0 (announcer), NOT slot 1 (listener), and NOT slot 2 (older different entity)!
    sys.start_sound(
        Some([100.0, 0.0, 0.0]),
        50,
        SoundChannelKind::Weapon,
        sfx_new,
    );
    assert_eq!(
        sys.active_channel_count(),
        MAX_CHANNELS,
        "active channel count must remain capped at MAX_CHANNELS"
    );
    assert_eq!(
        sys.channels()[50].sfx,
        Some(sfx_new),
        "Priority 1 eviction must replace the same non-listener entity's oldest channel"
    );
    assert_eq!(
        sys.channels()[0].sfx,
        Some(sfx_announcer),
        "CHAN_ANNOUNCER must survive eviction"
    );
    assert_eq!(
        sys.channels()[2].entity_num,
        2,
        "other entity's older slot must remain untouched when same-entity slot exists"
    );

    // Brand-new entity 200 starts a sound: Priority 2 must evict oldest non-listener (entity 2 at slot 2),
    // still protecting slot 0 (announcer) and slot 1 (listener)!
    sys.start_sound(
        Some([100.0, 0.0, 0.0]),
        200,
        SoundChannelKind::Auto,
        sfx_new,
    );
    assert_eq!(
        sys.channels()[2].entity_num,
        200,
        "Priority 2 eviction must evict oldest non-listener non-announcer channel (slot 2)"
    );
    assert_eq!(
        sys.channels()[0].sfx,
        Some(sfx_announcer),
        "CHAN_ANNOUNCER must remain protected during Priority 2 eviction"
    );
    assert_eq!(
        sys.channels()[1].entity_num,
        0,
        "listener channel must remain protected while non-listener channels exist"
    );

    // If every single slot is filled with Announcer sounds, a new sound is dropped cleanly.
    sys.stop_all_sounds();
    for i in 0..MAX_CHANNELS {
        let name = format!("sound/vo/announcer_{i}.wav");
        let h = sys.register_sound_pcm(&name, &[100; 64], DEFAULT_SAMPLE_RATE, 1);
        sys.start_local_sound(h, SoundChannelKind::Announcer);
    }
    assert_eq!(
        sys.active_channel_count(),
        MAX_CHANNELS,
        "all 96 slots filled with announcer sounds"
    );
    sys.start_sound(Some([50.0, 0.0, 0.0]), 300, SoundChannelKind::Auto, sfx_new);
    assert!(
        sys.channels()
            .iter()
            .all(|ch| ch.channel_kind == SoundChannelKind::Announcer),
        "when all 96 channels are Announcer, new non-announcer sounds must be dropped"
    );
}

#[test]
fn dma_background_track_intro_to_loop_and_stop_all_sounds() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    sys.set_music_volume(0.5);

    let intro_track = PcmTrack {
        name: String::from("music/intro.wav"),
        samples: vec![4_000_i16; 16],
        sample_rate: DEFAULT_SAMPLE_RATE,
        channels: 1,
    };
    let loop_track = PcmTrack {
        name: String::from("music/loop.wav"),
        samples: vec![-8_000_i16; 16],
        sample_rate: DEFAULT_SAMPLE_RATE,
        channels: 1,
    };

    sys.start_background_track_pcm(intro_track, Some(loop_track));
    assert_eq!(
        sys.background_track(),
        Some(("music/intro.wav", "music/loop.wav")),
        "active background track names should be tracked"
    );

    // Mix 32 frames: first 16 frames come from intro (+2000), next 16 from loop (-4000).
    let out1 = sys.update(32);
    assert_eq!(out1[0], 2000, "intro frame 0 should be +4000 * 0.5 = +2000");
    assert_eq!(out1[30], 2000, "intro frame 15 should still be +2000");
    assert_eq!(
        out1[32], -4000,
        "frame 16 should transition cleanly into loop (-4000)"
    );
    assert_eq!(out1[62], -4000, "frame 31 should remain in loop (-4000)");

    // Mix another 24 frames: loop wraps seamlessly.
    let out2 = sys.update(24);
    assert!(
        out2.iter().all(|&s| s == -4000),
        "background loop must wrap seamlessly across calls"
    );

    // Setting music_volume to 0 silences music.
    sys.set_music_volume(0.0);
    let silent_music = sys.update(16);
    assert!(
        silent_music.iter().all(|&s| s == 0),
        "music_volume = 0.0 must silence background track"
    );

    // Start a dynamic channel, a looping sound, and restore music volume, then verify stop_all_sounds.
    sys.set_music_volume(0.5);
    let sfx = sys.register_sound_pcm("sound/fx.wav", &[10_000_i16; 128], DEFAULT_SAMPLE_RATE, 1);
    sys.start_local_sound(sfx, SoundChannelKind::Local);
    sys.add_real_looping_sound(5, [20.0, 0.0, 0.0], [0.0, 0.0, 0.0], sfx);

    sys.stop_all_sounds();
    assert_eq!(
        sys.active_channel_count(),
        0,
        "stop_all_sounds must clear dynamic channels"
    );
    assert_eq!(
        sys.active_loop_sound_count(),
        0,
        "stop_all_sounds must clear all looping sounds"
    );
    assert_eq!(
        sys.background_track(),
        None,
        "stop_all_sounds must stop background music"
    );

    let after_stop = sys.update(64);
    assert!(
        after_stop.iter().all(|&s| s == 0),
        "update after stop_all_sounds must produce complete silence"
    );
}

#[test]
fn dma_registered_background_track_stereo_wav_doppler_and_double_start_guard() {
    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    sys.set_music_volume(1.0);

    // 1. Background track via registered sound names (`start_background_track`) and WAV helper.
    let _ = sys.register_sound_pcm("music/theme.wav", &[3_000_i16; 16], DEFAULT_SAMPLE_RATE, 1);
    sys.start_background_track("music/theme.wav", None);
    assert_eq!(
        sys.background_track(),
        Some(("music/theme.wav", "music/theme.wav")),
        "missing loop argument should default loop to intro"
    );
    let theme_mix = sys.update(24);
    assert!(
        theme_mix.iter().all(|&s| s == 3_000),
        "registered background track should loop continuously at full volume"
    );
    sys.start_background_track("", None);
    assert_eq!(
        sys.background_track(),
        None,
        "empty intro should stop background track"
    );

    let bg_wav = build_pcm_wav(2, DEFAULT_SAMPLE_RATE, &[2_000, -2_000, 2_000, -2_000]);
    sys.start_background_track_wav("music/stereo.wav", &bg_wav, None)
        .expect("stereo WAV background track should parse");
    let stereo_bg = sys.update(4);
    assert_eq!(
        (stereo_bg[0], stereo_bg[1]),
        (2_000, -2_000),
        "stereo WAV background track should preserve independent L/R channels"
    );
    sys.stop_background_track();

    // 2. Stereo 2-channel SFX preserves distinct L and R samples.
    let stereo_sfx = sys
        .register_sound_wav("sound/stereo_fx.wav", &bg_wav)
        .expect("stereo WAV SFX should register");
    assert_eq!(
        sys.sound_channels(stereo_sfx),
        Some(2),
        "registered stereo WAV should report 2 channels"
    );
    sys.start_local_sound(stereo_sfx, SoundChannelKind::Local);
    let stereo_fx_out = sys.update(2);
    assert!(
        stereo_fx_out[0] > 0 && stereo_fx_out[1] < 0,
        "stereo SFX must keep positive left and negative right polarity"
    );

    // 3. Doppler looping sound activates pitch scaling for high receding velocity.
    sys.stop_all_sounds();
    sys.set_doppler_mode(DopplerMode::Enabled);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);
    let wave: Vec<i16> = (0..64)
        .map(|i| if i % 4 < 2 { 8_000 } else { -8_000 })
        .collect();
    let loop_sfx = sys.register_sound_pcm("sound/doppler.wav", &wave, DEFAULT_SAMPLE_RATE, 1);
    sys.add_looping_sound(3, [10.0, 0.0, 0.0], [200.0, 0.0, 0.0], loop_sfx);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);
    assert_eq!(
        sys.loop_channels().len(),
        1,
        "doppler loop should produce 1 active loop channel"
    );
    assert!(
        sys.loop_channels()[0].doppler_scale > 1.0,
        "receding velocity should produce doppler_scale > 1.0"
    );
    let doppler_mix = sys.update(32);
    assert!(
        doppler_mix.iter().any(|&s| s != 0),
        "doppler loop mix must produce non-zero audio"
    );

    // 4. Double-start guard deduplicates rapid repeated starts within the configured window.
    sys.stop_all_sounds();
    sys.set_double_start_window_ms(50);
    sys.start_local_sound(loop_sfx, SoundChannelKind::Local);
    sys.start_local_sound(loop_sfx, SoundChannelKind::Local);
    assert_eq!(
        sys.active_channel_count(),
        1,
        "second start within 50ms window must be deduplicated"
    );
}

fn verify_real_wav_adpcm_roundtrip(sys: &mut SoundSystem, path: &str, bytes: &[u8]) {
    let Ok((info, pcm)) = parse_wav(bytes) else {
        panic!("real Q3A WAV {path} should parse cleanly");
    };
    assert!(!pcm.is_empty(), "{path} should contain non-empty PCM");
    if info.channels == 1 {
        let adpcm = adpcm_encode_sound(&pcm);
        let decoded = adpcm_decode_sound(&adpcm);
        assert_eq!(
            decoded.len(),
            pcm.len(),
            "ADPCM round-trip must preserve exact length for {path}"
        );
        assert!(
            adpcm.encoded_bytes() <= pcm.len().div_ceil(2),
            "ADPCM payload should compress to 4 bits/sample for {path}"
        );
        let snr = compute_snr_db(&pcm, &decoded);
        assert!(
            snr > 15.0,
            "real Q3A asset {path} ADPCM round-trip SNR should exceed 15 dB, got {snr:.2} dB"
        );

        let adpcm_name = format!("adpcm/{path}");
        let adpcm_handle = sys.register_sound_adpcm(&adpcm_name, &pcm, info.rate);
        assert_ne!(
            adpcm_handle, DEFAULT_SFX_HANDLE,
            "ADPCM sound registration should succeed for {path}"
        );
    }
}

#[test]
fn real_q3a_baseq3_wav_adpcm_roundtrip_and_spatialized_mix() {
    let baseq3 = Path::new("/mnt/TOSHIBA2TB/Games/q3a/baseq3");
    if !baseq3.is_dir() {
        return;
    }

    let pak = PakSet::open(baseq3).expect("should open baseq3 pk3 archives");
    let candidates = [
        "sound/weapons/rocket/rocklf1a.wav",
        "sound/weapons/plasma/hyprbf1a.wav",
        "sound/items/n_health.wav",
        "sound/feedback/hit.wav",
        "sound/misc/menu1.wav",
    ];

    let mut sys = SoundSystem::new();
    sys.set_volume(1.0);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);

    let mut loaded_handles = Vec::new();
    for path in candidates {
        let maybe_bytes = pak
            .read_file(path)
            .expect("reading candidate WAV from baseq3 pk3 should not error");
        let Some(bytes) = maybe_bytes else {
            continue;
        };

        verify_real_wav_adpcm_roundtrip(&mut sys, path, &bytes);

        let handle = sys
            .register_sound_wav(path, &bytes)
            .expect("register_sound_wav should succeed for real Q3A WAV");
        let dedup = sys
            .register_sound_wav(&path.to_ascii_uppercase(), &bytes)
            .expect("uppercase duplicate lookup should succeed");
        assert_eq!(handle, dedup, "real asset registration should deduplicate");
        loaded_handles.push(handle);
    }

    assert!(
        loaded_handles.len() >= 2,
        "expected at least 2 real Q3A WAV assets in {baseq3:?}"
    );

    // Spatialize first real sound on the LEFT (+Y).
    sys.start_sound(
        Some([0.0, 60.0, 0.0]),
        ENTITYNUM_WORLD,
        SoundChannelKind::Weapon,
        loaded_handles[0],
    );
    let (l_only, r_only) = channel_energy(&sys.update(2048));
    assert!(
        l_only > 0 && r_only == 0,
        "real Q3A WAV placed at +Y should mix solely to left channel (L={l_only}, R={r_only})"
    );

    // Spatialize second real sound on the RIGHT (-Y).
    sys.stop_all_sounds();
    sys.start_sound(
        Some([0.0, -60.0, 0.0]),
        12,
        SoundChannelKind::Item,
        loaded_handles[1],
    );
    let (l_r, r_r) = channel_energy(&sys.update(2048));
    assert!(
        l_r == 0 && r_r > 0,
        "real Q3A WAV placed at -Y should mix solely to right channel (L={l_r}, R={r_r})"
    );

    // Full multi-source stereo mix (left + right + looping).
    sys.stop_all_sounds();
    sys.start_sound(
        Some([0.0, 60.0, 0.0]),
        10,
        SoundChannelKind::Weapon,
        loaded_handles[0],
    );
    sys.start_sound(
        Some([0.0, -60.0, 0.0]),
        11,
        SoundChannelKind::Item,
        loaded_handles[1],
    );
    sys.add_looping_sound(12, [50.0, 0.0, 0.0], [0.0, 0.0, 0.0], loaded_handles[0]);
    sys.respatialize(0, [0.0, 0.0, 0.0], identity_axis(), WaterState::Dry);

    let (full_l, full_r) = channel_energy(&sys.update(2048));
    assert!(
        full_l > 0 && full_r > 0,
        "combined spatialized Q3A mix must produce non-silent stereo PCM (L={full_l}, R={full_r})"
    );
}
