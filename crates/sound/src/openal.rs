//! OpenAL-compatible 3D spatial audio backend state machine, [`AlApi`] trait, and
//! deterministic [`MockAl`] emulator (`code/client/snd_openal.c`).
//!
//! This module ports Quake III Arena / ioq3's OpenAL audio architecture into safe Rust:
//! - [`AlApi`]: safe abstraction over OpenAL buffer, source, streaming queue, listener,
//!   and Doppler/distance-model operations (mirroring `GlApi` in `ioq3-renderer`).
//! - [`MockAl`]: headless in-memory OpenAL state emulator and chronological [`AlCall`]
//!   recorder for deterministic testing without an audio device.
//! - [`AlAudioBackend`]: priority-managed source pool (`S_AL_SrcInit`, `S_AL_SrcAlloc`,
//!   `S_AL_SrcSetup`, `S_AL_SrcUpdate`), WAV buffer registration (`S_AL_BufferLoad`),
//!   one-shot and head-relative playback (`S_AL_StartSound`, `S_AL_StartLocalSound`),
//!   per-frame entity looping sounds (`S_AL_AddLoopingSound`, `S_AL_ClearLoopingSounds`),
//!   raw streaming (`S_AL_RawSamples`), and Quake III Z-up to OpenAL Y-up spatialization
//!   (`S_AL_Respatialize`).

use std::collections::{HashMap, VecDeque};

use crate::wav::{SoundError, parse_wav};

/// Hard upper bound on OpenAL sources managed by [`AlAudioBackend`] (`MAX_SRC` in `snd_openal.c`).
pub const MAX_SOURCES: usize = 128;

/// Default maximum number of pooled OpenAL sources (`s_alSources` default `"96"`).
pub const DEFAULT_MAX_SOURCES: usize = 96;

/// Maximum number of game entities tracked for looping and entity-attached sounds (`MAX_GENTITIES`).
pub const MAX_GENTITIES: usize = 1024;

/// Maximum number of registered OpenAL sound effects (`MAX_SFX` in `snd_openal.c`).
pub const MAX_SFX: usize = 4096;

/// Maximum number of queued buffers per raw audio stream (`MAX_STREAM_BUFFERS` in `snd_openal.c`).
pub const MAX_STREAM_BUFFERS: usize = 20;

/// Maximum number of concurrent raw audio streams (`MAX_RAW_STREAMS` in `snd_local.h`).
pub const MAX_RAW_STREAMS: usize = 129;

/// Default master listener gain (`s_volume` default `"0.8"` in `snd_main.c`).
pub const DEFAULT_MASTER_GAIN: f32 = 0.8;

/// Default per-source gain multiplier (`s_alGain` default `"1.0"` in `snd_openal.c`).
pub const DEFAULT_GAIN_SCALE: f32 = 1.0;

/// Default OpenAL Doppler factor (`s_alDopplerFactor` default `"1.0"` in `snd_openal.c`).
pub const DEFAULT_DOPPLER_FACTOR: f32 = 1.0;

/// Default speed of sound in Quake III world units per second (`s_alDopplerSpeed` default `"9000"`).
pub const DEFAULT_DOPPLER_SPEED: f32 = 9000.0;

/// Default reference distance for unattenuated 3D sound (`s_alMinDistance` default `"120"`).
pub const DEFAULT_REFERENCE_DISTANCE: f32 = 120.0;

/// Default distance rolloff factor (`s_alRolloff` default `"2"` in `snd_openal.c`).
pub const DEFAULT_ROLLOFF_FACTOR: f32 = 2.0;

/// OpenAL 1.1 specification default speed of sound in meters per second.
const OPENAL_DEFAULT_SPEED_OF_SOUND: f32 = 343.3;

/// Squared distance threshold for first-person `S_AL_HearingThroughEntity` (`48^2` in `snd_local.h`).
const THIRD_PERSON_THRESHOLD_SQ: f32 = 48.0 * 48.0;

/// Fallback sample rate in Hz used when uploading an empty WAV silence placeholder.
const SILENCE_SAMPLE_RATE: u32 = 22_050;

// ============================================================================
// Coordinate System Conversion & Vector Sanitization
// ============================================================================

/// Replace a vector containing any non-finite (`NaN` or infinite) component with `[0.0, 0.0, 0.0]`.
///
/// Mirrors `S_AL_SanitiseVector` in `code/client/snd_openal.c`.
pub fn sanitize_vec3(v: [f32; 3]) -> [f32; 3] {
    if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
        [v[0] + 0.0, v[1] + 0.0, v[2] + 0.0]
    } else {
        [0.0, 0.0, 0.0]
    }
}

/// Convert a Quake III Z-up vector `[x, y, z]` (`+X` forward, `+Y` left, `+Z` up) into
/// an OpenAL right-handed Y-up vector `[-y, z, -x]` (`+X` right, `+Y` up, `-Z` forward).
///
/// Any non-finite component is sanitized to `[0.0, 0.0, 0.0]` before conversion.
pub fn q3_to_al_vec3(v: [f32; 3]) -> [f32; 3] {
    let s = sanitize_vec3(v);
    [(-s[1]) + 0.0, s[2] + 0.0, (-s[0]) + 0.0]
}

/// Convert an OpenAL Y-up vector `[x, y, z]` (`+X` right, `+Y` up, `-Z` forward) back into
/// a Quake III Z-up vector `[-z, -x, y]` (`+X` forward, `+Y` left, `+Z` up).
///
/// Any non-finite component is sanitized to `[0.0, 0.0, 0.0]` before conversion.
pub fn al_to_q3_vec3(v: [f32; 3]) -> [f32; 3] {
    let s = sanitize_vec3(v);
    [(-s[2]) + 0.0, (-s[0]) + 0.0, s[1] + 0.0]
}

fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value + 0.0
    } else {
        0.0
    }
}

fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn normalize_sfx_name(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

fn entity_index(entity_num: i32) -> Option<usize> {
    usize::try_from(entity_num)
        .ok()
        .filter(|&idx| idx < MAX_GENTITIES)
}

// ============================================================================
// Core OpenAL Types, Identifiers, and Enums
// ============================================================================

/// Opaque OpenAL buffer object identifier (`ALuint`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AlBufferId(pub u32);

impl AlBufferId {
    /// Return the underlying OpenAL numeric buffer identifier.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Opaque OpenAL source object identifier (`ALuint`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AlSourceId(pub u32);

impl AlSourceId {
    /// Return the underlying OpenAL numeric source identifier.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Handle identifying a registered sound effect inside [`AlAudioBackend`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct AlSfxHandle(pub usize);

impl AlSfxHandle {
    /// Return the zero-based table index for this sound effect handle.
    pub const fn index(self) -> usize {
        self.0
    }
}

/// OpenAL PCM buffer sample format (`AL_FORMAT_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlFormat {
    /// 8-bit unsigned mono PCM (`AL_FORMAT_MONO8`).
    Mono8,
    /// 16-bit signed little-endian mono PCM (`AL_FORMAT_MONO16`).
    Mono16,
    /// 8-bit unsigned interleaved stereo PCM (`AL_FORMAT_STEREO8`).
    Stereo8,
    /// 16-bit signed little-endian interleaved stereo PCM (`AL_FORMAT_STEREO16`).
    Stereo16,
}

impl AlFormat {
    /// Map sample byte width (`1` or `2`) and channel count (`1` or `2`) to an [`AlFormat`].
    ///
    /// Mirrors `S_AL_Format` in `code/client/snd_openal.c`, returning `None` for unsupported
    /// width/channel combinations.
    pub const fn from_width_channels(width: u16, channels: u16) -> Option<Self> {
        match (width, channels) {
            (1, 1) => Some(Self::Mono8),
            (1, 2) => Some(Self::Stereo8),
            (2, 1) => Some(Self::Mono16),
            (2, 2) => Some(Self::Stereo16),
            _ => None,
        }
    }

    /// Return the number of channels (`1` or `2`) represented by this format.
    pub const fn channels(self) -> u16 {
        match self {
            Self::Mono8 | Self::Mono16 => 1,
            Self::Stereo8 | Self::Stereo16 => 2,
        }
    }

    /// Return the byte width per sample (`1` or `2`) represented by this format.
    pub const fn bytes_per_sample(self) -> u16 {
        match self {
            Self::Mono8 | Self::Stereo8 => 1,
            Self::Mono16 | Self::Stereo16 => 2,
        }
    }
}

/// Playback state of an OpenAL source (`AL_SOURCE_STATE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AlSourceState {
    /// Newly generated source that has not yet been started (`AL_INITIAL`).
    #[default]
    Initial,
    /// Actively playing audio (`AL_PLAYING`).
    Playing,
    /// Temporarily paused (`AL_PAUSED`).
    Paused,
    /// Stopped after playback completed or after `source_stop` (`AL_STOPPED`).
    Stopped,
}

/// OpenAL distance attenuation curve (`alDistanceModel`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AlDistanceModel {
    /// `AL_INVERSE_DISTANCE_CLAMPED` (Quake III / ioq3 default).
    #[default]
    InverseDistanceClamped,
    /// `AL_LINEAR_DISTANCE_CLAMPED`.
    LinearDistanceClamped,
}

/// Preemption priority class of a pooled OpenAL source (`alSrcPriority_t` in `snd_local.h`).
///
/// Ordered from lowest (`Ambient`) to highest (`Stream`) priority so higher-priority
/// playback requests preempt lower-priority slots when the pool is full.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum SrcPriority {
    /// Ambient map looping sound (`SRCPRI_AMBIENT = 0`).
    #[default]
    Ambient = 0,
    /// Dynamic entity looping sound (`SRCPRI_ENTITY = 1`).
    Entity = 1,
    /// One-shot 3D sound effect (`SRCPRI_ONESHOT = 2`).
    OneShot = 2,
    /// Head-relative local UI, announcer, or first-person sound (`SRCPRI_LOCAL = 3`).
    Local = 3,
    /// Background music or raw audio stream (`SRCPRI_STREAM = 4`).
    Stream = 4,
}

