//! Pure Rust ioquake3 Protocol 71 `VoIP` voice chat subsystem
//! (`CL_CaptureVoip`, `CL_ParseVoip`, `CL_VoipParseTargets`, `SCR_DrawVoipMeter`).
//!
//! Provides:
//! - Optional SDL2 microphone capture (`SDL_OpenAudioDevice(NULL, 1, ...)`) at
//!   48,000 Hz 16-bit mono with safe graceful degradation when headless or when
//!   no capture device is attached.
//! - Pure-Rust 20 ms (`960`-sample) frame ring buffer, RMS power metering
//!   (`0.0..=1.0`), Voice Activity Detection (`cl_voipUseVAD` / `cl_voipVADThreshold`),
//!   and 4:1 IMA-ADPCM voice compression wrapped in Protocol 71 `CLC_VOIP_OPUS` /
//!   `SVC_VOIP_OPUS` frames.
//! - Per-sender receive streams with generation/sequence tracking, ignore/mute/gain
//!   controls, and direct playback into [`ClientAudio`].

use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::num::NonZeroU32;

use ioq3_server::sv_ccmds::MAX_CLIENTS;
use ioq3_server::sv_voip::{
    ClientVoipPacket, ServerVoipPacket, VOIP_DIRECT, VOIP_MAX_PACKET_BYTES, VOIP_SPATIAL,
    VOIP_TARGET_BYTES, is_voip_target, set_voip_target,
};

use crate::audio::ClientAudio;
use crate::console::ConsoleState;

/// Authentic ioquake3 `VoIP` audio sample rate in Hz (`48_000` Hz mono).
pub(crate) const VOIP_SAMPLE_RATE: u32 = 48_000;

/// Samples per 20 ms `VoIP` frame at 48 kHz (`VOIP_MAX_FRAME_SAMPLES = 20 * 48`).
pub(crate) const VOIP_FRAME_SAMPLES: usize = 960;

/// Maximum 20 ms frames bundled into a single `CLC_VOIP_OPUS` packet (`VOIP_MAX_PACKET_FRAMES = 3`).
pub(crate) const VOIP_MAX_PACKET_FRAMES: usize = 3;

/// Maximum samples per `CLC_VOIP_OPUS` packet (`60` ms = `2880` samples).
pub(crate) const VOIP_MAX_PACKET_SAMPLES: usize = VOIP_FRAME_SAMPLES * VOIP_MAX_PACKET_FRAMES;

/// Maximum buffered capture samples retained in [`VoipClient`]'s ring buffer (~240 ms).
const VOIP_CAPTURE_RING_CAPACITY: usize = VOIP_MAX_PACKET_SAMPLES * 4;

/// Maximum buffered decoded playback samples retained per sender (~240 ms).
const VOIP_DECODE_RING_CAPACITY: usize = VOIP_MAX_PACKET_SAMPLES * 4;

/// SDL2 audio subsystem init flag (`SDL_INIT_AUDIO`).
const SDL_INIT_AUDIO: u32 = 0x0000_0010;

/// Signed 16-bit little-endian PCM format (`AUDIO_S16LSB`).
const AUDIO_S16LSB: u16 = 0x8010;

/// Capture frequency as C `int` (`48_000` Hz).
const CAPTURE_FREQ: c_int = 48_000;

/// Capture channel count (`1` = mono).
const CAPTURE_CHANNELS: u8 = 1;

/// SDL capture period size in samples (`960` = 20 ms at 48 kHz).
const CAPTURE_PERIOD_SAMPLES: u16 = 960;

/// RFC 6716 Opus fullband 20 ms mono TOC byte prefix (`0xF8`).
const OPUS_FB_20MS_MONO_TOC: u8 = 0xF8;

/// Pure-Rust IMA-ADPCM payload marker byte following [`OPUS_FB_20MS_MONO_TOC`].
const PURE_RUST_ADPCM_TAG: u8 = 0xAD;

/// Header byte length of a pure-Rust IMA-ADPCM `VoIP` payload:
/// `[toc, tag, step_index, frames, pred_lo, pred_hi]`.
const ADPCM_HEADER_LEN: usize = 6;

/// Number of bars rendered in `SCR_DrawVoipMeter` (`VoIP: [**********]`).
pub(crate) const VOIP_METER_BARS: usize = 10;

/// Standard IMA-ADPCM step size table (89 entries).
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Standard IMA-ADPCM index adjustment table (16 entries).
const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// `SDL_AudioSpec` layout matching `SDL_audio.h` (64-bit / 32-bit C ABI).
#[repr(C)]
struct SdlAudioSpec {
    freq: c_int,
    format: u16,
    channels: u8,
    silence: u8,
    samples: u16,
    padding: u16,
    size: u32,
    callback: Option<unsafe extern "C" fn(*mut c_void, *mut u8, c_int)>,
    userdata: *mut c_void,
}

impl Default for SdlAudioSpec {
    fn default() -> Self {
        Self {
            freq: CAPTURE_FREQ,
            format: AUDIO_S16LSB,
            channels: CAPTURE_CHANNELS,
            silence: 0,
            samples: CAPTURE_PERIOD_SAMPLES,
            padding: 0,
            size: 0,
            callback: None,
            userdata: std::ptr::null_mut(),
        }
    }
}

#[link(name = "SDL2")]
unsafe extern "C" {
    fn SDL_InitSubSystem(flags: u32) -> c_int;
    fn SDL_QuitSubSystem(flags: u32);
    fn SDL_OpenAudioDevice(
        device: *const c_char,
        iscapture: c_int,
        desired: *const SdlAudioSpec,
        obtained: *mut SdlAudioSpec,
        allowed_changes: c_int,
    ) -> u32;
    fn SDL_CloseAudioDevice(dev: u32);
    fn SDL_PauseAudioDevice(dev: u32, pause_on: c_int);
    fn SDL_GetQueuedAudioSize(dev: u32) -> u32;
    fn SDL_DequeueAudio(dev: u32, data: *mut c_void, len: u32) -> u32;
    fn SDL_ClearQueuedAudio(dev: u32);
}

/// Capture device pause/run state for [`SdlCaptureDevice`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CaptureDeviceState {
    Paused,
    Capturing,
}

/// RAII wrapper around an optional SDL2 microphone capture device (`iscapture = 1`).
///
/// Degrades safely to `None` on headless systems or when no microphone is available.
#[derive(Debug)]
struct SdlCaptureDevice {
    id: NonZeroU32,
    state: CaptureDeviceState,
    raw_bytes: Vec<u8>,
}

