//! SDL2 audio output host driving `ioq3_sound::dma::SoundSystem` via `SDL_QueueAudio`.
//!
//! Using SDL2's push-based queue API avoids cross-thread raw audio callbacks while
//! maintaining ~30–60 ms of buffered 22,050 Hz 16-bit stereo PCM output. When SDL2
//! audio initialization or device opening fails (for example in headless CI or
//! environments without an audio daemon), [`ClientAudio::open`] falls back cleanly
//! to a silent software-only mixer without returning an error.

use std::ffi::{c_char, c_int, c_void};
use std::num::NonZeroU32;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::dma::{
    DEFAULT_SAMPLE_RATE, DEFAULT_SFX_HANDLE, ENTITYNUM_WORLD, SfxHandle, SoundChannelKind,
    SoundSystem, WaterState,
};

/// SDL2 audio subsystem init flag (`SDL_INIT_AUDIO` in `SDL.h`).
const SDL_INIT_AUDIO: u32 = 0x0000_0010;

/// Signed 16-bit little-endian PCM format (`AUDIO_S16LSB` in `SDL_audio.h`).
const AUDIO_S16LSB: u16 = 0x8010;

/// Output sample rate in Hz (`22050` Hz, matching Q3A DMA mixing).
const OUTPUT_SAMPLE_RATE: u32 = DEFAULT_SAMPLE_RATE;

/// Output sample rate as C `int` for [`SdlAudioSpec::freq`].
const OUTPUT_FREQ: c_int = 22_050;

/// Stereo channel count (`2` = left + right).
const OUTPUT_CHANNELS: u8 = 2;

/// SDL audio device period size in stereo sample frames (`512` frames ≈ 23.2 ms).
const OUTPUT_SAMPLES: u16 = 512;

/// Bytes per interleaved stereo `i16` sample frame (`2 channels * 2 bytes`).
const BYTES_PER_FRAME: u32 = 4;

/// Low-water latency target in milliseconds (`30` ms).
const MIN_BUFFER_MS: u32 = 30;

/// Nominal queued audio latency target in milliseconds (`55` ms).
///
/// Sized above two 512-frame SDL periods (~46.4 ms) so draining a period keeps
/// remaining buffered audio above 30 ms while topping up stays strictly under 60 ms.
const TARGET_BUFFER_MS: u32 = 55;

/// High-water latency cap in milliseconds (`60` ms) to prevent queue bloat.
const MAX_BUFFER_MS: u32 = 60;

/// Minimum refill chunk when already above `MIN_BUFFER_MS` to avoid tiny queue writes.
const MIN_REFILL_FRAMES: usize = 64;

/// Upper bound on headless step duration per `update` call (`0.25` s).
const MAX_STEP_SECONDS: f32 = 0.25;

/// Listener entity index passed to [`SoundSystem::respatialize`].
const LISTENER_ENTITY_NUM: i32 = 0;

/// Number of Quake III Arena weapon fire sound slots (`0..9`).
pub(crate) const WEAPON_SOUND_COUNT: usize = 9;

/// Pre-registered Q3A weapon fire `.wav` asset paths indexed by weapon slot `0..9`.
pub(crate) const WEAPON_FIRE_SOUND_PATHS: [&str; WEAPON_SOUND_COUNT] = [
    "sound/weapons/melee/fstrun.wav",
    "sound/weapons/machinegun/machgf1b.wav",
    "sound/weapons/shotgun/sshotf1b.wav",
    "sound/weapons/grenade/grenlf1a.wav",
    "sound/weapons/rocket/rocklf1a.wav",
    "sound/weapons/railgun/railgf1a.wav",
    "sound/weapons/lightning/lg_hum.wav",
    "sound/weapons/plasma/hyprbf1a.wav",
    "sound/weapons/bfg/bfg_fire.wav",
];