/// Playback repetition mode for an OpenAL source (`AL_LOOPING`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SrcLoopMode {
    /// Play the attached buffer once and stop (`AL_FALSE`).
    #[default]
    OneShot,
    /// Repeat the attached buffer continuously (`AL_TRUE`).
    Looping,
}

/// Spatial reference frame for an OpenAL source (`AL_SOURCE_RELATIVE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SrcSpatialMode {
    /// Source coordinates are in 3D world space with distance attenuation (`AL_FALSE`).
    #[default]
    World3D,
    /// Source coordinates are relative to the listener head with zero rolloff (`AL_TRUE`).
    HeadRelative,
}

/// Allocation and playback lifecycle of an [`AlSourceSlot`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SrcLifecycle {
    /// Slot is free and ready to be allocated.
    #[default]
    Inactive,
    /// Slot is allocated to an entity or sound, but OpenAL playback is stopped.
    ActiveStopped,
    /// Slot is allocated and actively playing on the OpenAL backend.
    Playing,
}

/// Preemption lock state of an [`AlSourceSlot`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SrcLockState {
    /// Slot is managed normally by the source pool allocator and updater.
    #[default]
    Unlocked,
    /// Slot is pinned (e.g. for streaming audio) and never automatically evicted or killed.
    Locked,
}

/// Position-tracking mode for an active [`AlSourceSlot`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SrcTracking {
    /// Source remains at its fixed world origin.
    #[default]
    FixedOrigin,
    /// Source follows its owning entity's position on each [`AlAudioBackend::update`].
    TrackEntity,
}

/// Master mute setting for [`AlAudioBackend`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AlMuteState {
    /// Sources play at their configured gain.
    #[default]
    Active,
    /// All sources are silenced (`AL_GAIN = 0.0`) while playback state continues advancing.
    Muted,
}

// ============================================================================
// AlApi Trait
// ============================================================================

/// Safe Rust abstraction over OpenAL 1.1 buffer, source, streaming queue, listener,
/// and global attenuation/Doppler commands.
///
/// Implemented by [`MockAl`] for deterministic headless verification and designed so a
/// live OpenAL implementation can be plugged in behind the same trait boundary.
pub trait AlApi {
    /// Allocate a new OpenAL buffer object, returning `None` if buffer creation fails.
    fn gen_buffer(&mut self) -> Option<AlBufferId>;

    /// Destroy an OpenAL buffer object created by [`Self::gen_buffer`].
    fn delete_buffer(&mut self, buffer: AlBufferId);

    /// Upload raw PCM sample bytes into `buffer` with the given `format` and `sample_rate` Hz.
    fn buffer_data(&mut self, buffer: AlBufferId, format: AlFormat, data: &[u8], sample_rate: u32);

    /// Allocate a new OpenAL source object, returning `None` if the hardware limit is reached.
    fn gen_source(&mut self) -> Option<AlSourceId>;

    /// Destroy an OpenAL source object created by [`Self::gen_source`].
    fn delete_source(&mut self, source: AlSourceId);

    /// Attach `Some(buffer)` to `source`, or detach any bound/queued buffers with `None`.
    fn source_buffer(&mut self, source: AlSourceId, buffer: Option<AlBufferId>);

    /// Start or restart playback on `source` (`alSourcePlay`).
    fn source_play(&mut self, source: AlSourceId);

    /// Stop playback on `source` (`alSourceStop`).
    fn source_stop(&mut self, source: AlSourceId);

    /// Query the current [`AlSourceState`] of `source` (`AL_SOURCE_STATE`).
    fn source_state(&self, source: AlSourceId) -> AlSourceState;

    /// Set the linear gain multiplier for `source` (`AL_GAIN`).
    fn source_gain(&mut self, source: AlSourceId, gain: f32);

    /// Set the playback pitch multiplier for `source` (`AL_PITCH`).
    fn source_pitch(&mut self, source: AlSourceId, pitch: f32);

    /// Set the 3D position of `source` in OpenAL Y-up coordinates (`AL_POSITION`).
    fn source_position(&mut self, source: AlSourceId, position: [f32; 3]);

    /// Set the 3D velocity of `source` in OpenAL Y-up coordinates (`AL_VELOCITY`).
    fn source_velocity(&mut self, source: AlSourceId, velocity: [f32; 3]);

    /// Configure one-shot vs. continuous looping mode on `source` (`AL_LOOPING`).
    fn source_looping(&mut self, source: AlSourceId, mode: SrcLoopMode);

    /// Configure world-space vs. head-relative positioning on `source` (`AL_SOURCE_RELATIVE`).
    fn source_relative(&mut self, source: AlSourceId, mode: SrcSpatialMode);

    /// Set the unattenuated reference distance on `source` (`AL_REFERENCE_DISTANCE`).
    fn source_reference_distance(&mut self, source: AlSourceId, distance: f32);

    /// Set the distance attenuation rolloff factor on `source` (`AL_ROLLOFF_FACTOR`).
    fn source_rolloff_factor(&mut self, source: AlSourceId, factor: f32);

    /// Append one or more PCM buffers to `source`'s streaming queue (`alSourceQueueBuffers`).
    fn source_queue_buffers(&mut self, source: AlSourceId, buffers: &[AlBufferId]);

    /// Remove up to `count` processed buffers from `source`'s queue (`alSourceUnqueueBuffers`).
    fn source_unqueue_buffers(&mut self, source: AlSourceId, count: usize) -> Vec<AlBufferId>;

    /// Query how many queued buffers on `source` have finished playing (`AL_BUFFERS_PROCESSED`).
    fn source_buffers_processed(&self, source: AlSourceId) -> usize;

    /// Set the listener's 3D position in OpenAL Y-up coordinates (`AL_POSITION`).
    fn listener_position(&mut self, position: [f32; 3]);

    /// Set the listener's 3D velocity in OpenAL Y-up coordinates (`AL_VELOCITY`).
    fn listener_velocity(&mut self, velocity: [f32; 3]);

    /// Set the listener's forward (`at`) and `up` orientation vectors in OpenAL Y-up coordinates
    /// (`AL_ORIENTATION`).
    fn listener_orientation(&mut self, at: [f32; 3], up: [f32; 3]);

    /// Set the listener's master gain multiplier (`AL_GAIN`).
    fn listener_gain(&mut self, gain: f32);

    /// Set the global Doppler effect exaggeration factor (`alDopplerFactor`).
    fn doppler_factor(&mut self, factor: f32);

    /// Set the global acoustic propagation speed (`alSpeedOfSound`).
    fn speed_of_sound(&mut self, speed: f32);

    /// Set the global distance attenuation model (`alDistanceModel`).
    fn distance_model(&mut self, model: AlDistanceModel);
}

// ============================================================================
// MockAl Headless Recording Emulator
// ============================================================================

/// Chronological record of a mutating [`AlApi`] call captured by [`MockAl`].
#[derive(Debug, Clone, PartialEq)]
pub enum AlCall {
    /// [`AlApi::gen_buffer`] returned `Some(id)` or `None`.
    GenBuffer(Option<AlBufferId>),
    /// [`AlApi::delete_buffer`].
    DeleteBuffer(AlBufferId),
    /// [`AlApi::buffer_data`].
    BufferData {
        /// Destination buffer identifier.
        buffer: AlBufferId,
        /// PCM sample format.
        format: AlFormat,
        /// Length of uploaded PCM byte payload.
        byte_len: usize,
        /// Sample rate in Hz.
        sample_rate: u32,
    },
    /// [`AlApi::gen_source`] returned `Some(id)` or `None`.
    GenSource(Option<AlSourceId>),
    /// [`AlApi::delete_source`].
    DeleteSource(AlSourceId),
    /// [`AlApi::source_buffer`].
    SourceBuffer {
        /// Target source identifier.
        source: AlSourceId,
        /// Bound buffer (`None` when detaching).
        buffer: Option<AlBufferId>,
    },
    /// [`AlApi::source_play`].
    SourcePlay(AlSourceId),
    /// [`AlApi::source_stop`].
    SourceStop(AlSourceId),
    /// [`AlApi::source_gain`].
    SourceGain {
        /// Target source identifier.
        source: AlSourceId,
        /// Linear gain value.
        gain: f32,
    },
    /// [`AlApi::source_pitch`].
    SourcePitch {
        /// Target source identifier.
        source: AlSourceId,
        /// Pitch multiplier.
        pitch: f32,
    },
    /// [`AlApi::source_position`].
    SourcePosition {
        /// Target source identifier.
        source: AlSourceId,
        /// Position in OpenAL coordinates.
        position: [f32; 3],
    },
    /// [`AlApi::source_velocity`].
    SourceVelocity {
        /// Target source identifier.
        source: AlSourceId,
        /// Velocity in OpenAL coordinates.
        velocity: [f32; 3],
    },
    /// [`AlApi::source_looping`].
    SourceLooping {
        /// Target source identifier.
        source: AlSourceId,
        /// Looping mode.
        mode: SrcLoopMode,
    },
    /// [`AlApi::source_relative`].
    SourceRelative {
        /// Target source identifier.
        source: AlSourceId,
        /// Spatial frame.
        mode: SrcSpatialMode,
    },
    /// [`AlApi::source_reference_distance`].
    SourceReferenceDistance {
        /// Target source identifier.
        source: AlSourceId,
        /// Reference distance.
        distance: f32,
    },
    /// [`AlApi::source_rolloff_factor`].
    SourceRolloffFactor {
        /// Target source identifier.
        source: AlSourceId,
        /// Rolloff factor.
        factor: f32,
    },
    /// [`AlApi::source_queue_buffers`].
    SourceQueueBuffers {
        /// Target source identifier.
        source: AlSourceId,
        /// Buffers appended to the queue.
        buffers: Vec<AlBufferId>,
    },
    /// [`AlApi::source_unqueue_buffers`].
    SourceUnqueueBuffers {
        /// Target source identifier.
        source: AlSourceId,
        /// Buffers actually removed from the queue.
        buffers: Vec<AlBufferId>,
    },
    /// [`AlApi::listener_position`].
    ListenerPosition([f32; 3]),
    /// [`AlApi::listener_velocity`].
    ListenerVelocity([f32; 3]),
    /// [`AlApi::listener_orientation`].
    ListenerOrientation {
        /// Forward ("at") vector in OpenAL coordinates.
        at: [f32; 3],
        /// Up vector in OpenAL coordinates.
        up: [f32; 3],
    },
    /// [`AlApi::listener_gain`].
    ListenerGain(f32),
    /// [`AlApi::doppler_factor`].
    DopplerFactor(f32),
    /// [`AlApi::speed_of_sound`].
    SpeedOfSound(f32),
    /// [`AlApi::distance_model`].
    DistanceModel(AlDistanceModel),
}

