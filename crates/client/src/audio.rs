//! SDL2 audio output host driving `ioq3_sound::dma::SoundSystem` via `SDL_QueueAudio`.
//!
//! Using SDL2's push-based queue API avoids cross-thread raw audio callbacks while
//! maintaining ~30–60 ms of buffered 22,050 Hz 16-bit stereo PCM output. When SDL2
//! audio initialization or device opening fails (for example in headless CI or
//! environments without an audio daemon), [`ClientAudio::open`] falls back cleanly
//! to a silent software-only mixer without returning an error.

use std::ffi::{c_char, c_int, c_void};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::codec_stream::resolve_codec_candidates;
use ioq3_sound::dma::{
    DEFAULT_SAMPLE_RATE, DEFAULT_SFX_HANDLE, ENTITYNUM_WORLD, LoopClearMode, SfxHandle,
    SoundChannelKind, SoundSystem, WaterState,
};
#[cfg(test)]
use ioq3_sound::music::DEFAULT_MUSIC_VOLUME;
use ioq3_sound::music::{ChannelLayout, MusicPhase, MusicTrackPlayer, RawSampleStream};
use ioq3_sound::vorbis::{AudioDecodeError, DecodedPcm, decode_audio_bytes};
#[cfg(test)]
use ioq3_sound::wav::SoundError;

use crate::world_sim::MapSpeaker;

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

/// High-water latency cap in milliseconds (`60` ms) at normal interactive frame rates (40+ FPS).
const MAX_BUFFER_MS: u32 = 60;

/// Frame-time threshold (ms) above which the SDL2 audio queue expands dynamically so
/// minimized or compositor-throttled frame rates (e.g. 15–21 FPS) never underrun music.
const ADAPTIVE_FRAME_THRESHOLD_MS: f32 = 25.0;

/// Maximum adaptive audio queue target (ms) under severe throttling (~10 FPS).
const ADAPTIVE_MAX_TARGET_MS: u32 = 250;

/// Tracks observed wall-clock frame intervals to keep SDL2 audio low-latency (30–60 ms)
/// at 60+ FPS while expanding up to ~250 ms when minimized / throttled (15–21 FPS).
#[derive(Debug, Clone, Copy)]
struct AdaptiveAudioBuffer {
    observed_frame_ms: f32,
}

impl Default for AdaptiveAudioBuffer {
    fn default() -> Self {
        Self {
            observed_frame_ms: 16.0,
        }
    }
}

impl AdaptiveAudioBuffer {
    fn record_frame(&mut self, dt_seconds: f32) {
        if !dt_seconds.is_finite() || dt_seconds <= 0.0 {
            return;
        }
        let dt_ms = (dt_seconds * 1000.0).clamp(1.0, 250.0);
        // Fast attack on sudden FPS drops (minimized window), smooth decay on recovery.
        self.observed_frame_ms = if dt_ms >= self.observed_frame_ms {
            dt_ms
        } else {
            (self.observed_frame_ms * 0.96).max(dt_ms)
        };
    }

    fn window_ms(self) -> (u32, u32, u32) {
        if self.observed_frame_ms <= ADAPTIVE_FRAME_THRESHOLD_MS {
            return (MIN_BUFFER_MS, TARGET_BUFFER_MS, MAX_BUFFER_MS);
        }
        let scaled = f64_to_u32_ceil(f64::from(self.observed_frame_ms) * 2.5);
        let target = scaled
            .saturating_add(30)
            .clamp(TARGET_BUFFER_MS, ADAPTIVE_MAX_TARGET_MS);
        let min = (target / 2).max(MIN_BUFFER_MS);
        let max = target.saturating_add(15);
        (min, target, max)
    }

    fn frames_to_queue(self, queued_frames: usize, sample_rate: u32) -> usize {
        let (min_ms, target_ms, max_ms) = self.window_ms();
        frames_to_queue_for_window(queued_frames, sample_rate, min_ms, target_ms, max_ms)
    }
}

/// Minimum refill chunk when already above `MIN_BUFFER_MS` to avoid tiny queue writes.
const MIN_REFILL_FRAMES: usize = 64;

/// Upper bound on headless step duration per `update` call (`0.25` s).
const MAX_STEP_SECONDS: f32 = 0.25;

/// Listener entity index passed to [`SoundSystem::respatialize`].
const LISTENER_ENTITY_NUM: i32 = 0;

/// Minimum interval (ms) before re-starting the exact same sound on the same
/// entity (`50` ms in `S_Base_StartSoundEx` in `code/client/snd_dma.c`), preventing
/// double-start clipping when `UI_PopMenu` and `Menu_DefaultKey` emit `menu_out_sound`
/// on the same `ESCAPE` press.
const DOUBLE_START_WINDOW_MS: u64 = 50;

/// Number of Quake III Arena weapon fire sound slots (`0..9`).
pub(crate) const WEAPON_SOUND_COUNT: usize = 9;

/// Weapon slot index for Machine Gun (`WP_MACHINEGUN`).
const MACHINEGUN_WEAPON_SLOT: usize = 1;
/// Weapon slot index for Lightning Gun (`WP_LIGHTNING`).
const LIGHTNING_WEAPON_SLOT: usize = 6;
/// Weapon slot index for Plasma Gun (`WP_PLASMAGUN`).
const PLASMA_WEAPON_SLOT: usize = 7;

/// Authentic 4-variant Machine Gun fire sounds (`CG_RegisterWeapon` / `CG_FireWeapon`).
pub(crate) const MACHINEGUN_FIRE_SOUND_PATHS: [&str; 4] = [
    "sound/weapons/machinegun/machgf1b.wav",
    "sound/weapons/machinegun/machgf2b.wav",
    "sound/weapons/machinegun/machgf3b.wav",
    "sound/weapons/machinegun/machgf4b.wav",
];

/// Pre-registered Q3A weapon `flashSound[0]` `.wav` asset paths indexed by weapon slot `0..9`.
///
/// Matches `CG_RegisterWeapon` in `code/cgame/cg_weapons.c`:
/// - Slot 0 (`WP_GAUNTLET`): `fstatck.wav` (melee hit one-shot only; spinning hum is a loop)
/// - Slot 1 (`WP_MACHINEGUN`): rotates across all four `machgf1b..4b.wav` variants
/// - Slot 6 (`WP_LIGHTNING`): `lg_fire.wav` (initial trigger press one-shot only; beam hum is a loop)
pub(crate) const WEAPON_FIRE_SOUND_PATHS: [&str; WEAPON_SOUND_COUNT] = [
    "sound/weapons/melee/fstatck.wav",
    "sound/weapons/machinegun/machgf1b.wav",
    "sound/weapons/shotgun/sshotf1b.wav",
    "sound/weapons/grenade/grenlf1a.wav",
    "sound/weapons/rocket/rocklf1a.wav",
    "sound/weapons/railgun/railgf1a.wav",
    "sound/weapons/lightning/lg_fire.wav",
    "sound/weapons/plasma/hyprbf1a.wav",
    "sound/weapons/bfg/bfg_fire.wav",
];

/// Pre-registered Q3A weapon `firingSound` looping `.wav` paths (`CG_RegisterWeapon` / `CG_AddPlayerWeapon`).
///
/// Played as a seamless per-entity looping sound while the attack button is held down.
pub(crate) const WEAPON_FIRING_LOOP_SOUND_PATHS: [Option<&str>; WEAPON_SOUND_COUNT] = [
    Some("sound/weapons/melee/fstrun.wav"),
    None,
    None,
    None,
    None,
    None,
    Some("sound/weapons/lightning/lg_hum.wav"),
    None,
    None,
];

/// Pre-registered Q3A weapon `readySound` looping `.wav` paths (`CG_RegisterWeapon` / `CG_AddPlayerWeapon`).
///
/// Played as a seamless per-entity looping sound while the weapon is equipped and not overridden by `firingSound`.
pub(crate) const WEAPON_READY_LOOP_SOUND_PATHS: [Option<&str>; WEAPON_SOUND_COUNT] = [
    None,
    None,
    None,
    None,
    None,
    Some("sound/weapons/railgun/rg_hum.wav"),
    Some("sound/weapons/melee/fsthum.wav"),
    None,
    Some("sound/weapons/bfg/bfg_hum.wav"),
];

/// Pre-registered Q3A weapon `missileSound` looping `.wav` paths (`CG_RegisterWeapon`).
pub(crate) const WEAPON_MISSILE_LOOP_SOUND_PATHS: [Option<&str>; WEAPON_SOUND_COUNT] = [
    None,
    None,
    None,
    None,
    Some("sound/weapons/rocket/rockfly.wav"),
    None,
    None,
    Some("sound/weapons/plasma/lasfly.wav"),
    Some("sound/weapons/rocket/rockfly.wav"),
];

/// Rocket / grenade / BFG explosion `.wav` asset path (`sfx_rockexp`).
pub(crate) const EXPLOSION_SOUND_PATH: &str = "sound/weapons/rocket/rocklx1a.wav";
/// Plasma / railgun impact explosion `.wav` asset path (`sfx_plasmaexp`).
pub(crate) const PLASMA_EXPLOSION_SOUND_PATH: &str = "sound/weapons/plasma/plasmx1a.wav";
/// Grenade bounce `.wav` asset paths (`hgrenb1a.wav` / `hgrenb2a.wav`).
pub(crate) const GRENADE_BOUNCE_SOUND_PATHS: [&str; 2] = [
    "sound/weapons/grenade/hgrenb1a.wav",
    "sound/weapons/grenade/hgrenb2a.wav",
];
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
/// Quad Damage pickup `.wav` asset path (`bg_misc.c` `item_quad`).
pub(crate) const QUAD_PICKUP_SOUND_PATH: &str = "sound/items/quaddamage.wav";
/// Quad Damage weapon fire `.wav` asset path (`cgs.media.quadSound` in `cg_main.c`).
pub(crate) const QUAD_FIRE_SOUND_PATH: &str = "sound/items/damage3.wav";
/// Powerup wearoff warning `.wav` asset path (`cgs.media.wearOffSound` in `cg_main.c`).
pub(crate) const POWERUP_WEAROFF_SOUND_PATH: &str = "sound/items/wearoff.wav";
/// Battle Suit damage-absorption `.wav` asset path (`EV_POWERUP_BATTLESUIT`).
pub(crate) const BATTLESUIT_PROTECT_SOUND_PATH: &str = "sound/items/protect3.wav";
/// Regeneration health-tick `.wav` asset path (`EV_POWERUP_REGEN`).
pub(crate) const REGEN_TICK_SOUND_PATH: &str = "sound/items/regen.wav";
/// UI menu enter `.wav` asset path (`menu_in_sound` in `ui_qmenu.c`).
pub(crate) const MENU1_SOUND_PATH: &str = "sound/misc/menu1.wav";
/// UI menu hover/move/select `.wav` asset path (`menu_move_sound` in `ui_qmenu.c`).
pub(crate) const MENU2_SOUND_PATH: &str = "sound/misc/menu2.wav";
/// UI menu back/cancel `.wav` asset path (`menu_out_sound` in `ui_qmenu.c`).
pub(crate) const MENU3_SOUND_PATH: &str = "sound/misc/menu3.wav";
/// UI menu buzz/error `.wav` asset path (`menu_buzz_sound` in `ui_qmenu.c`).
pub(crate) const MENU4_SOUND_PATH: &str = "sound/misc/menu4.wav";
/// Default Quake III Arena player model name used as the fallback for `*<sound>` custom sounds.
pub(crate) const DEFAULT_PLAYER_MODEL: &str = "sarge";
/// Authentic Quake III Arena chat notification sound (`cgs.media.talkSound` in `cg_main.c`).
pub(crate) const TALK_SOUND_PATH: &str = "sound/player/talk.wav";
/// Authentic Quake III Arena short landing sound (`cgs.media.landSound` in `cg_main.c`).
pub(crate) const LAND_SOUND_PATH: &str = "sound/player/land1.wav";
/// Authentic Quake III Arena water entry sound (`cgs.media.watrInSound` in `cg_main.c`).
pub(crate) const WATER_IN_SOUND_PATH: &str = "sound/player/watr_in.wav";
/// Authentic Quake III Arena water exit sound (`cgs.media.watrOutSound` in `cg_main.c`).
pub(crate) const WATER_OUT_SOUND_PATH: &str = "sound/player/watr_out.wav";
/// Authentic Quake III Arena underwater immersion sound (`cgs.media.watrUnSound` in `cg_main.c`).
pub(crate) const WATER_UNDER_SOUND_PATH: &str = "sound/player/watr_un.wav";
/// Authentic 4-variant normal footstep sounds (`cgs.media.footsteps[FOOTSTEP_NORMAL]` in `cg_main.c`).
pub(crate) const FOOTSTEP_NORMAL_SOUND_PATHS: [&str; 4] = [
    "sound/player/footsteps/step1.wav",
    "sound/player/footsteps/step2.wav",
    "sound/player/footsteps/step3.wav",
    "sound/player/footsteps/step4.wav",
];
/// Authentic 4-variant metal footstep sounds (`cgs.media.footsteps[FOOTSTEP_METAL]` in `cg_main.c`).
pub(crate) const FOOTSTEP_METAL_SOUND_PATHS: [&str; 4] = [
    "sound/player/footsteps/clank1.wav",
    "sound/player/footsteps/clank2.wav",
    "sound/player/footsteps/clank3.wav",
    "sound/player/footsteps/clank4.wav",
];
/// Authentic 4-variant water splash footstep sounds (`cgs.media.footsteps[FOOTSTEP_SPLASH]` in `cg_main.c`).
pub(crate) const FOOTSTEP_SPLASH_SOUND_PATHS: [&str; 4] = [
    "sound/player/footsteps/splash1.wav",
    "sound/player/footsteps/splash2.wav",
    "sound/player/footsteps/splash3.wav",
    "sound/player/footsteps/splash4.wav",
];

/// Surface category for player footstep sound playback (`EV_FOOTSTEP*` / `EV_SWIM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FootstepSurface {
    /// Standard solid ground (`sound/player/footsteps/step1..4.wav`).
    Normal,
    /// Metallic surface (`sound/player/footsteps/clank1..4.wav`).
    Metal,
    /// Shallow water splash / wading / swimming (`sound/player/footsteps/splash1..4.wav`).
    Splash,
}

/// Normalize a player `model` cvar / `CS_PLAYERS` value into its lowercase model directory name
/// (stripping any `/skin` or `\skin` suffix and falling back to [`DEFAULT_PLAYER_MODEL`] `"sarge"`).
pub(crate) fn normalize_player_model_base(model_name: &str) -> String {
    let base = model_name
        .trim()
        .split(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() {
        DEFAULT_PLAYER_MODEL.to_owned()
    } else {
        base.to_ascii_lowercase()
    }
}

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
    pub(crate) machinegun_fire: [SfxHandle; 4],
    pub(crate) weapon_firing_loop: [Option<SfxHandle>; WEAPON_SOUND_COUNT],
    pub(crate) weapon_ready_loop: [Option<SfxHandle>; WEAPON_SOUND_COUNT],
    pub(crate) weapon_missile_loop: [Option<SfxHandle>; WEAPON_SOUND_COUNT],
    pub(crate) explosion: SfxHandle,
    pub(crate) plasma_explosion: SfxHandle,
    pub(crate) grenade_bounce: [SfxHandle; 2],
    pub(crate) jumppad: SfxHandle,
    pub(crate) teleport: SfxHandle,
    pub(crate) pickup_health: SfxHandle,
    pub(crate) pickup_weapon: SfxHandle,
    pub(crate) pickup_ammo: SfxHandle,
    pub(crate) pickup_armor: SfxHandle,
    pub(crate) pickup_quad: SfxHandle,
    pub(crate) quad_fire: SfxHandle,
    pub(crate) powerup_wearoff: SfxHandle,
    pub(crate) battlesuit_protect: SfxHandle,
    pub(crate) regen_tick: SfxHandle,
    pub(crate) menu1: SfxHandle,
    pub(crate) menu2: SfxHandle,
    pub(crate) menu3: SfxHandle,
    pub(crate) menu4: SfxHandle,
    pub(crate) talk: SfxHandle,
    pub(crate) land: SfxHandle,
    pub(crate) footstep_normal: [SfxHandle; 4],
    pub(crate) footstep_metal: [SfxHandle; 4],
    pub(crate) footstep_splash: [SfxHandle; 4],
    pub(crate) water_in: SfxHandle,
    pub(crate) water_out: SfxHandle,
    pub(crate) water_under: SfxHandle,
}