/// Explosion `.wav` asset path.
pub(crate) const EXPLOSION_SOUND_PATH: &str = "sound/weapons/rocket/rocklx1a.wav";
/// Jump pad launch `.wav` asset path.
pub(crate) const JUMPPAD_SOUND_PATH: &str = "sound/world/jumppad.wav";
/// Teleporter arrival `.wav` asset path.
pub(crate) const TELEPORT_SOUND_PATH: &str = "sound/world/telein.wav";
/// Health item pickup `.wav` asset path.
pub(crate) const PICKUP_HEALTH_SOUND_PATH: &str = "sound/items/s_health.wav";
/// Weapon item pickup `.wav` asset path.
pub(crate) const PICKUP_WEAPON_SOUND_PATH: &str = "sound/misc/w_pkup.wav";
/// Ammo item pickup `.wav` asset path.
pub(crate) const PICKUP_AMMO_SOUND_PATH: &str = "sound/misc/am_pkup.wav";
/// Armor item pickup `.wav` asset path.
pub(crate) const PICKUP_ARMOR_SOUND_PATH: &str = "sound/misc/ar1_pkup.wav";
/// UI menu hover/move `.wav` asset path.
pub(crate) const MENU1_SOUND_PATH: &str = "sound/misc/menu1.wav";
/// UI menu select/confirm `.wav` asset path.
pub(crate) const MENU2_SOUND_PATH: &str = "sound/misc/menu2.wav";
/// UI menu back/cancel `.wav` asset path.
pub(crate) const MENU3_SOUND_PATH: &str = "sound/misc/menu3.wav";

/// Function pointer type matching `SDL_AudioCallback` in `SDL_audio.h`.
type SdlAudioCallback = unsafe extern "C" fn(userdata: *mut c_void, stream: *mut u8, len: c_int);

/// ABI-compatible layout for C `SDL_AudioSpec` (`SDL_audio.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct SdlAudioSpec {
    pub(crate) freq: c_int,
    pub(crate) format: u16,
    pub(crate) channels: u8,
    pub(crate) silence: u8,
    pub(crate) samples: u16,
    pub(crate) padding: u16,
    pub(crate) size: u32,
    pub(crate) callback: Option<SdlAudioCallback>,
    pub(crate) userdata: *mut c_void,
}

impl Default for SdlAudioSpec {
    fn default() -> Self {
        Self {
            freq: OUTPUT_FREQ,
            format: AUDIO_S16LSB,
            channels: OUTPUT_CHANNELS,
            silence: 0,
            samples: OUTPUT_SAMPLES,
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
    fn SDL_QueueAudio(dev: u32, data: *const c_void, len: u32) -> c_int;
    fn SDL_GetQueuedAudioSize(dev: u32) -> u32;
    fn SDL_ClearQueuedAudio(dev: u32);
}

/// RAII handle owning an open SDL2 playback device and its `SDL_INIT_AUDIO` refcount.
#[derive(Debug)]
struct SdlAudioDevice {
    id: NonZeroU32,
    sample_rate: u32,
}

impl SdlAudioDevice {
    /// Attempt to initialize SDL2 audio and open the default stereo playback device.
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

        // SAFETY: `device` is NULL for the default playback device, `iscapture` is 0,
        // `desired_ptr` and `obtained_ptr` point to valid non-overlapping `SdlAudioSpec`
        // instances with `callback: None` (queue mode), and `allowed_changes == 0`
        // instructs SDL2 to match the requested format exactly.
        let raw_id =
            unsafe { SDL_OpenAudioDevice(std::ptr::null(), 0, desired_ptr, obtained_ptr, 0) };

        let Some(id) = NonZeroU32::new(raw_id) else {
            // SAFETY: Balances the successful `SDL_InitSubSystem(SDL_INIT_AUDIO)`
            // call above because no audio device was opened.
            unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
            return None;
        };

        let sample_rate = u32::try_from(obtained.freq)
            .ok()
            .filter(|&rate| rate > 0)
            .unwrap_or(OUTPUT_SAMPLE_RATE);

        let device = Self { id, sample_rate };

        if obtained.format != AUDIO_S16LSB || obtained.channels != OUTPUT_CHANNELS {
            // Dropping `device` closes the SDL device and balances `SDL_INIT_AUDIO`.
            return None;
        }

        // SAFETY: `device.id` is an open playback device owned by `device`;
        // `0` unpauses playback so queued audio drains to hardware.
        unsafe { SDL_PauseAudioDevice(device.id.get(), 0) };

        Some(device)
    }

    fn queued_bytes(&self) -> u32 {
        // SAFETY: `self.id` is a live, non-callback SDL audio device owned by `self`.
        unsafe { SDL_GetQueuedAudioSize(self.id.get()) }
    }

    fn queue_bytes(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let Ok(len) = u32::try_from(bytes.len()) else {
            return;
        };
        let data = bytes.as_ptr().cast::<c_void>();
        // SAFETY: `self.id` is a live, non-callback playback device and `data`
        // points to `len` readable bytes that SDL2 copies before returning.
        let _ = unsafe { SDL_QueueAudio(self.id.get(), data, len) };
    }

    fn clear_queued(&self) {
        // SAFETY: `self.id` is a live, non-callback SDL audio device owned by `self`.
        unsafe { SDL_ClearQueuedAudio(self.id.get()) };
    }
}

impl Drop for SdlAudioDevice {
    fn drop(&mut self) {
        // SAFETY: `self.id` is still open; clearing queued samples prevents
        // shutdown stalls waiting for stale audio to drain.
        unsafe { SDL_ClearQueuedAudio(self.id.get()) };
        // SAFETY: `self.id` was returned by `SDL_OpenAudioDevice` and is closed
        // exactly once here.
        unsafe { SDL_CloseAudioDevice(self.id.get()) };
        // SAFETY: Balances the paired `SDL_InitSubSystem(SDL_INIT_AUDIO)` call
        // acquired in `SdlAudioDevice::open_default`.
        unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
    }
}

/// Pre-registered Quake III Arena sound effect handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SoundEffects {
    pub(crate) weapon_fire: [SfxHandle; WEAPON_SOUND_COUNT],
    pub(crate) explosion: SfxHandle,
    pub(crate) jumppad: SfxHandle,
    pub(crate) teleport: SfxHandle,
    pub(crate) pickup_health: SfxHandle,
    pub(crate) pickup_weapon: SfxHandle,
    pub(crate) pickup_ammo: SfxHandle,
    pub(crate) pickup_armor: SfxHandle,
    pub(crate) menu1: SfxHandle,
    pub(crate) menu2: SfxHandle,
    pub(crate) menu3: SfxHandle,
}