impl SdlCaptureDevice {
    /// Attempt to open the default 48 kHz 16-bit mono SDL2 capture device.
    fn open_default() -> Option<Self> {
        // SAFETY: `SDL_InitSubSystem` is ref-counted in SDL2 and `SDL_INIT_AUDIO`
        // is a valid subsystem bitmask.
        let init_rc = unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) };
        if init_rc != 0 {
            return None;
        }

        let desired = SdlAudioSpec::default();
        let mut obtained = SdlAudioSpec::default();
        let desired_ptr = std::ptr::from_ref(&desired);
        let obtained_ptr = std::ptr::from_mut(&mut obtained);

        // SAFETY: `device` is NULL for the default capture device, `iscapture` is 1,
        // `desired_ptr` and `obtained_ptr` point to valid non-overlapping `SdlAudioSpec`
        // structs with `callback: None` (pull mode via `SDL_DequeueAudio`), and
        // `allowed_changes == 0` requests exact 48 kHz mono `AUDIO_S16LSB`.
        let raw_id =
            unsafe { SDL_OpenAudioDevice(std::ptr::null(), 1, desired_ptr, obtained_ptr, 0) };

        let Some(id) = NonZeroU32::new(raw_id) else {
            // SAFETY: Balances the successful `SDL_InitSubSystem(SDL_INIT_AUDIO)` above.
            unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
            return None;
        };

        let dev = Self {
            id,
            state: CaptureDeviceState::Paused,
            raw_bytes: Vec::with_capacity(VOIP_MAX_PACKET_SAMPLES * 2),
        };

        if obtained.format != AUDIO_S16LSB
            || obtained.channels != CAPTURE_CHANNELS
            || obtained.freq != CAPTURE_FREQ
        {
            // Dropping `dev` closes the device and balances `SDL_INIT_AUDIO`.
            return None;
        }

        Some(dev)
    }

    fn set_state(&mut self, next: CaptureDeviceState) {
        if self.state == next {
            return;
        }
        self.state = next;
        let pause_flag: c_int = match next {
            CaptureDeviceState::Paused => 1,
            CaptureDeviceState::Capturing => 0,
        };
        if next == CaptureDeviceState::Capturing {
            // SAFETY: `self.id` is an open non-callback capture device owned by `self`.
            unsafe { SDL_ClearQueuedAudio(self.id.get()) };
        }
        // SAFETY: `self.id` is an open capture device owned by `self`.
        unsafe { SDL_PauseAudioDevice(self.id.get(), pause_flag) };
        if next == CaptureDeviceState::Paused {
            // SAFETY: `self.id` is an open non-callback capture device owned by `self`.
            unsafe { SDL_ClearQueuedAudio(self.id.get()) };
        }
    }

    fn dequeue_samples(&mut self, out: &mut Vec<i16>) -> usize {
        if self.state != CaptureDeviceState::Capturing {
            return 0;
        }
        // SAFETY: `self.id` is an open non-callback capture device owned by `self`.
        let available_bytes = unsafe { SDL_GetQueuedAudioSize(self.id.get()) };
        let capped_bytes = usize::try_from(available_bytes).unwrap_or(0) & !1_usize;
        let max_bytes = VOIP_CAPTURE_RING_CAPACITY * 2;
        let to_read = capped_bytes.min(max_bytes);
        if to_read == 0 {
            return 0;
        }

        self.raw_bytes.resize(to_read, 0);
        let Ok(len_u32) = u32::try_from(to_read) else {
            return 0;
        };
        let ptr = self.raw_bytes.as_mut_ptr().cast::<c_void>();
        // SAFETY: `self.id` is a live capture device and `ptr` points to `len_u32`
        // writable bytes inside `self.raw_bytes`.
        let read_bytes = unsafe { SDL_DequeueAudio(self.id.get(), ptr, len_u32) };
        let valid_bytes = (usize::try_from(read_bytes).unwrap_or(0) & !1_usize).min(to_read);

        let mut samples_added = 0_usize;
        let (pairs, _) = self.raw_bytes[..valid_bytes].as_chunks::<2>();
        for &[lo, hi] in pairs {
            out.push(i16::from_le_bytes([lo, hi]));
            samples_added += 1;
        }
        samples_added
    }
}

impl Drop for SdlCaptureDevice {
    fn drop(&mut self) {
        // SAFETY: `self.id` is open; clear queued capture bytes before closing.
        unsafe { SDL_ClearQueuedAudio(self.id.get()) };
        // SAFETY: `self.id` was returned by `SDL_OpenAudioDevice` and is closed once.
        unsafe { SDL_CloseAudioDevice(self.id.get()) };
        // SAFETY: Balances `SDL_InitSubSystem(SDL_INIT_AUDIO)` from `open_default`.
        unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
    }
}

/// Client `VoIP` configuration mirroring ioquake3 `cl_voip*` cvars (`code/client/cl_main.c`).
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors ioquake3 cl_voip/cl_voipSend/cl_voipShowMeter/cl_voipUseVAD cvars"
)]
pub(crate) struct VoipConfig {
    /// Master client `VoIP` enable (`cl_voip`, default `true`).
    pub(crate) enabled: bool,
    /// Active microphone transmit state (`cl_voipSend`, toggled by `+voiprecord`/`-voiprecord`).
    pub(crate) send: bool,
    /// Show the `SCR_DrawVoipMeter` HUD bar while transmitting (`cl_voipShowMeter`, default `true`).
    pub(crate) show_meter: bool,
    /// Master game-audio gain while capturing (`cl_voipGainDuringCapture`, default `0.2`).
    pub(crate) gain_during_capture: f32,
    /// Microphone capture gain multiplier (`cl_voipCaptureMult`, default `2.0`).
    pub(crate) capture_mult: f32,
    /// Enable Voice Activity Detection (`cl_voipUseVAD`, default `false`).
    pub(crate) use_vad: bool,
    /// Normalized RMS power threshold (`0.0..=1.0`) for VAD transmission (`cl_voipVADThreshold`, default `0.25`).
    pub(crate) vad_threshold: f32,
    /// Target recipient specification (`cl_voipSendTarget`, default `"spatial"`).
    pub(crate) send_target: String,
}

impl Default for VoipConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            send: false,
            show_meter: true,
            gain_during_capture: 0.2,
            capture_mult: 2.0,
            use_vad: false,
            vad_threshold: 0.25,
            send_target: "spatial".to_owned(),
        }
    }
}

impl VoipConfig {
    /// Read a live [`VoipConfig`] snapshot from the client console cvar table.
    pub(crate) fn from_console(console: &ConsoleState) -> Self {
        let gain = console.cvar_float("cl_voipGainDuringCapture");
        let mult = console.cvar_float("cl_voipCaptureMult");
        let vad_thresh = console.cvar_float("cl_voipVADThreshold");
        Self {
            enabled: console.cvar_int("cl_voip") != 0,
            send: console.cvar_int("cl_voipSend") != 0,
            show_meter: console.cvar_int("cl_voipShowMeter") != 0,
            gain_during_capture: if gain.is_finite() {
                gain.clamp(0.0, 1.0)
            } else {
                0.2
            },
            capture_mult: if mult.is_finite() {
                mult.clamp(0.0, 10.0)
            } else {
                2.0
            },
            use_vad: console.cvar_int("cl_voipUseVAD") != 0,
            vad_threshold: if vad_thresh.is_finite() {
                vad_thresh.clamp(0.0, 1.0)
            } else {
                0.25
            },
            send_target: console.cvar_string("cl_voipSendTarget"),
        }
    }
}

