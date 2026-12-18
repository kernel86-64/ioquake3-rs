//! Intel/DVI IMA ADPCM audio codec (`code/client/snd_adpcm.c`).
//!
//! Bit-exact port of ioquake3's 4-bit IMA ADPCM encoder, decoder, and chunked
//! sound block helpers. Each byte packs two 4-bit ADPCM codes: the first sample
//! occupies the high nibble (`0xF0`) and the second sample occupies the low
//! nibble (`0x0F`).

use crate::wav::WavInfo;

/// Number of stereo sample frames in the software paint buffer (`PAINTBUFFER_SIZE`).
pub const PAINTBUFFER_SIZE: usize = 4096;

/// Number of 16-bit samples per raw `sndBuffer` chunk (`SND_CHUNK_SIZE`).
pub const SND_CHUNK_SIZE: usize = 1024;

/// Byte capacity of a `sndBuffer` payload (`SND_CHUNK_SIZE_BYTE`).
pub const SND_CHUNK_SIZE_BYTE: usize = SND_CHUNK_SIZE * 2;

/// Maximum number of 4-bit ADPCM samples stored in one chunk (`SND_CHUNK_SIZE_BYTE * 2`).
pub const ADPCM_CHUNK_SAMPLES: usize = SND_CHUNK_SIZE_BYTE * 2;

/// Maximum valid index into [`STEP_SIZE_TABLE`].
pub const MAX_STEP_INDEX: i8 = 88;

