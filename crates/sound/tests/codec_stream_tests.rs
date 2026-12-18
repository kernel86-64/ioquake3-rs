use std::error::Error as _;
use std::f64::consts::PI;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::adpcm::adpcm_encode_sound;
use ioq3_sound::codec_stream::{
    AudioStream, CacheError, CachePinPolicy, DEFAULT_SOUND_CACHE_BYTES, MemoryPcmStream,
    ResampleQuality, SfxCacheEntry, SfxCompression, SoundMemoryCache, StreamInfo, WavStream,
    decode_storage_format, encode_storage_format, estimate_byte_footprint, resample_mono_i16,
    resample_stereo_i16, resolve_codec_candidates,
};
use ioq3_sound::wav::{SoundError, WAV_FORMAT_PCM, parse_wav, resample_sfx};
use ioq3_sound::wavelet::encode_wavelet_sound;

struct WavSpec<'a> {
    format: u16,
    channels: u16,
    rate: u32,
    bits_per_sample: u16,
    data: &'a [u8],
    extra_chunks_before_fmt: &'a [(&'a [u8; 4], &'a [u8])],
    extra_fmt_bytes: &'a [u8],
    trailing_chunks: &'a [(&'a [u8; 4], &'a [u8])],
}

fn build_pcm_wav(channels: u16, rate: u32, bits_per_sample: u16, data: &[u8]) -> Vec<u8> {
    build_wav(&WavSpec {
        format: WAV_FORMAT_PCM,
        channels,
        rate,
        bits_per_sample,
        data,
        extra_chunks_before_fmt: &[],
        extra_fmt_bytes: &[],
        trailing_chunks: &[],
    })
}

fn build_wav(spec: &WavSpec<'_>) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");

    for (tag, payload) in spec.extra_chunks_before_fmt {
        body.extend_from_slice(*tag);
        let Ok(len) = u32::try_from(payload.len()) else {
            panic!("extra chunk length fits in u32");
        };
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            body.push(0);
        }
    }

    let fmt_len = 16 + spec.extra_fmt_bytes.len();
    body.extend_from_slice(b"fmt ");
    let Ok(fmt_len_u32) = u32::try_from(fmt_len) else {
        panic!("fmt chunk length fits in u32");
    };
    body.extend_from_slice(&fmt_len_u32.to_le_bytes());
    body.extend_from_slice(&spec.format.to_le_bytes());
    body.extend_from_slice(&spec.channels.to_le_bytes());
    body.extend_from_slice(&spec.rate.to_le_bytes());
    let width_bytes = spec.bits_per_sample / 8;
    let byte_rate = spec.rate * u32::from(spec.channels) * u32::from(width_bytes);
    let block_align = spec.channels * width_bytes;
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&spec.bits_per_sample.to_le_bytes());
    body.extend_from_slice(spec.extra_fmt_bytes);
    if !fmt_len.is_multiple_of(2) {
        body.push(0);
    }

    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(spec.data.len()) else {
        panic!("data chunk length fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(spec.data);
    if !spec.data.len().is_multiple_of(2) && !spec.trailing_chunks.is_empty() {
        body.push(0);
    }

    for (tag, payload) in spec.trailing_chunks {
        body.extend_from_slice(*tag);
        let Ok(len) = u32::try_from(payload.len()) else {
            panic!("trailing chunk length fits in u32");
        };
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            body.push(0);
        }
    }

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("RIFF body length fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn samples_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        raw.extend_from_slice(&sample.to_le_bytes());
    }
    raw
}

fn usize_to_f64(value: usize) -> f64 {
    let Ok(u) = u32::try_from(value) else {
        panic!("test index {value} fits in u32");
    };
    f64::from(u)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "test waveform generator converts bounded f64 sine values into i16"
)]
fn f64_to_i16(value: f64) -> i16 {
    value
        .round()
        .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn sine_pcm_i16(len: usize, freq_hz: f64, sample_rate: u32, amplitude: f64) -> Vec<i16> {
    let rate_f = f64::from(sample_rate);
    (0..len)
        .map(|i| {
            let phase = 2.0 * PI * freq_hz * usize_to_f64(i) / rate_f;
            f64_to_i16(phase.sin() * amplitude)
        })
        .collect()
}

fn rms_error_i16(reference: &[i16], actual: &[i16]) -> f64 {
    assert_eq!(
        reference.len(),
        actual.len(),
        "RMS error slices must have identical lengths"
    );
    if reference.is_empty() {
        return 0.0;
    }
    let mse = reference
        .iter()
        .zip(actual.iter())
        .map(|(&r, &a)| {
            let diff = f64::from(r) - f64::from(a);
            diff * diff
        })
        .sum::<f64>()
        / usize_to_f64(reference.len());
    mse.sqrt()
}

fn snr_db(reference: &[i16], decoded: &[i16]) -> f64 {
    assert_eq!(
        reference.len(),
        decoded.len(),
        "SNR slices must have identical lengths"
    );
    let mut signal = 0.0_f64;
    let mut noise = 0.0_f64;
    for (&r, &d) in reference.iter().zip(decoded.iter()) {
        let rf = f64::from(r);
        let diff = rf - f64::from(d);
        signal += rf * rf;
        noise += diff * diff;
    }
    if noise == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal / noise).log10()
}

/// Reader wrapper that tracks the highest byte offset ever read and total bytes read.
#[derive(Debug)]
struct CountingReader<R> {
    inner: R,
    bytes_read: usize,
    max_read_end: u64,
}

impl<R> CountingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
            max_read_end: 0,
        }
    }
}

impl<R: Read + Seek> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let before = self.inner.stream_position()?;
        let n = self.inner.read(buf)?;
        self.bytes_read += n;
        let end = before + u64::try_from(n).unwrap_or(0);
        if end > self.max_read_end {
            self.max_read_end = end;
        }
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn drain_in_chunks<S: AudioStream>(stream: &mut S, chunk_len: usize) -> Vec<i16> {
    let mut out = Vec::new();
    let mut buf = vec![0_i16; chunk_len];
    loop {
        let Ok(n) = stream.read_pcm_i16(&mut buf) else {
            panic!("chunked stream read should succeed");
        };
        if n == 0 {
            break;
        }
        let ch = usize::from(stream.info().channels);
        assert!(
            n.is_multiple_of(ch),
            "read_pcm_i16 must always return complete frames (n={n}, channels={ch})"
        );
        out.extend_from_slice(&buf[..n]);
    }
    assert_eq!(
        stream.remaining_frames(),
        0,
        "stream should report zero remaining frames after draining"
    );
    out
}

// ============================================================================
// 1. WavStream & AudioStream Tests
// ============================================================================

