use std::error::Error as _;
use std::f64::consts::PI;
use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::wav::{SoundError, WAV_FORMAT_PCM};
use ioq3_sound::wavelet::{
    C0, C1, C2, C3, CodecError, MuLawTable, SoundFormat, WAVELET_CHUNK_SAMPLES, WaveletChunk,
    WaveletDirection, WaveletSound, build_mulaw_decode_table, daub4, decode_mulaw_sample,
    decode_wavelet_sound, detect_sound_format, encode_mulaw_sample, encode_wavelet_sound,
    load_sound_bytes, load_sound_bytes_resampled, wt1,
};

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "test signal generator converts f64 sine/ramp values to f32 samples"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "test signal generator converts bounded f64 PCM waveforms to i16"
)]
fn f64_to_i16(value: f64) -> i16 {
    value.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn usize_to_f64(value: usize) -> f64 {
    let Ok(u) = u32::try_from(value) else {
        panic!("test index {value} fits in u32");
    };
    f64::from(u)
}

fn rms_error_f32(expected: &[f32], actual: &[f32]) -> f64 {
    assert_eq!(
        expected.len(),
        actual.len(),
        "RMS error inputs must have equal lengths"
    );
    if expected.is_empty() {
        return 0.0;
    }
    let mse = expected
        .iter()
        .zip(actual.iter())
        .map(|(&a, &b)| {
            let diff = f64::from(a) - f64::from(b);
            diff * diff
        })
        .sum::<f64>()
        / usize_to_f64(expected.len());
    mse.sqrt()
}

fn l2_energy_f32(signal: &[f32]) -> f64 {
    signal
        .iter()
        .map(|&v| {
            let x = f64::from(v);
            x * x
        })
        .sum()
}

fn compute_snr_db(reference: &[i16], decoded: &[i16]) -> f64 {
    assert_eq!(
        reference.len(),
        decoded.len(),
        "SNR inputs must have equal sample lengths"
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

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash = 2_166_136_261_u32;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn pearson_correlation(a: &[i16], b: &[i16]) -> f64 {
    assert_eq!(
        a.len(),
        b.len(),
        "correlation inputs must have equal lengths"
    );
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = (norm_a * norm_b).sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

fn build_pcm_wav(channels: u16, rate: u32, bits_per_sample: u16, payload: &[u8]) -> Vec<u8> {
    let bytes_per_sample = bits_per_sample / 8;
    let byte_rate = rate * u32::from(channels) * u32::from(bytes_per_sample);
    let block_align = channels * bytes_per_sample;

    let mut body = Vec::with_capacity(36 + payload.len());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());
    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(payload.len()) else {
        panic!("test WAV payload fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(payload);

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("test RIFF body fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn sine_signal_f32(len: usize, cycles: f64) -> Vec<f32> {
    let denom = usize_to_f64(len.max(1));
    (0..len)
        .map(|i| f64_to_f32((2.0 * PI * cycles * usize_to_f64(i) / denom).sin()))
        .collect()
}

fn impulse_signal_f32(len: usize, pos: usize) -> Vec<f32> {
    let mut signal = vec![0.0_f32; len];
    if let Some(slot) = signal.get_mut(pos) {
        *slot = 1.0_f32;
    }
    signal
}

fn ramp_signal_f32(len: usize) -> Vec<f32> {
    let denom = usize_to_f64(len.max(1));
    (0..len)
        .map(|i| f64_to_f32(2.0 * usize_to_f64(i) / denom - 1.0))
        .collect()
}

fn sine_pcm_i16(len: usize, freq_hz: f64, sample_rate: f64, amplitude: f64) -> Vec<i16> {
    (0..len)
        .map(|i| {
            let phase = 2.0 * PI * freq_hz * usize_to_f64(i) / sample_rate;
            f64_to_i16(phase.sin() * amplitude)
        })
        .collect()
}

#[test]
fn daub4_coefficients_satisfy_orthogonality_and_vanishing_moments() {
    let norm_sq = C0 * C0 + C1 * C1 + C2 * C2 + C3 * C3;
    assert!(
        (norm_sq - 1.0).abs() < 1e-14,
        "D4 filter coefficients must be unit-norm, got {norm_sq}"
    );

    let shift_ortho = C0 * C2 + C1 * C3;
    assert!(
        shift_ortho.abs() < 1e-14,
        "D4 filter must be orthogonal to its 2-sample shift, got {shift_ortho}"
    );

    let dc_sum = C0 + C1 + C2 + C3;
    assert!(
        (dc_sum - 2.0_f64.sqrt()).abs() < 1e-14,
        "D4 scaling sum must equal sqrt(2), got {dc_sum}"
    );

    let moment0 = C3 - C2 + C1 - C0;
    assert!(
        moment0.abs() < 1e-14,
        "D4 wavelet 0th vanishing moment must be 0, got {moment0}"
    );

    let moment1 = -C2 + 2.0 * C1 - 3.0 * C0;
    assert!(
        moment1.abs() < 1e-14,
        "D4 wavelet 1st vanishing moment must be 0, got {moment1}"
    );
}

#[test]
fn daub4_matches_hand_worked_constant_and_linear_vanishing_moments() {
    // Constant signal: low-pass outputs equal sqrt(2) * c, all detail outputs are 0.
    let mut constant = [3.5_f32; 8];
    daub4(&mut constant, 8, WaveletDirection::Forward);
    let expected_low = 3.5 * 2.0_f64.sqrt();
    for (idx, &val) in constant[..4].iter().enumerate() {
        assert!(
            (f64::from(val) - expected_low).abs() < 1e-5,
            "constant low-pass coeff[{idx}] should be {expected_low}, got {val}"
        );
    }
    for (idx, &val) in constant[4..8].iter().enumerate() {
        assert!(
            val.abs() < 1e-5,
            "constant detail coeff[{idx}] should vanish, got {val}"
        );
    }

    // Linear ramp: interior detail coefficients (indices 4..7) vanish due to 2 vanishing moments.
    let mut ramp = [0.0_f32, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    daub4(&mut ramp, 8, WaveletDirection::Forward);
    for (idx, &val) in ramp[4..7].iter().enumerate() {
        assert!(
            val.abs() < 1e-5,
            "linear ramp interior detail coeff[{idx}] should vanish, got {val}"
        );
    }
}

#[test]
fn daub4_and_wt1_are_invertible_and_preserve_energy_on_sine_impulse_ramp() {
    let sizes = [4_usize, 8, 16, 64, 256, 1024, WAVELET_CHUNK_SAMPLES, 8192];

    for n in sizes {
        let cases: [(&str, Vec<f32>); 5] = [
            ("sine", sine_signal_f32(n, 7.0)),
            ("impulse_start", impulse_signal_f32(n, 0)),
            ("impulse_mid", impulse_signal_f32(n, n / 2)),
            ("impulse_end", impulse_signal_f32(n, n - 1)),
            ("ramp", ramp_signal_f32(n)),
        ];

        for (label, original) in cases {
            let orig_energy = l2_energy_f32(&original);

            // Single-level daub4 round-trip.
            let mut single = original.clone();
            daub4(&mut single, n, WaveletDirection::Forward);
            let single_energy = l2_energy_f32(&single);
            assert!(
                (single_energy - orig_energy).abs() <= 1e-3 * orig_energy.max(1.0),
                "daub4({label}, n={n}) must preserve L2 energy: orig={orig_energy}, transformed={single_energy}"
            );
            daub4(&mut single, n, WaveletDirection::Inverse);
            let single_rms = rms_error_f32(&original, &single);
            assert!(
                single_rms < 1e-4,
                "daub4({label}, n={n}) RMS round-trip error {single_rms} exceeded 1e-4"
            );

            // Multi-level wt1 round-trip.
            let mut multi = original.clone();
            wt1(&mut multi, n, WaveletDirection::Forward);
            let multi_energy = l2_energy_f32(&multi);
            assert!(
                (multi_energy - orig_energy).abs() <= 1e-3 * orig_energy.max(1.0),
                "wt1({label}, n={n}) must preserve L2 energy: orig={orig_energy}, transformed={multi_energy}"
            );
            wt1(&mut multi, n, WaveletDirection::Inverse);
            let multi_rms = rms_error_f32(&original, &multi);
            assert!(
                multi_rms < 1e-4,
                "wt1({label}, n={n}) RMS round-trip error {multi_rms} exceeded 1e-4"
            );
        }
    }
}

#[test]
fn daub4_and_wt1_handle_edge_sizes_and_preserve_trailing_slice() {
    // n < 4 and odd n must be safe no-ops (never panic or infinite-loop).
    for invalid_n in [0_usize, 1, 2, 3, 5] {
        let orig = vec![1.0_f32, -2.0, 3.0, -4.0, 5.0];
        let mut buf = orig.clone();
        daub4(&mut buf, invalid_n, WaveletDirection::Forward);
        assert_eq!(
            buf, orig,
            "daub4 should leave buffer unchanged for invalid n={invalid_n}"
        );
    }

    for small_n in [0_usize, 1, 2, 3] {
        let orig = vec![1.0_f32, -2.0, 3.0];
        let mut buf = orig.clone();
        wt1(&mut buf, small_n, WaveletDirection::Forward);
        wt1(&mut buf, small_n, WaveletDirection::Inverse);
        assert_eq!(
            buf, orig,
            "wt1 should be a no-op without looping for n={small_n}"
        );
    }

    // n > data.len() must not panic.
    let orig = vec![0.25_f32, -0.5, 0.75, -1.0];
    let mut buf = orig.clone();
    daub4(&mut buf, 8, WaveletDirection::Forward);
    wt1(&mut buf, 8, WaveletDirection::Forward);
    assert_eq!(
        buf, orig,
        "out-of-bounds n must leave buffer untouched without panicking"
    );

    // Transforming a prefix leaves trailing elements unmodified.
    let mut padded = vec![1.0_f32, 2.0, 3.0, 4.0, 99.0, -77.0];
    wt1(&mut padded, 4, WaveletDirection::Forward);
    assert_eq!(
        &padded[4..],
        &[99.0_f32, -77.0],
        "trailing elements beyond n must remain untouched after forward wt1"
    );
    wt1(&mut padded, 4, WaveletDirection::Inverse);
    assert_eq!(
        &padded[4..],
        &[99.0_f32, -77.0],
        "trailing elements beyond n must remain untouched after inverse wt1"
    );
    assert!(
        rms_error_f32(&[1.0, 2.0, 3.0, 4.0], &padded[..4]) < 1e-4,
        "prefix should invert cleanly"
    );
}

#[test]
fn mulaw_preserves_zero_extremes_symmetry_and_monotonicity() {
    // Exact ioq3 snd_wavelet.c reference codes for 0, extremes, and -1.
    assert_eq!(
        encode_mulaw_sample(0),
        0x7f,
        "zero sample should encode to ioq3 mu-law code 0x7f"
    );
    assert_eq!(
        decode_mulaw_sample(0x7f),
        -4,
        "ioq3 MuLawDecode(0x7f) evaluates to (16<<3) - 128 - 4 = -4"
    );
    assert!(
        decode_mulaw_sample(encode_mulaw_sample(0)).abs() <= 4,
        "zero sample round-trip must stay within 4 units of zero"
    );

    assert_eq!(
        encode_mulaw_sample(i16::MAX),
        0x00,
        "i16::MAX (32767) should encode to 0x00"
    );
    assert_eq!(
        decode_mulaw_sample(0x00),
        31_612,
        "i16::MAX mu-law decode should preserve positive extreme (31612)"
    );

    assert_eq!(
        encode_mulaw_sample(i16::MIN),
        0x80,
        "i16::MIN (-32768) should encode to 0x80 without overflow"
    );
    assert_eq!(
        decode_mulaw_sample(0x80),
        -31_612,
        "i16::MIN mu-law decode should preserve negative extreme (-31612)"
    );

    // Exact sign-bit symmetry across all positive samples 1..=32767.
    for s in 1..=i16::MAX {
        let pos_code = encode_mulaw_sample(s);
        let neg_code = encode_mulaw_sample(-s);
        assert_eq!(
            neg_code,
            pos_code ^ 0x80,
            "sign-bit symmetry failed for sample ±{s}"
        );
        assert_eq!(
            decode_mulaw_sample(neg_code),
            -decode_mulaw_sample(pos_code),
            "decoded amplitude symmetry failed for sample ±{s}"
        );
    }

    // Exact decode symmetry across all 128 positive/negative code pairs.
    for code in 0_u8..128 {
        assert_eq!(
            decode_mulaw_sample(code ^ 0x80),
            -decode_mulaw_sample(code),
            "decode table must be antisymmetric under bit 7 flip for code {code:#04x}"
        );
    }

    // Monotonicity on positive half [0..=32767].
    let mut prev_pos = decode_mulaw_sample(encode_mulaw_sample(0));
    for s in 1..=i16::MAX {
        let curr = decode_mulaw_sample(encode_mulaw_sample(s));
        assert!(
            curr >= prev_pos,
            "positive mu-law quantizer must be monotonic at s={s}: {curr} < {prev_pos}"
        );
        prev_pos = curr;
    }

    // Monotonicity on negative half [-32768..=-1].
    let mut prev_neg = decode_mulaw_sample(encode_mulaw_sample(i16::MIN));
    for s in (i16::MIN + 1)..=-1 {
        let curr = decode_mulaw_sample(encode_mulaw_sample(s));
        assert!(
            curr >= prev_neg,
            "negative mu-law quantizer must be monotonic at s={s}: {curr} < {prev_neg}"
        );
        prev_neg = curr;
    }

    // Global monotonicity across all non-deadzone samples (|s| >= 4).
    assert!(
        decode_mulaw_sample(encode_mulaw_sample(-4)) < decode_mulaw_sample(encode_mulaw_sample(4)),
        "negative samples outside deadzone must decode strictly below positive samples"
    );
}

#[test]
fn mulaw_table_matches_scalar_decode_and_encodes_stream_with_high_snr() {
    let raw_table = build_mulaw_decode_table();
    let table = MuLawTable::new();
    assert_eq!(
        table.entries(),
        &raw_table,
        "MuLawTable::entries must match build_mulaw_decode_table()"
    );
    for code in 0_u8..=u8::MAX {
        assert_eq!(
            table.decode(code),
            decode_mulaw_sample(code),
            "table entry {code} must match decode_mulaw_sample"
        );
    }

    let sine = sine_pcm_i16(2048, 440.0, 22_050.0, 20_000.0);
    let encoded = table.encode_stream(&sine);
    assert_eq!(
        encoded.len(),
        sine.len(),
        "mu-law stream must emit 1 byte per PCM sample"
    );
    let decoded = table.decode_stream(&encoded);
    assert_eq!(
        decoded.len(),
        sine.len(),
        "decoded mu-law stream must preserve sample count"
    );
    let snr = compute_snr_db(&sine, &decoded);
    assert!(
        snr > 25.0,
        "error-diffused mu-law stream SNR should exceed 25 dB, got {snr:.2} dB"
    );
}

#[test]
fn wavelet_sound_handles_empty_short_and_multichunk_roundtrips() {
    // Empty sound.
    let empty = encode_wavelet_sound(&[]);
    assert!(empty.is_empty(), "empty input should produce empty sound");
    assert!(empty.chunks.is_empty(), "empty input should have 0 chunks");
    assert!(
        decode_wavelet_sound(&empty).is_empty(),
        "decoding empty sound should yield empty PCM"
    );

    // Edge chunk lengths including < 4, non-multiple of 8, and multi-chunk boundaries.
    let edge_lengths = [
        1_usize,
        2,
        3,
        4,
        5,
        7,
        8,
        13,
        100,
        WAVELET_CHUNK_SAMPLES,
        WAVELET_CHUNK_SAMPLES + 1,
        10_000,
        10_005,
    ];
    for len in edge_lengths {
        let pcm = sine_pcm_i16(len, 660.0, 22_050.0, 12_000.0);
        let encoded = WaveletSound::encode(&pcm);
        assert_eq!(
            encoded.total_samples, len,
            "total_samples should match input length {len}"
        );
        assert_eq!(
            encoded.chunks.len(),
            len.div_ceil(WAVELET_CHUNK_SAMPLES),
            "chunk count should match ceil({len} / {WAVELET_CHUNK_SAMPLES})"
        );

        let decoded = encoded.decode();
        assert_eq!(
            decoded.len(),
            len,
            "decoded length must exactly match original length {len}"
        );

        // Verify per-chunk decode matches flattened decode_wavelet_sound.
        let manual: Vec<i16> = encoded
            .chunks
            .iter()
            .flat_map(WaveletChunk::decode)
            .collect();
        assert_eq!(
            decoded, manual,
            "flattened decode must match concatenated chunk decodes for len={len}"
        );

        if len >= 64 {
            let snr = compute_snr_db(&pcm, &decoded);
            assert!(
                snr > 24.0,
                "wavelet round-trip SNR for len={len} should exceed 24 dB, got {snr:.2} dB"
            );
            assert!(
                encoded.encoded_bytes() <= len + 8,
                "wavelet compression should be ~1 byte/sample (2:1 vs i16) for len={len}"
            );
        }
    }

    // Defensive decoding of degenerate WaveletChunk values.
    let zero_chunk = WaveletChunk {
        sample_count: 0,
        data: vec![0x7f; 8],
    };
    assert!(
        zero_chunk.decode().is_empty(),
        "chunk with sample_count=0 should decode to empty"
    );
    let oversized_count = WaveletChunk {
        sample_count: 100,
        data: vec![0x7f; 4],
    };
    assert_eq!(
        oversized_count.decode().len(),
        4,
        "chunk decode should clamp to available data length without panicking"
    );
}

#[test]
fn detects_sound_formats_via_magic_and_extension_fallback() {
    let valid_wav = build_pcm_wav(1, 22_050, 16, &[0, 0, 1, 0]);
    let raw_bytes = b"\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c";

    let cases: [(&str, &[u8], Option<SoundFormat>); 13] = [
        ("sound/misc/menu1.wav", &valid_wav, Some(SoundFormat::Wav)),
        ("sound/misc/menu1", &valid_wav, Some(SoundFormat::Wav)),
        ("sound/misc/menu1.ogg", &valid_wav, Some(SoundFormat::Wav)),
        ("sound/misc/menu1.WAV", raw_bytes, Some(SoundFormat::Wav)),
        ("sound/misc/menu1.wave", raw_bytes, Some(SoundFormat::Wav)),
        ("sound/fx/hit.adpcm", raw_bytes, Some(SoundFormat::Adpcm)),
        ("sound/fx/hit.IMA", raw_bytes, Some(SoundFormat::Adpcm)),
        (
            "sound/fx/hit.wavelet",
            raw_bytes,
            Some(SoundFormat::Wavelet),
        ),
        ("sound/fx/hit.D4W", raw_bytes, Some(SoundFormat::Wavelet)),
        ("sound/dir.wav/noext", raw_bytes, None),
        ("sound/music/track.ogg", b"OggS\x00\x02\x00\x00", None),
        ("sound/misc/menu1.", raw_bytes, None),
        ("", b"", None),
    ];

    for (filename, bytes, expected) in cases {
        assert_eq!(
            detect_sound_format(filename, bytes),
            expected,
            "detect_sound_format({filename:?}) returned unexpected format"
        );
    }
}

#[test]
fn load_sound_bytes_dispatches_wav_resamples_and_reports_errors() {
    // 16-bit mono WAV loaded both with extension and via RIFF magic fallback.
    let pcm_in = sine_pcm_i16(256, 440.0, 22_050.0, 10_000.0);
    let mut pcm_bytes = Vec::with_capacity(pcm_in.len() * 2);
    for &s in &pcm_in {
        pcm_bytes.extend_from_slice(&s.to_le_bytes());
    }
    let wav_mono = build_pcm_wav(1, 22_050, 16, &pcm_bytes);

    let decoded = load_sound_bytes("sound/test/tone.wav", &wav_mono)
        .expect("valid 16-bit mono WAV should load");
    assert_eq!(decoded.sample_rate, 22_050, "sample_rate should be 22050");
    assert_eq!(decoded.channels, 1, "channels should be 1");
    assert_eq!(decoded.frame_count(), 256, "frame_count should be 256");
    assert_eq!(decoded.samples, pcm_in, "decoded PCM should match input");

    let magic_only = load_sound_bytes("sound/test/tone", &wav_mono)
        .expect("extensionless RIFF/WAVE bytes should load via magic detection");
    assert_eq!(
        magic_only, decoded,
        "magic-detected load should equal extension-detected load"
    );

    // Resampling helper and mono compression conversions.
    let resampled = load_sound_bytes_resampled("sound/test/tone.wav", &wav_mono, 44_100)
        .expect("resampling to 44100 Hz should succeed");
    assert_eq!(
        resampled.sample_rate, 44_100,
        "resampled sample_rate should be 44100"
    );
    assert_eq!(
        resampled.frame_count(),
        512,
        "2x upsampling should double frame count"
    );
    assert!(
        decoded.to_wavelet().is_some(),
        "mono DecodedAudio should compress to WaveletSound"
    );
    assert!(
        decoded.to_adpcm().is_some(),
        "mono DecodedAudio should compress to AdpcmSound"
    );

    // Stereo 8-bit WAV decodes properly and refuses mono-only encoders.
    let wav_stereo = build_pcm_wav(2, 11_025, 8, &[0, 128, 255, 128]);
    let stereo =
        load_sound_bytes("stereo.wav", &wav_stereo).expect("valid 8-bit stereo WAV should load");
    assert_eq!(stereo.channels, 2, "stereo channels should be 2");
    assert_eq!(stereo.frame_count(), 2, "stereo frame count should be 2");
    assert_eq!(
        stereo.samples,
        vec![-32_768, 0, 32_512, 0],
        "8-bit unsigned stereo samples should convert to signed i16"
    );
    assert!(
        stereo.to_wavelet().is_none(),
        "stereo audio should not encode as mono WaveletSound"
    );
    assert!(
        stereo.to_adpcm().is_none(),
        "stereo audio should not encode as mono AdpcmSound"
    );

    // Error paths.
    assert_eq!(
        load_sound_bytes("empty.wav", &[]),
        Err(CodecError::EmptyInput),
        "empty slice should fail with EmptyInput"
    );
    assert_eq!(
        load_sound_bytes("track.ogg", b"OggS\x00\x02"),
        Err(CodecError::UnknownFormat {
            filename: String::from("track.ogg")
        }),
        "unknown format should fail with UnknownFormat"
    );
    assert_eq!(
        load_sound_bytes("clip.adpcm", &[0x12, 0x34]),
        Err(CodecError::UnsupportedFormat(SoundFormat::Adpcm)),
        "raw .adpcm bytes should report UnsupportedFormat(Adpcm)"
    );
    assert_eq!(
        load_sound_bytes("clip.wavelet", &[0x7f, 0x7f, 0x7f, 0x7f]),
        Err(CodecError::UnsupportedFormat(SoundFormat::Wavelet)),
        "raw .wavelet bytes should report UnsupportedFormat(Wavelet)"
    );
    assert_eq!(
        load_sound_bytes_resampled("sound/test/tone.wav", &wav_mono, 0),
        Err(CodecError::InvalidTargetRate(0)),
        "zero target_rate should fail with InvalidTargetRate(0)"
    );

    let bad_wav_err = load_sound_bytes("broken.wav", b"not a valid riff header")
        .expect_err("corrupt .wav should fail");
    assert_eq!(
        bad_wav_err,
        CodecError::Wav(SoundError::InvalidRiffHeader),
        "corrupt .wav should wrap SoundError::InvalidRiffHeader"
    );
    assert!(
        bad_wav_err.source().is_some(),
        "CodecError::Wav should expose SoundError as std::error::Error::source"
    );
}

#[test]
fn wavelet_and_mulaw_match_c_reference_golden_hashes() {
    // Golden FNV-1a 32-bit digests captured directly from code/client/snd_wavelet.c:
    // 1. All 65,536 i16 inputs through MuLawEncode (-32768..=32767).
    let all_encoded: Vec<u8> = (i16::MIN..=i16::MAX).map(encode_mulaw_sample).collect();
    assert_eq!(
        fnv1a_32(&all_encoded),
        0xf26e_b512,
        "encode_mulaw_sample must match C MuLawEncode bit-for-bit across all 65,536 i16 values"
    );

    // 2. All 256 u8 inputs through MuLawDecode (little-endian i16 bytes).
    let table = build_mulaw_decode_table();
    let mut dec_bytes = Vec::with_capacity(512);
    for sample in table {
        dec_bytes.extend_from_slice(&sample.to_le_bytes());
    }
    assert_eq!(
        fnv1a_32(&dec_bytes),
        0xd3f9_cb95,
        "decode_mulaw_sample must match C MuLawDecode bit-for-bit across all 256 byte codes"
    );

    // 3. Forward and inverse wt1 on a 16-sample ramp (exact IEEE-754 f32 bit patterns).
    let mut ramp: Vec<f32> = (0_i16..16).map(|i| f32::from(i * 1000 - 7500)).collect();
    wt1(&mut ramp, 16, WaveletDirection::Forward);
    let mut fwd_bytes = Vec::with_capacity(64);
    for &v in &ramp {
        fwd_bytes.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(
        fnv1a_32(&fwd_bytes),
        0x111e_05c9,
        "forward wt1 must match C snd_wavelet.c IEEE-754 output bit-for-bit"
    );

    wt1(&mut ramp, 16, WaveletDirection::Inverse);
    let mut inv_bytes = Vec::with_capacity(64);
    for &v in &ramp {
        inv_bytes.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(
        fnv1a_32(&inv_bytes),
        0x3e07_dc5e,
        "inverse wt1 must match C snd_wavelet.c IEEE-754 output bit-for-bit"
    );

    // 4. Error-diffused encodeMuLaw stream across 256 full-range ramp samples.
    let stream_in: Vec<i16> = (0_i32..256)
        .map(|i| {
            let Ok(v) = i16::try_from(i * 257 - 32_768) else {
                panic!("ramp value fits in i16");
            };
            v
        })
        .collect();
    let mulaw = MuLawTable::new();
    let stream_out = mulaw.encode_stream(&stream_in);
    assert_eq!(
        fnv1a_32(&stream_out),
        0x8b09_681a,
        "MuLawTable::encode_stream must match C encodeMuLaw bit-for-bit"
    );
}

#[test]
fn real_q3a_pak0_wav_assets_load_and_roundtrip_wavelet_when_present() {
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

    let mut tested = 0_usize;
    let mut saw_multichunk = false;

    for path in candidates {
        let maybe_bytes = pak
            .read_file(path)
            .expect("reading real WAV from pak0.pk3 should not error");
        let Some(bytes) = maybe_bytes else {
            continue;
        };

        assert_eq!(
            detect_sound_format(path, &bytes),
            Some(SoundFormat::Wav),
            "real asset {path} should detect as WAV"
        );
        let decoded =
            load_sound_bytes(path, &bytes).expect("load_sound_bytes should decode real Q3A WAV");
        assert!(
            !decoded.samples.is_empty(),
            "real asset {path} should have non-empty PCM"
        );

        // Verify extensionless magic-based loading returns identical audio.
        let no_ext = path.strip_suffix(".wav").unwrap_or(path);
        let decoded_no_ext = load_sound_bytes(no_ext, &bytes)
            .expect("extensionless real Q3A WAV should decode via RIFF magic");
        assert_eq!(
            decoded_no_ext, decoded,
            "extensionless decode must match .wav decode for {path}"
        );

        let resampled = load_sound_bytes_resampled(path, &bytes, 22_050)
            .expect("resampling real Q3A WAV to 22050 Hz should succeed");
        assert!(
            !resampled.samples.is_empty(),
            "resampled real asset {path} should be non-empty"
        );

        if decoded.channels == 1 {
            let wavelet = encode_wavelet_sound(&decoded.samples);
            let roundtrip = decode_wavelet_sound(&wavelet);
            assert_eq!(
                roundtrip.len(),
                decoded.samples.len(),
                "wavelet round-trip must preserve exact sample count for {path}"
            );
            assert!(
                wavelet.encoded_bytes() <= decoded.samples.len() + 8,
                "wavelet encoding should compress {path} to ~1 byte/sample"
            );
            if wavelet.chunks.len() > 1 {
                saw_multichunk = true;
            }
            // Note: ioq3's 3-level D4 wt1 amplifies low-frequency peaks by 2*sqrt(2) (~2.83x)
            // before clamping to i16 range in encodeWavelet, so full-scale bass explosions
            // clip slightly; both full-scale correlation/SNR and unclipped headroom SNR are checked.
            let snr = compute_snr_db(&decoded.samples, &roundtrip);
            let corr = pearson_correlation(&decoded.samples, &roundtrip);
            assert!(
                snr > 5.0 && corr > 0.85,
                "real Q3A WAV {path} raw wavelet round-trip should preserve waveform (SNR={snr:.2} dB, corr={corr:.3})"
            );

            let headroom: Vec<i16> = decoded.samples.iter().map(|&s| s / 3).collect();
            let headroom_rt = decode_wavelet_sound(&encode_wavelet_sound(&headroom));
            let headroom_snr = compute_snr_db(&headroom, &headroom_rt);
            assert!(
                headroom_snr > 24.0,
                "real Q3A WAV {path} unclipped wavelet round-trip SNR should exceed 24 dB, got {headroom_snr:.2} dB"
            );
            tested += 1;
        }
    }

    assert!(
        tested >= 2,
        "expected at least 2 mono Q3A WAV assets in {baseq3:?}, tested {tested}"
    );
    assert!(
        saw_multichunk,
        "expected at least one multi-chunk (> {WAVELET_CHUNK_SAMPLES} samples) Q3A WAV asset"
    );
}