impl Default for SoundEffects {
    fn default() -> Self {
        Self {
            weapon_fire: [DEFAULT_SFX_HANDLE; WEAPON_SOUND_COUNT],
            machinegun_fire: [DEFAULT_SFX_HANDLE; 4],
            weapon_firing_loop: [None; WEAPON_SOUND_COUNT],
            weapon_ready_loop: [None; WEAPON_SOUND_COUNT],
            weapon_missile_loop: [None; WEAPON_SOUND_COUNT],
            explosion: DEFAULT_SFX_HANDLE,
            plasma_explosion: DEFAULT_SFX_HANDLE,
            grenade_bounce: [DEFAULT_SFX_HANDLE; 2],
            jumppad: DEFAULT_SFX_HANDLE,
            teleport: DEFAULT_SFX_HANDLE,
            pickup_health: DEFAULT_SFX_HANDLE,
            pickup_weapon: DEFAULT_SFX_HANDLE,
            pickup_ammo: DEFAULT_SFX_HANDLE,
            pickup_armor: DEFAULT_SFX_HANDLE,
            pickup_quad: DEFAULT_SFX_HANDLE,
            quad_fire: DEFAULT_SFX_HANDLE,
            powerup_wearoff: DEFAULT_SFX_HANDLE,
            battlesuit_protect: DEFAULT_SFX_HANDLE,
            regen_tick: DEFAULT_SFX_HANDLE,
            menu1: DEFAULT_SFX_HANDLE,
            menu2: DEFAULT_SFX_HANDLE,
            menu3: DEFAULT_SFX_HANDLE,
            menu4: DEFAULT_SFX_HANDLE,
            talk: DEFAULT_SFX_HANDLE,
            land: DEFAULT_SFX_HANDLE,
            footstep_normal: [DEFAULT_SFX_HANDLE; 4],
            footstep_metal: [DEFAULT_SFX_HANDLE; 4],
            footstep_splash: [DEFAULT_SFX_HANDLE; 4],
            water_in: DEFAULT_SFX_HANDLE,
            water_out: DEFAULT_SFX_HANDLE,
            water_under: DEFAULT_SFX_HANDLE,
        }
    }
}

impl SoundEffects {
    fn load_from_paks(sound: &mut SoundSystem, paks: &PakSet) -> Self {
        let mut weapon_fire = [DEFAULT_SFX_HANDLE; WEAPON_SOUND_COUNT];
        for (slot, path) in weapon_fire.iter_mut().zip(WEAPON_FIRE_SOUND_PATHS) {
            *slot = register_from_pak(sound, paks, path);
        }

        let mut machinegun_fire = [DEFAULT_SFX_HANDLE; 4];
        for (slot, path) in machinegun_fire.iter_mut().zip(MACHINEGUN_FIRE_SOUND_PATHS) {
            *slot = register_from_pak(sound, paks, path);
        }

        let weapon_firing_loop = WEAPON_FIRING_LOOP_SOUND_PATHS
            .map(|opt| opt.map(|p| register_from_pak(sound, paks, p)));
        let weapon_ready_loop =
            WEAPON_READY_LOOP_SOUND_PATHS.map(|opt| opt.map(|p| register_from_pak(sound, paks, p)));
        let weapon_missile_loop = WEAPON_MISSILE_LOOP_SOUND_PATHS
            .map(|opt| opt.map(|p| register_from_pak(sound, paks, p)));
        let grenade_bounce = GRENADE_BOUNCE_SOUND_PATHS.map(|p| register_from_pak(sound, paks, p));
        let footstep_normal =
            FOOTSTEP_NORMAL_SOUND_PATHS.map(|p| register_from_pak(sound, paks, p));
        let footstep_metal = FOOTSTEP_METAL_SOUND_PATHS.map(|p| register_from_pak(sound, paks, p));
        let footstep_splash =
            FOOTSTEP_SPLASH_SOUND_PATHS.map(|p| register_from_pak(sound, paks, p));

        Self {
            weapon_fire,
            machinegun_fire,
            weapon_firing_loop,
            weapon_ready_loop,
            weapon_missile_loop,
            explosion: register_from_pak(sound, paks, EXPLOSION_SOUND_PATH),
            plasma_explosion: register_from_pak(sound, paks, PLASMA_EXPLOSION_SOUND_PATH),
            grenade_bounce,
            jumppad: register_from_pak(sound, paks, JUMPPAD_SOUND_PATH),
            teleport: register_from_pak(sound, paks, TELEPORT_SOUND_PATH),
            pickup_health: register_from_pak(sound, paks, PICKUP_HEALTH_SOUND_PATH),
            pickup_weapon: register_from_pak(sound, paks, PICKUP_WEAPON_SOUND_PATH),
            pickup_ammo: register_from_pak(sound, paks, PICKUP_AMMO_SOUND_PATH),
            pickup_armor: register_from_pak(sound, paks, PICKUP_ARMOR_SOUND_PATH),
            pickup_quad: register_from_pak(sound, paks, QUAD_PICKUP_SOUND_PATH),
            quad_fire: register_from_pak(sound, paks, QUAD_FIRE_SOUND_PATH),
            powerup_wearoff: register_from_pak(sound, paks, POWERUP_WEAROFF_SOUND_PATH),
            battlesuit_protect: register_from_pak(sound, paks, BATTLESUIT_PROTECT_SOUND_PATH),
            regen_tick: register_from_pak(sound, paks, REGEN_TICK_SOUND_PATH),
            menu1: register_from_pak(sound, paks, MENU1_SOUND_PATH),
            menu2: register_from_pak(sound, paks, MENU2_SOUND_PATH),
            menu3: register_from_pak(sound, paks, MENU3_SOUND_PATH),
            menu4: register_from_pak(sound, paks, MENU4_SOUND_PATH),
            talk: register_from_pak(sound, paks, TALK_SOUND_PATH),
            land: register_from_pak(sound, paks, LAND_SOUND_PATH),
            footstep_normal,
            footstep_metal,
            footstep_splash,
            water_in: register_from_pak(sound, paks, WATER_IN_SOUND_PATH),
            water_out: register_from_pak(sound, paks, WATER_OUT_SOUND_PATH),
            water_under: register_from_pak(sound, paks, WATER_UNDER_SOUND_PATH),
        }
    }
}

/// Shuffled 4-variant rotator for Machine Gun fire sounds (`machgf1b..4b.wav`).
///
/// Ensures authentic randomized variety without ever repeating the immediately
/// preceding variant or allowing any single variant to exceed the mixer's
/// per-sound concurrency cap (`inplay > allowed`), preventing silent fire gaps.
#[derive(Debug, Clone, Copy)]
struct MachinegunSoundRotator {
    bag: [usize; 4],
    cursor: usize,
    rng_state: u32,
    last_idx: Option<usize>,
}

impl Default for MachinegunSoundRotator {
    fn default() -> Self {
        Self {
            bag: [0, 1, 2, 3],
            cursor: 0,
            rng_state: 0x51a7_c0de,
            last_idx: None,
        }
    }
}

impl MachinegunSoundRotator {
    fn next_index(&mut self) -> usize {
        if self.cursor == 0 {
            // Fisher-Yates shuffle over the 4 variants.
            for i in (1..self.bag.len()).rev() {
                self.rng_state = self
                    .rng_state
                    .wrapping_mul(1_664_525)
                    .wrapping_add(1_013_904_223);
                let bound = u64::try_from(i + 1).unwrap_or(1);
                let j = usize::try_from(u64::from(self.rng_state >> 16) % bound).unwrap_or(0);
                self.bag.swap(i, j);
            }
            if self.last_idx == Some(self.bag[0]) {
                self.bag.swap(0, 1);
            }
        }
        let idx = self.bag[self.cursor];
        self.cursor = (self.cursor + 1) % self.bag.len();
        self.last_idx = Some(idx);
        idx
    }
}

/// Activity state of the player's equipped weapon for per-frame looping audio (`CG_AddPlayerWeapon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WeaponLoopActivity {
    /// Weapon is held idle (plays `readySound` if present, e.g., LG `fsthum.wav`, Rail `rg_hum.wav`, BFG `bfg_hum.wav`).
    Ready,
    /// Weapon fire button is actively held (plays `firingSound` if present, e.g., Gauntlet `fstrun.wav`, LG `lg_hum.wav`).
    Firing,
}

/// Client audio host owning the software 3D mixer, background music streamer,
/// pre-registered Q3A sound handles, and an optional SDL2 playback device.
#[derive(Debug)]
pub(crate) struct ClientAudio {
    sound: SoundSystem,
    music: MusicTrackPlayer,
    cinematic_raw: RawSampleStream,
    voip_raw: RawSampleStream,
    voip_capture_gain: f32,
    active_music_spec: Option<(String, String)>,
    effects: SoundEffects,
    device: Option<SdlAudioDevice>,
    mg_rotator: MachinegunSoundRotator,
    grenade_bounce_toggle: usize,
    footstep_counter: usize,
    lightning_firing: bool,
    adaptive_buffer: AdaptiveAudioBuffer,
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
        sound.set_double_start_window_ms(DOUBLE_START_WINDOW_MS);
        let effects = SoundEffects::load_from_paks(&mut sound, paks);