#[test]
fn wav_stream_open_does_not_read_payload_into_ram() {
    let samples = sine_pcm_i16(8_192, 440.0, 22_050, 20_000.0);
    let raw = samples_to_le_bytes(&samples);
    let wav = build_pcm_wav(1, 22_050, 16, &raw);

    let counting = CountingReader::new(Cursor::new(wav));
    let Ok(mut stream) = WavStream::open(counting) else {
        panic!("valid WAV stream should open");
    };

    let data_offset = stream.data_offset();
    assert_eq!(
        stream.info(),
        StreamInfo {
            sample_rate: 22_050,
            width_bytes: 2,
            channels: 1,
            total_samples: 8_192,
            data_size: 16_384,
        },
        "StreamInfo should match WAV header metadata"
    );
    assert_eq!(
        stream.remaining_frames(),
        8_192,
        "remaining_frames should start at total_samples"
    );

    // Read a single small chunk of 64 samples (128 bytes) and verify only header + 128 bytes were read.
    let mut first_chunk = [0_i16; 64];
    let Ok(read_count) = stream.read_pcm_i16(&mut first_chunk) else {
        panic!("reading initial 64 samples should succeed");
    };
    assert_eq!(read_count, 64, "should read exactly 64 samples");
    assert_eq!(
        &first_chunk[..],
        &samples[..64],
        "first streamed chunk should match original PCM"
    );

    let reader = stream.into_inner();
    assert_eq!(
        reader.max_read_end,
        data_offset + 128,
        "opening + reading 64 samples must not touch remaining payload bytes"
    );
    assert!(
        reader.bytes_read < 256,
        "total bytes read ({}) should be tiny compared to 16 KiB payload",
        reader.bytes_read
    );
}

fn assert_wav_stream_matches_parse_wav(label: &str, wav: &[u8]) {
    let Ok((expected_info, expected_pcm)) = parse_wav(wav) else {
        panic!("parse_wav should succeed for {label}");
    };

    // Test various chunk sizes including prime/odd sizes and huge single-shot reads.
    for chunk_size in [2_usize, 3, 7, 64, 513, 4096, 16_384] {
        let Ok(mut stream) = WavStream::open(Cursor::new(wav)) else {
            panic!("WavStream::open should succeed for {label}");
        };
        let info = stream.info();
        assert_eq!(info.sample_rate, expected_info.rate, "{label} rate parity");
        assert_eq!(
            info.width_bytes, expected_info.width,
            "{label} width parity"
        );
        assert_eq!(
            info.channels, expected_info.channels,
            "{label} channels parity"
        );
        assert_eq!(
            info.total_samples, expected_info.samples,
            "{label} total_samples parity"
        );
        assert_eq!(
            info.data_size, expected_info.data_size,
            "{label} data_size parity"
        );

        let streamed = drain_in_chunks(&mut stream, chunk_size);
        assert_eq!(
            streamed, expected_pcm,
            "{label} streamed PCM must match parse_wav at chunk_size={chunk_size}"
        );

        let Ok(()) = stream.rewind() else {
            panic!("rewind should succeed for {label}");
        };
        assert_eq!(
            stream.remaining_frames(),
            expected_info.samples,
            "{label} remaining_frames should reset after rewind"
        );
        assert_eq!(
            stream.frames_read(),
            0,
            "{label} frames_read should reset to 0 after rewind"
        );
        let Ok(replayed) = stream.read_all_pcm_i16() else {
            panic!("read_all_pcm_i16 after rewind should succeed for {label}");
        };
        assert_eq!(
            replayed, expected_pcm,
            "{label} post-rewind playback must match parse_wav bit-for-bit"
        );
    }
}

#[test]
fn wav_stream_matches_parse_wav_for_synthetic_8bit_and_16bit_mono_and_stereo() {
    let raw_8_mono: Vec<u8> = (0_u8..=255).collect();
    let wav_8_mono = build_pcm_wav(1, 11_025, 8, &raw_8_mono);

    let raw_8_stereo: Vec<u8> = (0_u16..300)
        .flat_map(|i| {
            let l = u8::try_from(i % 256).unwrap_or(0);
            let r = u8::try_from(255 - (i % 256)).unwrap_or(0);
            [l, r]
        })
        .collect();
    let wav_8_stereo = build_wav(&WavSpec {
        format: WAV_FORMAT_PCM,
        channels: 2,
        rate: 22_050,
        bits_per_sample: 8,
        data: &raw_8_stereo,
        extra_chunks_before_fmt: &[(b"JUNK", b"abc")],
        extra_fmt_bytes: &[],
        trailing_chunks: &[(b"LIST", b"trailing-metadata")],
    });

    let pcm_16_mono = sine_pcm_i16(5_123, 660.0, 44_100, 30_000.0);
    let raw_16_mono = samples_to_le_bytes(&pcm_16_mono);
    let wav_16_mono = build_wav(&WavSpec {
        format: WAV_FORMAT_PCM,
        channels: 1,
        rate: 44_100,
        bits_per_sample: 16,
        data: &raw_16_mono,
        extra_chunks_before_fmt: &[],
        extra_fmt_bytes: &[0x00, 0x00],
        trailing_chunks: &[],
    });

    let pcm_16_stereo: Vec<i16> = (0_i32..3_333)
        .flat_map(|i| {
            let l = i16::try_from((i * 19 - 30_000).clamp(-32_768, 32_767)).unwrap_or(0);
            let r = i16::try_from((30_000 - i * 17).clamp(-32_768, 32_767)).unwrap_or(0);
            [l, r]
        })
        .collect();
    let raw_16_stereo = samples_to_le_bytes(&pcm_16_stereo);
    let wav_16_stereo = build_wav(&WavSpec {
        format: WAV_FORMAT_PCM,
        channels: 2,
        rate: 48_000,
        bits_per_sample: 16,
        data: &raw_16_stereo,
        extra_chunks_before_fmt: &[(b"JUNK", b"12345")],
        extra_fmt_bytes: &[0x00, 0x00, 0x01],
        trailing_chunks: &[(b"INFO", b"q3a-stereo")],
    });

    assert_wav_stream_matches_parse_wav("8-bit mono", &wav_8_mono);
    assert_wav_stream_matches_parse_wav("8-bit stereo", &wav_8_stereo);
    assert_wav_stream_matches_parse_wav("16-bit mono", &wav_16_mono);
    assert_wav_stream_matches_parse_wav("16-bit stereo", &wav_16_stereo);
}

#[test]
fn wav_stream_handles_too_small_output_buffer_seek_frame_and_empty_data() {
    let stereo_pcm = [100_i16, -100, 200, -200, 300, -300, 400, -400];
    let wav = build_pcm_wav(2, 22_050, 16, &samples_to_le_bytes(&stereo_pcm));
    let Ok(mut stream) = WavStream::open(Cursor::new(wav)) else {
        panic!("stereo WAV should open");
    };

    // Output buffer shorter than 1 stereo frame must return 0 without advancing cursor.
    let mut tiny = [0_i16; 1];
    let Ok(n) = stream.read_pcm_i16(&mut tiny) else {
        panic!("1-element stereo read should return Ok(0)");
    };
    assert_eq!(n, 0, "buffer smaller than 1 stereo frame must read 0");
    assert_eq!(
        stream.remaining_frames(),
        4,
        "failed tiny buffer read must not consume frames"
    );

    // Seek directly to frame 2 and read the remaining 2 frames.
    let Ok(()) = stream.seek_frame(2) else {
        panic!("seek_frame(2) should succeed");
    };
    assert_eq!(
        stream.remaining_frames(),
        2,
        "seeking to frame 2 of 4 leaves 2 frames"
    );
    let mut tail = [0_i16; 4];
    let Ok(read_tail) = stream.read_pcm_i16(&mut tail) else {
        panic!("reading remaining stereo frames should succeed");
    };
    assert_eq!(read_tail, 4, "should read 2 stereo frames (4 samples)");
    assert_eq!(
        tail,
        [300, -300, 400, -400],
        "seek_frame(2) must align to exact stereo frame boundary"
    );

    // Out-of-range seek fails with TruncatedData.
    assert_eq!(
        stream.seek_frame(5),
        Err(SoundError::TruncatedData),
        "seeking past total_samples must fail with TruncatedData"
    );

    // Empty (0-sample) valid WAV stream.
    let empty_wav = build_pcm_wav(1, 22_050, 16, &[]);
    let Ok(mut empty_stream) = WavStream::open(Cursor::new(empty_wav)) else {
        panic!("0-sample WAV should open cleanly");
    };
    assert_eq!(
        empty_stream.remaining_frames(),
        0,
        "0-sample WAV has 0 remaining frames"
    );
    assert_eq!(
        empty_stream.info().duration_seconds(),
        0.0,
        "0-sample WAV has 0.0s duration"
    );
    let mut buf = [0_i16; 16];
    let Ok(empty_read) = empty_stream.read_pcm_i16(&mut buf) else {
        panic!("reading from 0-sample WAV should return Ok(0)");
    };
    assert_eq!(empty_read, 0, "0-sample WAV reads 0 samples");
    let Ok(()) = empty_stream.rewind() else {
        panic!("rewinding 0-sample WAV should succeed");
    };
}