/// In-memory OpenAL PCM buffer state tracked by [`MockAl`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockAlBuffer {
    /// Buffer identifier.
    pub id: AlBufferId,
    /// Uploaded PCM sample format (`None` until [`AlApi::buffer_data`] is called).
    pub format: Option<AlFormat>,
    /// Uploaded PCM byte payload.
    pub data: Vec<u8>,
    /// Sample rate in Hz.
    pub sample_rate: u32,
}

/// In-memory OpenAL source state tracked by [`MockAl`].
#[derive(Debug, Clone, PartialEq)]
pub struct MockAlSource {
    /// Source identifier.
    pub id: AlSourceId,
    /// Bound static buffer (`AL_BUFFER`), if any.
    pub buffer: Option<AlBufferId>,
    /// Current playback state (`AL_SOURCE_STATE`).
    pub state: AlSourceState,
    /// Gain multiplier (`AL_GAIN`, OpenAL default `1.0`).
    pub gain: f32,
    /// Pitch multiplier (`AL_PITCH`, OpenAL default `1.0`).
    pub pitch: f32,
    /// 3D position in OpenAL Y-up coordinates (`AL_POSITION`).
    pub position: [f32; 3],
    /// 3D velocity in OpenAL Y-up coordinates (`AL_VELOCITY`).
    pub velocity: [f32; 3],
    /// Looping mode (`AL_LOOPING`).
    pub loop_mode: SrcLoopMode,
    /// Spatial reference frame (`AL_SOURCE_RELATIVE`).
    pub spatial_mode: SrcSpatialMode,
    /// Unattenuated reference distance (`AL_REFERENCE_DISTANCE`).
    pub reference_distance: f32,
    /// Distance attenuation rolloff factor (`AL_ROLLOFF_FACTOR`).
    pub rolloff_factor: f32,
    /// FIFO queue of buffers submitted via [`AlApi::source_queue_buffers`].
    pub queued_buffers: VecDeque<AlBufferId>,
    /// Count of leading buffers in `queued_buffers` marked as processed.
    pub buffers_processed: usize,
}

impl MockAlSource {
    fn new(id: AlSourceId) -> Self {
        Self {
            id,
            buffer: None,
            state: AlSourceState::Initial,
            gain: 1.0,
            pitch: 1.0,
            position: [0.0, 0.0, 0.0],
            velocity: [0.0, 0.0, 0.0],
            loop_mode: SrcLoopMode::OneShot,
            spatial_mode: SrcSpatialMode::World3D,
            reference_distance: 1.0,
            rolloff_factor: 1.0,
            queued_buffers: VecDeque::new(),
            buffers_processed: 0,
        }
    }
}

/// In-memory OpenAL listener state tracked by [`MockAl`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MockAlListener {
    /// Listener position in OpenAL Y-up coordinates (`AL_POSITION`).
    pub position: [f32; 3],
    /// Listener velocity in OpenAL Y-up coordinates (`AL_VELOCITY`).
    pub velocity: [f32; 3],
    /// Listener forward ("at") vector in OpenAL Y-up coordinates (default `[0.0, 0.0, -1.0]`).
    pub orientation_at: [f32; 3],
    /// Listener up vector in OpenAL Y-up coordinates (default `[0.0, 1.0, 0.0]`).
    pub orientation_up: [f32; 3],
    /// Master listener gain (`AL_GAIN`, default `1.0`).
    pub gain: f32,
}

impl Default for MockAlListener {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            velocity: [0.0, 0.0, 0.0],
            orientation_at: [0.0, 0.0, -1.0],
            orientation_up: [0.0, 1.0, 0.0],
            gain: 1.0,
        }
    }
}

/// Deterministic headless OpenAL 1.1 state emulator and [`AlCall`] recorder.
///
/// Tracks all live buffers, sources, streaming queues, listener parameters, and global
/// Doppler/distance settings in memory so [`AlAudioBackend`] can be verified without
/// native OpenAL drivers.
#[derive(Debug, Clone)]
pub struct MockAl {
    calls: Vec<AlCall>,
    buffers: HashMap<AlBufferId, MockAlBuffer>,
    sources: HashMap<AlSourceId, MockAlSource>,
    listener: MockAlListener,
    doppler_factor: f32,
    speed_of_sound: f32,
    distance_model: AlDistanceModel,
    next_buffer_id: u32,
    next_source_id: u32,
    max_sources: Option<usize>,
    max_buffers: Option<usize>,
}

impl Default for MockAl {
    fn default() -> Self {
        Self::new()
    }
}

impl MockAl {
    /// Construct a fresh [`MockAl`] with OpenAL 1.1 default listener and context state.
    pub fn new() -> Self {
        Self {
            calls: Vec::new(),
            buffers: HashMap::new(),
            sources: HashMap::new(),
            listener: MockAlListener::default(),
            doppler_factor: 1.0,
            speed_of_sound: OPENAL_DEFAULT_SPEED_OF_SOUND,
            distance_model: AlDistanceModel::InverseDistanceClamped,
            next_buffer_id: 1,
            next_source_id: 1,
            max_sources: None,
            max_buffers: None,
        }
    }

    /// Construct a [`MockAl`] with optional simulated hardware source and buffer caps.
    pub fn with_limits(max_sources: Option<usize>, max_buffers: Option<usize>) -> Self {
        Self {
            max_sources,
            max_buffers,
            ..Self::new()
        }
    }

    /// Return all recorded [`AlCall`] entries in chronological order.
    pub fn calls(&self) -> &[AlCall] {
        &self.calls
    }

    /// Clear recorded [`AlCall`] entries without altering emulated OpenAL object state.
    pub fn clear_calls(&mut self) {
        self.calls.clear();
    }

    /// Drain and return all recorded [`AlCall`] entries.
    pub fn take_calls(&mut self) -> Vec<AlCall> {
        std::mem::take(&mut self.calls)
    }

    /// Inspect the emulated state of buffer `id`, if currently alive.
    pub fn buffer(&self, id: AlBufferId) -> Option<&MockAlBuffer> {
        self.buffers.get(&id)
    }

    /// Inspect the emulated state of source `id`, if currently alive.
    pub fn source(&self, id: AlSourceId) -> Option<&MockAlSource> {
        self.sources.get(&id)
    }

    /// Inspect the emulated listener state.
    pub const fn listener(&self) -> &MockAlListener {
        &self.listener
    }

    /// Return the currently configured global Doppler factor.
    pub const fn doppler_factor_value(&self) -> f32 {
        self.doppler_factor
    }

    /// Return the currently configured global speed of sound.
    pub const fn speed_of_sound_value(&self) -> f32 {
        self.speed_of_sound
    }

    /// Return the currently configured global [`AlDistanceModel`].
    pub const fn distance_model_value(&self) -> AlDistanceModel {
        self.distance_model
    }

    /// Return the number of currently live OpenAL buffer objects.
    pub fn live_buffer_count(&self) -> usize {
        self.buffers.len()
    }

    /// Return the number of currently live OpenAL source objects.
    pub fn live_source_count(&self) -> usize {
        self.sources.len()
    }

    /// Simulate a playing non-looping source reaching the end of its buffer or queue.
    ///
    /// Transitions `source` to [`AlSourceState::Stopped`] and marks any queued streaming
    /// buffers as processed so [`AlAudioBackend::update`] can retire or unqueue them.
    pub fn finish_source(&mut self, id: AlSourceId) {
        if let Some(src) = self.sources.get_mut(&id) {
            src.state = AlSourceState::Stopped;
            src.buffers_processed = src.queued_buffers.len();
        }
    }

    /// Simulate `count` additional queued streaming buffers finishing playback on `source`.
    pub fn advance_processed_buffers(&mut self, id: AlSourceId, count: usize) {
        if let Some(src) = self.sources.get_mut(&id) {
            src.buffers_processed = src
                .buffers_processed
                .saturating_add(count)
                .min(src.queued_buffers.len());
            if src.buffers_processed == src.queued_buffers.len() && !src.queued_buffers.is_empty() {
                src.state = AlSourceState::Stopped;
            }
        }
    }
}

impl AlApi for MockAl {
    fn gen_buffer(&mut self) -> Option<AlBufferId> {
        if let Some(limit) = self.max_buffers
            && self.buffers.len() >= limit
        {
            self.calls.push(AlCall::GenBuffer(None));
            return None;
        }
        let id = AlBufferId(self.next_buffer_id);
        self.next_buffer_id = self.next_buffer_id.saturating_add(1);
        self.buffers.insert(
            id,
            MockAlBuffer {
                id,
                format: None,
                data: Vec::new(),
                sample_rate: 0,
            },
        );
        self.calls.push(AlCall::GenBuffer(Some(id)));
        Some(id)
    }