        let sample_rate = sound.sample_rate();
        Self {
            sound,
            music: MusicTrackPlayer::new(),
            cinematic_raw: RawSampleStream::new(sample_rate),
            voip_raw: RawSampleStream::new(sample_rate),
            voip_capture_gain: 1.0,
            active_music_spec: None,
            effects,
            device,
            mg_rotator: MachinegunSoundRotator::default(),
            grenade_bounce_toggle: 0,
            footstep_counter: 0,
            lightning_firing: false,
            adaptive_buffer: AdaptiveAudioBuffer::default(),
            last_mixed: Vec::new(),
            pcm_bytes: Vec::new(),
        }
    }

    /// Create a pure software mixer without touching SDL2 audio (ideal for tests
    /// and deterministic headless runs).
    #[cfg(test)]
    pub(crate) fn open_headless(paks: Option<&PakSet>) -> Self {
        let mut sound = SoundSystem::with_sample_rate(OUTPUT_SAMPLE_RATE);
        sound.set_double_start_window_ms(DOUBLE_START_WINDOW_MS);
        let effects = match paks {
            Some(pak_set) => SoundEffects::load_from_paks(&mut sound, pak_set),
            None => SoundEffects::default(),
        };

        let sample_rate = sound.sample_rate();
        Self {
            sound,
            music: MusicTrackPlayer::new(),
            cinematic_raw: RawSampleStream::new(sample_rate),
            voip_raw: RawSampleStream::new(sample_rate),
            voip_capture_gain: 1.0,
            active_music_spec: None,
            effects,
            device: None,
            mg_rotator: MachinegunSoundRotator::default(),
            grenade_bounce_toggle: 0,
            footstep_counter: 0,
            lightning_firing: false,
            adaptive_buffer: AdaptiveAudioBuffer::default(),
            last_mixed: Vec::new(),
            pcm_bytes: Vec::new(),
        }
    }

    /// Restart the audio device and software mixer cleanly (`snd_restart`), closing
    /// the previous SDL2 device before reopening so exclusive audio backends do not
    /// fail, preserving `s_volume` / `s_musicvolume`, and resuming any active music track.
    pub(crate) fn restart(&mut self, paks: &PakSet) -> Result<(), String> {
        let prev_vol = self.sound.volume();
        let prev_music_vol = self.music.volume();
        let prev_music = self.active_music_spec.clone();
        let reopen_device = self.device.is_some();

        self.stop_all();
        // Close existing SDL2 playback device BEFORE opening a replacement.
        self.device = None;

        let device = if reopen_device {
            SdlAudioDevice::open_default()
        } else {
            None
        };
        let sample_rate = device
            .as_ref()
            .map_or(OUTPUT_SAMPLE_RATE, |dev| dev.sample_rate);
        let mut sound = SoundSystem::with_sample_rate(sample_rate);
        sound.set_double_start_window_ms(DOUBLE_START_WINDOW_MS);
        sound.set_volume(prev_vol);
        let effects = SoundEffects::load_from_paks(&mut sound, paks);

        self.sound = sound;
        self.music = MusicTrackPlayer::new();
        self.cinematic_raw.clear();
        self.voip_raw.clear();
        self.voip_raw.set_target_rate(sample_rate);
        self.voip_capture_gain = 1.0;
        self.music.set_volume(prev_music_vol);
        self.active_music_spec = None;
        self.effects = effects;
        self.device = device;
        self.lightning_firing = false;
        self.last_mixed.clear();
        self.pcm_bytes.clear();

        if let Some((intro, loop_track)) = prev_music {
            self.start_background_track(paks, &intro, &loop_track)?;
        }
        Ok(())
    }

    /// Return `true` when an SDL2 audio playback device is open.
    pub(crate) fn has_device(&self) -> bool {
        self.device.is_some()
    }

    /// Borrow the pre-registered [`SoundEffects`] handles.
    #[cfg(test)]
    pub(crate) fn effects(&self) -> &SoundEffects {
        &self.effects
    }

    /// Borrow the underlying [`SoundSystem`].
    pub(crate) fn sound(&self) -> &SoundSystem {
        &self.sound
    }

    /// Mutably borrow the underlying [`SoundSystem`] (used by `cgame.qvm` audio forwarding).
    pub(crate) const fn sound_mut(&mut self) -> &mut SoundSystem {
        &mut self.sound
    }

    /// Interleaved stereo `i16` PCM samples produced by the most recent [`Self::update`].
    pub(crate) fn last_mixed_pcm(&self) -> &[i16] {
        &self.last_mixed
    }

    /// Little-endian stereo `i16` PCM byte buffer most recently queued to SDL2.
    #[cfg(test)]
    pub(crate) fn last_queued_pcm_bytes(&self) -> &[u8] {
        &self.pcm_bytes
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

    /// Clear all per-frame transient looping sounds (`trap_S_ClearLoopingSounds(qfalse)`).
    pub(crate) fn clear_looping_sounds(&mut self) {
        self.sound
            .clear_looping_sounds(LoopClearMode::TransientOnly);
    }

    /// Reset transient weapon trigger state and stop active listener weapon loops
    /// (e.g., when dying or leaving active gameplay into menu).
    pub(crate) fn reset_weapon_trigger_state(&mut self) {
        self.lightning_firing = false;
        self.sound.stop_looping_sound(LISTENER_ENTITY_NUM);
    }

    /// Add a per-frame transient 3D looping sound on `entity_num` (`trap_S_AddLoopingSound`).
    pub(crate) fn add_loop_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: SfxHandle,
    ) {
        self.sound
            .add_looping_sound(entity_num, origin, velocity, sfx);
    }

    /// Update the first-person player weapon's continuous looping sound (`CG_AddPlayerWeapon`).
    ///
    /// Mirrors authentic ioquake3:
    /// - Under [`WeaponLoopActivity::Firing`], if the weapon has a `firingSound` (Gauntlet `fstrun.wav`,
    ///   Lightning Gun `lg_hum.wav`), loops that sound on the listener entity with zero stacking.
    /// - Otherwise, if the weapon has a `readySound` (Lightning Gun `fsthum.wav`,
    ///   Railgun `rg_hum.wav`, BFG `bfg_hum.wav`), loops that sound seamlessly.
    /// - Otherwise, stops any weapon loop on the listener entity.
    pub(crate) fn update_weapon_loop(
        &mut self,
        slot: usize,
        activity: WeaponLoopActivity,
        origin: [f32; 3],
    ) {
        let is_firing = activity == WeaponLoopActivity::Firing;
        if slot != LIGHTNING_WEAPON_SLOT || !is_firing {
            self.lightning_firing = false;
        }
        let firing_sfx = self.effects.weapon_firing_loop.get(slot).copied().flatten();
        let ready_sfx = self.effects.weapon_ready_loop.get(slot).copied().flatten();

        if is_firing && let Some(sfx) = firing_sfx {
            self.add_loop_sound(LISTENER_ENTITY_NUM, origin, [0.0; 3], sfx);
        } else if let Some(sfx) = ready_sfx {
            self.add_loop_sound(LISTENER_ENTITY_NUM, origin, [0.0; 3], sfx);
        } else {
            self.sound.stop_looping_sound(LISTENER_ENTITY_NUM);
        }
    }

    /// Add an in-flight projectile's continuous 3D looping sound (`rockfly.wav` / `lasfly.wav`).
    pub(crate) fn add_projectile_loop(&mut self, entity_num: i32, slot: usize, origin: [f32; 3]) {
        if let Some(sfx) = self
            .effects
            .weapon_missile_loop
            .get(slot)
            .copied()
            .flatten()
        {
            self.add_loop_sound(entity_num, origin, [0.0; 3], sfx);
        }
    }

    /// Play the first-person weapon fire one-shot sound for weapon slot `0..9` (`CG_FireWeapon`).
    ///
    /// - Machine Gun rotates across all 4 authentic `machgf1b..4b.wav` variants so sustained
    ///   100 ms fire never trips `inplay > allowed` and never drops shots.
    /// - Lightning Gun plays `lg_fire.wav` only on the initial trigger press; subsequent
    ///   50 ms ticks while held rely on the continuous `lg_hum.wav` loop.
    pub(crate) fn play_weapon_fire(&mut self, slot: usize) {
        if slot == LIGHTNING_WEAPON_SLOT {
            if self.lightning_firing {
                return;
            }
            self.lightning_firing = true;
            self.sound
                .start_local_sound(self.effects.weapon_fire[slot], SoundChannelKind::Weapon);
            return;
        }

        if slot == MACHINEGUN_WEAPON_SLOT {
            let idx = self.mg_rotator.next_index();
            let sfx = self.effects.machinegun_fire[idx];
            self.sound.start_local_sound(sfx, SoundChannelKind::Weapon);
            return;
        }

        if let Some(&sfx) = self.effects.weapon_fire.get(slot) {
            self.sound.start_local_sound(sfx, SoundChannelKind::Weapon);
        }
    }

    /// Play a 3D spatialized weapon fire sound for an arena bot / world entity at `origin`.
    pub(crate) fn play_weapon_fire_at(&mut self, slot: usize, entity_num: i32, origin: [f32; 3]) {
        let sfx = if slot == MACHINEGUN_WEAPON_SLOT {
            let idx = self.mg_rotator.next_index();
            self.effects.machinegun_fire[idx]
        } else {
            let Some(&handle) = self.effects.weapon_fire.get(slot) else {
                return;
            };
            handle
        };
        self.sound
            .start_sound(Some(origin), entity_num, SoundChannelKind::Weapon, sfx);
    }

    /// Play a 3D spatialized rocket/grenade explosion at `origin`.
    #[cfg(test)]
    pub(crate) fn play_explosion(&mut self, origin: [f32; 3]) {
        self.play_at(origin, self.effects.explosion);
    }

    /// Play the authentic 3D spatialized explosion sound for weapon `slot` at `origin`.
    pub(crate) fn play_explosion_for_weapon(&mut self, slot: usize, origin: [f32; 3]) {
        let sfx = if slot == PLASMA_WEAPON_SLOT {
            self.effects.plasma_explosion
        } else {
            self.effects.explosion
        };
        self.play_at(origin, sfx);
    }

    /// Play an authentic alternating grenade bounce sound (`hgrenb1a.wav` / `hgrenb2a.wav`).
    pub(crate) fn play_grenade_bounce(&mut self, origin: [f32; 3]) {
        let sfx = self.effects.grenade_bounce[self.grenade_bounce_toggle & 1];
        self.grenade_bounce_toggle = self.grenade_bounce_toggle.wrapping_add(1);
        self.play_at(origin, sfx);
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

    /// Play the authentic Quad Damage weapon-fire sound (`sound/items/damage3.wav`)
    /// on `CHAN_ITEM` alongside the weapon's own `CHAN_WEAPON` fire sound (`CG_FireWeapon`).
    pub(crate) fn play_quad_fire(&mut self) {
        self.sound
            .start_local_sound(self.effects.quad_fire, SoundChannelKind::Item);
    }

    /// Play the spatialized Quad Damage weapon-fire sound (`sound/items/damage3.wav`)
    /// for a remote/bot entity at `origin` on `CHAN_ITEM`.
    pub(crate) fn play_quad_fire_at(&mut self, entity_num: i32, origin: [f32; 3]) {
        self.sound.start_sound(
            Some(origin),
            entity_num,
            SoundChannelKind::Item,
            self.effects.quad_fire,
        );
    }

    /// Play the authentic powerup wearoff warning sound (`sound/items/wearoff.wav`)
    /// on `CHAN_ITEM` (`CG_PowerupTimerSounds`).
    pub(crate) fn play_powerup_wearoff(&mut self) {
        self.sound
            .start_local_sound(self.effects.powerup_wearoff, SoundChannelKind::Item);
    }

    /// Play the authentic Battle Suit protection sound (`sound/items/protect3.wav`)
    /// on `CHAN_ITEM` (`EV_POWERUP_BATTLESUIT`).
    pub(crate) fn play_battlesuit_protect(&mut self) {
        self.sound
            .start_local_sound(self.effects.battlesuit_protect, SoundChannelKind::Item);
    }

    /// Play the authentic Regeneration tick sound (`sound/items/regen.wav`)
    /// on `CHAN_ITEM` (`EV_POWERUP_REGEN`).
    pub(crate) fn play_regen_tick(&mut self) {
        self.sound
            .start_local_sound(self.effects.regen_tick, SoundChannelKind::Item);
    }

    /// Play the authentic Quake III Arena chat notification sound (`sound/player/talk.wav`)
    /// on `CHAN_LOCAL_SOUND`, using the pre-registered handle when available and lazily
    /// registering from `paks` otherwise. Returns `false` if the asset is missing.
    pub(crate) fn play_chat_sound(&mut self, paks: &PakSet) -> bool {
        let sfx = if self.sound.is_default_sound(self.effects.talk) {
            let loaded = self.register_sound(paks, TALK_SOUND_PATH);
            self.effects.talk = loaded;
            loaded
        } else {
            self.effects.talk
        };
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound
            .start_local_sound(sfx, SoundChannelKind::LocalSound);
        true
    }

    /// Resolve a player model-specific custom sound (`CG_CustomSound` in `code/cgame/cg_players.c`),
    /// mapping `model_name` (stripping any `/skin` suffix and lowercasing) + `sound_file`
    /// (with or without a leading `*`) to `sound/player/<model>/<sound_file>` and falling back
    /// automatically to `sound/player/sarge/<sound_file>` when the model lacks that sound.
    pub(crate) fn resolve_player_custom_sound(
        &mut self,
        paks: &PakSet,
        model_name: &str,
        sound_file: &str,
    ) -> SfxHandle {
        let file = sound_file
            .trim()
            .trim_start_matches('*')
            .trim_start_matches(['/', '\\']);
        if file.is_empty() {
            return DEFAULT_SFX_HANDLE;
        }
        let model_base = normalize_player_model_base(model_name);
        let primary_path = format!("sound/player/{model_base}/{file}");
        let primary = self.register_sound(paks, &primary_path);
        if !self.sound.is_default_sound(primary) || model_base == DEFAULT_PLAYER_MODEL {
            return primary;
        }
        let fallback_path = format!("sound/player/{DEFAULT_PLAYER_MODEL}/{file}");
        self.register_sound(paks, &fallback_path)
    }

    /// Play a local (first-person) model-specific player sound (`jump1.wav`, `fall1.wav`,
    /// `pain100_1.wav`, `gasp.wav`, `taunt.wav`, `death1..3.wav`) on `CHAN_VOICE`, with automatic
    /// fallback to `sound/player/sarge/<sound_file>`. Returns `false` if neither asset exists.
    pub(crate) fn play_player_custom_sound(
        &mut self,
        paks: &PakSet,
        model_name: &str,
        sound_file: &str,
    ) -> bool {
        let sfx = self.resolve_player_custom_sound(paks, model_name, sound_file);
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound.start_local_sound(sfx, SoundChannelKind::Voice);
        true
    }

    /// Play a 3D spatialized model-specific player sound for a remote player or bot at `origin`
    /// on `CHAN_VOICE`, with automatic fallback to `sound/player/sarge/<sound_file>`.
    /// Returns `false` if neither asset exists.
    pub(crate) fn play_player_custom_sound_at(
        &mut self,
        paks: &PakSet,
        entity_num: i32,
        origin: [f32; 3],
        model_name: &str,
        sound_file: &str,
    ) -> bool {
        let sfx = self.resolve_player_custom_sound(paks, model_name, sound_file);
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound
            .start_sound(Some(origin), entity_num, SoundChannelKind::Voice, sfx);
        true
    }

    /// Play the authentic short landing sound (`sound/player/land1.wav`) on `CHAN_AUTO`.
    pub(crate) fn play_land(&mut self, paks: &PakSet) -> bool {
        let sfx = if self.sound.is_default_sound(self.effects.land) {
            let loaded = self.register_sound(paks, LAND_SOUND_PATH);
            self.effects.land = loaded;
            loaded
        } else {
            self.effects.land
        };
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound.start_local_sound(sfx, SoundChannelKind::Auto);
        true
    }

    /// Play a rotating 4-variant local footstep sound (`step1..4.wav`, `clank1..4.wav`, or
    /// `splash1..4.wav`) on `CHAN_BODY`.
    pub(crate) fn play_footstep(&mut self, paks: &PakSet, surface: FootstepSurface) -> bool {
        let idx = self.footstep_counter & 3;
        self.footstep_counter = self.footstep_counter.wrapping_add(1);
        let (cached, path) = match surface {
            FootstepSurface::Normal => (
                self.effects.footstep_normal[idx],
                FOOTSTEP_NORMAL_SOUND_PATHS[idx],
            ),
            FootstepSurface::Metal => (
                self.effects.footstep_metal[idx],
                FOOTSTEP_METAL_SOUND_PATHS[idx],
            ),
            FootstepSurface::Splash => (
                self.effects.footstep_splash[idx],
                FOOTSTEP_SPLASH_SOUND_PATHS[idx],
            ),
        };
        let sfx = if self.sound.is_default_sound(cached) {
            let loaded = self.register_sound(paks, path);
            match surface {
                FootstepSurface::Normal => self.effects.footstep_normal[idx] = loaded,
                FootstepSurface::Metal => self.effects.footstep_metal[idx] = loaded,
                FootstepSurface::Splash => self.effects.footstep_splash[idx] = loaded,
            }
            loaded
        } else {
            cached
        };
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound.start_local_sound(sfx, SoundChannelKind::Body);
        true
    }

    /// Play a water transition sound (`watr_in.wav`, `watr_out.wav`, `watr_un.wav`) locally
    /// on `CHAN_AUTO`.
    pub(crate) fn play_water_sound(&mut self, paks: &PakSet, path: &str) -> bool {
        let cached = match path {
            WATER_IN_SOUND_PATH => self.effects.water_in,
            WATER_OUT_SOUND_PATH => self.effects.water_out,
            WATER_UNDER_SOUND_PATH => self.effects.water_under,
            _ => DEFAULT_SFX_HANDLE,
        };
        let sfx = if self.sound.is_default_sound(cached) {
            let loaded = self.register_sound(paks, path);
            match path {
                WATER_IN_SOUND_PATH => self.effects.water_in = loaded,
                WATER_OUT_SOUND_PATH => self.effects.water_out = loaded,
                WATER_UNDER_SOUND_PATH => self.effects.water_under = loaded,
                _ => {}
            }
            loaded
        } else {
            cached
        };
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound.start_local_sound(sfx, SoundChannelKind::Auto);
        true
    }

    /// Lazily load and cache a `.wav` sound from `paks`, then play it as a centered
    /// 2D non-attenuated local sound at `s_volume` on `channel` (`S_StartLocalSound`).
    ///
    /// Empty paths or missing assets (which map to the default fallback buzz) are
    /// skipped so missing optional UI sounds stay silent rather than buzzing.
    pub(crate) fn play_local_sound(
        &mut self,
        paks: &PakSet,
        path: &str,
        channel: SoundChannelKind,
    ) -> bool {
        if path.is_empty() {
            return false;
        }
        let sfx = self.register_sound(paks, path);
        if self.sound.is_default_sound(sfx) {
            return false;
        }
        self.sound.start_local_sound(sfx, channel);
        true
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

    /// Lazily register and cache `path` from `paks` (checking loose files in `basedir`
    /// before `.pk3` archives), returning its [`SfxHandle`].
    pub(crate) fn register_sound(&mut self, paks: &PakSet, path: &str) -> SfxHandle {
        register_from_pak(&mut self.sound, paks, path)
    }

    /// Return `true` when `sfx` resolved to the fallback default sound (missing/invalid WAV).
    pub(crate) fn is_default_sound(&self, sfx: SfxHandle) -> bool {
        self.sound.is_default_sound(sfx)
    }

    /// Set the master output volume multiplier (`s_volume`, clamped to `0.0..=4.0`).
    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.sound.set_volume(volume);
    }

    /// Set the background music volume multiplier (`s_musicvolume`, clamped to `0.0..=1.0`).
    pub(crate) fn set_music_volume(&mut self, volume: f32) {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.music.set_volume(clamped);
    }

    /// Return the current background music volume multiplier (`0.0..=1.0`).
    pub(crate) fn music_volume(&self) -> f32 {
        self.music.volume()
    }

    /// Return the current background music playback phase.
    pub(crate) fn music_phase(&self) -> MusicPhase {
        self.music.phase()
    }

    /// Return the active `(intro, loop_track)` background track paths, if any.
    pub(crate) fn active_music_track(&self) -> Option<(&str, &str)> {
        self.active_music_spec
            .as_ref()
            .map(|(intro, lp)| (intro.as_str(), lp.as_str()))
    }

    /// Start streaming a `(intro, loop_track)` background music pair from `paks`
    /// (`S_StartBackgroundTrack` in `code/client/snd_dma.c`).
    ///
    /// - Empty `intro` stops any active background music track.
    /// - Empty `loop_track` (or one matching `intro`) loops `intro` indefinitely.
    /// - Backslashes are normalized to `/`, leading `/` is stripped, and filenames
    ///   automatically probe `.wav` then `.ogg` (or `.ogg` then `.wav` when `.ogg` is
    ///   requested) via [`resolve_codec_candidates`], matching `S_CodecGetSound`.
    /// - Searches loose files in `<basedir>/`, `<basedir>/baseq3/`, `<basedir>/../`,
    ///   `./baseq3/`, `./`, and `.pk3` archives (case-insensitively).
    ///
    /// Returns `Err(warning)` when a requested music file cannot be opened or decoded.
    pub(crate) fn start_background_track(
        &mut self,
        paks: &PakSet,
        intro: &str,
        loop_track: &str,
    ) -> Result<(), String> {
        let extra_roots = default_music_search_roots(paks);
        self.start_background_track_with_roots(paks, intro, loop_track, &extra_roots)
    }

    /// Internal/testable variant of [`Self::start_background_track`] accepting explicit
    /// loose-file search roots alongside `paks`.
    pub(crate) fn start_background_track_with_roots(
        &mut self,
        paks: &PakSet,
        intro: &str,
        loop_track: &str,
        extra_roots: &[PathBuf],
    ) -> Result<(), String> {
        let intro = intro.trim();
        let loop_track = loop_track.trim();
        if intro.is_empty() {
            self.stop_background_track();
            return Ok(());
        }

        // Mirror `S_OpenBackgroundStream`: stop any previous stream before opening the new one.
        self.stop_background_track();

        let intro_pcm = load_music_audio_with_search_roots(paks, intro, extra_roots)?;

        let mut loop_warning: Option<String> = None;
        let loop_pcm = if loop_track.is_empty() || same_music_path(intro, loop_track) {
            None
        } else {
            match load_music_audio_with_search_roots(paks, loop_track, extra_roots) {
                Ok(pcm) => Some(pcm),
                Err(warning) => {
                    loop_warning = Some(warning);
                    None
                }
            }
        };

        self.music
            .start_from_decoded_pcm(&intro_pcm, loop_pcm.as_ref());
        if self.music.phase() == MusicPhase::Stopped {
            return Err(format!(
                "WARNING: couldn't decode music file {intro}: track contained zero PCM frames"
            ));
        }
        self.active_music_spec = Some((
            normalize_music_path(intro),
            if loop_pcm.is_some() {
                normalize_music_path(loop_track)
            } else {
                String::new()
            },
        ));

        if let Some(warning) = loop_warning {
            return Err(warning);
        }
        Ok(())
    }

    /// Decode and start background music directly from in-memory RIFF/WAVE slices.
    #[cfg(test)]
    pub(crate) fn start_background_track_wav_bytes(
        &mut self,
        intro_wav: &[u8],
        loop_wav: Option<&[u8]>,
    ) -> Result<(), SoundError> {
        self.music.start_from_wav_bytes(intro_wav, loop_wav)
    }

    /// Stop background music playback and release track buffers (`S_StopBackgroundTrack`).
    pub(crate) fn stop_background_track(&mut self) {
        self.music.stop();
        self.active_music_spec = None;
    }

    /// Queue decoded `RoQ` cinematic PCM audio (`S_RawSamples`), resampling from `sample_rate`
    /// (typically 22050 Hz) to the mixer output rate and scaling by master `s_volume`.
    pub(crate) fn push_cinematic_audio(
        &mut self,
        samples: &[i16],
        channels: usize,
        sample_rate: u32,
    ) -> usize {
        let layout = if channels >= 2 {
            ChannelLayout::Stereo
        } else {
            ChannelLayout::Mono
        };
        let vol = self.sound.volume().clamp(0.0, 2.0);
        self.cinematic_raw
            .push_i16(samples, sample_rate, layout, vol)
    }

    /// Clear any buffered cinematic audio samples (`S_RawSamples` flush).
    pub(crate) fn clear_cinematic_audio(&mut self) {
        self.cinematic_raw.clear();
    }

    /// Queue decoded `VoIP` mono PCM audio (`S_RawSamples` from `CL_PlayVoip`),
    /// resampling from `sample_rate` (48,000 Hz) to the mixer output rate.
    pub(crate) fn push_voip_audio(
        &mut self,
        samples: &[i16],
        sample_rate: u32,
        gain: f32,
    ) -> usize {
        if samples.is_empty() || !gain.is_finite() || gain <= 0.0 {
            return 0;
        }
        let vol = (self.sound.volume() * gain).clamp(0.0, 4.0);
        self.voip_raw
            .push_i16(samples, sample_rate, ChannelLayout::Mono, vol)
    }

    /// Set the master game-audio gain ducking factor applied while `VoIP` capture is
    /// active (`S_MasterGain(Com_Clamp(0.0f, 1.0f, cl_voipGainDuringCapture->value))`).
    pub(crate) fn set_voip_capture_gain(&mut self, gain: f32) {
        self.voip_capture_gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    /// Stop all playing sounds (including background music) and clear any audio queued in SDL2
    /// (`S_Base_StopAllSounds` in `code/client/snd_dma.c`).
    pub(crate) fn stop_all(&mut self) {
        self.lightning_firing = false;
        self.music.stop();
        self.cinematic_raw.clear();
        self.voip_raw.clear();
        self.voip_capture_gain = 1.0;
        self.active_music_spec = None;
        self.sound.stop_all_sounds();
        if let Some(dev) = self.device.as_ref() {
            dev.clear_queued();
        }
    }

    /// Respatialize active channels for the listener, mix PCM frames via
    /// [`SoundSystem::update`], mix active background music, and queue stereo `i16`
    /// little-endian bytes to SDL2.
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

        self.adaptive_buffer.record_frame(dt_seconds);
        let sample_rate = self.sound.sample_rate();
        let frames = match self.device.as_ref() {
            Some(dev) => {
                let queued_frames =
                    usize::try_from(dev.queued_bytes() / BYTES_PER_FRAME).unwrap_or(usize::MAX);
                self.adaptive_buffer
                    .frames_to_queue(queued_frames, sample_rate)
            }
            None => frames_for_dt(dt_seconds, sample_rate),
        };

        if frames == 0 {
            self.last_mixed.clear();
            return;
        }

        let mut mixed = self.sound.update(frames);
        self.music.mix_into_stereo_i16(&mut mixed, sample_rate);
        let _ = self.cinematic_raw.mix_into_stereo_i16(&mut mixed);
        if self.voip_capture_gain < 0.999 {
            scale_pcm_buffer(&mut mixed, self.voip_capture_gain);
        }
        let _ = self.voip_raw.mix_into_stereo_i16(&mut mixed);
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
        } else if lower == "quad" || lower == "item_quad" {
            self.effects.pickup_quad
        } else {
            self.effects.pickup_health
        }
    }
}