#[test]
fn wav_stream_rejects_malformed_inputs_matching_parse_wav() {
    let mut neg_chunk = Vec::from(*b"RIFF\x10\x00\x00\x00WAVEJUNK");
    neg_chunk.extend_from_slice(&(-4_i32).to_le_bytes());

    let mut truncated_data = build_pcm_wav(1, 22_050, 16, &[0_u8; 20]);
    truncated_data.truncate(truncated_data.len() - 4);

    let malformed_cases: [(&str, Vec<u8>, SoundError); 10] = [
        ("empty", Vec::new(), SoundError::InvalidRiffHeader),
        (
            "bad magic",
            b"NOTARIFFWAVE".to_vec(),
            SoundError::InvalidRiffHeader,
        ),
        (
            "missing fmt",
            b"RIFF\x04\x00\x00\x00WAVE".to_vec(),
            SoundError::MissingFmtChunk,
        ),
        (
            "negative chunk len",
            neg_chunk,
            SoundError::InvalidChunkLength,
        ),
        (
            "unsupported format",
            build_wav(&WavSpec {
                format: 3,
                channels: 1,
                rate: 22_050,
                bits_per_sample: 16,
                data: &[0, 0],
                extra_chunks_before_fmt: &[],
                extra_fmt_bytes: &[],
                trailing_chunks: &[],
            }),
            SoundError::UnsupportedFormat(3),
        ),
        (
            "unsupported channels",
            build_pcm_wav(4, 22_050, 16, &[0; 8]),
            SoundError::UnsupportedChannels(4),
        ),
        (
            "zero sample rate",
            build_pcm_wav(1, 0, 16, &[0, 0]),
            SoundError::UnsupportedSampleRate(0),
        ),
        (
            "unsupported bit depth",
            build_pcm_wav(1, 22_050, 24, &[0; 6]),
            SoundError::UnsupportedBitDepth(24),
        ),
        (
            "missing data chunk",
            {
                let mut w = build_pcm_wav(1, 22_050, 16, &[]);
                // Strip the trailing 8-byte "data" header.
                w.truncate(w.len() - 8);
                w
            },
            SoundError::MissingDataChunk,
        ),
        ("truncated data", truncated_data, SoundError::TruncatedData),
    ];

    for (label, bytes, expected_err) in malformed_cases {
        assert_eq!(
            parse_wav(&bytes),
            Err(expected_err.clone()),
            "parse_wav baseline mismatch for {label}"
        );
        let opened = WavStream::open(Cursor::new(&bytes));
        assert_eq!(
            opened.err(),
            Some(expected_err),
            "WavStream::open must return matching SoundError for {label}"
        );
    }
}

#[test]
fn memory_pcm_stream_supports_adpcm_wavelet_and_rewind() {
    let source = sine_pcm_i16(2_048, 520.0, 22_050, 14_000.0);

    // IMA ADPCM -> MemoryPcmStream
    let adpcm = adpcm_encode_sound(&source);
    let Ok(mut adpcm_stream) = MemoryPcmStream::from_adpcm(&adpcm, 22_050) else {
        panic!("MemoryPcmStream::from_adpcm should succeed");
    };
    assert_eq!(
        adpcm_stream.info().total_samples,
        source.len(),
        "ADPCM stream should preserve frame count"
    );
    let pass1 = drain_in_chunks(&mut adpcm_stream, 97);
    let Ok(()) = adpcm_stream.rewind() else {
        panic!("MemoryPcmStream rewind should succeed");
    };
    let pass2 = drain_in_chunks(&mut adpcm_stream, 256);
    assert_eq!(
        pass1, pass2,
        "MemoryPcmStream rewind must replay identical ADPCM samples"
    );
    assert_eq!(
        pass1,
        adpcm.decode(),
        "MemoryPcmStream must stream exact decoded ADPCM samples"
    );

    // Wavelet -> MemoryPcmStream
    let wavelet = encode_wavelet_sound(&source);
    let Ok(mut wavelet_stream) = MemoryPcmStream::from_wavelet(&wavelet, 22_050) else {
        panic!("MemoryPcmStream::from_wavelet should succeed");
    };
    let streamed_wav = drain_in_chunks(&mut wavelet_stream, 111);
    assert_eq!(
        streamed_wav,
        wavelet.decode(),
        "MemoryPcmStream must stream exact decoded wavelet samples"
    );

    // Validation errors & stereo odd-sample alignment
    assert_eq!(
        MemoryPcmStream::new(0, 1, vec![0; 4]),
        Err(SoundError::UnsupportedSampleRate(0)),
        "zero sample rate must be rejected"
    );
    assert_eq!(
        MemoryPcmStream::new(22_050, 3, vec![0; 6]),
        Err(SoundError::UnsupportedChannels(3)),
        "unsupported channel count must be rejected"
    );
    let Ok(stereo) = MemoryPcmStream::new(22_050, 2, vec![1, 2, 3, 4, 999]) else {
        panic!("stereo MemoryPcmStream should align odd sample count");
    };
    assert_eq!(
        stereo.info().total_samples,
        2,
        "dangling trailing stereo sample must be truncated"
    );
    assert_eq!(
        stereo.samples(),
        &[1, 2, 3, 4],
        "aligned stereo samples should drop trailing unpaired sample"
    );
}

#[test]
fn resolve_codec_candidates_matches_snd_codec_fallback_order() {
    assert_eq!(
        resolve_codec_candidates("sound/weapons/rocket.WAV", &["wav", "ogg", "opus"]),
        vec![
            "sound/weapons/rocket.WAV".to_owned(),
            "sound/weapons/rocket.ogg".to_owned(),
            "sound/weapons/rocket.opus".to_owned(),
        ],
        "matching extension should be tried first followed by remaining codecs"
    );

    assert_eq!(
        resolve_codec_candidates("sound/dir.v1/ambient", &["wav", "ogg"]),
        vec![
            "sound/dir.v1/ambient.wav".to_owned(),
            "sound/dir.v1/ambient.ogg".to_owned(),
        ],
        "extensionless filename with dot in parent directory should probe all codecs"
    );

    assert!(
        resolve_codec_candidates("", &["wav"]).is_empty(),
        "empty filename should yield no candidates"
    );
    assert!(
        resolve_codec_candidates("sound/a.wav", &[]).is_empty(),
        "empty extension list should yield no candidates"
    );
}