    fn delete_buffer(&mut self, buffer: AlBufferId) {
        self.buffers.remove(&buffer);
        self.calls.push(AlCall::DeleteBuffer(buffer));
    }

    fn buffer_data(&mut self, buffer: AlBufferId, format: AlFormat, data: &[u8], sample_rate: u32) {
        if let Some(entry) = self.buffers.get_mut(&buffer) {
            entry.format = Some(format);
            entry.data = data.to_vec();
            entry.sample_rate = sample_rate;
        }
        self.calls.push(AlCall::BufferData {
            buffer,
            format,
            byte_len: data.len(),
            sample_rate,
        });
    }

    fn gen_source(&mut self) -> Option<AlSourceId> {
        if let Some(limit) = self.max_sources
            && self.sources.len() >= limit
        {
            self.calls.push(AlCall::GenSource(None));
            return None;
        }
        let id = AlSourceId(self.next_source_id);
        self.next_source_id = self.next_source_id.saturating_add(1);
        self.sources.insert(id, MockAlSource::new(id));
        self.calls.push(AlCall::GenSource(Some(id)));
        Some(id)
    }

    fn delete_source(&mut self, source: AlSourceId) {
        self.sources.remove(&source);
        self.calls.push(AlCall::DeleteSource(source));
    }

    fn source_buffer(&mut self, source: AlSourceId, buffer: Option<AlBufferId>) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.buffer = buffer;
            src.queued_buffers.clear();
            src.buffers_processed = 0;
        }
        self.calls.push(AlCall::SourceBuffer { source, buffer });
    }

    fn source_play(&mut self, source: AlSourceId) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.state = AlSourceState::Playing;
        }
        self.calls.push(AlCall::SourcePlay(source));
    }

    fn source_stop(&mut self, source: AlSourceId) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.state = AlSourceState::Stopped;
            src.buffers_processed = src.queued_buffers.len();
        }
        self.calls.push(AlCall::SourceStop(source));
    }

    fn source_state(&self, source: AlSourceId) -> AlSourceState {
        self.sources
            .get(&source)
            .map_or(AlSourceState::Stopped, |src| src.state)
    }

    fn source_gain(&mut self, source: AlSourceId, gain: f32) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.gain = gain;
        }
        self.calls.push(AlCall::SourceGain { source, gain });
    }

    fn source_pitch(&mut self, source: AlSourceId, pitch: f32) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.pitch = pitch;
        }
        self.calls.push(AlCall::SourcePitch { source, pitch });
    }

    fn source_position(&mut self, source: AlSourceId, position: [f32; 3]) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.position = position;
        }
        self.calls.push(AlCall::SourcePosition { source, position });
    }

    fn source_velocity(&mut self, source: AlSourceId, velocity: [f32; 3]) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.velocity = velocity;
        }
        self.calls.push(AlCall::SourceVelocity { source, velocity });
    }

    fn source_looping(&mut self, source: AlSourceId, mode: SrcLoopMode) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.loop_mode = mode;
        }
        self.calls.push(AlCall::SourceLooping { source, mode });
    }

    fn source_relative(&mut self, source: AlSourceId, mode: SrcSpatialMode) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.spatial_mode = mode;
        }
        self.calls.push(AlCall::SourceRelative { source, mode });
    }

    fn source_reference_distance(&mut self, source: AlSourceId, distance: f32) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.reference_distance = distance;
        }
        self.calls
            .push(AlCall::SourceReferenceDistance { source, distance });
    }

    fn source_rolloff_factor(&mut self, source: AlSourceId, factor: f32) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.rolloff_factor = factor;
        }
        self.calls
            .push(AlCall::SourceRolloffFactor { source, factor });
    }

    fn source_queue_buffers(&mut self, source: AlSourceId, buffers: &[AlBufferId]) {
        if let Some(src) = self.sources.get_mut(&source) {
            src.buffer = None;
            src.queued_buffers.extend(buffers.iter().copied());
        }
        self.calls.push(AlCall::SourceQueueBuffers {
            source,
            buffers: buffers.to_vec(),
        });
    }

    fn source_unqueue_buffers(&mut self, source: AlSourceId, count: usize) -> Vec<AlBufferId> {
        let mut unqueued = Vec::new();
        if let Some(src) = self.sources.get_mut(&source) {
            let take = count
                .min(src.buffers_processed)
                .min(src.queued_buffers.len());
            unqueued.reserve(take);
            for _ in 0..take {
                if let Some(buf) = src.queued_buffers.pop_front() {
                    unqueued.push(buf);
                }
            }
            src.buffers_processed = src.buffers_processed.saturating_sub(unqueued.len());
        }
        self.calls.push(AlCall::SourceUnqueueBuffers {
            source,
            buffers: unqueued.clone(),
        });
        unqueued
    }

    fn source_buffers_processed(&self, source: AlSourceId) -> usize {
        self.sources
            .get(&source)
            .map_or(0, |src| src.buffers_processed)
    }

    fn listener_position(&mut self, position: [f32; 3]) {
        self.listener.position = position;
        self.calls.push(AlCall::ListenerPosition(position));
    }

    fn listener_velocity(&mut self, velocity: [f32; 3]) {
        self.listener.velocity = velocity;
        self.calls.push(AlCall::ListenerVelocity(velocity));
    }

    fn listener_orientation(&mut self, at: [f32; 3], up: [f32; 3]) {
        self.listener.orientation_at = at;
        self.listener.orientation_up = up;
        self.calls.push(AlCall::ListenerOrientation { at, up });
    }

    fn listener_gain(&mut self, gain: f32) {
        self.listener.gain = gain;
        self.calls.push(AlCall::ListenerGain(gain));
    }

    fn doppler_factor(&mut self, factor: f32) {
        self.doppler_factor = factor;
        self.calls.push(AlCall::DopplerFactor(factor));
    }

    fn speed_of_sound(&mut self, speed: f32) {
        self.speed_of_sound = speed;
        self.calls.push(AlCall::SpeedOfSound(speed));
    }

    fn distance_model(&mut self, model: AlDistanceModel) {
        self.distance_model = model;
        self.calls.push(AlCall::DistanceModel(model));
    }
}

// ============================================================================
// Source Pool Configuration & Slot Metadata
// ============================================================================

/// Configuration parameters for [`AlAudioBackend`] (`s_al*` cvars in `snd_openal.c`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlConfig {
    /// Maximum number of OpenAL sources allocated in the pool (`s_alSources`, default `96`).
    pub max_sources: usize,
    /// Master listener gain multiplier (`s_volume`, default `0.8`).
    pub master_gain: f32,
    /// OpenAL Doppler effect exaggeration factor (`s_alDopplerFactor`, default `1.0`).
    pub doppler_factor: f32,
    /// Speed of sound in Quake III world units per second (`s_alDopplerSpeed`, default `9000.0`).
    pub doppler_speed: f32,
    /// Per-source gain multiplier (`s_alGain`, default `1.0`).
    pub gain_scale: f32,
    /// Distance within which a 3D source plays unattenuated (`s_alMinDistance`, default `120.0`).
    pub reference_distance: f32,
    /// Distance attenuation rolloff factor (`s_alRolloff`, default `2.0`).
    pub rolloff_factor: f32,
}

impl Default for AlConfig {
    fn default() -> Self {
        Self {
            max_sources: DEFAULT_MAX_SOURCES,
            master_gain: DEFAULT_MASTER_GAIN,
            doppler_factor: DEFAULT_DOPPLER_FACTOR,
            doppler_speed: DEFAULT_DOPPLER_SPEED,
            gain_scale: DEFAULT_GAIN_SCALE,
            reference_distance: DEFAULT_REFERENCE_DISTANCE,
            rolloff_factor: DEFAULT_ROLLOFF_FACTOR,
        }
    }
}

/// Metadata for a registered sound effect buffer stored inside [`AlAudioBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlSfxInfo {
    /// Uploaded OpenAL buffer identifier.
    pub buffer_id: AlBufferId,
    /// OpenAL PCM format uploaded to `buffer_id`.
    pub format: AlFormat,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of channels (`1` or `2`).
    pub channels: u16,
    /// Number of sample frames in the sound.
    pub samples: usize,
}

/// Pooled OpenAL source slot managed by [`AlAudioBackend`] (`src_t` in `snd_openal.c`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlSourceSlot {
    /// Underlying OpenAL source identifier.
    pub al_source: AlSourceId,
    /// Currently attached sound effect handle, if any.
    pub sfx_handle: Option<AlSfxHandle>,
    /// Preemption priority of this slot.
    pub priority: SrcPriority,
    /// Owning game entity number (`None` for local or non-entity sources).
    pub entity_num: Option<i32>,
    /// Logical Quake III sound channel (`None` for looping or unspecified channels).
    pub channel: Option<i32>,
    /// Allocation and playback lifecycle (`Inactive`, `ActiveStopped`, `Playing`).
    pub lifecycle: SrcLifecycle,
    /// Whether this slot is locked against automatic preemption and teardown.
    pub lock_state: SrcLockState,
    /// One-shot vs. continuous looping mode.
    pub loop_mode: SrcLoopMode,
    /// World-space 3D vs. head-relative local spatialization mode.
    pub spatial_mode: SrcSpatialMode,
    /// Whether this slot tracks its owning entity's position on each update.
    pub tracking: SrcTracking,
    /// Timestamp in milliseconds when this slot was last allocated or refreshed.
    pub last_used_time_ms: i32,
    /// World-space origin in Quake III coordinates `[x, y, z]`.
    pub origin: [f32; 3],
    /// World-space velocity in Quake III coordinates `[vx, vy, vz]`.
    pub velocity: [f32; 3],
}