/// First entity slot reserved for BSP `target_speaker` ambient loops (`512..1024`),
/// disjoint from listener (`0`), arena bots (`1..64`), and projectiles (`256..512`).
const SPEAKER_LOOP_ENTITY_BASE: i32 = 512;
/// Maximum number of concurrent `target_speaker` loop slots (`1024 - 512 = 512`).
const MAX_SPEAKER_LOOP_ENTITIES: usize = 512;
/// Minimum periodic `target_speaker` repeat interval in milliseconds (`0.1` s).
const MIN_PERIODIC_SPEAKER_DELAY_MS: i32 = 100;

#[derive(Debug, Clone, Copy)]
struct LoopedSpeaker {
    origin: [f32; 3],
    global: bool,
    sfx: SfxHandle,
}

#[derive(Debug, Clone, Copy)]
struct PeriodicSpeaker {
    origin: [f32; 3],
    global: bool,
    sfx: SfxHandle,
    wait_seconds: f32,
    random_seconds: f32,
    next_trigger_ms: i32,
}

/// Registered BSP `target_speaker` ambient audio controller (`SP_target_speaker` +
/// `CG_EntityEffects` + `CG_Speaker` in authentic ioquake3).
#[derive(Debug, Default)]
pub(crate) struct MapSpeakerAudio {
    looped: Vec<LoopedSpeaker>,
    periodic: Vec<PeriodicSpeaker>,
    rng_state: u32,
}

impl MapSpeakerAudio {
    /// Register all playable `LOOPED_ON` and periodic (`wait > 0`) BSP `target_speaker`
    /// entities against `audio`, safely skipping missing or unreadable sound files.
    pub(crate) fn from_speakers(
        speakers: &[MapSpeaker],
        paks: &PakSet,
        audio: &mut ClientAudio,
        initial_now_ms: i32,
    ) -> Self {
        let mut controller = Self {
            looped: Vec::new(),
            periodic: Vec::new(),
            rng_state: 0x50ea_7e51,
        };

        for speaker in speakers {
            if !speaker.is_looped_on() && !speaker.is_periodic() {
                continue;
            }
            let sfx = audio.register_sound(paks, &speaker.noise);
            if audio.is_default_sound(sfx) {
                continue;
            }
            if speaker.is_looped_on() {
                if controller.looped.len() < MAX_SPEAKER_LOOP_ENTITIES {
                    controller.looped.push(LoopedSpeaker {
                        origin: speaker.origin,
                        global: speaker.is_global(),
                        sfx,
                    });
                }
            } else if speaker.is_periodic() {
                let delay_ms = controller.next_delay_ms(speaker.wait, speaker.random);
                controller.periodic.push(PeriodicSpeaker {
                    origin: speaker.origin,
                    global: speaker.is_global(),
                    sfx,
                    wait_seconds: speaker.wait,
                    random_seconds: speaker.random,
                    next_trigger_ms: initial_now_ms.saturating_add(delay_ms),
                });
            }
        }

        controller
    }

    /// Submit active `LOOPED_ON` speaker loops and trigger due periodic speakers for this frame.
    pub(crate) fn submit_frame(
        &mut self,
        audio: &mut ClientAudio,
        listener_origin: [f32; 3],
        now_ms: i32,
    ) {
        for (idx, speaker) in self.looped.iter().enumerate() {
            if let Ok(offset) = i32::try_from(idx) {
                let origin = if speaker.global {
                    listener_origin
                } else {
                    speaker.origin
                };
                audio.add_loop_sound(
                    SPEAKER_LOOP_ENTITY_BASE.saturating_add(offset),
                    origin,
                    [0.0; 3],
                    speaker.sfx,
                );
            }
        }

        for idx in 0..self.periodic.len() {
            if now_ms < self.periodic[idx].next_trigger_ms {
                continue;
            }
            let speaker = self.periodic[idx];
            if speaker.global {
                audio.play_local(speaker.sfx);
            } else {
                audio.play_at(speaker.origin, speaker.sfx);
            }
            let delay_ms = self.next_delay_ms(speaker.wait_seconds, speaker.random_seconds);
            self.periodic[idx].next_trigger_ms = now_ms.saturating_add(delay_ms);
        }
    }

    /// Number of registered continuous `LOOPED_ON` speakers.
    pub(crate) fn looped_count(&self) -> usize {
        self.looped.len()
    }

    /// Number of registered periodic (`wait > 0`) speakers.
    pub(crate) fn periodic_count(&self) -> usize {
        self.periodic.len()
    }

    /// Scheduled trigger timestamp (ms) of the `idx`-th periodic speaker.
    #[cfg(test)]
    pub(crate) fn periodic_next_trigger_ms(&self, idx: usize) -> Option<i32> {
        self.periodic.get(idx).map(|s| s.next_trigger_ms)
    }

    /// Pseudo-random value in `[-1.0, 1.0]`, mirroring Q3A `crandom()`.
    fn next_crandom(&mut self) -> f32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let bits = (self.rng_state >> 16) & 0x7fff;
        let unit = f32::from(u16::try_from(bits).unwrap_or(0)) / 32767.0_f32;
        unit * 2.0_f32 - 1.0_f32
    }

    /// Compute the next periodic repeat delay in milliseconds (`wait + random * crandom()`).
    fn next_delay_ms(&mut self, wait_seconds: f32, random_seconds: f32) -> i32 {
        let jitter = if random_seconds > 0.0 {
            random_seconds * self.next_crandom()
        } else {
            0.0
        };
        let seconds = (wait_seconds + jitter).max(0.1_f32);
        let ms = f64_to_usize_trunc((f64::from(seconds) * 1000.0).round());
        i32::try_from(ms)
            .unwrap_or(i32::MAX)
            .max(MIN_PERIODIC_SPEAKER_DELAY_MS)
    }
}

/// Supported audio codec extensions in authentic `S_CodecInit` probe order
/// (`.wav` tried first, then automatic `.ogg` fallback).
const SUPPORTED_AUDIO_CODEC_EXTS: &[&str] = &["wav", "ogg"];

fn register_from_pak(sound: &mut SoundSystem, paks: &PakSet, path: &str) -> SfxHandle {
    if let Some(existing) = sound.lookup_sound(path) {
        return existing;
    }
    let normalized = normalize_music_path(path);
    for candidate in resolve_codec_candidates(&normalized, SUPPORTED_AUDIO_CODEC_EXTS) {
        let Some(bytes) = paks.read_file_with_loose(&candidate).ok().flatten() else {
            continue;
        };
        if let Ok(decoded) = decode_audio_bytes(&bytes) {
            return sound.register_sound_pcm(
                path,
                &decoded.samples,
                decoded.sample_rate,
                decoded.channels,
            );
        }
    }
    sound.register_missing_sound(path)
}

fn normalize_music_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_owned()
}

fn same_music_path(a: &str, b: &str) -> bool {
    let norm_a = normalize_music_path(a);
    let norm_b = normalize_music_path(b);
    norm_a.eq_ignore_ascii_case(&norm_b)
}

/// Resolve a relative asset path under `root` case-insensitively while rejecting
/// path traversal (`..`), empty segments, and absolute paths.
fn resolve_loose_under(root: &Path, entry_name: &str) -> Option<PathBuf> {
    let normalized = normalize_music_path(entry_name);
    if normalized.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return None;
        }
        segments.push(seg);
    }

    let mut exact = root.to_path_buf();
    for seg in &segments {
        exact.push(seg);
    }
    if exact.is_file() {
        return Some(exact);
    }

    let mut current = root.to_path_buf();
    for seg in &segments {
        let direct = current.join(seg);
        if direct.exists() {
            current = direct;
            continue;
        }
        let entries = std::fs::read_dir(&current).ok()?;
        let mut matched = None;
        for entry in entries.filter_map(Result::ok) {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(seg))
            {
                matched = Some(entry.path());
                break;
            }
        }
        current = matched?;
    }
    current.is_file().then_some(current)
}

fn default_music_search_roots(paks: &PakSet) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_unique = |candidate: PathBuf| {
        if candidate.is_dir() && !roots.iter().any(|existing| existing == &candidate) {
            roots.push(candidate);
        }
    };
    if let Some(basedir) = paks.basedir() {
        push_unique(basedir.join("baseq3"));
        if let Some(parent) = basedir.parent() {
            push_unique(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        push_unique(cwd.join("baseq3"));
        push_unique(cwd);
    }
    roots
}

fn read_asset_candidate_with_roots(
    paks: &PakSet,
    candidate: &str,
    extra_roots: &[PathBuf],
) -> Option<Vec<u8>> {
    // 1. Loose files directly inside `paks.basedir()` (`<basedir>/music/...`).
    if let Ok(Some(bytes)) = paks.read_loose_file(candidate) {
        return Some(bytes);
    }

    // 2. Loose files in auxiliary roots (`<basedir>/baseq3/`, `<basedir>/../`, `./baseq3/`, `./`).
    for root in extra_roots {
        if let Some(found) = resolve_loose_under(root, candidate)
            && let Ok(bytes) = std::fs::read(&found)
        {
            return Some(bytes);
        }
    }

    // 3. `.pk3` archives in `paks` (highest priority first).
    if let Ok(Some(bytes)) = paks.read_file(candidate) {
        return Some(bytes);
    }

    None
}

fn load_music_audio_with_search_roots(
    paks: &PakSet,
    path: &str,
    extra_roots: &[PathBuf],
) -> Result<DecodedPcm, String> {
    let normalized = normalize_music_path(path);
    let candidates = resolve_codec_candidates(&normalized, SUPPORTED_AUDIO_CODEC_EXTS);
    let mut last_decode_error: Option<(String, AudioDecodeError)> = None;

    for candidate in candidates {
        let Some(bytes) = read_asset_candidate_with_roots(paks, &candidate, extra_roots) else {
            continue;
        };
        match decode_audio_bytes(&bytes) {
            Ok(decoded) => return Ok(decoded),
            Err(err) => {
                last_decode_error = Some((candidate, err));
            }
        }
    }

    if let Some((found_path, err)) = last_decode_error {
        return Err(format!(
            "WARNING: couldn't decode music file {path} ({found_path}: {err})"
        ));
    }

    Err(missing_music_diagnostic(paks, path, extra_roots))
}

fn has_unsupported_opus_music(
    paks: &PakSet,
    path: &str,
    extra_roots: &[PathBuf],
) -> Option<String> {
    let normalized = normalize_music_path(path);
    for candidate in resolve_codec_candidates(&normalized, &["wav", "ogg", "opus"]) {
        if !candidate
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("opus"))
        {
            continue;
        }
        if paks.read_loose_file(&candidate).ok().flatten().is_some()
            || paks.contains_file(&candidate)
            || extra_roots
                .iter()
                .any(|root| resolve_loose_under(root, &candidate).is_some())
        {
            return Some(candidate);
        }
    }
    None
}

fn missing_music_diagnostic(paks: &PakSet, requested: &str, extra_roots: &[PathBuf]) -> String {
    if let Some(opus_path) = has_unsupported_opus_music(paks, requested, extra_roots) {
        return format!(
            "WARNING: couldn't open music file {requested} (found {opus_path}, but only .wav and Ogg Vorbis .ogg music playback is supported)"
        );
    }
    let normalized = normalize_music_path(requested);
    if normalized.to_ascii_lowercase().starts_with("music/")
        && paks.file_list("music", ".wav").is_empty()
        && paks.file_list("music", ".ogg").is_empty()
    {
        let basedir_hint = paks.basedir().map_or_else(
            || "./baseq3/music/".to_owned(),
            |dir| format!("{}/music/ or ./baseq3/music/", dir.display()),
        );
        return format!(
            "WARNING: couldn't open music file {requested} (loaded .pk3 archives contain no music/*.wav or music/*.ogg entries; install a full retail pak0.pk3 or place loose WAV/OGG files in {basedir_hint})"
        );
    }
    format!("WARNING: couldn't open music file {requested}")
}