#[test]
fn wav_stream_matches_parse_wav_on_real_q3a_pak0_assets_when_present() {
    let baseq3 = Path::new("/mnt/TOSHIBA2TB/Games/q3a/baseq3");
    if !baseq3.is_dir() {
        return;
    }

    let Ok(pak) = PakSet::open(baseq3) else {
        panic!("should open baseq3 pk3 archives");
    };
    let candidates = [
        "sound/world/buzzer.wav",
        "sound/feedback/hit.wav",
        "sound/feedback/1_frag.wav",
        "sound/weapons/rocket/rocklf1a.wav",
        "sound/weapons/plasma/hyprbf1a.wav",
        "sound/items/n_health.wav",
        "sound/misc/menu1.wav",
    ];

    let mut tested = 0_usize;
    let mut saw_8bit = false;
    let mut saw_16bit = false;

    for path in candidates {
        let Ok(maybe_bytes) = pak.read_file(path) else {
            panic!("pk3 read should not error for {path}");
        };
        let Some(bytes) = maybe_bytes else {
            continue;
        };

        let Ok((expected_info, expected_pcm)) = parse_wav(&bytes) else {
            panic!("parse_wav should decode real Q3A asset {path}");
        };
        let Ok(mut stream) = WavStream::open(Cursor::new(&bytes)) else {
            panic!("WavStream::open should decode real Q3A asset {path}");
        };

        assert_eq!(
            stream.info().sample_rate,
            expected_info.rate,
            "{path} sample_rate mismatch"
        );
        assert_eq!(
            stream.info().width_bytes,
            expected_info.width,
            "{path} width_bytes mismatch"
        );
        assert_eq!(
            stream.info().channels,
            expected_info.channels,
            "{path} channels mismatch"
        );
        assert_eq!(
            stream.info().total_samples,
            expected_info.samples,
            "{path} total_samples mismatch"
        );

        let pass1 = drain_in_chunks(&mut stream, 127);
        assert_eq!(
            pass1, expected_pcm,
            "incremental 127-sample WavStream decode must match parse_wav for {path}"
        );

        let Ok(()) = stream.rewind() else {
            panic!("rewind should succeed on real Q3A asset {path}");
        };
        let pass2 = drain_in_chunks(&mut stream, 512);
        assert_eq!(
            pass2, expected_pcm,
            "rewound 512-sample WavStream decode must repeat identically for {path}"
        );

        if expected_info.width == 1 {
            saw_8bit = true;
        } else if expected_info.width == 2 {
            saw_16bit = true;
        }
        tested += 1;
    }

    assert!(
        tested >= 4,
        "expected at least 4 real Q3A WAV assets in {baseq3:?}, tested {tested}"
    );
    assert!(
        saw_8bit && saw_16bit,
        "expected both 8-bit and 16-bit real Q3A WAV assets to be tested"
    );
}

// ============================================================================
// 2. Resampler & Storage Format Tests
// ============================================================================

#[test]
fn resampler_handles_empty_zero_rates_identity_and_single_sample() {
    let sample_data = [100_i16, -200, 300, -400];
    let qualities = [
        ResampleQuality::NearestQ3,
        ResampleQuality::Linear,
        ResampleQuality::CubicHermite,
    ];

    for quality in qualities {
        assert!(
            resample_mono_i16(&[], 22_050, 44_100, quality).is_empty(),
            "empty mono input must produce empty output ({quality:?})"
        );
        assert!(
            resample_mono_i16(&sample_data, 0, 22_050, quality).is_empty(),
            "zero src_rate mono must produce empty output ({quality:?})"
        );
        assert!(
            resample_mono_i16(&sample_data, 22_050, 0, quality).is_empty(),
            "zero dst_rate mono must produce empty output ({quality:?})"
        );
        assert_eq!(
            resample_mono_i16(&sample_data, 22_050, 22_050, quality),
            sample_data,
            "identity rate mono must return exact copy ({quality:?})"
        );

        assert!(
            resample_stereo_i16(&[], 22_050, 44_100, quality).is_empty(),
            "empty stereo input must produce empty output ({quality:?})"
        );
        assert!(
            resample_stereo_i16(&[42], 11_025, 22_050, quality).is_empty(),
            "incomplete 1-sample stereo input must produce empty output ({quality:?})"
        );
        assert!(
            resample_stereo_i16(&sample_data, 0, 22_050, quality).is_empty(),
            "zero src_rate stereo must produce empty output ({quality:?})"
        );
        assert!(
            resample_stereo_i16(&sample_data, 22_050, 0, quality).is_empty(),
            "zero dst_rate stereo must produce empty output ({quality:?})"
        );
        assert_eq!(
            resample_stereo_i16(&sample_data, 48_000, 48_000, quality),
            sample_data,
            "identity rate stereo must return exact copy ({quality:?})"
        );

        // Single-sample upsampling (11025 -> 22050) produces 2 identical samples without panicking.
        assert_eq!(
            resample_mono_i16(&[12_345], 11_025, 22_050, quality),
            vec![12_345, 12_345],
            "single-sample 2x upsample should preserve value ({quality:?})"
        );
        assert!(
            resample_mono_i16(&[12_345], 44_100, 22_050, quality).is_empty(),
            "single-sample 2x downsample has floor(0.5) == 0 frames ({quality:?})"
        );
    }
}

#[test]
fn resampler_produces_exact_frame_counts_and_nearest_q3_matches_wav_resample_sfx() {
    let mono = sine_pcm_i16(1_000, 440.0, 22_050, 18_000.0);
    let stereo: Vec<i16> = mono
        .iter()
        .enumerate()
        .flat_map(|(i, &s)| [s, -s / 2 + i16::try_from(i % 17).unwrap_or(0)])
        .collect();

    let rate_pairs = [
        (11_025_u32, 22_050_u32),
        (11_025, 44_100),
        (11_025, 48_000),
        (22_050, 44_100),
        (22_050, 48_000),
        (44_100, 22_050),
        (44_100, 48_000),
        (48_000, 44_100),
        (48_000, 22_050),
    ];

    for (src_rate, dst_rate) in rate_pairs {
        let expected_frames = (1_000_usize * usize::try_from(dst_rate).unwrap_or(0))
            / usize::try_from(src_rate).unwrap_or(1);

        let wav_mono_ref = resample_sfx(&mono, src_rate, 1, dst_rate);
        let wav_stereo_ref = resample_sfx(&stereo, src_rate, 2, dst_rate);

        for quality in [
            ResampleQuality::NearestQ3,
            ResampleQuality::Linear,
            ResampleQuality::CubicHermite,
        ] {
            let out_mono = resample_mono_i16(&mono, src_rate, dst_rate, quality);
            assert_eq!(
                out_mono.len(),
                expected_frames,
                "mono output length mismatch for {src_rate}->{dst_rate} ({quality:?})"
            );

            let out_stereo = resample_stereo_i16(&stereo, src_rate, dst_rate, quality);
            assert_eq!(
                out_stereo.len(),
                expected_frames * 2,
                "stereo output length mismatch for {src_rate}->{dst_rate} ({quality:?})"
            );

            if quality == ResampleQuality::NearestQ3 {
                assert_eq!(
                    out_mono, wav_mono_ref,
                    "NearestQ3 mono must match crate::wav::resample_sfx for {src_rate}->{dst_rate}"
                );
                assert_eq!(
                    out_stereo, wav_stereo_ref,
                    "NearestQ3 stereo must match crate::wav::resample_sfx for {src_rate}->{dst_rate}"
                );
            }
        }
    }
}