impl AlSourceSlot {
    const fn new_inactive(al_source: AlSourceId) -> Self {
        Self {
            al_source,
            sfx_handle: None,
            priority: SrcPriority::Ambient,
            entity_num: None,
            channel: None,
            lifecycle: SrcLifecycle::Inactive,
            lock_state: SrcLockState::Unlocked,
            loop_mode: SrcLoopMode::OneShot,
            spatial_mode: SrcSpatialMode::World3D,
            tracking: SrcTracking::FixedOrigin,
            last_used_time_ms: 0,
            origin: [0.0, 0.0, 0.0],
            velocity: [0.0, 0.0, 0.0],
        }
    }

    /// Return `true` when this source slot is allocated (either playing or paused/stopped).
    pub const fn is_active(&self) -> bool {
        !matches!(self.lifecycle, SrcLifecycle::Inactive)
    }

    /// Return `true` when this source slot is actively playing audio.
    pub const fn is_playing(&self) -> bool {
        matches!(self.lifecycle, SrcLifecycle::Playing)
    }

    /// Return `true` when this source slot is locked against preemption.
    pub const fn is_locked(&self) -> bool {
        matches!(self.lock_state, SrcLockState::Locked)
    }

    /// Return `true` when this source slot is configured for looping playback.
    pub const fn is_looping(&self) -> bool {
        matches!(self.loop_mode, SrcLoopMode::Looping)
    }

    /// Return `true` when this source slot plays relative to the listener head.
    pub const fn is_local(&self) -> bool {
        matches!(self.spatial_mode, SrcSpatialMode::HeadRelative)
    }

    /// Return `true` when this source slot follows its owning entity's position on updates.
    pub const fn is_tracking(&self) -> bool {
        matches!(self.tracking, SrcTracking::TrackEntity)
    }
}

// ============================================================================
// Internal Backend State Records
// ============================================================================