/// Flush behavior when framing captured audio in [`VoipClient::capture_packet`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CaptureFlushMode {
    /// Wait for a full 3-frame (60 ms) packet if available, or emit 1..=3 frames when ready.
    Normal,
    /// Flush any single complete 20 ms (`960`-sample) frame immediately (used on capture end).
    Final,
}

/// Whether the client is playing back a demo (allows hearing local player's own recorded voice).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum VoipPlaybackContext {
    /// Live multiplayer match (ignore packets whose sender equals `local_client_num`).
    #[default]
    LiveMatch,
    /// Demo playback (allow packets from `local_client_num`).
    DemoPlayback,
}

/// Result of executing a local `/voip ...` console command (`CL_Voip_f`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VoipCommandFeedback {
    /// Human-readable message to print in the client console.
    pub(crate) message: String,
    /// Optional reliable client command string to forward to the server (`"voip ..."`).
    pub(crate) server_command: Option<String>,
}

/// Per-sender decoded `VoIP` stream state.
#[derive(Clone, Debug)]
struct SenderVoipStream {
    last_generation: u8,
    last_sequence: i32,
    has_received: bool,
    ignored: bool,
    gain: f32,
    pcm_queue: VecDeque<i16>,
    packets_received: u64,
}

impl Default for SenderVoipStream {
    fn default() -> Self {
        Self {
            last_generation: 0,
            last_sequence: 0,
            has_received: false,
            ignored: false,
            gain: 1.0,
            pcm_queue: VecDeque::new(),
            packets_received: 0,
        }
    }
}