#[test]
fn resampler_preserves_dc_levels_and_clamps_extreme_edges_without_overflow() {
    let dc_levels = [0_i16, 1, -1, 12_345, -23_456, i16::MIN, i16::MAX];
    let qualities = [
        ResampleQuality::NearestQ3,
        ResampleQuality::Linear,
        ResampleQuality::CubicHermite,
    ];
    let rate_pairs = [(11_025, 22_050), (44_100, 22_050), (44_100, 48_000)];

    for dc in dc_levels {
        let mono = vec![dc; 128];
        let stereo: Vec<i16> = (0..128).flat_map(|_| [dc, dc.saturating_neg()]).collect();

        for (src_rate, dst_rate) in rate_pairs {
            for quality in qualities {
                let resampled_mono = resample_mono_i16(&mono, src_rate, dst_rate, quality);
                assert!(
                    resampled_mono.iter().all(|&s| s == dc),
                    "mono DC={dc} must be preserved exactly for {src_rate}->{dst_rate} ({quality:?})"
                );

                let resampled_stereo = resample_stereo_i16(&stereo, src_rate, dst_rate, quality);
                for &[left, right] in resampled_stereo.as_chunks::<2>().0 {
                    assert_eq!(
                        left, dc,
                        "stereo left DC={dc} must be preserved ({quality:?})"
                    );
                    assert_eq!(
                        right,
                        dc.saturating_neg(),
                        "stereo right DC must be preserved ({quality:?})"
                    );
                }
            }
        }
    }

    // Extreme full-scale step edge causes cubic Hermite overshoot; verify clamping works cleanly.
    let mut step = vec![i16::MIN; 32];
    step.extend(std::iter::repeat_n(i16::MAX, 32));
    let upsampled = resample_mono_i16(&step, 11_025, 48_000, ResampleQuality::CubicHermite);
    assert_eq!(
        upsampled[0],
        i16::MIN,
        "start of full-scale step must stay at i16::MIN"
    );
    assert_eq!(
        upsampled.last().copied(),
        Some(i16::MAX),
        "end of full-scale step must stay at i16::MAX"
    );
}

#[test]
fn resampler_sine_wave_fidelity_improves_from_nearest_to_linear_to_cubic_hermite() {
    // 1) Upsampling 11025 Hz -> 22050 Hz of a 1200 Hz sine wave.
    let src_rate = 11_025_u32;
    let dst_rate = 22_050_u32;
    let freq_hz = 1_200.0_f64;
    let amplitude = 20_000.0_f64;

    let src = sine_pcm_i16(512, freq_hz, src_rate, amplitude);
    let ideal = sine_pcm_i16(1_024, freq_hz, dst_rate, amplitude);

    let out_nearest = resample_mono_i16(&src, src_rate, dst_rate, ResampleQuality::NearestQ3);
    let out_linear = resample_mono_i16(&src, src_rate, dst_rate, ResampleQuality::Linear);
    let out_cubic = resample_mono_i16(&src, src_rate, dst_rate, ResampleQuality::CubicHermite);

    // Exclude boundary samples (first/last 8) where clamped edge derivatives differ slightly.
    let trim = 8..1_016;
    let rms_nearest = rms_error_i16(&ideal[trim.clone()], &out_nearest[trim.clone()]);
    let rms_linear = rms_error_i16(&ideal[trim.clone()], &out_linear[trim.clone()]);
    let rms_cubic = rms_error_i16(&ideal[trim.clone()], &out_cubic[trim.clone()]);
    let cubic_snr = snr_db(&ideal[trim.clone()], &out_cubic[trim]);

    assert!(
        rms_cubic < rms_linear && rms_linear < rms_nearest,
        "expected RMS(CubicHermite)={rms_cubic:.2} < RMS(Linear)={rms_linear:.2} < RMS(NearestQ3)={rms_nearest:.2}"
    );
    assert!(
        rms_cubic < 60.0 && rms_cubic < rms_linear / 5.0 && cubic_snr > 48.0,
        "CubicHermite 11025->22050 sine should beat Linear by >5x with SNR > 48 dB (rms={rms_cubic:.2}, linear={rms_linear:.2}, snr={cubic_snr:.2} dB)"
    );

    // 2) Non-integer ratio upsampling 22050 Hz -> 48000 Hz of a 1000 Hz sine wave.
    let src_22k = sine_pcm_i16(500, 1_000.0, 22_050, amplitude);
    let out_48k_nearest = resample_mono_i16(&src_22k, 22_050, 48_000, ResampleQuality::NearestQ3);
    let out_48k_linear = resample_mono_i16(&src_22k, 22_050, 48_000, ResampleQuality::Linear);
    let out_48k_cubic = resample_mono_i16(&src_22k, 22_050, 48_000, ResampleQuality::CubicHermite);
    let ideal_48k = sine_pcm_i16(out_48k_cubic.len(), 1_000.0, 48_000, amplitude);
    let trim_48k = 12..(ideal_48k.len() - 12);
    let rms_48_n = rms_error_i16(
        &ideal_48k[trim_48k.clone()],
        &out_48k_nearest[trim_48k.clone()],
    );
    let rms_48_l = rms_error_i16(
        &ideal_48k[trim_48k.clone()],
        &out_48k_linear[trim_48k.clone()],
    );
    let rms_48_c = rms_error_i16(
        &ideal_48k[trim_48k.clone()],
        &out_48k_cubic[trim_48k.clone()],
    );
    assert!(
        rms_48_c < rms_48_l && rms_48_l < rms_48_n,
        "22050->48000 RMS ordering violated: cubic={rms_48_c:.2}, linear={rms_48_l:.2}, nearest={rms_48_n:.2}"
    );
    assert!(
        snr_db(&ideal_48k[trim_48k.clone()], &out_48k_cubic[trim_48k]) > 65.0,
        "CubicHermite 22050->48000 1 kHz sine SNR should exceed 65 dB"
    );

    // 3) Downsampling 44100 Hz -> 22050 Hz of a passband 1000 Hz sine wave.
    let src_44k = sine_pcm_i16(1_024, 1_000.0, 44_100, amplitude);
    let ideal_22k = sine_pcm_i16(512, 1_000.0, 22_050, amplitude);
    for quality in [
        ResampleQuality::NearestQ3,
        ResampleQuality::Linear,
        ResampleQuality::CubicHermite,
    ] {
        let down = resample_mono_i16(&src_44k, 44_100, 22_050, quality);
        let rms = rms_error_i16(&ideal_22k, &down);
        assert!(
            rms < 1.0,
            "44100->22050 exact 2:1 downsampling of passband sine should be exact ({quality:?}), rms={rms:.3}"
        );
    }
}