#[derive(Debug, Clone)]
struct AlSfxEntry {
    info: AlSfxInfo,
    last_used_time_ms: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LoopFrameStatus {
    #[default]
    Stale,
    Refreshed,
}

#[derive(Debug, Clone, Copy, Default)]
struct AlEntityState {
    origin: [f32; 3],
    loop_src_index: Option<usize>,
    loop_frame_status: LoopFrameStatus,
    loop_priority: SrcPriority,
    loop_sfx: Option<AlSfxHandle>,
}

#[derive(Debug, Clone, Copy)]
struct SrcSetupParams {
    sfx: AlSfxHandle,
    priority: SrcPriority,
    entity_num: Option<i32>,
    channel: Option<i32>,
    spatial_mode: SrcSpatialMode,
    now_ms: i32,
}

#[derive(Debug, Clone)]
struct AlRawStream {
    slot_index: usize,
    al_source: AlSourceId,
    all_buffers: Vec<AlBufferId>,
    free_buffers: VecDeque<AlBufferId>,
    queued_count: usize,
}

// ============================================================================
// AlAudioBackend
// ============================================================================

/// Quake III / ioq3 OpenAL 3D spatial audio backend (`code/client/snd_openal.c`).
///
/// Manages an OpenAL buffer registry, a priority-preempting pool of OpenAL sources,
/// per-frame looping sound deduplication and teardown, raw PCM streaming queues, and
/// Quake III Z-up to OpenAL Y-up coordinate conversion over any [`AlApi`] implementation.
#[derive(Debug)]
pub struct AlAudioBackend<A: AlApi> {
    al: A,
    config: AlConfig,
    mute_state: AlMuteState,
    sources: Vec<AlSourceSlot>,
    active_sources: usize,
    sfx_entries: Vec<AlSfxEntry>,
    name_to_sfx: HashMap<String, AlSfxHandle>,
    entities: Vec<AlEntityState>,
    streams: HashMap<usize, AlRawStream>,
    listener_entity: Option<i32>,
    listener_origin: [f32; 3],
    listener_velocity: [f32; 3],
    listener_axis: [[f32; 3]; 3],
}

impl<A: AlApi> AlAudioBackend<A> {
    /// Initialize an OpenAL audio backend over `al` with the given `config`.
    ///
    /// Configures [`AlDistanceModel::InverseDistanceClamped`], Doppler factor, speed of
    /// sound, master listener gain, and allocates up to `config.max_sources` (capped at
    /// [`MAX_SOURCES`]) OpenAL sources (`S_AL_Init` + `S_AL_SrcInit`).
    pub fn new(mut al: A, config: AlConfig) -> Self {
        let clamped_config = AlConfig {
            max_sources: config.max_sources.min(MAX_SOURCES),
            master_gain: sanitize_non_negative(config.master_gain),
            doppler_factor: sanitize_non_negative(config.doppler_factor),
            doppler_speed: sanitize_positive(config.doppler_speed, DEFAULT_DOPPLER_SPEED),
            gain_scale: sanitize_non_negative(config.gain_scale),
            reference_distance: sanitize_positive(
                config.reference_distance,
                DEFAULT_REFERENCE_DISTANCE,
            ),
            rolloff_factor: sanitize_non_negative(config.rolloff_factor),
        };

        let mut sources = Vec::with_capacity(clamped_config.max_sources);
        for _ in 0..clamped_config.max_sources {
            let Some(al_source) = al.gen_source() else {
                break;
            };
            sources.push(AlSourceSlot::new_inactive(al_source));
        }

        al.distance_model(AlDistanceModel::InverseDistanceClamped);
        al.doppler_factor(clamped_config.doppler_factor);
        al.speed_of_sound(clamped_config.doppler_speed);
        al.listener_gain(clamped_config.master_gain);

        Self {
            al,
            config: clamped_config,
            mute_state: AlMuteState::Active,
            sources,
            active_sources: 0,
            sfx_entries: Vec::new(),
            name_to_sfx: HashMap::new(),
            entities: vec![AlEntityState::default(); MAX_GENTITIES],
            streams: HashMap::new(),
            listener_entity: None,
            listener_origin: [0.0, 0.0, 0.0],
            listener_velocity: [0.0, 0.0, 0.0],
            listener_axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }

    /// Borrow the underlying [`AlApi`] implementation.
    pub const fn al(&self) -> &A {
        &self.al
    }

    /// Mutably borrow the underlying [`AlApi`] implementation (e.g. to advance [`MockAl`] state).
    pub const fn al_mut(&mut self) -> &mut A {
        &mut self.al
    }

    /// Consume the backend and return the underlying [`AlApi`] implementation.
    pub fn into_al(self) -> A {
        self.al
    }

    /// Return the sanitized [`AlConfig`] currently applied to this backend.
    pub const fn config(&self) -> AlConfig {
        self.config
    }

    /// Return the number of currently active (allocated) source slots.
    pub const fn active_source_count(&self) -> usize {
        self.active_sources
    }

    /// Return the total number of pooled OpenAL sources created during initialization.
    pub const fn total_source_count(&self) -> usize {
        self.sources.len()
    }

    /// Inspect all pooled [`AlSourceSlot`] records.
    pub fn sources(&self) -> &[AlSourceSlot] {
        &self.sources
    }

    /// Inspect a specific [`AlSourceSlot`] by pool index.
    pub fn source(&self, slot_index: usize) -> Option<&AlSourceSlot> {
        self.sources.get(slot_index)
    }

    /// Return the slot index of `entity_num`'s active looping source, if one is allocated.
    pub fn entity_loop_source(&self, entity_num: i32) -> Option<usize> {
        let ent_idx = entity_index(entity_num)?;
        self.entities[ent_idx].loop_src_index
    }

    /// Return the number of registered sound effects cached in this backend.
    pub const fn sfx_count(&self) -> usize {
        self.sfx_entries.len()
    }

    /// Look up a previously registered sound effect handle by case-insensitive normalized name.
    pub fn lookup_sfx(&self, name: &str) -> Option<AlSfxHandle> {
        let key = normalize_sfx_name(name);
        self.name_to_sfx.get(&key).copied()
    }

    /// Return buffer metadata for a registered [`AlSfxHandle`], if valid.
    pub fn sfx_info(&self, handle: AlSfxHandle) -> Option<AlSfxInfo> {
        self.sfx_entries.get(handle.0).map(|entry| entry.info)
    }

    /// Return the last listener entity reported via [`Self::respatialize`], if any.
    pub const fn listener_entity(&self) -> Option<i32> {
        self.listener_entity
    }

    /// Return the last listener origin in Quake III world coordinates.
    pub const fn listener_origin(&self) -> [f32; 3] {
        self.listener_origin
    }

    /// Return the last listener velocity in Quake III world coordinates.
    pub const fn listener_velocity(&self) -> [f32; 3] {
        self.listener_velocity
    }

    /// Return the last listener `[forward, left, up]` basis in Quake III world coordinates.
    pub const fn listener_axis(&self) -> [[f32; 3]; 3] {
        self.listener_axis
    }

    /// Return the current [`AlMuteState`].
    pub const fn mute_state(&self) -> AlMuteState {
        self.mute_state
    }

    /// Update the master listener gain (`AL_GAIN` on the listener).
    pub fn set_master_gain(&mut self, gain: f32) {
        self.config.master_gain = sanitize_non_negative(gain);
        self.al.listener_gain(self.config.master_gain);
    }

    /// Update the global Doppler factor and speed of sound (`alDopplerFactor` / `alSpeedOfSound`).
    pub fn set_doppler(&mut self, factor: f32, speed: f32) {
        self.config.doppler_factor = sanitize_non_negative(factor);
        self.config.doppler_speed = sanitize_positive(speed, DEFAULT_DOPPLER_SPEED);
        self.al.doppler_factor(self.config.doppler_factor);
        self.al.speed_of_sound(self.config.doppler_speed);
    }

    /// Mute or unmute all active OpenAL sources (`S_AL_Gain` / `s_muted`).
    pub fn set_mute_state(&mut self, mute_state: AlMuteState) {
        if self.mute_state == mute_state {
            return;
        }
        self.mute_state = mute_state;
        let target_gain = self.effective_gain_scale();
        for slot in &self.sources {
            if slot.is_active() {
                self.al.source_gain(slot.al_source, target_gain);
            }
        }
    }

    /// Decode a RIFF/WAVE payload via [`parse_wav`], upload its PCM data into an OpenAL buffer,
    /// and cache the resulting [`AlSfxHandle`] under a case-insensitive normalized `name`.
    ///
    /// Repeated calls with an equivalent `name` (`\` normalized to `/`, ASCII case-insensitive)
    /// return the cached handle without uploading a duplicate buffer (`S_AL_RegisterSound` /
    /// `S_AL_BufferLoad`).
    ///
    /// # Errors
    ///
    /// Returns [`SoundError`] if `wav_bytes` fails WAV validation or decoding, if the WAV
    /// channel/bit-depth combination cannot map to an [`AlFormat`], or if the OpenAL backend
    /// refuses to allocate a buffer (`gen_buffer` returns `None`) or [`MAX_SFX`] is reached.
    pub fn register_wav(
        &mut self,
        name: &str,
        wav_bytes: &[u8],
    ) -> Result<AlSfxHandle, SoundError> {
        let key = normalize_sfx_name(name);
        if let Some(&existing) = self.name_to_sfx.get(&key) {
            return Ok(existing);
        }

        if self.sfx_entries.len() >= MAX_SFX {
            return Err(SoundError::InvalidChunkLength);
        }

        let (info, pcm) = parse_wav(wav_bytes)?;
        let Some(format) = AlFormat::from_width_channels(info.width, info.channels) else {
            return Err(SoundError::UnsupportedFormat(info.format));
        };

        let Some(buffer_id) = self.al.gen_buffer() else {
            return Err(SoundError::InvalidChunkLength);
        };

        if pcm.is_empty() {
            // Mirror `S_AL_BufferLoad`: upload 2 bytes of silence when the data chunk is empty.
            let silence = [0_u8; 2];
            self.al
                .buffer_data(buffer_id, AlFormat::Mono16, &silence, SILENCE_SAMPLE_RATE);
        } else if info.width == 1 {
            let decoded_bytes = info.samples.saturating_mul(usize::from(info.channels));
            let Some(end) = info.data_offset.checked_add(decoded_bytes) else {
                self.al.delete_buffer(buffer_id);
                return Err(SoundError::TruncatedData);
            };
            let Some(raw_u8) = wav_bytes.get(info.data_offset..end) else {
                self.al.delete_buffer(buffer_id);
                return Err(SoundError::TruncatedData);
            };
            self.al.buffer_data(buffer_id, format, raw_u8, info.rate);
        } else {
            let mut raw_le = Vec::with_capacity(pcm.len().saturating_mul(2));
            for sample in pcm {
                raw_le.extend_from_slice(&sample.to_le_bytes());
            }
            self.al.buffer_data(buffer_id, format, &raw_le, info.rate);
        }

        let handle = AlSfxHandle(self.sfx_entries.len());
        self.sfx_entries.push(AlSfxEntry {
            info: AlSfxInfo {
                buffer_id,
                format,
                sample_rate: info.rate,
                channels: info.channels,
                samples: info.samples,
            },
            last_used_time_ms: 0,
        });
        self.name_to_sfx.insert(key, handle);
        Ok(handle)
    }

    /// Start a one-shot 3D sound effect (`S_AL_StartSound`), returning the allocated slot index.
    ///
    /// When `origin` is `Some(pos)`, the source is placed at that fixed Quake III world position.
    /// When `origin` is `None`, the source tracks `entity_num`'s position (or plays head-relative
    /// as a local sound when hearing through the local player entity within `48` units).
    ///
    /// When the source pool is full, preempts the lowest-priority or oldest eligible slot.
    /// Returns `None` if `sfx` is invalid, `entity_num` is out of range (when `origin` is `None`),
    /// or no eligible source slot can be allocated.
    pub fn start_sound(
        &mut self,
        origin: Option<[f32; 3]>,
        entity_num: i32,
        channel: i32,
        sfx: AlSfxHandle,
        now_ms: i32,
    ) -> Option<usize> {
        if sfx.0 >= self.sfx_entries.len() {
            return None;
        }

        let (resolved_origin, tracking) = if let Some(explicit_origin) = origin {
            (sanitize_vec3(explicit_origin), SrcTracking::FixedOrigin)
        } else {
            let ent_idx = entity_index(entity_num)?;
            if self.hearing_through_entity(entity_num) {
                return self.start_local_sound_on_channel(sfx, Some(channel), now_ms);
            }
            (self.entities[ent_idx].origin, SrcTracking::TrackEntity)
        };

        let slot_index = self.src_alloc(SrcPriority::OneShot)?;
        self.src_setup(
            slot_index,
            SrcSetupParams {
                sfx,
                priority: SrcPriority::OneShot,
                entity_num: Some(entity_num),
                channel: Some(channel),
                spatial_mode: SrcSpatialMode::World3D,
                now_ms,
            },
        );

        let al_source = self.sources[slot_index].al_source;
        self.sources[slot_index].tracking = tracking;
        self.sources[slot_index].origin = resolved_origin;
        self.sources[slot_index].velocity = [0.0, 0.0, 0.0];
        self.sources[slot_index].lifecycle = SrcLifecycle::Playing;

        self.al
            .source_position(al_source, q3_to_al_vec3(resolved_origin));
        self.al.source_velocity(al_source, [0.0, 0.0, 0.0]);
        self.al.source_play(al_source);

        Some(slot_index)
    }

    /// Start a head-relative non-spatialized local sound at [`SrcPriority::Local`]
    /// (`S_AL_StartLocalSound`), returning the allocated slot index.
    ///
    /// Configures [`SrcSpatialMode::HeadRelative`] with `0.0` rolloff factor and preempts
    /// lower-priority (`Ambient`, `Entity`, `OneShot`) or oldest `Local` sources when full.
    pub fn start_local_sound(&mut self, sfx: AlSfxHandle, now_ms: i32) -> Option<usize> {
        self.start_local_sound_on_channel(sfx, None, now_ms)
    }

    fn start_local_sound_on_channel(
        &mut self,
        sfx: AlSfxHandle,
        channel: Option<i32>,
        now_ms: i32,
    ) -> Option<usize> {
        if sfx.0 >= self.sfx_entries.len() {
            return None;
        }

        let slot_index = self.src_alloc(SrcPriority::Local)?;
        self.src_setup(
            slot_index,
            SrcSetupParams {
                sfx,
                priority: SrcPriority::Local,
                entity_num: None,
                channel,
                spatial_mode: SrcSpatialMode::HeadRelative,
                now_ms,
            },
        );

        let al_source = self.sources[slot_index].al_source;
        self.sources[slot_index].lifecycle = SrcLifecycle::Playing;
        self.al.source_play(al_source);
        Some(slot_index)
    }

    /// Mark all active looping entities as stale for the current frame (`S_AL_ClearLoopingSounds`).
    ///
    /// Any looping sound not refreshed via [`Self::add_looping_sound`] or
    /// [`Self::add_real_looping_sound`] before the next [`Self::update`] is automatically stopped.
    pub fn clear_looping_sounds(&mut self) {
        for slot in &self.sources {
            if slot.is_looping()
                && let Some(ent_num) = slot.entity_num
                && let Some(ent_idx) = entity_index(ent_num)
            {
                self.entities[ent_idx].loop_frame_status = LoopFrameStatus::Stale;
            }
        }
    }

    /// Add or refresh a per-frame entity looping sound at [`SrcPriority::Entity`]
    /// (`S_AL_AddLoopingSound`).
    ///
    /// Deduplicates by `entity_num`: repeated calls for the same entity reuse its allocated
    /// source slot, update its OpenAL position and velocity, and switch the attached buffer
    /// if `sfx` changed.
    pub fn add_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: AlSfxHandle,
        now_ms: i32,
    ) {
        self.src_loop(
            SrcPriority::Entity,
            entity_num,
            origin,
            velocity,
            sfx,
            now_ms,
        );
    }

    /// Add or refresh an ambient looping sound at [`SrcPriority::Ambient`]
    /// (`S_AL_AddRealLoopingSound`).
    ///
    /// Behaves identically to [`Self::add_looping_sound`] except with lower preemption
    /// priority (`Ambient < Entity`).
    pub fn add_real_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: AlSfxHandle,
        now_ms: i32,
    ) {
        self.src_loop(
            SrcPriority::Ambient,
            entity_num,
            origin,
            velocity,
            sfx,
            now_ms,
        );
    }

    /// Immediately stop and release any looping sound owned by `entity_num`
    /// (`S_AL_StopLoopingSound`).
    pub fn stop_looping_sound(&mut self, entity_num: i32) {
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        if let Some(slot_index) = self.entities[ent_idx].loop_src_index {
            self.src_kill(slot_index);
        }
    }

