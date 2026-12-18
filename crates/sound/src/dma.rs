//! High-level Quake III software DMA sound system (`code/client/snd_dma.c`, `code/client/snd_main.c`, `code/client/snd_mix.c`).
//!
//! Built on top of [`crate::wav`], [`crate::adpcm`], and [`crate::mixer`], this
//! module manages named sound registration with deduplication and fallback,
//! priority-based channel allocation (`MAX_CHANNELS = 96`), 3D spatialization,
//! entity-tracked and world-fixed channels, transient and persistent looping
//! sounds, background music streaming, and stereo `i16` PCM mixing.

use std::collections::HashMap;

use crate::adpcm::{ADPCM_CHUNK_SAMPLES, AdpcmSound, adpcm_encode_sound, adpcm_get_samples};
use crate::mixer::SoundSystem as Mixer;
pub use crate::mixer::{MAX_CHANNELS, SOUND_NOMINAL_CLIP_DIST, SfxHandle};
use crate::wav::{SoundError, parse_wav, resample_sfx};

/// Maximum number of game entities tracked for entity-sourced and looping sounds (`MAX_GENTITIES`).
pub const MAX_GENTITIES: usize = 1024;

/// Maximum number of registered sound effects (`MAX_SFX` in `snd_dma.c`).
pub const MAX_SFX: usize = 4096;

/// Reserved world entity number (`ENTITYNUM_WORLD` in `q_shared.h`).
pub const ENTITYNUM_WORLD: i32 = 1022;

/// Reserved sentinel entity number (`ENTITYNUM_NONE` in `q_shared.h`).
pub const ENTITYNUM_NONE: i32 = 1023;

/// Handle of the built-in default fallback sound (`S_DefaultSound`).
pub const DEFAULT_SFX_HANDLE: SfxHandle = SfxHandle(0);

/// Default output sample rate in Hz (`22050` Hz, standard Q3A DMA rate).
pub const DEFAULT_SAMPLE_RATE: u32 = 22_050;

/// Default master sound volume (`s_volume` default `"0.8"` in `snd_main.c`).
pub const DEFAULT_VOLUME: f32 = 0.8;

/// Default background music volume (`s_musicvolume` default `"0.25"` in `snd_main.c`).
pub const DEFAULT_MUSIC_VOLUME: f32 = 0.25;

/// Maximum Doppler pitch multiplier (`MAX_DOPPLER_SCALE` in `snd_local.h`).
pub const MAX_DOPPLER_SCALE: f32 = 50.0;

/// Default per-channel master volume (`0..=255`, `127` in `S_Base_StartSoundEx`).
const DEFAULT_CHANNEL_MASTER_VOL: i32 = 127;

/// Master volume for persistent ("real") looping sounds (`90` in `S_AddLoopSounds`).
const REAL_LOOP_MASTER_VOL: i32 = 90;

/// Squared distance threshold for first-person `HearingThroughEntity` (`48^2` in `snd_local.h`).
const THIRD_PERSON_THRESHOLD_SQ: f32 = 48.0 * 48.0;

/// Length in samples of `S_DefaultSound`'s fallback waveform.
const DEFAULT_SOUND_LEN: usize = 512;

/// Maximum clamped volume multiplier allowed on `set_volume` / `set_music_volume`.
const MAX_VOLUME: f32 = 4.0;

/// Listener medium passed to [`SoundSystem::respatialize`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WaterState {
    /// Listener head is in open air.
    #[default]
    Dry,
    /// Listener head is submerged underwater.
    Underwater,
}

/// Controls which looping sounds [`SoundSystem::clear_looping_sounds`] stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoopClearMode {
    /// Stop only per-frame transient loops added via [`SoundSystem::add_looping_sound`]
    /// (plus zero-length loops), preserving persistent loops from
    /// [`SoundSystem::add_real_looping_sound`].
    TransientOnly,
    /// Stop every looping sound, including persistent ones (`killall = qtrue`).
    KillAll,
}

/// Master mute setting for [`SoundSystem`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MuteState {
    /// Sound mixing outputs audio scaled by master volume.
    #[default]
    Active,
    /// Sound mixing outputs silence while still advancing playback time.
    Muted,
}

/// Controls whether velocity-based Doppler pitch shifting is applied to looping sounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DopplerMode {
    /// Compute Doppler scale for non-zero velocity looping sounds (`s_doppler = 1`).
    #[default]
    Enabled,
    /// Ignore looping sound velocities (`s_doppler = 0`).
    Disabled,
}

/// Logical channel priority/category (`soundChannel_t` in `code/qcommon/q_shared.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum SoundChannelKind {
    /// Auto channel (`CHAN_AUTO`).
    #[default]
    Auto = 0,
    /// Local UI/menu channel (`CHAN_LOCAL`).
    Local = 1,
    /// Weapon fire/reload channel (`CHAN_WEAPON`).
    Weapon = 2,
    /// Player voice/pain channel (`CHAN_VOICE`).
    Voice = 3,
    /// Item pickup channel (`CHAN_ITEM`).
    Item = 4,
    /// Body/footstep channel (`CHAN_BODY`).
    Body = 5,
    /// Local chat/feedback channel (`CHAN_LOCAL_SOUND`).
    LocalSound = 6,
    /// Announcer voiceovers, protected from normal eviction (`CHAN_ANNOUNCER`).
    Announcer = 7,
}

impl SoundChannelKind {
    /// Convert a raw Quake III `soundChannel_t` integer into a [`SoundChannelKind`].
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::Local,
            2 => Self::Weapon,
            3 => Self::Voice,
            4 => Self::Item,
            5 => Self::Body,
            6 => Self::LocalSound,
            7 => Self::Announcer,
            _ => Self::Auto,
        }
    }
}

/// Spatialization mode for a playing DMA channel.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum SoundSpace {
    /// Plays at full master volume in both ears (local or first-person sound).
    #[default]
    FullVolume,
    /// Fixed world-space origin independent of entity movement.
    WorldFixed([f32; 3]),
    /// Dynamically follows the entity position set by [`SoundSystem::update_entity_position`].
    EntityTracked,
}

/// Decoded PCM audio buffer for [`SoundSystem::start_background_track_pcm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmTrack {
    /// Logical track name (e.g. `"music/sonic1.wav"`).
    pub name: String,
    /// Interleaved `i16` PCM samples.
    pub samples: Vec<i16>,
    /// Input sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count (`1` for mono, `2` for stereo).
    pub channels: u16,
}