#[test]
fn resample_stereo_preserves_independent_left_and_right_channels() {
    let left_in = sine_pcm_i16(400, 440.0, 22_050, 22_000.0);
    let right_in = sine_pcm_i16(400, 1_320.0, 22_050, 15_000.0);
    let interleaved: Vec<i16> = left_in
        .iter()
        .zip(right_in.iter())
        .flat_map(|(&l, &r)| [l, r])
        .collect();

    for quality in [
        ResampleQuality::NearestQ3,
        ResampleQuality::Linear,
        ResampleQuality::CubicHermite,
    ] {
        let stereo_out = resample_stereo_i16(&interleaved, 22_050, 48_000, quality);
        let left_expected = resample_mono_i16(&left_in, 22_050, 48_000, quality);
        let right_expected = resample_mono_i16(&right_in, 22_050, 48_000, quality);

        let left_actual: Vec<i16> = stereo_out.iter().step_by(2).copied().collect();
        let right_actual: Vec<i16> = stereo_out.iter().skip(1).step_by(2).copied().collect();

        assert_eq!(
            left_actual, left_expected,
            "stereo left channel must match independent mono resample ({quality:?})"
        );
        assert_eq!(
            right_actual, right_expected,
            "stereo right channel must match independent mono resample ({quality:?})"
        );
    }
}

#[test]
fn storage_compression_roundtrips_and_matches_estimated_byte_footprint() {
    let signal = sine_pcm_i16(5_000, 440.0, 22_050, 10_000.0);

    // Pcm16: exact lossless round-trip
    let enc_pcm = encode_storage_format(&signal, SfxCompression::Pcm16);
    assert_eq!(
        enc_pcm.compression(),
        SfxCompression::Pcm16,
        "Pcm16 compression tag must match"
    );
    assert_eq!(
        decode_storage_format(&enc_pcm),
        signal,
        "Pcm16 storage round-trip must be lossless"
    );

    // ImaAdpcm: ~4x smaller than Pcm16 with high SNR
    let enc_adpcm = encode_storage_format(&signal, SfxCompression::ImaAdpcm);
    let dec_adpcm = decode_storage_format(&enc_adpcm);
    assert_eq!(
        dec_adpcm.len(),
        signal.len(),
        "ImaAdpcm decode must preserve exact sample count"
    );
    assert!(
        enc_adpcm.byte_footprint() < enc_pcm.byte_footprint() / 3,
        "ImaAdpcm should achieve ~4x compression over Pcm16"
    );
    let adpcm_snr = snr_db(&signal, &dec_adpcm);
    assert!(
        adpcm_snr > 30.0,
        "ImaAdpcm sine round-trip SNR should exceed 30 dB, got {adpcm_snr:.2} dB"
    );

    // Wavelet: ~2x smaller than Pcm16 with high SNR
    let enc_wavelet = encode_storage_format(&signal, SfxCompression::Wavelet);
    let dec_wavelet = decode_storage_format(&enc_wavelet);
    assert_eq!(
        dec_wavelet.len(),
        signal.len(),
        "Wavelet decode must preserve exact sample count"
    );
    assert!(
        enc_wavelet.byte_footprint() <= signal.len() + 8,
        "Wavelet should store ~1 byte/sample"
    );
    let wavelet_snr = snr_db(&signal, &dec_wavelet);
    assert!(
        wavelet_snr > 25.0,
        "Wavelet sine round-trip SNR should exceed 25 dB, got {wavelet_snr:.2} dB"
    );

    // Verify O(1) estimate_byte_footprint matches actual EncodedSfx::byte_footprint across chunk boundaries.
    let boundary_lengths = [0_usize, 1, 2, 3, 4, 5, 7, 8, 9, 4_095, 4_096, 4_097, 8_193];
    for len in boundary_lengths {
        let samples = vec![1_000_i16; len];
        for compression in [
            SfxCompression::Pcm16,
            SfxCompression::ImaAdpcm,
            SfxCompression::Wavelet,
        ] {
            let encoded = encode_storage_format(&samples, compression);
            assert_eq!(
                estimate_byte_footprint(len, compression),
                encoded.byte_footprint(),
                "estimate_byte_footprint mismatch for len={len}, compression={compression:?}"
            );
            assert_eq!(
                encoded.is_empty(),
                len == 0,
                "EncodedSfx::is_empty mismatch for len={len}, compression={compression:?}"
            );
        }
    }
}

// ============================================================================
// 3. SoundMemoryCache Budget, LRU Eviction, Pinning, and Metrics Tests
// ============================================================================

#[test]
fn sound_memory_cache_default_budget_and_lru_eviction_order() {
    let default_cache = SoundMemoryCache::default();
    assert_eq!(
        default_cache.budget_bytes(),
        DEFAULT_SOUND_CACHE_BYTES,
        "default cache budget should be 8 MiB"
    );
    assert_eq!(
        DEFAULT_SOUND_CACHE_BYTES,
        8 * 1024 * 1024,
        "DEFAULT_SOUND_CACHE_BYTES must equal 8 MiB"
    );
    assert!(default_cache.is_empty(), "fresh cache must be empty");
    assert_eq!(
        default_cache.hit_rate(),
        0.0,
        "fresh cache hit_rate should be 0.0"
    );

    // Budget for 3 entries of 100 PCM16 samples (200 bytes each) = 600 bytes.
    let mut cache = SoundMemoryCache::new(600);
    assert_eq!(cache.current_frame(), 1, "initial frame should be 1");

    let Ok(ev1) = cache.insert("sfx_a", 22_050, SfxCompression::Pcm16, vec![1; 100]) else {
        panic!("sfx_a should fit in 600-byte cache");
    };
    assert!(ev1.is_empty(), "inserting sfx_a should not evict");

    cache.advance_frame();
    let Ok(ev2) = cache.insert("sfx_b", 22_050, SfxCompression::Pcm16, vec![2; 100]) else {
        panic!("sfx_b should fit in 600-byte cache");
    };
    assert!(ev2.is_empty(), "inserting sfx_b should not evict");

    cache.advance_frame();
    let Ok(ev3) = cache.insert("sfx_c", 22_050, SfxCompression::Pcm16, vec![3; 100]) else {
        panic!("sfx_c should fit in 600-byte cache");
    };
    assert!(ev3.is_empty(), "inserting sfx_c should fill budget cleanly");
    assert_eq!(cache.used_bytes(), 600, "used_bytes should equal 600");
    assert_eq!(cache.peak_bytes(), 600, "peak_bytes should equal 600");
    assert_eq!(cache.available_bytes(), 0, "available_bytes should be 0");

    // Touch sfx_a at frame 4 so sfx_b (frame 2) becomes the oldest sound!
    cache.advance_frame();
    assert!(
        cache.touch("sfx_a"),
        "touching existing sfx_a should return true"
    );
    assert!(
        !cache.touch("nonexistent"),
        "touching missing entry should return false"
    );

    // Insert sfx_d (200 bytes) -> must evict sfx_b (oldest at frame 2), preserving sfx_a and sfx_c.
    let Ok(ev4) = cache.insert("sfx_d", 22_050, SfxCompression::Pcm16, vec![4; 100]) else {
        panic!("sfx_d should evict sfx_b and fit");
    };
    assert_eq!(ev4, vec!["sfx_b".to_owned()], "sfx_b must be evicted first");
    assert!(!cache.contains("sfx_b"), "sfx_b must no longer be cached");
    assert!(
        cache.contains("sfx_a"),
        "touched sfx_a must survive eviction"
    );
    assert!(cache.contains("sfx_c"), "sfx_c must survive eviction");
    assert!(
        cache.contains("sfx_d"),
        "newly inserted sfx_d must be cached"
    );
    assert_eq!(cache.evictions_count(), 1, "evictions_count should be 1");

    // Insert a large 400-byte entry -> must evict two oldest entries: sfx_c (frame 3) then sfx_a (frame 4).
    cache.advance_frame();
    let Ok(ev5) = cache.insert("sfx_big", 22_050, SfxCompression::Pcm16, vec![5; 200]) else {
        panic!("sfx_big should evict 2 oldest entries and fit");
    };
    assert_eq!(
        ev5,
        vec!["sfx_c".to_owned(), "sfx_a".to_owned()],
        "large insert must evict oldest entries in strict LRU order"
    );
    assert_eq!(
        cache.used_bytes(),
        600,
        "used_bytes must stay within budget"
    );
    assert_eq!(cache.evictions_count(), 3, "evictions_count should total 3");
}