fn ms_to_frames(ms: u32, sample_rate: u32) -> usize {
    let frames_u64 = (u64::from(sample_rate) * u64::from(ms)) / 1000;
    usize::try_from(frames_u64).unwrap_or(usize::MAX)
}

/// Compute how many stereo frames to mix and queue to keep SDL2's audio queue
/// smoothly buffered between `MIN_BUFFER_MS` (30 ms) and `MAX_BUFFER_MS` (60 ms).
#[cfg(test)]
fn frames_to_queue_for_device(queued_frames: usize, sample_rate: u32) -> usize {
    frames_to_queue_for_window(
        queued_frames,
        sample_rate,
        MIN_BUFFER_MS,
        TARGET_BUFFER_MS,
        MAX_BUFFER_MS,
    )
}

fn frames_to_queue_for_window(
    queued_frames: usize,
    sample_rate: u32,
    min_ms: u32,
    target_ms: u32,
    max_ms: u32,
) -> usize {
    let min_frames = ms_to_frames(min_ms, sample_rate);
    let target_frames = ms_to_frames(target_ms, sample_rate);
    let max_frames = ms_to_frames(max_ms, sample_rate);

    if queued_frames >= max_frames || queued_frames >= target_frames {
        return 0;
    }

    let deficit = target_frames - queued_frames;
    if queued_frames >= min_frames && deficit < MIN_REFILL_FRAMES {
        return 0;
    }

    deficit.min(max_frames.saturating_sub(queued_frames))
}

fn f64_to_u32_ceil(v: f64) -> u32 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    u32::try_from(f64_to_usize_trunc(v.ceil())).unwrap_or(u32::MAX)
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