impl Default for SoundEffects {
    fn default() -> Self {
        Self {
            weapon_fire: [DEFAULT_SFX_HANDLE; WEAPON_SOUND_COUNT],
            explosion: DEFAULT_SFX_HANDLE,
            jumppad: DEFAULT_SFX_HANDLE,
            teleport: DEFAULT_SFX_HANDLE,
            pickup_health: DEFAULT_SFX_HANDLE,
            pickup_weapon: DEFAULT_SFX_HANDLE,
            pickup_ammo: DEFAULT_SFX_HANDLE,
            pickup_armor: DEFAULT_SFX_HANDLE,
            menu1: DEFAULT_SFX_HANDLE,
            menu2: DEFAULT_SFX_HANDLE,
            menu3: DEFAULT_SFX_HANDLE,
        }
    }
}

impl SoundEffects {
    fn load_from_paks(sound: &mut SoundSystem, paks: &PakSet) -> Self {
        let mut weapon_fire = [DEFAULT_SFX_HANDLE; WEAPON_SOUND_COUNT];
        for (slot, path) in weapon_fire.iter_mut().zip(WEAPON_FIRE_SOUND_PATHS) {
            *slot = register_from_pak(sound, paks, path);
        }

        Self {
            weapon_fire,
            explosion: register_from_pak(sound, paks, EXPLOSION_SOUND_PATH),
            jumppad: register_from_pak(sound, paks, JUMPPAD_SOUND_PATH),
            teleport: register_from_pak(sound, paks, TELEPORT_SOUND_PATH),
            pickup_health: register_from_pak(sound, paks, PICKUP_HEALTH_SOUND_PATH),
            pickup_weapon: register_from_pak(sound, paks, PICKUP_WEAPON_SOUND_PATH),
            pickup_ammo: register_from_pak(sound, paks, PICKUP_AMMO_SOUND_PATH),
            pickup_armor: register_from_pak(sound, paks, PICKUP_ARMOR_SOUND_PATH),
            menu1: register_from_pak(sound, paks, MENU1_SOUND_PATH),
            menu2: register_from_pak(sound, paks, MENU2_SOUND_PATH),
            menu3: register_from_pak(sound, paks, MENU3_SOUND_PATH),
        }
    }
}