#[test]
fn sound_memory_cache_breaks_same_frame_ties_deterministically_by_access_order() {
    let mut cache = SoundMemoryCache::new(400);
    // Insert two 200-byte sounds during the SAME frame (frame 1).
    let Ok(_) = cache.insert("first", 22_050, SfxCompression::Pcm16, vec![1; 100]) else {
        panic!("first should fit");
    };
    let Ok(_) = cache.insert("second", 22_050, SfxCompression::Pcm16, vec![2; 100]) else {
        panic!("second should fit");
    };

    // Touch "first" within the same frame -> "second" is now older by access sequence.
    assert!(cache.touch("first"), "touching first should succeed");

    let Ok(evicted) = cache.insert("third", 22_050, SfxCompression::Pcm16, vec![3; 100]) else {
        panic!("third should evict second");
    };
    assert_eq!(
        evicted,
        vec!["second".to_owned()],
        "same-frame LRU tie must evict older access_seq deterministically"
    );
}

#[test]
fn sound_memory_cache_pin_protection_and_atomic_budget_failure() {
    let mut cache = SoundMemoryCache::new(600);

    // Pin "ui_click" at frame 1 (oldest entry).
    let Ok(_) = cache.insert_with_policy(
        "ui_click",
        22_050,
        SfxCompression::Pcm16,
        vec![1; 100],
        CachePinPolicy::Pinned,
    ) else {
        panic!("pinned ui_click should fit");
    };
    cache.advance_frame();
    let Ok(_) = cache.insert("footstep", 22_050, SfxCompression::Pcm16, vec![2; 100]) else {
        panic!("footstep should fit");
    };
    cache.advance_frame();
    let Ok(_) = cache.insert("explosion", 22_050, SfxCompression::Pcm16, vec![3; 100]) else {
        panic!("explosion should fit");
    };

    // Inserting a 4th 200-byte entry must skip pinned "ui_click" (frame 1) and evict "footstep" (frame 2).
    cache.advance_frame();
    let Ok(evicted) = cache.insert("plasma", 22_050, SfxCompression::Pcm16, vec![4; 100]) else {
        panic!("plasma should evict unpinned footstep");
    };
    assert_eq!(
        evicted,
        vec!["footstep".to_owned()],
        "pinned ui_click must be skipped in favor of oldest unpinned entry"
    );
    assert!(
        cache.contains("ui_click"),
        "pinned ui_click must remain cached"
    );

    // Pin explosion as well -> 400 bytes pinned, only 200 bytes reclaimable (plasma).
    assert!(cache.pin("explosion"), "pinning explosion should succeed");
    assert!(
        !cache.pin("does_not_exist"),
        "pinning missing entry should return false"
    );

    // Attempting to insert a 300-byte sound fails atomically without evicting "plasma"!
    let err = cache.insert(
        "too_big_for_unpinned",
        22_050,
        SfxCompression::Pcm16,
        vec![9; 150],
    );
    let Err(budget_err) = err else {
        panic!("insert exceeding unpinned reclaimable space must return BudgetExceeded");
    };
    assert_eq!(
        budget_err,
        CacheError::BudgetExceeded {
            requested_bytes: 300,
            reclaimable_bytes: 200,
            budget_bytes: 600,
        },
        "insert exceeding unpinned reclaimable space must return BudgetExceeded"
    );
    assert!(
        !budget_err.to_string().is_empty(),
        "CacheError Display message must be non-empty"
    );
    assert!(
        cache.contains("plasma"),
        "failed insert must NOT evict unrelated unpinned entries"
    );
    assert_eq!(
        cache.evictions_count(),
        1,
        "failed insert must not increment eviction count"
    );

    // Unpin "ui_click" (oldest at frame 1) -> now 400 bytes are reclaimable and 300-byte insert succeeds,
    // evicting "ui_click" first, then "plasma" to make room.
    assert!(cache.unpin("ui_click"), "unpinning ui_click should succeed");
    let Ok(evicted_after_unpin) =
        cache.insert("now_fits", 22_050, SfxCompression::Pcm16, vec![7; 150])
    else {
        panic!("300-byte entry should fit after unpinning ui_click");
    };
    assert_eq!(
        evicted_after_unpin,
        vec!["ui_click".to_owned(), "plasma".to_owned()],
        "unpinned ui_click should now be evicted first followed by plasma"
    );
    assert_eq!(
        cache.used_bytes(),
        500,
        "used_bytes should be explosion(200) + now_fits(300) = 500"
    );
    assert_eq!(
        cache.peak_bytes(),
        600,
        "peak_bytes must retain earlier 600-byte high-water mark"
    );

    // When all remaining entries are pinned, free_oldest_sound returns None.
    assert!(cache.pin("now_fits"), "pinning now_fits should succeed");
    assert_eq!(
        cache.free_oldest_sound(),
        None,
        "free_oldest_sound must return None when all entries are pinned"
    );
}