    /// Update the cached Quake III world origin of `entity_num` (`S_AL_UpdateEntityPosition`).
    ///
    /// Out-of-range entity numbers are safely ignored; non-finite coordinates are zeroed.
    pub fn update_entity_position(&mut self, entity_num: i32, origin: [f32; 3]) {
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };
        self.entities[ent_idx].origin = sanitize_vec3(origin);
    }

    /// Update the OpenAL listener pose from Quake III Z-up coordinates (`S_AL_Respatialize`).
    ///
    /// Converts `origin`, `velocity`, and `axis = [forward, left, up]` from Quake III Z-up
    /// `[x, y, z]` into OpenAL Y-up `[-y, z, -x]`, sanitizing any non-finite vectors first,
    /// and forwards listener position, velocity, and `(at, up)` orientation to [`AlApi`].
    pub fn respatialize(
        &mut self,
        listener_entity: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        axis: [[f32; 3]; 3],
    ) {
        let clean_origin = sanitize_vec3(origin);
        let clean_velocity = sanitize_vec3(velocity);
        let clean_axis = [
            sanitize_vec3(axis[0]),
            sanitize_vec3(axis[1]),
            sanitize_vec3(axis[2]),
        ];

        self.listener_entity = Some(listener_entity);
        self.listener_origin = clean_origin;
        self.listener_velocity = clean_velocity;
        self.listener_axis = clean_axis;

        let al_pos = q3_to_al_vec3(clean_origin);
        let al_vel = q3_to_al_vec3(clean_velocity);
        let al_at = q3_to_al_vec3(clean_axis[0]);
        let al_up = q3_to_al_vec3(clean_axis[2]);

        self.al.listener_position(al_pos);
        self.al.listener_velocity(al_vel);
        self.al.listener_orientation(al_at, al_up);
    }

    /// Advance frame maintenance (`S_AL_SrcUpdate` + `S_AL_StreamUpdate`):
    ///
    /// 1. Retires finished non-looping sources whose OpenAL state reached [`AlSourceState::Stopped`].
    /// 2. Stops and releases stale looping sounds that were not refreshed this frame, then resets
    ///    refresh markers for the following frame.
    /// 3. Updates OpenAL positions for active entity-tracked 3D sources.
    /// 4. Unqueues processed buffers on active raw audio streams and frees drained streams.
    pub fn update(&mut self, now_ms: i32) {
        let slot_count = self.sources.len();

        for slot_index in 0..slot_count {
            let slot = self.sources[slot_index];
            if slot.is_locked() || !slot.is_active() {
                continue;
            }

            if slot.is_looping() {
                let Some(ent_num) = slot.entity_num else {
                    self.src_kill(slot_index);
                    continue;
                };
                let Some(ent_idx) = entity_index(ent_num) else {
                    self.src_kill(slot_index);
                    continue;
                };

                if self.entities[ent_idx].loop_frame_status == LoopFrameStatus::Refreshed {
                    // Keep playing for this frame; require refresh again next frame.
                    self.entities[ent_idx].loop_frame_status = LoopFrameStatus::Stale;
                    if let Some(sfx) = slot.sfx_handle
                        && let Some(entry) = self.sfx_entries.get_mut(sfx.0)
                    {
                        entry.last_used_time_ms = now_ms;
                    }
                } else {
                    self.src_kill(slot_index);
                }
                continue;
            }

            if slot.priority != SrcPriority::Stream {
                let state = self.al.source_state(slot.al_source);
                if state == AlSourceState::Stopped {
                    self.src_kill(slot_index);
                    continue;
                }
            }

            if let Some(sfx) = slot.sfx_handle
                && let Some(entry) = self.sfx_entries.get_mut(sfx.0)
            {
                entry.last_used_time_ms = now_ms;
            }

            if slot.is_tracking()
                && !slot.is_local()
                && let Some(ent_num) = slot.entity_num
                && let Some(ent_idx) = entity_index(ent_num)
            {
                let ent_origin = self.entities[ent_idx].origin;
                self.sources[slot_index].origin = ent_origin;
                self.al
                    .source_position(slot.al_source, q3_to_al_vec3(ent_origin));
            }
        }

        self.update_streams();
    }

    /// Queue a chunk of raw PCM audio onto a locked [`SrcPriority::Stream`] channel
    /// (`S_AL_RawSamples`), returning the stream's source slot index if active.
    pub fn raw_samples(
        &mut self,
        stream: usize,
        format: AlFormat,
        pcm_bytes: &[u8],
        sample_rate: u32,
        volume: f32,
        now_ms: i32,
    ) -> Option<usize> {
        if stream >= MAX_RAW_STREAMS || sample_rate == 0 || pcm_bytes.is_empty() {
            return None;
        }

        if !self.streams.contains_key(&stream) {
            let slot_index = self.src_alloc(SrcPriority::Stream)?;
            let al_source = self.sources[slot_index].al_source;

            let slot = &mut self.sources[slot_index];
            slot.sfx_handle = None;
            slot.priority = SrcPriority::Stream;
            slot.entity_num = None;
            slot.channel = None;
            slot.lifecycle = SrcLifecycle::ActiveStopped;
            slot.lock_state = SrcLockState::Locked;
            slot.loop_mode = SrcLoopMode::OneShot;
            slot.spatial_mode = SrcSpatialMode::HeadRelative;
            slot.tracking = SrcTracking::FixedOrigin;
            slot.last_used_time_ms = now_ms;
            slot.origin = [0.0, 0.0, 0.0];
            slot.velocity = [0.0, 0.0, 0.0];

            self.al.source_buffer(al_source, None);
            self.al.source_looping(al_source, SrcLoopMode::OneShot);
            self.al.source_position(al_source, [0.0, 0.0, 0.0]);
            self.al.source_velocity(al_source, [0.0, 0.0, 0.0]);
            self.al.source_rolloff_factor(al_source, 0.0);
            self.al
                .source_relative(al_source, SrcSpatialMode::HeadRelative);

            self.streams.insert(
                stream,
                AlRawStream {
                    slot_index,
                    al_source,
                    all_buffers: Vec::new(),
                    free_buffers: VecDeque::new(),
                    queued_count: 0,
                },
            );
        }

        // Recycle any already-processed buffers before checking queue capacity.
        let (slot_index, al_source) = {
            let st = self.streams.get(&stream)?;
            (st.slot_index, st.al_source)
        };

        let processed = self.al.source_buffers_processed(al_source);
        if processed > 0 {
            let recycled = self.al.source_unqueue_buffers(al_source, processed);
            if let Some(st) = self.streams.get_mut(&stream) {
                st.queued_count = st.queued_count.saturating_sub(recycled.len());
                st.free_buffers.extend(recycled);
            }
        }

        let current_queued = self.streams.get(&stream).map_or(0, |st| st.queued_count);
        if current_queued >= MAX_STREAM_BUFFERS {
            return Some(slot_index);
        }

        let buffer_id = {
            let free = self
                .streams
                .get_mut(&stream)
                .and_then(|st| st.free_buffers.pop_front());
            if let Some(reused) = free {
                reused
            } else {
                let new_buf = self.al.gen_buffer()?;
                if let Some(st) = self.streams.get_mut(&stream) {
                    st.all_buffers.push(new_buf);
                }
                new_buf
            }
        };

        self.al
            .buffer_data(buffer_id, format, pcm_bytes, sample_rate);
        self.al.source_queue_buffers(al_source, &[buffer_id]);

        if let Some(st) = self.streams.get_mut(&stream) {
            st.queued_count = st.queued_count.saturating_add(1);
        }

        let gain = sanitize_non_negative(volume) * self.effective_gain_scale();
        self.al.source_gain(al_source, gain);
        self.sources[slot_index].last_used_time_ms = now_ms;

        if self.al.source_state(al_source) != AlSourceState::Playing {
            self.al.source_play(al_source);
            self.sources[slot_index].lifecycle = SrcLifecycle::Playing;
        }

        Some(slot_index)
    }

    /// Stop and release a raw audio stream, deleting its queued OpenAL buffers and unlocking its
    /// source slot (`S_AL_StreamDie`).
    pub fn stop_stream(&mut self, stream: usize) {
        let Some(st) = self.streams.remove(&stream) else {
            return;
        };

        self.al.source_stop(st.al_source);
        self.al.source_buffer(st.al_source, None);
        for buf in st.all_buffers {
            self.al.delete_buffer(buf);
        }

        if let Some(slot) = self.sources.get_mut(st.slot_index) {
            slot.lock_state = SrcLockState::Unlocked;
        }
        self.src_kill(st.slot_index);
    }

    /// Lock a pooled source slot so automatic preemption and update teardown skip it
    /// (`S_AL_SrcLock`). Returns `false` if `slot_index` is out of bounds.
    pub fn lock_source(&mut self, slot_index: usize) -> bool {
        let Some(slot) = self.sources.get_mut(slot_index) else {
            return false;
        };
        slot.lock_state = SrcLockState::Locked;
        true
    }

    /// Unlock a previously locked source slot (`S_AL_SrcUnlock`).
    /// Returns `false` if `slot_index` is out of bounds.
    pub fn unlock_source(&mut self, slot_index: usize) -> bool {
        let Some(slot) = self.sources.get_mut(slot_index) else {
            return false;
        };
        slot.lock_state = SrcLockState::Unlocked;
        true
    }

    /// Stop all playing sounds, loops, and raw streams (`S_AL_StopAllSounds`).
    ///
    /// Releases all raw streams and kills all unlocked pooled sources. Explicitly user-locked
    /// non-stream sources remain locked until unlocked or [`Self::shutdown`] is called.
    pub fn stop_all_sounds(&mut self) {
        let stream_ids: Vec<usize> = self.streams.keys().copied().collect();
        for stream_id in stream_ids {
            self.stop_stream(stream_id);
        }

        for slot_index in 0..self.sources.len() {
            self.src_kill(slot_index);
        }
    }

    /// Shut down the backend cleanly, stopping and deleting every OpenAL source and buffer
    /// (`S_AL_Shutdown`).
    pub fn shutdown(&mut self) {
        let stream_ids: Vec<usize> = self.streams.keys().copied().collect();
        for stream_id in stream_ids {
            self.stop_stream(stream_id);
        }

        for slot_index in 0..self.sources.len() {
            let al_source = self.sources[slot_index].al_source;
            if let Some(ent_num) = self.sources[slot_index].entity_num
                && let Some(ent_idx) = entity_index(ent_num)
                && self.entities[ent_idx].loop_src_index == Some(slot_index)
            {
                self.entities[ent_idx].loop_src_index = None;
                self.entities[ent_idx].loop_frame_status = LoopFrameStatus::Stale;
                self.entities[ent_idx].loop_sfx = None;
            }
            self.al.source_stop(al_source);
            self.al.source_buffer(al_source, None);
            self.al.delete_source(al_source);
        }
        self.sources.clear();
        self.active_sources = 0;

        for entry in self.sfx_entries.drain(..) {
            self.al.delete_buffer(entry.info.buffer_id);
        }
        self.name_to_sfx.clear();
    }

    // ------------------------------------------------------------------------
    // Internal Source Pool & Streaming Helpers
    // ------------------------------------------------------------------------

    fn effective_gain_scale(&self) -> f32 {
        match self.mute_state {
            AlMuteState::Active => self.config.gain_scale,
            AlMuteState::Muted => 0.0,
        }
    }

    fn hearing_through_entity(&self, entity_num: i32) -> bool {
        if self.listener_entity != Some(entity_num) {
            return false;
        }
        let Some(ent_idx) = entity_index(entity_num) else {
            return false;
        };
        distance_sq(self.entities[ent_idx].origin, self.listener_origin)
            <= THIRD_PERSON_THRESHOLD_SQ
    }

    fn src_alloc(&mut self, priority: SrcPriority) -> Option<usize> {
        let mut weakest: Option<(u8, SrcPriority, i32, usize)> = None;

        for (idx, slot) in self.sources.iter().enumerate() {
            // Locked sources and Stream sources are never evicted.
            if slot.is_locked() || slot.priority == SrcPriority::Stream {
                continue;
            }

            // Free slot wins immediately.
            if !slot.is_active() {
                self.sources[idx].lifecycle = SrcLifecycle::ActiveStopped;
                self.active_sources = self.active_sources.saturating_add(1);
                return Some(idx);
            }

            let eligible = match slot.lifecycle {
                SrcLifecycle::Inactive | SrcLifecycle::ActiveStopped => true,
                SrcLifecycle::Playing => {
                    slot.priority < priority || (slot.priority == priority && !slot.is_looping())
                }
            };

            if !eligible {
                continue;
            }

            let playing_rank = u8::from(slot.is_playing());
            let candidate_key = (playing_rank, slot.priority, slot.last_used_time_ms, idx);
            if weakest.is_none_or(|best| candidate_key < best) {
                weakest = Some(candidate_key);
            }
        }

        let (_, _, _, chosen) = weakest?;
        self.src_kill(chosen);
        self.sources[chosen].lifecycle = SrcLifecycle::ActiveStopped;
        self.active_sources = self.active_sources.saturating_add(1);
        Some(chosen)
    }

    fn src_setup(&mut self, slot_index: usize, params: SrcSetupParams) {
        let buffer_id = self.sfx_entries[params.sfx.0].info.buffer_id;
        self.sfx_entries[params.sfx.0].last_used_time_ms = params.now_ms;

        let gain = self.effective_gain_scale();
        let ref_dist = self.config.reference_distance;
        let rolloff = match params.spatial_mode {
            SrcSpatialMode::HeadRelative => 0.0,
            SrcSpatialMode::World3D => self.config.rolloff_factor,
        };

        let al_source = {
            let slot = &mut self.sources[slot_index];
            slot.sfx_handle = Some(params.sfx);
            slot.priority = params.priority;
            slot.entity_num = params.entity_num;
            slot.channel = params.channel;
            slot.lifecycle = SrcLifecycle::ActiveStopped;
            slot.lock_state = SrcLockState::Unlocked;
            slot.loop_mode = SrcLoopMode::OneShot;
            slot.spatial_mode = params.spatial_mode;
            slot.tracking = SrcTracking::FixedOrigin;
            slot.last_used_time_ms = params.now_ms;
            slot.origin = [0.0, 0.0, 0.0];
            slot.velocity = [0.0, 0.0, 0.0];
            slot.al_source
        };

        self.al.source_buffer(al_source, Some(buffer_id));
        self.al.source_pitch(al_source, 1.0);
        self.al.source_gain(al_source, gain);
        self.al.source_position(al_source, [0.0, 0.0, 0.0]);
        self.al.source_velocity(al_source, [0.0, 0.0, 0.0]);
        self.al.source_looping(al_source, SrcLoopMode::OneShot);
        self.al.source_reference_distance(al_source, ref_dist);
        self.al.source_relative(al_source, params.spatial_mode);
        self.al.source_rolloff_factor(al_source, rolloff);
    }

    fn src_kill(&mut self, slot_index: usize) {
        let Some(slot_copy) = self.sources.get(slot_index).copied() else {
            return;
        };

        if slot_copy.is_locked() {
            return;
        }

        if slot_copy.is_looping()
            && let Some(ent_num) = slot_copy.entity_num
            && let Some(ent_idx) = entity_index(ent_num)
            && self.entities[ent_idx].loop_src_index == Some(slot_index)
        {
            self.entities[ent_idx].loop_src_index = None;
            self.entities[ent_idx].loop_frame_status = LoopFrameStatus::Stale;
            self.entities[ent_idx].loop_sfx = None;
        }

        if slot_copy.is_playing() {
            self.al.source_stop(slot_copy.al_source);
        }

        if slot_copy.is_active() {
            self.al.source_buffer(slot_copy.al_source, None);
            self.active_sources = self.active_sources.saturating_sub(1);
        }

        self.sources[slot_index] = AlSourceSlot::new_inactive(slot_copy.al_source);
    }

    fn src_loop(
        &mut self,
        priority: SrcPriority,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: AlSfxHandle,
        now_ms: i32,
    ) {
        if sfx.0 >= self.sfx_entries.len() {
            return;
        }
        let Some(ent_idx) = entity_index(entity_num) else {
            return;
        };

        let spatial_mode = if self.hearing_through_entity(entity_num) {
            SrcSpatialMode::HeadRelative
        } else {
            SrcSpatialMode::World3D
        };

        let (resolved_origin, resolved_velocity) = match spatial_mode {
            SrcSpatialMode::HeadRelative => ([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            SrcSpatialMode::World3D => (sanitize_vec3(origin), sanitize_vec3(velocity)),
        };

        let existing_slot = self.entities[ent_idx].loop_src_index;
        let (slot_index, needs_setup) = if let Some(idx) = existing_slot {
            let sfx_changed = self.sources[idx].sfx_handle != Some(sfx);
            if sfx_changed {
                let al_src = self.sources[idx].al_source;
                self.al.source_stop(al_src);
                self.al.source_buffer(al_src, None);
                self.sources[idx].lifecycle = SrcLifecycle::ActiveStopped;
            }
            (idx, sfx_changed)
        } else {
            let Some(idx) = self.src_alloc(priority) else {
                return;
            };
            (idx, true)
        };

        if needs_setup {
            self.src_setup(
                slot_index,
                SrcSetupParams {
                    sfx,
                    priority,
                    entity_num: Some(entity_num),
                    channel: None,
                    spatial_mode,
                    now_ms,
                },
            );
        } else {
            self.sources[slot_index].priority = priority;
            self.sources[slot_index].last_used_time_ms = now_ms;
            self.sources[slot_index].spatial_mode = spatial_mode;
            self.sfx_entries[sfx.0].last_used_time_ms = now_ms;
        }

        let al_source = self.sources[slot_index].al_source;
        self.sources[slot_index].loop_mode = SrcLoopMode::Looping;
        self.sources[slot_index].origin = resolved_origin;
        self.sources[slot_index].velocity = resolved_velocity;

        self.entities[ent_idx].loop_src_index = Some(slot_index);
        self.entities[ent_idx].loop_frame_status = LoopFrameStatus::Refreshed;
        self.entities[ent_idx].loop_priority = priority;
        self.entities[ent_idx].loop_sfx = Some(sfx);

        let rolloff = match spatial_mode {
            SrcSpatialMode::HeadRelative => 0.0,
            SrcSpatialMode::World3D => self.config.rolloff_factor,
        };
        self.al.source_relative(al_source, spatial_mode);
        self.al.source_rolloff_factor(al_source, rolloff);
        self.al
            .source_position(al_source, q3_to_al_vec3(resolved_origin));
        self.al
            .source_velocity(al_source, q3_to_al_vec3(resolved_velocity));
        self.al.source_looping(al_source, SrcLoopMode::Looping);

        if !self.sources[slot_index].is_playing() {
            self.sources[slot_index].lifecycle = SrcLifecycle::Playing;
            self.al.source_play(al_source);
        }
    }

    fn update_streams(&mut self) {
        let stream_ids: Vec<usize> = self.streams.keys().copied().collect();
        let mut finished_streams = Vec::new();

        for stream_id in stream_ids {
            let Some((slot_index, al_source)) = self
                .streams
                .get(&stream_id)
                .map(|st| (st.slot_index, st.al_source))
            else {
                continue;
            };

            let processed = self.al.source_buffers_processed(al_source);
            if processed > 0 {
                let recycled = self.al.source_unqueue_buffers(al_source, processed);
                if let Some(st) = self.streams.get_mut(&stream_id) {
                    st.queued_count = st.queued_count.saturating_sub(recycled.len());
                    st.free_buffers.extend(recycled);
                }
            }

            let queued_count = self.streams.get(&stream_id).map_or(0, |st| st.queued_count);
            let state = self.al.source_state(al_source);
            if state == AlSourceState::Stopped {
                if queued_count == 0 {
                    finished_streams.push(stream_id);
                } else {
                    self.al.source_play(al_source);
                    self.sources[slot_index].lifecycle = SrcLifecycle::Playing;
                }
            }
        }

        for stream_id in finished_streams {
            self.stop_stream(stream_id);
        }
    }
}