/// Client audio host owning the software 3D mixer, pre-registered Q3A sound
/// handles, and an optional SDL2 playback device.
#[derive(Debug)]
pub(crate) struct ClientAudio {
    sound: SoundSystem,
    effects: SoundEffects,
    device: Option<SdlAudioDevice>,
    last_mixed: Vec<i16>,
    pcm_bytes: Vec<u8>,
}

impl ClientAudio {
    /// Open SDL2 audio output and pre-register Q3A sounds from `paks`.
    ///
    /// If SDL2 audio cannot be initialized or no playback device is available,
    /// falls back cleanly to a silent headless software mixer.
    pub(crate) fn open(paks: &PakSet) -> Self {
        let device = SdlAudioDevice::open_default();
        let sample_rate = device
            .as_ref()
            .map_or(OUTPUT_SAMPLE_RATE, |dev| dev.sample_rate);
        let mut sound = SoundSystem::with_sample_rate(sample_rate);
        let effects = SoundEffects::load_from_paks(&mut sound, paks);

        Self {
            sound,
            effects,
            device,
            last_mixed: Vec::new(),
            pcm_bytes: Vec::new(),
        }
    }

    /// Create a pure software mixer without touching SDL2 audio (ideal for tests
    /// and deterministic headless runs).
    #[cfg(test)]
    pub(crate) fn open_headless(paks: Option<&PakSet>) -> Self {
        let mut sound = SoundSystem::with_sample_rate(OUTPUT_SAMPLE_RATE);
        let effects = match paks {
            Some(pak_set) => SoundEffects::load_from_paks(&mut sound, pak_set),
            None => SoundEffects::default(),
        };

        Self {
            sound,
            effects,
            device: None,
            last_mixed: Vec::new(),
            pcm_bytes: Vec::new(),
        }
    }

    /// Return `true` when an SDL2 audio playback device is open.
    #[cfg(test)]
    pub(crate) fn has_device(&self) -> bool {
        self.device.is_some()
    }

    /// Borrow the pre-registered [`SoundEffects`] handles.
    #[cfg(test)]
    pub(crate) fn effects(&self) -> &SoundEffects {
        &self.effects
    }

    /// Borrow the underlying [`SoundSystem`].
    #[cfg(test)]
    pub(crate) fn sound(&self) -> &SoundSystem {
        &self.sound
    }

    /// Interleaved stereo `i16` PCM samples produced by the most recent [`Self::update`].
    #[cfg(test)]
    pub(crate) fn last_mixed_pcm(&self) -> &[i16] {
        &self.last_mixed
    }

    /// Play a full-volume local (non-spatialized) sound effect.
    pub(crate) fn play_local(&mut self, sfx: SfxHandle) {
        self.sound
            .start_local_sound(sfx, SoundChannelKind::LocalSound);
    }

    /// Play a 3D spatialized sound effect at fixed world position `origin`.
    pub(crate) fn play_at(&mut self, origin: [f32; 3], sfx: SfxHandle) {
        self.sound
            .start_sound(Some(origin), ENTITYNUM_WORLD, SoundChannelKind::Auto, sfx);
    }

    /// Play the first-person weapon fire sound for weapon slot `0..9`.
    pub(crate) fn play_weapon_fire(&mut self, slot: usize) {
        if let Some(&sfx) = self.effects.weapon_fire.get(slot) {
            self.sound.start_local_sound(sfx, SoundChannelKind::Weapon);
        }
    }

    /// Play a 3D spatialized rocket/grenade explosion at `origin`.
    pub(crate) fn play_explosion(&mut self, origin: [f32; 3]) {
        self.play_at(origin, self.effects.explosion);
    }

    /// Play a 3D spatialized jump-pad launch sound at `origin`.
    pub(crate) fn play_jumppad(&mut self, origin: [f32; 3]) {
        self.play_at(origin, self.effects.jumppad);
    }

    /// Play a 3D spatialized teleporter arrival sound at `origin`.
    pub(crate) fn play_teleport(&mut self, origin: [f32; 3]) {
        self.play_at(origin, self.effects.teleport);
    }