impl SenderVoipStream {
    fn push_pcm(&mut self, samples: &[i16]) {
        for &s in samples {
            if self.pcm_queue.len() >= VOIP_DECODE_RING_CAPACITY {
                let _ = self.pcm_queue.pop_front();
            }
            self.pcm_queue.push_back(s);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum HardwareProbeState {
    #[default]
    NotProbed,
    Probed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ServerVoipSupport {
    #[default]
    Unsupported,
    Opus,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum MutePolicy {
    #[default]
    Unmuted,
    MuteAll,
}

/// Client-side `VoIP` capture, framing, metering, VAD, and per-sender decode engine.
#[derive(Debug)]
pub(crate) struct VoipClient {
    capture_device: Option<SdlCaptureDevice>,
    hardware_probe: HardwareProbeState,
    capture_ring: VecDeque<i16>,
    capture_scratch: Vec<i16>,
    capture_state: CaptureDeviceState,
    server_voip: ServerVoipSupport,
    local_client_num: Option<u16>,
    playback_context: VoipPlaybackContext,
    outgoing_generation: u8,
    outgoing_sequence: i32,
    outgoing_targets: [u8; VOIP_TARGET_BYTES],
    outgoing_flags: u8,
    power: f32,
    mute_policy: MutePolicy,
    senders: Vec<SenderVoipStream>,
}

impl Default for VoipClient {
    fn default() -> Self {
        Self::new_headless()
    }
}

impl VoipClient {
    /// Create a pure-software [`VoipClient`] without touching SDL2 capture hardware.
    ///
    /// Hardware capture is opened lazily on first live transmit via
    /// [`Self::sync_capture_state`] or [`Self::open_capture_device`], degrading cleanly
    /// when no microphone is available.
    pub(crate) fn new_headless() -> Self {
        Self {
            capture_device: None,
            hardware_probe: HardwareProbeState::NotProbed,
            capture_ring: VecDeque::with_capacity(VOIP_CAPTURE_RING_CAPACITY),
            capture_scratch: Vec::with_capacity(VOIP_MAX_PACKET_SAMPLES),
            capture_state: CaptureDeviceState::Paused,
            server_voip: ServerVoipSupport::Unsupported,
            local_client_num: None,
            playback_context: VoipPlaybackContext::LiveMatch,
            outgoing_generation: 1,
            outgoing_sequence: 0,
            outgoing_targets: [0_u8; VOIP_TARGET_BYTES],
            outgoing_flags: u8::try_from(VOIP_SPATIAL).unwrap_or(1),
            power: 0.0,
            mute_policy: MutePolicy::Unmuted,
            senders: vec![SenderVoipStream::default(); MAX_CLIENTS],
        }
    }

    /// Attempt to open the default SDL2 microphone capture device.
    ///
    /// Returns `true` if a live hardware capture device is open; returns `false`
    /// gracefully on headless systems or when no microphone is present.
    pub(crate) fn open_capture_device(&mut self) -> bool {
        if self.capture_device.is_some() {
            return true;
        }
        if self.hardware_probe == HardwareProbeState::Probed {
            return false;
        }
        self.hardware_probe = HardwareProbeState::Probed;
        self.capture_device = SdlCaptureDevice::open_default();
        self.capture_device.is_some()
    }

    /// Record whether the connected server advertised `sv_voipProtocol "opus"`.
    pub(crate) fn set_server_voip_protocol(&mut self, protocol: &str) {
        self.server_voip = if protocol.trim().eq_ignore_ascii_case("opus") {
            ServerVoipSupport::Opus
        } else {
            ServerVoipSupport::Unsupported
        };
    }

    /// Return `true` when the connected server supports Opus `VoIP`.
    pub(crate) const fn server_voip_enabled(&self) -> bool {
        matches!(self.server_voip, ServerVoipSupport::Opus)
    }

    /// Record the local client's server slot number (`clc.clientNum`).
    pub(crate) fn set_local_client_num(&mut self, client_num: Option<u16>) {
        self.local_client_num = client_num;
    }

    /// Update live vs demo playback context.
    pub(crate) fn set_playback_context(&mut self, context: VoipPlaybackContext) {
        self.playback_context = context;
    }

    /// Reset connection-scoped `VoIP` state on disconnect or map change.
    pub(crate) fn reset_session(&mut self) {
        self.stop_capture();
        self.server_voip = ServerVoipSupport::Unsupported;
        self.local_client_num = None;
        self.capture_ring.clear();
        self.power = 0.0;
        for sender in &mut self.senders {
            sender.has_received = false;
            sender.last_generation = 0;
            sender.last_sequence = 0;
            sender.pcm_queue.clear();
        }
    }

    /// Current talk-spurt generation counter (`1..=255`).
    #[cfg(test)]
    pub(crate) const fn outgoing_generation(&self) -> u8 {
        self.outgoing_generation
    }

    /// Current outgoing frame sequence counter within the active generation.
    #[cfg(test)]
    pub(crate) const fn outgoing_sequence(&self) -> i32 {
        self.outgoing_sequence
    }

    /// Return the meter power value for `SCR_DrawVoipMeter`, or `None` when hidden.
    ///
    /// Matches `SCR_DrawVoipMeter` (`code/client/cl_scrn.c`): shown only when
    /// `cl_voip != 0`, `cl_voipShowMeter != 0`, `cl_voipSend != 0`, server supports
    /// `VoIP`, and not playing a demo.
    pub(crate) fn hud_meter_power(&self, config: &VoipConfig) -> Option<f32> {
        if !config.enabled
            || !config.show_meter
            || !config.send
            || !self.server_voip_enabled()
            || self.playback_context == VoipPlaybackContext::DemoPlayback
        {
            return None;
        }
        Some(self.power.clamp(0.0, 1.0))
    }

    /// Push raw 48 kHz 16-bit mono PCM samples into the capture ring buffer.
    #[cfg(test)]
    pub(crate) fn push_capture_samples(&mut self, samples: &[i16]) {
        for &sample in samples {
            if self.capture_ring.len() >= VOIP_CAPTURE_RING_CAPACITY {
                let _ = self.capture_ring.pop_front();
            }
            self.capture_ring.push_back(sample);
        }
    }

    /// Start a new `VoIP` talk-spurt generation (`CL_VoipNewGeneration`).
    pub(crate) fn start_new_generation(&mut self) {
        self.outgoing_generation = self.outgoing_generation.wrapping_add(1);
        if self.outgoing_generation == 0 {
            self.outgoing_generation = 1;
        }
        self.outgoing_sequence = 0;
        self.power = 0.0;
    }

    /// Synchronize capture start/stop state and master audio ducking with `config`.
    ///
    /// Returns a final flushed [`ClientVoipPacket`] if capture just transitioned from
    /// active to stopped and at least one 20 ms frame remained in the ring buffer.
    pub(crate) fn sync_capture_state(
        &mut self,
        config: &VoipConfig,
        audio: &mut ClientAudio,
    ) -> Option<ClientVoipPacket> {
        let want_capture = config.enabled
            && (config.send || config.use_vad)
            && self.server_voip_enabled()
            && self.playback_context != VoipPlaybackContext::DemoPlayback
            && config.capture_mult > 0.0;

        if want_capture && self.capture_state == CaptureDeviceState::Paused {
            self.capture_state = CaptureDeviceState::Capturing;
            self.start_new_generation();
            let (targets, flags) = parse_send_target(&config.send_target);
            self.outgoing_targets = targets;
            self.outgoing_flags = flags;
            audio.set_voip_capture_gain(config.gain_during_capture);
            if let Some(dev) = self.capture_device.as_mut() {
                dev.set_state(CaptureDeviceState::Capturing);
            }
            return None;
        }

        if !want_capture && self.capture_state == CaptureDeviceState::Capturing {
            let final_pkt = self.capture_packet(config, CaptureFlushMode::Final);
            self.stop_capture();
            audio.set_voip_capture_gain(1.0);
            return final_pkt;
        }

        None
    }

    /// Pull newly recorded samples from the SDL2 capture device (if open and capturing)
    /// into the capture ring buffer.
    pub(crate) fn poll_hardware_capture(&mut self) -> usize {
        let Some(dev) = self.capture_device.as_mut() else {
            return 0;
        };
        self.capture_scratch.clear();
        let count = dev.dequeue_samples(&mut self.capture_scratch);
        if count == 0 {
            return 0;
        }
        for i in 0..self.capture_scratch.len() {
            if self.capture_ring.len() >= VOIP_CAPTURE_RING_CAPACITY {
                let _ = self.capture_ring.pop_front();
            }
            self.capture_ring.push_back(self.capture_scratch[i]);
        }
        count
    }

    /// Frame buffered capture samples into a Protocol 71 `CLC_VOIP_OPUS` packet
    /// (`CL_CaptureVoip` + `CL_WritePacket`).
    ///
    /// Computes normalized RMS power (`0.0..=1.0`), applies `cl_voipCaptureMult`,
    /// enforces `cl_voipUseVAD` / `cl_voipVADThreshold`, compresses 1..=3 frames
    /// (`960..=2880` samples) via pure-Rust IMA-ADPCM, and advances `outgoing_sequence`.
    pub(crate) fn capture_packet(
        &mut self,
        config: &VoipConfig,
        flush_mode: CaptureFlushMode,
    ) -> Option<ClientVoipPacket> {
        if !config.enabled || config.capture_mult <= 0.0 {
            return None;
        }
        if !config.send && !config.use_vad && flush_mode != CaptureFlushMode::Final {
            return None;
        }

        if self.capture_ring.len() < VOIP_FRAME_SAMPLES {
            return None;
        }

        let available = self.capture_ring.len().min(VOIP_MAX_PACKET_SAMPLES);
        let frame_count = (available / VOIP_FRAME_SAMPLES).clamp(1, VOIP_MAX_PACKET_FRAMES);
        let sample_count = frame_count * VOIP_FRAME_SAMPLES;

        let mut frame_pcm = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            if let Some(sample) = self.capture_ring.pop_front() {
                frame_pcm.push(sample);
            }
        }

        let power = compute_rms_power(&frame_pcm);
        self.power = power;

        if config.use_vad && power < config.vad_threshold {
            self.start_new_generation();
            return None;
        }

        apply_capture_gain(&mut frame_pcm, config.capture_mult);

        let (targets, flags) = parse_send_target(&config.send_target);
        self.outgoing_targets = targets;
        self.outgoing_flags = flags;
        if (i32::from(flags) & VOIP_SPATIAL) == 0 && !is_voip_target(&targets, -1) {
            return None;
        }

        let encoded = encode_voip_pcm(&frame_pcm, frame_count);
        let frames_u8 = u8::try_from(frame_count).unwrap_or(1);
        let sequence = self.outgoing_sequence;
        let generation = self.outgoing_generation;
        self.outgoing_sequence = self.outgoing_sequence.saturating_add(i32::from(frames_u8));

        Some(ClientVoipPacket {
            generation,
            sequence,
            frames: frames_u8,
            targets,
            flags,
            data: encoded,
        })
    }

    /// Decode an incoming Protocol 71 `SVC_VOIP_OPUS` packet into 48 kHz mono PCM
    /// (`CL_ParseVoip` in `code/client/cl_parse.c`).
    ///
    /// Enforces client mute/ignore/gain filtering, skips own voice during live matches,
    /// tracks per-sender generation & sequence numbers, appends decoded samples to the
    /// sender's playback queue, and returns the decoded PCM frame.
    pub(crate) fn receive_server_packet(
        &mut self,
        config: &VoipConfig,
        packet: &ServerVoipPacket,
    ) -> Vec<i16> {
        if !config.enabled || self.mute_policy == MutePolicy::MuteAll {
            return Vec::new();
        }
        let sender_idx = usize::from(packet.sender);
        if sender_idx >= MAX_CLIENTS {
            return Vec::new();
        }
        if self.playback_context == VoipPlaybackContext::LiveMatch
            && self.local_client_num == Some(packet.sender)
        {
            return Vec::new();
        }
        if packet.data.len() > VOIP_MAX_PACKET_BYTES || packet.frames == 0 {
            return Vec::new();
        }

        let Some(stream) = self.senders.get_mut(sender_idx) else {
            return Vec::new();
        };
        if stream.ignored || stream.gain <= 0.0 {
            return Vec::new();
        }

        let mut output = Vec::new();
        if stream.has_received && stream.last_generation == packet.generation {
            let seq_diff = packet.sequence.saturating_sub(stream.last_sequence);
            if seq_diff < 0 {
                // Out-of-order / duplicate old packet in same generation; drop cleanly.
                return Vec::new();
            }
            if seq_diff > 0 && seq_diff <= 3 {
                let lost_samples = usize::try_from(seq_diff).unwrap_or(0) * VOIP_FRAME_SAMPLES;
                output.resize(lost_samples, 0);
            }
        }

        let mut decoded = decode_voip_pcm(&packet.data, usize::from(packet.frames));
        if (stream.gain - 1.0).abs() > 0.001 {
            apply_capture_gain(&mut decoded, stream.gain);
        }
        output.extend_from_slice(&decoded);

        stream.has_received = true;
        stream.last_generation = packet.generation;
        stream.last_sequence = packet.sequence.saturating_add(i32::from(packet.frames));
        stream.packets_received = stream.packets_received.saturating_add(1);
        stream.push_pcm(&output);

        output
    }

    /// Decode an incoming `SVC_VOIP_OPUS` packet and queue its PCM directly into [`ClientAudio`].
    ///
    /// Returns the number of stereo frames pushed into the mixer.
    pub(crate) fn receive_and_play(
        &mut self,
        config: &VoipConfig,
        packet: &ServerVoipPacket,
        audio: &mut ClientAudio,
    ) -> usize {
        let pcm = self.receive_server_packet(config, packet);
        if pcm.is_empty() {
            return 0;
        }
        let gain = if (packet.flags & (VOIP_DIRECT | VOIP_SPATIAL)) != 0 {
            1.0
        } else {
            0.0
        };
        audio.push_voip_audio(&pcm, VOIP_SAMPLE_RATE, gain)
    }

    /// Drain decoded 48 kHz mono PCM buffered for `sender`.
    #[cfg(test)]
    pub(crate) fn drain_sender_pcm(&mut self, sender: usize) -> Vec<i16> {
        let Some(stream) = self.senders.get_mut(sender) else {
            return Vec::new();
        };
        stream.pcm_queue.drain(..).collect()
    }

    /// Execute a local `/voip ...` command (`CL_Voip_f` in `code/client/cl_main.c`).
    pub(crate) fn handle_voip_command(&mut self, args: &[&str]) -> VoipCommandFeedback {
        let Some(&subcmd) = args.first() else {
            return voip_usage_feedback();
        };
        match subcmd {
            "ignore" => self.set_sender_ignored(args.get(1).copied(), IgnoreAction::Ignore),
            "unignore" => self.set_sender_ignored(args.get(1).copied(), IgnoreAction::Unignore),
            "muteall" => {
                self.mute_policy = MutePolicy::MuteAll;
                VoipCommandFeedback {
                    message: "VoIP: muting all incoming voice\n".to_owned(),
                    server_command: Some("voip muteall".to_owned()),
                }
            }
            "unmuteall" => {
                self.mute_policy = MutePolicy::Unmuted;
                VoipCommandFeedback {
                    message: "VoIP: unmuting incoming voice\n".to_owned(),
                    server_command: Some("voip unmuteall".to_owned()),
                }
            }
            "gain" => self.set_sender_gain(args.get(1).copied(), args.get(2).copied()),
            _ => voip_usage_feedback(),
        }
    }

    fn set_sender_ignored(
        &mut self,
        id_arg: Option<&str>,
        action: IgnoreAction,
    ) -> VoipCommandFeedback {
        let Some(slot) = id_arg.and_then(parse_slot_id) else {
            return voip_usage_feedback();
        };
        let ignored = matches!(action, IgnoreAction::Ignore);
        if let Some(stream) = self.senders.get_mut(slot) {
            stream.ignored = ignored;
        }
        let verb = if ignored { "ignore" } else { "unignore" };
        let label = if ignored { "ignoring" } else { "unignoring" };
        VoipCommandFeedback {
            message: format!("VoIP: {label} player #{slot}\n"),
            server_command: Some(format!("voip {verb} {slot}")),
        }
    }

    fn set_sender_gain(
        &mut self,
        id_arg: Option<&str>,
        gain_arg: Option<&str>,
    ) -> VoipCommandFeedback {
        let Some(slot) = id_arg.and_then(parse_slot_id) else {
            return voip_usage_feedback();
        };
        let gain = gain_arg
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(1.0, |v| v.clamp(0.0, 4.0));
        if let Some(stream) = self.senders.get_mut(slot) {
            stream.gain = gain;
        }
        VoipCommandFeedback {
            message: format!("VoIP: player #{slot} gain now set to {gain:.2}\n"),
            server_command: None,
        }
    }

    fn stop_capture(&mut self) {
        self.capture_state = CaptureDeviceState::Paused;
        self.power = 0.0;
        self.capture_ring.clear();
        if let Some(dev) = self.capture_device.as_mut() {
            dev.set_state(CaptureDeviceState::Paused);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IgnoreAction {
    Ignore,
    Unignore,
}

fn voip_usage_feedback() -> VoipCommandFeedback {
    VoipCommandFeedback {
        message: "usage: voip [un]ignore <playerID#>\n       voip [un]muteall\n       voip gain <playerID#> [value]\n".to_owned(),
        server_command: None,
    }
}

fn parse_slot_id(raw: &str) -> Option<usize> {
    let first = raw.as_bytes().first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let parsed = raw.parse::<usize>().ok()?;
    (parsed < MAX_CLIENTS).then_some(parsed)
}

/// Parse `cl_voipSendTarget` into `(target_bitmask, voip_flags)` (`CL_VoipParseTargets`).
///
/// Supports `"all"`, `"spatial"`, and comma/space-separated client slot numbers (`0..64`).
pub(crate) fn parse_send_target(target_str: &str) -> ([u8; VOIP_TARGET_BYTES], u8) {
    let mut targets = [0_u8; VOIP_TARGET_BYTES];
    let mut flags = 0_u8;

    for token in target_str.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("all") {
            targets.fill(0xFF);
            return (targets, flags);
        }
        if trimmed.eq_ignore_ascii_case("spatial") {
            flags |= u8::try_from(VOIP_SPATIAL).unwrap_or(1);
            continue;
        }
        if let Some(slot) = parse_slot_id(trimmed) {
            set_voip_target(&mut targets, slot);
        }
    }

    (targets, flags)
}

/// Compute normalized RMS microphone power in `0.0..=1.0` for `samples`.
pub(crate) fn compute_rms_power(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0_f64;
    for &sample in samples {
        let normalized = f64::from(sample) / 32_768.0_f64;
        sum_sq += normalized * normalized;
    }
    let count_u32 = u32::try_from(samples.len()).unwrap_or(u32::MAX);
    let mean_sq = sum_sq / f64::from(count_u32);
    let rms = mean_sq.sqrt().clamp(0.0, 1.0);
    f64_to_f32_unit(rms)
}

/// Format the authentic `SCR_DrawVoipMeter` HUD bar string (`"VoIP: [***       ]"`).
pub(crate) fn format_voip_meter(power: f32) -> String {
    let clamped = if power.is_finite() {
        power.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = meter_bars_for_power(clamped);
    let mut bar = String::with_capacity(18);
    bar.push_str("VoIP: [");
    for idx in 0..VOIP_METER_BARS {
        bar.push(if idx < filled { '*' } else { ' ' });
    }
    bar.push(']');
    bar
}

fn meter_bars_for_power(power: f32) -> usize {
    let scaled = f64::from(power.clamp(0.0, 1.0)) * 10.0;
    let mut bars = 0_usize;
    for threshold in 1..=VOIP_METER_BARS {
        let t_u32 = u32::try_from(threshold).unwrap_or(10);
        if scaled >= f64::from(t_u32) {
            bars = threshold;
        }
    }
    bars
}

/// Compress 48 kHz 16-bit mono PCM frames into a compact pure-Rust IMA-ADPCM payload
/// framed with an Opus fullband 20 ms mono TOC byte (`0xF8`) + tag (`0xAD`).
///
/// Compresses 960 samples (`1920` bytes) to `486` bytes (~4:1), and 3 frames (`2880`
/// samples) to `1446` bytes — well within [`VOIP_MAX_PACKET_BYTES`] (`4000`).
pub(crate) fn encode_voip_pcm(samples: &[i16], frames: usize) -> Vec<u8> {
    let frames_clamped = frames.clamp(1, VOIP_MAX_PACKET_FRAMES);
    if samples.is_empty() {
        return vec![
            OPUS_FB_20MS_MONO_TOC,
            PURE_RUST_ADPCM_TAG,
            0,
            u8::try_from(frames_clamped).unwrap_or(1),
            0,
            0,
        ];
    }

    let initial_pred = samples[0];
    let mut predictor = i32::from(initial_pred);
    let mut step_index: usize = 0;

    let remaining = samples.len().saturating_sub(1);
    let nibble_bytes = remaining.div_ceil(2);
    let mut out = Vec::with_capacity(ADPCM_HEADER_LEN + nibble_bytes);
    out.push(OPUS_FB_20MS_MONO_TOC);
    out.push(PURE_RUST_ADPCM_TAG);
    out.push(u8::try_from(step_index).unwrap_or(0));
    out.push(u8::try_from(frames_clamped).unwrap_or(1));
    out.extend_from_slice(&initial_pred.to_le_bytes());

    let mut pending_low: Option<u8> = None;
    for &sample in &samples[1..] {
        let code = ima_encode_sample(i32::from(sample), &mut predictor, &mut step_index);
        if let Some(low) = pending_low.take() {
            out.push(low | (code << 4));
        } else {
            pending_low = Some(code);
        }
    }
    if let Some(low) = pending_low {
        out.push(low);
    }

    out
}

/// Decode a `VoIP` payload back into 48 kHz 16-bit mono PCM samples.
///
/// Decodes pure-Rust IMA-ADPCM payloads lossily with high SNR; if an external packet
/// without the pure-Rust ADPCM header arrives, returns comfort silence matching
/// `frames * VOIP_FRAME_SAMPLES` without panicking.
pub(crate) fn decode_voip_pcm(payload: &[u8], frames: usize) -> Vec<i16> {
    let frames_clamped = frames.clamp(1, VOIP_MAX_PACKET_FRAMES);
    let target_samples = frames_clamped * VOIP_FRAME_SAMPLES;

    if payload.len() < ADPCM_HEADER_LEN
        || payload[0] != OPUS_FB_20MS_MONO_TOC
        || payload[1] != PURE_RUST_ADPCM_TAG
    {
        return vec![0_i16; target_samples];
    }

    let mut step_index = usize::from(payload[2]).min(IMA_STEP_TABLE.len() - 1);
    let declared_frames = usize::from(payload[3]).clamp(1, VOIP_MAX_PACKET_FRAMES);
    let total_samples = declared_frames * VOIP_FRAME_SAMPLES;
    let initial_pred = i16::from_le_bytes([payload[4], payload[5]]);
    let mut predictor = i32::from(initial_pred);

    let mut pcm = Vec::with_capacity(total_samples);
    pcm.push(initial_pred);

    for &packed in &payload[ADPCM_HEADER_LEN..] {
        if pcm.len() >= total_samples {
            break;
        }
        let low = packed & 0x0F;
        pcm.push(ima_decode_nibble(low, &mut predictor, &mut step_index));

        if pcm.len() >= total_samples {
            break;
        }
        let high = (packed >> 4) & 0x0F;
        pcm.push(ima_decode_nibble(high, &mut predictor, &mut step_index));
    }

    if pcm.len() < total_samples {
        pcm.resize(total_samples, 0);
    }
    pcm
}

fn ima_encode_sample(sample: i32, predictor: &mut i32, step_index: &mut usize) -> u8 {
    let step = IMA_STEP_TABLE[*step_index];
    let diff = sample - *predictor;
    let mut code: u8 = if diff < 0 { 8 } else { 0 };
    let mut abs_diff = diff.unsigned_abs();
    let step_u32 = u32::try_from(step).unwrap_or(7);

    let mut delta = step >> 3;
    if abs_diff >= step_u32 {
        code |= 4;
        abs_diff -= step_u32;
        delta += step;
    }
    let half_step = step_u32 >> 1;
    if abs_diff >= half_step {
        code |= 2;
        abs_diff -= half_step;
        delta += step >> 1;
    }
    let quarter_step = step_u32 >> 2;
    if abs_diff >= quarter_step {
        code |= 1;
        delta += step >> 2;
    }

    if (code & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(i32::from(i16::MIN), i32::from(i16::MAX));

    let next_idx = i32::try_from(*step_index)
        .unwrap_or(0)
        .saturating_add(IMA_INDEX_TABLE[usize::from(code)])
        .clamp(0, 88);
    *step_index = usize::try_from(next_idx).unwrap_or(0);
    code
}

fn ima_decode_nibble(code: u8, predictor: &mut i32, step_index: &mut usize) -> i16 {
    let nibble = usize::from(code & 0x0F);
    let step = IMA_STEP_TABLE[*step_index];
    let mut delta = step >> 3;
    if (nibble & 4) != 0 {
        delta += step;
    }
    if (nibble & 2) != 0 {
        delta += step >> 1;
    }
    if (nibble & 1) != 0 {
        delta += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(i32::from(i16::MIN), i32::from(i16::MAX));

    let next_idx = i32::try_from(*step_index)
        .unwrap_or(0)
        .saturating_add(IMA_INDEX_TABLE[nibble])
        .clamp(0, 88);
    *step_index = usize::try_from(next_idx).unwrap_or(0);

    i16::try_from(*predictor).unwrap_or(0)
}

fn apply_capture_gain(samples: &mut [i16], mult: f32) {
    if !mult.is_finite() || (mult - 1.0).abs() < 0.0001 {
        return;
    }
    let clamped = mult.clamp(0.0, 10.0);
    let q12 = f64_to_i32_trunc(f64::from(clamped) * 4096.0);
    for sample in samples {
        let scaled = (i64::from(*sample) * i64::from(q12)) >> 12;
        *sample =
            i16::try_from(scaled.clamp(i64::from(i16::MIN), i64::from(i16::MAX))).unwrap_or(0);
    }
}

fn f64_to_i32_trunc(v: f64) -> i32 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let biased_exp = (bits >> 52) & 0x7FF;
    if biased_exp < 1023 {
        return 0;
    }
    let exp = biased_exp - 1023;
    if exp >= 31 {
        return i32::MAX;
    }
    let mantissa = (bits & ((1_u64 << 52) - 1)) | (1_u64 << 52);
    let shift = 52 - exp;
    i32::try_from(mantissa >> shift).unwrap_or(i32::MAX)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "converting unit-clamped f64 RMS power in 0.0..=1.0 to f32"
)]
fn f64_to_f32_unit(v: f64) -> f32 {
    v.clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use ioq3_qcommon::msg::Msg;
    use ioq3_qcommon::net::MAX_MSGLEN;
    use ioq3_server::sv_voip::{
        CLC_VOIP_OPUS, ClientVoipCapability, SVC_VOIP_OPUS, ServerVoip, VOIP_DIRECT, VOIP_SPATIAL,
        VoipMode,
    };

    use super::*;

    fn generate_sine_pcm(freq_hz: f64, amplitude: f64, sample_count: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(sample_count);
        for idx in 0..sample_count {
            let idx_u32 = u32::try_from(idx).expect("sample index fits u32");
            let phase = TAU * freq_hz * f64::from(idx_u32) / f64::from(VOIP_SAMPLE_RATE);
            let scaled = phase.sin() * amplitude;
            let quantized = if scaled >= 0.0 {
                f64_to_i32_trunc(scaled + 0.5)
            } else {
                -f64_to_i32_trunc(-scaled + 0.5)
            };
            let clamped = quantized.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            out.push(i16::try_from(clamped).expect("clamped i16"));
        }
        out
    }

    #[test]
    fn voip_capture_framing_produces_20ms_packets_and_advances_sequence() {
        let mut client = VoipClient::new_headless();
        client.set_server_voip_protocol("opus");
        let cfg = VoipConfig {
            enabled: true,
            send: true,
            capture_mult: 1.0,
            send_target: "all".to_owned(),
            ..VoipConfig::default()
        };

        // Fewer than 1 frame (960 samples) must wait.
        client.push_capture_samples(&vec![1000_i16; VOIP_FRAME_SAMPLES - 1]);
        assert!(
            client
                .capture_packet(&cfg, CaptureFlushMode::Normal)
                .is_none(),
            "incomplete 20ms frame must not emit a packet"
        );

        // Completing the first 960-sample frame emits a 1-frame packet.
        client.push_capture_samples(&[1000_i16]);
        let pkt1 = client
            .capture_packet(&cfg, CaptureFlushMode::Normal)
            .expect("960 buffered samples must emit 1-frame CLC_VOIP_OPUS packet");
        assert_eq!(pkt1.frames, 1, "expected 1 frame (20ms)");
        assert_eq!(pkt1.sequence, 0, "first packet starts at sequence 0");
        assert_eq!(pkt1.generation, 1, "initial generation must be 1");
        assert!(
            pkt1.data.len() < 600,
            "ADPCM 20ms frame should compress well below raw 1920 bytes, got {}",
            pkt1.data.len()
        );
        assert_eq!(
            client.outgoing_sequence(),
            1,
            "sequence must advance by frame count"
        );

        // Pushing 3 full frames (2880 samples = 60ms) emits a 3-frame packet.
        let tone = generate_sine_pcm(440.0, 14_000.0, VOIP_MAX_PACKET_SAMPLES);
        client.push_capture_samples(&tone);
        let pkt2 = client
            .capture_packet(&cfg, CaptureFlushMode::Normal)
            .expect("2880 buffered samples must emit 3-frame packet");
        assert_eq!(pkt2.frames, 3, "expected 3 frames (60ms)");
        assert_eq!(pkt2.sequence, 1, "second packet starts at sequence 1");
        assert_eq!(
            client.outgoing_sequence(),
            4,
            "sequence must advance from 1 to 4 after 3 frames"
        );
    }

    #[test]
    fn voip_rms_meter_and_vad_threshold_gating() {
        let quiet = vec![200_i16; VOIP_FRAME_SAMPLES];
        let loud = generate_sine_pcm(660.0, 20_000.0, VOIP_FRAME_SAMPLES);

        let quiet_rms = compute_rms_power(&quiet);
        let loud_rms = compute_rms_power(&loud);
        assert!(
            quiet_rms < 0.05,
            "quiet signal RMS should be near zero, got {quiet_rms}"
        );
        assert!(
            loud_rms > 0.35 && loud_rms <= 1.0,
            "loud sine wave RMS should be in 0.35..=1.0, got {loud_rms}"
        );

        let mut client = VoipClient::new_headless();
        client.set_server_voip_protocol("opus");
        let vad_cfg = VoipConfig {
            enabled: true,
            send: true,
            show_meter: true,
            capture_mult: 1.0,
            use_vad: true,
            vad_threshold: 0.25,
            send_target: "spatial".to_owned(),
            ..VoipConfig::default()
        };

        // Below VAD threshold: packet suppressed and generation bumped.
        let gen_before = client.outgoing_generation();
        client.push_capture_samples(&quiet);
        let suppressed = client.capture_packet(&vad_cfg, CaptureFlushMode::Normal);
        assert!(
            suppressed.is_none(),
            "VAD must suppress packets below cl_voipVADThreshold"
        );
        assert_eq!(
            client.outgoing_generation(),
            gen_before.wrapping_add(1),
            "VAD silence must advance outgoing generation"
        );

        // Above VAD threshold: packet transmitted and meter displays bars.
        client.push_capture_samples(&loud);
        let transmitted = client
            .capture_packet(&vad_cfg, CaptureFlushMode::Normal)
            .expect("VAD must transmit packets above cl_voipVADThreshold");
        assert_eq!(transmitted.frames, 1, "transmitted VAD frame count");
        let meter = client
            .hud_meter_power(&vad_cfg)
            .expect("HUD meter should be visible while transmitting");
        assert!(
            meter >= 0.35,
            "HUD meter power must reflect loud capture signal, got {meter}"
        );
        let formatted = format_voip_meter(meter);
        assert!(
            formatted.starts_with("VoIP: [***") && formatted.ends_with(']'),
            "SCR_DrawVoipMeter bar must contain asterisks for loud voice, got {formatted:?}"
        );
    }

    #[test]
    fn voip_roundtrip_client_encode_server_route_client_decode_to_audible_pcm() {
        // 1. Sender (slot 0) captures a 440 Hz tone and encodes a Protocol 71 CLC_VOIP_OPUS packet.
        let mut sender = VoipClient::new_headless();
        sender.set_server_voip_protocol("opus");
        sender.set_local_client_num(Some(0));

        let sender_cfg = VoipConfig {
            enabled: true,
            send: true,
            capture_mult: 1.0,
            send_target: "spatial, 1".to_owned(),
            ..VoipConfig::default()
        };

        let source_pcm = generate_sine_pcm(440.0, 18_000.0, VOIP_FRAME_SAMPLES * 2);
        sender.push_capture_samples(&source_pcm);
        let clc_packet = sender
            .capture_packet(&sender_cfg, CaptureFlushMode::Normal)
            .expect("sender must emit 2-frame CLC_VOIP_OPUS packet");
        assert_eq!(clc_packet.frames, 2, "expected 2 frames (40ms)");

        // 2. Serialize over the authentic Protocol 71 bitstream (`CLC_VOIP_OPUS`).
        let mut c2s_msg = Msg::new(MAX_MSGLEN);
        c2s_msg.bitstream();
        clc_packet.write_to_msg(&mut c2s_msg);

        let c2s_len = usize::try_from(c2s_msg.cursize()).expect("c2s size");
        let mut c2s_reader = Msg::from_bytes(&c2s_msg.data()[..c2s_len]);
        c2s_reader.begin_reading();
        assert_eq!(
            c2s_reader.read_byte(),
            CLC_VOIP_OPUS,
            "wire opcode must be CLC_VOIP_OPUS (7)"
        );
        let server_in = ClientVoipPacket::read_body_from_msg(&mut c2s_reader)
            .expect("server must decode CLC_VOIP_OPUS");

        // 3. Route through `ServerVoip` from slot 0 to active Opus listener in slot 1.
        let mut server_voip = ServerVoip::new(4, VoipMode::Enabled);
        server_voip.set_client_capability(0, ClientVoipCapability::Opus);
        server_voip.set_client_capability(1, ClientVoipCapability::Opus);
        let routed = server_voip.route_client_packet(0, &server_in, &[true, true, false, false]);
        assert_eq!(routed, 1, "ServerVoip must route packet to listener slot 1");

        // 4. Write queued `SVC_VOIP_OPUS` into server snapshot message and parse on listener.
        let mut s2c_msg = Msg::new(MAX_MSGLEN);
        s2c_msg.bitstream();
        let written = server_voip.write_queued_to_msg(1, &mut s2c_msg);
        assert_eq!(written, 1, "ServerVoip must write 1 SVC_VOIP_OPUS packet");

        let s2c_len = usize::try_from(s2c_msg.cursize()).expect("s2c size");
        let mut s2c_reader = Msg::from_bytes(&s2c_msg.data()[..s2c_len]);
        s2c_reader.begin_reading();
        assert_eq!(
            s2c_reader.read_byte(),
            SVC_VOIP_OPUS,
            "wire opcode must be SVC_VOIP_OPUS (10)"
        );
        let svc_packet = ServerVoipPacket::read_body_from_msg(&mut s2c_reader)
            .expect("listener must decode SVC_VOIP_OPUS");
        assert_eq!(svc_packet.sender, 0, "sender must be slot 0");
        assert_eq!(
            svc_packet.flags,
            VOIP_SPATIAL | VOIP_DIRECT,
            "flags must include both VOIP_SPATIAL and VOIP_DIRECT"
        );

        // 5. Decode on receiver (slot 1) into audible PCM and verify ClientAudio playback mixing!
        let mut receiver = VoipClient::new_headless();
        receiver.set_server_voip_protocol("opus");
        receiver.set_local_client_num(Some(1));
        let recv_cfg = VoipConfig::default();

        let mut audio = ClientAudio::open_headless(None);
        audio.set_volume(1.0);
        let pushed_frames = receiver.receive_and_play(&recv_cfg, &svc_packet, &mut audio);
        assert!(
            pushed_frames > 0,
            "decoded VoIP PCM must push non-zero resampled frames into ClientAudio"
        );

        let decoded_pcm = receiver.drain_sender_pcm(0);
        assert_eq!(
            decoded_pcm.len(),
            source_pcm.len(),
            "decoded PCM length must match 2 frames (1920 samples)"
        );

        let decoded_rms = compute_rms_power(&decoded_pcm);
        assert!(
            decoded_rms > 0.30,
            "decoded VoIP audio must be clearly audible, got RMS {decoded_rms}"
        );

        assert_waveform_correlation(&source_pcm, &decoded_pcm, 0.95);

        // Verify ClientAudio actually mixes audible non-zero output samples.
        audio.update(
            [0.0; 3],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            0.04,
        );
        let peak_mixed = audio
            .last_mixed_pcm()
            .iter()
            .map(|&s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(
            peak_mixed > 1000,
            "ClientAudio mixed output must contain audible VoIP voice signal, peak={peak_mixed}"
        );
    }

    fn assert_waveform_correlation(source_pcm: &[i16], decoded_pcm: &[i16], min_corr: f64) {
        let mut dot = 0.0_f64;
        let mut norm_src = 0.0_f64;
        let mut norm_dec = 0.0_f64;
        for (&s, &d) in source_pcm.iter().zip(decoded_pcm.iter()) {
            let sf = f64::from(s);
            let df = f64::from(d);
            dot += sf * df;
            norm_src += sf * sf;
            norm_dec += df * df;
        }
        let corr = dot / (norm_src.sqrt() * norm_dec.sqrt());
        assert!(
            corr > min_corr,
            "decoded tone must correlate with source PCM above {min_corr:.2} (corr={corr:.4})"
        );
    }

    #[test]
    fn voip_target_parsing_and_local_mute_commands() {
        let (all_mask, all_flags) = parse_send_target("all");
        assert_eq!(
            all_mask, [0xFF; VOIP_TARGET_BYTES],
            "all sets every client bit"
        );
        assert_eq!(all_flags, 0, "all alone does not set spatial flag");

        let (mixed_mask, mixed_flags) = parse_send_target("spatial, 2, 11");
        assert_eq!(
            i32::from(mixed_flags),
            VOIP_SPATIAL,
            "spatial sets VOIP_SPATIAL flag"
        );
        assert!(is_voip_target(&mixed_mask, 2), "slot 2 must be targeted");
        assert!(is_voip_target(&mixed_mask, 11), "slot 11 must be targeted");
        assert!(
            !is_voip_target(&mixed_mask, 3),
            "slot 3 must not be targeted"
        );

        let mut client = VoipClient::new_headless();
        let fb = client.handle_voip_command(&["ignore", "2"]);
        assert_eq!(
            fb.server_command.as_deref(),
            Some("voip ignore 2"),
            "ignore command must emit server reliable command"
        );

        let pkt = ServerVoipPacket {
            sender: 2,
            generation: 1,
            sequence: 0,
            frames: 1,
            flags: VOIP_DIRECT,
            data: encode_voip_pcm(&generate_sine_pcm(500.0, 12_000.0, VOIP_FRAME_SAMPLES), 1),
        };
        let cfg = VoipConfig::default();
        assert!(
            client.receive_server_packet(&cfg, &pkt).is_empty(),
            "ignored sender must produce zero decoded PCM"
        );

        let _ = client.handle_voip_command(&["unignore", "2"]);
        assert_eq!(
            client.receive_server_packet(&cfg, &pkt).len(),
            VOIP_FRAME_SAMPLES,
            "unignored sender must decode full 960-sample frame"
        );
    }
}