#[test]
fn sound_memory_cache_metrics_replacement_remove_and_budget_shrink() {
    let mut cache = SoundMemoryCache::new(1_000);

    let custom_entry = SfxCacheEntry {
        name: "rocket".to_owned(),
        sample_rate: 22_050,
        compression: SfxCompression::ImaAdpcm,
        samples: vec![123; 500],
        byte_footprint: estimate_byte_footprint(500, SfxCompression::ImaAdpcm),
        last_used_frame: 10,
        pinned: false,
    };
    let expected_rocket_bytes = custom_entry.byte_footprint;
    let Ok(_) = cache.insert_entry(custom_entry) else {
        panic!("rocket entry should fit");
    };

    // peek does not change hits/misses or last_used_frame.
    cache.set_frame(50);
    let Some(peeked) = cache.peek("rocket") else {
        panic!("peek should find rocket");
    };
    assert_eq!(
        peeked.last_used_frame, 10,
        "peek must not alter last_used_frame"
    );
    assert_eq!(cache.hits(), 0, "peek must not increment hits");
    assert_eq!(cache.misses(), 0, "peek must not increment misses");

    // get records hits and misses and refreshes last_used_frame.
    assert!(
        cache.get("missing").is_none(),
        "missing lookup returns None"
    );
    assert_eq!(cache.misses(), 1, "misses should be 1");
    let Some(hit) = cache.get("rocket") else {
        panic!("rocket lookup should hit");
    };
    assert_eq!(
        hit.last_used_frame, 50,
        "get hit must refresh last_used_frame to current_frame"
    );
    assert_eq!(cache.hits(), 1, "hits should be 1");
    assert!(
        (cache.hit_rate() - 0.5).abs() < 1e-12,
        "1 hit + 1 miss must yield hit_rate == 0.5"
    );

    // Replacing an existing entry replaces its footprint cleanly without leaking used_bytes.
    let Ok(_) = cache.insert("rocket", 44_100, SfxCompression::Pcm16, vec![9; 200]) else {
        panic!("replacing rocket with 400-byte Pcm16 should succeed");
    };
    assert_eq!(cache.len(), 1, "replacement must not duplicate entry");
    assert_eq!(
        cache.used_bytes(),
        400,
        "used_bytes must equal new footprint (400), not sum with old ({expected_rocket_bytes})"
    );
    assert_eq!(cache.peak_bytes(), 400, "peak_bytes should update to 400");

    // Insert second sound and shrink budget -> triggers eviction of older entry.
    cache.set_frame(60);
    let Ok(_) = cache.insert("railgun", 22_050, SfxCompression::Pcm16, vec![8; 200]) else {
        panic!("railgun should fit");
    };
    assert_eq!(cache.peak_bytes(), 800, "peak_bytes should reach 800");
    let shrunk = cache.set_budget_bytes(500);
    assert_eq!(
        shrunk,
        vec!["rocket".to_owned()],
        "shrinking budget to 500 must evict older rocket"
    );
    assert_eq!(cache.used_bytes(), 400, "used_bytes should drop to 400");
    assert_eq!(cache.evictions_count(), 1, "shrink eviction must count");

    // Explicit remove does not increment evictions_count, and clear preserves lifetime peak/stats.
    let removed = cache.remove("railgun");
    assert!(removed.is_some(), "explicit remove should return entry");
    assert_eq!(cache.used_bytes(), 0, "used_bytes should return to 0");
    assert_eq!(
        cache.evictions_count(),
        1,
        "explicit remove must not increment evictions_count"
    );

    let stats = cache.stats();
    assert_eq!(stats.budget_bytes, 500, "stats budget_bytes mismatch");
    assert_eq!(stats.used_bytes, 0, "stats used_bytes mismatch");
    assert_eq!(stats.peak_bytes, 800, "stats peak_bytes preserved");
    assert_eq!(stats.hits, 1, "stats hits mismatch");
    assert_eq!(stats.misses, 1, "stats misses mismatch");
    assert_eq!(stats.evictions, 1, "stats evictions mismatch");
    assert_eq!(stats.pinned_count, 0, "stats pinned_count mismatch");

    // Exercise CacheError std::error::Error trait impl.
    let err = CacheError::BudgetExceeded {
        requested_bytes: 100,
        reclaimable_bytes: 0,
        budget_bytes: 0,
    };
    assert!(
        err.source().is_none(),
        "CacheError has no underlying source"
    );

    cache.clear();
    assert!(cache.is_empty(), "clear must empty cache");
    assert_eq!(cache.peak_bytes(), 800, "clear must preserve peak_bytes");
}

fn prepare_pipeline_asset(
    pak: &PakSet,
    path: &str,
    compression: SfxCompression,
) -> Option<(Vec<i16>, usize)> {
    let Ok(Some(bytes)) = pak.read_file(path) else {
        return None;
    };
    let Ok(mut stream) = WavStream::open(Cursor::new(bytes)) else {
        panic!("WavStream should open {path}");
    };
    let src_rate = stream.info().sample_rate;
    let Ok(pcm) = stream.read_all_pcm_i16() else {
        panic!("WavStream should read {path}");
    };
    let resampled = resample_mono_i16(&pcm, src_rate, 48_000, ResampleQuality::CubicHermite);
    let encoded = encode_storage_format(&resampled, compression);
    let Ok(mut mem_stream) = MemoryPcmStream::from_encoded(&encoded, 48_000, 1) else {
        panic!("MemoryPcmStream::from_encoded should succeed for {path}");
    };
    let Ok(decoded) = mem_stream.read_all_pcm_i16() else {
        panic!("MemoryPcmStream read should succeed for {path}");
    };
    assert_eq!(
        decoded.len(),
        resampled.len(),
        "encoded/decoded stream length must match resampled length for {path}"
    );
    let footprint = estimate_byte_footprint(decoded.len(), compression);
    Some((decoded, footprint))
}

#[test]
fn end_to_end_stream_resample_compress_and_cache_pipeline_with_real_q3a_assets() {
    let baseq3 = Path::new("/mnt/TOSHIBA2TB/Games/q3a/baseq3");
    if !baseq3.is_dir() {
        return;
    }

    let Ok(pak) = PakSet::open(baseq3) else {
        panic!("should open baseq3 pk3 archives");
    };

    let assets = [
        (
            "sound/world/buzzer.wav",
            SfxCompression::ImaAdpcm,
            CachePinPolicy::Pinned,
        ),
        (
            "sound/weapons/rocket/rocklf1a.wav",
            SfxCompression::ImaAdpcm,
            CachePinPolicy::Evictable,
        ),
        (
            "sound/weapons/plasma/hyprbf1a.wav",
            SfxCompression::Wavelet,
            CachePinPolicy::Evictable,
        ),
        (
            "sound/items/n_health.wav",
            SfxCompression::Pcm16,
            CachePinPolicy::Evictable,
        ),
    ];

    let mut prepared = Vec::new();
    for (path, compression, policy) in assets {
        if let Some((decoded, footprint)) = prepare_pipeline_asset(&pak, path, compression) {
            prepared.push((path, compression, policy, decoded, footprint));
        }
    }

    assert!(
        prepared.len() >= 4,
        "expected all 4 real Q3A assets to load from pak0.pk3, got {}",
        prepared.len()
    );

    let pinned_bytes: usize = prepared
        .iter()
        .filter(|(_, _, policy, _, _)| *policy == CachePinPolicy::Pinned)
        .map(|(_, _, _, _, bytes)| *bytes)
        .sum();
    let max_evictable_bytes = prepared
        .iter()
        .filter(|(_, _, policy, _, _)| *policy == CachePinPolicy::Evictable)
        .map(|(_, _, _, _, bytes)| *bytes)
        .max()
        .unwrap_or(0);
    let total_bytes: usize = prepared.iter().map(|(_, _, _, _, bytes)| *bytes).sum();

    let tight_budget = pinned_bytes + max_evictable_bytes;
    assert!(
        tight_budget < total_bytes,
        "tight_budget ({tight_budget}) should be strictly smaller than total_bytes ({total_bytes})"
    );

    let mut cache = SoundMemoryCache::new(tight_budget);
    for (path, compression, policy, decoded, _) in prepared {
        cache.advance_frame();
        let Ok(_) = cache.insert_with_policy(path, 48_000, compression, decoded, policy) else {
            panic!(
                "asset {path} should fit in tight_budget ({tight_budget}) alongside pinned entries"
            );
        };
        assert!(
            cache.used_bytes() <= cache.budget_bytes(),
            "cache live usage ({}) must never exceed budget ({})",
            cache.used_bytes(),
            cache.budget_bytes()
        );
    }

    assert!(
        cache.evictions_count() > 0,
        "tight budget pipeline must trigger at least one LRU eviction"
    );
    assert!(
        cache.contains("sound/world/buzzer.wav"),
        "pinned buzzer sound must survive cache pressure"
    );
}