    /// Play a local item pickup sound for `kind` (accepts both short names like
    /// `"health"`, `"weapon"`, `"ammo"`, `"armor"` and Q3A entity classnames like
    /// `"item_health_large"`, `"item_armor_body"`, `"weapon_railgun"`, `"ammo_rockets"`).
    pub(crate) fn play_pickup(&mut self, kind: &str) {
        let sfx = self.pickup_sfx_for_kind(kind);
        self.sound.start_local_sound(sfx, SoundChannelKind::Item);
    }

    /// Lazily load and cache a `.wav` sound from `paks`, then play it locally.
    pub(crate) fn play_sound_path(&mut self, paks: &PakSet, path: &str) {
        let sfx = self.register_sound(paks, path);
        self.play_local(sfx);
    }

    /// Lazily load and cache a `.wav` sound from `paks`, then play it at `origin`.
    pub(crate) fn play_sound_path_at(&mut self, paks: &PakSet, origin: [f32; 3], path: &str) {
        let sfx = self.register_sound(paks, path);
        self.play_at(origin, sfx);
    }

    /// Lazily register and cache `path` from `paks`, returning its [`SfxHandle`].
    pub(crate) fn register_sound(&mut self, paks: &PakSet, path: &str) -> SfxHandle {
        register_from_pak(&mut self.sound, paks, path)
    }

    /// Set the master output volume multiplier (`s_volume`, clamped to `0.0..=4.0`).
    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.sound.set_volume(volume);
    }

    /// Stop all playing sounds and clear any audio queued in SDL2.
    pub(crate) fn stop_all(&mut self) {
        self.sound.stop_all_sounds();
        if let Some(dev) = self.device.as_ref() {
            dev.clear_queued();
        }
    }

    /// Respatialize active channels for the listener, mix PCM frames via
    /// [`SoundSystem::update`], and queue stereo `i16` little-endian bytes to SDL2.
    pub(crate) fn update(
        &mut self,
        listener_origin: [f32; 3],
        listener_axis: [[f32; 3]; 3],
        dt_seconds: f32,
    ) {
        self.sound.respatialize(
            LISTENER_ENTITY_NUM,
            listener_origin,
            listener_axis,
            WaterState::Dry,
        );

        let sample_rate = self.sound.sample_rate();
        let frames = match self.device.as_ref() {
            Some(dev) => {
                let queued_frames =
                    usize::try_from(dev.queued_bytes() / BYTES_PER_FRAME).unwrap_or(usize::MAX);
                frames_to_queue_for_device(queued_frames, sample_rate)
            }
            None => frames_for_dt(dt_seconds, sample_rate),
        };

        if frames == 0 {
            self.last_mixed.clear();
            return;
        }

        let mixed = self.sound.update(frames);
        if let Some(dev) = self.device.as_ref() {
            self.pcm_bytes.clear();
            self.pcm_bytes.reserve(mixed.len().saturating_mul(2));
            for &sample in &mixed {
                self.pcm_bytes.extend_from_slice(&sample.to_le_bytes());
            }
            dev.queue_bytes(&self.pcm_bytes);
        }
        self.last_mixed = mixed;
    }

    fn pickup_sfx_for_kind(&self, kind: &str) -> SfxHandle {
        let lower = kind.to_ascii_lowercase();
        if lower == "weapon" || lower.starts_with("weapon_") {
            self.effects.pickup_weapon
        } else if lower == "ammo" || lower.starts_with("ammo_") {
            self.effects.pickup_ammo
        } else if lower == "armor" || lower.starts_with("item_armor") || lower.contains("armor") {
            self.effects.pickup_armor
        } else {
            self.effects.pickup_health
        }
    }
}

fn register_from_pak(sound: &mut SoundSystem, paks: &PakSet, path: &str) -> SfxHandle {
    if let Some(existing) = sound.lookup_sound(path) {
        return existing;
    }
    let wav_bytes = paks.read_file(path).ok().flatten();
    sound.register_sound_wav_or_default(path, wav_bytes.as_deref())
}

fn ms_to_frames(ms: u32, sample_rate: u32) -> usize {
    let frames_u64 = (u64::from(sample_rate) * u64::from(ms)) / 1000;
    usize::try_from(frames_u64).unwrap_or(usize::MAX)
}