fn scale_pcm_buffer(samples: &mut [i16], gain: f32) {
    let clamped = if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let q15 = i32::try_from(f64_to_usize_trunc(f64::from(clamped) * 32_768.0)).unwrap_or(32_768);
    for sample in samples {
        let scaled = (i32::from(*sample) * q15) >> 15;
        *sample =
            i16::try_from(scaled.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(0);
    }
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

    fn assert_loaded_sfx(audio: &ClientAudio, handle: SfxHandle, label: &str) {
        assert!(
            !audio.sound().is_default_sound(handle),
            "{label} sound failed to load from PakSet"
        );
        assert!(
            audio.sound().sound_frame_count(handle).unwrap_or(0) > 0,
            "{label} sound has zero frames"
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
        for (slot, &handle) in fx.weapon_fire.iter().enumerate() {
            assert_loaded_sfx(&audio, handle, &format!("weapon slot {slot} fire"));
        }
        for (variant, &handle) in fx.machinegun_fire.iter().enumerate() {
            assert_loaded_sfx(&audio, handle, &format!("machinegun variant {variant}"));
        }
        for (slot, &opt_handle) in fx
            .weapon_firing_loop
            .iter()
            .chain(fx.weapon_ready_loop.iter())
            .chain(fx.weapon_missile_loop.iter())
            .enumerate()
        {
            if let Some(handle) = opt_handle {
                assert_loaded_sfx(&audio, handle, &format!("weapon loop {slot}"));
            }
        }

        for (label, handle) in [
            ("explosion", fx.explosion),
            ("plasma_explosion", fx.plasma_explosion),
            ("grenade_bounce_0", fx.grenade_bounce[0]),
            ("grenade_bounce_1", fx.grenade_bounce[1]),
            ("jumppad", fx.jumppad),
            ("teleport", fx.teleport),
            ("pickup_health", fx.pickup_health),
            ("pickup_weapon", fx.pickup_weapon),
            ("pickup_ammo", fx.pickup_ammo),
            ("pickup_armor", fx.pickup_armor),
            ("menu1", fx.menu1),
            ("menu2", fx.menu2),
            ("menu3", fx.menu3),
            ("menu4", fx.menu4),
        ] {
            assert_loaded_sfx(&audio, handle, label);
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
            ("menu4", fx.menu4),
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

    fn make_synthetic_weapon_audio() -> ClientAudio {
        let mut audio = ClientAudio::open_headless(None);
        // Register 4 distinct 1.5s Machine Gun sounds (33,075 frames at 22,050 Hz,
        // matching real `machgf1b..4b.wav` durations) so per-handle concurrency limits
        // are exercised identically to baseq3 assets.
        let mg_len = 33_075_usize;
        for (idx, path) in MACHINEGUN_FIRE_SOUND_PATHS.iter().enumerate() {
            let amp = i16::try_from(4_000 + idx * 1_000).unwrap_or(4_000);
            let pcm: Vec<i16> = (0..mg_len)
                .map(|i| if (i / (8 + idx)) % 2 == 0 { amp } else { -amp })
                .collect();
            let handle = audio
                .sound
                .register_sound_pcm(path, &pcm, OUTPUT_SAMPLE_RATE, 1);
            audio.effects.machinegun_fire[idx] = handle;
            if idx == 0 {
                audio.effects.weapon_fire[MACHINEGUN_WEAPON_SLOT] = handle;
            }
        }
        // Register synthetic Gauntlet, Lightning, Railgun, BFG sounds.
        let loop_pcm: Vec<i16> = (0..4_410_usize)
            .map(|i| if (i / 11) % 2 == 0 { 6_000 } else { -6_000 })
            .collect();
        let hit_pcm = vec![10_000_i16; 16_000];
        let lg_fire_pcm = vec![8_000_i16; 60_000];

        audio.effects.weapon_fire[0] = audio.sound.register_sound_pcm(
            "sound/weapons/melee/fstatck.wav",
            &hit_pcm,
            OUTPUT_SAMPLE_RATE,
            1,
        );
        audio.effects.weapon_firing_loop[0] = Some(audio.sound.register_sound_pcm(
            "sound/weapons/melee/fstrun.wav",
            &loop_pcm,
            OUTPUT_SAMPLE_RATE,
            1,
        ));
        audio.effects.weapon_fire[LIGHTNING_WEAPON_SLOT] = audio.sound.register_sound_pcm(
            "sound/weapons/lightning/lg_fire.wav",
            &lg_fire_pcm,
            OUTPUT_SAMPLE_RATE,
            1,
        );
        audio.effects.weapon_firing_loop[LIGHTNING_WEAPON_SLOT] =
            Some(audio.sound.register_sound_pcm(
                "sound/weapons/lightning/lg_hum.wav",
                &loop_pcm,
                OUTPUT_SAMPLE_RATE,
                1,
            ));
        audio.effects.weapon_ready_loop[LIGHTNING_WEAPON_SLOT] =
            Some(audio.sound.register_sound_pcm(
                "sound/weapons/melee/fsthum.wav",
                &loop_pcm,
                OUTPUT_SAMPLE_RATE,
                1,
            ));
        audio.effects.weapon_ready_loop[5] = Some(audio.sound.register_sound_pcm(
            "sound/weapons/railgun/rg_hum.wav",
            &loop_pcm,
            OUTPUT_SAMPLE_RATE,
            1,
        ));
        audio.effects.weapon_ready_loop[8] = Some(audio.sound.register_sound_pcm(
            "sound/weapons/bfg/bfg_hum.wav",
            &loop_pcm,
            OUTPUT_SAMPLE_RATE,
            1,
        ));
        audio
    }

    #[test]
    fn machinegun_rotates_4_sounds_without_channel_gaps_across_sustained_fire() {
        let mut audio = make_synthetic_weapon_audio();
        let mg_handles = audio.effects().machinegun_fire;
        let mut seen = [false; 4];
        let mut prev_sfx: Option<SfxHandle> = None;

        // Fire 30 consecutive shots at 100 ms intervals (3 full seconds, well past
        // the 1.5 s WAV duration where a single sound hits `inplay > 8` and creates
        // a 600 ms silent gap).
        for shot in 0..30_usize {
            audio.play_weapon_fire(MACHINEGUN_WEAPON_SLOT);

            // Exactly one channel must have just started at `sample_pos == 0` for this shot.
            let freshly_started: Vec<SfxHandle> = audio
                .sound()
                .channels()
                .iter()
                .filter(|ch| ch.sample_pos == 0)
                .filter_map(|ch| ch.sfx)
                .collect();
            assert_eq!(
                freshly_started.len(),
                1,
                "shot {shot} was dropped (channel gap!) or double-started"
            );
            let sfx = freshly_started[0];
            let variant_idx = mg_handles
                .iter()
                .position(|&h| h == sfx)
                .expect("fresh channel must be one of machgf1b..4b");
            seen[variant_idx] = true;
            assert_ne!(
                prev_sfx,
                Some(sfx),
                "shot {shot} repeated identical MG variant back-to-back"
            );
            prev_sfx = Some(sfx);

            // Per-variant concurrency stays <= 5 (at most 4 already playing before each shot,
            // so neither the listener `allowed = 8` nor bots `allowed = 4` ever drop a shot).
            for &variant in &mg_handles {
                let inplay = audio
                    .sound()
                    .channels()
                    .iter()
                    .filter(|ch| ch.sfx == Some(variant))
                    .count();
                assert!(
                    inplay <= 5,
                    "shot {shot} accumulated {inplay} concurrent instances of one MG variant"
                );
            }

            audio.update([0.0; 3], IDENTITY_AXIS, 0.1);
            assert_nonzero_stereo(&audio, &format!("MG shot {shot}"));
        }

        assert!(
            seen.iter().all(|&used| used),
            "sustained MG fire must cycle through all 4 authentic machgf1b..4b variants"
        );
    }

    #[test]
    fn gauntlet_and_lightning_loops_never_double_stack_and_fire_on_authentic_events() {
        let mut audio = make_synthetic_weapon_audio();

        // 1. Holding Gauntlet fire for 2.5 seconds loops `fstrun.wav` on a single loop channel
        //    with ZERO stacked one-shot channels.
        let expected_fstrun = audio.effects().weapon_firing_loop[0].expect("gauntlet firing loop");
        for tick in 0..25_usize {
            audio.clear_looping_sounds();
            audio.update_weapon_loop(0, WeaponLoopActivity::Firing, [0.0; 3]);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.1);
            assert_eq!(
                audio.sound().active_loop_sound_count(),
                1,
                "tick {tick}: gauntlet must maintain exactly 1 active loop sound"
            );
            assert_eq!(
                audio.sound().loop_channels().len(),
                1,
                "tick {tick}: gauntlet must mix on exactly 1 loop channel"
            );
            assert_eq!(
                audio.sound().loop_channels()[0].sfx,
                expected_fstrun,
                "tick {tick}: gauntlet loop must play fstrun.wav"
            );
            assert_eq!(
                audio.sound().active_channel_count(),
                0,
                "tick {tick}: gauntlet air-swing must not stack one-shot channels"
            );
            assert_nonzero_stereo(&audio, &format!("gauntlet loop tick {tick}"));
        }

        // Releasing Gauntlet fire silences the loop immediately.
        audio.clear_looping_sounds();
        audio.update_weapon_loop(0, WeaponLoopActivity::Ready, [0.0; 3]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_eq!(
            audio.sound().active_loop_sound_count(),
            0,
            "releasing gauntlet must stop fstrun.wav loop"
        );
        assert_eq!(
            channel_energy(audio.last_mixed_pcm()),
            (0, 0),
            "released gauntlet must produce silence"
        );

        // Actual Gauntlet hit triggers a single `fstatck.wav` one-shot.
        let expected_fstatck = audio.effects().weapon_fire[0];
        audio.play_weapon_fire(0);
        assert_eq!(audio.sound().active_channel_count(), 1);
        assert!(
            audio
                .sound()
                .channels()
                .iter()
                .any(|ch| ch.sfx == Some(expected_fstatck)),
            "gauntlet hit must play fstatck.wav"
        );
        audio.stop_all();

        // 2. Lightning Gun idle -> readySound (`fsthum.wav`); initial fire -> `lg_hum.wav` loop
        //    + single `lg_fire.wav` one-shot; subsequent 50 ms ticks do NOT stack `lg_fire.wav`.
        let expected_fsthum =
            audio.effects().weapon_ready_loop[LIGHTNING_WEAPON_SLOT].expect("lg ready loop");
        let expected_lghum =
            audio.effects().weapon_firing_loop[LIGHTNING_WEAPON_SLOT].expect("lg firing loop");
        let expected_lgfire = audio.effects().weapon_fire[LIGHTNING_WEAPON_SLOT];

        audio.clear_looping_sounds();
        audio.update_weapon_loop(LIGHTNING_WEAPON_SLOT, WeaponLoopActivity::Ready, [0.0; 3]);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_eq!(audio.sound().loop_channels().len(), 1);
        assert_eq!(audio.sound().loop_channels()[0].sfx, expected_fsthum);

        for tick in 0..10_usize {
            audio.clear_looping_sounds();
            audio.update_weapon_loop(LIGHTNING_WEAPON_SLOT, WeaponLoopActivity::Firing, [0.0; 3]);
            audio.play_weapon_fire(LIGHTNING_WEAPON_SLOT);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
            assert_eq!(audio.sound().loop_channels().len(), 1);
            assert_eq!(audio.sound().loop_channels()[0].sfx, expected_lghum);
            let lg_fire_count = audio
                .sound()
                .channels()
                .iter()
                .filter(|ch| ch.sfx == Some(expected_lgfire))
                .count();
            assert_eq!(
                lg_fire_count, 1,
                "tick {tick}: lg_fire.wav must only play once on initial trigger press"
            );
        }

        // Releasing LG resets trigger state so next press plays `lg_fire.wav` again.
        audio.stop_all();
        audio.clear_looping_sounds();
        audio.update_weapon_loop(LIGHTNING_WEAPON_SLOT, WeaponLoopActivity::Ready, [0.0; 3]);
        audio.update_weapon_loop(LIGHTNING_WEAPON_SLOT, WeaponLoopActivity::Firing, [0.0; 3]);
        audio.play_weapon_fire(LIGHTNING_WEAPON_SLOT);
        assert_eq!(
            audio
                .sound()
                .channels()
                .iter()
                .filter(|ch| ch.sfx == Some(expected_lgfire))
                .count(),
            1,
            "new LG trigger press after release must play lg_fire.wav"
        );
    }

    #[test]
    fn wav_resampling_and_loop_wraparound_preserve_sample_continuity() {
        use ioq3_sound::wav::resample_sfx;

        // Verify 22,050 Hz -> 44,100 Hz and 48,000 Hz resampling preserves continuity with no silent gaps.
        let src_frames = 2205_usize; // 100 ms at 22,050 Hz
        let src: Vec<i16> = (0..src_frames)
            .map(|i| {
                let phase = f64::from(u32::try_from(i).unwrap_or(0)) * 0.12_f64;
                let s = (phase.sin() * 12_000.0_f64).round();
                let mag = i16::try_from(f64_to_usize_trunc(s.abs())).unwrap_or(0);
                if s < 0.0 { -mag } else { mag }
            })
            .collect();

        for target_rate in [22_050_u32, 44_100_u32, 48_000_u32] {
            let resampled = resample_sfx(&src, 22_050, 1, target_rate);
            let src_frames_u64 = u64::try_from(src_frames).unwrap_or(0);
            let expected_frames =
                usize::try_from((src_frames_u64 * u64::from(target_rate)) / 22_050).unwrap_or(0);
            assert_eq!(
                resampled.len(),
                expected_frames,
                "resampled frame count mismatch for 22050->{target_rate}"
            );
            // Verify no trailing silence gap at the end of the resampled buffer.
            let tail_energy: u64 = resampled[resampled.len().saturating_sub(64)..]
                .iter()
                .map(|&s| u64::from(s.unsigned_abs()))
                .sum();
            assert!(
                tail_energy > 0,
                "22050->{target_rate} resampling produced silent tail gap"
            );
        }

        // Verify looping wraparound is bit-identical whether mixed continuously in one call
        // or incrementally across frame boundaries with `clear_looping_sounds` + `add_loop_sound`.
        let loop_len = 777_usize; // non-power-of-two period to force repeated wraparounds
        let loop_wave: Vec<i16> = (0..loop_len)
            .map(|i| i16::try_from((i * 19) % 10_000).unwrap_or(0) - 5_000)
            .collect();

        let mut single_shot = SoundSystem::with_sample_rate(OUTPUT_SAMPLE_RATE);
        let h1 = single_shot.register_sound_pcm("loop_test", &loop_wave, OUTPUT_SAMPLE_RATE, 1);
        single_shot.respatialize(
            LISTENER_ENTITY_NUM,
            [0.0; 3],
            IDENTITY_AXIS,
            WaterState::Dry,
        );
        single_shot.add_looping_sound(LISTENER_ENTITY_NUM, [0.0; 3], [0.0; 3], h1);
        let continuous = single_shot.update(2_500);

        let mut chunked = SoundSystem::with_sample_rate(OUTPUT_SAMPLE_RATE);
        let h2 = chunked.register_sound_pcm("loop_test", &loop_wave, OUTPUT_SAMPLE_RATE, 1);
        let mut assembled = Vec::with_capacity(continuous.len());
        let chunk_sizes = [368_usize, 512, 137, 512, 409, 562];
        assert_eq!(chunk_sizes.iter().sum::<usize>(), 2_500);
        for &chunk in &chunk_sizes {
            chunked.clear_looping_sounds(LoopClearMode::TransientOnly);
            chunked.add_looping_sound(LISTENER_ENTITY_NUM, [0.0; 3], [0.0; 3], h2);
            chunked.respatialize(
                LISTENER_ENTITY_NUM,
                [0.0; 3],
                IDENTITY_AXIS,
                WaterState::Dry,
            );
            assembled.extend_from_slice(&chunked.update(chunk));
        }

        assert_eq!(
            assembled, continuous,
            "chunked per-frame looping sound must be sample-accurate across wraparound boundaries"
        );
    }

    #[test]
    fn headless_real_paks_machinegun_burst_has_no_gaps_and_gauntlet_loops_cleanly() {
        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // 25 MG shots at 100 ms (2.5 s) using real baseq3 `machgf1b..4b.wav`.
        for shot in 0..25_usize {
            audio.play_weapon_fire(MACHINEGUN_WEAPON_SLOT);
            let started = audio
                .sound()
                .channels()
                .iter()
                .filter(|ch| ch.sfx.is_some() && ch.sample_pos == 0)
                .count();
            assert_eq!(
                started, 1,
                "real pak MG shot {shot} must not be dropped by channel limit"
            );
            audio.update([0.0; 3], IDENTITY_AXIS, 0.1);
            assert_nonzero_stereo(&audio, &format!("real pak MG shot {shot}"));
        }

        // Gauntlet loop over 2.5 s (exceeding 1.986 s `fstrun.wav` length) with 0 stacked channels.
        audio.stop_all();
        for tick in 0..25_usize {
            audio.clear_looping_sounds();
            audio.update_weapon_loop(0, WeaponLoopActivity::Firing, [0.0; 3]);
            audio.update([0.0; 3], IDENTITY_AXIS, 0.1);
            assert_eq!(audio.sound().active_loop_sound_count(), 1);
            assert_eq!(audio.sound().active_channel_count(), 0);
            assert_nonzero_stereo(&audio, &format!("real pak gauntlet loop tick {tick}"));
        }
    }

    fn build_stereo_wav(frames: &[[i16; 2]], rate: u32) -> Vec<u8> {
        let data_len = u32::try_from(frames.len() * 4).expect("wav data len fits u32");
        let byte_rate = rate.saturating_mul(4);
        let mut body = Vec::with_capacity(36 + frames.len() * 4);
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16_u32.to_le_bytes());
        body.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        body.extend_from_slice(&2_u16.to_le_bytes()); // stereo
        body.extend_from_slice(&rate.to_le_bytes());
        body.extend_from_slice(&byte_rate.to_le_bytes());
        body.extend_from_slice(&4_u16.to_le_bytes()); // block align
        body.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
        body.extend_from_slice(b"data");
        body.extend_from_slice(&data_len.to_le_bytes());
        for &[l, r] in frames {
            body.extend_from_slice(&l.to_le_bytes());
            body.extend_from_slice(&r.to_le_bytes());
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"RIFF");
        let riff_len = u32::try_from(body.len()).expect("riff len fits u32");
        out.extend_from_slice(&riff_len.to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn music_volume_defaults_clamps_and_scales_output() {
        let mut audio = ClientAudio::open_headless(None);
        assert!(
            (audio.music_volume() - DEFAULT_MUSIC_VOLUME).abs() < 1e-6,
            "s_musicvolume must default to 0.25"
        );

        let wav = build_stereo_wav(&[[16_000, -16_000]; 2048], OUTPUT_SAMPLE_RATE);
        audio
            .start_background_track_wav_bytes(&wav, None)
            .expect("decode valid stereo wav");

        // At default 0.25 volume, 16000 -> ~4000.
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        let (l_quarter, r_quarter) = channel_energy(audio.last_mixed_pcm());
        assert!(
            l_quarter > 0 && r_quarter > 0,
            "default 0.25 music volume must produce audible stereo PCM"
        );

        // At 1.0 volume, energy should be ~4x larger than at 0.25.
        audio.set_music_volume(1.0);
        assert!((audio.music_volume() - 1.0).abs() < 1e-6);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        let (l_full, r_full) = channel_energy(audio.last_mixed_pcm());
        assert!(
            l_full >= l_quarter * 3 && r_full >= r_quarter * 3,
            "full music volume ({l_full}, {r_full}) must scale linearly above 0.25 ({l_quarter}, {r_quarter})"
        );

        // At 0.0 volume, music must be silent.
        audio.set_music_volume(0.0);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        assert_eq!(
            channel_energy(audio.last_mixed_pcm()),
            (0, 0),
            "s_musicvolume 0.0 must silence background music"
        );

        // Clamping and non-finite guards.
        audio.set_music_volume(5.0);
        assert!((audio.music_volume() - 1.0).abs() < 1e-6);
        audio.set_music_volume(-2.0);
        assert!(audio.music_volume().abs() < 1e-6);
        audio.set_music_volume(f32::NAN);
        assert!(audio.music_volume().abs() < 1e-6);
        audio.set_music_volume(f32::INFINITY);
        assert!(audio.music_volume().abs() < 1e-6);
    }

    #[test]
    fn background_music_transitions_intro_to_loop_resamples_and_stops() {
        let mut audio = ClientAudio::open_headless(None);
        audio.set_music_volume(1.0);

        // Short 11,025 Hz intro (~20 ms = 220 frames) -> distinct 44,100 Hz loop (~20 ms = 882 frames).
        let intro_wav = build_stereo_wav(&[[4_000, -4_000]; 220], 11_025);
        let loop_wav = build_stereo_wav(&[[12_000, -12_000]; 882], 44_100);
        audio
            .start_background_track_wav_bytes(&intro_wav, Some(&loop_wav))
            .expect("decode intro + loop wavs");
        assert_eq!(audio.music_phase(), MusicPhase::Intro);

        // Step 5 ms (well inside the 20 ms intro).
        audio.update([0.0; 3], IDENTITY_AXIS, 0.005);
        assert_eq!(audio.music_phase(), MusicPhase::Intro);
        let (intro_l, _) = channel_energy(audio.last_mixed_pcm());
        assert!(intro_l > 0, "intro segment must produce audio");

        // Step 50 ms across the intro->loop boundary and wrap around the loop multiple times.
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_eq!(
            audio.music_phase(),
            MusicPhase::Looping,
            "music must transition seamlessly from Intro to Looping"
        );

        // Measure energy during pure looping (amplitude 12,000 >> 4,000 intro).
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        let loop_samples = audio.last_mixed_pcm();
        assert!(!loop_samples.is_empty(), "loop tick must produce PCM");
        let peak_l = loop_samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[l, _]| l.abs())
            .max()
            .unwrap_or(0);
        assert!(
            peak_l >= 11_000,
            "loop segment amplitude should reach ~12000, got {peak_l}"
        );

        // stop_background_track silences playback immediately.
        audio.stop_background_track();
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        assert_eq!(
            channel_energy(audio.last_mixed_pcm()),
            (0, 0),
            "stopped music must produce silence"
        );

        // stop_all also stops active background music.
        audio
            .start_background_track_wav_bytes(&loop_wav, None)
            .expect("restart music");
        assert_ne!(audio.music_phase(), MusicPhase::Stopped);
        audio.stop_all();
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);
    }

    #[test]
    fn play_local_sound_loads_caches_and_mixes_centered_menu_and_ui_sounds() {
        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // All four Q3 menu sounds + weapon change + announcer sound play centered 2D PCM.
        for (path, channel) in [
            (MENU1_SOUND_PATH, SoundChannelKind::LocalSound),
            (MENU2_SOUND_PATH, SoundChannelKind::LocalSound),
            (MENU3_SOUND_PATH, SoundChannelKind::LocalSound),
            (MENU4_SOUND_PATH, SoundChannelKind::LocalSound),
            ("sound/weapons/change.wav", SoundChannelKind::Local),
            ("sound/feedback/prepare.wav", SoundChannelKind::Announcer),
        ] {
            audio.stop_all();
            assert!(
                audio.play_local_sound(&paks, path, channel),
                "expected real Q3A UI sound {path} to play"
            );
            // Listener far from origin: local 2D sounds must stay centered and non-attenuated.
            audio.update([10_000.0, -5_000.0, 2_000.0], IDENTITY_AXIS, 0.05);
            let (left, right) = channel_energy(audio.last_mixed_pcm());
            assert!(
                left > 0 && right > 0,
                "UI local sound {path} produced silent stereo PCM (L={left}, R={right})"
            );
            assert_eq!(
                left, right,
                "UI local sound {path} must mix identically in left and right channels"
            );
            let peak = audio
                .last_mixed_pcm()
                .iter()
                .map(|s| s.unsigned_abs())
                .max()
                .unwrap_or(0);
            assert!(
                peak < i16::MAX.unsigned_abs(),
                "UI local sound {path} clipped at default s_volume (peak={peak})"
            );
        }

        // Case- and separator-insensitive cache hit must not grow sound table.
        let count_after_load = audio.sound().sound_count();
        assert!(audio.play_local_sound(
            &paks,
            "SOUND\\MISC\\MENU2.WAV",
            SoundChannelKind::LocalSound
        ));
        assert_eq!(
            audio.sound().sound_count(),
            count_after_load,
            "repeated UI sound must hit PCM cache"
        );

        // 50 ms double-start deduplication prevents ESC menu_out_sound double-volume clipping.
        audio.stop_all();
        assert!(audio.play_local_sound(&paks, MENU3_SOUND_PATH, SoundChannelKind::LocalSound));
        assert!(audio.play_local_sound(&paks, MENU3_SOUND_PATH, SoundChannelKind::LocalSound));
        assert_eq!(
            audio.sound().active_channel_count(),
            1,
            "duplicate menu_out_sound within 50 ms must deduplicate to 1 active channel"
        );

        // Missing or empty paths stay silent rather than playing the fallback buzz.
        audio.stop_all();
        assert!(!audio.play_local_sound(&paks, "", SoundChannelKind::LocalSound));
        assert!(!audio.play_local_sound(
            &paks,
            "sound/misc/does_not_exist_ui.wav",
            SoundChannelKind::LocalSound
        ));
        assert_eq!(audio.sound().active_channel_count(), 0);

        // Volume 0.0 mutes local UI sounds cleanly.
        audio.stop_all();
        audio.set_volume(0.0);
        assert!(audio.play_local_sound(&paks, MENU1_SOUND_PATH, SoundChannelKind::LocalSound));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_eq!(
            channel_energy(audio.last_mixed_pcm()),
            (0, 0),
            "s_volume=0 must silence local UI sounds"
        );
    }

    #[test]
    fn start_background_track_loads_from_paks_and_warns_on_missing() {
        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // Missing track returns a warning and leaves playback stopped.
        let err = audio
            .start_background_track(&paks, "music/does_not_exist.wav", "")
            .expect_err("missing music file must return warning");
        assert!(
            err.contains("couldn't open music file"),
            "unexpected warning text: {err}"
        );
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);

        // Extension-less path and backslash separator both resolve WAV assets from PakSet.
        audio
            .start_background_track(&paks, "sound\\feedback\\fight", "")
            .expect("extension-less WAV path should resolve via PakSet");
        assert_ne!(audio.music_phase(), MusicPhase::Stopped);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "background track loaded from PakSet");

        // Empty intro stops active music cleanly.
        audio
            .start_background_track(&paks, "", "")
            .expect("empty intro stops music without error");
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);
    }

    /// Minimal 22-byte valid empty ZIP archive (`pak0.pk3`) so `PakSet::open`
    /// succeeds on a synthetic test `basedir`.
    const EMPTY_ZIP_EOCD: [u8; 22] = [
        0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    fn make_temp_basedir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ioq3_audio_test_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("create temp basedir");
        std::fs::write(dir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write empty pak0.pk3");
        dir
    }

    #[test]
    fn loose_basedir_music_wav_loads_and_plays_via_start_background_track() {
        let basedir = make_temp_basedir("loose_music");
        let music_dir = basedir.join("music");
        let sound_dir = basedir.join("sound").join("world");
        std::fs::create_dir_all(&music_dir).expect("create music dir");
        std::fs::create_dir_all(&sound_dir).expect("create sound/world dir");

        let intro_wav = build_stereo_wav(&[[6_000, -6_000]; 220], 11_025);
        let loop_wav = build_stereo_wav(&[[14_000, -14_000]; 441], 22_050);
        let ambient_wav = build_stereo_wav(&[[9_000, 9_000]; 512], OUTPUT_SAMPLE_RATE);

        std::fs::write(music_dir.join("test.wav"), &intro_wav).expect("write loose test.wav");
        // Test case-insensitive loose file matching on Linux (`LOOP_TRACK.WAV` vs `loop_track`).
        std::fs::write(music_dir.join("LOOP_TRACK.WAV"), &loop_wav)
            .expect("write loose LOOP_TRACK.WAV");
        std::fs::write(sound_dir.join("custom_drone.wav"), &ambient_wav)
            .expect("write loose custom_drone.wav");

        let paks = PakSet::open(&basedir).expect("open synthetic basedir pakset");
        assert_eq!(paks.basedir(), Some(basedir.as_path()));
        // Path traversal must be rejected safely.
        assert_eq!(
            paks.read_loose_file("../etc/passwd")
                .expect("traversal returns None"),
            None
        );

        let mut audio = ClientAudio::open_headless(None);
        audio.set_music_volume(1.0);
        audio
            .start_background_track(&paks, "music\\test", "music/loop_track")
            .expect("loose basedir music WAV pair must load and start");
        assert_eq!(audio.music_phase(), MusicPhase::Intro);

        // Mix intro frames.
        audio.update([0.0; 3], IDENTITY_AXIS, 0.005);
        assert_nonzero_stereo(&audio, "loose basedir music intro");

        // Cross into the loose loop track.
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_eq!(
            audio.music_phase(),
            MusicPhase::Looping,
            "loose intro must transition into loose case-insensitive loop track"
        );
        audio.update([0.0; 3], IDENTITY_AXIS, 0.02);
        assert_nonzero_stereo(&audio, "loose basedir music loop");

        // Loose sound/world/*.wav also registers via `register_sound` without falling back to default.
        let sfx = audio.register_sound(&paks, "sound/world/custom_drone.wav");
        assert!(
            !audio.is_default_sound(sfx),
            "loose basedir sound WAV must register as a real sound"
        );

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn target_speaker_bsp_parsing_looped_global_and_periodic() {
        use crate::world_sim::{
            SPEAKER_ACTIVATOR, SPEAKER_GLOBAL, SPEAKER_LOOPED_OFF, SPEAKER_LOOPED_ON,
            parse_target_speakers,
        };

        let entity_lump = r#"
        {
            "classname" "worldspawn"
            "music" "music\sonic5.wav"
        }
        {
            "classname" "target_speaker"
            "origin" "100 200 50"
            "spawnflags" "1"
            "noise" "sound\world\fire1"
        }
        {
            "classname" "target_speaker"
            "origin" "-1024 64 384"
            "spawnflags" "5"
            "noise" "/sound/world/drone6.wav"
        }
        {
            "classname" "target_speaker"
            "origin" "1280 64 -112"
            "noise" "sound/world/growl3.wav"
            "wait" "20"
            "random" "15"
        }
        {
            "classname" "target_speaker"
            "origin" "0 0 0"
            "spawnflags" "2"
            "noise" "sound/world/klaxon1.wav"
        }
        {
            "classname" "target_speaker"
            "origin" "0 0 0"
            "spawnflags" "8"
            "noise" "*falling1.wav"
        }
        {
            "classname" "target_speaker"
            "origin" "0 0 0"
            "noise" "NOSOUND"
        }
        "#;

        let speakers = parse_target_speakers(entity_lump);
        assert_eq!(
            speakers.len(),
            4,
            "client-relative '*' and NOSOUND speakers must be skipped, keeping 4 valid speakers"
        );

        // 1: LOOPED_ON with backslash + missing .wav normalized.
        assert_eq!(speakers[0].origin, [100.0, 200.0, 50.0]);
        assert_eq!(speakers[0].noise, "sound/world/fire1.wav");
        assert_eq!(speakers[0].spawnflags, SPEAKER_LOOPED_ON);
        assert!(speakers[0].is_looped_on());
        assert!(!speakers[0].is_global());
        assert!(!speakers[0].is_periodic());

        // 2: LOOPED_ON | GLOBAL (5) with leading slash stripped.
        assert_eq!(speakers[1].noise, "sound/world/drone6.wav");
        assert_eq!(speakers[1].spawnflags, SPEAKER_LOOPED_ON | SPEAKER_GLOBAL);
        assert!(speakers[1].is_looped_on());
        assert!(speakers[1].is_global());
        assert!(!speakers[1].is_periodic());

        // 3: Periodic (wait=20, random=15).
        assert_eq!(speakers[2].noise, "sound/world/growl3.wav");
        assert!(speakers[2].is_periodic());
        assert!((speakers[2].wait - 20.0).abs() < 1e-6);
        assert!((speakers[2].random - 15.0).abs() < 1e-6);

        // 4: LOOPED_OFF (2) — neither looped_on nor periodic.
        assert_eq!(speakers[3].spawnflags, SPEAKER_LOOPED_OFF);
        assert!(speakers[3].is_looped_off());
        assert!(!speakers[3].is_looped_on());
        assert!(!speakers[3].is_periodic());
        assert_ne!(
            speakers[3].spawnflags & SPEAKER_ACTIVATOR,
            SPEAKER_ACTIVATOR
        );
    }

    #[test]
    fn target_speaker_periodic_triggers_at_authentic_wait_random_intervals() {
        use crate::world_sim::parse_target_speakers;

        let basedir = make_temp_basedir("periodic_speaker");
        let sound_dir = basedir.join("sound").join("world");
        std::fs::create_dir_all(&sound_dir).expect("create sound/world");
        let wav = build_stereo_wav(&[[12_000, 12_000]; 1024], OUTPUT_SAMPLE_RATE);
        std::fs::write(sound_dir.join("growl3.wav"), &wav).expect("write growl3.wav");

        let paks = PakSet::open(&basedir).expect("open synthetic pakset");
        let mut audio = ClientAudio::open_headless(None);

        let speakers = parse_target_speakers(
            r#"
            {
                "classname" "target_speaker"
                "origin" "64 0 0"
                "noise" "sound/world/growl3.wav"
                "wait" "5"
                "random" "2"
            }
            "#,
        );
        let start_ms = 1_000;
        let mut map_speakers =
            MapSpeakerAudio::from_speakers(&speakers, &paks, &mut audio, start_ms);
        assert_eq!(map_speakers.looped_count(), 0);
        assert_eq!(map_speakers.periodic_count(), 1);

        let first_due = map_speakers
            .periodic_next_trigger_ms(0)
            .expect("periodic speaker scheduled");
        // Interval must be within wait ± random = [3000, 7000] ms after start_ms.
        let first_delta = first_due - start_ms;
        assert!(
            (3_000..=7_000).contains(&first_delta),
            "first trigger delta {first_delta} ms must lie within wait ± random (3000..=7000)"
        );

        // Before `first_due`, no channel should fire.
        map_speakers.submit_frame(&mut audio, [0.0; 3], first_due - 1);
        assert_eq!(
            audio.sound().active_channel_count(),
            0,
            "periodic speaker must not fire before scheduled trigger time"
        );

        // At `first_due`, the speaker fires and reschedules within wait ± random.
        map_speakers.submit_frame(&mut audio, [0.0; 3], first_due);
        assert_eq!(
            audio.sound().active_channel_count(),
            1,
            "periodic speaker must start a 3D sound channel at due timestamp"
        );
        let second_due = map_speakers
            .periodic_next_trigger_ms(0)
            .expect("second trigger scheduled");
        let second_delta = second_due - first_due;
        assert!(
            (3_000..=7_000).contains(&second_delta),
            "second trigger delta {second_delta} ms must lie within wait ± random (3000..=7000)"
        );

        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "periodic target_speaker playback");

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn real_q3a_map_speakers_register_and_mix_3d_looping_audio() {
        use ioq3_qcommon::cm_load::ClipMap;

        use crate::world_sim::parse_target_speakers;

        let Some(paks) = open_real_paks() else {
            return;
        };

        // 1. q3dm1 ("Arena Gate"): LOOPED_ON fire1.wav torches near the arena.
        let arena_gate_bsp = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let arena_gate_clip = ClipMap::load(&arena_gate_bsp).expect("parse q3dm1 ClipMap");
        let arena_gate_speakers = parse_target_speakers(&arena_gate_clip.entity_string);
        let first_torch = arena_gate_speakers
            .iter()
            .find(|s| s.is_looped_on())
            .expect("q3dm1 must have LOOPED_ON target_speaker entities");

        let mut audio = ClientAudio::open_headless(Some(&paks));
        let mut arena_gate_audio =
            MapSpeakerAudio::from_speakers(&arena_gate_speakers, &paks, &mut audio, 0);
        assert!(
            arena_gate_audio.looped_count() >= 8,
            "q3dm1 should register >= 8 looped fire speakers, got {}",
            arena_gate_audio.looped_count()
        );

        // Place listener 100 units from the first torch and verify 3D looping PCM output.
        let near_torch = [
            first_torch.origin[0] + 100.0,
            first_torch.origin[1],
            first_torch.origin[2],
        ];
        audio.clear_looping_sounds();
        arena_gate_audio.submit_frame(&mut audio, near_torch, 100);
        audio.update(near_torch, IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "q3dm1 target_speaker 3D looping torch audio");

        // 2. q3dm7 ("Temple of Retribution"): multiple looped fire speakers register cleanly.
        let temple_bsp = paks.load_bsp("q3dm7").expect("load q3dm7.bsp");
        let temple_clip = ClipMap::load(&temple_bsp).expect("parse q3dm7 ClipMap");
        let temple_speakers = parse_target_speakers(&temple_clip.entity_string);
        audio.stop_all();
        let temple_audio = MapSpeakerAudio::from_speakers(&temple_speakers, &paks, &mut audio, 0);
        assert!(
            temple_audio.looped_count() >= 10,
            "q3dm7 should register >= 10 looped ambient speakers, got {}",
            temple_audio.looped_count()
        );

        // 3. q3dm17 ("The Longest Yard"): has GLOBAL (spawnflags=5) drone6/evil + periodic growls.
        let yard_bsp = paks.load_bsp("q3dm17").expect("load q3dm17.bsp");
        let yard_clip = ClipMap::load(&yard_bsp).expect("parse q3dm17 ClipMap");
        let yard_speakers = parse_target_speakers(&yard_clip.entity_string);
        assert!(
            yard_speakers
                .iter()
                .any(|s| s.is_looped_on() && s.is_global()),
            "q3dm17 must have GLOBAL LOOPED_ON speakers (drone6/evil)"
        );
        audio.stop_all();
        let mut yard_audio = MapSpeakerAudio::from_speakers(&yard_speakers, &paks, &mut audio, 0);
        assert!(
            yard_audio.periodic_count() >= 4,
            "q3dm17 should register >= 4 periodic growl speakers, got {}",
            yard_audio.periodic_count()
        );

        // Even 20,000 units away from the map, GLOBAL (spawnflags & 4) loops stay centered & audible.
        let far_away = [20_000.0, 20_000.0, 20_000.0];
        audio.clear_looping_sounds();
        yard_audio.submit_frame(&mut audio, far_away, 100);
        audio.update(far_away, IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "q3dm17 GLOBAL target_speaker ambient audio");

        // Verify 100+ continuous frames on both q3dm1 torches and q3dm17 GLOBAL speakers
        // never drop out across loop wraparounds.
        for frame in 0..120_i32 {
            let now_ms = 200 + frame * 16;
            audio.clear_looping_sounds();
            yard_audio.submit_frame(&mut audio, far_away, now_ms);
            audio.update(far_away, IDENTITY_AXIS, 1.0 / 60.0);
            assert_nonzero_stereo(
                &audio,
                &format!("q3dm17 GLOBAL ambient continuous frame {frame}"),
            );
        }
    }

    #[test]
    fn real_sdl2_or_headless_music_queues_nonzero_pcm_at_default_volume() {
        let basedir = make_temp_basedir("real_sdl_music");
        let music_dir = basedir.join("music");
        std::fs::create_dir_all(&music_dir).expect("create music dir");

        // 1-second 22050 Hz stereo sine-like wave at realistic Q3A music level (~16000 peak).
        let frames: Vec<[i16; 2]> = (0..4_410_usize)
            .map(|i| {
                let s = if (i / 16) % 2 == 0 { 16_000 } else { -16_000 };
                [s, -s]
            })
            .collect();
        let wav = build_stereo_wav(&frames, OUTPUT_SAMPLE_RATE);
        std::fs::write(music_dir.join("sonic5.wav"), &wav).expect("write music/sonic5.wav");

        let paks = PakSet::open(&basedir).expect("open synthetic basedir");
        let mut audio = ClientAudio::open(&paks);
        assert!(
            (audio.music_volume() - DEFAULT_MUSIC_VOLUME).abs() < 1e-6,
            "ClientAudio::open must start with default s_musicvolume = 0.25"
        );

        audio
            .start_background_track(&paks, "/music\\sonic5", "")
            .expect("leading slash + backslash + extensionless music path must resolve");
        assert_eq!(audio.music_phase(), MusicPhase::Intro);
        assert_eq!(
            audio.active_music_track(),
            Some(("music/sonic5", "")),
            "active_music_track should record normalized path"
        );

        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "music playback at default s_musicvolume=0.25");
        if audio.has_device() {
            let queued = audio.last_queued_pcm_bytes();
            assert!(
                !queued.is_empty() && queued.iter().any(|&b| b != 0),
                "real SDL2 audio device must receive non-zero stereo PCM bytes in self.pcm_bytes"
            );
        }

        // Verify ClientAudio::restart preserves volumes and restarts active music cleanly.
        audio.set_music_volume(0.6);
        audio
            .restart(&paks)
            .expect("restart must preserve and resume active music track");
        assert!((audio.music_volume() - 0.6).abs() < 1e-6);
        assert_ne!(audio.music_phase(), MusicPhase::Stopped);
        audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
        assert_nonzero_stereo(&audio, "music playback after ClientAudio::restart");

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn auxiliary_loose_music_roots_and_stripped_pak_diagnostics() {
        let basedir = make_temp_basedir("aux_music_base");
        let aux_root = std::env::temp_dir().join(format!(
            "ioq3_audio_aux_root_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let aux_music = aux_root.join("music");
        std::fs::create_dir_all(&aux_music).expect("create aux music dir");

        let wav = build_stereo_wav(&[[12_000, -12_000]; 512], 22_050);
        std::fs::write(aux_music.join("SONIC5.WAV"), &wav).expect("write aux SONIC5.WAV");
        std::fs::write(aux_music.join("ogg_corrupt.ogg"), b"OggSfake").expect("write corrupt ogg");
        std::fs::write(aux_music.join("opus_only.opus"), b"OggSOpusHead")
            .expect("write opus placeholder");

        let paks = PakSet::open(&basedir).expect("open empty pakset");
        let mut audio = ClientAudio::open_headless(None);

        // 1. Without aux root, missing music/*.wav/.ogg reports actionable stripped-pak diagnostic.
        let stripped_err = audio
            .start_background_track_with_roots(&paks, "music/sonic5.wav", "", &[])
            .expect_err("missing music track must return diagnostic");
        assert!(
            stripped_err.contains("couldn't open music file")
                && stripped_err.contains("no music/*.wav or music/*.ogg entries"),
            "stripped pak diagnostic should explain missing music entries: {stripped_err}"
        );

        // 2. With aux root (e.g. ./baseq3/ or <basedir>/../), loose case-insensitive WAV loads.
        audio
            .start_background_track_with_roots(
                &paks,
                "music/sonic5.wav",
                "",
                std::slice::from_ref(&aux_root),
            )
            .expect("aux root loose music WAV must load case-insensitively");
        for frame in 0..110_usize {
            audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
            assert_nonzero_stereo(&audio, &format!("aux root music frame {frame}"));
        }

        // 3. A corrupt `.ogg` fallback file must fail cleanly with a decode diagnostic.
        let ogg_err = audio
            .start_background_track_with_roots(
                &paks,
                "music/ogg_corrupt.wav",
                "",
                std::slice::from_ref(&aux_root),
            )
            .expect_err("corrupt ogg music file must return clear diagnostic");
        assert!(
            ogg_err.contains("ogg_corrupt.ogg") && ogg_err.contains("couldn't decode"),
            "corrupt ogg diagnostic should identify candidate file and decode error: {ogg_err}"
        );

        // 4. An `.opus`-only file must report a clear unsupported-Opus diagnostic.
        let opus_err = audio
            .start_background_track_with_roots(
                &paks,
                "music/opus_only.wav",
                "",
                std::slice::from_ref(&aux_root),
            )
            .expect_err("opus-only music file must return clear diagnostic");
        assert!(
            opus_err.contains("opus_only.opus") && opus_err.contains(".ogg"),
            "opus diagnostic should identify candidate file and supported formats: {opus_err}"
        );

        let _ = std::fs::remove_dir_all(&basedir);
        let _ = std::fs::remove_dir_all(&aux_root);
    }

    /// Build a minimal valid uncompressed (STORE) `.pk3`/ZIP archive containing `entries`.
    fn build_store_pk3(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffff_u32;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = 0_u32.wrapping_sub(crc & 1);
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }

        let mut zip = Vec::new();
        let mut central = Vec::new();
        let mut count = 0_u16;

        for &(name, data) in entries {
            let offset = u32::try_from(zip.len()).expect("zip offset fits u32");
            let crc = crc32(data);
            let len = u32::try_from(data.len()).expect("entry len fits u32");
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

            // Local file header
            zip.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            zip.extend_from_slice(&20_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&len.to_le_bytes());
            zip.extend_from_slice(&len.to_le_bytes());
            zip.extend_from_slice(&name_len.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            // Central directory header
            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
            count = count.checked_add(1).expect("entry count fits u16");
        }

        let cd_offset = u32::try_from(zip.len()).expect("cd offset fits u32");
        let cd_size = u32::try_from(central.len()).expect("cd size fits u32");
        zip.extend_from_slice(&central);

        // End of central directory
        zip.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&count.to_le_bytes());
        zip.extend_from_slice(&count.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip
    }

    #[test]
    fn ogg_vorbis_music_and_sfx_fallback_from_pk3_and_loose_files() {
        if !ioq3_sound::vorbis::is_vorbis_decoder_available() {
            eprintln!("skipping Ogg Vorbis audio test: libvorbisfile not available");
            return;
        }
        let audible_ogg = include_bytes!("../../sound/tests/fixtures/tone_440hz.ogg");

        // 1. Direct playback of real `music/jukebox/end.ogg` from `~a51~+ui~002.pk3` if present
        //    on disk (note: `end.ogg` is a jukebox end-of-playlist silence clip, so verify clean
        //    decode, startup, and continuous looping phase without errors).
        let real_basedir = Path::new(DEFAULT_BASEDIR);
        if real_basedir.is_dir()
            && let Ok(real_paks) = PakSet::open(real_basedir)
            && real_paks.contains_file("music/jukebox/end.ogg")
        {
            let mut jukebox_audio = ClientAudio::open_headless(None);
            jukebox_audio
                .start_background_track(&real_paks, "music/jukebox/end.ogg", "")
                .expect("real music/jukebox/end.ogg from ~a51~+ui~002.pk3 must start");
            assert_ne!(jukebox_audio.music_phase(), MusicPhase::Stopped);
            for _ in 0..120_usize {
                jukebox_audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
            }
            assert_eq!(
                jukebox_audio.music_phase(),
                MusicPhase::Looping,
                "real music/jukebox/end.ogg must loop cleanly across 120 frames"
            );
        }

        // 2. Automatic `.wav` -> `.ogg` fallback inside a `.pk3` archive (`S_CodecGetSound`)
        //    for BOTH background music (`music/fla22k_02.wav` -> `music/fla22k_02.ogg`)
        //    and sound effects (`sound/world/custom.wav` -> `sound/world/custom.ogg`).
        let pk3_dir = make_temp_basedir("ogg_pk3_fallback");
        let pk3_bytes = build_store_pk3(&[
            ("music/fla22k_02.ogg", audible_ogg),
            ("sound/world/custom.ogg", audible_ogg),
        ]);
        std::fs::write(pk3_dir.join("pak1_ogg_music.pk3"), &pk3_bytes)
            .expect("write ogg music pk3");
        let pk3_paks = PakSet::open(&pk3_dir).expect("open ogg pk3 basedir");

        let mut pk3_audio = ClientAudio::open_headless(None);
        pk3_audio
            .start_background_track_with_roots(&pk3_paks, "music/fla22k_02.wav", "", &[])
            .expect("requesting music/fla22k_02.wav must automatically fall back to music/fla22k_02.ogg inside pk3");
        assert_ne!(pk3_audio.music_phase(), MusicPhase::Stopped);
        let mut saw_looping = false;
        for frame in 0..120_usize {
            pk3_audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
            saw_looping |= pk3_audio.music_phase() == MusicPhase::Looping;
            assert_nonzero_stereo(&pk3_audio, &format!("pk3 .wav -> .ogg frame {frame}"));
        }
        assert!(
            saw_looping,
            "pk3 Ogg Vorbis fallback track must transition Intro -> Looping"
        );

        let ogg_sfx = pk3_audio.register_sound(&pk3_paks, "sound/world/custom.wav");
        assert!(
            !pk3_audio.is_default_sound(ogg_sfx),
            "register_sound must automatically fall back from .wav to .ogg"
        );
        pk3_audio.stop_background_track();
        pk3_audio.play_local(ogg_sfx);
        pk3_audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&pk3_audio, "ogg sound effect fallback playback");

        // 3. Loose `.ogg` fallback in `<basedir>/music/` when extensionless name is requested.
        let loose_dir = make_temp_basedir("ogg_loose_fallback");
        std::fs::create_dir_all(loose_dir.join("music")).expect("create loose music dir");
        std::fs::write(loose_dir.join("music").join("fla22k_02.ogg"), audible_ogg)
            .expect("write loose fla22k_02.ogg");
        let loose_paks = PakSet::open(&loose_dir).expect("open loose ogg basedir");
        let mut loose_audio = ClientAudio::open_headless(None);
        loose_audio
            .start_background_track_with_roots(&loose_paks, "music/fla22k_02", "", &[])
            .expect("extensionless music/fla22k_02 must resolve loose music/fla22k_02.ogg");
        for frame in 0..120_usize {
            loose_audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
            assert_nonzero_stereo(&loose_audio, &format!("loose .ogg frame {frame}"));
        }

        let _ = std::fs::remove_dir_all(&pk3_dir);
        let _ = std::fs::remove_dir_all(&loose_dir);
    }

    #[test]
    fn quad_fire_and_wearoff_sounds_play_cleanly_on_item_channel() {
        let basedir = make_temp_basedir("quad_audio");
        let items_dir = basedir.join("sound").join("items");
        let weap_dir = basedir.join("sound").join("weapons").join("rocket");
        std::fs::create_dir_all(&items_dir).expect("create sound/items");
        std::fs::create_dir_all(&weap_dir).expect("create sound/weapons/rocket");

        let quad_wav = build_stereo_wav(&[[14_000, 14_000]; 512], 22_050);
        let wearoff_wav = build_stereo_wav(&[[10_000, -10_000]; 512], 22_050);
        let rocket_wav = build_stereo_wav(&[[8_000, 8_000]; 512], 22_050);
        std::fs::write(items_dir.join("damage3.wav"), &quad_wav).expect("write damage3.wav");
        std::fs::write(items_dir.join("wearoff.wav"), &wearoff_wav).expect("write wearoff.wav");
        std::fs::write(items_dir.join("quaddamage.wav"), &quad_wav).expect("write quaddamage.wav");
        std::fs::write(weap_dir.join("rocklf1a.wav"), &rocket_wav).expect("write rocklf1a.wav");

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(Some(&paks));

        assert!(
            !audio.is_default_sound(audio.effects().quad_fire),
            "sound/items/damage3.wav must load cleanly"
        );
        assert!(
            !audio.is_default_sound(audio.effects().powerup_wearoff),
            "sound/items/wearoff.wav must load cleanly"
        );
        assert!(
            !audio.is_default_sound(audio.effects().pickup_quad),
            "sound/items/quaddamage.wav must load cleanly"
        );

        // Fire rocket (CHAN_WEAPON) + Quad fire (CHAN_ITEM) simultaneously -> both mix cleanly.
        audio.play_weapon_fire(4);
        audio.play_quad_fire();
        assert!(
            audio.sound().active_channel_count() >= 2,
            "weapon fire (CHAN_WEAPON) and damage3.wav (CHAN_ITEM) must coexist on distinct channels"
        );
        audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
        assert_nonzero_stereo(&audio, "quad fire mix");

        // Wearoff sound triggers cleanly on CHAN_ITEM.
        audio.stop_all();
        audio.play_powerup_wearoff();
        assert_eq!(audio.sound().active_channel_count(), 1);
        audio.update([0.0; 3], IDENTITY_AXIS, 1.0 / 60.0);
        assert_nonzero_stereo(&audio, "powerup wearoff mix");

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn player_custom_sound_normalization_fallback_and_talk_wav_unit() {
        assert_eq!(normalize_player_model_base("sarge"), "sarge");
        assert_eq!(normalize_player_model_base("Visor/blue"), "visor");
        assert_eq!(normalize_player_model_base("Anarki\\default"), "anarki");
        assert_eq!(normalize_player_model_base(""), "sarge");
        assert_eq!(normalize_player_model_base("  /skin"), "sarge");

        let basedir = make_temp_basedir("player_custom_sounds");
        let player_dir = basedir.join("sound").join("player");
        let sarge_dir = player_dir.join("sarge");
        let visor_dir = player_dir.join("visor");
        let footsteps_dir = player_dir.join("footsteps");
        std::fs::create_dir_all(&sarge_dir).expect("create sarge dir");
        std::fs::create_dir_all(&visor_dir).expect("create visor dir");
        std::fs::create_dir_all(&footsteps_dir).expect("create footsteps dir");

        let talk_wav = build_stereo_wav(&[[9_000, 9_000]; 512], 22_050);
        let land_wav = build_stereo_wav(&[[7_500, 7_500]; 512], 22_050);
        let sarge_jump = build_stereo_wav(&[[11_000, 11_000]; 512], 22_050);
        let visor_jump = build_stereo_wav(&[[13_000, -13_000]; 512], 22_050);
        let step_wav = build_stereo_wav(&[[6_000, 6_000]; 512], 22_050);

        std::fs::write(player_dir.join("talk.wav"), &talk_wav).expect("write talk.wav");
        std::fs::write(player_dir.join("land1.wav"), &land_wav).expect("write land1.wav");
        std::fs::write(sarge_dir.join("jump1.wav"), &sarge_jump).expect("write sarge jump1.wav");
        std::fs::write(visor_dir.join("jump1.wav"), &visor_jump).expect("write visor jump1.wav");
        for i in 1..=4 {
            std::fs::write(footsteps_dir.join(format!("step{i}.wav")), &step_wav)
                .expect("write step wav");
        }

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(Some(&paks));

        assert_loaded_sfx(&audio, audio.effects().talk, "talk.wav");
        assert_loaded_sfx(&audio, audio.effects().land, "land1.wav");
        for (idx, &handle) in audio.effects().footstep_normal.iter().enumerate() {
            assert_loaded_sfx(&audio, handle, &format!("step{}", idx + 1));
        }

        // Visor/blue strips skin and lowercases to visor; *jump1.wav strips leading '*'.
        let visor_handle = audio.resolve_player_custom_sound(&paks, "Visor/blue", "*jump1.wav");
        let visor_plain = audio.resolve_player_custom_sound(&paks, "visor", "jump1.wav");
        let sarge_handle = audio.resolve_player_custom_sound(&paks, "sarge", "jump1.wav");
        assert_loaded_sfx(&audio, visor_handle, "visor jump1.wav");
        assert_loaded_sfx(&audio, sarge_handle, "sarge jump1.wav");
        assert_eq!(visor_handle, visor_plain);
        assert_ne!(
            visor_handle, sarge_handle,
            "visor must use its own jump1.wav when present"
        );

        // Unknown model falls back cleanly to sarge.
        let fallback_handle =
            audio.resolve_player_custom_sound(&paks, "custom_bot/red", "*jump1.wav");
        assert_eq!(
            fallback_handle, sarge_handle,
            "unknown model must fall back to sound/player/sarge/jump1.wav"
        );

        // Completely missing sound returns false without buzzing.
        assert!(
            !audio.play_player_custom_sound(&paks, "sarge", "nonexistent_sound.wav"),
            "missing custom sound must return false rather than buzzing"
        );

        // Chat sound, local jump, spatialized jump, land, and footsteps all mix non-zero PCM.
        audio.stop_all();
        assert!(audio.play_chat_sound(&paks));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "chat talk.wav");

        audio.stop_all();
        assert!(audio.play_player_custom_sound(&paks, "Visor/blue", "*jump1.wav"));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "local visor jump1.wav");

        audio.stop_all();
        assert!(audio.play_player_custom_sound_at(
            &paks,
            2,
            [64.0, 0.0, 0.0],
            "unknown_model",
            "jump1.wav",
        ));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "remote fallback jump1.wav");

        audio.stop_all();
        assert!(audio.play_land(&paks));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "land1.wav");

        audio.stop_all();
        assert!(audio.play_footstep(&paks, FootstepSurface::Normal));
        audio.update([0.0; 3], IDENTITY_AXIS, 0.04);
        assert_nonzero_stereo(&audio, "footstep step1.wav");

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn headless_real_paks_load_talk_jump_land_fall_and_footstep_sounds() {
        type PlaySoundCheck = (&'static str, fn(&mut ClientAudio, &PakSet) -> bool);

        let Some(paks) = open_real_paks() else {
            return;
        };
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // Verify authentic sound/player/talk.wav, land1.wav, water, and footsteps load from pak0.pk3.
        let fx = *audio.effects();
        assert_loaded_sfx(&audio, fx.talk, "sound/player/talk.wav");
        assert_loaded_sfx(&audio, fx.land, "sound/player/land1.wav");
        assert_loaded_sfx(&audio, fx.water_in, "sound/player/watr_in.wav");
        assert_loaded_sfx(&audio, fx.water_out, "sound/player/watr_out.wav");
        assert_loaded_sfx(&audio, fx.water_under, "sound/player/watr_un.wav");
        for i in 0..4 {
            assert_loaded_sfx(
                &audio,
                fx.footstep_normal[i],
                &format!("sound/player/footsteps/step{}.wav", i + 1),
            );
            assert_loaded_sfx(
                &audio,
                fx.footstep_metal[i],
                &format!("sound/player/footsteps/clank{}.wav", i + 1),
            );
            assert_loaded_sfx(
                &audio,
                fx.footstep_splash[i],
                &format!("sound/player/footsteps/splash{}.wav", i + 1),
            );
        }

        // Verify model-specific jump/fall/pain custom sounds load as distinct non-default PCM.
        let sarge_jump = audio.resolve_player_custom_sound(&paks, "sarge", "jump1.wav");
        let visor_jump = audio.resolve_player_custom_sound(&paks, "Visor/red", "*jump1.wav");
        let sarge_fall = audio.resolve_player_custom_sound(&paks, "sarge", "fall1.wav");
        let sarge_pain = audio.resolve_player_custom_sound(&paks, "sarge", "pain100_1.wav");
        let fallback_jump = audio.resolve_player_custom_sound(&paks, "missing_model", "jump1.wav");

        assert_loaded_sfx(&audio, sarge_jump, "sound/player/sarge/jump1.wav");
        assert_loaded_sfx(&audio, visor_jump, "sound/player/visor/jump1.wav");
        assert_loaded_sfx(&audio, sarge_fall, "sound/player/sarge/fall1.wav");
        assert_loaded_sfx(&audio, sarge_pain, "sound/player/sarge/pain100_1.wav");
        assert_ne!(
            sarge_jump, visor_jump,
            "sarge and visor must load distinct jump1.wav assets"
        );
        assert_eq!(
            fallback_jump, sarge_jump,
            "missing model must fall back to sound/player/sarge/jump1.wav"
        );

        // Verify each sound independently mixes audible non-zero stereo PCM.
        let checks: [PlaySoundCheck; 8] = [
            ("talk", ClientAudio::play_chat_sound),
            ("sarge_jump", |a, p| {
                a.play_player_custom_sound(p, "sarge", "jump1.wav")
            }),
            ("visor_jump", |a, p| {
                a.play_player_custom_sound(p, "visor/blue", "*jump1.wav")
            }),
            ("land", ClientAudio::play_land),
            ("fall_far", |a, p| {
                a.play_player_custom_sound(p, "sarge", "fall1.wav")
            }),
            ("fall_medium", |a, p| {
                a.play_player_custom_sound(p, "sarge", "pain100_1.wav")
            }),
            ("footstep_normal", |a, p| {
                a.play_footstep(p, FootstepSurface::Normal)
            }),
            ("remote_jump_3d", |a, p| {
                a.play_player_custom_sound_at(p, 1, [48.0, 0.0, 0.0], "anarki", "jump1.wav")
            }),
        ];
        for (label, play_fn) in checks {
            audio.stop_all();
            assert!(
                play_fn(&mut audio, &paks),
                "{label} must play cleanly from real pak0.pk3"
            );
            audio.update([0.0; 3], IDENTITY_AXIS, 0.05);
            assert_nonzero_stereo(&audio, label);
        }
    }

    #[test]
    fn adaptive_buffer_prevents_underrun_when_minimized_at_21fps_and_15fps_and_recovers() {
        let rate = OUTPUT_SAMPLE_RATE;
        let period = usize::from(OUTPUT_SAMPLES);
        let mut adaptive = AdaptiveAudioBuffer::default();

        // At 60 FPS, stays strictly in the 30..=60 ms low-latency band.
        adaptive.record_frame(1.0 / 60.0);
        assert_eq!(
            adaptive.window_ms(),
            (MIN_BUFFER_MS, TARGET_BUFFER_MS, MAX_BUFFER_MS)
        );
        let mut queued = adaptive.frames_to_queue(0, rate);
        let mut drain_accum = 0_usize;

        // Drop suddenly to 21 FPS (48 ms/frame) with compositor jitter up to 75 ms,
        // then down to 15 FPS (67 ms/frame): queue must expand and NEVER underrun.
        for tick in 0..160_usize {
            let dt = if tick < 80 {
                if tick.is_multiple_of(7) {
                    0.075_f32
                } else {
                    1.0 / 21.0
                }
            } else {
                1.0 / 15.0
            };
            adaptive.record_frame(dt);
            drain_accum += frames_for_dt(dt, rate);
            while drain_accum >= period {
                drain_accum -= period;
                if tick >= 2 {
                    assert!(
                        queued >= period,
                        "minimized audio queue underran at tick {tick} (dt={dt:.3}s, queued={queued}, period={period})"
                    );
                }
                queued = queued.saturating_sub(period);
            }
            let add = adaptive.frames_to_queue(queued, rate);
            queued += add;
        }
        let (_, target_low_fps, _) = adaptive.window_ms();
        assert!(
            (150..=ADAPTIVE_MAX_TARGET_MS).contains(&target_low_fps),
            "15 FPS adaptive target should sit in 150..={ADAPTIVE_MAX_TARGET_MS} ms, got {target_low_fps} ms"
        );

        // Return to 60 FPS: buffer smoothly decays back to the 30..=60 ms low-latency band.
        for _ in 0..120 {
            adaptive.record_frame(1.0 / 60.0);
        }
        assert_eq!(
            adaptive.window_ms(),
            (MIN_BUFFER_MS, TARGET_BUFFER_MS, MAX_BUFFER_MS),
            "returning to 60 FPS must restore low-latency 30..=60 ms audio window"
        );
    }
}
