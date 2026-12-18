//! Spatialized 3D audio channels and software stereo mixer (`code/client/snd_dma.c`, `code/client/snd_mix.c`).

/// Maximum number of concurrent sound channels (`MAX_CHANNELS` in `snd_local.h`).
pub const MAX_CHANNELS: usize = 96;

/// Nominal clip distance for 3D sound attenuation.
pub const SOUND_NOMINAL_CLIP_DIST: f32 = 1000.0_f32;

/// Distance within which a sound plays at full volume (`SOUND_FULLVOLUME` in `snd_dma.c`).
const SOUND_FULLVOLUME: f32 = 80.0_f32;

/// Distance attenuation slope (`SOUND_ATTENUATE` in `snd_dma.c`).
const SOUND_ATTENUATE: f32 = 0.0008_f32;

/// Default per-channel master volume (`0..=255`, `127` in `S_Base_StartSoundEx`).
const DEFAULT_MASTER_VOL: i32 = 127;

/// Opaque handle to a registered sound effect in [`SoundSystem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SfxHandle(pub usize);

/// State for a single mixer channel (`channel_t` in `snd_local.h`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundChannel {
    /// Active sound effect handle, or `None` when the channel is free.
    pub sfx: Option<SfxHandle>,
    /// Current sample index within the registered PCM buffer.
    pub sample_pos: usize,
    /// World-space origin when `fixed_origin` is `true`.
    pub origin: [f32; 3],
    /// Entity index associated with this channel.
    pub entity_num: i32,
    /// Whether `origin` is a fixed world position rather than entity-tracked.
    pub fixed_origin: bool,
    /// Pre-spatialization master volume (`0..=255`).
    pub master_vol: i32,
    /// Spatialized left channel volume (`0..=255`).
    pub left_vol: i32,
    /// Spatialized right channel volume (`0..=255`).
    pub right_vol: i32,
}

impl Default for SoundChannel {
    fn default() -> Self {
        Self {
            sfx: None,
            sample_pos: 0,
            origin: [0.0; 3],
            entity_num: 0,
            fixed_origin: false,
            master_vol: 0,
            left_vol: 0,
            right_vol: 0,
        }
    }
}

/// Software 3D audio mixer managing up to [`MAX_CHANNELS`] concurrent channels.
#[derive(Debug, Clone)]
pub struct SoundSystem {
    sounds: Vec<Vec<i16>>,
    channels: Vec<SoundChannel>,
    next_alloc_tick: u64,
    alloc_ticks: Vec<u64>,
    listener_origin: [f32; 3],
    listener_right: [f32; 3],
}

impl Default for SoundSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl SoundSystem {
    /// Maximum number of concurrent sound channels.
    pub const MAX_CHANNELS: usize = MAX_CHANNELS;

    /// Nominal clip distance for 3D sound attenuation.
    pub const SOUND_NOMINAL_CLIP_DIST: f32 = SOUND_NOMINAL_CLIP_DIST;

    /// Create a new, empty [`SoundSystem`] with [`MAX_CHANNELS`] free channels.
    pub fn new() -> Self {
        Self {
            sounds: Vec::new(),
            channels: vec![SoundChannel::default(); MAX_CHANNELS],
            next_alloc_tick: 1,
            alloc_ticks: vec![0; MAX_CHANNELS],
            listener_origin: [0.0; 3],
            listener_right: [0.0, -1.0, 0.0],
        }
    }

    /// Register a mono `i16` PCM sound effect and return its [`SfxHandle`].
    pub fn register_sound(&mut self, samples: Vec<i16>) -> SfxHandle {
        let handle = SfxHandle(self.sounds.len());
        self.sounds.push(samples);
        handle
    }

    /// Update the listener's world position and right-hand unit vector (`S_Update` / `S_Respatialize`).
    ///
    /// Re-spatializes any active channels that have a fixed world origin.
    pub fn update_listener(&mut self, origin: [f32; 3], right_vec: [f32; 3]) {
        self.listener_origin = origin;
        self.listener_right = right_vec;

        for ch in &mut self.channels {
            if ch.sfx.is_some() && ch.fixed_origin {
                let (left, right) =
                    Self::spatialize_origin(origin, right_vec, ch.origin, ch.master_vol);
                ch.left_vol = left;
                ch.right_vol = right;
            }
        }
    }

    /// Start a sound effect on a free (or stolen oldest) channel (`S_StartSound`).
    pub fn start_sound(&mut self, origin: Option<[f32; 3]>, entity_num: i32, sfx: SfxHandle) {
        if sfx.0 >= self.sounds.len() {
            return;
        }

        let Some(slot) = self.allocate_channel() else {
            return;
        };

        let (fixed_origin, ch_origin, left_vol, right_vol) = match origin {
            Some(pos) => {
                let (left, right) = Self::spatialize_origin(
                    self.listener_origin,
                    self.listener_right,
                    pos,
                    DEFAULT_MASTER_VOL,
                );
                (true, pos, left, right)
            }
            None => (false, [0.0; 3], DEFAULT_MASTER_VOL, DEFAULT_MASTER_VOL),
        };

        self.channels[slot] = SoundChannel {
            sfx: Some(sfx),
            sample_pos: 0,
            origin: ch_origin,
            entity_num,
            fixed_origin,
            master_vol: DEFAULT_MASTER_VOL,
            left_vol,
            right_vol,
        };
    }