/// Compute how many stereo frames to mix and queue to keep SDL2's audio queue
/// smoothly buffered between `MIN_BUFFER_MS` (30 ms) and `MAX_BUFFER_MS` (60 ms).
fn frames_to_queue_for_device(queued_frames: usize, sample_rate: u32) -> usize {
    let min_frames = ms_to_frames(MIN_BUFFER_MS, sample_rate);
    let target_frames = ms_to_frames(TARGET_BUFFER_MS, sample_rate);
    let max_frames = ms_to_frames(MAX_BUFFER_MS, sample_rate);

    if queued_frames >= max_frames || queued_frames >= target_frames {
        return 0;
    }

    let deficit = target_frames - queued_frames;
    if queued_frames >= min_frames && deficit < MIN_REFILL_FRAMES {
        return 0;
    }

    deficit.min(max_frames.saturating_sub(queued_frames))
}

fn frames_for_dt(dt_seconds: f32, sample_rate: u32) -> usize {
    if !dt_seconds.is_finite() || dt_seconds <= 0.0 || sample_rate == 0 {
        return 0;
    }
    let clamped = f64::from(dt_seconds.min(MAX_STEP_SECONDS));
    let exact = (clamped * f64::from(sample_rate)).round();
    f64_to_usize_trunc(exact)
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

#[cfg(test)]
mod tests {
    use std::mem::{align_of, offset_of, size_of};
    use std::path::Path;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use super::*;

    const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    fn channel_energy(interleaved_stereo: &[i16]) -> (u64, u64) {
        let mut left = 0_u64;
        let mut right = 0_u64;
        for &[l, r] in interleaved_stereo.as_chunks::<2>().0 {
            left = left.saturating_add(u64::from(l.unsigned_abs()));
            right = right.saturating_add(u64::from(r.unsigned_abs()));
        }
        (left, right)
    }

    #[test]
    fn sdl_audio_spec_layout_matches_c_abi() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(
                size_of::<SdlAudioSpec>(),
                32,
                "SDL_AudioSpec must be 32 bytes on 64-bit Linux"
            );
            assert_eq!(
                align_of::<SdlAudioSpec>(),
                8,
                "SDL_AudioSpec must be 8-byte aligned on 64-bit Linux"
            );
            assert_eq!(offset_of!(SdlAudioSpec, freq), 0, "freq offset");
            assert_eq!(offset_of!(SdlAudioSpec, format), 4, "format offset");
            assert_eq!(offset_of!(SdlAudioSpec, channels), 6, "channels offset");
            assert_eq!(offset_of!(SdlAudioSpec, silence), 7, "silence offset");
            assert_eq!(offset_of!(SdlAudioSpec, samples), 8, "samples offset");
            assert_eq!(offset_of!(SdlAudioSpec, padding), 10, "padding offset");
            assert_eq!(offset_of!(SdlAudioSpec, size), 12, "size offset");
            assert_eq!(offset_of!(SdlAudioSpec, callback), 16, "callback offset");
            assert_eq!(offset_of!(SdlAudioSpec, userdata), 24, "userdata offset");
        }

        let spec = SdlAudioSpec::default();
        assert_eq!(spec.freq, 22_050, "default sample rate must be 22050 Hz");
        assert_eq!(
            u32::try_from(spec.freq).expect("positive freq"),
            DEFAULT_SAMPLE_RATE,
            "SdlAudioSpec freq must match SoundSystem DEFAULT_SAMPLE_RATE"
        );
        assert_eq!(spec.format, 0x8010, "default format must be AUDIO_S16LSB");
        assert_eq!(spec.channels, 2, "default output must be stereo");
        assert_eq!(spec.samples, 512, "default period must be 512 frames");
        assert!(
            spec.callback.is_none(),
            "callback must be NULL for queue mode"
        );
        assert!(spec.userdata.is_null(), "userdata must be NULL");
    }

    #[test]
    fn queue_buffering_stays_within_30_to_60ms_without_underrun_or_overflow() {
        let rate = OUTPUT_SAMPLE_RATE;
        let min_frames = ms_to_frames(MIN_BUFFER_MS, rate);
        let max_frames = ms_to_frames(MAX_BUFFER_MS, rate);
        let period = usize::from(OUTPUT_SAMPLES);

        // Empty queue primes straight to target (strictly within 30..=60 ms).
        let initial = frames_to_queue_for_device(0, rate);
        assert!(
            initial >= min_frames && initial <= max_frames,
            "initial prime {initial} should fall in {min_frames}..={max_frames}"
        );

        // Already at or above 60 ms queues nothing.
        assert_eq!(
            frames_to_queue_for_device(max_frames, rate),
            0,
            "queue at max cap must not overflow"
        );
        assert_eq!(
            frames_to_queue_for_device(max_frames + 500, rate),
            0,
            "overfull queue must not receive more samples"
        );

        // Simulate 200 frames at 60 FPS with SDL draining 512-frame chunks.
        let mut queued = initial;
        let mut drain_accum = 0_usize;
        let frames_per_tick = frames_for_dt(1.0 / 60.0, rate);
        for tick in 0..200 {
            drain_accum += frames_per_tick;
            while drain_accum >= period {
                drain_accum -= period;
                assert!(
                    queued >= period,
                    "audio queue underran at tick {tick} with {queued} < {period}"
                );
                queued -= period;
            }
            let add = frames_to_queue_for_device(queued, rate);
            queued += add;
            assert!(
                queued >= min_frames && queued <= max_frames,
                "tick {tick} queued {queued} left expected {min_frames}..={max_frames} band"
            );
        }
    }

    #[test]
    fn frames_for_dt_handles_edge_cases_safely() {
        assert_eq!(frames_for_dt(0.0, OUTPUT_SAMPLE_RATE), 0, "zero dt");
        assert_eq!(frames_for_dt(-0.016, OUTPUT_SAMPLE_RATE), 0, "negative dt");
        assert_eq!(frames_for_dt(f32::NAN, OUTPUT_SAMPLE_RATE), 0, "NaN dt");
        assert_eq!(
            frames_for_dt(f32::INFINITY, OUTPUT_SAMPLE_RATE),
            0,
            "infinite dt"
        );
        assert_eq!(frames_for_dt(0.016, 0), 0, "zero sample rate");

        let step_60hz = frames_for_dt(1.0 / 60.0, OUTPUT_SAMPLE_RATE);
        assert!(
            (366..=369).contains(&step_60hz),
            "60 Hz step should be ~368 frames, got {step_60hz}"
        );

        let clamped = frames_for_dt(10.0, OUTPUT_SAMPLE_RATE);
        let expected_max = frames_for_dt(MAX_STEP_SECONDS, OUTPUT_SAMPLE_RATE);
        assert_eq!(
            clamped, expected_max,
            "extreme dt should clamp to MAX_STEP_SECONDS"
        );
    }

    #[test]
    fn headless_without_paks_steps_cleanly() {
        let mut audio = ClientAudio::open_headless(None);
        assert!(
            !audio.has_device(),
            "headless audio must not open SDL2 device"
        );

        audio.play_weapon_fire(4);
        audio.play_weapon_fire(99);
        audio.play_explosion([32.0, 0.0, 0.0]);
        audio.play_jumppad([0.0, 16.0, 0.0]);
        audio.play_teleport([0.0, -16.0, 0.0]);
        audio.play_pickup("health");
        audio.play_local(audio.effects().menu1);

        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        assert!(
            !audio.last_mixed_pcm().is_empty(),
            "stepping headless audio with positive dt should produce PCM samples"
        );
        assert!(
            audio.sound().painted_samples() > 0,
            "painted_samples must advance after update"
        );
    }

    fn open_real_paks() -> Option<PakSet> {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real PakSet audio test: assets directory missing");
            return None;
        }
        Some(PakSet::open(basedir).expect("open baseq3 pak set"))
    }

    fn assert_nonzero_stereo(audio: &ClientAudio, label: &str) {
        let (left, right) = channel_energy(audio.last_mixed_pcm());
        assert!(
            left > 0 && right > 0,
            "{label} produced silent stereo PCM (L={left}, R={right})"
        );
    }

    #[test]
    fn headless_real_paks_load_and_mix_weapons_and_events() {
        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));
        assert!(!audio.has_device(), "open_headless must not attach SDL2");

        let fx = *audio.effects();
        for (slot, handle) in fx.weapon_fire.iter().enumerate() {
            assert!(
                !audio.sound().is_default_sound(*handle),
                "weapon slot {slot} fire sound failed to load from PakSet"
            );
            assert!(
                audio.sound().sound_frame_count(*handle).unwrap_or(0) > 0,
                "weapon slot {slot} fire sound has zero frames"
            );
        }

        for (label, handle) in [
            ("explosion", fx.explosion),
            ("jumppad", fx.jumppad),
            ("teleport", fx.teleport),
            ("pickup_health", fx.pickup_health),
            ("pickup_weapon", fx.pickup_weapon),
            ("pickup_ammo", fx.pickup_ammo),
            ("pickup_armor", fx.pickup_armor),
            ("menu1", fx.menu1),
            ("menu2", fx.menu2),
            ("menu3", fx.menu3),
        ] {
            assert!(
                !audio.sound().is_default_sound(handle),
                "{label} sound failed to load from PakSet"
            );
            assert!(
                audio.sound().sound_frame_count(handle).unwrap_or(0) > 0,
                "{label} sound has zero frames"
            );
        }

        for slot in 0..WEAPON_SOUND_COUNT {
            audio.stop_all();
            audio.play_weapon_fire(slot);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
            assert_nonzero_stereo(&audio, &format!("weapon slot {slot}"));
        }

        audio.stop_all();
        audio.play_explosion([64.0, 0.0, 0.0]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "explosion");

        audio.stop_all();
        audio.play_jumppad([64.0, 0.0, 0.0]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "jumppad");

        audio.stop_all();
        audio.play_teleport([64.0, 0.0, 0.0]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "teleport");

        for kind in [
            "health",
            "weapon",
            "ammo",
            "armor",
            "item_health_large",
            "item_armor_body",
            "weapon_railgun",
            "ammo_rockets",
        ] {
            audio.stop_all();
            audio.play_pickup(kind);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
            assert_nonzero_stereo(&audio, kind);
        }

        for (label, handle) in [
            ("menu1", fx.menu1),
            ("menu2", fx.menu2),
            ("menu3", fx.menu3),
        ] {
            audio.stop_all();
            audio.play_local(handle);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
            assert_nonzero_stereo(&audio, label);
        }
    }

    #[test]
    fn headless_real_paks_spatializes_stereo_and_caches_lazy_paths() {
        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // Verify 3D stereo panning: +Y is listener left, -Y is listener right.
        audio.play_explosion([0.0, -300.0, 0.0]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        let (right_src_l, right_src_r) = channel_energy(audio.last_mixed_pcm());
        assert!(
            right_src_r > right_src_l,
            "source on listener right should be louder in right channel (L={right_src_l}, R={right_src_r})"
        );

        audio.stop_all();
        audio.play_explosion([0.0, 300.0, 0.0]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        let (left_src_l, left_src_r) = channel_energy(audio.last_mixed_pcm());
        assert!(
            left_src_l > left_src_r,
            "source on listener left should be louder in left channel (L={left_src_l}, R={left_src_r})"
        );

        // Verify lazy path loading and case-/separator-insensitive caching.
        let count_before = audio.sound().sound_count();
        audio.stop_all();
        audio.play_sound_path(&paks, "sound/world/teleout.wav");
        let count_after_first = audio.sound().sound_count();
        assert_eq!(
            count_after_first,
            count_before + 1,
            "first lazy play_sound_path should register one new sound"
        );
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "lazy teleout.wav");

        audio.play_sound_path(&paks, "SOUND\\WORLD\\TELEOUT.WAV");
        assert_eq!(
            audio.sound().sound_count(),
            count_after_first,
            "second lazy play_sound_path must hit cache without re-registering"
        );

        // Verify stop_all silences subsequent mixes.
        audio.stop_all();
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        let (silent_l, silent_r) = channel_energy(audio.last_mixed_pcm());
        assert_eq!(
            (silent_l, silent_r),
            (0, 0),
            "stop_all must silence subsequent audio frames"
        );
    }

    #[test]
    fn set_volume_updates_master_mixer_gain() {
        let mut audio = ClientAudio::open_headless(None);
        audio.set_volume(0.25);
        assert!((audio.sound().volume() - 0.25).abs() < 1e-6);
        audio.set_volume(0.0);
        assert!(audio.sound().volume().abs() < 1e-6);
    }
}