/// State of a single dynamic one-shot mixer channel (`channel_t` in `snd_local.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DmaChannel {
    /// Active sound handle, or `None` when this slot is free.
    pub sfx: Option<SfxHandle>,
    /// Current sample frame cursor within the registered sound.
    pub sample_pos: usize,
    /// Associated game entity number.
    pub entity_num: i32,
    /// Logical channel category (e.g. [`SoundChannelKind::Announcer`]).
    pub channel_kind: SoundChannelKind,
    /// How this channel's world position and stereo attenuation are resolved.
    pub space: SoundSpace,
    /// Pre-spatialization volume (`0..=255`).
    pub master_vol: i32,
    /// Spatialized left ear volume (`0..=255`).
    pub left_vol: i32,
    /// Spatialized right ear volume (`0..=255`).
    pub right_vol: i32,
    /// Monotonic allocation tick used for oldest-channel eviction ordering.
    pub alloc_tick: u64,
    /// Playback timestamp in milliseconds when this channel was allocated.
    pub alloc_time_ms: u64,
}

/// Spatialized active looping channel ready for mixing (`loop_channels` in `snd_dma.c`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopChannel {
    /// Registered sound handle to loop continuously.
    pub sfx: SfxHandle,
    /// Combined spatialized left volume (`0..=255`).
    pub left_vol: i32,
    /// Combined spatialized right volume (`0..=255`).
    pub right_vol: i32,
    /// Doppler playback rate multiplier (`1.0` when Doppler is inactive).
    pub doppler_scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SfxKind {
    Loaded,
    DefaultFallback,
}

#[derive(Debug, Clone)]
enum SfxAudioData {
    Pcm16(Vec<i16>),
    Adpcm(AdpcmSound),
}