    /// Start a full-volume non-spatialized local sound (`S_StartLocalSound`).
    pub fn start_local_sound(&mut self, sfx: SfxHandle) {
        if sfx.0 >= self.sounds.len() {
            return;
        }

        let Some(slot) = self.allocate_channel() else {
            return;
        };

        self.channels[slot] = SoundChannel {
            sfx: Some(sfx),
            sample_pos: 0,
            origin: [0.0; 3],
            entity_num: 0,
            fixed_origin: false,
            master_vol: DEFAULT_MASTER_VOL,
            left_vol: DEFAULT_MASTER_VOL,
            right_vol: DEFAULT_MASTER_VOL,
        };
    }

    /// Compute `(left_vol, right_vol)` for a sound at `sound_origin` (`S_SpatializeOrigin`).
    pub fn spatialize_origin(
        listener_origin: [f32; 3],
        listener_right: [f32; 3],
        sound_origin: [f32; 3],
        master_vol: i32,
    ) -> (i32, i32) {
        let dx = sound_origin[0] - listener_origin[0];
        let dy = sound_origin[1] - listener_origin[1];
        let dz = sound_origin[2] - listener_origin[2];

        let len_sq = dx * dx + dy * dy + dz * dz;
        let len = len_sq.sqrt();
        let dir = if len > 0.0 {
            let inv = 1.0 / len;
            [dx * inv, dy * inv, dz * inv]
        } else {
            [0.0, 0.0, 0.0]
        };

        let mut dist = len - SOUND_FULLVOLUME;
        if dist < 0.0 {
            dist = 0.0;
        }
        dist *= SOUND_ATTENUATE;

        let dot =
            dir[0] * listener_right[0] + dir[1] * listener_right[1] + dir[2] * listener_right[2];
        let rscale = f32::midpoint(1.0, dot).max(0.0);
        let lscale = (0.5 * (1.0 - dot)).max(0.0);

        let right_scale = f64::from(master_vol) * f64::from((1.0 - dist) * rscale);
        let left_scale = f64::from(master_vol) * f64::from((1.0 - dist) * lscale);

        let right_vol = f64_to_i32_trunc(right_scale).max(0);
        let left_vol = f64_to_i32_trunc(left_scale).max(0);

        (left_vol, right_vol)
    }

    /// Mix all active channels into `out_stereo_i16` (interleaved `[L, R, L, R, ...]`).
    ///
    /// Uses `i32` accumulation with `>> 8` fixed-point volume scaling and clamps
    /// the final output to `i16::MIN..=i16::MAX`.
    pub fn mix_samples(&mut self, out_stereo_i16: &mut [i16]) {
        let frames = out_stereo_i16.len() / 2;
        if frames == 0 {
            return;
        }

        let mut accum = vec![0_i32; frames * 2];

        for ch in &mut self.channels {
            let Some(handle) = ch.sfx else {
                continue;
            };
            let Some(samples) = self.sounds.get(handle.0) else {
                ch.sfx = None;
                continue;
            };

            if ch.sample_pos >= samples.len() {
                ch.sfx = None;
                continue;
            }

            let available = samples.len() - ch.sample_pos;
            let count = frames.min(available);

            if ch.left_vol > 0 || ch.right_vol > 0 {
                let src_slice = &samples[ch.sample_pos..ch.sample_pos + count];
                for (i, &sample) in src_slice.iter().enumerate() {
                    let s = i32::from(sample);
                    accum[i * 2] += (s * ch.left_vol) >> 8;
                    accum[i * 2 + 1] += (s * ch.right_vol) >> 8;
                }
            }

            ch.sample_pos += count;
            if ch.sample_pos >= samples.len() {
                ch.sfx = None;
            }
        }

        for ([out_l, out_r], &[acc_l, acc_r]) in out_stereo_i16
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(accum.as_chunks::<2>().0.iter())
        {
            *out_l = clamp_i32_to_i16(acc_l);
            *out_r = clamp_i32_to_i16(acc_r);
        }
    }

    /// Return a slice of all mixer channels.
    pub fn channels(&self) -> &[SoundChannel] {
        &self.channels
    }

    /// Count currently active channels.
    pub fn active_channel_count(&self) -> usize {
        self.channels.iter().filter(|ch| ch.sfx.is_some()).count()
    }

    /// Number of registered sound effects.
    pub fn sound_count(&self) -> usize {
        self.sounds.len()
    }

    fn allocate_channel(&mut self) -> Option<usize> {
        let tick = self.next_alloc_tick;
        self.next_alloc_tick = self.next_alloc_tick.wrapping_add(1);

        if let Some(free_idx) = self.channels.iter().position(|ch| ch.sfx.is_none()) {
            self.alloc_ticks[free_idx] = tick;
            return Some(free_idx);
        }

        let oldest_idx = self
            .alloc_ticks
            .iter()
            .enumerate()
            .min_by_key(|&(_, t)| t)
            .map(|(idx, _)| idx)?;

        self.alloc_ticks[oldest_idx] = tick;
        Some(oldest_idx)
    }
}

fn clamp_i32_to_i16(val: i32) -> i16 {
    let clamped = val.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    i16::try_from(clamped).unwrap_or(if val < 0 { i16::MIN } else { i16::MAX })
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