/// IMA ADPCM step index adjustment table (`indexTable` in `code/client/snd_adpcm.c`).
pub const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// IMA ADPCM quantizer step size table (`stepsizeTable` in `code/client/snd_adpcm.c`).
pub const STEP_SIZE_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Running predictor state for IMA ADPCM (`adpcm_state_t` in `snd_local.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdpcmState {
    /// Previous predicted 16-bit PCM sample value.
    pub sample: i16,
    /// Current index into [`STEP_SIZE_TABLE`] (`0..=88`).
    pub index: i8,
}

impl AdpcmState {
    /// Construct a new [`AdpcmState`], clamping `index` to `0..=MAX_STEP_INDEX`.
    pub fn new(sample: i16, index: i8) -> Self {
        Self {
            sample,
            index: index.clamp(0, MAX_STEP_INDEX),
        }
    }

    /// Return the current quantizer step size from [`STEP_SIZE_TABLE`].
    pub fn step_size(self) -> i32 {
        STEP_SIZE_TABLE[clamped_index_usize(i32::from(self.index))]
    }
}

/// A single ADPCM-compressed sound block with its starting predictor header.
///
/// Mirrors one `sndBuffer` node produced by `S_AdpcmEncodeSound` in
/// `code/client/snd_adpcm.c`, holding up to [`ADPCM_CHUNK_SAMPLES`] (4096)
/// samples packed at 4 bits per sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdpcmChunk {
    /// Predictor state at the start of this chunk.
    pub state: AdpcmState,
    /// Number of valid PCM samples encoded in `data`.
    pub sample_count: usize,
    /// Packed 4-bit IMA ADPCM nibbles (`sample_count.div_ceil(2)` bytes).
    pub data: Vec<u8>,
}

impl AdpcmChunk {
    /// Decode all valid samples in this chunk (`S_AdpcmGetSamples`).
    pub fn decode(&self) -> Vec<i16> {
        adpcm_get_samples(self)
    }
}

/// Chunked IMA ADPCM representation of a mono PCM sound (`S_AdpcmEncodeSound`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdpcmSound {
    /// Total number of mono PCM samples across all chunks.
    pub total_samples: usize,
    /// Sequence of independently seekable [`AdpcmChunk`] blocks.
    pub chunks: Vec<AdpcmChunk>,
}

impl AdpcmSound {
    /// Encode a mono `i16` PCM buffer into chunked IMA ADPCM blocks.
    pub fn encode(samples: &[i16]) -> Self {
        adpcm_encode_sound(samples)
    }

    /// Decode all chunks back into a flat mono `i16` PCM buffer.
    pub fn decode(&self) -> Vec<i16> {
        adpcm_decode_sound(self)
    }

    /// Total number of packed ADPCM payload bytes across all chunks.
    pub fn encoded_bytes(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.data.len()).sum()
    }

    /// Return `true` if this sound contains zero samples.
    pub fn is_empty(&self) -> bool {
        self.total_samples == 0
    }
}

/// Encode `samples` into newly allocated packed 4-bit IMA ADPCM bytes
/// (`S_AdpcmEncode` in `code/client/snd_adpcm.c`).
///
/// Updates `state` with the final predictor sample and step index. When
/// `samples.len()` is odd, the final sample is placed in the high nibble of the
/// trailing byte and its low nibble is zero.
pub fn adpcm_encode(samples: &[i16], state: &mut AdpcmState) -> Vec<u8> {
    let mut out = vec![0_u8; samples.len().div_ceil(2)];
    let written = adpcm_encode_into(samples, &mut out, state);
    out.truncate(written);
    out
}

/// Encode `samples` into the caller-provided byte slice `out`, returning the
/// number of bytes written (`S_AdpcmEncode`).
///
/// If `out` is too small for all of `samples`, encoding stops after
/// `out.len() * 2` samples without panicking and `state` reflects the encoded
/// prefix.
pub fn adpcm_encode_into(samples: &[i16], out: &mut [u8], state: &mut AdpcmState) -> usize {
    let count = samples.len().min(out.len().saturating_mul(2));
    if count == 0 {
        return 0;
    }

    let mut valpred = i32::from(state.sample);
    let mut index = i32::from(state.index).clamp(0, i32::from(MAX_STEP_INDEX));
    let mut step = STEP_SIZE_TABLE[clamped_index_usize(index)];

    let mut output_buffer: u8 = 0;
    let mut high_nibble_next = true;
    let mut out_pos: usize = 0;

    for &raw_sample in &samples[..count] {
        let val = i32::from(raw_sample);

        // Step 1 - compute difference with previous value.
        let mut diff = val - valpred;
        let sign: u8 = if diff < 0 { 8 } else { 0 };
        if sign != 0 {
            diff = -diff;
        }

        // Step 2 - divide and clamp using shift-add matching ioq3 bit-for-bit.
        let mut delta: u8 = 0;
        let mut vpdiff = step >> 3;

        if diff >= step {
            delta = 4;
            diff -= step;
            vpdiff += step;
        }
        step >>= 1;
        if diff >= step {
            delta |= 2;
            diff -= step;
            vpdiff += step;
        }
        step >>= 1;
        if diff >= step {
            delta |= 1;
            vpdiff += step;
        }

        // Step 3 - update previous value.
        if sign != 0 {
            valpred -= vpdiff;
        } else {
            valpred += vpdiff;
        }

        // Step 4 - clamp previous value to 16 bits.
        valpred = valpred.clamp(i32::from(i16::MIN), i32::from(i16::MAX));

        // Step 5 - assemble code, update index and step values.
        delta |= sign;
        index = (index + INDEX_TABLE[usize::from(delta)]).clamp(0, i32::from(MAX_STEP_INDEX));
        step = STEP_SIZE_TABLE[clamped_index_usize(index)];

        // Step 6 - pack high nibble first, then low nibble.
        if high_nibble_next {
            output_buffer = (delta << 4) & 0xf0;
        } else {
            out[out_pos] = (delta & 0x0f) | output_buffer;
            out_pos += 1;
        }
        high_nibble_next = !high_nibble_next;
    }

    // Flush trailing high nibble if an odd number of samples was encoded.
    if !high_nibble_next {
        out[out_pos] = output_buffer;
        out_pos += 1;
    }

    state.sample = clamp_i32_to_i16(valpred);
    state.index = clamp_i32_to_step_index(index);
    out_pos
}

/// Decode up to `sample_count` 16-bit PCM samples from packed 4-bit IMA ADPCM
/// `data` (`S_AdpcmDecode` in `code/client/snd_adpcm.c`).
///
/// Updates `state` with the final predictor sample and step index. If `data`
/// holds fewer than `sample_count.div_ceil(2)` bytes, decoding stops cleanly at
/// `data.len() * 2` samples.
pub fn adpcm_decode(data: &[u8], sample_count: usize, state: &mut AdpcmState) -> Vec<i16> {
    let count = sample_count.min(data.len().saturating_mul(2));
    let mut out = vec![0_i16; count];
    let decoded = adpcm_decode_into(data, &mut out, state);
    out.truncate(decoded);
    out
}

/// Decode packed 4-bit IMA ADPCM `data` into `out`, returning the number of
/// samples written (`S_AdpcmDecode`).
///
/// Stops after `out.len().min(data.len() * 2)` samples without panicking.
pub fn adpcm_decode_into(data: &[u8], out: &mut [i16], state: &mut AdpcmState) -> usize {
    let count = out.len().min(data.len().saturating_mul(2));
    if count == 0 {
        return 0;
    }

    let mut valpred = i32::from(state.sample);
    let mut index = i32::from(state.index).clamp(0, i32::from(MAX_STEP_INDEX));
    let mut step = STEP_SIZE_TABLE[clamped_index_usize(index)];

    let mut input_buffer: u8 = 0;
    let mut read_low_nibble = false;
    let mut in_pos: usize = 0;

    for dst in &mut out[..count] {
        // Step 1 - unpack next 4-bit delta (high nibble first, then low nibble).
        let delta: u8 = if read_low_nibble {
            input_buffer & 0x0f
        } else {
            input_buffer = data[in_pos];
            in_pos += 1;
            (input_buffer >> 4) & 0x0f
        };
        read_low_nibble = !read_low_nibble;

        // Step 2 - find new index value (for next sample).
        index = (index + INDEX_TABLE[usize::from(delta)]).clamp(0, i32::from(MAX_STEP_INDEX));

        // Step 3 - separate sign and magnitude.
        let sign = delta & 8;
        let magnitude = delta & 7;

        // Step 4 - compute difference and new predicted value.
        let mut vpdiff = step >> 3;
        if (magnitude & 4) != 0 {
            vpdiff += step;
        }
        if (magnitude & 2) != 0 {
            vpdiff += step >> 1;
        }
        if (magnitude & 1) != 0 {
            vpdiff += step >> 2;
        }

        if sign != 0 {
            valpred -= vpdiff;
        } else {
            valpred += vpdiff;
        }

        // Step 5 - clamp output value to 16 bits.
        valpred = valpred.clamp(i32::from(i16::MIN), i32::from(i16::MAX));

        // Step 6 - update step value.
        step = STEP_SIZE_TABLE[clamped_index_usize(index)];

        // Step 7 - output sample.
        *dst = clamp_i32_to_i16(valpred);
    }

    state.sample = clamp_i32_to_i16(valpred);
    state.index = clamp_i32_to_step_index(index);
    count
}

/// Encode a mono `i16` PCM buffer into [`ADPCM_CHUNK_SAMPLES`]-sized blocks
/// matching `S_AdpcmEncodeSound` in `code/client/snd_adpcm.c`.
///
/// The predictor starts at `AdpcmState { sample: samples[0], index: 0 }`,
/// records the entry predictor state in each chunk header, and threads state
/// continuously across chunk boundaries.
pub fn adpcm_encode_sound(samples: &[i16]) -> AdpcmSound {
    let Some(&first_sample) = samples.first() else {
        return AdpcmSound::default();
    };

    let mut state = AdpcmState {
        sample: first_sample,
        index: 0,
    };
    let mut chunks = Vec::with_capacity(samples.len().div_ceil(ADPCM_CHUNK_SAMPLES));

    for slice in samples.chunks(ADPCM_CHUNK_SAMPLES) {
        let header_state = state;
        let data = adpcm_encode(slice, &mut state);
        chunks.push(AdpcmChunk {
            state: header_state,
            sample_count: slice.len(),
            data,
        });
    }

    AdpcmSound {
        total_samples: samples.len(),
        chunks,
    }
}

/// Decode a single [`AdpcmChunk`] starting from its block header state
/// (`S_AdpcmGetSamples` in `code/client/snd_adpcm.c`).
pub fn adpcm_get_samples(chunk: &AdpcmChunk) -> Vec<i16> {
    let mut state = chunk.state;
    adpcm_decode(&chunk.data, chunk.sample_count, &mut state)
}

/// Decode all chunks in an [`AdpcmSound`] back into a flat `Vec<i16>`.
pub fn adpcm_decode_sound(sound: &AdpcmSound) -> Vec<i16> {
    let mut out = Vec::with_capacity(sound.total_samples);
    for chunk in &sound.chunks {
        let mut state = chunk.state;
        let start = out.len();
        let decode_len = chunk.sample_count.min(chunk.data.len().saturating_mul(2));
        out.resize(start + decode_len, 0);
        let written = adpcm_decode_into(&chunk.data, &mut out[start..], &mut state);
        out.truncate(start + written);
    }
    out
}

/// Estimate bytes required to store a WAV asset in ioq3's chunked ADPCM format
/// at `target_rate` Hz (`S_AdpcmMemoryNeeded` in `code/client/snd_adpcm.c`).
pub fn adpcm_memory_needed(info: &WavInfo, target_rate: u32) -> usize {
    if info.rate == 0 || target_rate == 0 || info.samples == 0 {
        return 0;
    }

    let scaled_u128 = (u128::try_from(info.samples).unwrap_or(0) * u128::from(target_rate))
        / u128::from(info.rate);
    let scaled_samples = usize::try_from(scaled_u128).unwrap_or(usize::MAX);
    let sample_memory = scaled_samples / 2;
    let block_count = scaled_samples.div_ceil(PAINTBUFFER_SIZE);
    let header_memory = block_count.saturating_mul(std::mem::size_of::<AdpcmState>());
    sample_memory.saturating_add(header_memory)
}

fn clamped_index_usize(index: i32) -> usize {
    let clamped = index.clamp(0, i32::from(MAX_STEP_INDEX));
    usize::try_from(clamped).unwrap_or(0)
}

fn clamp_i32_to_i16(val: i32) -> i16 {
    let clamped = val.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    i16::try_from(clamped).unwrap_or(if val < 0 { i16::MIN } else { i16::MAX })
}

fn clamp_i32_to_step_index(val: i32) -> i8 {
    let clamped = val.clamp(0, i32::from(MAX_STEP_INDEX));
    i8::try_from(clamped).unwrap_or(0)
}