#[derive(Debug, Clone)]
struct SfxEntry {
    name: String,
    channels: u16,
    frame_count: usize,
    data: SfxAudioData,
    kind: SfxKind,
    last_used_tick: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LoopState {
    #[default]
    Inactive,
    Transient,
    Persistent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct EntityLoop {
    origin: [f32; 3],
    velocity: [f32; 3],
    sfx: Option<SfxHandle>,
    state: LoopState,
    doppler_scale: f32,
    old_doppler_scale: f32,
    frame_num: u64,
    merge_frame: u64,
}

impl Default for EntityLoop {
    fn default() -> Self {
        Self {
            origin: [0.0; 3],
            velocity: [0.0; 3],
            sfx: None,
            state: LoopState::Inactive,
            doppler_scale: 1.0,
            old_doppler_scale: 1.0,
            frame_num: 0,
            merge_frame: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct OwnedTrackBuffer {
    channels: u16,
    frame_count: usize,
    samples: Vec<i16>,
}

impl OwnedTrackBuffer {
    fn from_pcm(samples: &[i16], in_rate: u32, channels: u16, out_rate: u32) -> Self {
        if samples.is_empty() || in_rate == 0 || out_rate == 0 || (channels != 1 && channels != 2) {
            return Self {
                channels: 1,
                frame_count: 0,
                samples: Vec::new(),
            };
        }
        let resampled = resample_sfx(samples, in_rate, channels, out_rate);
        let ch_usize = usize::from(channels);
        let frame_count = resampled.len() / ch_usize;
        Self {
            channels,
            frame_count,
            samples: resampled,
        }
    }

    fn sample_pair(&self, frame: usize) -> (i16, i16) {
        if self.channels == 2 {
            let base = frame.saturating_mul(2);
            let left = self.samples.get(base).copied().unwrap_or(0);
            let right = self.samples.get(base + 1).copied().unwrap_or(left);
            (left, right)
        } else {
            let mono = self.samples.get(frame).copied().unwrap_or(0);
            (mono, mono)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackPhase {
    Intro,
    Loop,
}

#[derive(Debug, Clone)]
enum BackgroundSource {
    Registered {
        intro: Option<SfxHandle>,
        loop_sfx: Option<SfxHandle>,
    },
    Owned {
        intro: OwnedTrackBuffer,
        loop_buf: OwnedTrackBuffer,
    },
}

#[derive(Debug, Clone)]
struct BackgroundTrack {
    intro_name: String,
    loop_name: String,
    source: BackgroundSource,
    phase: TrackPhase,
    frame_pos: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartDisposition {
    Spatialized,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SystemActivity {
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Default)]
struct AdpcmScratch {
    sfx: Option<SfxHandle>,
    chunk_index: usize,
    decoded: Vec<i16>,
}

/// High-level Quake III DMA sound engine (`snd_dma.c` / `snd_main.c` / `snd_mix.c`).
#[derive(Debug, Clone)]
pub struct SoundSystem {
    sample_rate: u32,
    sounds: Vec<SfxEntry>,
    name_to_handle: HashMap<String, SfxHandle>,
    channels: Vec<DmaChannel>,
    entity_loops: Vec<EntityLoop>,
    loop_channels: Vec<LoopChannel>,
    loop_channels_dirty: bool,
    loop_merge_frame: u64,
    frame_counter: u64,
    next_alloc_tick: u64,
    painted_samples: u64,
    listener_number: i32,
    listener_origin: [f32; 3],
    listener_axis: [[f32; 3]; 3],
    listener_water: WaterState,
    volume: f32,
    music_volume: f32,
    mute_state: MuteState,
    doppler_mode: DopplerMode,
    activity: SystemActivity,
    double_start_window_ms: u64,
    background: Option<BackgroundTrack>,
    adpcm_scratch: AdpcmScratch,
}

impl Default for SoundSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl SoundSystem {
    /// Maximum number of concurrent dynamic channels (`MAX_CHANNELS`).
    pub const MAX_CHANNELS: usize = MAX_CHANNELS;

    /// Nominal attenuation clip distance (`SOUND_NOMINAL_CLIP_DIST`).
    pub const SOUND_NOMINAL_CLIP_DIST: f32 = SOUND_NOMINAL_CLIP_DIST;

    /// Create a new [`SoundSystem`] running at [`DEFAULT_SAMPLE_RATE`] (`22050` Hz).
    pub fn new() -> Self {
        Self::with_sample_rate(DEFAULT_SAMPLE_RATE)
    }

    /// Create a new [`SoundSystem`] targeting `sample_rate` Hz (falls back to
    /// [`DEFAULT_SAMPLE_RATE`] if `sample_rate == 0`).
    pub fn with_sample_rate(sample_rate: u32) -> Self {
        let rate = if sample_rate == 0 {
            DEFAULT_SAMPLE_RATE
        } else {
            sample_rate
        };

        let sounds = vec![make_default_sfx_entry()];

        Self {
            sample_rate: rate,
            sounds,
            name_to_handle: HashMap::new(),
            channels: vec![DmaChannel::default(); MAX_CHANNELS],
            entity_loops: vec![EntityLoop::default(); MAX_GENTITIES],
            loop_channels: Vec::with_capacity(MAX_CHANNELS),
            loop_channels_dirty: false,
            loop_merge_frame: 0,
            frame_counter: 1,
            next_alloc_tick: 1,
            painted_samples: 0,
            listener_number: 0,
            listener_origin: [0.0; 3],
            listener_axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            listener_water: WaterState::Dry,
            volume: DEFAULT_VOLUME,
            music_volume: DEFAULT_MUSIC_VOLUME,
            mute_state: MuteState::Active,
            doppler_mode: DopplerMode::Enabled,
            activity: SystemActivity::Enabled,
            double_start_window_ms: 0,
            background: None,
            adpcm_scratch: AdpcmScratch::default(),
        }
    }

    /// Return the configured output sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Return the total number of stereo frames mixed so far (`s_paintedtime`).
    pub fn painted_samples(&self) -> u64 {
        self.painted_samples
    }

    /// Return the handle of the built-in default fallback sound (`SfxHandle(0)`).
    pub fn default_sfx(&self) -> SfxHandle {
        DEFAULT_SFX_HANDLE
    }

    /// Re-enable sound playback after [`Self::disable_sounds`] (`S_BeginRegistration`).
    pub fn begin_registration(&mut self) {
        self.activity = SystemActivity::Enabled;
    }

    /// Stop all audio and disable playback until [`Self::begin_registration`] (`S_DisableSounds`).
    pub fn disable_sounds(&mut self) {
        self.stop_all_sounds();
        self.activity = SystemActivity::Disabled;
    }

    /// Register a named sound from RIFF/WAVE bytes (`S_RegisterSound` + `S_LoadSound`).
    ///
    /// Lookups deduplicate case-insensitively and normalize `\` to `/`. Empty
    /// names or `*`-prefixed player sound aliases return [`DEFAULT_SFX_HANDLE`].
    ///
    /// # Errors
    ///
    /// Returns [`SoundError`] if `wav_bytes` cannot be decoded as 8-bit or
    /// 16-bit mono/stereo PCM WAV.
    pub fn register_sound_wav(
        &mut self,
        name: &str,
        wav_bytes: &[u8],
    ) -> Result<SfxHandle, SoundError> {
        if !is_valid_sfx_name(name) {
            return Ok(DEFAULT_SFX_HANDLE);
        }

        let key = normalize_sfx_name(name);
        if let Some(&existing) = self.name_to_handle.get(&key) {
            return Ok(existing);
        }

        let (info, pcm) = parse_wav(wav_bytes)?;
        Ok(self.insert_pcm_sound(name, key, &pcm, info.rate, info.channels))
    }

    /// Register a named WAV sound, falling back to [`DEFAULT_SFX_HANDLE`] when
    /// `wav_bytes` is `None` or fails to parse (`S_Base_RegisterSound` fallback).
    pub fn register_sound_wav_or_default(
        &mut self,
        name: &str,
        wav_bytes: Option<&[u8]>,
    ) -> SfxHandle {
        if !is_valid_sfx_name(name) {
            return DEFAULT_SFX_HANDLE;
        }

        let key = normalize_sfx_name(name);
        if let Some(&existing) = self.name_to_handle.get(&key) {
            return existing;
        }

        if let Some(bytes) = wav_bytes
            && let Ok((info, pcm)) = parse_wav(bytes)
        {
            return self.insert_pcm_sound(name, key, &pcm, info.rate, info.channels);
        }

        self.name_to_handle.insert(key, DEFAULT_SFX_HANDLE);
        DEFAULT_SFX_HANDLE
    }

    /// Explicitly record `name` as a missing sound mapped to [`DEFAULT_SFX_HANDLE`].
    pub fn register_missing_sound(&mut self, name: &str) -> SfxHandle {
        self.register_sound_wav_or_default(name, None)
    }

    /// Register a named sound from raw interleaved `i16` PCM samples, resampling
    /// to [`Self::sample_rate`].
    ///
    /// Deduplicates by normalized name. Returns [`DEFAULT_SFX_HANDLE`] if the
    /// name is invalid, `sample_rate == 0`, `channels` is not `1` or `2`, or
    /// [`MAX_SFX`] has been reached.
    pub fn register_sound_pcm(
        &mut self,
        name: &str,
        samples: &[i16],
        sample_rate: u32,
        channels: u16,
    ) -> SfxHandle {
        if !is_valid_sfx_name(name) || sample_rate == 0 || (channels != 1 && channels != 2) {
            return DEFAULT_SFX_HANDLE;
        }

        let key = normalize_sfx_name(name);
        if let Some(&existing) = self.name_to_handle.get(&key) {
            return existing;
        }

        self.insert_pcm_sound(name, key, samples, sample_rate, channels)
    }

    /// Register a named mono sound compressed in memory with ioq3's IMA ADPCM
    /// codec (`S_AdpcmEncodeSound`), resampling to [`Self::sample_rate`] first.
    pub fn register_sound_adpcm(
        &mut self,
        name: &str,
        samples: &[i16],
        sample_rate: u32,
    ) -> SfxHandle {
        if !is_valid_sfx_name(name) || sample_rate == 0 {
            return DEFAULT_SFX_HANDLE;
        }

        let key = normalize_sfx_name(name);
        if let Some(&existing) = self.name_to_handle.get(&key) {
            return existing;
        }

        if self.sounds.len() >= MAX_SFX {
            return DEFAULT_SFX_HANDLE;
        }

        let resampled = resample_sfx(samples, sample_rate, 1, self.sample_rate);
        let adpcm = adpcm_encode_sound(&resampled);
        let frame_count = adpcm.total_samples;
        let handle = SfxHandle(self.sounds.len());
        self.sounds.push(SfxEntry {
            name: name.to_owned(),
            channels: 1,
            frame_count,
            data: SfxAudioData::Adpcm(adpcm),
            kind: SfxKind::Loaded,
            last_used_tick: self.next_alloc_tick,
        });
        self.name_to_handle.insert(key, handle);
        handle
    }

    /// Look up a previously registered sound by name (case-insensitive, `\` == `/`).
    pub fn lookup_sound(&self, name: &str) -> Option<SfxHandle> {
        if !is_valid_sfx_name(name) {
            return None;
        }
        let key = normalize_sfx_name(name);
        self.name_to_handle.get(&key).copied()
    }

    /// Return `true` if `handle` refers to the default fallback sound (or is invalid).
    pub fn is_default_sound(&self, handle: SfxHandle) -> bool {
        self.sounds
            .get(handle.0)
            .is_none_or(|entry| entry.kind == SfxKind::DefaultFallback)
    }

    /// Return the total number of sound entries in the registry (including slot 0 default).
    pub fn sound_count(&self) -> usize {
        self.sounds.len()
    }

    /// Return the registered name for `handle`, if valid.
    pub fn sound_name(&self, handle: SfxHandle) -> Option<&str> {
        self.sounds.get(handle.0).map(|entry| entry.name.as_str())
    }

    /// Return the number of resampled audio frames for `handle`, if valid.
    pub fn sound_frame_count(&self, handle: SfxHandle) -> Option<usize> {
        self.sounds.get(handle.0).map(|entry| entry.frame_count)
    }

    /// Return the channel count (`1` or `2`) for `handle`, if valid.
    pub fn sound_channels(&self, handle: SfxHandle) -> Option<u16> {
        self.sounds.get(handle.0).map(|entry| entry.channels)
    }

    /// Get the master volume multiplier (`s_volume`, default `0.8`).
    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Set the master volume multiplier (`s_volume`), clamped to `0.0..=4.0`.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = sanitize_volume(volume);
    }

    /// Get the background music volume multiplier (`s_musicvolume`, default `0.25`).
    pub fn music_volume(&self) -> f32 {
        self.music_volume
    }

    /// Set the background music volume multiplier (`s_musicvolume`), clamped to `0.0..=4.0`.
    pub fn set_music_volume(&mut self, volume: f32) {
        self.music_volume = sanitize_volume(volume);
    }

    /// Get the current [`MuteState`].
    pub fn mute_state(&self) -> MuteState {
        self.mute_state
    }

    /// Set the [`MuteState`].
    pub fn set_mute_state(&mut self, state: MuteState) {
        self.mute_state = state;
    }

    /// Get the current [`DopplerMode`].
    pub fn doppler_mode(&self) -> DopplerMode {
        self.doppler_mode
    }

    /// Set the [`DopplerMode`].
    pub fn set_doppler_mode(&mut self, mode: DopplerMode) {
        self.doppler_mode = mode;
    }

    /// Get the listener's last reported [`WaterState`].
    pub fn listener_water(&self) -> WaterState {
        self.listener_water
    }

    /// Configure the optional double-start deduplication window in milliseconds
    /// (Quake III uses `50` ms in real-time play; defaults to `0` for deterministic tests).
    pub fn set_double_start_window_ms(&mut self, window_ms: u64) {
        self.double_start_window_ms = window_ms;
    }

    /// Start a world-positioned (`Some(origin)`) or entity-tracked (`None`) sound
    /// effect (`S_Base_StartSound`).
    ///
    /// Matches Quake III's first-person rule (`S_Base_HearingThroughEntity`):
    /// if `entity_num == listener_number` and the source position is within `48`
    /// units of the listener, the sound plays at full centered volume.
    pub fn start_sound(
        &mut self,
        origin: Option<[f32; 3]>,
        entity_num: i32,
        channel: SoundChannelKind,
        sfx: SfxHandle,
    ) {
        self.start_sound_ex(
            origin,
            entity_num,
            channel,
            sfx,
            StartDisposition::Spatialized,
        );
    }

    /// Start a full-volume non-spatialized local sound on the listener entity
    /// (`S_Base_StartLocalSound`).
    pub fn start_local_sound(&mut self, sfx: SfxHandle, channel: SoundChannelKind) {
        if self.activity == SystemActivity::Disabled || sfx.0 >= self.sounds.len() {
            return;
        }
        let listener = self.listener_number;
        self.start_sound_ex(None, listener, channel, sfx, StartDisposition::Local);
    }

    /// Update the world-space position of `entity_num` (`S_Base_UpdateEntityPosition`).
    ///
    /// Out-of-range entity numbers (`< 0` or `>= MAX_GENTITIES`) are ignored.
    pub fn update_entity_position(&mut self, entity_num: i32, origin: [f32; 3]) {
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        self.entity_loops[ent_idx].origin = origin;
        self.loop_channels_dirty = true;

        // Immediately refresh any entity-tracked dynamic channels bound to this entity.
        let listener_right = self.listener_right();
        let listener_origin = self.listener_origin;
        for ch in &mut self.channels {
            if ch.sfx.is_some()
                && ch.entity_num == entity_num
                && matches!(ch.space, SoundSpace::EntityTracked)
            {
                let (left, right) = Mixer::spatialize_origin(
                    listener_origin,
                    listener_right,
                    origin,
                    ch.master_vol,
                );
                ch.left_vol = left;
                ch.right_vol = right;
            }
        }
    }

    /// Update listener entity, head origin, orientation basis `[forward, left, up]`,
    /// and water medium, then re-spatialize all active channels and looping sounds
    /// (`S_Base_Respatialize`).
    pub fn respatialize(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        axis: [[f32; 3]; 3],
        in_water: WaterState,
    ) {
        if self.activity == SystemActivity::Disabled {
            return;
        }

        self.listener_number = entity_num;
        self.listener_origin = origin;
        self.listener_axis = axis;
        self.listener_water = in_water;

        let listener_right = self.listener_right();
        for ch in &mut self.channels {
            if ch.sfx.is_none() {
                continue;
            }
            match ch.space {
                SoundSpace::FullVolume => {
                    ch.left_vol = ch.master_vol;
                    ch.right_vol = ch.master_vol;
                }
                SoundSpace::WorldFixed(pos) => {
                    let (left, right) =
                        Mixer::spatialize_origin(origin, listener_right, pos, ch.master_vol);
                    ch.left_vol = left;
                    ch.right_vol = right;
                }
                SoundSpace::EntityTracked => {
                    let pos = entity_index(ch.entity_num)
                        .map_or([0.0; 3], |idx| self.entity_loops[idx].origin);
                    let (left, right) =
                        Mixer::spatialize_origin(origin, listener_right, pos, ch.master_vol);
                    ch.left_vol = left;
                    ch.right_vol = right;
                }
            }
        }

        self.rebuild_loop_channels();
    }

    /// Add a per-frame transient 3D looping sound for `entity_num` (`S_Base_AddLoopingSound`).
    ///
    /// Transient loops play at master volume `127`, support optional Doppler pitch
    /// shifting from `velocity`, and are cleared by
    /// `clear_looping_sounds(LoopClearMode::TransientOnly)`.
    pub fn add_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: SfxHandle,
    ) {
        if self.activity == SystemActivity::Disabled {
            return;
        }
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        let Some(entry) = self.sounds.get(sfx.0) else {
            return;
        };
        if entry.frame_count == 0 {
            return;
        }

        let listener_pos = entity_index(self.listener_number)
            .map_or(self.listener_origin, |idx| self.entity_loops[idx].origin);

        let entry_loop = &mut self.entity_loops[ent_idx];
        entry_loop.origin = origin;
        entry_loop.velocity = velocity;
        entry_loop.sfx = Some(sfx);
        entry_loop.state = LoopState::Transient;

        let prev_scale = if entry_loop.frame_num.saturating_add(1) == self.frame_counter {
            entry_loop.doppler_scale
        } else {
            1.0
        };
        entry_loop.old_doppler_scale = prev_scale;
        entry_loop.doppler_scale = 1.0;

        if self.doppler_mode == DopplerMode::Enabled && vec_len_sq(velocity) > 0.0 {
            let dist_now_sq = distance_sq(listener_pos, origin);
            let next_origin = [
                origin[0] + velocity[0],
                origin[1] + velocity[1],
                origin[2] + velocity[2],
            ];
            let dist_next_sq = distance_sq(listener_pos, next_origin);
            let scale = if dist_now_sq > 0.0 {
                dist_next_sq / (dist_now_sq * 100.0)
            } else {
                MAX_DOPPLER_SCALE
            };
            if scale > 1.0 {
                entry_loop.doppler_scale = scale.min(MAX_DOPPLER_SCALE);
            }
        }

        entry_loop.frame_num = self.frame_counter;
        self.loop_channels_dirty = true;
    }

    /// Add a persistent ("real") looping sound for `entity_num` (`S_Base_AddRealLoopingSound`).
    ///
    /// Persistent loops play at master volume `90` and survive
    /// `clear_looping_sounds(LoopClearMode::TransientOnly)`, stopping only on
    /// [`Self::stop_looping_sound`] or `clear_looping_sounds(LoopClearMode::KillAll)`.
    pub fn add_real_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: SfxHandle,
    ) {
        if self.activity == SystemActivity::Disabled {
            return;
        }
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        let Some(entry) = self.sounds.get(sfx.0) else {
            return;
        };
        if entry.frame_count == 0 {
            return;
        }

        let entry_loop = &mut self.entity_loops[ent_idx];
        entry_loop.origin = origin;
        entry_loop.velocity = velocity;
        entry_loop.sfx = Some(sfx);
        entry_loop.state = LoopState::Persistent;
        entry_loop.doppler_scale = 1.0;
        entry_loop.old_doppler_scale = 1.0;
        self.loop_channels_dirty = true;
    }

    /// Stop the looping sound associated with `entity_num` (`S_Base_StopLoopingSound`).
    pub fn stop_looping_sound(&mut self, entity_num: i32) {
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        self.entity_loops[ent_idx].state = LoopState::Inactive;
        self.loop_channels_dirty = true;
    }

    /// Clear active looping sounds according to `mode` (`S_Base_ClearLoopingSounds`).
    pub fn clear_looping_sounds(&mut self, mode: LoopClearMode) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        for ent in &mut self.entity_loops {
            let zero_len = ent
                .sfx
                .and_then(|h| self.sounds.get(h.0))
                .is_some_and(|s| s.frame_count == 0);
            let should_clear = match mode {
                LoopClearMode::KillAll => true,
                LoopClearMode::TransientOnly => ent.state == LoopState::Transient || zero_len,
            };
            if should_clear {
                ent.state = LoopState::Inactive;
            }
        }
        self.loop_channels.clear();
        self.loop_channels_dirty = true;
    }

    /// Stop all playing channels and looping sounds without clearing registered sounds
    /// or background music (`S_Base_ClearSoundBuffer`).
    pub fn clear_sound_buffer(&mut self) {
        for ch in &mut self.channels {
            *ch = DmaChannel::default();
        }
        for ent in &mut self.entity_loops {
            *ent = EntityLoop::default();
        }
        self.loop_channels.clear();
        self.loop_channels_dirty = false;
    }

    /// Stop all active channels, looping sounds, and background music (`S_Base_StopAllSounds`).
    pub fn stop_all_sounds(&mut self) {
        self.stop_background_track();
        self.clear_sound_buffer();
    }

    /// Start background music referencing registered sound names (`S_Base_StartBackgroundTrack`).
    ///
    /// An empty `intro` stops the active background track. When `loop_track` is
    /// `None` or empty, `intro` loops continuously.
    pub fn start_background_track(&mut self, intro: &str, loop_track: Option<&str>) {
        if intro.is_empty() {
            self.stop_background_track();
            return;
        }
        let loop_name = loop_track.filter(|s| !s.is_empty()).unwrap_or(intro);
        let intro_handle = self.lookup_sound(intro);
        let loop_handle = self.lookup_sound(loop_name);

        self.background = Some(BackgroundTrack {
            intro_name: intro.to_owned(),
            loop_name: loop_name.to_owned(),
            source: BackgroundSource::Registered {
                intro: intro_handle,
                loop_sfx: loop_handle,
            },
            phase: TrackPhase::Intro,
            frame_pos: 0,
        });
    }

    /// Start background music directly from decoded PCM buffers.
    pub fn start_background_track_pcm(&mut self, intro: PcmTrack, loop_track: Option<PcmTrack>) {
        if intro.name.is_empty() {
            self.stop_background_track();
            return;
        }
        let intro_buf = OwnedTrackBuffer::from_pcm(
            &intro.samples,
            intro.sample_rate,
            intro.channels,
            self.sample_rate,
        );
        let (loop_name, loop_buf) = match loop_track {
            Some(lp) if !lp.name.is_empty() => (
                lp.name,
                OwnedTrackBuffer::from_pcm(
                    &lp.samples,
                    lp.sample_rate,
                    lp.channels,
                    self.sample_rate,
                ),
            ),
            _ => (intro.name.clone(), intro_buf.clone()),
        };

        self.background = Some(BackgroundTrack {
            intro_name: intro.name,
            loop_name,
            source: BackgroundSource::Owned {
                intro: intro_buf,
                loop_buf,
            },
            phase: TrackPhase::Intro,
            frame_pos: 0,
        });
    }

    /// Start background music directly from RIFF/WAVE byte buffers.
    ///
    /// # Errors
    ///
    /// Returns [`SoundError`] if `intro_wav` or `loop_track` WAV bytes fail to parse.
    pub fn start_background_track_wav(
        &mut self,
        intro_name: &str,
        intro_wav: &[u8],
        loop_track: Option<(&str, &[u8])>,
    ) -> Result<(), SoundError> {
        if intro_name.is_empty() {
            self.stop_background_track();
            return Ok(());
        }
        let (intro_info, intro_pcm) = parse_wav(intro_wav)?;
        let intro_track = PcmTrack {
            name: intro_name.to_owned(),
            samples: intro_pcm,
            sample_rate: intro_info.rate,
            channels: intro_info.channels,
        };
        let loop_pcm_track = match loop_track {
            Some((name, bytes)) if !name.is_empty() => {
                let (info, pcm) = parse_wav(bytes)?;
                Some(PcmTrack {
                    name: name.to_owned(),
                    samples: pcm,
                    sample_rate: info.rate,
                    channels: info.channels,
                })
            }
            _ => None,
        };
        self.start_background_track_pcm(intro_track, loop_pcm_track);
        Ok(())
    }

    /// Stop any playing background music track (`S_Base_StopBackgroundTrack`).
    pub fn stop_background_track(&mut self) {
        self.background = None;
    }

    /// Return the active `(intro_name, loop_name)` background track pair, if any.
    pub fn background_track(&self) -> Option<(&str, &str)> {
        self.background
            .as_ref()
            .map(|bg| (bg.intro_name.as_str(), bg.loop_name.as_str()))
    }

    /// Mix `frames` stereo frames and return `frames * 2` interleaved `[L, R, ...]` `i16` samples.
    pub fn update(&mut self, frames: usize) -> Vec<i16> {
        let mut out = vec![0_i16; frames.saturating_mul(2)];
        self.mix_into(&mut out);
        out
    }

    /// Mix all active dynamic channels, looping sounds, and background music into
    /// `out_interleaved_stereo` (`[L, R, L, R, ...]`).
    pub fn mix_into(&mut self, out_interleaved_stereo: &mut [i16]) {
        out_interleaved_stereo.fill(0);

        let frames = out_interleaved_stereo.len() / 2;
        if frames == 0 || self.activity == SystemActivity::Disabled {
            return;
        }

        if self.loop_channels_dirty {
            self.rebuild_loop_channels();
        }

        let snd_vol = match self.mute_state {
            MuteState::Muted => 0_i32,
            MuteState::Active => f64_to_i32_trunc(f64::from(self.volume) * 255.0).max(0),
        };

        let mut paint = vec![[0_i64; 2]; frames];

        self.mix_background(&mut paint, frames);
        self.mix_dynamic_channels(&mut paint, frames, snd_vol);
        self.mix_loop_channels(&mut paint, frames, snd_vol);

        for ([out_l, out_r], &[acc_l, acc_r]) in out_interleaved_stereo
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(paint.iter())
        {
            *out_l = clamp_i64_to_i16(acc_l >> 8);
            *out_r = clamp_i64_to_i16(acc_r >> 8);
        }

        self.painted_samples = self
            .painted_samples
            .saturating_add(u64::try_from(frames).unwrap_or(u64::MAX));
    }

    /// Return a slice of all [`MAX_CHANNELS`] dynamic mixer channels.
    pub fn channels(&self) -> &[DmaChannel] {
        &self.channels
    }

    /// Return the currently active spatialized looping channels.
    pub fn loop_channels(&self) -> &[LoopChannel] {
        &self.loop_channels
    }

    /// Count currently active dynamic one-shot channels.
    pub fn active_channel_count(&self) -> usize {
        self.channels.iter().filter(|ch| ch.sfx.is_some()).count()
    }

    /// Count currently active entity looping sound slots (transient + persistent).
    pub fn active_loop_sound_count(&self) -> usize {
        self.entity_loops
            .iter()
            .filter(|ent| ent.state != LoopState::Inactive)
            .count()
    }

    fn insert_pcm_sound(
        &mut self,
        name: &str,
        key: String,
        samples: &[i16],
        in_rate: u32,
        channels: u16,
    ) -> SfxHandle {
        if self.sounds.len() >= MAX_SFX {
            return DEFAULT_SFX_HANDLE;
        }
        let resampled = resample_sfx(samples, in_rate, channels, self.sample_rate);
        let ch_usize = usize::from(channels);
        let frame_count = resampled.len() / ch_usize;
        let handle = SfxHandle(self.sounds.len());
        self.sounds.push(SfxEntry {
            name: name.to_owned(),
            channels,
            frame_count,
            data: SfxAudioData::Pcm16(resampled),
            kind: SfxKind::Loaded,
            last_used_tick: self.next_alloc_tick,
        });
        self.name_to_handle.insert(key, handle);
        handle
    }

    fn start_sound_ex(
        &mut self,
        origin: Option<[f32; 3]>,
        entity_num: i32,
        channel_kind: SoundChannelKind,
        sfx: SfxHandle,
        disposition: StartDisposition,
    ) {
        if self.activity == SystemActivity::Disabled || sfx.0 >= self.sounds.len() {
            return;
        }
        if origin.is_none() && entity_index(entity_num).is_none() {
            return;
        }

        let now_ms = self.current_time_ms();
        let allowed = if entity_num == self.listener_number {
            8_usize
        } else {
            4_usize
        };

        let mut inplay = 0_usize;
        for ch in &self.channels {
            if ch.entity_num == entity_num && ch.sfx == Some(sfx) {
                if self.double_start_window_ms > 0
                    && now_ms.saturating_sub(ch.alloc_time_ms) < self.double_start_window_ms
                {
                    return;
                }
                inplay += 1;
            }
        }
        if inplay > allowed {
            return;
        }

        let alloc_tick = self.next_alloc_tick;
        self.next_alloc_tick = self.next_alloc_tick.wrapping_add(1);
        self.sounds[sfx.0].last_used_tick = alloc_tick;

        let Some(slot) = self.pick_channel(entity_num, alloc_tick) else {
            return;
        };

        let full_volume = disposition == StartDisposition::Local
            || self.hearing_through_entity(entity_num, origin);

        let (space, left_vol, right_vol) = if full_volume {
            (
                SoundSpace::FullVolume,
                DEFAULT_CHANNEL_MASTER_VOL,
                DEFAULT_CHANNEL_MASTER_VOL,
            )
        } else if let Some(pos) = origin {
            let (left, right) = Mixer::spatialize_origin(
                self.listener_origin,
                self.listener_right(),
                pos,
                DEFAULT_CHANNEL_MASTER_VOL,
            );
            (SoundSpace::WorldFixed(pos), left, right)
        } else {
            let pos =
                entity_index(entity_num).map_or([0.0; 3], |idx| self.entity_loops[idx].origin);
            let (left, right) = Mixer::spatialize_origin(
                self.listener_origin,
                self.listener_right(),
                pos,
                DEFAULT_CHANNEL_MASTER_VOL,
            );
            (SoundSpace::EntityTracked, left, right)
        };

        self.channels[slot] = DmaChannel {
            sfx: Some(sfx),
            sample_pos: 0,
            entity_num,
            channel_kind,
            space,
            master_vol: DEFAULT_CHANNEL_MASTER_VOL,
            left_vol,
            right_vol,
            alloc_tick,
            alloc_time_ms: now_ms,
        };
    }

    /// Priority channel allocator matching `S_ChannelMalloc` + eviction in `S_Base_StartSoundEx`.
    fn pick_channel(&self, entity_num: i32, now_tick: u64) -> Option<usize> {
        // 1. Free slot first (`S_ChannelMalloc`).
        if let Some(free) = self.channels.iter().position(|ch| ch.sfx.is_none()) {
            return Some(free);
        }

        // 2. Oldest non-listener, non-announcer channel belonging to the same entity.
        if let Some(chosen) = self.find_oldest_matching(now_tick, |ch| {
            ch.entity_num != self.listener_number
                && ch.entity_num == entity_num
                && ch.channel_kind != SoundChannelKind::Announcer
        }) {
            return Some(chosen);
        }

        // 3. Oldest non-listener, non-announcer channel on any entity.
        if let Some(chosen) = self.find_oldest_matching(now_tick, |ch| {
            ch.entity_num != self.listener_number && ch.channel_kind != SoundChannelKind::Announcer
        }) {
            return Some(chosen);
        }

        // 4. Oldest listener non-announcer channel (protects `CHAN_ANNOUNCER`).
        self.find_oldest_matching(now_tick, |ch| {
            ch.entity_num == self.listener_number && ch.channel_kind != SoundChannelKind::Announcer
        })
    }

    fn find_oldest_matching<F>(&self, now_tick: u64, predicate: F) -> Option<usize>
    where
        F: Fn(&DmaChannel) -> bool,
    {
        let mut oldest = now_tick;
        let mut chosen = None;
        for (idx, ch) in self.channels.iter().enumerate() {
            if predicate(ch) && ch.alloc_tick < oldest {
                oldest = ch.alloc_tick;
                chosen = Some(idx);
            }
        }
        chosen
    }

    fn hearing_through_entity(&self, entity_num: i32, origin: Option<[f32; 3]>) -> bool {
        if self.listener_number != entity_num {
            return false;
        }
        let source_origin = match origin {
            Some(pos) => pos,
            None => entity_index(entity_num).map_or([0.0; 3], |idx| self.entity_loops[idx].origin),
        };
        distance_sq(source_origin, self.listener_origin) <= THIRD_PERSON_THRESHOLD_SQ
    }

    fn listener_right(&self) -> [f32; 3] {
        [
            -self.listener_axis[1][0],
            -self.listener_axis[1][1],
            -self.listener_axis[1][2],
        ]
    }

    fn current_time_ms(&self) -> u64 {
        self.painted_samples.saturating_mul(1000) / u64::from(self.sample_rate)
    }

    /// Spatialize and merge looping sounds (`S_AddLoopSounds` in `snd_dma.c`).
    fn rebuild_loop_channels(&mut self) {
        self.loop_channels.clear();
        self.loop_channels_dirty = false;
        self.loop_merge_frame = self.loop_merge_frame.wrapping_add(1);
        let merge_frame = self.loop_merge_frame;
        let listener_origin = self.listener_origin;
        let listener_right = self.listener_right();
        let tick = self.next_alloc_tick;

        for i in 0..self.entity_loops.len() {
            let entry = self.entity_loops[i];
            if entry.state == LoopState::Inactive || entry.merge_frame == merge_frame {
                continue;
            }
            let Some(sfx) = entry.sfx else {
                continue;
            };
            if sfx.0 >= self.sounds.len() || self.sounds[sfx.0].frame_count == 0 {
                continue;
            }

            let master_vol = match entry.state {
                LoopState::Transient => DEFAULT_CHANNEL_MASTER_VOL,
                LoopState::Persistent => REAL_LOOP_MASTER_VOL,
                LoopState::Inactive => continue,
            };
            let (mut left_total, mut right_total) =
                Mixer::spatialize_origin(listener_origin, listener_right, entry.origin, master_vol);

            self.sounds[sfx.0].last_used_tick = tick;

            let entry_has_doppler = entry.doppler_scale > 1.0;
            if !entry_has_doppler {
                for j in (i + 1)..self.entity_loops.len() {
                    let other = &mut self.entity_loops[j];
                    if other.state == LoopState::Inactive
                        || other.doppler_scale > 1.0
                        || other.sfx != Some(sfx)
                    {
                        continue;
                    }
                    other.merge_frame = merge_frame;
                    let other_vol = match other.state {
                        LoopState::Transient => DEFAULT_CHANNEL_MASTER_VOL,
                        LoopState::Persistent => REAL_LOOP_MASTER_VOL,
                        LoopState::Inactive => continue,
                    };
                    let (left, right) = Mixer::spatialize_origin(
                        listener_origin,
                        listener_right,
                        other.origin,
                        other_vol,
                    );
                    left_total = left_total.saturating_add(left);
                    right_total = right_total.saturating_add(right);
                }
            }

            if left_total == 0 && right_total == 0 {
                continue;
            }

            self.loop_channels.push(LoopChannel {
                sfx,
                left_vol: left_total.min(255),
                right_vol: right_total.min(255),
                doppler_scale: entry.doppler_scale,
            });
            if self.loop_channels.len() == MAX_CHANNELS {
                break;
            }
        }
    }

    fn mix_background(&mut self, paint: &mut [[i64; 2]], frames: usize) {
        if self.mute_state == MuteState::Muted || self.music_volume <= 0.0 {
            return;
        }
        let Some(mut bg) = self.background.take() else {
            return;
        };

        let gain =
            f64_to_i32_trunc(256.0 * f64::from(self.music_volume) * f64::from(self.volume)).max(0);
        let gain_i64 = i64::from(gain);

        if gain_i64 > 0 {
            for slot in paint.iter_mut().take(frames) {
                let Some((left, right)) = self.next_background_frame(&mut bg) else {
                    break;
                };
                slot[0] += i64::from(left) * gain_i64;
                slot[1] += i64::from(right) * gain_i64;
            }
        }

        self.background = Some(bg);
    }

    fn next_background_frame(&mut self, bg: &mut BackgroundTrack) -> Option<(i16, i16)> {
        match &bg.source {
            BackgroundSource::Owned { intro, loop_buf } => {
                if bg.phase == TrackPhase::Intro {
                    if bg.frame_pos < intro.frame_count {
                        let pair = intro.sample_pair(bg.frame_pos);
                        bg.frame_pos += 1;
                        return Some(pair);
                    }
                    bg.phase = TrackPhase::Loop;
                    bg.frame_pos = 0;
                }
                if loop_buf.frame_count == 0 {
                    return None;
                }
                let idx = bg.frame_pos % loop_buf.frame_count;
                bg.frame_pos = idx + 1;
                Some(loop_buf.sample_pair(idx))
            }
            BackgroundSource::Registered { intro, loop_sfx } => {
                if bg.phase == TrackPhase::Intro {
                    if let Some(handle) = *intro {
                        let len = self.sounds.get(handle.0).map_or(0, |s| s.frame_count);
                        if bg.frame_pos < len {
                            let pair = self.read_sfx_frame(handle, bg.frame_pos);
                            bg.frame_pos += 1;
                            return Some(pair);
                        }
                    }
                    bg.phase = TrackPhase::Loop;
                    bg.frame_pos = 0;
                }
                let handle = (*loop_sfx)?;
                let len = self.sounds.get(handle.0).map_or(0, |s| s.frame_count);
                if len == 0 {
                    return None;
                }
                let idx = bg.frame_pos % len;
                bg.frame_pos = idx + 1;
                Some(self.read_sfx_frame(handle, idx))
            }
        }
    }

    fn mix_dynamic_channels(&mut self, paint: &mut [[i64; 2]], frames: usize, snd_vol: i32) {
        for ch_idx in 0..self.channels.len() {
            let ch = self.channels[ch_idx];
            let Some(handle) = ch.sfx else {
                continue;
            };
            let Some(frame_count) = self.sounds.get(handle.0).map(|s| s.frame_count) else {
                self.channels[ch_idx].sfx = None;
                continue;
            };
            if frame_count == 0 || ch.sample_pos >= frame_count {
                self.channels[ch_idx].sfx = None;
                continue;
            }

            let available = frame_count - ch.sample_pos;
            let count = frames.min(available);

            if snd_vol > 0 && (ch.left_vol > 0 || ch.right_vol > 0) {
                let left_gain = i64::from(ch.left_vol) * i64::from(snd_vol);
                let right_gain = i64::from(ch.right_vol) * i64::from(snd_vol);
                for (i, slot) in paint.iter_mut().take(count).enumerate() {
                    let (sample_l, sample_r) = self.read_sfx_frame(handle, ch.sample_pos + i);
                    slot[0] += (i64::from(sample_l) * left_gain) >> 8;
                    slot[1] += (i64::from(sample_r) * right_gain) >> 8;
                }
            }

            let next_pos = ch.sample_pos + count;
            self.channels[ch_idx].sample_pos = next_pos;
            if next_pos >= frame_count {
                self.channels[ch_idx].sfx = None;
            }
        }
    }

    fn mix_loop_channels(&mut self, paint: &mut [[i64; 2]], frames: usize, snd_vol: i32) {
        if snd_vol <= 0 || self.loop_channels.is_empty() {
            return;
        }

        for idx in 0..self.loop_channels.len() {
            let loop_ch = self.loop_channels[idx];
            if loop_ch.left_vol <= 0 && loop_ch.right_vol <= 0 {
                continue;
            }
            let Some(frame_count) = self.sounds.get(loop_ch.sfx.0).map(|s| s.frame_count) else {
                continue;
            };
            if frame_count == 0 {
                continue;
            }

            let left_gain = i64::from(loop_ch.left_vol) * i64::from(snd_vol);
            let right_gain = i64::from(loop_ch.right_vol) * i64::from(snd_vol);
            let frame_count_u64 = u64::try_from(frame_count).unwrap_or(1);
            let start_offset = usize::try_from(self.painted_samples % frame_count_u64).unwrap_or(0);

            if loop_ch.doppler_scale <= 1.0 {
                let mut pos = start_offset;
                for slot in paint.iter_mut().take(frames) {
                    let (sample_l, sample_r) = self.read_sfx_frame(loop_ch.sfx, pos);
                    slot[0] += (i64::from(sample_l) * left_gain) >> 8;
                    slot[1] += (i64::from(sample_r) * right_gain) >> 8;
                    pos += 1;
                    if pos >= frame_count {
                        pos = 0;
                    }
                }
            } else {
                let len_f64 = f64::from(u32::try_from(frame_count).unwrap_or(u32::MAX));
                let mut cursor = f64::from(u32::try_from(start_offset).unwrap_or(0));
                let step = f64::from(loop_ch.doppler_scale);
                for slot in paint.iter_mut().take(frames) {
                    let aoff = f64_to_usize_trunc(cursor);
                    cursor += step;
                    let boff = f64_to_usize_trunc(cursor);
                    let span = boff.saturating_sub(aoff).max(1);
                    let mut sum_l: i64 = 0;
                    let mut sum_r: i64 = 0;
                    for j in 0..span {
                        let sample_idx = (aoff + j) % frame_count;
                        let (sl, sr) = self.read_sfx_frame(loop_ch.sfx, sample_idx);
                        sum_l += i64::from(sl);
                        sum_r += i64::from(sr);
                    }
                    let denom = i64::try_from(span).unwrap_or(1) * 256;
                    slot[0] += (sum_l * left_gain) / denom;
                    slot[1] += (sum_r * right_gain) / denom;
                    if len_f64 > 0.0 && cursor >= len_f64 {
                        cursor %= len_f64;
                    }
                }
            }
        }
    }

    fn read_sfx_frame(&mut self, handle: SfxHandle, frame: usize) -> (i16, i16) {
        let Some(entry) = self.sounds.get(handle.0) else {
            return (0, 0);
        };
        match &entry.data {
            SfxAudioData::Pcm16(samples) => {
                if entry.channels == 2 {
                    let base = frame.saturating_mul(2);
                    let left = samples.get(base).copied().unwrap_or(0);
                    let right = samples.get(base + 1).copied().unwrap_or(left);
                    (left, right)
                } else {
                    let mono = samples.get(frame).copied().unwrap_or(0);
                    (mono, mono)
                }
            }
            SfxAudioData::Adpcm(adpcm) => {
                let chunk_idx = frame / ADPCM_CHUNK_SAMPLES;
                let offset = frame % ADPCM_CHUNK_SAMPLES;
                if self.adpcm_scratch.sfx != Some(handle)
                    || self.adpcm_scratch.chunk_index != chunk_idx
                {
                    let decoded = adpcm
                        .chunks
                        .get(chunk_idx)
                        .map_or_else(Vec::new, adpcm_get_samples);
                    self.adpcm_scratch = AdpcmScratch {
                        sfx: Some(handle),
                        chunk_index: chunk_idx,
                        decoded,
                    };
                }
                let mono = self.adpcm_scratch.decoded.get(offset).copied().unwrap_or(0);
                (mono, mono)
            }
        }
    }
}

fn make_default_sfx_entry() -> SfxEntry {
    // Matches `S_DefaultSound` in `code/client/snd_dma.c`: 512-sample ramp `0..512`.
    let samples: Vec<i16> = (0..DEFAULT_SOUND_LEN)
        .map(|i| i16::try_from(i).unwrap_or(0))
        .collect();
    SfxEntry {
        name: String::from("<default>"),
        channels: 1,
        frame_count: DEFAULT_SOUND_LEN,
        data: SfxAudioData::Pcm16(samples),
        kind: SfxKind::DefaultFallback,
        last_used_tick: 0,
    }
}

fn is_valid_sfx_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('*')
}

fn normalize_sfx_name(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch == '\\' {
                '/'
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect()
}

fn entity_index(entity_num: i32) -> Option<usize> {
    let idx = usize::try_from(entity_num).ok()?;
    (idx < MAX_GENTITIES).then_some(idx)
}

fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, MAX_VOLUME)
    } else {
        0.0
    }
}

fn vec_len_sq(v: [f32; 3]) -> f32 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn clamp_i64_to_i16(val: i64) -> i16 {
    let clamped = val.clamp(i64::from(i16::MIN), i64::from(i16::MAX));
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
