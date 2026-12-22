//! SDL2 window + input host driving the real `ioq3-renderer` (`Q3Renderer<SystemGl>: RefExport`),
//! Quake III Arena 2D HUD, 9-weapon simulation, map triggers/pickups, and 3D SDL2 audio.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use image::{ColorType, ImageFormat};
use ioq3_cgame::cg_draw::{DEFAULT_CENTER_PRINT_TIME, HudToggle};
use ioq3_cgame::cg_ents::position_rotated_entity_on_tag;
use ioq3_cgame::cg_obituary::{ObituaryContext, evaluate_obituary, format_frag_center_print};
use ioq3_cgame::cg_runtime::{
    CgRuntime, CgRuntimeConfig, DrawGunMode as CgDrawGunMode, GibsMode, ItemRenderMode, MarksMode,
    PredictionMode, ScoreboardVisibility, ShadowMode as CgShadowMode,
};
use ioq3_cgame::cg_snapshot::{CS_PLAYERS, ConfigStringTable, strip_chat_escape_chars};
use ioq3_cgame::cg_view::{
    CameraMode, CgViewState, DEFAULT_BOB_PITCH, DEFAULT_BOB_ROLL, DEFAULT_BOB_UP, DEFAULT_FOV,
    DEFAULT_RUN_PITCH, DEFAULT_RUN_ROLL, MAX_FOV, MIN_FOV, STAT_DEAD_YAW, ViewConfig,
    offset_first_person_view,
};
use ioq3_cgame::cg_weapons::CgameEffect;
use ioq3_cgame::cl_keys::{K_CHAR_FLAG, K_SHIFT, K_TAB};
use ioq3_game::bg_misc::bg_evaluate_trajectory;
use ioq3_game::bg_pmove::{
    BUTTON_ATTACK, BUTTON_TALK, BUTTON_USE_HOLDABLE, ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost,
    pmove,
};
use ioq3_game::bg_public::{
    CONTENTS_BODY, CROUCH_HEIGHT, DEAD_HEIGHT, DEFAULT_HEIGHT, EF_FIRING, EV_EVENT_BITS,
    EV_FALL_FAR, EV_FALL_MEDIUM, EV_FALL_SHORT, EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL,
    EV_FOOTWADE, EV_JUMP, EV_JUMP_PAD, EV_SWIM, EV_TAUNT, EV_WATER_CLEAR, EV_WATER_LEAVE,
    EV_WATER_TOUCH, EV_WATER_UNDER, GT_FFA, GT_SINGLE_PLAYER, MINS_Z, MOD_BFG, MOD_BFG_SPLASH,
    MOD_GAUNTLET, MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_LIGHTNING, MOD_MACHINEGUN, MOD_PLASMA,
    MOD_PLASMA_SPLASH, MOD_RAILGUN, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_SHOTGUN, PERS_SCORE,
    PERS_TEAM, PLAYER_WIDTH, PM_DEAD, PM_INTERMISSION, PM_NOCLIP, PM_NORMAL, PM_SPINTERMISSION,
    PMF_DUCKED, PMF_FOLLOW, PMF_RESPAWNED, PW_BATTLESUIT, PW_FLIGHT, PW_HASTE, PW_INVIS, PW_QUAD,
    PW_REGEN, Pmove, RANK_TIED_FLAG, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS,
    TEAM_SPECTATOR, WEAPON_FIRING,
};
use ioq3_game::g_active::{ClientTimers, client_timer_actions};
use ioq3_game::g_bot::{ArenaRoster, BotRoster};
use ioq3_game::g_client::SPAWN_HEALTH_BONUS;
use ioq3_game::g_spawn::{
    parse_entity_lump, should_spawn_entity_for_gametype, spawn_float,
    spawn_map_entities_for_gametype, spawn_vector,
};
use ioq3_game::g_utils::GEntity;
use ioq3_q3ui::server_browser::ServerBrowserState;
use ioq3_q3ui::ui_vm::{
    CS_MOTD, CS_SERVERINFO, CS_SYSTEMINFO, UiBackgroundTrackEvent, UiClientState, UiConnState,
    UiGlConfig, UiVmHost, UiVmRuntime,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{PakSet, default_q3_homepath, resolve_writable_gamedir};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{angle_vectors, angles_to_axis, vector_length, vector_ma};
use ioq3_qcommon::q_shared::Parser;
use ioq3_renderer::flares::{DEFAULT_FLARE_FADE, DEFAULT_FLARE_SIZE, FLARE_STD_COEFF, FlareConfig};
use ioq3_renderer::gl_state::{
    GL_COLOR_BUFFER_BIT, GL_SCISSOR_TEST, GlApi, GlDriverInfo, SystemGl, clear_gl_proc_loader,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use ioq3_renderer::gl_state::{is_valid_gl_proc_ptr, register_gl_proc_loader};
use ioq3_renderer::{
    DynamicLightMode, FullscreenMode, Gl2Settings, MultisampleMode, Q3Renderer, QHandle,
    RF_MINLIGHT, RefDef, RefEntity, RefEntityType, RefExport, RendererBackend, ShadowRenderMode,
    SkyRenderMode, StereoFrame, VertexLightMode,
};
use ioq3_server::sv_loopback::CheatPolicy;
use ioq3_sound::dma::SoundChannelKind;

use crate::audio::{
    ClientAudio, DEFAULT_PLAYER_MODEL, FootstepSurface, MapSpeakerAudio, WATER_IN_SOUND_PATH,
    WATER_OUT_SOUND_PATH, WATER_UNDER_SOUND_PATH, WeaponLoopActivity,
};
use crate::avi_capture::{AviCaptureConfig, AviRecorder, DEFAULT_AVI_FRAME_RATE};
use crate::bots::{
    AddBotError, BotArena, BotChatPace, BotChatPolicy, BotHitResult, BotModelAssets,
    BotStepOutcome, parse_addbot_args, parse_kick_arg,
};
use crate::cgame_vm_bridge::CgameVmResources;
use crate::cinematic::{
    CinematicPlayer, CinematicStatus, STARTUP_INTRO_CINEMATIC, STARTUP_LOGO_CINEMATIC,
    letterbox_4_3_rect, parse_cinematic_args, roq_audio_channel_count,
};
use crate::collision::{Collider, PLAYER_MASK};
use crate::console::{
    ChatPromptAction, ChatPromptMode, ChatPromptState, ConsoleState, HostCommand,
};
use crate::console_font::{
    COLOR_TABLE, SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH, glyph_uv, parse_colored,
};
use crate::demo_play::{ClientDemoPlayer, DemoMode, DemoStepOutcome};
use crate::gamepad::{
    GamepadConfig, GamepadFrameOutput, GamepadInputMode, GamepadWeaponCycle,
    SDL_CONTROLLERDEVICEADDED, SDL_CONTROLLERDEVICEREMOVED, SdlGamepadHost, merge_into_usercmd,
};
use crate::hud::{
    CROSSHAIR_COUNT, CrosshairMode, HudAssets, HudIconMode, HudScoreboardState, HudSnapshot,
    PICKUP_ICON_ARMOR, PICKUP_ICON_HEALTH, PICKUP_ICON_POWERUP_BASE, POWERUP_ICON_COUNT,
    SCORE_NOT_PRESENT, WEAPON_COUNT, WEAPON_SELECT_TIME, compute_crosshair_name_alpha, draw_hud,
    fade_color,
};
use crate::item_models::{
    SIMPLE_ITEM_RADIUS, barrel_model_for_classname, icon_for_classname, model_for_classname,
};
use crate::keybinds::{
    BindDispatchOutcome, ClientKeyBinds, HeldAction, KeyEdge, MovementGait, RunMode, SpeedModifier,
};
use crate::listen_server::{
    ListenServer, ListenServerConfig, is_devmap_command, should_start_listen_server,
};
use crate::mod_loader::{
    ModReloadTargets, PendingFsGameChange, active_gamedir_name, apply_mod_switch,
    open_ui_runtime_with_fallback, parse_game_restart_arg, pending_fs_game_change, switch_mod_paks,
};
use crate::mp_world::{
    MpFrameEvent, MpFreelook, MpGamestateReady, MpNetCvars, MpWeaponCycleDir, MpWorldClient,
    MpWorldConfig, MpZoomState,
};
use crate::net_client::{BindScope, ClientUserInfo, NetSessionState, UdpClientSession};
use crate::oob_admin::{
    AddressFamily, DEFAULT_SERVER_PORT, EMPTY_RCON_PASSWORD_MSG, MISSING_RCON_TARGET_MSG,
    OobAdminClient, SERVER_STATUS_USAGE_MSG, parse_serverstatus_args, resolve_host_addr,
};
use crate::pak_downloader::{
    DownloadStartResult, DownloadStepEvent, DownloadUiProgress, PakDownloadManager,
};
use crate::scoreboard::{
    ScoreboardAssets, ScoreboardForce, ScoreboardState, ScoreboardTrigger, build_mp_snapshot,
    build_offline_snapshot, draw_scoreboard,
};
use crate::server_browser::{MAX_MASTER_SERVERS, ServerBrowserNet};
use crate::touch::{
    CONSOLE_CLOSE_RECT, PerfOverlayMetrics, TouchButton, TouchController, TouchFrameOutput,
    TouchInputMode, TouchUiEvent, draw_console_close_button, draw_perf_overlay, draw_touch_overlay,
    merge_touch_into_usercmd,
};
use crate::ui_3d_scene::{
    UI_VIRTUAL_HEIGHT, UI_VIRTUAL_WIDTH, UiAssetCache, draw_ui_interleaved, ui_virtual_transform,
};
use crate::view_bob::{
    DrawGunMode, FireTrigger, ViewWeaponAnimState, ViewWeaponModels, ViewWeaponParams,
    bob_metrics_from_ps, calc_fov_in_world, powerups_bitmask_from_ps, submit_view_weapon,
};
use crate::voip::{CaptureFlushMode, VoipClient, VoipConfig, VoipPlaybackContext};
use crate::weapons::{
    DEFAULT_TRACER_CHANCE, DEFAULT_TRACER_LENGTH, DEFAULT_TRACER_WIDTH, TracerConfig,
    WallMarksMode, WeaponAssets, WeaponFireModifiers, WeaponSlot, WeaponSystem,
};
use crate::world_sim::{
    ClientConnState, ConnTransition, ConsoleVisibility, DEFAULT_MAX_HEALTH, EscMenuAction,
    ItemCategory, KEYCATCH_UI, MapSpeaker, MenuReconcile, PickedUpItem, UIMENU_INGAME, UIMENU_MAIN,
    UIMENU_NONE, UiCatcherState, UiFullscreenState, UiStartupMode, WorldItem, WorldTriggerSim,
    check_powerup_wearoff_warning, expire_player_powerups, has_active_powerup,
    parse_ui_or_console_command, quad_damage_factor, scale_quad_damage, tick_player_regen,
};

const SDL_INIT_VIDEO: u32 = 0x20;
const SDL_INIT_EVENTS: u32 = 0x4000;
const SDL_WINDOW_FULLSCREEN: u32 = 0x1;
const SDL_WINDOW_OPENGL: u32 = 0x2;
const SDL_WINDOW_SHOWN: u32 = 0x4;
const SDL_WINDOW_BORDERLESS: u32 = 0x10;
const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x1001;
#[cfg(target_os = "ios")]
const SDL_WINDOW_ALLOW_HIGHDPI: u32 = 0x2000;
const SDL_WINDOWPOS_CENTERED: c_int = 0x2fff_0000;
const SDL_GL_RED_SIZE: c_int = 0;
const SDL_GL_GREEN_SIZE: c_int = 1;
const SDL_GL_BLUE_SIZE: c_int = 2;
const SDL_GL_ALPHA_SIZE: c_int = 3;
const SDL_GL_DEPTH_SIZE: c_int = 6;
const SDL_GL_STENCIL_SIZE: c_int = 7;
const SDL_GL_STEREO: c_int = 12;
const SDL_GL_MULTISAMPLEBUFFERS: c_int = 13;
const SDL_GL_MULTISAMPLESAMPLES: c_int = 14;
#[cfg(any(target_os = "android", target_os = "ios"))]
const SDL_GL_CONTEXT_MAJOR_VERSION: c_int = 17;
#[cfg(any(target_os = "android", target_os = "ios"))]
const SDL_GL_CONTEXT_MINOR_VERSION: c_int = 18;
#[cfg(any(target_os = "android", target_os = "ios"))]
const SDL_GL_CONTEXT_PROFILE_MASK: c_int = 21;
#[cfg(any(target_os = "android", target_os = "ios"))]
const SDL_GL_CONTEXT_PROFILE_ES: c_int = 0x0004;
const MAX_MULTISAMPLE_SAMPLES: i32 = 16;
const SDL_QUIT: u32 = 0x100;
const SDL_WINDOWEVENT: u32 = 0x200;
const SDL_WINDOWEVENT_RESIZED: u8 = 5;
const SDL_WINDOWEVENT_SIZE_CHANGED: u8 = 6;
const SDL_WINDOWEVENT_FOCUS_GAINED: u8 = 12;
const SDL_KEYDOWN: u32 = 0x300;
const SDL_KEYUP: u32 = 0x301;
const SDL_MOUSEMOTION: u32 = 0x400;
const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
const SDL_MOUSEBUTTONUP: u32 = 0x402;
const SDL_MOUSEWHEEL: u32 = 0x403;
const SDL_FINGERDOWN: u32 = 0x700;
const SDL_FINGERUP: u32 = 0x701;
const SDL_FINGERMOTION: u32 = 0x702;
const SDL_TOUCH_MOUSEID: u32 = u32::MAX;
const SDL_TEXTINPUT: u32 = 0x303;
const SDLK_INSERT: i32 = 0x4000_0049;
const SDLK_KP_0: i32 = 0x4000_0062;
const SDLK_AC_BACK: i32 = 0x4000_010e;
const SDL_KMOD_NUM: u16 = 0x1000;
const UI_CTRL_V_CHAR: i32 = 22;
const DEFAULT_M_PITCH: f32 = 0.022;
const DEFAULT_M_YAW: f32 = 0.022;
const Q3CONFIG_PATH: &str = "q3config.cfg";

/// Authentic ioquake3 builtin video mode table (`r_vidModes[]` in `code/renderergl1/tr_init.c`).
const R_MODES: [(i32, i32); 12] = [
    (320, 240),   // Mode  0
    (400, 300),   // Mode  1
    (512, 384),   // Mode  2
    (640, 480),   // Mode  3
    (800, 600),   // Mode  4
    (960, 720),   // Mode  5
    (1024, 768),  // Mode  6
    (1152, 864),  // Mode  7
    (1280, 1024), // Mode  8
    (1600, 1200), // Mode  9
    (2048, 1536), // Mode 10
    (856, 480),   // Mode 11 (wide)
];
const SDL_SCANCODE_A: usize = 4;
const SDL_SCANCODE_C: usize = 6;
const SDL_SCANCODE_D: usize = 7;
const SDL_SCANCODE_F: usize = 9;
const SDL_SCANCODE_S: usize = 22;
const SDL_SCANCODE_W: usize = 26;
const SDL_SCANCODE_TAB: usize = 43;
const SDL_SCANCODE_SPACE: usize = 44;
const SDL_SCANCODE_LCTRL: usize = 224;
const SDL_SCANCODE_LSHIFT: usize = 225;
const SDL_SCANCODE_RCTRL: usize = 228;
const SDL_SCANCODE_RSHIFT: usize = 229;
const PLAYER_BASE_SPEED: i32 = 320;
const PLAYER_EYE_HEIGHT: f32 = 50.0;
const Q3_KEY_ESCAPE: i32 = 27;
const Q3_MOUSE1: i32 = 178;
const PROJECTILE_LOOP_ENTITY_BASE: i32 = 256;
const HIT_BEEP_SOUND_PATH: &str = "sound/feedback/hit.wav";
const PLAYER_PAIN_SOUND_PATH: &str = "sound/player/sarge/pain50_1.wav";
const PLAYER_DEATH_SOUND_PATHS: [&str; 3] = [
    "sound/player/sarge/death1.wav",
    "sound/player/sarge/death2.wav",
    "sound/player/sarge/death3.wav",
];
/// Minimum death duration in milliseconds before manual respawn is accepted
/// (`player_die` in `code/game/g_combat.c`: `respawnTime = level.time + 1700`).
pub(crate) const RESPAWN_DELAY_MS: i32 = 1700;
/// Authentic Q3A dead first-person camera roll (`CG_OffsetFirstPersonView` in `cg_view.c`).
const DEAD_CAMERA_ROLL_DEG: f32 = 40.0;
/// Authentic Q3A dead first-person camera pitch (`CG_OffsetFirstPersonView` in `cg_view.c`).
const DEAD_CAMERA_PITCH_DEG: f32 = -15.0;
/// Authentic Q3A `DEAD_VIEWHEIGHT` integer value (`bg_public.h` / `bg_pmove.c`).
const DEAD_VIEWHEIGHT_I32: i32 = -16;
/// Authentic Q3A `DEFAULT_VIEWHEIGHT` integer value (`bg_public.h` / `bg_pmove.c`).
const DEFAULT_VIEWHEIGHT_I32: i32 = 26;

/// Whether CLI requested continuous automatic weapon firing (for verification/screenshots).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AutoFireMode {
    Disabled,
    Enabled,
}

/// Whether a CLI flag explicitly overrode a `q3config.cfg` / default setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CliOverride {
    Default,
    Explicit,
}

impl CliOverride {
    const fn is_explicit(self) -> bool {
        matches!(self, Self::Explicit)
    }
}

/// Client window & session configuration passed from CLI parsing.
#[derive(Debug)]
pub(crate) struct WindowConfig<'a> {
    pub width: u32,
    pub height: u32,
    pub size_override: CliOverride,
    pub frames: Option<u32>,
    pub map_name: Option<&'a str>,
    pub bsp_bytes: Option<&'a [u8]>,
    pub start_pos: Option<[f32; 3]>,
    pub start_yaw: Option<f32>,
    pub start_pitch: Option<f32>,
    pub fov: f32,
    pub fov_override: CliOverride,
    pub sensitivity: f32,
    pub sensitivity_override: CliOverride,
    pub noclip: bool,
    pub screenshot: Option<&'a Path>,
    pub console_open: bool,
    pub console_cmd: Option<&'a str>,
    pub ui_enabled: bool,
    pub initial_weapon: Option<usize>,
    pub auto_fire: AutoFireMode,
    pub initial_bots: usize,
    pub bot_skill: f32,
    pub initial_connect: Option<&'a str>,
    pub protocol_version: i32,
}

/// Error returned by the platform window layer.
#[derive(Debug)]
pub(crate) struct PlatformError(String);

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformError {}

struct ClientPmoveHost<'a> {
    map: &'a ClipMap,
}

impl PmoveHost for ClientPmoveHost<'_> {
    fn trace(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        _pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let trace = box_trace(self.map, start, end, mins, maxs, 0, mask, false);
        let entity = if trace.fraction < 1.0 || trace.startsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        (trace, entity)
    }

    fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
        self.map.point_contents(point, 0)
    }
}

#[repr(C, align(8))]
struct SdlEvent {
    kind: u32,
    data: [u8; 60],
}

impl Default for SdlEvent {
    fn default() -> Self {
        Self {
            kind: 0,
            data: [0; 60],
        }
    }
}

impl SdlEvent {
    fn data_bytes<const N: usize>(&self, offset: usize) -> Option<[u8; N]> {
        let start = offset.checked_sub(4)?;
        let end = start.checked_add(N)?;
        let slice = self.data.get(start..end)?;
        slice.try_into().ok()
    }

    fn data_i32(&self, offset: usize) -> i32 {
        self.data_bytes::<4>(offset).map_or(0, i32::from_ne_bytes)
    }

    fn data_u8(&self, offset: usize) -> u8 {
        self.data_bytes::<1>(offset).map_or(0, |byte| byte[0])
    }

    fn data_u16(&self, offset: usize) -> u16 {
        self.data_bytes::<2>(offset).map_or(0, u16::from_ne_bytes)
    }

    fn data_u32(&self, offset: usize) -> u32 {
        self.data_bytes::<4>(offset).map_or(0, u32::from_ne_bytes)
    }

    fn data_i64(&self, offset: usize) -> i64 {
        self.data_bytes::<8>(offset).map_or(0, i64::from_ne_bytes)
    }

    fn data_f32(&self, offset: usize) -> f32 {
        self.data_bytes::<4>(offset).map_or(0.0, f32::from_ne_bytes)
    }

    fn as_touch_finger_event(&self) -> SdlTouchFingerEvent {
        SdlTouchFingerEvent {
            kind: self.kind,
            timestamp: self.data_u32(4),
            touch_id: self.data_i64(8),
            finger_id: self.data_i64(16),
            x: self.data_f32(24),
            y: self.data_f32(28),
            dx: self.data_f32(32),
            dy: self.data_f32(36),
            pressure: self.data_f32(40),
            window_id: self.data_u32(44),
        }
    }

    fn text_bytes(&self) -> &[u8] {
        let Some(text) = self.data.get(8..40) else {
            return &[];
        };
        let len = text
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(text.len());
        text.get(..len).unwrap_or(&[])
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct SdlTouchFingerEvent {
    kind: u32,
    timestamp: u32,
    touch_id: i64,
    finger_id: i64,
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    pressure: f32,
    window_id: u32,
}

#[repr(C)]
struct SdlDisplayMode {
    format: u32,
    w: c_int,
    h: c_int,
    refresh_rate: c_int,
    driverdata: *mut c_void,
}

#[link(name = "SDL2")]
unsafe extern "C" {
    #[cfg(target_os = "ios")]
    fn SDL_SetMainReady();
    fn SDL_Init(flags: u32) -> c_int;
    fn SDL_SetHint(name: *const c_char, value: *const c_char) -> c_int;
    fn SDL_Quit();
    fn SDL_GetError() -> *const c_char;
    fn SDL_CreateWindow(
        title: *const c_char,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        flags: u32,
    ) -> *mut c_void;
    fn SDL_DestroyWindow(window: *mut c_void);
    fn SDL_SetWindowFullscreen(window: *mut c_void, flags: u32) -> c_int;
    fn SDL_SetWindowBordered(window: *mut c_void, bordered: c_int);
    fn SDL_SetWindowSize(window: *mut c_void, w: c_int, h: c_int);
    fn SDL_SetWindowPosition(window: *mut c_void, x: c_int, y: c_int);
    fn SDL_SetWindowBrightness(window: *mut c_void, brightness: f32) -> c_int;
    fn SDL_GetWindowDisplayIndex(window: *mut c_void) -> c_int;
    fn SDL_GetDesktopDisplayMode(display_index: c_int, mode: *mut SdlDisplayMode) -> c_int;
    fn SDL_GetCurrentDisplayMode(display_index: c_int, mode: *mut SdlDisplayMode) -> c_int;
    fn SDL_GetClosestDisplayMode(
        display_index: c_int,
        mode: *const SdlDisplayMode,
        closest: *mut SdlDisplayMode,
    ) -> *mut SdlDisplayMode;
    fn SDL_SetWindowDisplayMode(window: *mut c_void, mode: *const SdlDisplayMode) -> c_int;
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn SDL_GL_GetProcAddress(proc: *const c_char) -> *mut c_void;
    fn SDL_GL_CreateContext(window: *mut c_void) -> *mut c_void;
    fn SDL_GL_DeleteContext(context: *mut c_void);
    fn SDL_GL_MakeCurrent(window: *mut c_void, context: *mut c_void) -> c_int;
    fn SDL_GL_SetSwapInterval(interval: c_int) -> c_int;
    fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> c_int;
    fn SDL_GL_GetAttribute(attr: c_int, value: *mut c_int) -> c_int;
    fn SDL_GL_GetDrawableSize(window: *mut c_void, w: *mut c_int, h: *mut c_int);
    fn SDL_GL_SwapWindow(window: *mut c_void);
    fn SDL_GetWindowFlags(window: *mut c_void) -> u32;
    fn SDL_PollEvent(event: *mut SdlEvent) -> c_int;
    fn SDL_Delay(ms: u32);
    fn SDL_GetKeyboardState(numkeys: *mut c_int) -> *const u8;
    fn SDL_SetRelativeMouseMode(enabled: c_int) -> c_int;
    fn SDL_GetRelativeMouseState(x: *mut c_int, y: *mut c_int) -> u32;
    fn SDL_GetMouseState(x: *mut c_int, y: *mut c_int) -> u32;
    fn SDL_GetTicks() -> u32;
    fn SDL_SetWindowTitle(window: *mut c_void, title: *const c_char);
    fn SDL_StartTextInput();
    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn SDL_StopTextInput();
}

/// Resolve authentic ioquake3 `r_mode` into `(width, height)` pixel dimensions.
///
/// - `0..=11`: builtin `r_vidModes[]` table (`code/renderergl1/tr_init.c`).
/// - `-1`: custom `r_customwidth x r_customheight` (fallback `640x480` if non-positive).
/// - `-2`: desktop resolution `desktop_w x desktop_h` (fallback `640x480` if unavailable).
/// - out-of-range: fallback `640x480` (`R_MODE_FALLBACK`).
fn resolve_video_mode(
    r_mode: i32,
    custom_w: i32,
    custom_h: i32,
    desktop_w: i32,
    desktop_h: i32,
) -> (i32, i32) {
    match r_mode {
        -2 => {
            if desktop_w > 0 && desktop_h > 0 {
                (desktop_w, desktop_h)
            } else {
                (640, 480)
            }
        }
        -1 => {
            if custom_w > 0 && custom_h > 0 {
                (custom_w.max(320), custom_h.max(240))
            } else {
                (640, 480)
            }
        }
        0..=11 => usize::try_from(r_mode)
            .ok()
            .and_then(|idx| R_MODES.get(idx).copied())
            .unwrap_or((640, 480)),
        _ => (640, 480),
    }
}

/// Find the builtin `r_mode` index matching `(width, height)`, or `-1` for custom sizes.
fn video_mode_for_dimensions(width: i32, height: i32) -> i32 {
    R_MODES
        .iter()
        .position(|&(mw, mh)| mw == width && mh == height)
        .and_then(|idx| i32::try_from(idx).ok())
        .unwrap_or(-1)
}

/// Concrete SDL2 window presentation mode resolved from `r_fullscreen`, `r_noborder`, and `r_mode`.
///
/// Supports both true exclusive hardware fullscreen (`SDL_WINDOW_FULLSCREEN`) and borderless
/// fullscreen desktop window (`SDL_WINDOW_FULLSCREEN_DESKTOP`) across Windows, macOS, and Linux,
/// as well as bordered and borderless windowed modes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowPresentation {
    /// Regular bordered window (`r_fullscreen 0`, `r_noborder 0`).
    Windowed,
    /// Borderless floating window (`r_fullscreen 0`, `r_noborder != 0`).
    BorderlessWindow,
    /// True exclusive fullscreen (`r_fullscreen 1`, `r_noborder 0`, `r_mode != -2`).
    /// Uses `SDL_WINDOW_FULLSCREEN` (`0x1`) with `SDL_GetClosestDisplayMode` +
    /// `SDL_SetWindowDisplayMode` for hardware display mode switching.
    ExclusiveFullscreen,
    /// Borderless fullscreen desktop window (`r_fullscreen 2`, OR `r_fullscreen 1` with
    /// `r_noborder != 0`, OR `r_fullscreen 1` with `r_mode -2`).
    /// Uses `SDL_WINDOW_FULLSCREEN_DESKTOP` (`0x1001`) for instant Alt-Tab.
    BorderlessFullscreen,
}

impl WindowPresentation {
    const fn from_cvars(r_fullscreen: i32, r_noborder: i32, r_mode: i32) -> Self {
        match r_fullscreen {
            0 => {
                if r_noborder != 0 {
                    Self::BorderlessWindow
                } else {
                    Self::Windowed
                }
            }
            2 => Self::BorderlessFullscreen,
            _ => {
                if r_noborder != 0 || r_mode == -2 {
                    Self::BorderlessFullscreen
                } else {
                    Self::ExclusiveFullscreen
                }
            }
        }
    }

    const fn to_renderer_fullscreen(self) -> FullscreenMode {
        match self {
            Self::Windowed | Self::BorderlessWindow => FullscreenMode::Windowed,
            Self::ExclusiveFullscreen | Self::BorderlessFullscreen => FullscreenMode::Fullscreen,
        }
    }

    /// SDL2 window-creation flags (`SDL_WINDOW_FULLSCREEN`, `SDL_WINDOW_FULLSCREEN_DESKTOP`,
    /// `SDL_WINDOW_BORDERLESS`, or `0`).
    const fn sdl_create_flags(self) -> u32 {
        match self {
            Self::Windowed => 0,
            Self::BorderlessWindow => SDL_WINDOW_BORDERLESS,
            Self::ExclusiveFullscreen => SDL_WINDOW_FULLSCREEN,
            Self::BorderlessFullscreen => SDL_WINDOW_FULLSCREEN_DESKTOP,
        }
    }

    const fn is_fullscreen(self) -> bool {
        matches!(self, Self::ExclusiveFullscreen | Self::BorderlessFullscreen)
    }

    const fn is_bordered_window(self) -> bool {
        matches!(self, Self::Windowed)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::BorderlessWindow => "borderless-windowed",
            Self::ExclusiveFullscreen => "exclusive-fullscreen",
            Self::BorderlessFullscreen => "borderless-fullscreen",
        }
    }
}

/// Select SDL2 window presentation flags for `(r_fullscreen, r_noborder, r_mode)`:
///
/// - Windowed (`r_fullscreen 0`, `r_noborder 0`) -> `0`
/// - Borderless window (`r_fullscreen 0`, `r_noborder != 0`) -> `SDL_WINDOW_BORDERLESS` (`0x10`)
/// - Borderless fullscreen window (`r_fullscreen 2`, or `r_fullscreen 1` with `r_noborder != 0`
///   or `r_mode == -2`) -> `SDL_WINDOW_FULLSCREEN_DESKTOP` (`0x1001`)
/// - True exclusive fullscreen (`r_fullscreen 1`, `r_noborder 0`, `r_mode != -2`) ->
///   `SDL_WINDOW_FULLSCREEN` (`0x1`)
#[cfg(test)]
const fn fullscreen_window_flags(r_fullscreen: i32, r_noborder: i32, r_mode: i32) -> u32 {
    WindowPresentation::from_cvars(r_fullscreen, r_noborder, r_mode).sdl_create_flags()
}

/// Whether the logical render resolution follows live SDL drawable resize events or stays locked
/// to an explicit fullscreen `r_mode` (scaled to the physical drawable via offscreen FBO on
/// compositors such as Wayland/Hyprland that keep the surface at native desktop resolution).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RenderSizePolicy {
    FollowDrawable,
    LockedToMode,
}

/// Resolved logical render dimensions vs. actual SDL GL backbuffer drawable dimensions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ResolvedVideoSizes {
    render_w: i32,
    render_h: i32,
    drawable_w: i32,
    drawable_h: i32,
    policy: RenderSizePolicy,
}

/// Compute effective render and drawable sizes after applying a video mode.
fn resolve_video_sizes(
    fullscreen: FullscreenMode,
    r_mode: i32,
    target_w: i32,
    target_h: i32,
    desktop_w: i32,
    desktop_h: i32,
    drawable: Option<(i32, i32)>,
) -> ResolvedVideoSizes {
    let target_w = target_w.max(1);
    let target_h = target_h.max(1);
    if fullscreen.is_fullscreen() {
        if r_mode == -2 {
            let fallback = if desktop_w > 0 && desktop_h > 0 {
                (desktop_w, desktop_h)
            } else {
                (target_w, target_h)
            };
            let (dw, dh) = drawable.unwrap_or(fallback);
            let dw = dw.max(1);
            let dh = dh.max(1);
            ResolvedVideoSizes {
                render_w: dw,
                render_h: dh,
                drawable_w: dw,
                drawable_h: dh,
                policy: RenderSizePolicy::FollowDrawable,
            }
        } else {
            let (dw, dh) = drawable.unwrap_or((target_w, target_h));
            ResolvedVideoSizes {
                render_w: target_w,
                render_h: target_h,
                drawable_w: dw.max(1),
                drawable_h: dh.max(1),
                policy: RenderSizePolicy::LockedToMode,
            }
        }
    } else if r_mode == -2 {
        let (dw, dh) = drawable.unwrap_or((target_w, target_h));
        let dw = dw.max(1);
        let dh = dh.max(1);
        ResolvedVideoSizes {
            render_w: dw,
            render_h: dh,
            drawable_w: dw,
            drawable_h: dh,
            policy: RenderSizePolicy::FollowDrawable,
        }
    } else {
        let (dw, dh) = drawable.unwrap_or((target_w, target_h));
        ResolvedVideoSizes {
            render_w: target_w,
            render_h: target_h,
            drawable_w: dw.max(1),
            drawable_h: dh.max(1),
            policy: RenderSizePolicy::LockedToMode,
        }
    }
}

/// Startup video parameters resolved from CLI flags, `q3config.cfg`, and desktop dimensions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StartupVideoConfig {
    width: i32,
    height: i32,
    fullscreen: FullscreenMode,
    presentation: WindowPresentation,
    r_mode: i32,
}

/// Whether `q3config.cfg` was loaded from disk before startup video resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConfigLoadStatus {
    Defaults,
    Loaded,
}

/// Resolve startup resolution and fullscreen mode, synchronizing cvars when CLI/first-run
/// overrides force windowed mode so frame-1 fullscreen reconciliation never stomps them.
fn resolve_startup_video_config(
    config: &WindowConfig<'_>,
    config_status: ConfigLoadStatus,
    desktop_w: i32,
    desktop_h: i32,
    console: &mut ConsoleState,
) -> StartupVideoConfig {
    if config.size_override.is_explicit()
        || config_status == ConfigLoadStatus::Defaults
        || config.frames.is_some()
    {
        let w = c_int::try_from(config.width).unwrap_or(1280).max(1);
        let h = c_int::try_from(config.height).unwrap_or(720).max(1);
        let mode = video_mode_for_dimensions(w, h);
        console.set_cvar_external("r_mode", &mode.to_string());
        console.set_cvar_external("r_customwidth", &w.to_string());
        console.set_cvar_external("r_customheight", &h.to_string());
        console.set_cvar_external("r_fullscreen", "0");
        let presentation = WindowPresentation::from_cvars(0, console.cvar_int("r_noborder"), mode);
        StartupVideoConfig {
            width: w,
            height: h,
            fullscreen: presentation.to_renderer_fullscreen(),
            presentation,
            r_mode: mode,
        }
    } else {
        let r_mode = console.cvar_int("r_mode");
        let (w, h) = resolve_video_mode(
            r_mode,
            console.cvar_int("r_customwidth"),
            console.cvar_int("r_customheight"),
            desktop_w,
            desktop_h,
        );
        let presentation = WindowPresentation::from_cvars(
            console.cvar_int("r_fullscreen"),
            console.cvar_int("r_noborder"),
            r_mode,
        );
        StartupVideoConfig {
            width: w,
            height: h,
            fullscreen: presentation.to_renderer_fullscreen(),
            presentation,
            r_mode,
        }
    }
}

/// Query desktop display mode `(width, height)` for `display_index` (`SDL_GetDesktopDisplayMode`,
/// falling back to `SDL_GetCurrentDisplayMode`), matching `GLimp_SetMode` in `sdl_glimp.c`.
fn query_desktop_mode(display_index: c_int) -> (i32, i32) {
    let idx = display_index.max(0);
    let mut dm = SdlDisplayMode {
        format: 0,
        w: 0,
        h: 0,
        refresh_rate: 0,
        driverdata: std::ptr::null_mut(),
    };
    // SAFETY: SDL is initialized and `dm` is a valid writable `SDL_DisplayMode`.
    if unsafe { SDL_GetDesktopDisplayMode(idx, &raw mut dm) } == 0 && dm.w > 0 && dm.h > 0 {
        return (dm.w, dm.h);
    }
    // SAFETY: SDL is initialized and `dm` is a valid writable `SDL_DisplayMode`.
    if unsafe { SDL_GetCurrentDisplayMode(idx, &raw mut dm) } == 0 && dm.w > 0 && dm.h > 0 {
        (dm.w, dm.h)
    } else {
        (0, 0)
    }
}

/// Configure an exclusive fullscreen display mode via `SDL_GetClosestDisplayMode` +
/// `SDL_SetWindowDisplayMode`, matching `GLimp_SetMode` in `code/sdl/sdl_glimp.c`.
fn apply_exclusive_display_mode(
    window_ptr: *mut c_void,
    display_index: c_int,
    target_w: i32,
    target_h: i32,
    refresh_rate: i32,
) {
    let desired = SdlDisplayMode {
        format: 0,
        w: target_w.max(1),
        h: target_h.max(1),
        refresh_rate: refresh_rate.max(0),
        driverdata: std::ptr::null_mut(),
    };
    let mut closest = SdlDisplayMode {
        format: 0,
        w: 0,
        h: 0,
        refresh_rate: 0,
        driverdata: std::ptr::null_mut(),
    };
    // SAFETY: SDL is initialized; `desired` is readable and `closest` is writable.
    let matched = unsafe {
        SDL_GetClosestDisplayMode(display_index.max(0), &raw const desired, &raw mut closest)
    };
    let mode_ptr = if matched.is_null() {
        &raw const desired
    } else {
        &raw const closest
    };
    // SAFETY: `window_ptr` is a live SDL window and `mode_ptr` points to a valid `SdlDisplayMode`.
    let _ = unsafe { SDL_SetWindowDisplayMode(window_ptr, mode_ptr) };
}

const GL_FRAMEBUFFER: u32 = 0x8d40;
const GL_READ_FRAMEBUFFER: u32 = 0x8ca8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8ca9;
const GL_RENDERBUFFER: u32 = 0x8d41;
const GL_COLOR_ATTACHMENT0: u32 = 0x8ce0;
const GL_DEPTH_ATTACHMENT: u32 = 0x8d00;
const GL_DEPTH_STENCIL_ATTACHMENT: u32 = 0x821a;
const GL_DEPTH24_STENCIL8: u32 = 0x88f0;
const GL_DEPTH_COMPONENT24: u32 = 0x81a6;
const GL_DEPTH_COMPONENT16: u32 = 0x81a5;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8cd5;
const GL_RGBA8: u32 = 0x8058;
const GL_LINEAR: u32 = 0x2601;

type GlGenFramebuffersFn = unsafe extern "system" fn(c_int, *mut u32);
type GlDeleteFramebuffersFn = unsafe extern "system" fn(c_int, *const u32);
type GlBindFramebufferFn = unsafe extern "system" fn(u32, u32);
type GlGenRenderbuffersFn = unsafe extern "system" fn(c_int, *mut u32);
type GlDeleteRenderbuffersFn = unsafe extern "system" fn(c_int, *const u32);
type GlBindRenderbufferFn = unsafe extern "system" fn(u32, u32);
type GlRenderbufferStorageFn = unsafe extern "system" fn(u32, u32, c_int, c_int);
type GlFramebufferRenderbufferFn = unsafe extern "system" fn(u32, u32, u32, u32);
type GlCheckFramebufferStatusFn = unsafe extern "system" fn(u32) -> u32;
type GlBlitFramebufferFn =
    unsafe extern "system" fn(c_int, c_int, c_int, c_int, c_int, c_int, c_int, c_int, u32, u32);

/// Adapter passing `SDL_GL_GetProcAddress` to `ioq3_renderer::gl_state::register_gl_proc_loader`.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn sdl_gl_proc_loader(name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `name` is a non-null NUL-terminated OpenGL symbol name and a GL context is current.
    unsafe { SDL_GL_GetProcAddress(name) }
}

#[derive(Clone, Copy)]
struct FboProcs {
    gen_framebuffers: GlGenFramebuffersFn,
    delete_framebuffers: GlDeleteFramebuffersFn,
    bind_framebuffer: GlBindFramebufferFn,
    gen_renderbuffers: GlGenRenderbuffersFn,
    delete_renderbuffers: GlDeleteRenderbuffersFn,
    bind_renderbuffer: GlBindRenderbufferFn,
    renderbuffer_storage: GlRenderbufferStorageFn,
    framebuffer_renderbuffer: GlFramebufferRenderbufferFn,
    check_framebuffer_status: GlCheckFramebufferStatusFn,
    blit_framebuffer: GlBlitFramebufferFn,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn load_gl_proc(primary: &CStr, fallback: &CStr) -> Option<*mut c_void> {
    // SAFETY: `primary` is a NUL-terminated static C string and a GL context is current.
    let ptr = unsafe { SDL_GL_GetProcAddress(primary.as_ptr()) };
    if is_valid_gl_proc_ptr(ptr) {
        return Some(ptr);
    }
    // SAFETY: `fallback` is a NUL-terminated static C string and a GL context is current.
    let ext_ptr = unsafe { SDL_GL_GetProcAddress(fallback.as_ptr()) };
    if is_valid_gl_proc_ptr(ext_ptr) {
        Some(ext_ptr)
    } else {
        None
    }
}

impl FboProcs {
    fn probe() -> Option<Self> {
        // OpenGL ES 1.1 on Android has no desktop FBO/blit entry points, and EGL's
        // `eglGetProcAddress` returns non-null trampolines whose dispatch slot is
        // NULL in a GLES 1.1 context (crashing with SIGSEGV at pc=0x0). Render
        // directly to the native full-screen SurfaceView drawable instead.
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            None
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let gen_fbo_sym = load_gl_proc(c"glGenFramebuffers", c"glGenFramebuffersEXT")?;
            let del_fbo_sym = load_gl_proc(c"glDeleteFramebuffers", c"glDeleteFramebuffersEXT")?;
            let bind_fbo_sym = load_gl_proc(c"glBindFramebuffer", c"glBindFramebufferEXT")?;
            let create_rbo_sym = load_gl_proc(c"glGenRenderbuffers", c"glGenRenderbuffersEXT")?;
            let free_rbo_sym = load_gl_proc(c"glDeleteRenderbuffers", c"glDeleteRenderbuffersEXT")?;
            let attach_rbo_bind_sym =
                load_gl_proc(c"glBindRenderbuffer", c"glBindRenderbufferEXT")?;
            let rbo_storage_sym =
                load_gl_proc(c"glRenderbufferStorage", c"glRenderbufferStorageEXT")?;
            let fbo_attach_sym = load_gl_proc(
                c"glFramebufferRenderbuffer",
                c"glFramebufferRenderbufferEXT",
            )?;
            let check_status_sym =
                load_gl_proc(c"glCheckFramebufferStatus", c"glCheckFramebufferStatusEXT")?;
            let blit_sym = load_gl_proc(c"glBlitFramebuffer", c"glBlitFramebufferEXT")?;

            // SAFETY: Each non-null symbol returned by `SDL_GL_GetProcAddress` matches the
            // standard OpenGL 3.0 / EXT_framebuffer_object / EXT_framebuffer_blit C ABI signature.
            let gen_framebuffers =
                unsafe { std::mem::transmute::<*mut c_void, GlGenFramebuffersFn>(gen_fbo_sym) };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let delete_framebuffers =
                unsafe { std::mem::transmute::<*mut c_void, GlDeleteFramebuffersFn>(del_fbo_sym) };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let bind_framebuffer =
                unsafe { std::mem::transmute::<*mut c_void, GlBindFramebufferFn>(bind_fbo_sym) };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let gen_renderbuffers =
                unsafe { std::mem::transmute::<*mut c_void, GlGenRenderbuffersFn>(create_rbo_sym) };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let delete_renderbuffers = unsafe {
                std::mem::transmute::<*mut c_void, GlDeleteRenderbuffersFn>(free_rbo_sym)
            };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let bind_renderbuffer = unsafe {
                std::mem::transmute::<*mut c_void, GlBindRenderbufferFn>(attach_rbo_bind_sym)
            };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let renderbuffer_storage = unsafe {
                std::mem::transmute::<*mut c_void, GlRenderbufferStorageFn>(rbo_storage_sym)
            };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let framebuffer_renderbuffer = unsafe {
                std::mem::transmute::<*mut c_void, GlFramebufferRenderbufferFn>(fbo_attach_sym)
            };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let check_framebuffer_status = unsafe {
                std::mem::transmute::<*mut c_void, GlCheckFramebufferStatusFn>(check_status_sym)
            };
            // SAFETY: Matching OpenGL C ABI signature from `SDL_GL_GetProcAddress`.
            let blit_framebuffer =
                unsafe { std::mem::transmute::<*mut c_void, GlBlitFramebufferFn>(blit_sym) };

            Some(Self {
                gen_framebuffers,
                delete_framebuffers,
                bind_framebuffer,
                gen_renderbuffers,
                delete_renderbuffers,
                bind_renderbuffer,
                renderbuffer_storage,
                framebuffer_renderbuffer,
                check_framebuffer_status,
                blit_framebuffer,
            })
        }
    }
}

/// Offscreen RGBA8 + Depth/Stencil renderbuffer FBO used to render at the exact requested `r_mode`
/// resolution and hardware-blit to the physical drawable when a compositor (e.g., Wayland/Hyprland)
/// keeps the fullscreen surface at native desktop resolution.
struct ScaledFramebuffer {
    procs: Option<FboProcs>,
    fbo: u32,
    color_rbo: u32,
    depth_rbo: u32,
    width: i32,
    height: i32,
}

impl ScaledFramebuffer {
    fn probe() -> Self {
        Self {
            procs: FboProcs::probe(),
            fbo: 0,
            color_rbo: 0,
            depth_rbo: 0,
            width: 0,
            height: 0,
        }
    }

    fn destroy(&mut self) {
        let Some(procs) = self.procs else {
            return;
        };
        // SAFETY: A GL context is current; unbinding framebuffer 0 is always valid.
        unsafe { (procs.bind_framebuffer)(GL_FRAMEBUFFER, 0) };
        if self.depth_rbo != 0 {
            let rbo = self.depth_rbo;
            // SAFETY: `rbo` was created by `glGenRenderbuffers` in this GL context.
            unsafe { (procs.delete_renderbuffers)(1, &raw const rbo) };
            self.depth_rbo = 0;
        }
        if self.color_rbo != 0 {
            let rbo = self.color_rbo;
            // SAFETY: `rbo` was created by `glGenRenderbuffers` in this GL context.
            unsafe { (procs.delete_renderbuffers)(1, &raw const rbo) };
            self.color_rbo = 0;
        }
        if self.fbo != 0 {
            let fbo = self.fbo;
            // SAFETY: `fbo` was created by `glGenFramebuffers` in this GL context.
            unsafe { (procs.delete_framebuffers)(1, &raw const fbo) };
            self.fbo = 0;
        }
        self.width = 0;
        self.height = 0;
    }

    fn bind_default(&mut self) {
        if self.fbo != 0 {
            self.destroy();
        } else if let Some(procs) = self.procs {
            // SAFETY: A GL context is current; binding default framebuffer 0 is always valid.
            unsafe { (procs.bind_framebuffer)(GL_FRAMEBUFFER, 0) };
        }
    }

    fn ensure_and_bind(&mut self, width: i32, height: i32) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        let Some(procs) = self.procs else {
            return false;
        };
        if self.fbo != 0 && self.width == w && self.height == h {
            // SAFETY: `self.fbo` is a valid complete framebuffer in the active GL context.
            unsafe { (procs.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo) };
            return true;
        }
        self.destroy();

        let mut fbo = 0_u32;
        let mut color_rbo = 0_u32;
        let mut depth_rbo = 0_u32;
        // SAFETY: Output pointer is valid writable `u32` with current GL context.
        unsafe { (procs.gen_framebuffers)(1, &raw mut fbo) };
        // SAFETY: Output pointer is valid writable `u32` with current GL context.
        unsafe { (procs.gen_renderbuffers)(1, &raw mut color_rbo) };
        // SAFETY: Output pointer is valid writable `u32` with current GL context.
        unsafe { (procs.gen_renderbuffers)(1, &raw mut depth_rbo) };
        if fbo == 0 || color_rbo == 0 || depth_rbo == 0 {
            self.fbo = fbo;
            self.color_rbo = color_rbo;
            self.depth_rbo = depth_rbo;
            self.destroy();
            return false;
        }

        // SAFETY: `fbo` was just allocated by `glGenFramebuffers`.
        unsafe { (procs.bind_framebuffer)(GL_FRAMEBUFFER, fbo) };
        // SAFETY: `color_rbo` was just allocated by `glGenRenderbuffers`.
        unsafe { (procs.bind_renderbuffer)(GL_RENDERBUFFER, color_rbo) };
        // SAFETY: `w` and `h` are positive; `GL_RGBA8` is a standard color-renderable format.
        unsafe { (procs.renderbuffer_storage)(GL_RENDERBUFFER, GL_RGBA8, w, h) };
        // SAFETY: Attaching `color_rbo` to `GL_COLOR_ATTACHMENT0` of the bound FBO.
        unsafe {
            (procs.framebuffer_renderbuffer)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_RENDERBUFFER,
                color_rbo,
            );
        }

        // SAFETY: `depth_rbo` was just allocated by `glGenRenderbuffers`.
        unsafe { (procs.bind_renderbuffer)(GL_RENDERBUFFER, depth_rbo) };
        let depth_candidates = [
            (GL_DEPTH24_STENCIL8, GL_DEPTH_STENCIL_ATTACHMENT),
            (GL_DEPTH_COMPONENT24, GL_DEPTH_ATTACHMENT),
            (GL_DEPTH_COMPONENT16, GL_DEPTH_ATTACHMENT),
        ];
        let mut complete = false;
        for (format, attachment) in depth_candidates {
            // SAFETY: `w` and `h` are positive; `format` is a standard depth/stencil format.
            unsafe { (procs.renderbuffer_storage)(GL_RENDERBUFFER, format, w, h) };
            // SAFETY: Attaching `depth_rbo` to the bound FBO.
            unsafe {
                (procs.framebuffer_renderbuffer)(
                    GL_FRAMEBUFFER,
                    attachment,
                    GL_RENDERBUFFER,
                    depth_rbo,
                );
            }
            // SAFETY: Querying completeness of the currently bound FBO.
            if unsafe { (procs.check_framebuffer_status)(GL_FRAMEBUFFER) }
                == GL_FRAMEBUFFER_COMPLETE
            {
                complete = true;
                break;
            }
        }
        // SAFETY: Unbinding renderbuffer target 0 is always valid.
        unsafe { (procs.bind_renderbuffer)(GL_RENDERBUFFER, 0) };

        self.fbo = fbo;
        self.color_rbo = color_rbo;
        self.depth_rbo = depth_rbo;
        if complete {
            self.width = w;
            self.height = h;
            true
        } else {
            self.destroy();
            false
        }
    }

    fn present_to_drawable(
        &self,
        renderer: &mut Q3Renderer<SystemGl>,
        drawable_w: i32,
        drawable_h: i32,
    ) {
        let Some(procs) = self.procs else {
            return;
        };
        if self.fbo == 0 || self.width <= 0 || self.height <= 0 {
            return;
        }
        let dw = drawable_w.max(1);
        let dh = drawable_h.max(1);
        // SAFETY: `self.fbo` is complete and valid as `GL_READ_FRAMEBUFFER`.
        unsafe { (procs.bind_framebuffer)(GL_READ_FRAMEBUFFER, self.fbo) };
        // SAFETY: Default backbuffer `0` is always valid as `GL_DRAW_FRAMEBUFFER`.
        unsafe { (procs.bind_framebuffer)(GL_DRAW_FRAMEBUFFER, 0) };
        renderer.gl_state_mut().gl_mut().disable(GL_SCISSOR_TEST);
        renderer.gl_state_mut().gl_mut().color_mask([true; 4]);
        renderer
            .gl_state_mut()
            .gl_mut()
            .clear_color([0.0, 0.0, 0.0, 1.0]);
        renderer.gl_state_mut().gl_mut().clear(GL_COLOR_BUFFER_BIT);
        // SAFETY: Source rect `[0, 0, self.width, self.height]` and dest rect `[0, 0, dw, dh]`
        // are positive bounds on valid bound read/draw framebuffers.
        unsafe {
            (procs.blit_framebuffer)(
                0,
                0,
                self.width,
                self.height,
                0,
                0,
                dw,
                dh,
                GL_COLOR_BUFFER_BIT,
                GL_LINEAR,
            );
        }
        // SAFETY: Restoring default framebuffer `0` on both read and draw targets.
        unsafe { (procs.bind_framebuffer)(GL_FRAMEBUFFER, 0) };
    }

    fn bind_read_if_matching(&self, width: i32, height: i32) -> bool {
        let Some(procs) = self.procs else {
            return false;
        };
        if self.fbo != 0 && self.width == width && self.height == height {
            // SAFETY: `self.fbo` is a valid complete FBO matching `(width, height)`.
            unsafe { (procs.bind_framebuffer)(GL_READ_FRAMEBUFFER, self.fbo) };
            true
        } else {
            false
        }
    }

    fn restore_read_default(&self) {
        if let Some(procs) = self.procs {
            // SAFETY: Restoring default framebuffer `0` on `GL_READ_FRAMEBUFFER`.
            unsafe { (procs.bind_framebuffer)(GL_READ_FRAMEBUFFER, 0) };
        }
    }
}

impl Drop for ScaledFramebuffer {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Framebuffer binding result for the current frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScaledFrameStatus {
    /// Render size matches physical drawable; render directly into default framebuffer `0`.
    Direct,
    /// Offscreen FBO matching `(width, height)` is bound and must be blitted before swap.
    ScaledFbo,
    /// Render size differs from drawable but FBO scaling is unavailable on this GL driver.
    FallbackToDrawable,
}

/// Clamp `r_ext_multisample` to `0..=16` (default `0`).
const fn clamp_multisample_samples(raw: i32) -> i32 {
    if raw <= 0 {
        0
    } else if raw > MAX_MULTISAMPLE_SAMPLES {
        MAX_MULTISAMPLE_SAMPLES
    } else {
        raw
    }
}

/// Requested SDL2 MSAA attribute pair (`SDL_GL_MULTISAMPLEBUFFERS`, `SDL_GL_MULTISAMPLESAMPLES`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MsaaRequest {
    buffers: i32,
    samples: i32,
}

impl MsaaRequest {
    const fn from_samples(raw: i32) -> Self {
        let samples = clamp_multisample_samples(raw);
        if samples > 0 {
            Self {
                buffers: 1,
                samples,
            }
        } else {
            Self::disabled()
        }
    }

    const fn disabled() -> Self {
        Self {
            buffers: 0,
            samples: 0,
        }
    }
}

/// Attempt to create an SDL2 GL window/context with `requested_samples` MSAA, cleanly falling
/// back to `0` samples if hardware multisample context creation fails.
fn create_gl_window_with_msaa_fallback<T, E, F>(
    requested_samples: i32,
    mut try_create: F,
) -> Result<(T, i32), E>
where
    F: FnMut(MsaaRequest) -> Result<T, E>,
{
    let req = MsaaRequest::from_samples(requested_samples);
    match try_create(req) {
        Ok(created) => Ok((created, req.samples)),
        Err(first_err) => {
            if req.samples > 0 {
                try_create(MsaaRequest::disabled()).map(|created| (created, 0))
            } else {
                Err(first_err)
            }
        }
    }
}

/// Outcome of calling hardware `SDL_SetWindowBrightness`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HwGammaOutcome {
    Applied,
    Failed,
}

/// Clamp `r_gamma` to `[0.5, 3.0]` (default `1.0` when non-finite or non-positive).
fn clamp_gamma(gamma: f32) -> f32 {
    if gamma.is_finite() && gamma > 0.0 {
        gamma.clamp(0.5, 3.0)
    } else {
        1.0
    }
}

/// Choose the software gamma value to feed to [`Q3Renderer::set_software_gamma`]:
/// returns `1.0` (identity) when hardware `SDL_SetWindowBrightness` succeeded, or
/// the clamped gamma in `[0.5, 3.0]` when hardware brightness failed (e.g. Wayland).
fn resolve_software_gamma_fallback(gamma: f32, hw_outcome: HwGammaOutcome) -> f32 {
    match hw_outcome {
        HwGammaOutcome::Applied => 1.0,
        HwGammaOutcome::Failed => clamp_gamma(gamma),
    }
}

/// Live SDL2 window & drawable state shared across `vid_restart`, resize events, and gamma sync.
struct VideoHostState {
    window_ptr: *mut c_void,
    width: i32,
    height: i32,
    drawable_width: i32,
    drawable_height: i32,
    fullscreen: FullscreenMode,
    presentation: WindowPresentation,
    applied_r_mode: i32,
    render_size_policy: RenderSizePolicy,
    scaled_fbo: ScaledFramebuffer,
    last_applied_gamma: f32,
    hw_gamma_supported: bool,
    last_applied_swap_interval: Option<i32>,
    ui_cursor: UiCursorState,
}

impl VideoHostState {
    fn query_drawable_size(&self) -> Option<(i32, i32)> {
        let mut w = 0_i32;
        let mut h = 0_i32;
        // SAFETY: window_ptr is live and output pointers are valid writable ints.
        unsafe { SDL_GL_GetDrawableSize(self.window_ptr, &raw mut w, &raw mut h) };
        if w > 0 && h > 0 { Some((w, h)) } else { None }
    }

    fn prepare_render_target(&mut self) -> ScaledFrameStatus {
        if self.width == self.drawable_width && self.height == self.drawable_height {
            self.scaled_fbo.bind_default();
            return ScaledFrameStatus::Direct;
        }
        if self.scaled_fbo.ensure_and_bind(self.width, self.height) {
            ScaledFrameStatus::ScaledFbo
        } else {
            self.scaled_fbo.bind_default();
            ScaledFrameStatus::FallbackToDrawable
        }
    }

    fn present_render_target(&self, renderer: &mut Q3Renderer<SystemGl>) {
        self.scaled_fbo
            .present_to_drawable(renderer, self.drawable_width, self.drawable_height);
    }

    fn apply_gamma<G: GlApi>(&mut self, gamma: f32, renderer: &mut Q3Renderer<G>) {
        let clamped = clamp_gamma(gamma);
        if !self.last_applied_gamma.is_finite() || (self.last_applied_gamma - clamped).abs() > 0.001
        {
            // SAFETY: window_ptr is a live SDL window; clamped is finite in [0.5, 3.0].
            let hw_outcome = if unsafe { SDL_SetWindowBrightness(self.window_ptr, clamped) } == 0 {
                HwGammaOutcome::Applied
            } else {
                HwGammaOutcome::Failed
            };
            let sw_gamma = resolve_software_gamma_fallback(clamped, hw_outcome);
            renderer.set_software_gamma(sw_gamma);
            self.hw_gamma_supported = hw_outcome == HwGammaOutcome::Applied;
            self.last_applied_gamma = clamped;
        }
    }

    fn apply_swap_interval(&mut self, interval: i32) {
        let clamped = normalize_swap_interval(interval);
        if self.last_applied_swap_interval != Some(clamped) {
            // SAFETY: an OpenGL context is current on this thread; SDL_GL_SetSwapInterval
            // accepts 0 (immediate / VSync OFF), 1 (VSync ON), 2 (half-rate), or -1 (adaptive).
            let res = unsafe { SDL_GL_SetSwapInterval(clamped) };
            if clamped == -1 && res < 0 {
                // SAFETY: context is current; fall back to standard VSync if adaptive is unsupported.
                let _ = unsafe { SDL_GL_SetSwapInterval(1) };
            }
            self.last_applied_swap_interval = Some(clamped);
        }
    }
}

/// Normalize `r_swapInterval` to SDL2's supported swap-interval range (`-1..=2`),
/// matching ioquake3's `r_swapInterval` cvar (default `"0"` = vertical sync OFF).
const fn normalize_swap_interval(raw: i32) -> i32 {
    if raw < -1 {
        -1
    } else if raw > 2 {
        2
    } else {
        raw
    }
}

fn sdl_error(prefix: &str) -> PlatformError {
    // SAFETY: SDL_GetError returns a valid NUL-terminated static string.
    let ptr = unsafe { SDL_GetError() };
    let message = if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: ptr is a valid NUL-terminated C string from SDL.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    };
    PlatformError(format!("{prefix}: {message}"))
}

struct SdlGuard;
impl Drop for SdlGuard {
    fn drop(&mut self) {
        // SAFETY: balances the successful SDL_Init call.
        unsafe { SDL_Quit() };
    }
}

struct WindowGuard(*mut c_void);
impl Drop for WindowGuard {
    fn drop(&mut self) {
        // SAFETY: pointer came from SDL_CreateWindow and is destroyed once.
        unsafe { SDL_DestroyWindow(self.0) };
    }
}

struct ContextGuard(*mut c_void);
impl Drop for ContextGuard {
    fn drop(&mut self) {
        clear_gl_proc_loader();
        // SAFETY: pointer came from SDL_GL_CreateContext and is deleted once.
        unsafe { SDL_GL_DeleteContext(self.0) };
    }
}

struct MouseGuard {
    enabled: bool,
}
impl Drop for MouseGuard {
    fn drop(&mut self) {
        if self.enabled {
            // SAFETY: releases relative mouse capture on exit.
            unsafe { SDL_SetRelativeMouseMode(0) };
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SpawnPose {
    origin: [f32; 3],
    yaw: f32,
}

#[derive(Clone, Debug)]
struct BrushEntity {
    model: QHandle,
    entity: GEntity,
}

#[derive(Clone, Copy, Debug)]
struct PortalEntity {
    origin: [f32; 3],
    camera_origin: [f32; 3],
    camera_axis: [[f32; 3]; 3],
    roll_speed: i32,
    sway: i32,
}

struct SceneEntities {
    spawn: Option<SpawnPose>,
    brushes: Vec<BrushEntity>,
    portals: Vec<PortalEntity>,
}

#[derive(Clone, Copy, Debug)]
struct ItemRenderHandles {
    model: QHandle,
    barrel_model: QHandle,
    icon_shader: QHandle,
}

struct ActiveMapWorld {
    map_name: String,
    bsp_bytes: Vec<u8>,
    entity_string: String,
    collider: Collider,
    world_sim: WorldTriggerSim,
    item_models: Vec<ItemRenderHandles>,
    scene: SceneEntities,
    map_center: [f32; 3],
    map_radius: f32,
    spawn_feet: [f32; 3],
    spawn_yaw: f32,
    surf_count: usize,
    lm_count: usize,
    fog_count: usize,
}

impl ActiveMapWorld {
    fn empty() -> Self {
        let clip = ClipMap::default();
        let world_sim = WorldTriggerSim::from_map_for_gametype("", &clip, 0);
        Self {
            map_name: String::new(),
            bsp_bytes: Vec::new(),
            entity_string: String::new(),
            collider: Collider::new(clip),
            world_sim,
            item_models: Vec::new(),
            scene: SceneEntities {
                spawn: None,
                brushes: Vec::new(),
                portals: Vec::new(),
            },
            map_center: [0.0; 3],
            map_radius: 0.0,
            spawn_feet: [0.0; 3],
            spawn_yaw: 0.0,
            surf_count: 0,
            lm_count: 0,
            fog_count: 0,
        }
    }
}

/// Whether a respawn trigger button (fire or jump) is currently pressed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RespawnInput {
    Released,
    Pressed,
}

/// Decision returned by [`PlayerDeathState::evaluate_respawn`] each frame while dead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RespawnDecision {
    /// Remain dead (`PM_DEAD`) until the delay expires and either a respawn button is pressed
    /// or `g_forcerespawn` elapses.
    StayDead,
    /// Minimum death timeout elapsed and the player pressed fire/jump after release.
    ManualRespawn,
    /// `g_forcerespawn` timeout elapsed (`earliest_respawn_ms + g_forcerespawn * 1000`).
    AutoRespawn,
}

/// Authentic Quake III Arena player death & respawn timer state machine
/// (`player_die` in `code/game/g_combat.c` + `ClientThink_real` in `code/game/g_active.c`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PlayerDeathState {
    /// Player is alive and active.
    #[default]
    Alive,
    /// Player is dead (`PM_DEAD`) waiting out the 1700 ms minimum delay and optional
    /// `g_forcerespawn` timeout.
    Dead {
        /// Clock timestamp (ms) when lethal damage occurred.
        died_at_ms: i32,
        /// Earliest timestamp (ms) at which manual respawn is allowed (`died_at_ms + 1700`).
        earliest_respawn_ms: i32,
        /// Optional automatic respawn timestamp (`earliest_respawn_ms + g_forcerespawn * 1000`).
        force_respawn_ms: Option<i32>,
        /// True if fire/jump was held at death; requires releasing before a press respawns.
        waiting_for_release: bool,
    },
}

impl PlayerDeathState {
    /// Returns `true` while the player is dead (`PM_DEAD`).
    pub(crate) const fn is_dead(&self) -> bool {
        matches!(self, Self::Dead { .. })
    }

    /// Transition into `Dead` at `now_ms`, honoring the 1700 ms Q3A respawn lockout and
    /// `g_forcerespawn` (seconds; `<= 0` disables auto-respawn).
    pub(crate) const fn enter_dead(
        now_ms: i32,
        button_at_death: RespawnInput,
        force_respawn_secs: i32,
    ) -> Self {
        let earliest_respawn_ms = now_ms.saturating_add(RESPAWN_DELAY_MS);
        let force_respawn_ms =
            Self::compute_force_respawn_ms(earliest_respawn_ms, force_respawn_secs);
        Self::Dead {
            died_at_ms: now_ms,
            earliest_respawn_ms,
            force_respawn_ms,
            waiting_for_release: matches!(button_at_death, RespawnInput::Pressed),
        }
    }

    const fn compute_force_respawn_ms(
        earliest_respawn_ms: i32,
        force_respawn_secs: i32,
    ) -> Option<i32> {
        if force_respawn_secs > 0 {
            Some(earliest_respawn_ms.saturating_add(force_respawn_secs.saturating_mul(1000)))
        } else {
            None
        }
    }

    /// Evaluate whether the dead player should respawn on this frame.
    ///
    /// Mirrors `ClientThink_real` (`code/game/g_active.c`):
    /// - Refuses manual respawn while `now_ms < earliest_respawn_ms` (`died_at_ms + 1700`).
    /// - Requires releasing any fire/jump button held at the moment of death before a fresh
    ///   press triggers [`RespawnDecision::ManualRespawn`].
    /// - Automatically triggers [`RespawnDecision::AutoRespawn`] when `g_forcerespawn > 0`
    ///   and `now_ms >= earliest_respawn_ms + g_forcerespawn * 1000`.
    pub(crate) const fn evaluate_respawn(
        &mut self,
        now_ms: i32,
        respawn_input: RespawnInput,
        force_respawn_secs: i32,
    ) -> RespawnDecision {
        let Self::Dead {
            earliest_respawn_ms,
            force_respawn_ms,
            waiting_for_release,
            ..
        } = self
        else {
            return RespawnDecision::StayDead;
        };

        *force_respawn_ms =
            Self::compute_force_respawn_ms(*earliest_respawn_ms, force_respawn_secs);

        let pressed = matches!(respawn_input, RespawnInput::Pressed);
        if !pressed {
            *waiting_for_release = false;
        }

        if now_ms < *earliest_respawn_ms {
            return RespawnDecision::StayDead;
        }

        if let Some(force_at) = *force_respawn_ms
            && now_ms >= force_at
        {
            return RespawnDecision::AutoRespawn;
        }

        if pressed && !*waiting_for_release {
            return RespawnDecision::ManualRespawn;
        }

        RespawnDecision::StayDead
    }

    /// Center-print HUD hint shown while dead.
    pub(crate) fn hud_hint(&self, now_ms: i32) -> String {
        let Self::Dead {
            earliest_respawn_ms,
            force_respawn_ms,
            ..
        } = *self
        else {
            return String::new();
        };

        let lock_remaining_ms = earliest_respawn_ms.saturating_sub(now_ms);
        if lock_remaining_ms > 0 {
            let tenths = (lock_remaining_ms + 99) / 100;
            let whole = tenths / 10;
            let frac = tenths % 10;
            format!("YOU DIED - RESPAWN IN {whole}.{frac}s")
        } else if let Some(force_at) = force_respawn_ms {
            let secs = (force_at.saturating_sub(now_ms).max(0) + 999) / 1000;
            format!("PRESS FIRE OR JUMP TO RESPAWN ({secs}s)")
        } else {
            "PRESS FIRE OR JUMP TO RESPAWN".to_owned()
        }
    }
}

struct GameplaySession {
    player: [f32; 3],
    eye_height: f32,
    pm: Pmove,
    yaw: f32,
    pitch: f32,
    roll: f32,
    selected_weapon: usize,
    weapon_select_time_ms: i32,
    weapons: WeaponSystem,
    weapon_anim: ViewWeaponAnimState,
    view_state: CgViewState,
    bots: BotArena,
    god_mode: bool,
    notarget: bool,
    zoomed: bool,
    noclip: NoclipMode,
    death_state: PlayerDeathState,
    death_sound_index: usize,
    timers: ClientTimers,
    last_timer_ms: i32,
    score: i32,
    items_collected: u32,
    match_start_ms: i32,
    pickup_name: Option<String>,
    pickup_icon_slot: Option<usize>,
    pickup_time_ms: i32,
    damage_flash_alpha: f32,
    hit_confirm_alpha: f32,
    center_print: Option<String>,
    center_print_until_ms: i32,
    crosshair_target_name: Option<String>,
    crosshair_target_time_ms: i32,
    killer_name: Option<String>,
    scoreboard: ScoreboardState,
    regen_residual_ms: i32,
    last_powerup_check_ms: i32,
    last_ps_event_seq: i32,
}

impl GameplaySession {
    /// Returns `true` while the local player is in the dead/respawn-delay state (`PM_DEAD`).
    ///
    /// Exposed on the session so the HUD and TAB scoreboard can automatically display
    /// the scoreboard whenever the player is dead (matching `CG_Draw2D` in Q3A).
    pub(crate) const fn is_dead(&self) -> bool {
        self.death_state.is_dead()
    }

    /// Cleanly reset death state back to `Alive` (used by `disconnect`, `/god`, and `/give health`).
    fn reset_alive_state(&mut self) {
        self.death_state = PlayerDeathState::Alive;
        self.roll = 0.0_f32;
        self.pitch = 0.0_f32;
        self.eye_height = PLAYER_EYE_HEIGHT;
        self.pm.ps.pm_type = if self.noclip.is_enabled() {
            PM_NOCLIP
        } else {
            PM_NORMAL
        };
        self.pm.ps.viewheight = DEFAULT_VIEWHEIGHT_I32;
        self.pm.ps.pm_flags &= !(PMF_DUCKED | PMF_RESPAWNED);
        if self.pm.ps.stats[STAT_HEALTH] <= 0 {
            self.pm.ps.stats[STAT_HEALTH] = DEFAULT_MAX_HEALTH;
        }
        self.damage_flash_alpha = 0.0_f32;
        self.center_print = None;
        self.center_print_until_ms = 0;
        self.crosshair_target_name = None;
        self.crosshair_target_time_ms = 0;
        self.killer_name = None;
        self.view_state.seed_player_state(&self.pm.ps);
    }

    /// Select weapon `slot` if owned, updating `pm.ps.weapon`, HUD weapon-select timer,
    /// and first-person raise animation. Returns `false` when `slot` is unowned.
    fn select_owned_weapon(&mut self, slot: usize, now_i32: i32) -> bool {
        if !self.weapons.owns_slot(slot) {
            return false;
        }
        self.weapon_select_time_ms = now_i32.max(1);
        if self.selected_weapon != slot {
            self.selected_weapon = slot;
            if let Some(weapon) = WeaponSlot::from_index(slot)
                && let Ok(wp_i32) = i32::try_from(weapon.wp_id())
            {
                self.pm.ps.weapon = wp_i32;
            }
            self.weapon_anim.record_weapon_switch(now_i32);
        }
        true
    }

    /// Advance authentic 1 Hz Q3A `ClientTimerActions` (over-100 health decay down to
    /// `STAT_MAX_HEALTH`, over-100 armor decay, and `PW_REGEN`) while alive.
    fn step_timers(&mut self, now_i32: i32) {
        let msec = now_i32.saturating_sub(self.last_timer_ms).clamp(0, 200);
        self.last_timer_ms = now_i32;
        if !self.is_dead() && self.pm.ps.stats[STAT_HEALTH] > 0 && msec > 0 {
            client_timer_actions(&mut self.pm.ps, &mut self.timers, msec);
        }
    }
}

/// Whether hosting a multiplayer map should open a live UDP listen server and
/// attach our local client over loopback (`InteractiveLoopback`), or remain pure
/// offline simulation (`OfflineOnly`, used for deterministic `--frames` CLI runs).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ListenServerMode {
    #[default]
    InteractiveLoopback,
    OfflineOnly,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GamepadRescan {
    Idle,
    Requested,
}

struct ClientSubsystems {
    mp_client: Option<MpWorldClient>,
    mp_target_display: Option<String>,
    listen_server: Option<ListenServer>,
    listen_server_mode: ListenServerMode,
    pak_downloader: PakDownloadManager,
    demo_player: Option<ClientDemoPlayer>,
    active_cinematic: Option<CinematicPlayer>,
    avi_recorder: Option<AviRecorder>,
    voip: VoipClient,
    map_speakers: MapSpeakerAudio,
    keybinds: ClientKeyBinds,
    chat_prompt: ChatPromptState,
    gamepad_zoom: MpZoomState,
    gamepad_rescan: GamepadRescan,
    last_usercmd: UserCmd,
    server_browser: ServerBrowserNet,
    oob_admin: OobAdminClient,
    fallback_browser_state: ServerBrowserState,
    gl_config: UiGlConfig,
    last_connect_addr: Option<String>,
    screenshot_counter: u32,
    write_gamedir: PathBuf,
}

impl ClientSubsystems {
    #[cfg(test)]
    fn new() -> Self {
        Self::with_write_gamedir(PathBuf::from("baseq3"))
    }

    fn with_write_gamedir(write_gamedir: PathBuf) -> Self {
        Self {
            mp_client: None,
            mp_target_display: None,
            listen_server: None,
            listen_server_mode: ListenServerMode::InteractiveLoopback,
            pak_downloader: PakDownloadManager::default(),
            demo_player: None,
            active_cinematic: None,
            avi_recorder: None,
            voip: VoipClient::new_headless(),
            map_speakers: MapSpeakerAudio::default(),
            keybinds: ClientKeyBinds::with_q3_defaults(),
            chat_prompt: ChatPromptState::new(),
            gamepad_zoom: MpZoomState::Normal,
            gamepad_rescan: GamepadRescan::Idle,
            last_usercmd: UserCmd::default(),
            server_browser: ServerBrowserNet::new(),
            oob_admin: OobAdminClient::new(),
            fallback_browser_state: ServerBrowserState::new(),
            gl_config: UiGlConfig::default(),
            last_connect_addr: None,
            screenshot_counter: 0,
            write_gamedir,
        }
    }

    fn disconnect_all(&mut self) {
        self.pak_downloader.cancel(self.mp_client.as_mut());
        if let Some(mut mp) = self.mp_client.take() {
            mp.disconnect();
        }
        self.mp_target_display = None;
        self.listen_server = None;
        self.demo_player = None;
        self.active_cinematic = None;
        self.voip.reset_session();
        self.chat_prompt.cancel();
        self.gamepad_zoom = MpZoomState::Normal;
    }

    fn disconnect_all_and_sync(&mut self, console: &mut ConsoleState) {
        self.disconnect_all();
        console.set_cvar_external("sv_running", "0");
    }

    /// Build [`ClientUserInfo`] from live client cvars (`name`, `model`, `rate`, `snaps`, `handicap`).
    fn client_userinfo_from_console(console: &ConsoleState) -> ClientUserInfo {
        let rate = console.cvar_int("rate");
        let snaps = console.cvar_int("snaps");
        let handicap = console.cvar_int("handicap");
        ClientUserInfo {
            name: console.cvar_string("name"),
            model: console.cvar_string("model"),
            rate: if rate > 0 { rate } else { 25_000 },
            snaps: if snaps > 0 { snaps } else { 40 },
            handicap: if handicap > 0 { handicap } else { 100 },
        }
    }

    /// Start the embedded UDP listen server for `map_world` and connect our local
    /// client (`self.mp_client`) directly to `127.0.0.1:<port>` so the host player
    /// enters the authoritative server world as `client_num = 0` alongside any
    /// joining remote vanilla Quake III or ioquake3 clients.
    #[expect(
        clippy::too_many_arguments,
        reason = "starts listen server and fast-pumps local loopback client handshake into active gameplay"
    )]
    fn start_and_connect_listen_server(
        &mut self,
        map_world: &ActiveMapWorld,
        paks: &Arc<PakSet>,
        session: &mut GameplaySession,
        renderer: &mut Q3Renderer<SystemGl>,
        console: &mut ConsoleState,
        width_i32: i32,
        height_i32: i32,
        allow_cheats: CheatPolicy,
        now_i32: i32,
    ) {
        self.start_listen_server_for_map(map_world, paks, console, allow_cheats);
        let Some(listen_port) = self.listen_server.as_ref().map(ListenServer::bound_port) else {
            return;
        };
        let loopback_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, listen_port));
        let userinfo = Self::client_userinfo_from_console(console);
        match UdpClientSession::connect_addr(
            loopback_addr,
            userinfo,
            BindScope::LoopbackOnly,
            now_i32,
        ) {
            Ok(client) => {
                let fov = console.cvar_float("cg_fov").clamp(30.0, 140.0);
                let mp_cfg = MpWorldConfig {
                    screen_width: width_i32,
                    screen_height: height_i32,
                    fov,
                    draw_2d: HudToggle::Disabled,
                    ..MpWorldConfig::default()
                };
                let mut mp = MpWorldClient::new(client, mp_cfg, renderer);
                sync_mp_cgame_cvars(&mut mp, console);

                // Fast-pump the loopback handshake (`getchallenge` -> `connect` ->
                // `SVC_GAMESTATE` -> `CLC_MOVE` -> initial `SVC_SNAPSHOT`) so the local
                // host spawns immediately as `client_num = 0` without a connecting delay.
                // Anchor `MpWorldClient` to real `SDL_GetTicks()` (never a fabricated future
                // timestamp) so `cl.serverTime` advances cleanly from frame 0 without stalling.
                if let Some(listen) = self.listen_server.as_mut() {
                    let mut real_ms = now_i32;
                    for step in 0..32_i32 {
                        let sv_dt_ms = if step == 0 { 20 } else { 10 };
                        // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                        let ticks = unsafe { SDL_GetTicks() };
                        real_ms = i32::try_from(ticks & 0x7fff_ffff).unwrap_or(now_i32);
                        let _ = listen.poll_and_step(real_ms, sv_dt_ms);
                        let _ = mp.poll_incoming(real_ms);
                        if mp.state() == NetSessionState::Active && !mp.is_ready_to_render_world() {
                            let _ = mp.push_local_usercmd(UserCmd::default(), real_ms);
                        }
                        mp.flush_outgoing_packet(real_ms);
                        if mp.is_ready_to_render_world() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    mp.send_reliable_command("score");
                    mp.flush_outgoing_packet(real_ms);
                    let _ = listen.poll_and_step(real_ms, 0);
                }

                sync_mp_player_state_to_session(&mp, session);
                self.mp_target_display = Some(format!("localhost:{listen_port}"));
                self.last_connect_addr = Some(loopback_addr.to_string());
                self.mp_client = Some(mp);
            }
            Err(err) => {
                console.print(&format!(
                    "^3Failed to connect local client to listen server {loopback_addr}: {err}\n"
                ));
            }
        }
    }

    fn start_listen_server_for_map(
        &mut self,
        map_world: &ActiveMapWorld,
        paks: &Arc<PakSet>,
        console: &mut ConsoleState,
        allow_cheats: CheatPolicy,
    ) {
        // Release any previous listen socket before probing so port 27960 is reused.
        self.listen_server = None;
        console.set_cvar_external("sv_cheats", allow_cheats.as_cvar_str());
        let cfg = ListenServerConfig::from_console(console, allow_cheats);
        match ListenServer::start(&map_world.map_name, &map_world.bsp_bytes, &cfg) {
            Ok(mut listen) => {
                let _ = listen.enable_bot_chat_from_paks(Arc::clone(paks));
                listen.sync_from_client(console, 0);
                let bound = listen.bound_addr();
                console.set_cvar_external("net_port", &listen.bound_port().to_string());
                console.set_cvar_external("sv_running", "1");
                console.print(&format!(
                    "Listen server listening on {bound} (protocol 68/71 cross-play)\n"
                ));
                self.listen_server = Some(listen);
            }
            Err(err) => {
                console.set_cvar_external("sv_running", "0");
                console.print(&format!(
                    "^3Listen server failed to bind UDP socket: {err}\n"
                ));
            }
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ConsoleLayerMode {
    /// Active gameplay (`CA_ACTIVE`, no UI catcher): drop-down console uses
    /// `console.display_frac()` and closed console renders floating notify lines.
    ActiveGameplay,
    /// UI or connecting screen is active: drop-down console uses `console.display_frac()`
    /// when open; notify lines are suppressed.
    OverlayOnly,
    /// Disconnected without UI catcher (`CA_DISCONNECTED`, `!(catcher & KEYCATCH_UI)`):
    /// renders the solid console full-screen (`frac = 1.0`), matching `Con_DrawConsole`.
    DisconnectedFullscreen,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum WeaponScrollDir {
    Next,
    Prev,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NoclipMode {
    Disabled,
    Enabled,
}

impl NoclipMode {
    const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    const fn toggled(self) -> Self {
        match self {
            Self::Disabled => Self::Enabled,
            Self::Enabled => Self::Disabled,
        }
    }
}

fn is_visible_brush_classname(classname: &str) -> bool {
    !classname.eq_ignore_ascii_case("worldspawn")
        && !classname.to_ascii_lowercase().starts_with("trigger_")
}

/// Convert Quake III `(pitch, yaw, roll)` Euler angles into `[forward, left, up]` basis.
fn q3_axis_from_angles(pitch: f32, yaw: f32, roll: f32) -> [[f32; 3]; 3] {
    let (forward, right, up) = angle_vectors(&[pitch, yaw, roll]);
    [forward, [-right[0], -right[1], -right[2]], up]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FreelookMode {
    Disabled,
    Enabled,
}

impl FreelookMode {
    const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AutoswitchMode {
    Disabled,
    Enabled,
}

impl AutoswitchMode {
    const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

/// Live console cvar snapshot refreshed once per frame.
#[derive(Clone, Copy, Debug)]
struct LiveCvarState {
    cg_fov: f32,
    draw_gun: DrawGunMode,
    gun_offset: [f32; 3],
    sensitivity: f32,
    m_pitch: f32,
    m_yaw: f32,
    freelook: FreelookMode,
    in_mouse: bool,
    gamepad: GamepadConfig,
    autoswitch: AutoswitchMode,
    gamma: f32,
    swap_interval: i32,
    tracer_config: TracerConfig,
    view_config: ViewConfig,
}

/// Authentic Quake III first-person camera pose (`vieworg`, `viewangles`, `viewaxis`)
/// computed through [`CgViewState`] and [`offset_first_person_view`] (`CG_OffsetFirstPersonView`
/// + `CG_StepOffset` in `code/cgame/cg_view.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct OfflineViewPose {
    origin: [f32; 3],
    angles: [f32; 3],
    axis: [[f32; 3]; 3],
}

fn offline_view_config_from_console(console: &ConsoleState) -> ViewConfig {
    let finite_or = |name: &str, fallback: f32| {
        let value = console.cvar_float(name);
        if value.is_finite() { value } else { fallback }
    };
    ViewConfig {
        bob_up: finite_or("cg_bobup", DEFAULT_BOB_UP),
        bob_pitch: finite_or("cg_bobpitch", DEFAULT_BOB_PITCH),
        bob_roll: finite_or("cg_bobroll", DEFAULT_BOB_ROLL),
        run_pitch: finite_or("cg_runpitch", DEFAULT_RUN_PITCH),
        run_roll: finite_or("cg_runroll", DEFAULT_RUN_ROLL),
        ..ViewConfig::default()
    }
}

/// Compute the smoothed offline first-person camera pose from `session.pm.ps` and
/// `session.view_state` (including `STEP_TIME = 200ms` stair smoothing, `DUCK_TIME = 100ms`
/// crouch smoothing, landing deflection/return, walk-bob, and velocity run tilt).
fn compute_offline_first_person_view(
    session: &mut GameplaySession,
    view_config: &ViewConfig,
    now_i32: i32,
) -> OfflineViewPose {
    session.view_state.update_bob_from_ps(&session.pm.ps);
    let mut view_org = session.pm.ps.origin;
    let mut view_angles = [session.pitch, session.yaw, session.roll];
    offset_first_person_view(
        &session.view_state,
        &session.pm.ps,
        view_config,
        now_i32,
        &mut view_org,
        &mut view_angles,
    );
    let view_axis = angles_to_axis(&view_angles);
    session.view_state.refdef_view_angles = view_angles;
    OfflineViewPose {
        origin: view_org,
        angles: view_angles,
        axis: view_axis,
    }
}

/// Apply authentic Quake III mouse look (`CL_MouseMove` in `code/client/cl_input.c`).
///
/// Positive `m_pitch` pitches downward on positive `dy`; negative `m_pitch` inverts vertical
/// look (`Setup -> Controls -> Invert Mouse` in `code/q3_ui/ui_controls2.c`).
#[expect(
    clippy::too_many_arguments,
    reason = "pure mouse-look helper takes current angles, deltas, sensitivity, axis scales, and freelook mode"
)]
fn apply_mouse_look(
    yaw: f32,
    pitch: f32,
    dx: i32,
    dy: i32,
    sensitivity: f32,
    m_yaw: f32,
    m_pitch: f32,
    freelook: FreelookMode,
) -> (f32, f32) {
    let mx = int_to_f32(dx) * sensitivity;
    let my = int_to_f32(dy) * sensitivity;
    let next_yaw = yaw - m_yaw * mx;
    let next_pitch = if freelook == FreelookMode::Enabled {
        (pitch + m_pitch * my).clamp(-89.0_f32, 89.0_f32)
    } else {
        pitch
    };
    (next_yaw, next_pitch)
}

fn read_gun_axis_cvar(console: &ConsoleState, canonical: &str, alias: &str) -> f32 {
    let primary = console.cvar_float(canonical);
    let secondary = console.cvar_float(alias);
    let p = if primary.is_finite() { primary } else { 0.0 };
    let s = if secondary.is_finite() {
        secondary
    } else {
        0.0
    };
    if p == 0.0 { s } else { p }
}

fn tracer_config_from_console(console: &ConsoleState) -> TracerConfig {
    let tracer_chance_raw = console.cvar_float("cg_tracerChance");
    let chance = if tracer_chance_raw.is_finite() {
        tracer_chance_raw.clamp(0.0, 1.0)
    } else {
        DEFAULT_TRACER_CHANCE
    };
    let tracer_width_raw = console.cvar_float("cg_tracerWidth");
    let width = if tracer_width_raw.is_finite() {
        tracer_width_raw.clamp(0.0, 32.0)
    } else {
        DEFAULT_TRACER_WIDTH
    };
    let tracer_length_raw = console.cvar_float("cg_tracerLength");
    let length = if tracer_length_raw.is_finite() {
        tracer_length_raw.clamp(0.0, 2_048.0)
    } else {
        DEFAULT_TRACER_LENGTH
    };
    TracerConfig {
        chance,
        width,
        length,
    }
}

fn flare_config_from_console(console: &ConsoleState) -> FlareConfig {
    let enabled = console.cvar_int("r_flares") != 0;
    let size_raw = console.cvar_float("r_flareSize");
    let size = if size_raw.is_finite() && size_raw >= 0.0 {
        size_raw
    } else {
        DEFAULT_FLARE_SIZE
    };
    let fade_raw = console.cvar_float("r_flareFade");
    let fade = if fade_raw.is_finite() && fade_raw >= 0.0 {
        fade_raw
    } else {
        DEFAULT_FLARE_FADE
    };
    let coeff_raw = console.cvar_float("r_flareCoeff");
    let coeff = if coeff_raw.is_finite() && coeff_raw > 0.0 {
        coeff_raw
    } else {
        FLARE_STD_COEFF
    };
    FlareConfig {
        enabled,
        size,
        fade,
        coeff,
    }
}

fn gamepad_config_from_console(console: &ConsoleState) -> GamepadConfig {
    GamepadConfig::from_cvar_values(
        console.cvar_int("in_joystick"),
        console.cvar_float("joy_threshold"),
        console.cvar_float("j_forward"),
        console.cvar_float("j_side"),
        console.cvar_float("j_yaw"),
        console.cvar_float("j_pitch"),
    )
}

fn apply_touch_look(
    touch: &TouchFrameOutput,
    sensitivity: f32,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    freelook: FreelookMode,
) {
    if touch.look_dx == 0.0 && touch.look_dy == 0.0 {
        return;
    }
    let (yaw_delta, pitch_delta) = touch.look_deltas_deg(sensitivity);
    if let Some(mp) = sub.mp_client.as_mut() {
        if !mp.is_local_player_dead() {
            let mp_freelook = if freelook == FreelookMode::Enabled {
                MpFreelook::Enabled
            } else {
                MpFreelook::Disabled
            };
            mp.apply_view_angle_delta(yaw_delta, pitch_delta, mp_freelook);
        }
    } else if !session.is_dead() {
        session.yaw += yaw_delta;
        if freelook == FreelookMode::Enabled {
            session.pitch = (session.pitch + pitch_delta).clamp(-89.0_f32, 89.0_f32);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "touch UI dispatch updates cursor, UI VM, cinematics, audio, and console in one place"
)]
fn dispatch_touch_ui_event(
    ui_event: TouchUiEvent,
    paks: &PakSet,
    renderer: &mut Q3Renderer<SystemGl>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    video: &mut VideoHostState,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
) {
    if console.is_open() {
        return;
    }
    let (x, y, button_edge) = match ui_event {
        TouchUiEvent::Press { x, y } => (x, y, Some(1_i32)),
        TouchUiEvent::Move { x, y } => (x, y, None),
        TouchUiEvent::Release { x, y } => (x, y, Some(0_i32)),
    };
    if button_edge == Some(1) && sub.active_cinematic.is_some() {
        // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
        let skip_ms = i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff).unwrap_or(0);
        stop_cinematic_and_advance(
            paks,
            renderer,
            sub,
            ui_runtime,
            ui_fullscreen,
            console,
            audio,
            skip_ms,
        );
        return;
    }
    let Some(runtime) = ui_runtime.as_mut() else {
        return;
    };
    if runtime.host.catcher & KEYCATCH_UI == 0 {
        return;
    }
    video.ui_cursor.set_normalized(x, y);
    if let Err(error) = video.ui_cursor.sync_to_vm(runtime) {
        eprintln!("ioquake3-rs: touch UI mouse event: {error}");
    }
    if let Some(down_flag) = button_edge
        && (down_flag == 0 || video.ui_cursor.is_inside_menu_area())
    {
        sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
        if let Err(error) = runtime.key_event(Q3_MOUSE1, down_flag) {
            eprintln!("ioquake3-rs: touch UI mouse key: {error}");
        }
        drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
        sync_host_cvars_to_console(&mut runtime.host, console);
    }
    drain_ui_sounds(runtime, audio, paks);
}

fn apply_gamepad_look(
    gp: &GamepadFrameOutput,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    freelook: FreelookMode,
) {
    if gp.yaw_delta_deg == 0.0 && gp.pitch_delta_deg == 0.0 {
        return;
    }
    if let Some(mp) = sub.mp_client.as_mut() {
        if !mp.is_local_player_dead() {
            let mp_freelook = if freelook == FreelookMode::Enabled {
                MpFreelook::Enabled
            } else {
                MpFreelook::Disabled
            };
            mp.apply_view_angle_delta(gp.yaw_delta_deg, gp.pitch_delta_deg, mp_freelook);
        }
    } else if !session.is_dead() {
        session.yaw += gp.yaw_delta_deg;
        if freelook == FreelookMode::Enabled {
            session.pitch = (session.pitch + gp.pitch_delta_deg).clamp(-89.0_f32, 89.0_f32);
        }
    }
}

fn apply_gamepad_weapon_cycle(
    cycle: GamepadWeaponCycle,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    now_i32: i32,
) -> bool {
    if cycle == GamepadWeaponCycle::None {
        return false;
    }
    if let Some(mp) = sub.mp_client.as_mut() {
        if mp.is_local_player_dead() {
            return false;
        }
        let dir = match cycle {
            GamepadWeaponCycle::Next => MpWeaponCycleDir::Next,
            GamepadWeaponCycle::Prev => MpWeaponCycleDir::Prev,
            GamepadWeaponCycle::None => return false,
        };
        let wp = mp.cycle_owned_wp_id(dir, now_i32);
        if let Some(wslot) = WeaponSlot::from_wp_id(usize::from(wp)) {
            session.selected_weapon = wslot.index();
        }
        true
    } else if !session.is_dead() {
        let dir = match cycle {
            GamepadWeaponCycle::Next => WeaponScrollDir::Next,
            GamepadWeaponCycle::Prev => WeaponScrollDir::Prev,
            GamepadWeaponCycle::None => return false,
        };
        let next_slot = cycle_owned_weapon(&session.weapons, session.selected_weapon, dir);
        session.select_owned_weapon(next_slot, now_i32)
    } else {
        false
    }
}

fn sync_gamepad_cvar_name(gamepad: &SdlGamepadHost, console: &mut ConsoleState) {
    let name = gamepad.controller_name().unwrap_or("");
    console.set_cvar_external("in_availableJoysticks", name);
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared ESC / gamepad Start menu dispatcher updates console, UI VM, cursor, audio, and connection state"
)]
fn dispatch_escape_menu_action(
    conn_state: &mut ClientConnState,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_fullscreen: &mut bool,
    video: &mut VideoHostState,
    audio: &mut ClientAudio,
    paks: &Arc<PakSet>,
    console: &mut ConsoleState,
) {
    let con_vis = if console.is_open() {
        ConsoleVisibility::Open
    } else {
        ConsoleVisibility::Closed
    };
    let catcher = ui_runtime.as_ref().map_or(UiCatcherState::Inactive, |rt| {
        UiCatcherState::from_bits(rt.host.catcher)
    });
    match conn_state.handle_escape(con_vis, catcher) {
        EscMenuAction::CloseConsole => console.close(),
        EscMenuAction::PassEscapeToUi => {
            if let Some(runtime) = ui_runtime.as_mut() {
                sync_host_cvars_to_console(&mut runtime.host, console);
                sync_console_cvars_to_host(console, &mut runtime.host);
                sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                if let Err(error) = runtime.key_event(Q3_KEY_ESCAPE, 1) {
                    eprintln!("ioquake3-rs: UI ESC event: {error}");
                }
                drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
                sync_host_cvars_to_console(&mut runtime.host, console);
                drain_ui_sounds(runtime, audio, paks);
            }
        }
        EscMenuAction::OpenInGameMenu => {
            if let Some(runtime) = ui_runtime.as_mut() {
                sync_host_cvars_to_console(&mut runtime.host, console);
                sync_console_cvars_to_host(console, &mut runtime.host);
                sync_system_clipboard_to_ui_host(&mut runtime.host);
                if let Err(error) = runtime.set_active_menu(UIMENU_INGAME) {
                    eprintln!("ioquake3-rs: UI in-game menu: {error}");
                } else {
                    video
                        .ui_cursor
                        .snap_to_vm_coords(UI_INGAME_CURSOR_X, UI_INGAME_CURSOR_Y);
                }
                sync_host_cvars_to_console(&mut runtime.host, console);
                drain_ui_sounds(runtime, audio, paks);
            }
        }
        EscMenuAction::CancelConnect => {
            sub.disconnect_all_and_sync(console);
            clear_download_cvars(console);
            console.print("Disconnected.\n");
            return_to_main_menu(conn_state, ui_runtime, ui_fullscreen, audio, paks, console);
        }
        EscMenuAction::IgnoreStayInMainMenu => {
            if let Some(runtime) = ui_runtime.as_mut() {
                let _ = runtime.set_active_menu(UIMENU_MAIN);
                drain_ui_sounds(runtime, audio, paks);
            }
        }
    }
}

fn sync_gl2_cvars<G: GlApi>(console: &ConsoleState, renderer: &mut Q3Renderer<G>) {
    let backend = RendererBackend::from_cvar_str(&console.cvar_string("cl_renderer"));
    let hdr = console.cvar_int("r_hdr") != 0;
    let pshadow_dist_raw = console.cvar_float("r_pshadowDist");
    let pshadow_dist = if pshadow_dist_raw.is_finite() {
        pshadow_dist_raw.clamp(0.0, 2048.0)
    } else {
        128.0
    };
    let settings = Gl2Settings {
        hdr,
        bloom: hdr,
        sun_shadows: console.cvar_int("r_sunShadows") != 0,
        pshadows: pshadow_dist > 0.0,
        normal_mapping: console.cvar_int("r_normalMapping") != 0,
        specular_mapping: console.cvar_int("r_specularMapping") != 0,
        auto_exposure: console.cvar_int("r_autoExposure") != 0,
        pshadow_dist,
        tone_map_exposure: 1.0,
    };
    renderer.set_gl2_settings(settings);
    renderer.set_renderer_backend(backend);
}

fn sync_live_cvars<G: GlApi>(
    console: &ConsoleState,
    renderer: &mut Q3Renderer<G>,
    audio: &mut ClientAudio,
) -> LiveCvarState {
    let cg_fov_raw = console.cvar_float("cg_fov");
    let cg_fov = if cg_fov_raw.is_finite() && cg_fov_raw >= MIN_FOV {
        cg_fov_raw.clamp(MIN_FOV, MAX_FOV)
    } else {
        DEFAULT_FOV
    };
    let draw_gun = DrawGunMode::from_cvar(console.cvar_int("cg_drawGun"));
    let gun_offset = [
        read_gun_axis_cvar(console, "cg_gunX", "cg_gun_x"),
        read_gun_axis_cvar(console, "cg_gunY", "cg_gun_y"),
        read_gun_axis_cvar(console, "cg_gunZ", "cg_gun_z"),
    ];
    let sens_raw = console.cvar_float("sensitivity");
    let sensitivity = if sens_raw.is_finite() && sens_raw > 0.0 {
        sens_raw.clamp(0.05, 30.0)
    } else {
        5.0
    };
    let m_pitch_raw = console.cvar_float("m_pitch");
    let m_pitch = if m_pitch_raw.is_finite() && m_pitch_raw.abs() > 1e-6 {
        m_pitch_raw.clamp(-1.0, 1.0)
    } else {
        DEFAULT_M_PITCH
    };
    let m_yaw_raw = console.cvar_float("m_yaw");
    let m_yaw = if m_yaw_raw.is_finite() && m_yaw_raw.abs() > 1e-6 {
        m_yaw_raw.clamp(-1.0, 1.0)
    } else {
        DEFAULT_M_YAW
    };
    let freelook = FreelookMode::from_cvar_int(console.cvar_int("cl_freelook"));
    let in_mouse = console.cvar_int("in_mouse") != 0;
    let autoswitch = AutoswitchMode::from_cvar_int(console.cvar_int("cg_autoswitch"));
    let gamma_raw = console.cvar_float("r_gamma");
    let gamma = if gamma_raw.is_finite() && gamma_raw > 0.0 {
        gamma_raw.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let swap_interval = normalize_swap_interval(console.cvar_int("r_swapInterval"));
    let picmip = u32::try_from(console.cvar_int("r_picmip").clamp(0, 16)).unwrap_or(0);
    renderer.set_picmip(picmip);
    renderer.set_vertex_light(VertexLightMode::from_cvar_int(
        console.cvar_int("r_vertexLight"),
    ));
    let map_ob = u8::try_from(console.cvar_int("r_mapOverBrightBits").clamp(0, 3)).unwrap_or(2);
    renderer.set_overbright(map_ob, 0);
    renderer.set_overbright_bits(console.cvar_int("r_overBrightBits"));
    renderer.set_flare_config(flare_config_from_console(console));
    let fastsky = if console.cvar_int("r_fastsky") != 0 {
        SkyRenderMode::Fast
    } else {
        SkyRenderMode::Normal
    };
    renderer.set_fastsky(fastsky);
    renderer.set_dynamic_lights(DynamicLightMode::from_cvar_int(
        console.cvar_int("r_dynamiclight"),
    ));
    sync_gl2_cvars(console, renderer);
    renderer.set_shadow_mode(ShadowRenderMode::from_cvar_int(
        console.cvar_int("cg_shadows"),
    ));
    let vol = console.cvar_float("s_volume");
    if vol.is_finite() {
        audio.set_volume(vol.clamp(0.0, 4.0));
    }
    let music_vol = console.cvar_float("s_musicvolume");
    if music_vol.is_finite() {
        audio.set_music_volume(music_vol.clamp(0.0, 1.0));
    }
    LiveCvarState {
        cg_fov,
        draw_gun,
        gun_offset,
        sensitivity,
        m_pitch,
        m_yaw,
        freelook,
        in_mouse,
        gamepad: gamepad_config_from_console(console),
        autoswitch,
        gamma,
        swap_interval,
        tracer_config: tracer_config_from_console(console),
        view_config: offline_view_config_from_console(console),
    }
}

/// Split a Q3A music track specification into `(intro, loop_track)` using `COM_Parse`
/// semantics (`CG_StartMusic` in `code/cgame/cg_main.c`), normalizing backslashes to `/`.
fn parse_music_tokens(raw: &str) -> (String, String) {
    let mut parser = Parser::new();
    let mut cursor = Some(raw.as_bytes());
    let intro = String::from_utf8_lossy(&parser.parse(&mut cursor))
        .trim()
        .replace('\\', "/");
    let loop_track = String::from_utf8_lossy(&parser.parse(&mut cursor))
        .trim()
        .replace('\\', "/");
    (intro, loop_track)
}

/// Parse the `worldspawn` `"music"` key from a BSP entity lump into `(intro, loop_track)`
/// (`SP_worldspawn` in `code/game/g_spawn.c` + `CG_StartMusic` in `code/cgame/cg_main.c`).
fn parse_worldspawn_music(entity_string: &str) -> Option<(String, String)> {
    let raw_vars = parse_entity_lump(entity_string);
    let worldspawn = raw_vars.iter().find(|vars| {
        vars.get("classname")
            .is_some_and(|name| name.eq_ignore_ascii_case("worldspawn"))
    })?;
    let music = worldspawn.get("music")?;
    let (intro, loop_track) = parse_music_tokens(music);
    if intro.is_empty() {
        None
    } else {
        Some((intro, loop_track))
    }
}

fn start_music_track(
    intro: &str,
    loop_track: &str,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
) {
    if let Err(warning) = audio.start_background_track(paks, intro, loop_track) {
        console.print(&format!("^3{warning}\n"));
        eprintln!("ioquake3-rs: {warning}");
    }
}

fn apply_music_configstring(
    raw: &str,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
) {
    let (intro, loop_track) = parse_music_tokens(raw);
    if intro.is_empty() {
        audio.stop_background_track();
    } else {
        start_music_track(&intro, &loop_track, paks, audio, console);
    }
}

fn start_map_music(
    entity_string: &str,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
) {
    match parse_worldspawn_music(entity_string) {
        Some((intro, loop_track)) => {
            start_music_track(&intro, &loop_track, paks, audio, console);
        }
        None => audio.stop_background_track(),
    }
}

/// Reconcile background music after loading a multiplayer server's BSP map:
/// - If `CS_MUSIC` was non-empty in `SVC_GAMESTATE` and playback is still stopped
///   (for example because its `.pk3` was just mounted via auto-download or local cache),
///   start/retry the server's `CS_MUSIC` track now against the updated `paks`.
/// - If the server left `CS_MUSIC` empty, fall back to the loaded BSP's `worldspawn`
///   `"music"` key (stopping playback if the map specifies none).
fn apply_mp_gamestate_music(
    gamestate_music: &str,
    entity_string: &str,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
) {
    let trimmed = gamestate_music.trim();
    if trimmed.is_empty() {
        start_map_music(entity_string, paks, audio, console);
    } else if audio.music_phase() == ioq3_sound::music::MusicPhase::Stopped {
        apply_music_configstring(trimmed, paks, audio, console);
    }
}

/// Atomically transition audio onto a newly loaded map: stop previous map audio/loops
/// first, then start the new map's `worldspawn` music track and register its
/// `target_speaker` ambient sounds so `stop_all()` never silences the new map's music.
fn transition_map_audio(
    entity_string: &str,
    speakers: &[MapSpeaker],
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
    now_ms: i32,
) -> MapSpeakerAudio {
    audio.stop_all();
    start_map_music(entity_string, paks, audio, console);
    MapSpeakerAudio::from_speakers(speakers, paks, audio, now_ms)
}

fn drain_ui_music_commands(
    runtime: &mut UiVmRuntime<'_>,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
) {
    for cmd in runtime.host.take_pending_background_tracks() {
        match cmd {
            UiBackgroundTrackEvent::Start { intro, loop_track } => {
                start_music_track(&intro, &loop_track, paks, audio, console);
            }
            UiBackgroundTrackEvent::Stop => audio.stop_background_track(),
        }
    }
}

const fn hitscan_damage_and_range(slot: WeaponSlot) -> Option<(i32, f32)> {
    match slot {
        WeaponSlot::Gauntlet => Some((50, 48.0)),
        WeaponSlot::Machinegun => Some((7, 8192.0)),
        WeaponSlot::Shotgun => Some((10, 8192.0)),
        WeaponSlot::Railgun => Some((100, 8192.0)),
        WeaponSlot::LightningGun => Some((8, 768.0)),
        WeaponSlot::GrenadeLauncher
        | WeaponSlot::RocketLauncher
        | WeaponSlot::PlasmaGun
        | WeaponSlot::Bfg10k => None,
    }
}

const fn weapon_slot_hitscan_mod(slot: WeaponSlot) -> i32 {
    match slot {
        WeaponSlot::Gauntlet => MOD_GAUNTLET,
        WeaponSlot::Machinegun => MOD_MACHINEGUN,
        WeaponSlot::Shotgun => MOD_SHOTGUN,
        WeaponSlot::Railgun => MOD_RAILGUN,
        WeaponSlot::LightningGun => MOD_LIGHTNING,
        WeaponSlot::GrenadeLauncher => MOD_GRENADE,
        WeaponSlot::RocketLauncher => MOD_ROCKET,
        WeaponSlot::PlasmaGun => MOD_PLASMA,
        WeaponSlot::Bfg10k => MOD_BFG,
    }
}

const fn weapon_slot_direct_mod(slot: WeaponSlot) -> i32 {
    match slot {
        WeaponSlot::GrenadeLauncher => MOD_GRENADE,
        WeaponSlot::RocketLauncher => MOD_ROCKET,
        WeaponSlot::PlasmaGun => MOD_PLASMA,
        WeaponSlot::Bfg10k => MOD_BFG,
        WeaponSlot::Gauntlet
        | WeaponSlot::Machinegun
        | WeaponSlot::Shotgun
        | WeaponSlot::Railgun
        | WeaponSlot::LightningGun => weapon_slot_hitscan_mod(slot),
    }
}

const fn weapon_slot_splash_mod(slot: WeaponSlot) -> i32 {
    match slot {
        WeaponSlot::GrenadeLauncher => MOD_GRENADE_SPLASH,
        WeaponSlot::RocketLauncher => MOD_ROCKET_SPLASH,
        WeaponSlot::PlasmaGun => MOD_PLASMA_SPLASH,
        WeaponSlot::Bfg10k => MOD_BFG_SPLASH,
        WeaponSlot::Gauntlet
        | WeaponSlot::Machinegun
        | WeaponSlot::Shotgun
        | WeaponSlot::Railgun
        | WeaponSlot::LightningGun => weapon_slot_hitscan_mod(slot),
    }
}

fn compute_offline_raw_rank(
    player_score: i32,
    opponent_scores: impl IntoIterator<Item = i32>,
) -> i32 {
    let mut higher = 0_i32;
    let mut tied = false;
    for opp_score in opponent_scores {
        match opp_score.cmp(&player_score) {
            std::cmp::Ordering::Greater => higher = higher.saturating_add(1),
            std::cmp::Ordering::Equal => tied = true,
            std::cmp::Ordering::Less => {}
        }
    }
    if tied {
        higher | RANK_TIED_FLAG
    } else {
        higher
    }
}

fn format_offline_bot_obituary_line(
    raw_player_name: &str,
    bot_name: &str,
    mod_id: i32,
    gametype: i32,
    local_raw_rank: i32,
    player_score: i32,
) -> String {
    let clean_player = if raw_player_name.trim().is_empty() {
        "UnnamedPlayer".to_owned()
    } else {
        raw_player_name.replace('\\', "")
    };
    let clean_bot = bot_name.replace('\\', "");
    let mut cs = ConfigStringTable::new();
    let _ = cs.update(CS_PLAYERS, format!("n\\{clean_player}\\t\\0"));
    let _ = cs.update(CS_PLAYERS + 1, format!("n\\{clean_bot}\\t\\0"));
    evaluate_obituary(&ObituaryContext {
        target: 1,
        attacker: 0,
        mod_id,
        local_client_num: Some(0),
        local_raw_rank,
        local_score: player_score,
        gametype,
        configstrings: &cs,
    })
    .map_or_else(
        || format!("{clean_bot}^7 was killed by {clean_player}^7"),
        |out| out.console_line,
    )
}

fn infer_offline_killer_bot_name(
    bots: &BotArena,
    bot_step: &BotStepOutcome,
    player_origin: [f32; 3],
) -> Option<String> {
    let best_bot_id = bot_step
        .bot_fire_events
        .iter()
        .filter(|shot| shot.hit_wall_normal.is_none())
        .min_by(|a, b| {
            dist_sq_3d(a.target, player_origin).total_cmp(&dist_sq_3d(b.target, player_origin))
        })
        .or_else(|| bot_step.bot_fire_events.first())
        .map(|shot| shot.bot_id)?;
    bots.bots()
        .iter()
        .find(|bot| bot.id == best_bot_id)
        .map(|bot| format!("{}^7", bot.name))
}

fn record_bot_hit(
    hit: &BotHitResult,
    mod_id: i32,
    session: &mut GameplaySession,
    audio: &mut ClientAudio,
    paks: &PakSet,
    console: &mut ConsoleState,
    now_i32: i32,
) {
    session.hit_confirm_alpha = 1.0_f32;
    audio.play_sound_path(paks, HIT_BEEP_SOUND_PATH);
    if hit.killed {
        session.score = session.score.saturating_add(1);
        let player_score = session.score;
        let local_raw_rank =
            compute_offline_raw_rank(player_score, session.bots.bots().iter().map(|b| b.frags));
        let gametype = console.cvar_int("g_gametype");
        let msg = format_frag_center_print(
            &format!("{}^7", hit.bot_name),
            gametype,
            local_raw_rank,
            player_score,
        );
        session.center_print = Some(msg);
        session.center_print_until_ms = now_i32.saturating_add(DEFAULT_CENTER_PRINT_TIME);
        let obituary_line = format_offline_bot_obituary_line(
            &console.cvar_string("name"),
            &hit.bot_name,
            mod_id,
            gametype,
            local_raw_rank,
            player_score,
        );
        console.print(&format!("{obituary_line}\n"));
    }
}

fn build_scene_entities<R: RefExport>(
    entity_string: &str,
    gametype: i32,
    renderer: &mut R,
) -> SceneEntities {
    let raw_vars: Vec<_> = parse_entity_lump(entity_string)
        .into_iter()
        .filter(|vars| should_spawn_entity_for_gametype(vars, gametype))
        .collect();
    let spawned = spawn_map_entities_for_gametype(entity_string, gametype);

    let mut spawn: Option<SpawnPose> = None;
    let mut brushes: Vec<BrushEntity> = Vec::new();
    let mut portal_cameras: HashMap<String, ([f32; 3], [f32; 3], i32, i32)> = HashMap::new();

    for vars in &raw_vars {
        let classname = vars.get("classname").unwrap_or("");
        let (origin, has_origin) = spawn_vector(vars, "origin", "0 0 0");
        if spawn.is_none()
            && (classname.eq_ignore_ascii_case("info_player_deathmatch")
                || classname.eq_ignore_ascii_case("info_player_start"))
            && has_origin
        {
            let (yaw, _) = spawn_float(vars, "angle", "0");
            spawn = Some(SpawnPose { origin, yaw });
        }
        if classname.eq_ignore_ascii_case("misc_portal_camera")
            && let Some(tname) = vars.get("targetname")
        {
            let (angles, _) = spawn_vector(vars, "angles", "0 0 0");
            let (angle_yaw, has_angle) = spawn_float(vars, "angle", "0");
            let resolved_angles = if has_angle {
                [0.0, angle_yaw, 0.0]
            } else {
                angles
            };
            let (roll, _) = spawn_float(vars, "roll", "0");
            let roll_speed = f32_to_i32_round(roll);
            let spawnflags: i32 = vars
                .get("spawnflags")
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let sway = i32::from((spawnflags & 1) == 0);
            portal_cameras.insert(
                tname.to_ascii_lowercase(),
                (origin, resolved_angles, roll_speed, sway),
            );
        }
    }

    let mut portals: Vec<PortalEntity> = Vec::new();
    for vars in &raw_vars {
        let classname = vars.get("classname").unwrap_or("");
        if !classname.eq_ignore_ascii_case("misc_portal_surface") {
            continue;
        }
        let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
        if let Some(target) = vars.get("target")
            && let Some(&(cam_org, cam_angles, roll_speed, sway)) =
                portal_cameras.get(&target.to_ascii_lowercase())
        {
            let axis = q3_axis_from_angles(cam_angles[0], cam_angles[1], cam_angles[2]);
            portals.push(PortalEntity {
                origin,
                camera_origin: cam_org,
                camera_axis: axis,
                roll_speed,
                sway,
            });
        } else {
            portals.push(PortalEntity {
                origin,
                camera_origin: origin,
                camera_axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                roll_speed: 0,
                sway: 0,
            });
        }
    }

    for ent in spawned {
        if ent.model.starts_with('*') && is_visible_brush_classname(&ent.classname) {
            let handle = renderer.register_model(&ent.model);
            if handle.is_valid() {
                brushes.push(BrushEntity {
                    model: handle,
                    entity: ent,
                });
            }
        }
    }

    SceneEntities {
        spawn,
        brushes,
        portals,
    }
}

fn register_item_render_handles<R: RefExport>(
    items: &[WorldItem],
    renderer: &mut R,
) -> Vec<ItemRenderHandles> {
    items
        .iter()
        .map(|item| {
            let model = item
                .world_model()
                .or_else(|| model_for_classname(item.classname()))
                .map_or(QHandle::INVALID, |path| renderer.register_model(path));
            let barrel_model = barrel_model_for_classname(item.classname())
                .map_or(QHandle::INVALID, |path| renderer.register_model(path));
            let icon_path = icon_for_classname(item.classname()).or_else(|| {
                let icon = item.icon();
                (!icon.is_empty()).then_some(icon)
            });
            let icon_shader =
                icon_path.map_or(QHandle::INVALID, |path| renderer.register_shader(path));
            ItemRenderHandles {
                model,
                barrel_model,
                icon_shader,
            }
        })
        .collect()
}

fn resolve_spawn_pose(
    scene: &SceneEntities,
    map_center: [f32; 3],
    map_radius: f32,
) -> ([f32; 3], f32) {
    let spawn_feet = scene.spawn.map_or(
        [
            map_center[0] - map_radius * 0.5_f32,
            map_center[1],
            map_center[2] + 64.0_f32,
        ],
        |spawn| [spawn.origin[0], spawn.origin[1], spawn.origin[2] - 24.0_f32],
    );
    let spawn_yaw = scene.spawn.map_or(0.0_f32, |spawn| spawn.yaw);
    (spawn_feet, spawn_yaw)
}

/// Re-spawn and re-filter map scene entities, `WorldTriggerSim`, and visual
/// `item_models` in lockstep for `gametype` (used on `map_restart` when
/// `g_gametype` changes).
fn reload_map_world_entities<R: RefExport>(
    map_world: &mut ActiveMapWorld,
    gametype: i32,
    renderer: &mut R,
) {
    let scene = build_scene_entities(&map_world.entity_string, gametype, renderer);
    let world_sim = WorldTriggerSim::from_map_for_gametype(
        &map_world.entity_string,
        map_world.collider.map(),
        gametype,
    );
    let item_models = register_item_render_handles(world_sim.items(), renderer);
    let (spawn_feet, spawn_yaw) =
        resolve_spawn_pose(&scene, map_world.map_center, map_world.map_radius);
    map_world.scene = scene;
    map_world.world_sim = world_sim;
    map_world.item_models = item_models;
    map_world.spawn_feet = spawn_feet;
    map_world.spawn_yaw = spawn_yaw;
}

fn load_map_world(
    map_name: &str,
    bsp_bytes: &[u8],
    collision: ClipMap,
    gametype: i32,
    renderer: &mut Q3Renderer<SystemGl>,
) -> Result<ActiveMapWorld, PlatformError> {
    renderer
        .load_world_bytes(bsp_bytes)
        .map_err(|e| PlatformError(format!("load BSP {map_name}: {e}")))?;

    let (map_center, map_radius) = world_center_and_radius(renderer);
    let (surf_count, lm_count, fog_count, bmodel_count, entity_string) =
        renderer.world().map_or((0, 0, 0, 0, String::new()), |w| {
            (
                w.surfaces().len(),
                w.lightmaps().len(),
                w.fogs().len().saturating_sub(1),
                w.models().len().saturating_sub(1),
                w.entity_string().to_owned(),
            )
        });

    let scene = build_scene_entities(&entity_string, gametype, renderer);
    let world_sim = WorldTriggerSim::from_map_for_gametype(&entity_string, &collision, gametype);
    let item_models = register_item_render_handles(world_sim.items(), renderer);
    let (spawn_feet, spawn_yaw) = resolve_spawn_pose(&scene, map_center, map_radius);
    let collider = Collider::new(collision);

    eprintln!(
        "ioquake3-rs: loaded {map_name} ({surf_count} surfs, {lm_count} lightmaps, {fog_count} fogs, {bmodel_count} bmodels, {} jump pads, {} teleporters, {} items, {} brushes)",
        world_sim.jump_pads().len(),
        world_sim.teleporters().len(),
        world_sim.items().len(),
        collider.brush_count()
    );

    Ok(ActiveMapWorld {
        map_name: map_name.to_owned(),
        bsp_bytes: bsp_bytes.to_vec(),
        entity_string,
        collider,
        world_sim,
        item_models,
        scene,
        map_center,
        map_radius,
        spawn_feet,
        spawn_yaw,
        surf_count,
        lm_count,
        fog_count,
    })
}

fn sync_weapons_to_player_state(
    weapons: &WeaponSystem,
    selected_slot: usize,
    ps: &mut PlayerState,
) {
    ps.stats[STAT_WEAPONS] = weapons.owned_mask();
    ps.weapon = WeaponSlot::from_index(selected_slot)
        .and_then(|slot| i32::try_from(slot.wp_id()).ok())
        .unwrap_or_else(|| i32::try_from(WeaponSlot::Machinegun.wp_id()).unwrap_or(2));
    for slot in WeaponSlot::ALL {
        let wp_id = slot.wp_id();
        if wp_id < ps.ammo.len() {
            ps.ammo[wp_id] = weapons.ammo_for_slot(slot.index());
        }
    }
}

fn sync_pickup_into_weapons(picked: &PickedUpItem, ps: &PlayerState, weapons: &mut WeaponSystem) {
    let Ok(wp_id) = usize::try_from(picked.tag) else {
        return;
    };
    let Some(slot) = WeaponSlot::from_wp_id(wp_id) else {
        return;
    };
    match picked.category {
        ItemCategory::Weapon => {
            weapons.give_weapon_by_wp(wp_id, 0);
            if let Some(&ps_ammo) = ps.ammo.get(wp_id) {
                weapons.set_ammo_for_slot(slot.index(), ps_ammo);
            }
        }
        ItemCategory::Ammo => {
            if let Some(&ps_ammo) = ps.ammo.get(wp_id) {
                weapons.set_ammo_for_slot(slot.index(), ps_ammo);
            }
        }
        _ => {}
    }
}

/// Authentic Q3A `CG_ItemPickup` weapon autoswitch (`code/cgame/cg_event.c`):
/// when `cg_autoswitch != 0` and the picked-up item is a weapon other than the machinegun,
/// returns the weapon slot index to switch to.
fn select_weapon_on_pickup(
    picked: &PickedUpItem,
    current_slot: usize,
    autoswitch: AutoswitchMode,
) -> Option<usize> {
    if autoswitch != AutoswitchMode::Enabled || picked.category != ItemCategory::Weapon {
        return None;
    }
    let wp_id = usize::try_from(picked.tag).ok()?;
    let slot = WeaponSlot::from_wp_id(wp_id)?;
    if slot == WeaponSlot::Machinegun || slot.index() == current_slot {
        return None;
    }
    Some(slot.index())
}

fn apply_item_pickup_to_session(
    picked: &PickedUpItem,
    session: &mut GameplaySession,
    autoswitch: AutoswitchMode,
    now_i32: i32,
) {
    session.items_collected = session.items_collected.saturating_add(1);
    sync_pickup_into_weapons(picked, &session.pm.ps, &mut session.weapons);
    if let Some(new_slot) = select_weapon_on_pickup(picked, session.selected_weapon, autoswitch) {
        let _ = session.select_owned_weapon(new_slot, now_i32);
    }
    session.pickup_name = Some(picked.pickup_name.to_owned());
    session.pickup_icon_slot = hud_icon_slot_for_pickup(picked);
    session.pickup_time_ms = now_i32.max(1);
}

fn hud_icon_slot_for_pickup(picked: &PickedUpItem) -> Option<usize> {
    match picked.category {
        ItemCategory::Weapon | ItemCategory::Ammo => usize::try_from(picked.tag)
            .ok()
            .and_then(WeaponSlot::from_wp_id)
            .map(WeaponSlot::index),
        ItemCategory::Health => Some(PICKUP_ICON_HEALTH),
        ItemCategory::Armor => Some(PICKUP_ICON_ARMOR),
        ItemCategory::Powerup => usize::try_from(picked.tag)
            .ok()
            .filter(|&pw| pw > 0 && pw < POWERUP_ICON_COUNT)
            .map(|pw| PICKUP_ICON_POWERUP_BASE + pw),
        _ => None,
    }
}

fn build_hud_owned_mask(weapons: &WeaponSystem) -> u16 {
    let mut mask = 0_u16;
    for slot in WeaponSlot::ALL {
        if weapons.owns_slot(slot.index()) {
            mask |= 1_u16 << slot.index();
        }
    }
    mask
}

fn build_hud_weapon_ammo(weapons: &WeaponSystem) -> [i32; WEAPON_COUNT] {
    std::array::from_fn(|slot| weapons.ammo_for_slot(slot))
}

fn compute_match_scores(player_score: i32, bots: &BotArena) -> (i32, i32) {
    let mut scores = Vec::with_capacity(1 + bots.bots().len());
    scores.push(player_score);
    for bot in bots.bots() {
        scores.push(bot.frags);
    }
    scores.sort_unstable_by(|a, b| b.cmp(a));
    let s1 = scores.first().copied().unwrap_or(SCORE_NOT_PRESENT);
    let s2 = scores.get(1).copied().unwrap_or(SCORE_NOT_PRESENT);
    (s1, s2)
}

fn cycle_owned_weapon(weapons: &WeaponSystem, current: usize, dir: WeaponScrollDir) -> usize {
    for step in 1..=WEAPON_COUNT {
        let candidate = match dir {
            WeaponScrollDir::Next => (current + step) % WEAPON_COUNT,
            WeaponScrollDir::Prev => {
                (current + WEAPON_COUNT - (step % WEAPON_COUNT)) % WEAPON_COUNT
            }
        };
        if weapons.owns_slot(candidate) {
            return candidate;
        }
    }
    current.min(WEAPON_COUNT - 1)
}

struct BotHostContext<'a> {
    roster: &'a Arc<BotRoster>,
    arenas: &'a ArenaRoster,
    assets: &'a mut BotModelAssets,
    default_skill: f32,
}

fn is_single_player_map_command(raw_cmd: &str) -> bool {
    let trimmed = raw_cmd
        .trim()
        .strip_prefix('/')
        .or_else(|| raw_cmd.trim().strip_prefix('\\'))
        .unwrap_or_else(|| raw_cmd.trim())
        .trim();
    let verb = trimmed.split_whitespace().next().unwrap_or("");
    verb.eq_ignore_ascii_case("spmap") || verb.eq_ignore_ascii_case("spdevmap")
}

#[expect(
    clippy::too_many_arguments,
    reason = "session constructor bundles map, spawn overrides, initial weapon/bot settings, gametype, and clock"
)]
fn create_gameplay_session(
    map: &ActiveMapWorld,
    bot_roster: Arc<BotRoster>,
    start_pos: Option<[f32; 3]>,
    start_yaw: Option<f32>,
    start_pitch: Option<f32>,
    initial_weapon: Option<usize>,
    bot_count: usize,
    bot_skill: f32,
    noclip: NoclipMode,
    gametype: i32,
    now_i32: i32,
) -> GameplaySession {
    let player = start_pos.unwrap_or(map.spawn_feet);
    let yaw = start_yaw.unwrap_or(map.spawn_yaw);
    let pitch = start_pitch.unwrap_or(0.0_f32);
    let mut weapons = WeaponSystem::starter_loadout_for_gametype(gametype);
    let selected_weapon = if let Some(slot_idx) = initial_weapon {
        let clamped = slot_idx.min(WEAPON_COUNT - 1);
        if let Some(slot) = WeaponSlot::from_index(clamped)
            && !weapons.owns_slot(clamped)
        {
            weapons.give_weapon(clamped, slot.starting_ammo());
        }
        clamped
    } else {
        WeaponSlot::Machinegun.index()
    };
    let bots = BotArena::from_map_with_roster_for_gametype(
        &map.entity_string,
        bot_roster,
        bot_count,
        bot_skill,
        gametype,
        now_i32,
    );

    let mut pm = Pmove {
        ps: PlayerState {
            origin: [player[0], player[1], player[2] + 24.0_f32],
            gravity: 800,
            speed: PLAYER_BASE_SPEED,
            client_num: 0,
            viewheight: 26,
            command_time: now_i32,
            ..PlayerState::default()
        },
        tracemask: PLAYER_MASK,
        ..Pmove::default()
    };
    pm.ps.stats[STAT_MAX_HEALTH] = DEFAULT_MAX_HEALTH;
    pm.ps.stats[STAT_HEALTH] = DEFAULT_MAX_HEALTH + SPAWN_HEALTH_BONUS;
    pm.ps.stats[STAT_ARMOR] = 0;
    sync_weapons_to_player_state(&weapons, selected_weapon, &mut pm.ps);

    let mut view_state = CgViewState::new();
    view_state.seed_player_state(&pm.ps);

    GameplaySession {
        player,
        eye_height: PLAYER_EYE_HEIGHT,
        pm,
        yaw,
        pitch,
        roll: 0.0_f32,
        selected_weapon,
        weapon_select_time_ms: 0,
        weapons,
        weapon_anim: ViewWeaponAnimState::new(),
        view_state,
        bots,
        god_mode: false,
        notarget: false,
        zoomed: false,
        noclip,
        death_state: PlayerDeathState::Alive,
        death_sound_index: 0,
        timers: ClientTimers::new(now_i32),
        last_timer_ms: now_i32,
        score: 0,
        items_collected: 0,
        match_start_ms: now_i32,
        pickup_name: None,
        pickup_icon_slot: None,
        pickup_time_ms: 0,
        damage_flash_alpha: 0.0_f32,
        hit_confirm_alpha: 0.0_f32,
        center_print: None,
        center_print_until_ms: 0,
        crosshair_target_name: None,
        crosshair_target_time_ms: 0,
        killer_name: None,
        scoreboard: ScoreboardState::new(),
        regen_residual_ms: 0,
        last_powerup_check_ms: now_i32,
        last_ps_event_seq: 0,
    }
}

/// Transition an alive session into authentic Q3A `PM_DEAD` state with 1700 ms respawn timeout,
/// lowered `DEAD_VIEWHEIGHT`, 40-degree camera roll, and cycling death sound selection.
///
/// Returns the selected death sound asset path when transitioning from `Alive` to `Dead`, or
/// `None` if the player was already dead.
fn transition_session_to_dead(
    session: &mut GameplaySession,
    now_i32: i32,
    respawn_input: RespawnInput,
    force_respawn_secs: i32,
) -> Option<&'static str> {
    if session.is_dead() {
        return None;
    }
    session.pm.ps.stats[STAT_HEALTH] = session.pm.ps.stats[STAT_HEALTH].min(0);
    session.pm.ps.powerups.fill(0);
    session.regen_residual_ms = 0;
    session.pm.ps.pm_type = PM_DEAD;
    session.pm.ps.viewheight = DEAD_VIEWHEIGHT_I32;
    session.pm.ps.stats[STAT_DEAD_YAW] = f32_to_i32_round(session.yaw);
    session.roll = DEAD_CAMERA_ROLL_DEG;
    session.pitch = DEAD_CAMERA_PITCH_DEG;
    session.death_state = PlayerDeathState::enter_dead(now_i32, respawn_input, force_respawn_secs);
    session.damage_flash_alpha = 1.0_f32;
    session.center_print = Some(session.death_state.hud_hint(now_i32));
    session.center_print_until_ms = now_i32.saturating_add(250);
    session.crosshair_target_name = None;
    session.crosshair_target_time_ms = 0;

    let sound =
        PLAYER_DEATH_SOUND_PATHS[session.death_sound_index % PLAYER_DEATH_SOUND_PATHS.len()];
    session.death_sound_index = session.death_sound_index.wrapping_add(1);
    Some(sound)
}

fn enter_player_death(
    session: &mut GameplaySession,
    audio: &mut ClientAudio,
    paks: &PakSet,
    now_i32: i32,
    respawn_input: RespawnInput,
    force_respawn_secs: i32,
) {
    if let Some(death_sound) =
        transition_session_to_dead(session, now_i32, respawn_input, force_respawn_secs)
    {
        audio.reset_weapon_trigger_state();
        audio.play_sound_path(paks, death_sound);
    }
}

fn dist_sq_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

/// Select the safest map spawn point (furthest from live bots, or furthest from death origin),
/// returning `(feet_origin, yaw)`.
fn select_player_respawn_pose(session: &GameplaySession, map: &ActiveMapWorld) -> ([f32; 3], f32) {
    let spawns = session.bots.spawn_points();
    if spawns.is_empty() {
        return (map.spawn_feet, map.spawn_yaw);
    }

    let live_bot_origins: Vec<[f32; 3]> = session
        .bots
        .bots()
        .iter()
        .filter(|bot| bot.is_alive())
        .map(|bot| bot.ps.origin)
        .collect();

    let best = if live_bot_origins.is_empty() {
        spawns.iter().max_by(|a, b| {
            let da = dist_sq_3d(a.origin, session.pm.ps.origin);
            let db = dist_sq_3d(b.origin, session.pm.ps.origin);
            da.total_cmp(&db)
        })
    } else {
        spawns.iter().max_by(|a, b| {
            let da = live_bot_origins
                .iter()
                .map(|&bot_pos| dist_sq_3d(a.origin, bot_pos))
                .fold(f32::INFINITY, f32::min);
            let db = live_bot_origins
                .iter()
                .map(|&bot_pos| dist_sq_3d(b.origin, bot_pos))
                .fold(f32::INFINITY, f32::min);
            da.total_cmp(&db)
        })
    };

    best.map_or((map.spawn_feet, map.spawn_yaw), |sp| {
        (
            [sp.origin[0], sp.origin[1], sp.origin[2] - 24.0_f32],
            sp.yaw,
        )
    })
}

fn respawn_player_at_pose(
    session: &mut GameplaySession,
    spawn_feet: [f32; 3],
    spawn_yaw: f32,
    gametype: i32,
    now_i32: i32,
) {
    session.death_state = PlayerDeathState::Alive;
    session.player = spawn_feet;
    session.yaw = spawn_yaw;
    session.pitch = 0.0_f32;
    session.roll = 0.0_f32;
    session.eye_height = PLAYER_EYE_HEIGHT;
    session.pm.ps.pm_type = if session.noclip.is_enabled() {
        PM_NOCLIP
    } else {
        PM_NORMAL
    };
    session.pm.ps.viewheight = DEFAULT_VIEWHEIGHT_I32;
    session.pm.ps.pm_flags = (session.pm.ps.pm_flags & !PMF_DUCKED) | PMF_RESPAWNED;
    session.pm.ps.origin = [spawn_feet[0], spawn_feet[1], spawn_feet[2] + 24.0_f32];
    session.pm.ps.velocity = [0.0; 3];
    session.pm.ps.ground_entity_num = ENTITYNUM_NONE;
    session.pm.ps.stats[STAT_MAX_HEALTH] = DEFAULT_MAX_HEALTH;
    session.pm.ps.stats[STAT_HEALTH] = DEFAULT_MAX_HEALTH + SPAWN_HEALTH_BONUS;
    session.pm.ps.stats[STAT_ARMOR] = 0;
    session.timers = ClientTimers::new(now_i32);
    session.last_timer_ms = now_i32;
    session.pm.ps.powerups.fill(0);
    session.regen_residual_ms = 0;
    session.last_powerup_check_ms = now_i32;
    session.last_ps_event_seq = session.pm.ps.event_sequence;
    session.weapons = WeaponSystem::starter_loadout_for_gametype(gametype);
    session.selected_weapon = WeaponSlot::Machinegun.index();
    session.damage_flash_alpha = 0.0_f32;
    session.weapon_anim = ViewWeaponAnimState::new();
    session.view_state = CgViewState::new();
    session.view_state.seed_player_state(&session.pm.ps);
    session.killer_name = None;
    session.crosshair_target_name = None;
    session.crosshair_target_time_ms = 0;
    session.center_print = Some("RESPAWNED".to_owned());
    session.center_print_until_ms = now_i32.saturating_add(1500);
    sync_weapons_to_player_state(
        &session.weapons,
        session.selected_weapon,
        &mut session.pm.ps,
    );
}

fn respawn_player_in_place(
    session: &mut GameplaySession,
    map: &ActiveMapWorld,
    gametype: i32,
    now_i32: i32,
) {
    let (spawn_feet, spawn_yaw) = select_player_respawn_pose(session, map);
    respawn_player_at_pose(session, spawn_feet, spawn_yaw, gametype, now_i32);
}

fn apply_self_damage(ps: &mut PlayerState, damage: i32) {
    if damage <= 0 {
        return;
    }
    let armor = ps.stats[STAT_ARMOR].max(0);
    let armor_save = ((damage * 2) / 3).min(armor);
    let health_take = damage - armor_save;
    ps.stats[STAT_ARMOR] = armor - armor_save;
    ps.stats[STAT_HEALTH] = ps.stats[STAT_HEALTH].saturating_sub(health_take);
}

fn current_player_bounds(ps: &PlayerState) -> ([f32; 3], [f32; 3]) {
    let max_z = if ps.pm_type == PM_DEAD {
        DEAD_HEIGHT
    } else if ps.pm_flags & PMF_DUCKED != 0 {
        CROUCH_HEIGHT
    } else {
        DEFAULT_HEIGHT
    };
    (
        [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z],
        [PLAYER_WIDTH, PLAYER_WIDTH, max_z],
    )
}

fn key_down(keys: &[u8], scancode: usize) -> bool {
    keys.get(scancode).is_some_and(|&value| value != 0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small integer coordinates and millisecond clocks converted to f32"
)]
fn int_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small glyph and UI counts converted to f32"
)]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "rounded pixel/angle coordinate fits in i32"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    value.round() as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "screen fraction 0..1 times positive pixel extent fits i32"
)]
fn frac_to_px(frac: f32, extent: i32) -> i32 {
    (frac * int_to_f32(extent)) as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "row capacity from non-negative pixel height and positive cell height"
)]
fn row_capacity(height_px: f32, char_h: f32) -> usize {
    if height_px <= 0.0 || char_h <= 0.0 {
        return 0;
    }
    let rows = (height_px / char_h).floor() as i64;
    usize::try_from(rows.max(0)).unwrap_or(0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "screen extent and positive scale are small non-negative values"
)]
fn console_columns(width: i32, scale: f32) -> usize {
    let char_w = f64::from(SMALLCHAR_WIDTH * scale.clamp(1.0, 4.0));
    let cols = (f64::from(width) / char_w).floor() as i64;
    usize::try_from(cols.saturating_sub(2).max(20)).unwrap_or(80)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "millisecond delta converted to seconds for frame timing"
)]
fn ticks_to_seconds(ms: u32) -> f32 {
    (ms as f32) * 0.001_f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "ANGLE2SHORT wraps degrees into 16-bit Q3 usercmd angle"
)]
fn angle_to_short(deg: f32) -> i32 {
    ((deg * 65536.0_f32 / 360.0_f32) as i32) & 0xffff
}

fn q3_key_from_sym(sym: i32) -> Option<i32> {
    match sym {
        8 => Some(127),
        9 | 13 | 27 => Some(sym),
        127 | 0x4000_004C => Some(140),
        0x4000_0039 => Some(129),
        0x4000_003A..=0x4000_0045 => Some(145 + (sym - 0x4000_003A)),
        0x4000_0049 => Some(139),
        0x4000_004A => Some(143),
        0x4000_004B => Some(142),
        0x4000_004D => Some(144),
        0x4000_004E => Some(141),
        0x4000_004F => Some(135),
        0x4000_0050 => Some(134),
        0x4000_0051 => Some(133),
        0x4000_0052 => Some(132),
        0x4000_0058 => Some(169),
        0x4000_00E0 | 0x4000_00E4 => Some(137),
        0x4000_00E1 | 0x4000_00E5 => Some(138),
        0x4000_00E2 | 0x4000_00E6 => Some(136),
        32..=126 => u8::try_from(sym)
            .ok()
            .map(|byte| i32::from(byte.to_ascii_lowercase())),
        _ => None,
    }
}

fn console_key_from_sym(sym: i32) -> Option<i32> {
    match sym {
        8 => Some(127),
        9 | 13 | 27 | 108 | 110 | 112 => Some(sym),
        127 | 0x4000_004C => Some(140),
        0x4000_004A => Some(143),
        0x4000_004B => Some(142),
        0x4000_004D => Some(144),
        0x4000_004E => Some(141),
        0x4000_004F => Some(135),
        0x4000_0050 => Some(134),
        0x4000_0051 => Some(133),
        0x4000_0052 => Some(132),
        0x4000_0058 => Some(169),
        _ => None,
    }
}

fn is_ctrl_v_shortcut(sym: i32, mods: u16) -> bool {
    let ctrl = mods & 0x00C0 != 0;
    let alt = mods & 0x0300 != 0;
    ctrl && !alt && (sym == i32::from(b'v') || sym == i32::from(b'V'))
}

fn is_clipboard_paste_shortcut(sym: i32, mods: u16) -> bool {
    let shift = mods & 0x0003 != 0;
    let ctrl = mods & 0x00C0 != 0;
    let alt = mods & 0x0300 != 0;
    let num_lock = mods & SDL_KMOD_NUM != 0;
    let is_shift_ins =
        shift && !ctrl && !alt && (sym == SDLK_INSERT || (sym == SDLK_KP_0 && !num_lock));
    is_ctrl_v_shortcut(sym, mods) || is_shift_ins
}

fn is_clipboard_copy_shortcut(sym: i32, mods: u16) -> bool {
    let ctrl = mods & 0x00C0 != 0;
    let alt = mods & 0x0300 != 0;
    ctrl && !alt && (sym == i32::from(b'c') || sym == i32::from(b'C'))
}

fn sync_system_clipboard_to_ui_host(host: &mut UiVmHost) {
    if let Some(text) = crate::clipboard::get_clipboard_text() {
        host.set_clipboard(&text);
    } else {
        host.clipboard.clear();
    }
}

fn q3_mouse_key(button: u8) -> Option<i32> {
    match button {
        1 => Some(Q3_MOUSE1),
        2 => Some(180),
        3 => Some(179),
        4 => Some(181),
        5 => Some(182),
        _ => None,
    }
}

const UI_CURSOR_SHADER_NAME: &str = "menu/art/3_cursor2";
const UI_INGAME_CURSOR_X: i32 = 319;
const UI_INGAME_CURSOR_Y: i32 = 80;

fn is_ui_cursor_shader(name: &str) -> bool {
    name.eq_ignore_ascii_case(UI_CURSOR_SHADER_NAME)
        || name.eq_ignore_ascii_case("menu\\art\\3_cursor2")
}

/// Host-tracked full-screen UI cursor state.
///
/// Retail Quake III Arena `vm/ui.qvm` clamps `uis.cursorx` to `0..=640`, trapping the
/// cursor inside `[bias .. width - bias]` on widescreen resolutions. Tracking the cursor
/// in full window pixels lets `menu/art/3_cursor2` move smoothly across the entire
/// `[0 .. width - 1] x [0 .. height - 1]` window while keeping `ui.qvm`'s internal
/// `(cursorx, cursory)` synced to `((screen_x - bias) / xscale).clamp(0, 640)` with
/// zero drift and suppressing clicks outside the active 4:3 menu bounds.
#[derive(Clone, Copy, Debug)]
struct UiCursorState {
    width: i32,
    height: i32,
    screen_x: f32,
    screen_y: f32,
    vm_cursor_x: i32,
    vm_cursor_y: i32,
}

impl UiCursorState {
    fn centered(width: i32, height: i32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let mut state = Self {
            width: w,
            height: h,
            screen_x: 0.0,
            screen_y: 0.0,
            vm_cursor_x: UI_VIRTUAL_WIDTH / 2,
            vm_cursor_y: UI_VIRTUAL_HEIGHT / 2,
        };
        state.snap_to_vm_coords(UI_VIRTUAL_WIDTH / 2, UI_VIRTUAL_HEIGHT / 2);
        state
    }

    fn reset_centered(&mut self, width: i32, height: i32) {
        *self = Self::centered(width, height);
    }

    fn resize(&mut self, width: i32, height: i32) {
        self.width = width.max(1);
        self.height = height.max(1);
        let max_x = int_to_f32(self.width.saturating_sub(1));
        let max_y = int_to_f32(self.height.saturating_sub(1));
        self.screen_x = self.screen_x.clamp(0.0, max_x);
        self.screen_y = self.screen_y.clamp(0.0, max_y);
    }

    fn snap_to_vm_coords(&mut self, vm_x: i32, vm_y: i32) {
        let (xscale, yscale, bias) = ui_virtual_transform(self.width, self.height);
        let max_x = int_to_f32(self.width.saturating_sub(1));
        let max_y = int_to_f32(self.height.saturating_sub(1));
        self.vm_cursor_x = vm_x;
        self.vm_cursor_y = vm_y;
        self.screen_x = int_to_f32(vm_x).mul_add(xscale, bias).clamp(0.0, max_x);
        self.screen_y = (int_to_f32(vm_y) * yscale).clamp(0.0, max_y);
    }

    #[cfg(test)]
    fn move_delta(&mut self, rel_x: i32, rel_y: i32) {
        self.move_delta_scaled(rel_x, rel_y, self.width, self.height);
    }

    fn move_delta_scaled(&mut self, rel_x: i32, rel_y: i32, drawable_w: i32, drawable_h: i32) {
        let max_x = int_to_f32(self.width.saturating_sub(1));
        let max_y = int_to_f32(self.height.saturating_sub(1));
        let sx = int_to_f32(self.width) / int_to_f32(drawable_w.max(1));
        let sy = int_to_f32(self.height) / int_to_f32(drawable_h.max(1));
        self.screen_x = int_to_f32(rel_x)
            .mul_add(sx, self.screen_x)
            .clamp(0.0, max_x);
        self.screen_y = int_to_f32(rel_y)
            .mul_add(sy, self.screen_y)
            .clamp(0.0, max_y);
    }

    fn set_normalized(&mut self, nx: f32, ny: f32) {
        let max_x = int_to_f32(self.width.saturating_sub(1));
        let max_y = int_to_f32(self.height.saturating_sub(1));
        self.screen_x = (nx.clamp(0.0, 1.0) * int_to_f32(self.width)).clamp(0.0, max_x);
        self.screen_y = (ny.clamp(0.0, 1.0) * int_to_f32(self.height)).clamp(0.0, max_y);
    }

    fn menu_x_bounds(&self) -> (f32, f32) {
        let (_xscale, _yscale, bias) = ui_virtual_transform(self.width, self.height);
        (bias, int_to_f32(self.width) - bias)
    }

    fn is_inside_menu_area(&self) -> bool {
        let (left, right) = self.menu_x_bounds();
        self.screen_x >= left && self.screen_x <= right
    }

    fn desired_vm_coords(&self) -> (i32, i32) {
        let (xscale, yscale, bias) = ui_virtual_transform(self.width, self.height);
        let vx = f32_to_i32_round((self.screen_x - bias) / xscale).clamp(0, UI_VIRTUAL_WIDTH);
        let vy = f32_to_i32_round(self.screen_y / yscale).clamp(0, UI_VIRTUAL_HEIGHT);
        (vx, vy)
    }

    fn sync_to_vm(
        &mut self,
        runtime: &mut UiVmRuntime<'_>,
    ) -> Result<bool, ioq3_qcommon::vm::VmError> {
        let (target_x, target_y) = self.desired_vm_coords();
        let dx = target_x - self.vm_cursor_x;
        let dy = target_y - self.vm_cursor_y;
        if dx == 0 && dy == 0 {
            return Ok(false);
        }
        runtime.mouse_event(dx, dy)?;
        self.vm_cursor_x = target_x;
        self.vm_cursor_y = target_y;
        Ok(true)
    }

    fn observe_vm_draws(&mut self, runtime: &UiVmRuntime<'_>) {
        let Some(draw) = runtime.host.draws.iter().rev().find(|draw| {
            runtime
                .host
                .shader_name(draw.shader)
                .is_some_and(is_ui_cursor_shader)
        }) else {
            return;
        };
        let (xscale, yscale, bias) = ui_virtual_transform(self.width, self.height);
        if xscale <= 0.0 || yscale <= 0.0 {
            return;
        }
        let observed_x = f32_to_i32_round((draw.w.mul_add(0.5_f32, draw.x) - bias) / xscale);
        let observed_y = f32_to_i32_round(draw.h.mul_add(0.5_f32, draw.y) / yscale);
        if observed_x != self.vm_cursor_x || observed_y != self.vm_cursor_y {
            self.snap_to_vm_coords(observed_x, observed_y);
        }
    }

    fn cursor_draw_origin(&self, draw_w: f32, draw_h: f32) -> (f32, f32) {
        (
            draw_w.mul_add(-0.5_f32, self.screen_x),
            draw_h.mul_add(-0.5_f32, self.screen_y),
        )
    }

    #[cfg(test)]
    const fn screen_pos(&self) -> (f32, f32) {
        (self.screen_x, self.screen_y)
    }

    #[cfg(test)]
    const fn vm_pos(&self) -> (i32, i32) {
        (self.vm_cursor_x, self.vm_cursor_y)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct SdlPixelFormat {
    red_bits: i32,
    green_bits: i32,
    blue_bits: i32,
    alpha_bits: i32,
    depth_bits: i32,
    stencil_bits: i32,
    stereo_enabled: bool,
}

fn sdl_gl_attribute(attr: c_int) -> i32 {
    let mut value: c_int = 0;
    // SAFETY: `value` is a valid writable `c_int` pointer for `SDL_GL_GetAttribute`.
    let rc = unsafe { SDL_GL_GetAttribute(attr, &raw mut value) };
    if rc == 0 { value.max(0) } else { 0 }
}

fn query_sdl_pixel_format() -> SdlPixelFormat {
    SdlPixelFormat {
        red_bits: sdl_gl_attribute(SDL_GL_RED_SIZE),
        green_bits: sdl_gl_attribute(SDL_GL_GREEN_SIZE),
        blue_bits: sdl_gl_attribute(SDL_GL_BLUE_SIZE),
        alpha_bits: sdl_gl_attribute(SDL_GL_ALPHA_SIZE),
        depth_bits: sdl_gl_attribute(SDL_GL_DEPTH_SIZE),
        stencil_bits: sdl_gl_attribute(SDL_GL_STENCIL_SIZE),
        stereo_enabled: sdl_gl_attribute(SDL_GL_STEREO) != 0,
    }
}

fn has_gl_extension(extensions: &str, name: &str) -> bool {
    extensions.split_whitespace().any(|ext| ext == name)
}

fn window_aspect_ratio(width: i32, height: i32) -> f32 {
    let w = f32::from(u16::try_from(width.max(1)).unwrap_or(u16::MAX));
    let h = f32::from(u16::try_from(height.max(1)).unwrap_or(u16::MAX));
    w / h
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowDisplayMode {
    Windowed,
    Fullscreen,
}

fn build_ui_gl_config(
    driver: GlDriverInfo,
    pixel_format: SdlPixelFormat,
    width: i32,
    height: i32,
    display_mode: WindowDisplayMode,
) -> UiGlConfig {
    let color_bits = pixel_format
        .red_bits
        .saturating_add(pixel_format.green_bits)
        .saturating_add(pixel_format.blue_bits)
        .saturating_add(pixel_format.alpha_bits);
    let texture_compression = if has_gl_extension(&driver.extensions, "GL_ARB_texture_compression")
        && has_gl_extension(&driver.extensions, "GL_EXT_texture_compression_s3tc")
    {
        2
    } else {
        i32::from(has_gl_extension(&driver.extensions, "GL_S3_s3tc"))
    };
    let texture_env_add_available = has_gl_extension(&driver.extensions, "GL_EXT_texture_env_add");

    UiGlConfig {
        renderer_string: driver.renderer,
        vendor_string: driver.vendor,
        version_string: driver.version,
        extensions_string: driver.extensions,
        max_texture_size: driver.max_texture_size,
        num_texture_units: driver.max_texture_units,
        color_bits,
        depth_bits: pixel_format.depth_bits,
        stencil_bits: pixel_format.stencil_bits,
        driver_type: 0,
        hardware_type: 0,
        device_supports_gamma: true,
        texture_compression,
        texture_env_add_available,
        vid_width: width,
        vid_height: height,
        window_aspect: window_aspect_ratio(width, height),
        display_frequency: 0,
        is_fullscreen: display_mode == WindowDisplayMode::Fullscreen,
        stereo_enabled: pixel_format.stereo_enabled,
        smp_active: false,
    }
}

fn query_gl_config(window_ptr: *mut c_void, width: i32, height: i32) -> UiGlConfig {
    let driver = SystemGl::new().query_driver_info();
    let pixel_format = query_sdl_pixel_format();
    // SAFETY: `window_ptr` is a live SDL_Window returned by `SDL_CreateWindow`.
    let flags = unsafe { SDL_GetWindowFlags(window_ptr) };
    let display_mode = if flags & SDL_WINDOW_FULLSCREEN != 0 {
        WindowDisplayMode::Fullscreen
    } else {
        WindowDisplayMode::Windowed
    };
    build_ui_gl_config(driver, pixel_format, width, height, display_mode)
}

fn format_gfxinfo(cfg: &UiGlConfig) -> String {
    let mode_str = if cfg.is_fullscreen {
        "fullscreen"
    } else {
        "windowed"
    };
    let hz_str = if cfg.display_frequency > 0 {
        cfg.display_frequency.to_string()
    } else {
        "N/A".to_owned()
    };
    format!(
        "GL_VENDOR: {}\nGL_RENDERER: {}\nGL_VERSION: {}\nGL_EXTENSIONS: {}\nGL_MAX_TEXTURE_SIZE: {}\nGL_MAX_TEXTURE_UNITS_ARB: {}\nPIXELFORMAT: color({}-bits) Z({}-bit) stencil({}-bits)\nMODE: {} x {} {} hz:{}\n",
        cfg.vendor_string,
        cfg.renderer_string,
        cfg.version_string,
        cfg.extensions_string,
        cfg.max_texture_size,
        cfg.num_texture_units,
        cfg.color_bits,
        cfg.depth_bits,
        cfg.stencil_bits,
        cfg.vid_width,
        cfg.vid_height,
        mode_str,
        hz_str,
    )
}

#[cfg(test)]
fn open_ui_runtime(paks: &PakSet, gl_config: UiGlConfig) -> Option<UiVmRuntime<'_>> {
    open_ui_runtime_with_console(paks, gl_config, None, UIMENU_MAIN)
}

#[cfg(test)]
fn open_ui_runtime_with_console<'a>(
    paks: &'a PakSet,
    gl_config: UiGlConfig,
    console: Option<&ConsoleState>,
    initial_menu: i32,
) -> Option<UiVmRuntime<'a>> {
    let qvm = match paks.read_file("vm/ui.qvm") {
        Ok(Some(qvm)) => qvm,
        Ok(None) => {
            eprintln!("ioquake3-rs: vm/ui.qvm not found; UI disabled");
            return None;
        }
        Err(error) => {
            eprintln!("ioquake3-rs: vm/ui.qvm: {error}");
            return None;
        }
    };
    let runtime = match UiVmRuntime::new(&qvm, paks) {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("ioquake3-rs: load vm/ui.qvm: {error}");
            return None;
        }
    };
    initialize_ui_runtime(runtime, gl_config, console, initial_menu)
}

fn open_ui_runtime_shared(
    paks: Arc<PakSet>,
    gl_config: UiGlConfig,
    console: Option<&ConsoleState>,
    initial_menu: i32,
) -> Option<UiVmRuntime<'static>> {
    let (runtime, used_fallback) =
        open_ui_runtime_with_fallback(paks, gl_config, console, initial_menu)?;
    if used_fallback {
        eprintln!("ioquake3-rs: active mod vm/ui.qvm unavailable; using baseq3 vm/ui.qvm");
    }
    Some(runtime)
}

#[cfg(test)]
fn initialize_ui_runtime<'a>(
    mut runtime: UiVmRuntime<'a>,
    gl_config: UiGlConfig,
    console: Option<&ConsoleState>,
    initial_menu: i32,
) -> Option<UiVmRuntime<'a>> {
    runtime.set_gl_config(gl_config);
    runtime.set_time_ms(1000);
    if let Some(con) = console {
        sync_console_cvars_to_host(con, &mut runtime.host);
    }
    match runtime.api_version() {
        Ok(version) => eprintln!("ioquake3-rs: ui.qvm API version {version}"),
        Err(error) => {
            eprintln!("ioquake3-rs: ui.qvm version: {error}");
            return None;
        }
    }
    if let Err(error) = runtime.init(0) {
        eprintln!("ioquake3-rs: ui.qvm init: {error}");
        return None;
    }
    if let Err(error) = runtime.set_active_menu(initial_menu) {
        eprintln!("ioquake3-rs: ui.qvm menu {initial_menu}: {error}");
        return None;
    }
    if initial_menu == UIMENU_MAIN
        && let Err(error) = runtime.mouse_event(UI_VIRTUAL_WIDTH / 2, UI_VIRTUAL_HEIGHT / 2)
    {
        eprintln!("ioquake3-rs: ui.qvm cursor center: {error}");
    }
    Some(runtime)
}

fn sync_host_cvars_to_console(host: &mut UiVmHost, console: &mut ConsoleState) {
    for (name, value) in host.take_dirty_cvars() {
        console.set_cvar_external(&name, &value);
    }
}

/// Flush all UI VM cvar writes into `console` BEFORE executing any queued UI commands
/// (such as `vid_restart` emitted by `GraphicsOptions_ApplyChanges` in `ui.qvm`), ensuring
/// commands always observe the freshly written `r_mode`, `r_fullscreen`, `r_picmip`, etc.
fn drain_ui_host_to_console(host: &mut UiVmHost, console: &mut ConsoleState) {
    sync_host_cvars_to_console(host, console);
    for line in host.prints.drain(..) {
        console.print(&line);
    }
    for command in host.commands.drain(..) {
        console.exec_ui_command(&command);
    }
}

fn sync_console_cvars_to_host(console: &ConsoleState, host: &mut UiVmHost) {
    for name in console.cvar_names() {
        let value = console.cvar_string(&name);
        if let Some(default) = console.cvar_default(&name) {
            host.set_cvar_with_default(&name, &value, &default);
        } else {
            host.set_cvar_from_string(&name, &value);
        }
    }
}

fn sync_keybinds_to_ui_host(keybinds: &ClientKeyBinds, host: &mut UiVmHost) {
    host.key_bindings.clear();
    let keys = keybinds.keys();
    for keynum in 0..256_i32 {
        if let Some(binding) = keys.get_binding(keynum)
            && !binding.is_empty()
        {
            host.set_host_key_binding(keynum, Some(binding));
        }
    }
}

fn drain_ui_keybind_changes(host: &mut UiVmHost, keybinds: &mut ClientKeyBinds) {
    for (keynum, binding) in host.drain_key_binding_changes() {
        keybinds.keys_mut().set_binding(keynum, &binding);
    }
}

fn clear_download_cvars(console: &mut ConsoleState) {
    console.set_cvar_external("cl_downloadName", "");
    console.set_cvar_external("cl_downloadSize", "0");
    console.set_cvar_external("cl_downloadCount", "0");
    console.set_cvar_external("cl_downloadTime", "0");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DownloadActivity {
    Idle,
    Active,
}

fn map_mp_ui_conn_state(
    conn_state: ClientConnState,
    mp_state: Option<NetSessionState>,
    download_activity: DownloadActivity,
) -> UiConnState {
    match conn_state {
        ClientConnState::Disconnected => UiConnState::Disconnected,
        ClientConnState::Active => UiConnState::Active,
        ClientConnState::Connecting => {
            if download_activity == DownloadActivity::Active {
                // `ui_connect.c` draws `UI_DisplayDownloadInfo` (or `"Awaiting gamestate..."`
                // while waiting for the post-`donedl` gamestate) inside `case CA_CONNECTED:`.
                return UiConnState::Connected;
            }
            match mp_state {
                // Authentic Q3A `connstate_t`:
                // CA_CONNECTING (3) = sending `getchallenge` -> "Awaiting challenge...N"
                // CA_CHALLENGING (4) = sending `connect` -> "Awaiting connection...N"
                // CA_CONNECTED (5) = netchan established -> "Awaiting gamestate..."
                // CA_LOADING (6) = gamestate parsed, loading map / awaiting first snapshot
                Some(NetSessionState::Challenging) | None => UiConnState::Connecting,
                Some(NetSessionState::Connecting) => UiConnState::Challenging,
                Some(NetSessionState::Connected) => UiConnState::Connected,
                Some(NetSessionState::Active) => UiConnState::Loading,
                Some(NetSessionState::Disconnected) => UiConnState::Disconnected,
            }
        }
    }
}

fn sync_ui_client_state_and_configstrings(
    conn_state: ClientConnState,
    mp_client: Option<&MpWorldClient>,
    mp_target_display: Option<&str>,
    pak_downloader: &PakDownloadManager,
    console: &ConsoleState,
    host: &mut UiVmHost,
) {
    let dl_progress = pak_downloader.progress_ui();
    let download_activity = if pak_downloader.is_busy() {
        DownloadActivity::Active
    } else {
        DownloadActivity::Idle
    };
    let ui_conn = map_mp_ui_conn_state(
        conn_state,
        mp_client.map(MpWorldClient::state),
        download_activity,
    );

    let (connect_packet_count, client_num, servername, message_string) = match conn_state {
        ClientConnState::Disconnected => (0, 0, String::new(), String::new()),
        ClientConnState::Connecting => {
            let count = mp_client.map_or(0, |mp| {
                i32::try_from(mp.session().connect_packet_count()).unwrap_or(i32::MAX)
            });
            let cnum = mp_client.map_or(0, |mp| mp.parser().client_num);
            let server = mp_target_display.unwrap_or("server").to_owned();
            let msg = mp_client
                .and_then(|mp| mp.session().last_server_message())
                .unwrap_or("")
                .to_owned();
            (count, cnum, server, msg)
        }
        ClientConnState::Active => {
            if let Some(mp) = mp_client {
                (
                    0,
                    mp.parser().client_num,
                    mp_target_display.unwrap_or("server").to_owned(),
                    String::new(),
                )
            } else {
                (0, 0, "localhost".to_owned(), String::new())
            }
        }
    };

    let motd_cvar = console.cvar_string("cl_motdString");
    let update_info_string = if motd_cvar.is_empty() {
        String::new()
    } else {
        format!("\\motd\\{motd_cvar}")
    };

    host.client_state = UiClientState {
        conn_state: ui_conn,
        connect_packet_count,
        client_num,
        servername,
        update_info_string,
        message_string,
    };

    host.clear_configstrings();
    if conn_state != ClientConnState::Disconnected {
        if let Some(mp) = mp_client {
            let table = &mp.cgame().configstrings;
            for cs_idx in [CS_SERVERINFO, CS_SYSTEMINFO, CS_MOTD] {
                if let Ok(idx) = usize::try_from(cs_idx)
                    && let Some(val) = table.get(idx)
                    && !val.is_empty()
                {
                    host.set_configstring(cs_idx, val);
                }
            }
        } else if let Some(map_name) = pak_downloader.saved_map_name() {
            host.set_configstring(CS_SERVERINFO, format!("\\mapname\\{map_name}"));
        }
    }

    if let Some(progress) = dl_progress
        .as_ref()
        .filter(|p| !p.remote_rel_path.is_empty())
    {
        host.set_cvar_from_string("cl_downloadName", &progress.remote_rel_path);
        host.set_cvar_from_string(
            "cl_downloadSize",
            &progress.total_bytes.unwrap_or(0).to_string(),
        );
        host.set_cvar_from_string("cl_downloadCount", &progress.bytes_downloaded.to_string());
        host.set_cvar_from_string("cl_downloadTime", &progress.started_at_ms.to_string());
    } else {
        host.set_cvar_from_string("cl_downloadName", "");
        host.set_cvar_from_string("cl_downloadSize", "0");
        host.set_cvar_from_string("cl_downloadCount", "0");
        host.set_cvar_from_string("cl_downloadTime", "0");
    }
}

fn drain_ui_sounds(runtime: &mut UiVmRuntime<'_>, audio: &mut ClientAudio, paks: &PakSet) {
    for (path, channel_raw) in runtime.host.take_pending_local_sounds() {
        let channel = SoundChannelKind::from_raw(channel_raw);
        let _ = audio.play_local_sound(paks, &path, channel);
    }
}

fn discard_ui_sounds(runtime: &mut UiVmRuntime<'_>) {
    let _ = runtime.host.take_pending_local_sounds();
    let _ = runtime.host.take_pending_background_tracks();
}

fn ensure_ui_assets<R: RefExport>(
    runtime: &UiVmRuntime<'_>,
    renderer: &mut R,
    cache: &mut UiAssetCache,
) {
    cache.sync(&runtime.host, renderer);
}

fn draw_ui_layer<R: RefExport>(
    runtime: &UiVmRuntime<'_>,
    assets: &UiAssetCache,
    white_shader: QHandle,
    cursor: &UiCursorState,
    renderer: &mut R,
) {
    draw_ui_interleaved(
        runtime,
        assets,
        white_shader,
        cursor.width,
        cursor.height,
        renderer,
        |draw| {
            let is_cursor = runtime
                .host
                .shader_name(draw.shader)
                .is_some_and(is_ui_cursor_shader);
            if is_cursor {
                cursor.cursor_draw_origin(draw.w, draw.h)
            } else {
                (draw.x, draw.y)
            }
        },
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "glyph drawing helper passes text slice, pixel rect, font handle, color, and renderer"
)]
fn draw_raw_glyphs<R: RefExport>(
    renderer: &mut R,
    text: &[u8],
    x: f32,
    y: f32,
    char_w: f32,
    char_h: f32,
    font_shader: QHandle,
    color: [f32; 4],
) {
    renderer.set_color(Some(color));
    let mut cursor_x = x;
    for &byte in text {
        if byte > 32 && byte != 127 {
            let (u0, v0, u1, v1) = glyph_uv(byte);
            renderer.draw_stretch_pic(cursor_x, y, char_w, char_h, u0, v0, u1, v1, font_shader);
        }
        cursor_x += char_w;
    }
}

fn draw_colored_glyphs<R: RefExport>(
    renderer: &mut R,
    text: &[u8],
    x: f32,
    y: f32,
    char_w: f32,
    char_h: f32,
    font_shader: QHandle,
) {
    let mut cursor_x = x;
    for cell in parse_colored(text) {
        if cell.ch > 32 && cell.ch != 127 {
            let color = COLOR_TABLE[usize::from(cell.color & 7)];
            renderer.set_color(Some(color));
            let (u0, v0, u1, v1) = glyph_uv(cell.ch);
            renderer.draw_stretch_pic(cursor_x, y, char_w, char_h, u0, v0, u1, v1, font_shader);
        }
        cursor_x += char_w;
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "console overlay renderer draws solid console backdrop, separator, scrollback, prompt, cursor, notify lines, and chat prompt"
)]
fn draw_console_layer<R: RefExport>(
    renderer: &mut R,
    console: &ConsoleState,
    chat_prompt: &ChatPromptState,
    console_shader: QHandle,
    font_shader: QHandle,
    white_shader: QHandle,
    width: i32,
    height: i32,
    now_ms: u32,
    layer_mode: ConsoleLayerMode,
) {
    const MAX_NOTIFY_LINES: usize = 4;

    let scale = console.cvar_float("con_scale").clamp(1.0, 4.0);
    let char_w = SMALLCHAR_WIDTH * scale;
    let char_h = SMALLCHAR_HEIGHT * scale;
    let width_f = int_to_f32(width);
    let frac = match layer_mode {
        ConsoleLayerMode::DisconnectedFullscreen => 1.0,
        ConsoleLayerMode::ActiveGameplay | ConsoleLayerMode::OverlayOnly => console.display_frac(),
    };
    if frac > 0.0 {
        let lines_px = frac_to_px(frac, height);
        if lines_px > 0 {
            let lines_f = int_to_f32(lines_px);
            // Authentic `Con_DrawSolidConsole`: opaque `console` shader (`[1, 1, 1, 1]`).
            renderer.set_color(Some([1.0, 1.0, 1.0, 1.0]));
            renderer.draw_stretch_pic(
                0.0,
                0.0,
                width_f,
                lines_f,
                0.0,
                0.0,
                1.0,
                1.0,
                console_shader,
            );
            renderer.set_color(Some([1.0, 0.0, 0.0, 1.0]));
            renderer.draw_stretch_pic(
                0.0,
                (lines_f - 2.0).max(0.0),
                width_f,
                2.0,
                0.0,
                0.0,
                1.0,
                1.0,
                white_shader,
            );
            let input_y = lines_f - 2.0 * char_h;
            let scroll = console.scroll();
            if scroll > 0 {
                draw_raw_glyphs(
                    renderer,
                    b"^^^^",
                    char_w,
                    input_y - char_h,
                    char_w,
                    char_h,
                    font_shader,
                    [1.0, 0.0, 0.0, 1.0],
                );
            }
            let text_bottom = if scroll > 0 {
                input_y - char_h
            } else {
                input_y
            };
            let rows = row_capacity(text_bottom, char_h);
            let visible = console.visible_lines(rows);
            let count = usize_to_f32(visible.len());
            for (index, line) in visible.iter().enumerate() {
                let y = text_bottom - (count - usize_to_f32(index)) * char_h;
                draw_colored_glyphs(renderer, line, char_w, y, char_w, char_h, font_shader);
            }
            draw_raw_glyphs(
                renderer,
                b"]",
                char_w,
                input_y,
                char_w,
                char_h,
                font_shader,
                [1.0, 1.0, 1.0, 1.0],
            );
            draw_raw_glyphs(
                renderer,
                console.input(),
                2.0 * char_w,
                input_y,
                char_w,
                char_h,
                font_shader,
                [1.0, 1.0, 1.0, 1.0],
            );
            if (now_ms / 400).is_multiple_of(2) {
                let cursor_x = 2.0 * char_w + usize_to_f32(console.cursor()) * char_w;
                renderer.set_color(Some([1.0, 1.0, 1.0, 0.85]));
                renderer.draw_stretch_pic(
                    cursor_x,
                    input_y,
                    2.0,
                    char_h,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    white_shader,
                );
            }
            let version = b"Q3 1.32b";
            let version_x = width_f - (usize_to_f32(version.len()) + 1.0) * char_w;
            draw_raw_glyphs(
                renderer,
                version,
                version_x,
                lines_f - char_h,
                char_w,
                char_h,
                font_shader,
                [1.0, 0.0, 0.0, 1.0],
            );
            renderer.set_color(None);
            return;
        }
    }
    // Authentic `Con_DrawNotify`: floating colored glyphs at top-left (`x = char_w, y = 0`),
    // up to 4 lines, with ZERO background rectangle behind them.
    if !console.is_open() && layer_mode == ConsoleLayerMode::ActiveGameplay {
        let notify = console.notify_lines(now_ms, MAX_NOTIFY_LINES);
        if !notify.is_empty() {
            for (index, line) in notify.iter().enumerate() {
                draw_colored_glyphs(
                    renderer,
                    line,
                    char_w,
                    usize_to_f32(index) * char_h,
                    char_w,
                    char_h,
                    font_shader,
                );
            }
            renderer.set_color(None);
        }
        if let Some(mode) = chat_prompt.mode() {
            let prompt_y = if notify.is_empty() {
                4.0
            } else {
                8.0 + usize_to_f32(notify.len()) * char_h
            };
            let label = mode.prompt_label().as_bytes();
            let label_color = match mode {
                ChatPromptMode::Say => [1.0, 1.0, 1.0, 1.0],
                ChatPromptMode::SayTeam => [0.0, 1.0, 1.0, 1.0],
            };
            renderer.set_color(Some([0.0, 0.0, 0.0, 0.55]));
            renderer.draw_stretch_pic(
                0.0,
                prompt_y - 2.0,
                width_f,
                char_h + 6.0,
                0.0,
                0.0,
                1.0,
                1.0,
                white_shader,
            );
            draw_raw_glyphs(
                renderer,
                label,
                char_w,
                prompt_y,
                char_w,
                char_h,
                font_shader,
                label_color,
            );
            let input_x = char_w + usize_to_f32(label.len()) * char_w;
            draw_raw_glyphs(
                renderer,
                chat_prompt.input(),
                input_x,
                prompt_y,
                char_w,
                char_h,
                font_shader,
                [1.0, 1.0, 1.0, 1.0],
            );
            if (now_ms / 400).is_multiple_of(2) {
                let cursor_x = input_x + usize_to_f32(chat_prompt.cursor()) * char_w;
                renderer.set_color(Some([1.0, 1.0, 1.0, 0.85]));
                renderer.draw_stretch_pic(
                    cursor_x,
                    prompt_y,
                    2.0,
                    char_h,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    white_shader,
                );
            }
            renderer.set_color(None);
        }
    }
}

/// Compute the `SDL_Delay` duration in milliseconds needed to honor `com_maxfps`.
///
/// Mirrors `Com_Frame` (`code/qcommon/common.c`): `com_maxfps <= 0` is uncapped (`0` ms),
/// while positive values cap frame rate to `1..=1000` Hz.
#[cfg(test)]
fn frame_delay_ms_for_maxfps(maxfps: i32, elapsed_ms: u32) -> u32 {
    if maxfps <= 0 {
        return 0;
    }
    let clamped = u32::try_from(maxfps.clamp(1, 1000)).unwrap_or(85);
    let target_ms = (1000 / clamped).max(1);
    target_ms.saturating_sub(elapsed_ms)
}

/// Authentic `Com_Frame` (`code/qcommon/common.c:3128-3167`) millisecond frame pacer.
///
/// Guarantees every display frame advances `SDL_GetTicks()` by at least `1 ms` (eliminating
/// `0 ms` duplicate-timestamp frames at 1000+ FPS that stall `cl.serverTime` and waste
/// prediction history) while carrying over fractional millisecond bias for steady `com_maxfps`.
#[derive(Clone, Copy, Debug, Default)]
struct FramePacer {
    bias_ms: i32,
}

impl FramePacer {
    /// Compute the target minimum millisecond duration for this frame given `maxfps` and the
    /// previous frame's actual elapsed milliseconds (`prev_elapsed_ms`).
    fn next_target_ms(&mut self, maxfps: i32, prev_elapsed_ms: i32) -> u32 {
        let base_min = if maxfps > 0 {
            let clamped = maxfps.clamp(1, 1000);
            (1000 / clamped).max(1)
        } else {
            1
        };
        if prev_elapsed_ms > 0 {
            self.bias_ms = (self.bias_ms + prev_elapsed_ms - base_min).clamp(-base_min, base_min);
        }
        let adjusted = (base_min - self.bias_ms).max(1);
        u32::try_from(adjusted).unwrap_or(1)
    }

    /// Wait until `SDL_GetTicks()` has advanced at least `target_ms` (`>= 1 ms`) past
    /// `frame_start_ticks`, sleeping with `SDL_Delay` when `>= 2 ms` remain and yielding for
    /// the final millisecond to avoid OS timer oversleep jitter.
    fn wait_until_next_tick(frame_start_ticks: u32, target_ms: u32) {
        let min_target = target_ms.max(1);
        loop {
            // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
            let elapsed = unsafe { SDL_GetTicks() }.wrapping_sub(frame_start_ticks);
            if elapsed >= min_target {
                break;
            }
            let remaining = min_target - elapsed;
            if remaining >= 2 {
                // SAFETY: SDL_Delay accepts milliseconds.
                unsafe { SDL_Delay(remaining - 1) };
            } else {
                std::thread::yield_now();
            }
        }
    }
}

/// Resolve the destination path for `screenshot [name]` / `screenshotJPEG [name]` inside
/// `<write_gamedir>/screenshots/` (authentic Q3A `baseq3/screenshots/` or `~/.q3a/baseq3/screenshots/`).
fn next_screenshot_path_in_dir(
    write_gamedir: &Path,
    name_arg: &str,
    ext: &str,
    counter: &mut u32,
) -> PathBuf {
    let rel = next_screenshot_path(name_arg, ext, counter);
    if rel.is_absolute() {
        rel
    } else {
        write_gamedir.join(rel)
    }
}

/// Resolve the relative destination path for `screenshot [name]` / `screenshotJPEG [name]`.
fn next_screenshot_path(name_arg: &str, ext: &str, counter: &mut u32) -> PathBuf {
    let trimmed = name_arg.trim().trim_matches('"');
    if !trimmed.is_empty() {
        let cleaned = trimmed.replace('\\', "/");
        let base = if cleaned.contains('/') {
            cleaned
        } else {
            format!("screenshots/{cleaned}")
        };
        let has_known_ext = Path::new(&base).extension().is_some_and(|e| {
            e.eq_ignore_ascii_case("png")
                || e.eq_ignore_ascii_case("jpg")
                || e.eq_ignore_ascii_case("jpeg")
                || e.eq_ignore_ascii_case("tga")
        });
        let with_ext = if has_known_ext {
            base
        } else {
            format!("{base}.{ext}")
        };
        return PathBuf::from(with_ext);
    }
    let idx = *counter;
    *counter = counter.saturating_add(1);
    PathBuf::from(format!("screenshots/shot{idx:04}.{ext}"))
}

fn draw_centered_colored_line<R: RefExport>(
    renderer: &mut R,
    text: &str,
    center_x: f32,
    y: f32,
    char_w: f32,
    char_h: f32,
    font_shader: QHandle,
) {
    let visible_len = parse_colored(text.as_bytes()).len();
    let x = (center_x - usize_to_f32(visible_len) * char_w * 0.5).max(char_w);
    draw_colored_glyphs(renderer, text.as_bytes(), x, y, char_w, char_h, font_shader);
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "renders authentic black connecting screen overlay with target, phase, download progress bar, server message, and controls hint"
)]
fn draw_connecting_screen<R: RefExport>(
    renderer: &mut R,
    target_label: &str,
    phase_status: &str,
    server_message: Option<&str>,
    download_progress: Option<&DownloadUiProgress>,
    font_shader: QHandle,
    white_shader: QHandle,
    width: i32,
    height: i32,
) {
    let width_f = int_to_f32(width.max(1));
    let height_f = int_to_f32(height.max(1));

    // Solid black cleared background — NEVER reveal offline q3dm1 while connecting.
    renderer.set_color(Some([0.0, 0.0, 0.0, 1.0]));
    renderer.draw_stretch_pic(
        0.0,
        0.0,
        width_f,
        height_f,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );

    let scale = (height_f / 480.0).clamp(1.0, 2.5);
    let title_w = SMALLCHAR_WIDTH * scale * 1.5;
    let title_h = SMALLCHAR_HEIGHT * scale * 1.5;
    let body_w = SMALLCHAR_WIDTH * scale * 1.15;
    let body_h = SMALLCHAR_HEIGHT * scale * 1.15;

    let box_w = (width_f * 0.72).clamp(360.0, 900.0);
    let box_h = if download_progress.is_some() {
        (height_f * 0.42).clamp(210.0, 380.0)
    } else {
        (height_f * 0.34).clamp(170.0, 320.0)
    };
    let box_x = (width_f - box_w) * 0.5;
    let box_y = (height_f - box_h) * 0.5;
    let center_x = width_f * 0.5;

    // Subtle dark panel with authentic Q3 red-amber border.
    renderer.set_color(Some([0.06, 0.06, 0.08, 0.92]));
    renderer.draw_stretch_pic(box_x, box_y, box_w, box_h, 0.0, 0.0, 1.0, 1.0, white_shader);
    renderer.set_color(Some([0.75, 0.12, 0.08, 0.95]));
    renderer.draw_stretch_pic(box_x, box_y, box_w, 2.0, 0.0, 0.0, 1.0, 1.0, white_shader);
    renderer.draw_stretch_pic(
        box_x,
        box_y + box_h - 2.0,
        box_w,
        2.0,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );

    let title = format!("^3Connecting to {target_label}");
    draw_centered_colored_line(
        renderer,
        &title,
        center_x,
        box_y + box_h * 0.16,
        title_w,
        title_h,
        font_shader,
    );

    if let Some(dl) = download_progress {
        let dl_headline = format!("^7{}", dl.headline);
        draw_centered_colored_line(
            renderer,
            &dl_headline,
            center_x,
            box_y + box_h * 0.36,
            body_w,
            body_h,
            font_shader,
        );

        let bar_w = box_w * 0.78;
        let bar_h = (12.0 * scale).clamp(10.0, 24.0);
        let bar_x = center_x - bar_w * 0.5;
        let bar_y = box_y + box_h * 0.50;
        renderer.set_color(Some([0.16, 0.16, 0.20, 0.95]));
        renderer.draw_stretch_pic(bar_x, bar_y, bar_w, bar_h, 0.0, 0.0, 1.0, 1.0, white_shader);
        if let Some(frac) = dl.fraction {
            let clamped = frac.clamp(0.0, 1.0);
            renderer.set_color(Some([0.85, 0.45, 0.10, 0.98]));
            renderer.draw_stretch_pic(
                bar_x + 2.0,
                bar_y + 2.0,
                ((bar_w - 4.0) * clamped).max(0.0),
                (bar_h - 4.0).max(2.0),
                0.0,
                0.0,
                1.0,
                1.0,
                white_shader,
            );
        }

        let dl_detail = format!("^2{}", dl.detail);
        draw_centered_colored_line(
            renderer,
            &dl_detail,
            center_x,
            box_y + box_h * 0.63,
            body_w,
            body_h,
            font_shader,
        );
    } else {
        let phase_line = format!("^7{phase_status}");
        draw_centered_colored_line(
            renderer,
            &phase_line,
            center_x,
            box_y + box_h * 0.45,
            body_w,
            body_h,
            font_shader,
        );

        if let Some(msg) = server_message
            && !msg.trim().is_empty()
        {
            let first_line = msg.lines().next().unwrap_or(msg).trim();
            let server_line = format!("^1{first_line}");
            draw_centered_colored_line(
                renderer,
                &server_line,
                center_x,
                box_y + box_h * 0.62,
                body_w,
                body_h,
                font_shader,
            );
        }
    }

    draw_centered_colored_line(
        renderer,
        "^7Press ^3ESC^7 to cancel / ^3~^7 for console",
        center_x,
        box_y + box_h * 0.80,
        body_w,
        body_h,
        font_shader,
    );
    renderer.set_color(None);
}

fn capture_screenshot_with_format(
    renderer: &mut Q3Renderer<SystemGl>,
    width: u32,
    height: u32,
    path: &Path,
    format: ImageFormat,
) -> Result<(), PlatformError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            PlatformError(format!(
                "create screenshot dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    let w_i32 = i32::try_from(width).unwrap_or(1280);
    let h_i32 = i32::try_from(height).unwrap_or(720);
    let raw = renderer.read_pixels_rgba(0, 0, w_i32, h_i32);
    let row_bytes = usize::try_from(width).unwrap_or(0) * 4;
    let h_usize = usize::try_from(height).unwrap_or(0);
    if raw.len() < row_bytes * h_usize || row_bytes == 0 || h_usize == 0 {
        return Err(PlatformError(
            "screenshot framebuffer readback empty".into(),
        ));
    }
    let mut flipped = vec![0_u8; row_bytes * h_usize];
    for row in 0..h_usize {
        let src_start = (h_usize - 1 - row) * row_bytes;
        let dst_start = row * row_bytes;
        flipped[dst_start..dst_start + row_bytes]
            .copy_from_slice(&raw[src_start..src_start + row_bytes]);
    }
    if format == ImageFormat::Jpeg {
        let mut rgb = Vec::with_capacity((flipped.len() / 4) * 3);
        for pixel in flipped.as_chunks::<4>().0 {
            rgb.extend_from_slice(&pixel[..3]);
        }
        image::save_buffer_with_format(path, &rgb, width, height, ColorType::Rgb8, format)
    } else {
        image::save_buffer_with_format(path, &flipped, width, height, ColorType::Rgba8, format)
    }
    .map_err(|error| PlatformError(format!("save screenshot {}: {error}", path.display())))
}

fn capture_screenshot(
    renderer: &mut Q3Renderer<SystemGl>,
    width: u32,
    height: u32,
    path: &Path,
) -> Result<(), PlatformError> {
    capture_screenshot_with_format(renderer, width, height, path, ImageFormat::Png)
}

fn world_center_and_radius(renderer: &Q3Renderer<SystemGl>) -> ([f32; 3], f32) {
    let Some(world) = renderer.world() else {
        return ([0.0; 3], 2048.0);
    };
    let [mins, maxs] = world.world_bounds();
    let center = [
        f32::midpoint(mins[0], maxs[0]),
        f32::midpoint(mins[1], maxs[1]),
        f32::midpoint(mins[2], maxs[2]),
    ];
    let half = [
        (maxs[0] - mins[0]) * 0.5,
        (maxs[1] - mins[1]) * 0.5,
        (maxs[2] - mins[2]) * 0.5,
    ];
    let radius = vector_length(&half).max(512.0);
    (center, radius)
}

fn exec_cfg_script(console: &mut ConsoleState, paks: &PakSet, filename: &str) {
    let content = std::fs::read_to_string(filename).ok().or_else(|| {
        paks.read_file(filename)
            .ok()
            .flatten()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    });
    let Some(script) = content else {
        console.print(&format!("couldn't exec {filename}\n"));
        return;
    };
    console.print(&format!("execing {filename}\n"));
    for raw_line in script.lines() {
        let stripped = raw_line.split("//").next().map_or("", str::trim);
        if !stripped.is_empty() {
            console.exec_ui_command(stripped);
        }
    }
}

fn parse_give_weapon_slot(target: &str) -> Option<WeaponSlot> {
    let normalized = target
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    match normalized.as_str() {
        "gauntlet" | "weapon_gauntlet" => Some(WeaponSlot::Gauntlet),
        "machinegun" | "mg" | "weapon_machinegun" => Some(WeaponSlot::Machinegun),
        "shotgun" | "sg" | "weapon_shotgun" => Some(WeaponSlot::Shotgun),
        "grenade"
        | "grenades"
        | "grenadelauncher"
        | "grenade launcher"
        | "gl"
        | "weapon_grenadelauncher" => Some(WeaponSlot::GrenadeLauncher),
        "rocket"
        | "rockets"
        | "rocketlauncher"
        | "rocket launcher"
        | "rl"
        | "weapon_rocketlauncher" => Some(WeaponSlot::RocketLauncher),
        "rail" | "railgun" | "rg" | "weapon_railgun" => Some(WeaponSlot::Railgun),
        "lightning" | "lightninggun" | "lightning gun" | "lg" | "weapon_lightning" => {
            Some(WeaponSlot::LightningGun)
        }
        "plasma" | "plasmagun" | "plasma gun" | "pg" | "weapon_plasmagun" => {
            Some(WeaponSlot::PlasmaGun)
        }
        "bfg" | "bfg10k" | "weapon_bfg" => Some(WeaponSlot::Bfg10k),
        _ => None,
    }
}

fn parse_give_weapon_args(args: &str) -> Option<(WeaponSlot, Option<i32>)> {
    let trimmed = args.trim();
    if let Some(slot) = parse_give_weapon_slot(trimmed) {
        return Some((slot, None));
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() >= 2
        && let Some(last) = tokens.last()
        && let Ok(explicit_ammo) = last.parse::<i32>()
    {
        let prefix = tokens[..tokens.len() - 1].join(" ");
        if let Some(slot) = parse_give_weapon_slot(&prefix) {
            return Some((slot, Some(explicit_ammo.clamp(0, 200))));
        }
    }
    None
}

fn apply_give_cheat(args: &str, session: &mut GameplaySession, console: &mut ConsoleState) {
    let mut parts = args.split_whitespace();
    let Some(kind) = parts.next() else {
        console.print("usage: give <all|health|armor|weapons|ammo|weapon_name> [amount]\n");
        return;
    };
    let amount = parts.next().and_then(|s| s.parse::<i32>().ok());
    let lowered = kind.to_ascii_lowercase();
    match lowered.as_str() {
        "all" => {
            if session.is_dead() {
                session.reset_alive_state();
            }
            session.pm.ps.stats[STAT_HEALTH] = 200;
            session.pm.ps.stats[STAT_ARMOR] = 200;
            for slot in WeaponSlot::ALL {
                session.weapons.give_weapon(slot.index(), 200);
            }
            sync_weapons_to_player_state(
                &session.weapons,
                session.selected_weapon,
                &mut session.pm.ps,
            );
            console.print("Gave all weapons, ammo, health, and armor.\n");
        }
        "health" => {
            if session.is_dead() {
                session.reset_alive_state();
            }
            let hp = amount.unwrap_or(200).clamp(1, 999);
            session.pm.ps.stats[STAT_HEALTH] = hp;
            console.print(&format!("Health set to {hp}.\n"));
        }
        "armor" => {
            let ap = amount.unwrap_or(200).clamp(0, 999);
            session.pm.ps.stats[STAT_ARMOR] = ap;
            console.print(&format!("Armor set to {ap}.\n"));
        }
        "weapons" => {
            for slot in WeaponSlot::ALL {
                session.weapons.give_weapon(slot.index(), 0);
            }
            sync_weapons_to_player_state(
                &session.weapons,
                session.selected_weapon,
                &mut session.pm.ps,
            );
            console.print("Gave all weapons.\n");
        }
        "ammo" => {
            let amt = amount.unwrap_or(100).clamp(1, 200);
            for slot in WeaponSlot::ALL {
                session.weapons.give_ammo(slot.index(), amt);
            }
            sync_weapons_to_player_state(
                &session.weapons,
                session.selected_weapon,
                &mut session.pm.ps,
            );
            console.print(&format!("Gave +{amt} ammo.\n"));
        }
        _ => {
            if try_give_powerup(kind, amount, session, console) {
                return;
            }
            if let Some((slot, ammo_override)) = parse_give_weapon_args(args) {
                let grant_ammo = ammo_override.unwrap_or_else(|| slot.starting_ammo());
                session.weapons.give_weapon(slot.index(), grant_ammo);
                sync_weapons_to_player_state(
                    &session.weapons,
                    session.selected_weapon,
                    &mut session.pm.ps,
                );
                console.print(&format!("Gave {}.\n", slot.name()));
            } else {
                console.print(&format!("give: unsupported target \"{kind}\"\n"));
            }
        }
    }
}

fn try_give_powerup(
    kind: &str,
    amount: Option<i32>,
    session: &mut GameplaySession,
    console: &mut ConsoleState,
) -> bool {
    let spec = match kind {
        "quad" | "quaddamage" => Some((PW_QUAD, "Quad Damage", 30)),
        "battlesuit" | "enviro" | "envirosuit" => Some((PW_BATTLESUIT, "Battle Suit", 30)),
        "haste" | "speed" => Some((PW_HASTE, "Haste", 30)),
        "invis" | "invisibility" => Some((PW_INVIS, "Invisibility", 30)),
        "regen" | "regeneration" => Some((PW_REGEN, "Regeneration", 30)),
        "flight" => Some((PW_FLIGHT, "Flight", 60)),
        _ => None,
    };
    if let Some((slot, label, default_secs)) = spec {
        give_timed_powerup(
            session,
            console,
            slot,
            label,
            amount.unwrap_or(default_secs),
        );
        true
    } else {
        false
    }
}

fn give_timed_powerup(
    session: &mut GameplaySession,
    console: &mut ConsoleState,
    slot: usize,
    label: &str,
    default_secs: i32,
) {
    let secs = default_secs.clamp(1, 999);
    let now = session.last_powerup_check_ms;
    let base = if session.pm.ps.powerups[slot] > now {
        session.pm.ps.powerups[slot]
    } else {
        now - (now % 1000)
    };
    session.pm.ps.powerups[slot] = base.saturating_add(secs.saturating_mul(1000));
    console.print(&format!("Gave {label} ({secs}s).\n"));
}

fn print_status_report(
    map_world: &ActiveMapWorld,
    session: &GameplaySession,
    sub: &ClientSubsystems,
    console: &mut ConsoleState,
) {
    let net_desc = sub.mp_client.as_ref().map_or_else(
        || {
            if let Some(demo) = sub.demo_player.as_ref() {
                format!("demo:{}", demo.map_name())
            } else if let Some(listen) = sub.listen_server.as_ref() {
                format!(
                    "listen:{} ({} active/{} slots)",
                    listen.bound_addr(),
                    listen.active_remote_clients(),
                    listen.connected_slots()
                )
            } else {
                "offline/local".to_owned()
            }
        },
        |mp| match mp.state() {
            NetSessionState::Disconnected => "disconnected".to_owned(),
            NetSessionState::Challenging => "challenging".to_owned(),
            NetSessionState::Connecting => "connecting".to_owned(),
            NetSessionState::Connected => "connected".to_owned(),
            NetSessionState::Active => format!("active({})", mp.server_map().unwrap_or("?")),
        },
    );
    console.print(&format!(
        "map: {} | protocol: {} | net: {} | HP {} AP {} | score {} | bots: {}/{}\n",
        map_world.map_name,
        console.cvar_int("cl_protocol"),
        net_desc,
        session.pm.ps.stats[STAT_HEALTH],
        session.pm.ps.stats[STAT_ARMOR],
        session.score,
        session.bots.live_bot_count(),
        session.bots.bots().len()
    ));
    for bot in session.bots.bots() {
        let team_suffix = bot
            .team
            .as_deref()
            .map_or_else(String::new, |t| format!(" team {t}"));
        console.print(&format!(
            "  bot #{}: {} ({}, skill {:.1}{}) HP {} frags {} deaths {}\n",
            bot.id,
            bot.name,
            bot.model_spec(),
            bot.skill,
            team_suffix,
            bot.health(),
            bot.frags,
            bot.deaths
        ));
    }
}

fn apply_bot_or_cheat_command<R: RefExport>(
    cmd: &str,
    rest: &str,
    renderer: &mut R,
    bot_ctx: &mut BotHostContext<'_>,
    session: &mut GameplaySession,
    console: &mut ConsoleState,
    now_i32: i32,
) -> bool {
    match cmd {
        "addbot" => {
            let Some(parsed) = parse_addbot_args(rest) else {
                console
                    .print("Usage: addbot <botname> [skill 1-5] [team] [msec delay] [altname]\n");
                return true;
            };
            let sp_skill = console.cvar_float("g_spSkill");
            let fallback_skill = if sp_skill >= 1.0 {
                sp_skill
            } else {
                bot_ctx.default_skill
            };
            let skill = parsed.skill.unwrap_or(fallback_skill).clamp(1.0, 5.0);
            match session.bots.add_bot_spec(
                &parsed.name,
                skill,
                parsed.team.as_deref(),
                parsed.altname.as_deref(),
                now_i32,
            ) {
                Ok(added) => {
                    let _ = bot_ctx.assets.ensure_rig(renderer, &added.model_spec());
                    console.print(&format!(
                        "Added bot {} ({}) (skill {:.1})\n",
                        added.name,
                        added.model_spec(),
                        added.skill
                    ));
                }
                Err(AddBotError::BotNotDefined(missing)) => {
                    console.print(&format!("^1Error: Bot '{missing}' not defined\n"));
                }
                Err(AddBotError::NoSpawnPoints) => {
                    console.print("addbot: no spawn points available on this map\n");
                }
            }
            true
        }
        "kick" => {
            if let Some(target) = parse_kick_arg(rest) {
                let removed = session.bots.kick_bots(&target);
                console.print(&format!("Kicked {removed} bot(s) matching \"{target}\"\n"));
            } else {
                console.print("usage: kick <botname|allbots>\n");
            }
            true
        }
        "clientkick" => {
            if let Ok(client_num) = rest.trim().parse::<i32>() {
                if session.bots.kick_client_num(client_num) {
                    console.print(&format!("Kicked client #{client_num}\n"));
                } else {
                    console.print(&format!("clientkick: no bot with client #{client_num}\n"));
                }
            } else {
                console.print("usage: clientkick <clientNum>\n");
            }
            true
        }
        _ => apply_cheat_command(cmd, rest, session, console),
    }
}

fn apply_cheat_command(
    cmd: &str,
    rest: &str,
    session: &mut GameplaySession,
    console: &mut ConsoleState,
) -> bool {
    match cmd {
        "god" => {
            if console.cvar_int("sv_cheats") == 0 {
                console.print("Cheats are not enabled on this server.\n");
            } else {
                session.god_mode = !session.god_mode;
                if session.god_mode && (session.is_dead() || session.pm.ps.stats[STAT_HEALTH] <= 0)
                {
                    session.reset_alive_state();
                }
                let state = if session.god_mode { "ON" } else { "OFF" };
                console.print(&format!("godmode {state}\n"));
            }
            true
        }
        "noclip" => {
            if console.cvar_int("sv_cheats") == 0 {
                console.print("Cheats are not enabled on this server.\n");
            } else {
                session.noclip = session.noclip.toggled();
                let state = if session.noclip.is_enabled() {
                    "ON"
                } else {
                    "OFF"
                };
                console.print(&format!("noclip {state}\n"));
            }
            true
        }
        "kill" => {
            if !session.is_dead() {
                session.god_mode = false;
                session.pm.ps.stats[STAT_HEALTH] = 0;
                console.print("You killed yourself.\n");
            }
            true
        }
        "give" => {
            if console.cvar_int("sv_cheats") == 0 {
                console.print("Cheats are not enabled on this server.\n");
            } else {
                apply_give_cheat(rest, session, console);
            }
            true
        }
        _ => false,
    }
}

fn active_browser_state<'a>(
    ui_runtime: &'a mut Option<UiVmRuntime<'_>>,
    fallback: &'a mut ServerBrowserState,
) -> &'a mut ServerBrowserState {
    if let Some(runtime) = ui_runtime.as_mut() {
        &mut runtime.host.server_browser
    } else {
        fallback
    }
}

fn configured_master_servers(console: &ConsoleState) -> Vec<String> {
    (1..=MAX_MASTER_SERVERS)
        .map(|i| console.cvar_string(&format!("sv_master{i}")))
        .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "starts fullscreen `RoQ` cinematic playback across audio, renderer, UI VM, and console"
)]
fn start_cinematic_playback(
    movie_name: &str,
    mode: ioq3_cgame::cin::LoopMode,
    paks: &PakSet,
    renderer: &mut Q3Renderer<SystemGl>,
    conn_state: &mut ClientConnState,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    now_i32: i32,
) {
    match CinematicPlayer::open(paks, movie_name, mode, now_i32) {
        Ok(player) => {
            sub.disconnect_all_and_sync(console);
            *conn_state = ClientConnState::Disconnected;
            audio.stop_all();
            renderer.reset_cinematic_texture();
            console.close();
            if let Some(runtime) = ui_runtime.as_mut() {
                let _ = runtime.set_active_menu(UIMENU_NONE);
                runtime.host.clear_frame_draws();
                discard_ui_sounds(runtime);
                *ui_fullscreen = false;
            }
            console.print(&format!("Playing cinematic {}\n", player.name()));
            sub.active_cinematic = Some(player);
        }
        Err(err) => {
            console.print(&format!("^3cinematic {movie_name}: {err}\n"));
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "stops active RoQ cinematic and advances nextmap or restores UIMENU_MAIN"
)]
fn stop_cinematic_and_advance(
    paks: &PakSet,
    renderer: &mut Q3Renderer<SystemGl>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    now_i32: i32,
) {
    sub.active_cinematic = None;
    audio.clear_cinematic_audio();
    renderer.reset_cinematic_texture();

    let next = console.cvar_string("nextmap");
    let next_trimmed = next.trim();
    if !next_trimmed.is_empty() {
        console.set_cvar_external("nextmap", "");
        console.exec_ui_command(next_trimmed);
        return;
    }

    if let Some(runtime) = ui_runtime.as_mut() {
        sync_console_cvars_to_host(console, &mut runtime.host);
        let _ = runtime.set_active_menu(UIMENU_MAIN);
        let _ = runtime.refresh(now_i32);
        *ui_fullscreen = runtime.is_fullscreen().is_ok_and(|v| v != 0);
        drain_ui_music_commands(runtime, paks, audio, console);
        drain_ui_host_to_console(&mut runtime.host, console);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "dispatches cinematic playback and UI cinematics commands across renderer, paks, UI VM, and audio"
)]
fn apply_cinematic_command(
    lowered: &str,
    rest: &str,
    conn_state: &mut ClientConnState,
    paks: &Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    now_i32: i32,
) -> bool {
    match lowered {
        "cinematic" => {
            let Some((movie_name, mode)) = parse_cinematic_args(rest) else {
                console.print("usage: cinematic <filename.roq> [0|1|2]\n");
                return true;
            };
            start_cinematic_playback(
                &movie_name,
                mode,
                paks,
                renderer,
                conn_state,
                sub,
                ui_runtime,
                ui_fullscreen,
                console,
                audio,
                now_i32,
            );
            true
        }
        "stopcinematic" => {
            if sub.active_cinematic.is_some() {
                stop_cinematic_and_advance(
                    paks,
                    renderer,
                    sub,
                    ui_runtime,
                    ui_fullscreen,
                    console,
                    audio,
                    now_i32,
                );
            }
            true
        }
        "ui_cinematics" => {
            if let Some(runtime) = ui_runtime.as_mut() {
                let idx_str = rest.split_whitespace().next().unwrap_or("0");
                sync_console_cvars_to_host(console, &mut runtime.host);
                let _ = runtime.console_command(now_i32, &["ui_cinematics", idx_str]);
                *ui_fullscreen = runtime.is_fullscreen().is_ok_and(|v| v != 0);
                drain_ui_music_commands(runtime, paks, audio, console);
                drain_ui_host_to_console(&mut runtime.host, console);
                console.close();
            }
            true
        }
        _ => false,
    }
}

fn apply_demo_record_command(
    lowered: &str,
    rest: &str,
    paks: &PakSet,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
) -> bool {
    if lowered == "record" {
        if sub.demo_player.is_some() {
            console.print("Cannot record while playing a demo.\n");
        } else if let Some(mp) = sub.mp_client.as_mut() {
            let demos_dir = paks
                .basedir()
                .map_or_else(|| PathBuf::from("demos"), |base| base.join("demos"));
            let requested = (!rest.trim().is_empty()).then_some(rest.trim());
            match mp.start_demo_recording(&demos_dir, requested) {
                Ok(path) => {
                    let display_name = path
                        .file_name()
                        .and_then(|os| os.to_str())
                        .unwrap_or("demo.dm_68");
                    console.print(&format!("recording to demos/{display_name}.\n"));
                }
                Err(err) => console.print(&format!("^3record failed: {err}\n")),
            }
        } else {
            console.print("You must be in a level to record.\n");
        }
        return true;
    }

    if let Some(mp) = sub.mp_client.as_mut() {
        match mp.stop_demo_recording() {
            Ok(Some((path, packets))) => {
                let display_name = path
                    .file_name()
                    .and_then(|os| os.to_str())
                    .unwrap_or("demo.dm_68");
                console.print(&format!(
                    "Stopped demo. Saved demos/{display_name} ({packets} packets).\n"
                ));
            }
            Ok(None) => console.print("Not currently recording a demo.\n"),
            Err(err) => console.print(&format!("^1stoprecord failed: {err}\n")),
        }
    } else {
        console.print("Not currently recording a demo.\n");
    }
    true
}

fn stop_avi_recording(sub: &mut ClientSubsystems, console: &mut ConsoleState) {
    let Some(recorder) = sub.avi_recorder.take() else {
        console.print("Not currently recording an AVI video.\n");
        return;
    };
    match recorder.finish() {
        Ok(summary) => {
            console.print(&format!(
                "Wrote {}:{} frames to {}\n",
                summary.video_frames,
                summary.audio_chunks,
                summary.path.display()
            ));
        }
        Err(err) => console.print(&format!("^1stopvideo failed: {err}\n")),
    }
}

fn apply_avi_video_command(
    lowered: &str,
    rest: &str,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    audio: &ClientAudio,
    width_i32: i32,
    height_i32: i32,
) -> bool {
    match lowered {
        "video" => {
            if sub.avi_recorder.is_some() {
                console.print("Already recording an AVI video. Use stopvideo first.\n");
                return true;
            }
            let fps_i32 = console.avi_frame_rate();
            if fps_i32 <= 0 {
                console.print("^1cl_aviFrameRate must be >= 1\n");
                return true;
            }
            let fps = u32::try_from(fps_i32).unwrap_or(DEFAULT_AVI_FRAME_RATE);
            let width = u32::try_from(width_i32.max(1)).unwrap_or(1280);
            let height = u32::try_from(height_i32.max(1)).unwrap_or(720);
            let motion_jpeg = console.avi_motion_jpeg();
            let quality = console.avi_motion_jpeg_quality();
            let audio_sample_rate = audio.sound().sample_rate();
            if audio_sample_rate > 0 && !audio_sample_rate.is_multiple_of(fps) {
                let mut suggest = fps;
                while suggest > 1 && !audio_sample_rate.is_multiple_of(suggest) {
                    suggest -= 1;
                }
                console.print(&format!(
                    "^3WARNING: cl_aviFrameRate is not a divisor of the audio rate ({audio_sample_rate} Hz), suggest {suggest}\n"
                ));
            }
            let cfg = AviCaptureConfig {
                fps,
                width,
                height,
                audio_sample_rate,
                audio_channels: if audio_sample_rate > 0 { 2 } else { 0 },
                audio_bits: if audio_sample_rate > 0 { 16 } else { 0 },
                motion_jpeg,
            };
            let requested = (!rest.trim().is_empty()).then_some(rest.trim());
            match AviRecorder::open_with_quality(&sub.write_gamedir, requested, cfg, quality) {
                Ok(recorder) => {
                    let codec = if motion_jpeg { "MJPG" } else { "BI_RGB" };
                    console.print(&format!(
                        "Recording AVI video to {} ({width}x{height} @ {fps} fps, {codec})\n",
                        recorder.path().display()
                    ));
                    sub.avi_recorder = Some(recorder);
                }
                Err(err) => console.print(&format!("^1video failed: {err}\n")),
            }
            true
        }
        "stopvideo" => {
            stop_avi_recording(sub, console);
            true
        }
        _ => false,
    }
}

fn apply_voip_host_command(
    lowered: &str,
    rest: &str,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
) -> bool {
    match lowered {
        "+voiprecord" => {
            console.set_cvar_external("cl_voipSend", "1");
            if console.cvar_int("cl_voip") != 0 && sub.voip.server_voip_enabled() {
                let _ = sub.voip.open_capture_device();
            }
            let cfg = VoipConfig::from_console(console);
            let _ = sub.voip.sync_capture_state(&cfg, audio);
            true
        }
        "-voiprecord" => {
            console.set_cvar_external("cl_voipSend", "0");
            let cfg = VoipConfig::from_console(console);
            if let Some(final_pkt) = sub.voip.sync_capture_state(&cfg, audio)
                && let Some(mp) = sub.mp_client.as_mut()
            {
                mp.queue_outgoing_voip(final_pkt);
            }
            true
        }
        "voip" => {
            let args: Vec<&str> = rest.split_whitespace().collect();
            let feedback = sub.voip.handle_voip_command(&args);
            console.print(&feedback.message);
            if let Some(server_cmd) = feedback.server_command
                && let Some(mp) = sub.mp_client.as_mut()
            {
                mp.send_reliable_command(&server_cmd);
            }
            true
        }
        _ => false,
    }
}

fn push_avi_audio_frame(
    audio: &ClientAudio,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
) {
    let Some(recorder) = sub.avi_recorder.as_mut() else {
        return;
    };
    let pcm = audio.last_mixed_pcm();
    if pcm.is_empty() {
        return;
    }
    if let Err(err) = recorder.write_audio_pcm(pcm) {
        console.print(&format!("^1AVI audio capture failed: {err}\n"));
        stop_avi_recording(sub, console);
    }
}

fn capture_avi_video_frame<G: GlApi>(
    renderer: &mut Q3Renderer<G>,
    view_w: i32,
    view_h: i32,
    dt_secs: f64,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
) {
    let Some(recorder) = sub.avi_recorder.as_mut() else {
        return;
    };
    let frame_w = u32::try_from(view_w.max(1)).unwrap_or(1);
    let frame_h = u32::try_from(view_h.max(1)).unwrap_or(1);
    if recorder.config().width != frame_w || recorder.config().height != frame_h {
        console.print("^3Video resolution changed; stopping AVI recording.\n");
        stop_avi_recording(sub, console);
        return;
    }
    if !recorder.should_capture_frame(dt_secs) {
        return;
    }
    let rgba = renderer.read_pixels_rgba(0, 0, view_w, view_h);
    if let Err(err) = recorder.write_video_frame_rgba(&rgba) {
        console.print(&format!("^1AVI video capture failed: {err}\n"));
        stop_avi_recording(sub, console);
    }
}

fn tick_mp_voip(
    mp: &mut MpWorldClient,
    voip: &mut VoipClient,
    console: &ConsoleState,
    audio: &mut ClientAudio,
) {
    let server_proto = mp.sv_voip_protocol();
    voip.set_server_voip_protocol(&server_proto);
    voip.set_local_client_num(mp.local_client_num());
    voip.set_playback_context(VoipPlaybackContext::LiveMatch);

    let cfg = VoipConfig::from_console(console);
    if cfg.enabled && (cfg.send || cfg.use_vad) && voip.server_voip_enabled() {
        let _ = voip.open_capture_device();
    }
    if let Some(final_pkt) = voip.sync_capture_state(&cfg, audio) {
        mp.queue_outgoing_voip(final_pkt);
    }
    let _ = voip.poll_hardware_capture();
    if voip.server_voip_enabled()
        && let Some(pkt) = voip.capture_packet(&cfg, CaptureFlushMode::Normal)
    {
        mp.queue_outgoing_voip(pkt);
    }

    for incoming in mp.drain_incoming_voip_packets() {
        let _ = voip.receive_and_play(&cfg, &incoming, audio);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "dispatches demo playback and LAN/master browser commands across renderer, paks, UI VM, and subsystems"
)]
fn apply_demo_or_browser_command(
    lowered: &str,
    rest: &str,
    conn_state: &mut ClientConnState,
    paks: &Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    width_i32: i32,
    height_i32: i32,
    now_i32: i32,
) -> bool {
    match lowered {
        "demo" => {
            if rest.is_empty() {
                console.print("usage: demo <demoname>\n");
                return true;
            }
            sub.disconnect_all_and_sync(console);
            let mode = if console.cvar_int("timedemo") != 0 {
                DemoMode::TimeDemo
            } else {
                DemoMode::RealTime
            };
            let fov = console.cvar_float("cg_fov").clamp(MIN_FOV, MAX_FOV);
            let cfg = CgRuntimeConfig {
                screen_width: width_i32,
                screen_height: height_i32,
                fov,
                ..CgRuntimeConfig::default()
            };
            match ClientDemoPlayer::open_from_paks_or_disk(rest, mode, paks, cfg, renderer) {
                Ok(mut player) => {
                    let map = player.map_name().to_owned();
                    let path = player.resolved_path().to_owned();
                    let initial_music = player.take_music_change();
                    sub.demo_player = Some(player);
                    *conn_state = ClientConnState::Active;
                    audio.stop_all();
                    if let Some(music) = initial_music {
                        apply_music_configstring(&music, paks, audio, console);
                    }
                    console.close();
                    if let Some(runtime) = ui_runtime.as_mut() {
                        let _ = runtime.set_active_menu(UIMENU_NONE);
                        discard_ui_sounds(runtime);
                        *ui_fullscreen = false;
                    }
                    console.print(&format!("Playing demo {path} (map: {map})\n"));
                }
                Err(err) => console.print(&format!("^1demo {rest} failed: {err}\n")),
            }
            true
        }
        "stopdemo" => {
            if sub.demo_player.take().is_some() {
                audio.stop_background_track();
                console.print("Stopped demo playback.\n");
            } else {
                console.print("No demo currently playing.\n");
            }
            true
        }
        "record" | "stoprecord" => apply_demo_record_command(lowered, rest, paks, sub, console),
        "+voiprecord" | "-voiprecord" | "voip" => {
            apply_voip_host_command(lowered, rest, sub, console, audio)
        }
        "cinematic" | "stopcinematic" | "ui_cinematics" => apply_cinematic_command(
            lowered,
            rest,
            conn_state,
            paks,
            renderer,
            sub,
            ui_runtime,
            ui_fullscreen,
            console,
            audio,
            now_i32,
        ),
        "localservers" => {
            console.print("Scanning for servers on the local network (ports 27960..27963)...\n");
            let state = active_browser_state(ui_runtime, &mut sub.fallback_browser_state);
            sub.server_browser.start_local_servers(state);
            true
        }
        "globalservers" => {
            let masters = configured_master_servers(console);
            let default_proto = console.cvar_int("protocol");
            let state = active_browser_state(ui_runtime, &mut sub.fallback_browser_state);
            let log = sub
                .server_browser
                .start_global_servers(state, rest, &masters, default_proto);
            if !log.is_empty() {
                console.print(&log);
            }
            true
        }
        "ping" => {
            let state = active_browser_state(ui_runtime, &mut sub.fallback_browser_state);
            if !sub.server_browser.ping_command(state, rest, now_i32) {
                console.print("usage: ping [-4|-6] server\n");
            }
            true
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioSessionKind {
    LocalMap,
    ExternalSession,
}

/// Restart the audio device/mixer cleanly (`snd_restart`), preserving `s_volume`,
/// `s_musicvolume`, active background music, and rebuilding map `target_speaker` handles.
#[expect(
    clippy::too_many_arguments,
    reason = "restarts audio device and restores map speakers + music across client subsystems"
)]
fn restart_audio_subsystem(
    conn_state: ClientConnState,
    entity_string: &str,
    speakers: &[MapSpeaker],
    session_kind: AudioSessionKind,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
    now_ms: i32,
) -> MapSpeakerAudio {
    let restart_res = audio.restart(paks);
    let vol = console.cvar_float("s_volume");
    if vol.is_finite() {
        audio.set_volume(vol.clamp(0.0, 4.0));
    }
    let music_vol = console.cvar_float("s_musicvolume");
    if music_vol.is_finite() {
        audio.set_music_volume(music_vol.clamp(0.0, 1.0));
    }
    if let Err(warning) = restart_res {
        console.print(&format!("^3{warning}\n"));
        eprintln!("ioquake3-rs: {warning}");
    } else if conn_state == ClientConnState::Active
        && session_kind == AudioSessionKind::LocalMap
        && audio.music_phase() == ioq3_sound::music::MusicPhase::Stopped
    {
        start_map_music(entity_string, paks, audio, console);
    }
    MapSpeakerAudio::from_speakers(speakers, paks, audio, now_ms)
}

fn print_sound_info(audio: &ClientAudio, speakers: &MapSpeakerAudio, console: &mut ConsoleState) {
    let sound = audio.sound();
    let device = if audio.has_device() {
        "SDL2 audio active"
    } else {
        "software/headless mixer"
    };
    let music_status = match audio.active_music_track() {
        Some((intro, lp)) if !lp.is_empty() => {
            format!("{intro} / {lp} ({:?})", audio.music_phase())
        }
        Some((intro, _)) => format!("{intro} ({:?})", audio.music_phase()),
        None => "stopped".to_owned(),
    };
    console.print(&format!(
        "----- Sound Info -----\nbackend: {device}\nsample rate: {} Hz\nregistered sounds: {}\nactive channels: {}\nlooping sounds: {} (map speakers: {} looped, {} periodic)\nmusic: {music_status}\ns_volume: {:.2}, s_musicvolume: {:.2}\n",
        sound.sample_rate(),
        sound.sound_count(),
        sound.active_channel_count(),
        sound.active_loop_sound_count(),
        speakers.looped_count(),
        speakers.periodic_count(),
        sound.volume(),
        audio.music_volume(),
    ));
}

#[expect(
    clippy::too_many_arguments,
    reason = "handles console audio commands including snd_restart map speaker + music restoration"
)]
fn apply_audio_command(
    lowered: &str,
    rest: &str,
    conn_state: ClientConnState,
    map_world: &ActiveMapWorld,
    sub: &mut ClientSubsystems,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
    now_i32: i32,
) -> bool {
    match lowered {
        "play" => {
            if rest.is_empty() {
                console.print("usage: play <soundname>\n");
                return true;
            }
            for raw_token in rest.split_whitespace() {
                let normalized = raw_token.trim_matches('"').replace('\\', "/");
                let path = if normalized.contains('.') {
                    normalized
                } else {
                    format!("{normalized}.wav")
                };
                if audio.play_local_sound(paks, &path, SoundChannelKind::Local) {
                    console.print(&format!("Playing {path}\n"));
                } else {
                    console.print(&format!("^3Couldn't play sound \"{path}\"\n"));
                }
            }
            true
        }
        "music" => {
            let (intro, loop_track) = parse_music_tokens(rest);
            if intro.is_empty() {
                console.print("Usage: music <musicfile> [loopfile]\n");
            } else {
                start_music_track(&intro, &loop_track, paks, audio, console);
            }
            true
        }
        "stopmusic" => {
            audio.stop_background_track();
            true
        }
        "snd_restart" => {
            let session_kind = if sub.mp_client.is_some() || sub.demo_player.is_some() {
                AudioSessionKind::ExternalSession
            } else {
                AudioSessionKind::LocalMap
            };
            sub.map_speakers = restart_audio_subsystem(
                conn_state,
                &map_world.entity_string,
                map_world.world_sim.speakers(),
                session_kind,
                paks,
                audio,
                console,
                now_i32,
            );
            console.print("Sound subsystem restarted.\n");
            true
        }
        "s_list" | "soundlist" => {
            let sound = audio.sound();
            let count = sound.sound_count();
            let mut out = String::new();
            for idx in 0..count {
                let handle = ioq3_sound::dma::SfxHandle(idx);
                if let Some(name) = sound.sound_name(handle) {
                    let frames = sound.sound_frame_count(handle).unwrap_or(0);
                    let ch = sound.sound_channels(handle).unwrap_or(1);
                    let _ = writeln!(out, "{idx:4}: {frames:7} frames ({ch}ch) {name}");
                }
            }
            let _ = writeln!(out, "Total resident sounds: {count}");
            console.print(&out);
            true
        }
        "s_info" | "soundinfo" => {
            print_sound_info(audio, &sub.map_speakers, console);
            true
        }
        "s_stop" => {
            audio.stop_all();
            console.print("Stopped all sounds.\n");
            true
        }
        _ => false,
    }
}

fn parse_connect_target(rest: &str) -> Option<&str> {
    let trimmed = rest.trim();
    if trimmed.is_empty() || trimmed == "-4" || trimmed == "-6" {
        return None;
    }
    let candidate = if let Some(after) = trimmed
        .strip_prefix("-4")
        .or_else(|| trimmed.strip_prefix("-6"))
        .filter(|s| s.starts_with(char::is_whitespace))
    {
        after.trim()
    } else {
        trimmed
    };
    let unquoted = candidate.trim_matches('"').trim();
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted)
    }
}

fn return_to_main_menu(
    conn_state: &mut ClientConnState,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    audio: &mut ClientAudio,
    paks: &PakSet,
    console: &mut ConsoleState,
) {
    *conn_state = ClientConnState::Disconnected;
    audio.stop_all();
    if let Some(runtime) = ui_runtime.as_mut() {
        runtime.host.client_state = UiClientState::default();
        runtime.host.clear_configstrings();
        let _ = runtime.set_active_menu(UIMENU_MAIN);
        drain_ui_sounds(runtime, audio, paks);
        *ui_fullscreen = runtime.is_fullscreen().is_ok_and(|v| v != 0);
        drain_ui_music_commands(runtime, paks, audio, console);
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "handles filesystem and renderer diagnostic/screenshot console commands"
)]
fn apply_fs_or_renderer_command(
    lowered: &str,
    rest: &str,
    paks: &PakSet,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &ActiveMapWorld,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    video: &VideoHostState,
) -> bool {
    match lowered {
        "path" => {
            let archives = paks.archive_names();
            let mut out = String::from("Current search path:\n");
            for archive in &archives {
                let _ = writeln!(out, "  {archive}");
            }
            let _ = writeln!(out, "{} .pk3 archive(s) loaded", archives.len());
            console.print(&out);
            true
        }
        "dir" => {
            let mut parts = rest.split_whitespace();
            let dir = parts.next().unwrap_or("");
            let ext = parts.next().unwrap_or("");
            let files = paks.file_list(dir, ext);
            let mut out = format!("Directory of \"{dir}\" (ext \"{ext}\"):\n");
            for file in &files {
                let _ = writeln!(out, "  {file}");
            }
            let _ = writeln!(out, "{} files", files.len());
            console.print(&out);
            true
        }
        "fdir" => {
            if rest.is_empty() {
                console.print("usage: fdir <filter>\nexample: fdir *q3dm*.bsp\n");
                return true;
            }
            let files = paks.filtered_file_list(rest);
            let mut out = format!("Files matching \"{rest}\":\n");
            for file in &files {
                let _ = writeln!(out, "  {file}");
            }
            let _ = writeln!(out, "{} files listed", files.len());
            console.print(&out);
            true
        }
        "which" => {
            if rest.is_empty() {
                console.print("usage: which <filename>\n");
            } else if paks.contains_file(rest) {
                console.print(&format!(
                    "File \"{rest}\" found in loaded .pk3 search path.\n"
                ));
            } else {
                console.print(&format!("File not found: \"{rest}\"\n"));
            }
            true
        }
        "gfxinfo" => {
            console.print(&format_gfxinfo(&sub.gl_config));
            console.print(&format!(
                "r_picmip: {}, r_overBrightBits: {}, r_mapOverBrightBits: {}, r_fastsky: {}\nshaders: {}, cached textures: {}, models: {}, skins: {}\nworld: {} ({} surfs, {} lightmaps, {} fogs)\n",
                renderer.picmip(),
                console.cvar_int("r_overBrightBits"),
                console.cvar_int("r_mapOverBrightBits"),
                console.cvar_int("r_fastsky"),
                renderer.shaders().shader_count(),
                renderer.texture_count(),
                renderer.model_names().len(),
                renderer.skin_count(),
                map_world.map_name,
                map_world.surf_count,
                map_world.lm_count,
                map_world.fog_count,
            ));
            true
        }
        "imagelist" => {
            let names = renderer.texture_names();
            let mut out = String::new();
            for (idx, name) in names.iter().enumerate() {
                let _ = writeln!(out, "{idx:4}: {name}");
            }
            let _ = writeln!(out, "{} total images", names.len());
            console.print(&out);
            true
        }
        "shaderlist" => {
            let shaders = renderer.shaders().shaders();
            let mut out = String::new();
            for (idx, shader) in shaders.iter().enumerate() {
                let _ = writeln!(out, "{idx:4}: {}", shader.name);
            }
            let _ = writeln!(out, "{} total shaders", shaders.len());
            console.print(&out);
            true
        }
        "modellist" => {
            let names = renderer.model_names();
            let mut out = String::new();
            for (idx, name) in names.iter().enumerate() {
                let _ = writeln!(out, "{idx:4}: {name}");
            }
            let _ = writeln!(out, "{} total models", names.len());
            console.print(&out);
            true
        }
        "skinlist" => {
            console.print(&format!("{} registered skins\n", renderer.skin_count()));
            true
        }
        "modelist" => {
            console.print(&format!(
                "Current mode: {}x{} (drawable {}x{})\nStandard Q3 modes: 0=320x240, 1=400x300, 2=512x384, 3=640x480, 4=800x600, 5=960x720, 6=1024x768, 7=1152x864, 8=1280x1024, 9=1600x1200, 10=2048x1536, 11=856x480, -1=custom, -2=desktop\n",
                video.width, video.height, video.drawable_width, video.drawable_height
            ));
            true
        }
        "screenshot" | "screenshotjpeg" | "levelshot" => {
            let is_jpeg = lowered == "screenshotjpeg";
            let (arg, ext, format) = if lowered == "levelshot" {
                (map_world.map_name.as_str(), "png", ImageFormat::Png)
            } else if is_jpeg {
                (rest, "jpg", ImageFormat::Jpeg)
            } else {
                (rest, "png", ImageFormat::Png)
            };
            let path = next_screenshot_path_in_dir(
                &sub.write_gamedir,
                arg,
                ext,
                &mut sub.screenshot_counter,
            );
            let w_u32 = u32::try_from(video.width.max(1)).unwrap_or(1280);
            let h_u32 = u32::try_from(video.height.max(1)).unwrap_or(720);
            let read_from_fbo = video
                .scaled_fbo
                .bind_read_if_matching(video.width, video.height);
            let result = capture_screenshot_with_format(renderer, w_u32, h_u32, &path, format);
            if read_from_fbo {
                video.scaled_fbo.restore_read_default();
            }
            match result {
                Ok(()) => console.print(&format!("Wrote {}\n", path.display())),
                Err(err) => console.print(&format!("^1{lowered} failed: {err}\n")),
            }
            true
        }
        _ => false,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "dispatches gameplay, weapon, zoom, and multiplayer client console commands"
)]
fn apply_gameplay_or_misc_command(
    lowered: &str,
    rest: &str,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    now_i32: i32,
) -> bool {
    match lowered {
        "in_restart" => {
            sub.keybinds.release_all_actions();
            sub.gamepad_rescan = GamepadRescan::Requested;
            console.print("Input restarted.\n");
            true
        }
        "notarget" => {
            if console.cvar_int("sv_cheats") == 0 {
                console.print("Cheats are not enabled on this server.\n");
            } else {
                session.notarget = !session.notarget;
                let state = if session.notarget { "ON" } else { "OFF" };
                console.print(&format!("notarget {state}\n"));
            }
            true
        }
        "viewpos" | "where" => {
            if let Some(mp) = sub.mp_client.as_mut() {
                mp.send_reliable_command("where");
            } else {
                let [x, y, z] = session.pm.ps.origin;
                console.print(&format!(
                    "({:.0} {:.0} {:.0}) : {:.0}\n",
                    x, y, z, session.yaw
                ));
            }
            true
        }
        "weapnext" => {
            if let Some(mp) = sub.mp_client.as_mut() {
                let wp = mp.cycle_owned_wp_id(MpWeaponCycleDir::Next, now_i32);
                if let Some(slot) = WeaponSlot::from_wp_id(usize::from(wp)) {
                    session.selected_weapon = slot.index();
                }
            } else {
                let next = cycle_owned_weapon(
                    &session.weapons,
                    session.selected_weapon,
                    WeaponScrollDir::Next,
                );
                if next != session.selected_weapon {
                    let _ = session.select_owned_weapon(next, now_i32);
                }
            }
            true
        }
        "weapprev" => {
            if let Some(mp) = sub.mp_client.as_mut() {
                let wp = mp.cycle_owned_wp_id(MpWeaponCycleDir::Prev, now_i32);
                if let Some(slot) = WeaponSlot::from_wp_id(usize::from(wp)) {
                    session.selected_weapon = slot.index();
                }
            } else {
                let prev = cycle_owned_weapon(
                    &session.weapons,
                    session.selected_weapon,
                    WeaponScrollDir::Prev,
                );
                if prev != session.selected_weapon {
                    let _ = session.select_owned_weapon(prev, now_i32);
                }
            }
            true
        }
        "weapon" => {
            if let Ok(num) = rest.parse::<usize>()
                && (1..=WEAPON_COUNT).contains(&num)
            {
                if let Some(mp) = sub.mp_client.as_mut() {
                    let wp = u8::try_from(num).unwrap_or(1);
                    if mp.select_wp_id(wp, now_i32)
                        && let Some(slot) = WeaponSlot::from_wp_id(num)
                    {
                        session.selected_weapon = slot.index();
                    }
                } else {
                    let _ = session.select_owned_weapon(num - 1, now_i32);
                }
            } else {
                console.print("usage: weapon <1-9>\n");
            }
            true
        }
        "sizeup" => {
            let next = (console.cvar_int("cg_viewsize") + 10).clamp(30, 100);
            console.set_cvar_external("cg_viewsize", &next.to_string());
            true
        }
        "sizedown" => {
            let next = (console.cvar_int("cg_viewsize") - 10).clamp(30, 100);
            console.set_cvar_external("cg_viewsize", &next.to_string());
            true
        }
        "+zoom" => {
            session.zoomed = true;
            true
        }
        "-zoom" => {
            session.zoomed = false;
            true
        }
        "+attack" => {
            let _ = sub.keybinds.handle_key_edge(Q3_MOUSE1, KeyEdge::Pressed);
            true
        }
        "-attack" => {
            let _ = sub.keybinds.handle_key_edge(Q3_MOUSE1, KeyEdge::Released);
            true
        }
        "kickbots" | "kickall" => {
            if let Some(listen) = sub.listen_server.as_mut() {
                let target = if lowered == "kickbots" {
                    "allbots"
                } else {
                    "all"
                };
                match listen.execute_command(&format!("kick {target}"), now_i32) {
                    Ok(lines) => {
                        for line in lines {
                            console.print(&format!("{line}\n"));
                        }
                    }
                    Err(err) => console.print(&format!("^3{lowered} failed: {err}\n")),
                }
            } else {
                let removed = session.bots.kick_bots("allbots");
                console.print(&format!("Kicked {removed} bot(s).\n"));
            }
            true
        }
        "clientkick" | "kicknum" => {
            if rest.is_empty() {
                console.print(&format!("usage: {lowered} <clientnum>\n"));
            } else if let Some(listen) = sub.listen_server.as_mut() {
                match listen.execute_command(&format!("clientkick {rest}"), now_i32) {
                    Ok(lines) => {
                        for line in lines {
                            console.print(&format!("{line}\n"));
                        }
                    }
                    Err(err) => console.print(&format!("^3{lowered} failed: {err}\n")),
                }
            } else {
                let removed = session.bots.kick_bots(rest);
                console.print(&format!("Kicked {removed} client(s) matching \"{rest}\"\n"));
            }
            true
        }
        "callvote" | "vote" | "team" | "follow" => {
            if let Some(mp) = sub.mp_client.as_mut() {
                let full = if rest.is_empty() {
                    lowered.to_owned()
                } else {
                    format!("{lowered} {rest}")
                };
                mp.send_reliable_command(&full);
            } else if !rest.is_empty() {
                console.print(&format!("{lowered}: {rest}\n"));
            }
            true
        }
        "rcon" => {
            apply_rcon_command(rest, sub, console);
            true
        }
        "serverstatus" => {
            apply_serverstatus_command(rest, sub, console, now_i32);
            true
        }
        "+scores" | "-scores" | "scoresup" | "scoresdown" => true,
        _ => false,
    }
}

fn active_server_remote_addr(sub: &ClientSubsystems) -> Option<std::net::SocketAddr> {
    if let Some(mp) = sub.mp_client.as_ref() {
        return Some(mp.session().remote_addr());
    }
    sub.listen_server.as_ref().map(|listen| {
        std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
            std::net::Ipv4Addr::LOCALHOST,
            listen.bound_port(),
        ))
    })
}

fn apply_rcon_command(rest: &str, sub: &mut ClientSubsystems, console: &mut ConsoleState) {
    let password = console.cvar_string("rconPassword");
    if password.is_empty() {
        console.print(EMPTY_RCON_PASSWORD_MSG);
        return;
    }

    let rcon_addr_cvar = console.cvar_string("rconAddress");
    let target_addr = if !rcon_addr_cvar.trim().is_empty() {
        match resolve_host_addr(&rcon_addr_cvar, AddressFamily::Any, DEFAULT_SERVER_PORT) {
            Ok(addr) => addr,
            Err(err) => {
                console.print(&err);
                return;
            }
        }
    } else if let Some(connected_addr) = active_server_remote_addr(sub) {
        connected_addr
    } else {
        console.print(MISSING_RCON_TARGET_MSG);
        return;
    };

    if let Err(err) = sub.oob_admin.send_rcon(target_addr, &password, rest.trim()) {
        console.print(&err);
    }
}

fn apply_serverstatus_command(
    rest: &str,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    now_i32: i32,
) {
    let parsed = match parse_serverstatus_args(rest) {
        Ok(parsed) => parsed,
        Err(usage) => {
            console.print(&usage);
            return;
        }
    };

    let target_addr = if let Some((family, host_spec)) = parsed {
        match resolve_host_addr(host_spec, family, DEFAULT_SERVER_PORT) {
            Ok(addr) => addr,
            Err(err) => {
                console.print(&err);
                return;
            }
        }
    } else {
        let Some(connected_addr) = active_server_remote_addr(sub) else {
            console.print("Not connected to a server.\n");
            console.print(SERVER_STATUS_USAGE_MSG);
            return;
        };
        connected_addr
    };

    match sub.oob_admin.send_serverstatus(target_addr, now_i32) {
        Ok(()) => console.print(&format!("Querying serverstatus for {target_addr}...\n")),
        Err(err) => console.print(&err),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "connects multiplayer client and transitions UI/connection state"
)]
fn apply_connect_command(
    rest: &str,
    conn_state: &mut ClientConnState,
    paks: &PakSet,
    renderer: &mut Q3Renderer<SystemGl>,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    width_i32: i32,
    height_i32: i32,
    now_i32: i32,
) {
    let Some(target) = parse_connect_target(rest) else {
        console.print("usage: connect [-4|-6] server\n");
        return;
    };
    sub.disconnect_all_and_sync(console);
    session.reset_alive_state();
    session.yaw = 0.0_f32;
    session.pitch = 0.0_f32;
    session.roll = 0.0_f32;
    sub.last_connect_addr = Some(target.to_owned());
    let rate = console.cvar_int("rate");
    let snaps = console.cvar_int("snaps");
    let handicap = console.cvar_int("handicap");
    let userinfo = ClientUserInfo {
        name: console.cvar_string("name"),
        model: console.cvar_string("model"),
        rate: if rate > 0 { rate } else { 25_000 },
        snaps: if snaps > 0 { snaps } else { 40 },
        handicap: if handicap > 0 { handicap } else { 100 },
    };
    match UdpClientSession::connect(target, userinfo, now_i32) {
        Ok(client) => {
            let resolved = client.remote_addr();
            let fov = console.cvar_float("cg_fov").clamp(30.0, 140.0);
            let mp_cfg = MpWorldConfig {
                screen_width: width_i32,
                screen_height: height_i32,
                fov,
                draw_2d: HudToggle::Disabled,
                ..MpWorldConfig::default()
            };
            sub.mp_target_display = Some(if target == resolved.to_string() {
                target.to_owned()
            } else {
                format!("{target} ({resolved})")
            });
            let mut mp = MpWorldClient::new(client, mp_cfg, renderer);
            sync_mp_cgame_cvars(&mut mp, console);
            sub.mp_client = Some(mp);
            *conn_state = ClientConnState::Connecting;
            clear_download_cvars(console);
            audio.stop_all();
            console.close();
            if let Some(runtime) = ui_runtime.as_mut() {
                runtime.host.clear_configstrings();
                let _ = runtime.set_active_menu(UIMENU_NONE);
                discard_ui_sounds(runtime);
                *ui_fullscreen = false;
            }
            console.print(&format!("{target} resolved to {resolved}\n"));
            console.print(&format!(
                "Connecting to {resolved} (auto-negotiating Q3 protocol 68/71)...\n"
            ));
        }
        Err(err) => {
            console.print(&format!("^1connect {target} failed: {err}\n"));
            if *conn_state == ClientConnState::Connecting {
                return_to_main_menu(conn_state, ui_runtime, ui_fullscreen, audio, paks, console);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "synchronizes video dimensions across renderer, gl_config, console, and UI VM runtime"
)]
fn sync_video_size_to_subsystems(
    new_width: i32,
    new_height: i32,
    fullscreen: FullscreenMode,
    video: &mut VideoHostState,
    renderer: &mut Q3Renderer<SystemGl>,
    sub_gl_config: &mut UiGlConfig,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_assets: &mut UiAssetCache,
    ui_fullscreen: &mut bool,
    conn_state: ClientConnState,
    paks: &Arc<PakSet>,
    console: &mut ConsoleState,
) {
    let w = new_width.max(1);
    let h = new_height.max(1);
    video.width = w;
    video.height = h;
    video.fullscreen = fullscreen;
    renderer.set_vid_size(w, h);
    renderer.set_fullscreen(fullscreen);
    sub_gl_config.vid_width = w;
    sub_gl_config.vid_height = h;
    sub_gl_config.window_aspect = window_aspect_ratio(w, h);
    sub_gl_config.is_fullscreen = fullscreen.is_fullscreen();
    console.set_columns(console_columns(w, console.cvar_float("con_scale")));

    if let Some(prev_runtime) = ui_runtime.as_mut() {
        let was_captured = prev_runtime.host.catcher & KEYCATCH_UI != 0;
        prev_runtime.set_vid_size(w, h);
        prev_runtime.set_fullscreen_flag(i32::from(fullscreen.is_fullscreen()));
        let target_menu = if conn_state == ClientConnState::Disconnected {
            UIMENU_MAIN
        } else if was_captured {
            UIMENU_INGAME
        } else {
            UIMENU_NONE
        };
        let saved_browser = std::mem::take(&mut prev_runtime.host.server_browser);
        let mut updated_gl_config = prev_runtime.host.gl_config.clone();
        updated_gl_config.vid_width = w;
        updated_gl_config.vid_height = h;
        updated_gl_config.window_aspect = window_aspect_ratio(w, h);
        updated_gl_config.is_fullscreen = fullscreen.is_fullscreen();
        if let Some(mut restarted) = open_ui_runtime_shared(
            Arc::clone(paks),
            updated_gl_config,
            Some(console),
            target_menu,
        ) {
            restarted.host.server_browser = saved_browser;
            restarted.host.key_bindings = std::mem::take(&mut prev_runtime.host.key_bindings);
            if conn_state != ClientConnState::Disconnected {
                // Never allow a UI VM restart during `vid_restart` or window resize
                // to leak init music stop/start commands or menu sounds over active gameplay.
                discard_ui_sounds(&mut restarted);
            }
            *ui_fullscreen = restarted.is_fullscreen().is_ok_and(|v| v != 0);
            *ui_runtime = Some(restarted);
            ui_assets.clear();
            if target_menu == UIMENU_INGAME {
                video.ui_cursor.resize(w, h);
                video
                    .ui_cursor
                    .snap_to_vm_coords(UI_INGAME_CURSOR_X, UI_INGAME_CURSOR_Y);
            } else {
                video.ui_cursor.reset_centered(w, h);
            }
        } else {
            prev_runtime.host.server_browser = saved_browser;
            video.ui_cursor.resize(w, h);
        }
    } else {
        video.ui_cursor.resize(w, h);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "reloads PakSet, write_gamedir, renderer, UI VM, audio, and session on game_restart"
)]
fn apply_game_restart_command(
    rest: &str,
    conn_state: &mut ClientConnState,
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_assets: &mut UiAssetCache,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    video: &mut VideoHostState,
    now_i32: i32,
) {
    let requested = parse_game_restart_arg(rest);
    let download_fallback_root = crate::pak_downloader::default_download_fallback_root();
    let mut targets = ModReloadTargets {
        paks,
        write_gamedir: &mut sub.write_gamedir,
        renderer,
        ui_runtime,
        ui_assets,
        ui_fullscreen,
        gl_config: &sub.gl_config,
        console,
    };
    let outcome = match apply_mod_switch(
        requested,
        &[download_fallback_root.as_path()],
        UIMENU_MAIN,
        &mut targets,
    ) {
        Ok(outcome) => outcome,
        Err(err) => {
            console.print(&format!("^1game_restart failed: {err}\n"));
            return;
        }
    };

    sub.disconnect_all_and_sync(console);
    *conn_state = ClientConnState::Disconnected;
    *map_world = ActiveMapWorld::empty();
    session.scoreboard.reset();
    session.reset_alive_state();
    audio.stop_all();
    video.ui_cursor.reset_centered(video.width, video.height);
    if let Some(runtime) = ui_runtime.as_mut() {
        runtime.host.client_state = UiClientState::default();
        runtime.host.clear_configstrings();
        sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
        runtime.set_time_ms(now_i32);
        let _ = runtime.refresh(now_i32);
        video.ui_cursor.observe_vm_draws(runtime);
        drain_ui_sounds(runtime, audio, paks);
        *ui_fullscreen = runtime.is_fullscreen().is_ok_and(|v| v != 0);
        drain_ui_music_commands(runtime, paks, audio, console);
    }
    let mod_label = if outcome.fs_game.is_empty() {
        "baseq3"
    } else {
        outcome.fs_game.as_str()
    };
    let fallback_note = if outcome.ui_used_base_fallback {
        " (UI fallback: baseq3)"
    } else {
        ""
    };
    console.print(&format!(
        "game_restart: active fs_game '{mod_label}' ({} pk3 archives, gamedir {}){fallback_note}\n",
        outcome.archive_count,
        outcome.write_gamedir.display(),
    ));
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "applies full vid_restart across SDL2 window, renderer, world BSP, audio, UI VM, and console"
)]
fn apply_vid_restart(
    video: &mut VideoHostState,
    sub: &mut ClientSubsystems,
    conn_state: ClientConnState,
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &ActiveMapWorld,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_assets: &mut UiAssetCache,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
) {
    // Match authentic ioquake3 `CL_Vid_Restart_f` -> `FS_ConditionalRestart`:
    // clicking LOAD in `vm/ui.qvm` MODS menu sets `fs_game` then runs `vid_restart`.
    let pending_mod = pending_fs_game_change(paks, console);
    if pending_mod != PendingFsGameChange::Unchanged {
        let download_fallback_root = crate::pak_downloader::default_download_fallback_root();
        match switch_mod_paks(
            paks,
            &[download_fallback_root.as_path()],
            pending_mod.requested_mod(),
            console,
        ) {
            Ok(switched) => {
                let label = if switched.fs_game.is_empty() {
                    "baseq3".to_owned()
                } else {
                    switched.fs_game
                };
                *paks = switched.paks;
                sub.write_gamedir = switched.write_gamedir;
                if let Err(err) = renderer.set_assets(Arc::clone(paks)) {
                    console.print(&format!("^3Renderer shader reload warning: {err}\n"));
                }
                console.print(&format!(
                    "fs_game: mounted '{label}' ({} pk3 archives, gamedir {})\n",
                    paks.archive_count(),
                    sub.write_gamedir.display(),
                ));
            }
            Err(err) => {
                console.set_cvar_external("fs_game", paks.fs_game());
                console.print(&format!("^1fs_game switch failed: {err}\n"));
            }
        }
    }
    let prev_picmip = renderer.picmip();
    let live = sync_live_cvars(console, renderer, audio);
    if renderer.picmip() == prev_picmip {
        let _ = renderer.reload_picmip_textures();
    }
    // SAFETY: video.window_ptr is a live SDL window.
    let display_index = unsafe { SDL_GetWindowDisplayIndex(video.window_ptr) };
    let (desktop_w, desktop_h) = query_desktop_mode(display_index);
    let r_mode = console.cvar_int("r_mode");
    let custom_w = console.cvar_int("r_customwidth");
    let custom_h = console.cvar_int("r_customheight");
    let refresh_rate = console.cvar_int("r_displayRefresh");
    let r_fullscreen = console.cvar_int("r_fullscreen");
    let r_noborder = console.cvar_int("r_noborder");
    let presentation = WindowPresentation::from_cvars(r_fullscreen, r_noborder, r_mode);
    let fullscreen = presentation.to_renderer_fullscreen();
    let (target_w, target_h) = resolve_video_mode(r_mode, custom_w, custom_h, desktop_w, desktop_h);

    match presentation {
        WindowPresentation::ExclusiveFullscreen => {
            if video.presentation == WindowPresentation::BorderlessFullscreen {
                // Exit desktop fullscreen cleanly before switching hardware display mode
                // on Windows Win32/DXGI and macOS CoreGraphics.
                // SAFETY: video.window_ptr is a live SDL window; `0` resets fullscreen flags.
                let _ = unsafe { SDL_SetWindowFullscreen(video.window_ptr, 0) };
            }
            apply_exclusive_display_mode(
                video.window_ptr,
                display_index,
                target_w,
                target_h,
                refresh_rate,
            );
            // SAFETY: video.window_ptr is a live SDL window with valid positive dimensions.
            unsafe { SDL_SetWindowSize(video.window_ptr, target_w, target_h) };
            // SAFETY: video.window_ptr is a live SDL window; `SDL_WINDOW_FULLSCREEN` enables true exclusive mode.
            let _ = unsafe { SDL_SetWindowFullscreen(video.window_ptr, SDL_WINDOW_FULLSCREEN) };
        }
        WindowPresentation::BorderlessFullscreen => {
            // SAFETY: video.window_ptr is a live SDL window; `SDL_WINDOW_FULLSCREEN_DESKTOP` uses native borderless desktop mode.
            let _ =
                unsafe { SDL_SetWindowFullscreen(video.window_ptr, SDL_WINDOW_FULLSCREEN_DESKTOP) };
        }
        WindowPresentation::Windowed | WindowPresentation::BorderlessWindow => {
            // SAFETY: video.window_ptr is a live SDL window; `0` exits fullscreen to windowed mode.
            let _ = unsafe { SDL_SetWindowFullscreen(video.window_ptr, 0) };
            // SAFETY: video.window_ptr is a live SDL window; `0`/`1` are valid `SDL_bool` values.
            unsafe {
                SDL_SetWindowBordered(
                    video.window_ptr,
                    c_int::from(presentation.is_bordered_window()),
                );
            }
            // SAFETY: video.window_ptr is a live SDL window with valid positive dimensions.
            unsafe { SDL_SetWindowSize(video.window_ptr, target_w, target_h) };
            // SAFETY: video.window_ptr is a live SDL window; SDL_WINDOWPOS_CENTERED centers on display.
            unsafe {
                SDL_SetWindowPosition(
                    video.window_ptr,
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                );
            }
        }
    }

    let resolved = resolve_video_sizes(
        fullscreen,
        r_mode,
        target_w,
        target_h,
        desktop_w,
        desktop_h,
        video.query_drawable_size(),
    );
    video.drawable_width = resolved.drawable_w;
    video.drawable_height = resolved.drawable_h;
    video.render_size_policy = resolved.policy;
    video.presentation = presentation;
    video.applied_r_mode = r_mode;

    sync_video_size_to_subsystems(
        resolved.render_w,
        resolved.render_h,
        fullscreen,
        video,
        renderer,
        &mut sub.gl_config,
        ui_runtime,
        ui_assets,
        ui_fullscreen,
        conn_state,
        paks,
        console,
    );
    video.last_applied_gamma = f32::NAN;
    video.apply_gamma(live.gamma, renderer);
    video.last_applied_swap_interval = None;
    video.apply_swap_interval(live.swap_interval);

    let mode_label = video.presentation.label();
    if map_world.bsp_bytes.is_empty() {
        console.print(&format!(
            "vid_restart: mode {r_mode} ({}x{}) {mode_label}, drawable {}x{} (r_picmip={}, r_vertexLight={}, r_overBrightBits={}, r_fastsky={})\n",
            video.width,
            video.height,
            video.drawable_width,
            video.drawable_height,
            renderer.picmip(),
            i32::from(renderer.vertex_light().is_vertex()),
            console.cvar_int("r_overBrightBits"),
            console.cvar_int("r_fastsky")
        ));
    } else {
        match renderer.load_world_bytes(&map_world.bsp_bytes) {
            Ok(()) => console.print(&format!(
                "vid_restart: mode {r_mode} ({}x{}) {mode_label}, drawable {}x{} reloaded {} (r_picmip={}, r_vertexLight={}, r_overBrightBits={}, r_fastsky={})\n",
                video.width,
                video.height,
                video.drawable_width,
                video.drawable_height,
                map_world.map_name,
                renderer.picmip(),
                i32::from(renderer.vertex_light().is_vertex()),
                console.cvar_int("r_overBrightBits"),
                console.cvar_int("r_fastsky")
            )),
            Err(err) => console.print(&format!("^1vid_restart failed: {err}\n")),
        }
    }
}

fn resolve_q3config_save_path(write_gamedir: &Path, rest: &str) -> PathBuf {
    let trimmed = rest.trim().trim_matches('"');
    if trimmed.is_empty() {
        return write_gamedir.join(Q3CONFIG_PATH);
    }
    let raw = Path::new(trimmed);
    if raw.is_absolute() || trimmed.contains('/') || trimmed.contains('\\') {
        raw.to_path_buf()
    } else {
        write_gamedir.join(trimmed)
    }
}

fn find_startup_q3config_path(write_gamedir: &Path) -> Option<PathBuf> {
    let primary = write_gamedir.join(Q3CONFIG_PATH);
    if primary.is_file() {
        return Some(primary);
    }
    if let Some(home) = default_q3_homepath() {
        let home_cfg = home.join("baseq3").join(Q3CONFIG_PATH);
        if home_cfg.is_file() {
            return Some(home_cfg);
        }
    }
    let legacy = PathBuf::from(Q3CONFIG_PATH);
    if legacy.is_file() {
        return Some(legacy);
    }
    None
}

fn save_q3config_on_exit(
    config: &WindowConfig<'_>,
    sub: &ClientSubsystems,
    console: &ConsoleState,
) {
    if config.frames.is_none() {
        let cfg_path = sub.write_gamedir.join(Q3CONFIG_PATH);
        if let Some(parent) = cfg_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = sub.keybinds.save_q3config(console.cvars(), &cfg_path);
    }
}

fn sanitize_chat_wire_arg(text: &str) -> String {
    text.chars()
        .filter(|&ch| ch != '\r' && ch != '\n')
        .map(|ch| if ch == '"' { '\'' } else { ch })
        .collect()
}

fn active_player_name(console: &ConsoleState) -> String {
    let name = console.cvar_string("name");
    if name.trim().is_empty() {
        "UnnamedPlayer".to_owned()
    } else {
        name
    }
}

fn apply_chat_host_command(
    cmd: &HostCommand,
    conn_state: ClientConnState,
    paks: &PakSet,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
) -> bool {
    match cmd {
        HostCommand::Say(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return true;
            }
            if let Some(mp) = sub
                .mp_client
                .as_mut()
                .filter(|mp| mp.state() != NetSessionState::Disconnected)
            {
                let wire = sanitize_chat_wire_arg(trimmed);
                mp.send_reliable_command(&format!("say \"{wire}\""));
            } else {
                let player_name = active_player_name(console);
                console.print(&format!("{player_name}: ^2{trimmed}\n"));
                let _ = audio.play_chat_sound(paks);
            }
            true
        }
        HostCommand::SayTeam(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return true;
            }
            if let Some(mp) = sub
                .mp_client
                .as_mut()
                .filter(|mp| mp.state() != NetSessionState::Disconnected)
            {
                let wire = sanitize_chat_wire_arg(trimmed);
                mp.send_reliable_command(&format!("say_team \"{wire}\""));
            } else {
                let player_name = active_player_name(console);
                console.print(&format!("({player_name}): ^5{trimmed}\n"));
                let _ = audio.play_chat_sound(paks);
            }
            true
        }
        HostCommand::Tell { target, text } => {
            let target = target.trim();
            let trimmed = text.trim();
            if target.is_empty() || trimmed.is_empty() {
                console.print("Usage: tell <player id> <message>\n");
                return true;
            }
            if let Some(mp) = sub
                .mp_client
                .as_mut()
                .filter(|mp| mp.state() != NetSessionState::Disconnected)
            {
                let wire = sanitize_chat_wire_arg(trimmed);
                mp.send_reliable_command(&format!("tell {target} \"{wire}\""));
            } else {
                let player_name = active_player_name(console);
                console.print(&format!("[{player_name} -> {target}]: ^6{trimmed}\n"));
                let _ = audio.play_chat_sound(paks);
            }
            true
        }
        HostCommand::MessageMode => {
            if conn_state == ClientConnState::Active {
                console.close();
                sub.keybinds.release_all_actions();
                sub.chat_prompt.open(ChatPromptMode::Say);
            }
            true
        }
        HostCommand::MessageMode2 => {
            if conn_state == ClientConnState::Active {
                console.close();
                sub.keybinds.release_all_actions();
                sub.chat_prompt.open(ChatPromptMode::SayTeam);
            }
            true
        }
        HostCommand::Raw(_) => false,
    }
}

fn dispatch_ingame_keybind_outcome(
    outcome: BindDispatchOutcome,
    trigger_sym: i32,
    sub: &mut ClientSubsystems,
    console: &mut ConsoleState,
    swallow_text_input: &mut bool,
    swallow_chat_char: &mut Option<u8>,
) {
    if outcome.toggle_console {
        console.toggle();
        if console.is_open() {
            sub.chat_prompt.cancel();
        }
        *swallow_text_input = true;
    }
    for cmd in outcome.console_commands {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("messagemode") {
            sub.keybinds.release_all_actions();
            sub.chat_prompt.open(ChatPromptMode::Say);
            *swallow_chat_char = u8::try_from(trigger_sym)
                .ok()
                .filter(|byte| (32..=126).contains(byte))
                .map(|byte| byte.to_ascii_lowercase());
        } else if trimmed.eq_ignore_ascii_case("messagemode2") {
            sub.keybinds.release_all_actions();
            sub.chat_prompt.open(ChatPromptMode::SayTeam);
            *swallow_chat_char = u8::try_from(trigger_sym)
                .ok()
                .filter(|byte| (32..=126).contains(byte))
                .map(|byte| byte.to_ascii_lowercase());
        } else {
            console.exec_ui_command(trimmed);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "handles extended console commands across renderer, map world, session, subsystems, UI VM, and audio"
)]
fn apply_extended_host_command(
    raw_cmd: &str,
    conn_state: &mut ClientConnState,
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    session: &mut GameplaySession,
    bot_ctx: &mut BotHostContext<'_>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_assets: &mut UiAssetCache,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    video: &mut VideoHostState,
    bot_skill: f32,
    now_i32: i32,
) {
    let parsed_host = HostCommand::parse(raw_cmd);
    if let HostCommand::Say(text) = &parsed_host
        && sub
            .mp_client
            .as_ref()
            .is_none_or(|mp| mp.state() == NetSessionState::Disconnected)
        && !text.trim().is_empty()
    {
        session.bots.notify_player_chat(
            &active_player_name(console),
            text.trim(),
            console.cvar_int("g_gametype"),
            &map_world.map_name,
            now_i32,
        );
    }
    if apply_chat_host_command(&parsed_host, *conn_state, paks, sub, console, audio) {
        return;
    }
    let trimmed = raw_cmd.trim();
    if let Some(mp) = sub.mp_client.as_mut().filter(|mp| mp.has_cgame_vm()) {
        let mut vm_res = CgameVmResources {
            renderer,
            clip: map_world.collider.map(),
            paks,
            console,
        };
        if matches!(mp.cgame_vm_console_command(&mut vm_res, trimmed), Ok(true)) {
            return;
        }
    }
    let (cmd, rest) = trimmed
        .split_once(char::is_whitespace)
        .map_or((trimmed, ""), |(c, r)| (c, r.trim()));
    let lowered = cmd.to_ascii_lowercase();
    if lowered == "cmd" {
        if !rest.is_empty() {
            let forwarded = HostCommand::parse(rest);
            if apply_chat_host_command(&forwarded, *conn_state, paks, sub, console, audio) {
                return;
            }
            if let Some(mp) = sub
                .mp_client
                .as_mut()
                .filter(|mp| mp.state() != NetSessionState::Disconnected)
            {
                mp.send_reliable_command(rest);
            } else {
                console.print("Not connected to a server.\n");
            }
        }
        return;
    }
    if matches!(
        lowered.as_str(),
        "kill" | "god" | "noclip" | "give" | "setviewpos"
    ) && let Some(mp) = sub
        .mp_client
        .as_mut()
        .filter(|mp| mp.state() != NetSessionState::Disconnected)
    {
        let full = if rest.is_empty() {
            lowered
        } else {
            format!("{lowered} {rest}")
        };
        mp.send_reliable_command(&full);
        return;
    }
    if lowered == "addbot" && sub.listen_server.is_some() && sub.mp_client.is_some() {
        let Some(parsed) = parse_addbot_args(rest) else {
            console.print("Usage: addbot <botname> [skill 1-5] [team] [msec delay] [altname]\n");
            return;
        };
        let sp_skill = console.cvar_float("g_spSkill");
        let fallback_skill = if sp_skill >= 1.0 {
            sp_skill
        } else {
            bot_ctx.default_skill
        };
        let skill = parsed.skill.unwrap_or(fallback_skill).clamp(1.0, 5.0);
        let bot_name = parsed.altname.as_deref().unwrap_or(&parsed.name);
        let model_spec = bot_ctx
            .roster
            .by_name(&parsed.name)
            .and_then(|def| def.value_for_key("model"))
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| parsed.name.clone());
        if let Some(listen) = sub.listen_server.as_mut() {
            if let Some(slot) = listen.add_bot_with_spec(bot_name, &model_spec, skill) {
                let _ = bot_ctx.assets.ensure_rig(renderer, &model_spec);
                console.print(&format!(
                    "Added bot {bot_name} ({model_spec}) to slot {slot} (skill {skill:.1})\n"
                ));
            } else {
                console.print("^3addbot: listen server is full\n");
            }
        }
        return;
    }
    if lowered == "kick" && sub.listen_server.is_some() && sub.mp_client.is_some() {
        if let Some(target) = parse_kick_arg(rest) {
            if let Some(listen) = sub.listen_server.as_mut() {
                match listen.execute_command(&format!("kick {target}"), now_i32) {
                    Ok(lines) => {
                        for line in lines {
                            console.print(&format!("{line}\n"));
                        }
                    }
                    Err(err) => console.print(&format!("^3kick failed: {err}\n")),
                }
            }
        } else {
            console.print("usage: kick <player|all|allbots>\n");
        }
        return;
    }
    if apply_bot_or_cheat_command(&lowered, rest, renderer, bot_ctx, session, console, now_i32) {
        if let Some(listen) = sub.listen_server.as_mut() {
            if lowered == "addbot" {
                if let Some(parsed) = parse_addbot_args(rest) {
                    let bot_name = parsed.altname.as_deref().unwrap_or(&parsed.name);
                    let _ = listen.add_bot(bot_name);
                }
            } else if lowered == "kick"
                && let Some(target) = parse_kick_arg(rest)
            {
                let _ = listen.execute_command(&format!("kick {target}"), now_i32);
            }
        }
        return;
    }
    if apply_audio_command(
        &lowered,
        rest,
        *conn_state,
        map_world,
        sub,
        paks,
        audio,
        console,
        now_i32,
    ) {
        return;
    }
    if apply_fs_or_renderer_command(
        &lowered, rest, paks, renderer, map_world, sub, console, video,
    ) {
        return;
    }
    if apply_avi_video_command(
        &lowered,
        rest,
        sub,
        console,
        audio,
        video.width,
        video.height,
    ) {
        return;
    }
    if apply_gameplay_or_misc_command(&lowered, rest, session, sub, console, now_i32) {
        return;
    }
    if apply_demo_or_browser_command(
        &lowered,
        rest,
        conn_state,
        paks,
        renderer,
        sub,
        ui_runtime,
        ui_fullscreen,
        console,
        audio,
        video.width,
        video.height,
        now_i32,
    ) {
        return;
    }
    match lowered.as_str() {
        "bind" | "unbind" | "unbindall" | "bindlist" => {
            match sub.keybinds.exec_bind_command(trimmed) {
                Ok(out) if !out.is_empty() => console.print(&out),
                Ok(_) => {}
                Err(err) => console.print(&format!("{err}\n")),
            }
            if let Some(runtime) = ui_runtime.as_mut() {
                sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
            }
        }
        "connect" => apply_connect_command(
            rest,
            conn_state,
            paks,
            renderer,
            session,
            sub,
            ui_runtime,
            ui_fullscreen,
            console,
            audio,
            video.width,
            video.height,
            now_i32,
        ),
        "reconnect" => {
            if let Some(addr) = sub.last_connect_addr.clone() {
                apply_connect_command(
                    &addr,
                    conn_state,
                    paks,
                    renderer,
                    session,
                    sub,
                    ui_runtime,
                    ui_fullscreen,
                    console,
                    audio,
                    video.width,
                    video.height,
                    now_i32,
                );
            } else {
                console.print("No previous server to reconnect to.\n");
            }
        }
        "map_restart" => {
            if let Some(listen) = sub.listen_server.as_mut() {
                match listen.execute_command("map_restart 0", now_i32) {
                    Ok(lines) => {
                        for line in lines {
                            console.print(&format!("{line}\n"));
                        }
                    }
                    Err(err) => console.print(&format!("^3map_restart failed: {err}\n")),
                }
                if sub.mp_client.is_some() {
                    console.print(&format!("Map restarted: {}\n", map_world.map_name));
                    return;
                }
            }
            if map_world.bsp_bytes.is_empty() {
                console.print("No map loaded.\n");
                return;
            }
            let bot_count = session.bots.bots().len();
            let noclip = session.noclip;
            let gametype = console.cvar_int("g_gametype");
            reload_map_world_entities(map_world, gametype, renderer);
            *session = create_gameplay_session(
                map_world,
                Arc::clone(bot_ctx.roster),
                None,
                None,
                None,
                None,
                bot_count,
                bot_skill,
                noclip,
                gametype,
                now_i32,
            );
            session.bots.set_chat_map_name(&map_world.map_name);
            let _ = session.bots.enable_chat_from_paks(Arc::clone(paks));
            sub.map_speakers = transition_map_audio(
                &map_world.entity_string,
                map_world.world_sim.speakers(),
                paks,
                audio,
                console,
                now_i32,
            );
            console.print(&format!("Map restarted: {}\n", map_world.map_name));
        }
        "game_restart" => {
            apply_game_restart_command(
                rest,
                conn_state,
                paks,
                renderer,
                map_world,
                session,
                sub,
                ui_runtime,
                ui_assets,
                ui_fullscreen,
                console,
                audio,
                video,
                now_i32,
            );
        }
        "vid_restart" => {
            apply_vid_restart(
                video,
                sub,
                *conn_state,
                paks,
                renderer,
                map_world,
                ui_runtime,
                ui_assets,
                ui_fullscreen,
                console,
                audio,
            );
        }
        "status" => print_status_report(map_world, session, sub, console),
        "exec" => {
            if rest.is_empty() {
                console.print("usage: exec <filename>\n");
            } else {
                exec_cfg_script(console, paks, rest);
            }
        }
        "writeconfig" => {
            let path = resolve_q3config_save_path(&sub.write_gamedir, rest);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            match sub.keybinds.save_q3config(console.cvars(), &path) {
                Ok(bytes) => console.print(&format!("Wrote {} ({bytes} bytes)\n", path.display())),
                Err(err) => {
                    console.print(&format!("^1writeconfig {} failed: {err}\n", path.display()));
                }
            }
        }
        "+scores" => {
            sub.keybinds
                .held_actions_mut()
                .set_action(HeldAction::Scores, None, KeyEdge::Pressed);
        }
        "-scores" => {
            sub.keybinds
                .held_actions_mut()
                .set_action(HeldAction::Scores, None, KeyEdge::Released);
        }
        _ => {}
    }
}

fn handle_mp_events(
    mp: &MpWorldClient,
    events: &[MpFrameEvent],
    session: &mut GameplaySession,
    paks: &PakSet,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
    now_i32: i32,
) -> bool {
    let mut disconnected = false;
    for ev in events {
        match ev {
            MpFrameEvent::HandshakeStatus(status) => {
                console.print(&format!("{status}\n"));
            }
            MpFrameEvent::MapChanged(map) => {
                let msg = format!("CONNECTED: {map}");
                session.center_print = Some(msg);
                session.center_print_until_ms = now_i32.saturating_add(2500);
            }
            MpFrameEvent::MusicChanged(raw_music) => {
                apply_music_configstring(raw_music, paks, audio, console);
            }
            MpFrameEvent::ServerPrint(text) => {
                let trimmed = text.trim_end_matches(['\r', '\n']);
                if !trimmed.is_empty() {
                    console.print(&format!("server: {trimmed}\n"));
                }
            }
            MpFrameEvent::CenterPrint(text) => {
                session.center_print = Some(text.clone());
                session.center_print_until_ms = now_i32.saturating_add(2500);
            }
            MpFrameEvent::Chat(text) => {
                let cleaned = strip_chat_escape_chars(text);
                if !cleaned.is_empty() {
                    console.print(&format!("{cleaned}\n"));
                    let _ = audio.play_chat_sound(paks);
                }
            }
            MpFrameEvent::Obituary(line) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if !trimmed.is_empty() {
                    console.print(&format!("{trimmed}\n"));
                }
            }
            MpFrameEvent::Disconnected(reason) => {
                let formatted = mp.format_disconnect_error(reason);
                console.print(&format!("^1{formatted}\n"));
                disconnected = true;
            }
        }
    }
    disconnected
}

fn hot_load_downloaded_paks(
    paths: &[PathBuf],
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    console: &mut ConsoleState,
) {
    if paths.is_empty() {
        return;
    }
    let mut updated = (**paks).clone();
    let mut added = 0_usize;
    for path in paths {
        match updated.add_pk3_file(path) {
            Ok(_) => {
                added = added.saturating_add(1);
            }
            Err(err) => {
                console.print(&format!(
                    "^3Failed to mount downloaded pk3 {}: {err}\n",
                    path.display()
                ));
            }
        }
    }
    if added == 0 {
        return;
    }
    *paks = Arc::new(updated);
    if let Err(err) = renderer.set_assets(Arc::clone(paks)) {
        console.print(&format!("^3Renderer shader reload warning: {err}\n"));
    }
    if let Some(runtime) = ui_runtime.as_mut() {
        runtime.set_shared_paks(Arc::clone(paks));
    }
    console.print(&format!(
        "^2Mounted {added} downloaded .pk3 archive(s) ({} total paks loaded).\n",
        paks.archive_count()
    ));
}

/// Whether an incoming multiplayer gamestate originated from a remote server
/// or our own embedded local listen server (whose BSP world is already loaded).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MpServerOrigin {
    RemoteServer,
    LocalListenServer,
}

#[expect(
    clippy::too_many_arguments,
    reason = "finalizes multiplayer gamestate across pure checksums, BSP world, map speakers, and music"
)]
fn finalize_mp_gamestate_load(
    gs: &MpGamestateReady,
    paks: &PakSet,
    mp: &mut MpWorldClient,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    map_speakers: &mut MapSpeakerAudio,
    audio: &mut ClientAudio,
    console: &mut ConsoleState,
    server_origin: MpServerOrigin,
    now_i32: i32,
) -> Result<(), String> {
    if gs.sv_pure
        && let Some(cp_cmd) = paks.pure_cp_command(gs.server_id, gs.checksum_feed, &gs.sv_paks)
    {
        mp.send_reliable_command(&cp_cmd);
        console.print("Sent pure server checksums (cp).\n");
    }
    let server_cheats_enabled = usize::try_from(CS_SYSTEMINFO)
        .ok()
        .and_then(|idx| mp.cgame().configstrings.get(idx))
        .and_then(|sys| {
            ioq3_qcommon::q_shared::info_value_for_key(sys.as_bytes(), b"sv_cheats").ok()
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|val| val.trim().parse::<i32>().unwrap_or(0) != 0);
    console.set_cvar_external("sv_cheats", if server_cheats_enabled { "1" } else { "0" });
    if !gs.map_name.is_empty() {
        let already_loaded_for_host = server_origin == MpServerOrigin::LocalListenServer
            && map_world.map_name.eq_ignore_ascii_case(&gs.map_name);
        if !already_loaded_for_host {
            let bsp = paks
                .load_bsp(&gs.map_name)
                .map_err(|err| format!("Map maps/{}.bsp not found locally ({err})", gs.map_name))?;
            let clip = ClipMap::load(&bsp).map_err(|e| format!("ClipMap {}: {e}", gs.map_name))?;
            let gametype = mp.cgame_mut().server_info.gametype;
            let new_world = load_map_world(&gs.map_name, &bsp, clip, gametype, renderer)
                .map_err(|e| e.to_string())?;
            *map_world = new_world;
            *map_speakers = MapSpeakerAudio::from_speakers(
                map_world.world_sim.speakers(),
                paks,
                audio,
                now_i32,
            );
            apply_mp_gamestate_music(&gs.music, &map_world.entity_string, paks, audio, console);
        }
    }
    let mut vm_res = CgameVmResources {
        renderer,
        clip: map_world.collider.map(),
        paks,
        console,
    };
    match mp.maybe_init_cgame_vm(&mut vm_res) {
        Ok(true) => {
            vm_res
                .console
                .print("cgame QVM bridge active (vm/cgame.qvm).\n");
        }
        Ok(false) => {}
        Err(err) => {
            vm_res.console.print(&format!(
                "^3WARNING: vm/cgame.qvm failed to initialize ({err}); falling back to native cgame.\n"
            ));
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "pumps multiplayer network session, auto-downloads, pure checksums, BSP map loading, and connection transitions"
)]
fn step_multiplayer_network(
    conn_state: &mut ClientConnState,
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    session: &mut GameplaySession,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    video_width: i32,
    video_height: i32,
    now_i32: i32,
) {
    let mut should_disconnect = false;
    let mut download_blocks = Vec::new();
    let mut disconnected_for_http_now = false;
    let server_origin = if sub.listen_server.is_some() {
        MpServerOrigin::LocalListenServer
    } else {
        MpServerOrigin::RemoteServer
    };
    let gamepad_zoom = sub.gamepad_zoom;

    if let Some(mp) = sub.mp_client.as_mut() {
        mp.set_net_cvars(MpNetCvars {
            max_packets: console.cvar_int("cl_maxpackets"),
            packet_dup: console.cvar_int("cl_packetdup"),
            time_nudge_ms: console.cvar_int("cl_timeNudge"),
            error_decay_ms: console.cvar_int("cg_errordecay"),
            prediction_mode: if console.cvar_int("cg_nopredict") != 0 {
                PredictionMode::Disabled
            } else {
                PredictionMode::Enabled
            },
        });
        sync_mp_cgame_cvars(mp, console);
        mp.set_simple_items(if console.cvar_int("cg_simpleItems") != 0 {
            ItemRenderMode::SimpleSprites
        } else {
            ItemRenderMode::Models
        });
        mp.set_marks_mode(MarksMode::from_cvar_int(console.cvar_int("cg_marks")));
        mp.set_shadow_mode(CgShadowMode::from_cvar_int(console.cvar_int("cg_shadows")));
        mp.set_tracer_config(
            console.cvar_float("cg_tracerChance"),
            console.cvar_float("cg_tracerWidth"),
            console.cvar_float("cg_tracerLength"),
        );
        let poll = mp.poll_incoming(now_i32);
        mp.set_zoom(
            if session.zoomed || gamepad_zoom == MpZoomState::Zoomed {
                MpZoomState::Zoomed
            } else {
                MpZoomState::Normal
            },
            console.cvar_float("cg_zoomfov"),
            now_i32,
        );
        sync_mp_player_state_to_session(mp, session);
        download_blocks = poll.download_blocks;
        let mp_disconnected =
            handle_mp_events(mp, &poll.events, session, paks, audio, console, now_i32)
                || poll.disconnected;

        if mp_disconnected {
            if sub.pak_downloader.is_http_downloading() {
                console.print(
                    "^3Server connection closed during HTTP download; will reconnect automatically when download completes.\n",
                );
                sub.pak_downloader.mark_disconnected_during_http();
                disconnected_for_http_now = true;
            } else {
                should_disconnect = true;
            }
        }

        if !mp_disconnected && let Some(gs) = poll.gamestate_ready {
            sub.pak_downloader.notify_gamestate_received();
            console.print(&format!(
                "^2Connected to {} (protocol {}, map {})\n",
                gs.remote_addr, gs.protocol, gs.map_name
            ));

            let cl_allow_dl = console.cvar_int("cl_allowDownload");
            match sub
                .pak_downloader
                .evaluate_and_start(&gs, paks, cl_allow_dl, mp, now_i32)
            {
                DownloadStartResult::NoDownloadsNeeded => {
                    if let Err(err) = finalize_mp_gamestate_load(
                        &gs,
                        paks,
                        mp,
                        renderer,
                        map_world,
                        &mut sub.map_speakers,
                        audio,
                        console,
                        server_origin,
                        now_i32,
                    ) {
                        console.print(&format!("^1{err}\n"));
                        should_disconnect = true;
                    }
                }
                DownloadStartResult::LocalCacheHits(cached_paths) => {
                    hot_load_downloaded_paks(&cached_paths, paks, renderer, ui_runtime, console);
                    if let Err(err) = finalize_mp_gamestate_load(
                        &gs,
                        paks,
                        mp,
                        renderer,
                        map_world,
                        &mut sub.map_speakers,
                        audio,
                        console,
                        server_origin,
                        now_i32,
                    ) {
                        console.print(&format!("^1{err}\n"));
                        should_disconnect = true;
                    }
                }
                DownloadStartResult::Started {
                    logs,
                    disconnect_for_http,
                    already_cached,
                } => {
                    for line in logs {
                        console.print(&format!("{line}\n"));
                    }
                    if !already_cached.is_empty() {
                        hot_load_downloaded_paks(
                            &already_cached,
                            paks,
                            renderer,
                            ui_runtime,
                            console,
                        );
                    }
                    if disconnect_for_http {
                        console.print(
                            "Disconnecting from server during HTTP download (sv_wwwDlDisconnected=1)...\n",
                        );
                        disconnected_for_http_now = true;
                    }
                }
                DownloadStartResult::Blocked {
                    reason,
                    missing_list,
                } => {
                    let map_present = !gs.map_name.is_empty()
                        && paks.contains_file(&format!("maps/{}.bsp", gs.map_name));
                    if map_present {
                        console.print(&format!(
                            "^3WARNING: Missing server paks ({}) — {reason}\n",
                            missing_list.join(", ")
                        ));
                        if let Err(err) = finalize_mp_gamestate_load(
                            &gs,
                            paks,
                            mp,
                            renderer,
                            map_world,
                            &mut sub.map_speakers,
                            audio,
                            console,
                            server_origin,
                            now_i32,
                        ) {
                            console.print(&format!("^1{err}\n"));
                            should_disconnect = true;
                        }
                    } else {
                        console.print(&format!("^1{reason}\n"));
                        should_disconnect = true;
                    }
                }
            }
        }
    }

    if disconnected_for_http_now && let Some(mut mp) = sub.mp_client.take() {
        mp.disconnect();
    }

    let mut reconnect_after_download = false;
    let dl_events = sub
        .pak_downloader
        .poll(&download_blocks, sub.mp_client.as_mut(), now_i32);

    if let Some(progress) = sub.pak_downloader.progress_ui() {
        console.set_cvar_external("cl_downloadName", &progress.remote_rel_path);
        console.set_cvar_external("cl_downloadCount", &progress.bytes_downloaded.to_string());
        console.set_cvar_external(
            "cl_downloadSize",
            &progress.total_bytes.unwrap_or(0).to_string(),
        );
        console.set_cvar_external("cl_downloadTime", &progress.started_at_ms.to_string());
    }

    for ev in dl_events {
        match ev {
            DownloadStepEvent::Log(line) => {
                console.print(&format!("{line}\n"));
            }
            DownloadStepEvent::PakCompleted(path) => {
                hot_load_downloaded_paks(
                    std::slice::from_ref(&path),
                    paks,
                    renderer,
                    ui_runtime,
                    console,
                );
            }
            DownloadStepEvent::AllCompleted {
                downloaded_paths,
                saved_gamestate: _,
                needs_reconnect,
            } => {
                hot_load_downloaded_paks(&downloaded_paths, paks, renderer, ui_runtime, console);
                clear_download_cvars(console);
                if needs_reconnect {
                    console.print("^2Downloads complete. Reconnecting to server...\n");
                    reconnect_after_download = true;
                } else {
                    console.print(
                        "^2Downloads complete. Reloading gamestate from server (donedl)...\n",
                    );
                }
            }
            DownloadStepEvent::PostDownloadGamestateFallback(saved_gs) => {
                if let Some(mp) = sub.mp_client.as_mut()
                    && let Err(err) = finalize_mp_gamestate_load(
                        &saved_gs,
                        paks,
                        mp,
                        renderer,
                        map_world,
                        &mut sub.map_speakers,
                        audio,
                        console,
                        server_origin,
                        now_i32,
                    )
                {
                    console.print(&format!("^1{err}\n"));
                    should_disconnect = true;
                }
            }
            DownloadStepEvent::Failed {
                reason,
                saved_gamestate,
            } => {
                clear_download_cvars(console);
                console.print(&format!("^1Download failed: {reason}\n"));
                let map_present = !saved_gamestate.map_name.is_empty()
                    && paks.contains_file(&format!("maps/{}.bsp", saved_gamestate.map_name));
                if map_present && let Some(mp) = sub.mp_client.as_mut() {
                    if let Err(err) = finalize_mp_gamestate_load(
                        &saved_gamestate,
                        paks,
                        mp,
                        renderer,
                        map_world,
                        &mut sub.map_speakers,
                        audio,
                        console,
                        server_origin,
                        now_i32,
                    ) {
                        console.print(&format!("^1{err}\n"));
                        should_disconnect = true;
                    }
                } else {
                    should_disconnect = true;
                }
            }
        }
    }

    if reconnect_after_download && !should_disconnect {
        if let Some(addr) = sub.last_connect_addr.clone() {
            apply_connect_command(
                &addr,
                conn_state,
                paks,
                renderer,
                session,
                sub,
                ui_runtime,
                ui_fullscreen,
                console,
                audio,
                video_width,
                video_height,
                now_i32,
            );
            return;
        }
        should_disconnect = true;
    }

    if should_disconnect {
        sub.disconnect_all_and_sync(console);
        clear_download_cvars(console);
        return_to_main_menu(conn_state, ui_runtime, ui_fullscreen, audio, paks, console);
        console.open();
    } else if *conn_state == ClientConnState::Connecting
        && !sub.pak_downloader.is_busy()
        && sub
            .mp_client
            .as_ref()
            .is_some_and(MpWorldClient::is_ready_to_render_world)
    {
        *conn_state = ClientConnState::Active;
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "loads a new map world, resets gameplay session, and populates single-player arena bots"
)]
fn apply_start_map_command(
    raw_cmd: &str,
    map_name: &str,
    paks: &Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    session: &mut GameplaySession,
    bot_ctx: &mut BotHostContext<'_>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'_>>,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    width_i32: i32,
    height_i32: i32,
    now_i32: i32,
) {
    sub.disconnect_all_and_sync(console);
    let noclip = session.noclip;
    let sp_campaign = is_single_player_map_command(raw_cmd);
    let gametype = if sp_campaign {
        console.set_cvar_external("g_gametype", &GT_SINGLE_PLAYER.to_string());
        GT_SINGLE_PLAYER
    } else {
        let current = console.cvar_int("g_gametype");
        if current == GT_SINGLE_PLAYER {
            console.set_cvar_external("g_gametype", &GT_FFA.to_string());
            GT_FFA
        } else {
            current
        }
    };
    let load_result = paks
        .load_bsp(map_name)
        .map_err(|e| format!("load_bsp {map_name}: {e}"))
        .and_then(|bsp| {
            let clip = ClipMap::load(&bsp).map_err(|e| format!("ClipMap {map_name}: {e}"))?;
            load_map_world(map_name, &bsp, clip, gametype, renderer).map_err(|e| e.to_string())
        });
    match load_result {
        Ok(new_world) => {
            *map_world = new_world;
            console.set_cvar_external("mapname", &map_world.map_name);
            // Never auto-spawn default sarge/visor bots on `map` / Skirmish loads:
            // `ui.qvm` follows `map <name>` with explicit `addbot <name> <skill>` commands,
            // while `spmap <name>` spawns the arena's authentic `scripts/arenas.txt` bot list.
            *session = create_gameplay_session(
                map_world,
                Arc::clone(bot_ctx.roster),
                None,
                None,
                None,
                None,
                0,
                bot_ctx.default_skill,
                noclip,
                gametype,
                now_i32,
            );
            session.bots.set_chat_map_name(&map_world.map_name);
            let _ = session.bots.enable_chat_from_paks(Arc::clone(paks));
            if sp_campaign && let Some(arena) = bot_ctx.arenas.by_map(map_name) {
                let sp_skill = console.cvar_float("g_spSkill");
                let skill = if sp_skill >= 1.0 {
                    sp_skill
                } else {
                    bot_ctx.default_skill
                };
                for bot_name in &arena.bots {
                    if let Ok(added) = session
                        .bots
                        .add_bot_spec(bot_name, skill, None, None, now_i32)
                    {
                        let _ = bot_ctx.assets.ensure_rig(renderer, &added.model_spec());
                    }
                }
            }
            sub.map_speakers = transition_map_audio(
                &map_world.entity_string,
                map_world.world_sim.speakers(),
                paks,
                audio,
                console,
                now_i32,
            );
            if sub.listen_server_mode == ListenServerMode::InteractiveLoopback
                && should_start_listen_server(raw_cmd, console)
            {
                let allow_cheats = if is_devmap_command(raw_cmd) {
                    CheatPolicy::Enabled
                } else {
                    CheatPolicy::Disabled
                };
                sub.start_and_connect_listen_server(
                    map_world,
                    paks,
                    session,
                    renderer,
                    console,
                    width_i32,
                    height_i32,
                    allow_cheats,
                    now_i32,
                );
                if let Some(listen) = sub.listen_server.as_mut() {
                    for bot in session.bots.bots() {
                        let _ = listen.add_bot_with_spec(&bot.name, &bot.model_spec(), bot.skill);
                    }
                    listen.sync_from_client(console, session.score);
                }
            }
            console.close();
            if let Some(runtime) = ui_runtime.as_mut() {
                let _ = runtime.set_active_menu(UIMENU_NONE);
                runtime.host.clear_frame_draws();
                discard_ui_sounds(runtime);
                *ui_fullscreen = false;
            }
            console.print(&format!(
                "Loaded map {} ({} surfs, {} items, {} jump pads, {} bots)\n",
                map_world.map_name,
                map_world.surf_count,
                map_world.world_sim.items().len(),
                map_world.world_sim.jump_pads().len(),
                session.bots.bots().len()
            ));
        }
        Err(err) => {
            console.print(&format!("^1Failed to load map {map_name}: {err}\n"));
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "applies host-level UI/console lifecycle commands across renderer, map world, session, subsystems, UI VM, and audio"
)]
fn apply_host_command(
    raw_cmd: &str,
    conn_state: &mut ClientConnState,
    paks: &mut Arc<PakSet>,
    renderer: &mut Q3Renderer<SystemGl>,
    map_world: &mut ActiveMapWorld,
    session: &mut GameplaySession,
    bot_ctx: &mut BotHostContext<'_>,
    sub: &mut ClientSubsystems,
    ui_runtime: &mut Option<UiVmRuntime<'static>>,
    ui_assets: &mut UiAssetCache,
    ui_fullscreen: &mut bool,
    console: &mut ConsoleState,
    audio: &mut ClientAudio,
    video: &mut VideoHostState,
    bot_skill: f32,
    now_i32: i32,
) -> bool {
    let action = parse_ui_or_console_command(raw_cmd);
    match conn_state.apply_command(action) {
        ConnTransition::Unchanged => {
            apply_extended_host_command(
                raw_cmd,
                conn_state,
                paks,
                renderer,
                map_world,
                session,
                bot_ctx,
                sub,
                ui_runtime,
                ui_assets,
                ui_fullscreen,
                console,
                audio,
                video,
                bot_skill,
                now_i32,
            );
            false
        }
        ConnTransition::QuitClient => {
            sub.disconnect_all_and_sync(console);
            true
        }
        ConnTransition::DisconnectedToMainMenu => {
            sub.disconnect_all_and_sync(console);
            session.scoreboard.reset();
            session.reset_alive_state();
            audio.stop_all();
            if let Some(runtime) = ui_runtime.as_mut() {
                runtime.host.client_state = UiClientState::default();
                runtime.host.clear_configstrings();
                sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                let _ = runtime.set_active_menu(UIMENU_MAIN);
                runtime.set_time_ms(now_i32);
                let _ = runtime.refresh(now_i32);
                video.ui_cursor.observe_vm_draws(runtime);
                drain_ui_sounds(runtime, audio, paks);
                *ui_fullscreen = runtime.is_fullscreen().is_ok_and(|v| v != 0);
                drain_ui_music_commands(runtime, paks, audio, console);
            }
            console.print("Disconnected to main menu.\n");
            false
        }
        ConnTransition::StartMap { map_name } => {
            apply_start_map_command(
                raw_cmd,
                &map_name,
                paks,
                renderer,
                map_world,
                session,
                bot_ctx,
                sub,
                ui_runtime,
                ui_fullscreen,
                console,
                audio,
                video.width,
                video.height,
                now_i32,
            );
            false
        }
    }
}

/// Open an SDL2 + OpenGL window and run the Quake III client backed by [`Q3Renderer<SystemGl>`].
///
/// # Errors
///
/// Returns [`PlatformError`] when SDL, OpenGL context, shader loading, world loading, or
/// screenshot saving fails.
#[expect(
    clippy::too_many_lines,
    reason = "main SDL2 event + pmove + weapons + triggers + RefExport + HUD + audio frame loop"
)]
pub(crate) fn run_window(
    config: &WindowConfig<'_>,
    collision: Option<ClipMap>,
    initial_paks: &Arc<PakSet>,
) -> Result<(), PlatformError> {
    let mut paks = Arc::clone(initial_paks);
    let write_gamedir = resolve_writable_gamedir(paks.basedir(), active_gamedir_name(&paks));
    let mut console = ConsoleState::new();
    console.set_write_dir(write_gamedir.clone());
    let mut sub = ClientSubsystems::with_write_gamedir(write_gamedir.clone());
    sub.listen_server_mode = if config.frames.is_some() {
        ListenServerMode::OfflineOnly
    } else {
        ListenServerMode::InteractiveLoopback
    };
    let mut loaded_q3config = false;
    if let Some(q3config_path) = find_startup_q3config_path(&write_gamedir) {
        match sub.keybinds.load_q3config(&q3config_path) {
            Ok(snapshot) => {
                for (name, value) in &snapshot.archived_cvars {
                    console.set_cvar_external(name, value);
                }
                loaded_q3config = true;
            }
            Err(err) => {
                eprintln!(
                    "ioquake3-rs: failed to load {}: {err}",
                    q3config_path.display()
                );
            }
        }
    }

    if config.fov_override.is_explicit() || !loaded_q3config {
        console.set_cvar_external(
            "cg_fov",
            &format!("{:.1}", config.fov.clamp(MIN_FOV, MAX_FOV)),
        );
    }
    if config.sensitivity_override.is_explicit() || !loaded_q3config {
        console.set_cvar_external("sensitivity", &format!("{}", config.sensitivity));
    }
    console.set_cvar_external("cl_protocol", &config.protocol_version.to_string());
    console.set_cvar_external("protocol", &config.protocol_version.to_string());
    console.set_cvar_external("fs_game", paks.fs_game());

    let title = CString::new("ioquake3-rs").map_err(|e| PlatformError(e.to_string()))?;

    // Disable SDL2's synthetic touch->mouse and mouse->touch event duplication so
    // touchscreen input is handled exclusively by `TouchController` without firing
    // spurious `SDL_MOUSEBUTTONDOWN` (shooting on any touch) or `SDL_MOUSEMOTION`
    // (corrupting UI menu cursor coordinates).
    #[cfg(target_os = "ios")]
    {
        // SAFETY: SwiftUI already bootstrapped `UIApplicationMain`, so inform SDL2 before `SDL_Init`.
        unsafe { SDL_SetMainReady() };
    }
    // SAFETY: Static NUL-terminated hint name and value; valid before `SDL_Init`.
    let _ = unsafe { SDL_SetHint(c"SDL_TOUCH_MOUSE_EVENTS".as_ptr(), c"0".as_ptr()) };
    // SAFETY: Static NUL-terminated hint name and value; valid before `SDL_Init`.
    let _ = unsafe { SDL_SetHint(c"SDL_MOUSE_TOUCH_EVENTS".as_ptr(), c"0".as_ptr()) };
    // SAFETY: Static NUL-terminated hint name and value; trap Android Back as `SDLK_AC_BACK`.
    let _ = unsafe { SDL_SetHint(c"SDL_ANDROID_TRAP_BACK_BUTTON".as_ptr(), c"1".as_ptr()) };

    // SAFETY: SDL_Init takes a bitmask of subsystem flags.
    if unsafe { SDL_Init(SDL_INIT_VIDEO | SDL_INIT_EVENTS) } != 0 {
        return Err(sdl_error("SDL_Init"));
    }
    let _sdl = SdlGuard;

    let (desktop_w, desktop_h) = query_desktop_mode(0);
    let config_status = if loaded_q3config {
        ConfigLoadStatus::Loaded
    } else {
        ConfigLoadStatus::Defaults
    };
    let startup_video =
        resolve_startup_video_config(config, config_status, desktop_w, desktop_h, &mut console);
    let initial_w = startup_video.width;
    let initial_h = startup_video.height;
    let initial_fullscreen = startup_video.fullscreen;
    let initial_presentation = startup_video.presentation;
    let initial_r_mode = startup_video.r_mode;

    #[cfg(target_os = "android")]
    let window_flags = SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN | SDL_WINDOW_FULLSCREEN_DESKTOP;
    #[cfg(target_os = "ios")]
    let window_flags = {
        let mut flags = SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN | SDL_WINDOW_FULLSCREEN_DESKTOP;
        if std::env::var_os("IOQ3_NO_HIGHDPI").is_none() {
            flags |= SDL_WINDOW_ALLOW_HIGHDPI;
        }
        flags
    };
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let window_flags =
        SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN | initial_presentation.sdl_create_flags();
    let requested_msaa = clamp_multisample_samples(console.cvar_int("r_ext_multisample"));
    let display_refresh = console.cvar_int("r_displayRefresh");

    let ((window_guard, _context), active_msaa) =
        create_gl_window_with_msaa_fallback(requested_msaa, |msaa| {
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                // SAFETY: SDL video is initialized; requesting OpenGL ES profile before SDL_CreateWindow.
                let _ = unsafe {
                    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES)
                };
                // SAFETY: SDL video is initialized; requesting OpenGL ES 1.1 major version before SDL_CreateWindow.
                let _ = unsafe { SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 1) };
                // SAFETY: SDL video is initialized; requesting OpenGL ES 1.1 minor version before SDL_CreateWindow.
                let _ = unsafe { SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 1) };
            }
            // SAFETY: SDL video is initialized; configuring MSAA buffers before SDL_CreateWindow.
            let _ = unsafe { SDL_GL_SetAttribute(SDL_GL_MULTISAMPLEBUFFERS, msaa.buffers) };
            // SAFETY: SDL video is initialized; configuring MSAA samples before SDL_CreateWindow.
            let _ = unsafe { SDL_GL_SetAttribute(SDL_GL_MULTISAMPLESAMPLES, msaa.samples) };
            // SAFETY: title is a valid CString and dimensions are valid ints.
            let win_ptr = unsafe {
                SDL_CreateWindow(
                    title.as_ptr(),
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                    initial_w,
                    initial_h,
                    window_flags,
                )
            };
            if win_ptr.is_null() {
                return Err(sdl_error("SDL_CreateWindow"));
            }
            let win_guard = WindowGuard(win_ptr);

            if initial_presentation == WindowPresentation::ExclusiveFullscreen {
                // SAFETY: win_ptr is a live SDL window.
                let display_index = unsafe { SDL_GetWindowDisplayIndex(win_ptr) };
                apply_exclusive_display_mode(
                    win_ptr,
                    display_index,
                    initial_w,
                    initial_h,
                    display_refresh,
                );
            }

            // SAFETY: win_ptr is a live SDL window.
            let ctx_ptr = unsafe { SDL_GL_CreateContext(win_ptr) };
            if ctx_ptr.is_null() {
                return Err(sdl_error("SDL_GL_CreateContext"));
            }
            let ctx_guard = ContextGuard(ctx_ptr);

            // SAFETY: both pointers are live SDL objects.
            if unsafe { SDL_GL_MakeCurrent(win_ptr, ctx_ptr) } != 0 {
                return Err(sdl_error("SDL_GL_MakeCurrent"));
            }
            Ok((win_guard, ctx_guard))
        })?;
    let window_ptr = window_guard.0;
    if requested_msaa > 0 && active_msaa == 0 {
        console.print(&format!(
            "^3MSAA ({requested_msaa}x) context creation failed; falling back to 0x\n"
        ));
    }
    // Load OpenGL 1.2+ / ARB multitexture entry points via SDL_GL_GetProcAddress
    // (required on Windows where opengl32.dll only statically exports OpenGL 1.1).
    // On Android, libGLESv1_CM.so statically exports core glActiveTexture/glClientActiveTexture
    // and eglGetProcAddress can return stubs; keep the static GLES 1.1 symbols directly.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        // SAFETY: An OpenGL context is current on this thread and `sdl_gl_proc_loader`
        // forwards to `SDL_GL_GetProcAddress`, returning valid `extern "system"` GL entry points.
        let _gl_ext = unsafe { register_gl_proc_loader(sdl_gl_proc_loader) };
        // SAFETY: SDL text input enables SDL_TEXTINPUT events for console typing on desktop.
        unsafe { SDL_StartTextInput() };
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let mut mobile_text_input_active = {
        // SAFETY: Ensure soft keyboard starts hidden until console or chat prompt opens.
        unsafe { SDL_StopTextInput() };
        false
    };

    let mut video = VideoHostState {
        window_ptr,
        width: initial_w,
        height: initial_h,
        drawable_width: initial_w,
        drawable_height: initial_h,
        fullscreen: initial_fullscreen,
        presentation: initial_presentation,
        applied_r_mode: initial_r_mode,
        render_size_policy: RenderSizePolicy::FollowDrawable,
        scaled_fbo: ScaledFramebuffer::probe(),
        last_applied_gamma: f32::NAN,
        hw_gamma_supported: true,
        last_applied_swap_interval: None,
        ui_cursor: UiCursorState::centered(initial_w, initial_h),
    };
    let resolved_startup = resolve_video_sizes(
        initial_fullscreen,
        initial_r_mode,
        initial_w,
        initial_h,
        desktop_w,
        desktop_h,
        video.query_drawable_size(),
    );
    video.width = resolved_startup.render_w;
    video.height = resolved_startup.render_h;
    video.drawable_width = resolved_startup.drawable_w;
    video.drawable_height = resolved_startup.drawable_h;
    video.render_size_policy = resolved_startup.policy;
    video.ui_cursor.reset_centered(video.width, video.height);

    let mut renderer = Q3Renderer::from_pak_set(
        SystemGl::new(),
        Arc::clone(&paks),
        video.width,
        video.height,
    )
    .map_err(|e| PlatformError(format!("renderer init: {e}")))?;
    renderer.set_fullscreen(video.fullscreen);
    let actual_msaa_buffers = sdl_gl_attribute(SDL_GL_MULTISAMPLEBUFFERS);
    let actual_msaa_samples = sdl_gl_attribute(SDL_GL_MULTISAMPLESAMPLES);
    let msaa_mode = if active_msaa > 0 && actual_msaa_buffers > 0 && actual_msaa_samples > 0 {
        MultisampleMode::Enabled
    } else {
        MultisampleMode::Disabled
    };
    renderer.set_multisample(msaa_mode);
    let startup_driver = SystemGl::new().query_driver_info();
    renderer.apply_driver_info(&startup_driver);
    let mut audio = ClientAudio::open(&paks);
    let initial_live = sync_live_cvars(&console, &mut renderer, &mut audio);
    video.apply_gamma(initial_live.gamma, &mut renderer);
    video.apply_swap_interval(initial_live.swap_interval);

    let initial_gametype = console.cvar_int("g_gametype");
    let _gl_cfg = renderer.begin_registration();
    let mut map_world = match (config.map_name, config.bsp_bytes, collision) {
        (Some(map_name), Some(bsp_bytes), Some(clip)) => {
            load_map_world(map_name, bsp_bytes, clip, initial_gametype, &mut renderer)?
        }
        _ => ActiveMapWorld::empty(),
    };
    let white_shader = renderer.register_shader_no_mip("white");
    let console_shader = renderer.register_shader_no_mip("console");
    let font_shader = renderer.register_shader_no_mip("gfx/2d/bigchars");
    let viewmodel_models = ViewWeaponModels::register(&mut renderer);
    let hud_assets = HudAssets::register(&mut renderer);
    let scoreboard_assets = ScoreboardAssets::register(&mut renderer, &hud_assets);
    let weapon_assets = WeaponAssets::register(&mut renderer);
    let bot_roster = Arc::new(BotRoster::load_from_pak_set(&paks).unwrap_or_default());
    let arena_roster = ArenaRoster::load_from_pak_set(&paks).unwrap_or_default();
    let mut bot_assets = BotModelAssets::register_with_paks(&mut renderer, Arc::clone(&paks));
    renderer.end_registration();

    let mut gl_config = query_gl_config(window_ptr, video.width, video.height);
    gl_config.is_fullscreen = video.fullscreen.is_fullscreen();
    gl_config.device_supports_gamma = video.hw_gamma_supported;
    sub.gl_config = gl_config.clone();

    let mut ui_runtime = if config.ui_enabled {
        open_ui_runtime_shared(Arc::clone(&paks), gl_config, Some(&console), UIMENU_MAIN)
    } else {
        None
    };
    if let Some(runtime) = ui_runtime.as_mut() {
        sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
    }
    let mut ui_assets = UiAssetCache::new();
    let mut conn_state = ClientConnState::initial(if ui_runtime.is_some() {
        UiStartupMode::Enabled
    } else {
        UiStartupMode::Disabled
    });
    let mut ui_fullscreen = ui_runtime
        .as_mut()
        .is_some_and(|rt| rt.is_fullscreen().is_ok_and(|v| v != 0));

    console.set_cvar_external("mapname", &map_world.map_name);
    console.set_columns(console_columns(
        video.width,
        console.cvar_float("con_scale"),
    ));
    if loaded_q3config {
        console.print(&format!("Loaded {Q3CONFIG_PATH}\n"));
    }
    if map_world.map_name.is_empty() {
        console.print("ioquake3-rs ready.\n");
    } else {
        console.print(&format!(
            "ioquake3-rs - {} ready: {} surfs, {} lightmaps, {} fogs, {} items, {} jump pads\n",
            map_world.map_name,
            map_world.surf_count,
            map_world.lm_count,
            map_world.fog_count,
            map_world.world_sim.items().len(),
            map_world.world_sim.jump_pads().len()
        ));
    }
    console.print(
        "Press ~ or ` to open console. Commands: map, demo, connect, localservers, bind, addbot, god, noclip, give, r_picmip, cg_fov, vid_restart, game_restart, writeconfig, exec\n",
    );

    // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
    let initial_now_i32 = i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff).unwrap_or(0);
    sub.map_speakers = MapSpeakerAudio::from_speakers(
        map_world.world_sim.speakers(),
        &paks,
        &mut audio,
        initial_now_i32,
    );
    let mut session = create_gameplay_session(
        &map_world,
        Arc::clone(&bot_roster),
        config.start_pos,
        config.start_yaw,
        config.start_pitch,
        config.initial_weapon,
        config.initial_bots,
        config.bot_skill,
        if config.noclip {
            NoclipMode::Enabled
        } else {
            NoclipMode::Disabled
        },
        initial_gametype,
        initial_now_i32,
    );
    session.bots.set_chat_map_name(&map_world.map_name);
    let _ = session.bots.enable_chat_from_paks(Arc::clone(&paks));

    if let Some(runtime) = ui_runtime.as_mut() {
        sync_host_cvars_to_console(&mut runtime.host, &mut console);
        for line in runtime.host.prints.drain(..) {
            console.print(&line);
        }
        drain_ui_music_commands(runtime, &paks, &mut audio, &mut console);
        let startup_cmds = std::mem::take(&mut runtime.host.commands);
        for command in &startup_cmds {
            console.exec_ui_command(command);
        }
        sync_console_cvars_to_host(&console, &mut runtime.host);
    }
    if conn_state == ClientConnState::Active {
        start_map_music(&map_world.entity_string, &paks, &mut audio, &mut console);
        if config.initial_connect.is_none()
            && sub.listen_server_mode == ListenServerMode::InteractiveLoopback
            && should_start_listen_server("map", &console)
        {
            sub.start_and_connect_listen_server(
                &map_world,
                &paks,
                &mut session,
                &mut renderer,
                &mut console,
                video.width,
                video.height,
                CheatPolicy::Disabled,
                initial_now_i32,
            );
            if let Some(listen) = sub.listen_server.as_mut() {
                for bot in session.bots.bots() {
                    let _ = listen.add_bot_with_spec(&bot.name, &bot.model_spec(), bot.skill);
                }
                listen.sync_from_client(&console, session.score);
            }
        }
    }
    if config.console_open {
        console.open();
    }
    if ui_runtime.is_some()
        && config.initial_connect.is_none()
        && config.map_name.is_none()
        && config.frames.is_none()
        && config.console_cmd.is_none()
        && !config.console_open
    {
        if console.cvar_int("com_introplayed") == 0 {
            console.set_cvar_external("com_introplayed", "1");
            console.set_cvar_external("nextmap", &format!("cinematic {STARTUP_INTRO_CINEMATIC}"));
        }
        start_cinematic_playback(
            STARTUP_LOGO_CINEMATIC,
            ioq3_cgame::cin::LoopMode::Once,
            &paks,
            &mut renderer,
            &mut conn_state,
            &mut sub,
            &mut ui_runtime,
            &mut ui_fullscreen,
            &mut console,
            &mut audio,
            initial_now_i32,
        );
    }
    if let Some(addr) = config.initial_connect {
        console.exec_ui_command(&format!("connect {addr}"));
    }
    if let Some(command) = config.console_cmd {
        console.exec_ui_command(command);
        if let Some(runtime) = ui_runtime.as_mut() {
            sync_console_cvars_to_host(&console, &mut runtime.host);
        }
    }
    for host_cmd in console.drain_host_commands() {
        let mut bot_ctx = BotHostContext {
            roster: &bot_roster,
            arenas: &arena_roster,
            assets: &mut bot_assets,
            default_skill: config.bot_skill,
        };
        if apply_host_command(
            &host_cmd,
            &mut conn_state,
            &mut paks,
            &mut renderer,
            &mut map_world,
            &mut session,
            &mut bot_ctx,
            &mut sub,
            &mut ui_runtime,
            &mut ui_assets,
            &mut ui_fullscreen,
            &mut console,
            &mut audio,
            &mut video,
            config.bot_skill,
            initial_now_i32,
        ) {
            save_q3config_on_exit(config, &sub, &console);
            return Ok(());
        }
    }
    if console.take_quit() {
        save_q3config_on_exit(config, &sub, &console);
        return Ok(());
    }

    let startup_live = sync_live_cvars(&console, &mut renderer, &mut audio);
    video.apply_gamma(startup_live.gamma, &mut renderer);
    video.apply_swap_interval(startup_live.swap_interval);
    if let Some(runtime) = ui_runtime.as_mut() {
        if conn_state == ClientConnState::Active {
            discard_ui_sounds(runtime);
        } else {
            drain_ui_sounds(runtime, &mut audio, &paks);
        }
    }

    let mouse = {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let enabled = config.frames.is_none() && {
            // SAFETY: SDL relative mouse mode toggle, valid before event loop.
            if unsafe { SDL_SetRelativeMouseMode(1) } == 0 {
                true
            } else {
                eprintln!("ioquake3-rs: relative mouse mode unavailable; keyboard-only controls");
                false
            }
        };
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let enabled = false;
        MouseGuard { enabled }
    };
    let mut gamepad = SdlGamepadHost::init(console.cvar_int("in_joystickNo"));
    sync_gamepad_cvar_name(&gamepad, &mut console);
    if let Some(name) = gamepad.controller_name() {
        console.print(&format!("Gamepad detected: {name}\n"));
    }

    let mut prev_ticks = 0_u32;
    let mut touch = TouchController::new();
    let mut frame_pacer = FramePacer::default();
    let mut event = SdlEvent::default();
    let mut frame = 0_u32;
    let mut fps = 60.0_f32;
    let mut perf_metrics = PerfOverlayMetrics::default();
    let mut swallow_text_input = false;
    let mut swallow_chat_char: Option<u8> = None;
    let mut ui_was_focused = false;

    loop {
        let frame_start = std::time::Instant::now();
        let mut weapon_select_triggered = false;
        let mut mouse1_pressed_this_frame = false;
        // SAFETY: event is a valid writable SDL_Event-sized buffer.
        while unsafe { SDL_PollEvent(&raw mut event) } != 0 {
            if event.kind == SDL_QUIT {
                save_q3config_on_exit(config, &sub, &console);
                return Ok(());
            }
            match event.kind {
                SDL_WINDOWEVENT => {
                    let sub_event = event.data_u8(12);
                    if sub_event == SDL_WINDOWEVENT_FOCUS_GAINED
                        && let Some(runtime) = ui_runtime.as_mut()
                    {
                        sync_system_clipboard_to_ui_host(&mut runtime.host);
                    }
                    if sub_event == SDL_WINDOWEVENT_SIZE_CHANGED
                        || sub_event == SDL_WINDOWEVENT_RESIZED
                    {
                        let (new_w, new_h) = video
                            .query_drawable_size()
                            .unwrap_or((event.data_i32(16), event.data_i32(20)));
                        if new_w > 0 && new_h > 0 {
                            video.drawable_width = new_w;
                            video.drawable_height = new_h;
                            if video.render_size_policy == RenderSizePolicy::FollowDrawable
                                && (new_w != video.width || new_h != video.height)
                            {
                                sync_video_size_to_subsystems(
                                    new_w,
                                    new_h,
                                    video.fullscreen,
                                    &mut video,
                                    &mut renderer,
                                    &mut sub.gl_config,
                                    &mut ui_runtime,
                                    &mut ui_assets,
                                    &mut ui_fullscreen,
                                    conn_state,
                                    &paks,
                                    &mut console,
                                );
                            }
                        }
                    }
                }
                SDL_KEYDOWN | SDL_KEYUP => {
                    let down = event.kind == SDL_KEYDOWN;
                    let scancode = event.data_i32(16);
                    let sym = event.data_i32(20);
                    let mods = event.data_u16(24);
                    let shift = mods & 0x0003 != 0;
                    let ctrl = mods & 0x00C0 != 0;
                    if down && (sym == 96 || sym == 126 || scancode == 53 || (sym == 27 && shift)) {
                        console.toggle();
                        if console.is_open() {
                            sub.chat_prompt.cancel();
                        }
                        swallow_text_input = true;
                        continue;
                    }
                    if down
                        && event.data_u8(13) == 0
                        && !console.is_open()
                        && sub.active_cinematic.is_some()
                        && !(224..=231).contains(&scancode)
                    {
                        let skip_ms = i32::try_from(
                            // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                            unsafe { SDL_GetTicks() } & 0x7fff_ffff,
                        )
                        .unwrap_or(0);
                        stop_cinematic_and_advance(
                            &paks,
                            &mut renderer,
                            &mut sub,
                            &mut ui_runtime,
                            &mut ui_fullscreen,
                            &mut console,
                            &mut audio,
                            skip_ms,
                        );
                        swallow_text_input = true;
                        continue;
                    }
                    if down && (sym == Q3_KEY_ESCAPE || sym == SDLK_AC_BACK) {
                        if !console.is_open() && sub.chat_prompt.is_active() {
                            sub.chat_prompt.cancel();
                            swallow_chat_char = None;
                            continue;
                        }
                        dispatch_escape_menu_action(
                            &mut conn_state,
                            &mut sub,
                            &mut ui_runtime,
                            &mut ui_fullscreen,
                            &mut video,
                            &mut audio,
                            &paks,
                            &mut console,
                        );
                        continue;
                    }
                    if console.is_open() {
                        if down && is_clipboard_paste_shortcut(sym, mods) {
                            if let Some(text) = crate::clipboard::get_clipboard_text() {
                                console.paste_text(&text);
                            }
                            continue;
                        }
                        if down && is_clipboard_copy_shortcut(sym, mods) {
                            let line = console.input_line();
                            if !line.is_empty() {
                                let _ = crate::clipboard::set_clipboard_text(line);
                            }
                            continue;
                        }
                        if down && let Some(key) = console_key_from_sym(sym) {
                            console.handle_key_with_context(
                                key,
                                ctrl,
                                shift,
                                conn_state == ClientConnState::Active,
                            );
                            if let Some(runtime) = ui_runtime.as_mut() {
                                sync_host_cvars_to_console(&mut runtime.host, &mut console);
                                sync_console_cvars_to_host(&console, &mut runtime.host);
                            }
                        }
                        continue;
                    }
                    if sub.chat_prompt.is_active() {
                        if down && is_clipboard_paste_shortcut(sym, mods) {
                            if let Some(text) = crate::clipboard::get_clipboard_text() {
                                sub.chat_prompt.paste_text(&text);
                            }
                            continue;
                        }
                        if down && let Some(key) = console_key_from_sym(sym) {
                            match sub.chat_prompt.handle_key(key) {
                                ChatPromptAction::Submit(cmd) => {
                                    console.queue_host_command(&cmd);
                                    swallow_chat_char = None;
                                }
                                ChatPromptAction::Cancelled => {
                                    swallow_chat_char = None;
                                }
                                ChatPromptAction::Consumed => {}
                            }
                        }
                        continue;
                    }
                    if down
                        && conn_state == ClientConnState::Active
                        && let Some(slot) = crate::weapon_select::slot_for_sym(sym)
                        && !ui_fullscreen
                        && ui_runtime
                            .as_ref()
                            .is_none_or(|runtime| runtime.host.catcher & KEYCATCH_UI == 0)
                    {
                        if let Some(mp) = sub.mp_client.as_mut() {
                            if !mp.is_local_player_dead()
                                && let Ok(wp_id) = u8::try_from(slot + 1)
                            {
                                // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                                let switch_ms =
                                    i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff)
                                        .unwrap_or(0);
                                if mp.select_wp_id(wp_id, switch_ms) {
                                    weapon_select_triggered = true;
                                    if let Some(wslot) = WeaponSlot::from_wp_id(usize::from(wp_id))
                                    {
                                        session.selected_weapon = wslot.index();
                                    }
                                }
                                continue;
                            }
                        } else if !session.is_dead() {
                            // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                            let switch_ms =
                                i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff).unwrap_or(0);
                            if session.select_owned_weapon(slot, switch_ms) {
                                weapon_select_triggered = true;
                            }
                            continue;
                        }
                    }
                    let ui_catcher = ui_runtime
                        .as_ref()
                        .is_some_and(|runtime| runtime.host.catcher & KEYCATCH_UI != 0);
                    if ui_catcher {
                        if let Some(runtime) = ui_runtime.as_mut()
                            && let Some(key) = ClientKeyBinds::sdl_sym_to_q3_key(sym)
                                .or_else(|| q3_key_from_sym(sym))
                        {
                            sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                            if down && is_clipboard_paste_shortcut(sym, mods) {
                                sync_system_clipboard_to_ui_host(&mut runtime.host);
                                if shift {
                                    runtime.host.keys_down.insert(K_SHIFT);
                                }
                            }
                            if let Err(error) = runtime.key_event(key, i32::from(down)) {
                                eprintln!("ioquake3-rs: UI key event: {error}");
                            }
                            if down
                                && is_ctrl_v_shortcut(sym, mods)
                                && let Err(error) =
                                    runtime.key_event(UI_CTRL_V_CHAR | K_CHAR_FLAG, 1)
                            {
                                eprintln!("ioquake3-rs: UI clipboard paste char event: {error}");
                            }
                            drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
                            sync_host_cvars_to_console(&mut runtime.host, &mut console);
                            drain_ui_sounds(runtime, &mut audio, &paks);
                        }
                    } else if conn_state == ClientConnState::Active
                        && let Some(q3_key) = ClientKeyBinds::sdl_sym_to_q3_key(sym)
                    {
                        let edge = if down {
                            KeyEdge::Pressed
                        } else {
                            KeyEdge::Released
                        };
                        let outcome = sub.keybinds.handle_key_edge(q3_key, edge);
                        dispatch_ingame_keybind_outcome(
                            outcome,
                            sym,
                            &mut sub,
                            &mut console,
                            &mut swallow_text_input,
                            &mut swallow_chat_char,
                        );
                    }
                }
                SDL_TEXTINPUT => {
                    let text = event.text_bytes();
                    if swallow_text_input {
                        swallow_text_input = false;
                        if text == b"`" || text == b"~" {
                            continue;
                        }
                    }
                    if let Some(expected) = swallow_chat_char.take()
                        && text.len() == 1
                        && text[0].to_ascii_lowercase() == expected
                    {
                        continue;
                    }
                    if console.is_open() {
                        for &byte in text {
                            if (32..=126).contains(&byte) {
                                console.handle_char(char::from(byte));
                            }
                        }
                    } else if sub.chat_prompt.is_active() {
                        for &byte in text {
                            if (32..=126).contains(&byte) {
                                sub.chat_prompt.handle_char(char::from(byte));
                            }
                        }
                    }
                }
                SDL_MOUSEMOTION => {
                    if event.data_u32(12) == SDL_TOUCH_MOUSEID || console.is_open() {
                        continue;
                    }
                    let Some(runtime) = ui_runtime.as_mut() else {
                        continue;
                    };
                    if runtime.host.catcher & KEYCATCH_UI == 0 {
                        continue;
                    }
                    let rel_x = event.data_i32(28);
                    let rel_y = event.data_i32(32);
                    if rel_x != 0 || rel_y != 0 {
                        video.ui_cursor.move_delta_scaled(
                            rel_x,
                            rel_y,
                            video.drawable_width,
                            video.drawable_height,
                        );
                        if let Err(error) = video.ui_cursor.sync_to_vm(runtime) {
                            eprintln!("ioquake3-rs: UI mouse event: {error}");
                        }
                        drain_ui_sounds(runtime, &mut audio, &paks);
                    }
                }
                SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP => {
                    if event.data_u32(12) == SDL_TOUCH_MOUSEID || console.is_open() {
                        continue;
                    }
                    let down = event.kind == SDL_MOUSEBUTTONDOWN;
                    if down && !console.is_open() && sub.active_cinematic.is_some() {
                        let skip_ms = i32::try_from(
                            // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                            unsafe { SDL_GetTicks() } & 0x7fff_ffff,
                        )
                        .unwrap_or(0);
                        stop_cinematic_and_advance(
                            &paks,
                            &mut renderer,
                            &mut sub,
                            &mut ui_runtime,
                            &mut ui_fullscreen,
                            &mut console,
                            &mut audio,
                            skip_ms,
                        );
                        continue;
                    }
                    let ui_captured = ui_runtime
                        .as_ref()
                        .is_some_and(|runtime| runtime.host.catcher & KEYCATCH_UI != 0);
                    if !ui_captured {
                        if down && event.data_u8(16) == 1 {
                            mouse1_pressed_this_frame = true;
                        }
                        continue;
                    }
                    let Some(runtime) = ui_runtime.as_mut() else {
                        continue;
                    };
                    if down && !video.ui_cursor.is_inside_menu_area() {
                        continue;
                    }
                    if let Some(key) = q3_mouse_key(event.data_u8(16)) {
                        sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                        if let Err(error) = runtime.key_event(key, i32::from(down)) {
                            eprintln!("ioquake3-rs: UI mouse key: {error}");
                        }
                        drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
                        sync_host_cvars_to_console(&mut runtime.host, &mut console);
                        drain_ui_sounds(runtime, &mut audio, &paks);
                    }
                }
                SDL_MOUSEWHEEL => {
                    if event.data_u32(12) == SDL_TOUCH_MOUSEID {
                        continue;
                    }
                    let ui_captured = ui_runtime
                        .as_ref()
                        .is_some_and(|rt| rt.host.catcher & KEYCATCH_UI != 0);
                    let scroll_y = event.data_i32(20);
                    if ui_captured
                        && !console.is_open()
                        && let Some(runtime) = ui_runtime.as_mut()
                        && let Some(key) = ClientKeyBinds::sdl_mouse_wheel_to_q3_key(scroll_y)
                    {
                        sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                        let _ = runtime.key_event(key, 1);
                        let _ = runtime.key_event(key, 0);
                        drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
                        sync_host_cvars_to_console(&mut runtime.host, &mut console);
                        drain_ui_sounds(runtime, &mut audio, &paks);
                    } else if !console.is_open()
                        && !sub.chat_prompt.is_active()
                        && !ui_captured
                        && conn_state == ClientConnState::Active
                    {
                        if let Some(mp) = sub.mp_client.as_mut() {
                            if !mp.is_local_player_dead() && scroll_y != 0 {
                                // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                                let switch_ms =
                                    i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff)
                                        .unwrap_or(0);
                                let dir = if scroll_y > 0 {
                                    MpWeaponCycleDir::Next
                                } else {
                                    MpWeaponCycleDir::Prev
                                };
                                let wp = mp.cycle_owned_wp_id(dir, switch_ms);
                                if let Some(wslot) = WeaponSlot::from_wp_id(usize::from(wp)) {
                                    session.selected_weapon = wslot.index();
                                }
                                weapon_select_triggered = true;
                            }
                        } else if !session.is_dead() {
                            let next_slot = match scroll_y.cmp(&0) {
                                std::cmp::Ordering::Greater => Some(cycle_owned_weapon(
                                    &session.weapons,
                                    session.selected_weapon,
                                    WeaponScrollDir::Next,
                                )),
                                std::cmp::Ordering::Less => Some(cycle_owned_weapon(
                                    &session.weapons,
                                    session.selected_weapon,
                                    WeaponScrollDir::Prev,
                                )),
                                std::cmp::Ordering::Equal => None,
                            };
                            if let Some(slot) = next_slot {
                                // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
                                let switch_ms =
                                    i32::try_from(unsafe { SDL_GetTicks() } & 0x7fff_ffff)
                                        .unwrap_or(0);
                                if session.select_owned_weapon(slot, switch_ms) {
                                    weapon_select_triggered = true;
                                }
                            }
                        }
                    }
                }
                SDL_CONTROLLERDEVICEADDED => {
                    let which = event.data_i32(8);
                    if let Some(name) = gamepad.handle_device_added(which) {
                        console.print(&format!("Gamepad connected: {name}\n"));
                    }
                    sync_gamepad_cvar_name(&gamepad, &mut console);
                }
                SDL_CONTROLLERDEVICEREMOVED => {
                    if gamepad.handle_device_removed(console.cvar_int("in_joystickNo")) {
                        console.print("Gamepad disconnected.\n");
                    }
                    sync_gamepad_cvar_name(&gamepad, &mut console);
                }
                SDL_FINGERDOWN | SDL_FINGERUP | SDL_FINGERMOTION => {
                    let tf = event.as_touch_finger_event();
                    if console.is_open() {
                        if event.kind == SDL_FINGERDOWN {
                            if CONSOLE_CLOSE_RECT.contains(tf.x, tf.y)
                                || touch.button_rect(TouchButton::Console).contains(tf.x, tf.y)
                            {
                                console.toggle();
                            } else {
                                #[cfg(any(target_os = "android", target_os = "ios"))]
                                {
                                    // Re-open the soft keyboard if the user dismissed it while
                                    // the console is still open.
                                    // SAFETY: SDL video is initialized.
                                    unsafe { SDL_StartTextInput() };
                                    mobile_text_input_active = true;
                                }
                            }
                        }
                        continue;
                    }
                    let ui_captured = ui_runtime
                        .as_ref()
                        .is_some_and(|rt| rt.host.catcher & KEYCATCH_UI != 0);
                    let touch_mode = if ui_captured
                        || sub.active_cinematic.is_some()
                        || conn_state != ClientConnState::Active
                    {
                        TouchInputMode::MenuUi
                    } else {
                        TouchInputMode::Gameplay
                    };
                    let ui_ev = match event.kind {
                        SDL_FINGERDOWN => {
                            touch.on_finger_down(tf.finger_id, tf.x, tf.y, touch_mode)
                        }
                        SDL_FINGERMOTION => touch.on_finger_motion(tf.finger_id, tf.x, tf.y),
                        _ => touch.on_finger_up(tf.finger_id, tf.x, tf.y),
                    };
                    if let Some(ev) = ui_ev {
                        dispatch_touch_ui_event(
                            ev,
                            &paks,
                            &mut renderer,
                            &mut sub,
                            &mut ui_runtime,
                            &mut ui_fullscreen,
                            &mut video,
                            &mut console,
                            &mut audio,
                        );
                    }
                }
                _ => {}
            }
        }

        // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
        let now = unsafe { SDL_GetTicks() };
        let raw_dt = if prev_ticks == 0 {
            0.016_f32
        } else {
            ticks_to_seconds(now.wrapping_sub(prev_ticks))
        };
        let dt = raw_dt.min(0.1_f32);
        let audio_dt = raw_dt.min(0.25_f32);
        let frame_dt_ms = if prev_ticks == 0 {
            0
        } else {
            i32::try_from(now.wrapping_sub(prev_ticks).min(200)).unwrap_or(0)
        };
        prev_ticks = now;
        console.update(now, dt * 1000.0_f32);
        let console_scale = console.cvar_float("con_scale").clamp(1.0, 4.0);
        let columns = console_columns(video.width, console_scale);
        if console.columns() != columns {
            console.set_columns(columns);
        }
        let now_i32 = i32::try_from(now & 0x7fff_ffff).unwrap_or(0);
        if weapon_select_triggered {
            session.weapon_select_time_ms = now_i32.max(1);
            session.pickup_time_ms = 0;
        }

        // 1. Drain UI commands queued by SDL input events BEFORE `UI_REFRESH`
        // (matching `Cbuf_Execute` before `SCR_UpdateScreen` in authentic ioq3 so
        // `globalservers` sets `numglobalservers = -1` before `ArenaServers_DoRefresh`,
        // and `vid_restart` always reads freshly written `r_mode`/`r_fullscreen`).
        if let Some(runtime) = ui_runtime.as_mut() {
            drain_ui_music_commands(runtime, &paks, &mut audio, &mut console);
            drain_ui_host_to_console(&mut runtime.host, &mut console);
        }
        for cmd in console.drain_host_commands() {
            let mut bot_ctx = BotHostContext {
                roster: &bot_roster,
                arenas: &arena_roster,
                assets: &mut bot_assets,
                default_skill: config.bot_skill,
            };
            if apply_host_command(
                &cmd,
                &mut conn_state,
                &mut paks,
                &mut renderer,
                &mut map_world,
                &mut session,
                &mut bot_ctx,
                &mut sub,
                &mut ui_runtime,
                &mut ui_assets,
                &mut ui_fullscreen,
                &mut console,
                &mut audio,
                &mut video,
                config.bot_skill,
                now_i32,
            ) {
                save_q3config_on_exit(config, &sub, &console);
                return Ok(());
            }
        }

        // 2. Pump non-blocking server browser UDP socket and async DNS completions
        // before `UI_REFRESH` so newly arrived master lists and ping replies are
        // visible to `ui.qvm` on this frame.
        {
            let browser_state =
                active_browser_state(&mut ui_runtime, &mut sub.fallback_browser_state);
            let _ = sub.server_browser.poll(browser_state, now_i32);
            for line in sub.oob_admin.poll(now_i32) {
                console.print(&line);
            }
        }

        let ui_t0 = std::time::Instant::now();
        let mut refresh_error = None;
        if let Some(runtime) = ui_runtime.as_mut() {
            let ui_active =
                (runtime.host.catcher & KEYCATCH_UI) != 0 || conn_state != ClientConnState::Active;
            if ui_active {
                sync_console_cvars_to_host(&console, &mut runtime.host);
                sync_ui_client_state_and_configstrings(
                    conn_state,
                    sub.mp_client.as_ref(),
                    sub.mp_target_display.as_deref(),
                    &sub.pak_downloader,
                    &console,
                    &mut runtime.host,
                );
                runtime.set_time_ms(now_i32);
                sync_keybinds_to_ui_host(&sub.keybinds, &mut runtime.host);
                let ui_focused_now =
                    (runtime.host.catcher & KEYCATCH_UI) != 0 && !console.is_open();
                if ui_focused_now && !ui_was_focused {
                    sync_system_clipboard_to_ui_host(&mut runtime.host);
                }
                ui_was_focused = ui_focused_now;
                match runtime.refresh(now_i32) {
                    Ok(_) => {
                        drain_ui_keybind_changes(&mut runtime.host, &mut sub.keybinds);
                        video.ui_cursor.observe_vm_draws(runtime);
                        drain_ui_sounds(runtime, &mut audio, &paks);
                        // Immediately transmit any `EXEC_NOW` ping / status probes queued
                        // during `UI_REFRESH`.
                        sub.server_browser
                            .flush_outbox(&mut runtime.host.server_browser);
                        ui_fullscreen = runtime.is_fullscreen().is_ok_and(|value| value != 0);
                        drain_ui_music_commands(runtime, &paks, &mut audio, &mut console);
                        drain_ui_host_to_console(&mut runtime.host, &mut console);
                        sync_console_cvars_to_host(&console, &mut runtime.host);
                    }
                    Err(error) => {
                        refresh_error = Some(error);
                    }
                }
            } else {
                ui_was_focused = false;
                ui_fullscreen = false;
            }
        }
        let ui_ms = ui_t0.elapsed().as_secs_f32() * 1000.0;
        if ui_runtime.is_none() {
            ui_was_focused = false;
        }
        if let Some(error) = refresh_error {
            eprintln!("ioquake3-rs: UI refresh: {error}");
            ui_runtime = None;
            ui_fullscreen = false;
            if conn_state != ClientConnState::Active {
                conn_state = ClientConnState::Active;
                start_map_music(&map_world.entity_string, &paks, &mut audio, &mut console);
            }
        }

        for cmd in console.drain_host_commands() {
            let mut bot_ctx = BotHostContext {
                roster: &bot_roster,
                arenas: &arena_roster,
                assets: &mut bot_assets,
                default_skill: config.bot_skill,
            };
            if apply_host_command(
                &cmd,
                &mut conn_state,
                &mut paks,
                &mut renderer,
                &mut map_world,
                &mut session,
                &mut bot_ctx,
                &mut sub,
                &mut ui_runtime,
                &mut ui_assets,
                &mut ui_fullscreen,
                &mut console,
                &mut audio,
                &mut video,
                config.bot_skill,
                now_i32,
            ) {
                save_q3config_on_exit(config, &sub, &console);
                return Ok(());
            }
        }
        {
            let browser_state =
                active_browser_state(&mut ui_runtime, &mut sub.fallback_browser_state);
            sub.server_browser.flush_outbox(browser_state);
        }
        let want_presentation = WindowPresentation::from_cvars(
            console.cvar_int("r_fullscreen"),
            console.cvar_int("r_noborder"),
            video.applied_r_mode,
        );
        if want_presentation != video.presentation {
            if !want_presentation.is_fullscreen() && !video.presentation.is_fullscreen() {
                // Toggle window border live via SDL_SetWindowBordered without full vid_restart.
                // SAFETY: `video.window_ptr` is a live SDL window; `0`/`1` are valid `SDL_bool` values.
                unsafe {
                    SDL_SetWindowBordered(
                        video.window_ptr,
                        c_int::from(want_presentation.is_bordered_window()),
                    );
                }
                video.presentation = want_presentation;
            } else {
                apply_vid_restart(
                    &mut video,
                    &mut sub,
                    conn_state,
                    &mut paks,
                    &mut renderer,
                    &map_world,
                    &mut ui_runtime,
                    &mut ui_assets,
                    &mut ui_fullscreen,
                    &mut console,
                    &mut audio,
                );
            }
        }
        let live_cvars = sync_live_cvars(&console, &mut renderer, &mut audio);
        video.apply_gamma(live_cvars.gamma, &mut renderer);
        video.apply_swap_interval(live_cvars.swap_interval);
        session
            .weapons
            .set_marks_mode(WallMarksMode::from_cvar(console.cvar_int("cg_marks")));
        session.weapons.set_tracer_config(live_cvars.tracer_config);

        // Enforce real ioq3 `cl_scrn.c` invariant: while CA_DISCONNECTED, never drop into a map
        // if ESC popped `UIMENU_MAIN`; immediately re-open `UIMENU_MAIN`.
        let fs_state = UiFullscreenState::from_vm_flag(i32::from(ui_fullscreen));
        let catcher_state = ui_runtime.as_ref().map_or(UiCatcherState::Inactive, |rt| {
            UiCatcherState::from_bits(rt.host.catcher)
        });
        if conn_state.reconcile_menu(fs_state, catcher_state) == MenuReconcile::ForceMainMenu
            && let Some(runtime) = ui_runtime.as_mut()
        {
            let _ = runtime.set_active_menu(UIMENU_MAIN);
            runtime.set_time_ms(now_i32);
            let _ = runtime.refresh(now_i32);
            video.ui_cursor.observe_vm_draws(runtime);
            drain_ui_sounds(runtime, &mut audio, &paks);
            ui_fullscreen = runtime.is_fullscreen().is_ok_and(|value| value != 0);
            drain_ui_music_commands(runtime, &paks, &mut audio, &mut console);
        }

        if console.should_quit() {
            save_q3config_on_exit(config, &sub, &console);
            return Ok(());
        }
        if dt > 0.0_f32 {
            fps = fps * 0.9_f32 + (1.0_f32 / dt) * 0.1_f32;
        }

        // Tick the embedded listen server BEFORE polling our own multiplayer client
        // (`Com_Frame`: `SV_Frame` -> `CL_Frame`) so loopback and LAN clients receive
        // fresh snapshots with zero extra frame latency.
        let sv_t0 = std::time::Instant::now();
        if let Some(listen) = sub.listen_server.as_mut() {
            listen.sync_from_client(&console, session.score);
            let listen_dt_ms = f32_to_i32_round(dt * 1000.0_f32).clamp(0, 100);
            if let Err(err) = listen.poll_and_step(now_i32, listen_dt_ms) {
                console.print(&format!("^3Listen server error: {err}\n"));
            }
        }

        // Always pump incoming live multiplayer UDP packets and active pak downloads BEFORE
        // generating this frame's UserCmd (matching authentic Q3A `Com_EventLoop` -> `CL_SetCGameTime`
        // -> `CL_CreateNewCommands`) so `cl.serverTime` and incoming snapshots are fresh first.
        if sub.mp_client.is_some() || sub.pak_downloader.is_busy() {
            step_multiplayer_network(
                &mut conn_state,
                &mut paks,
                &mut renderer,
                &mut map_world,
                &mut session,
                &mut sub,
                &mut ui_runtime,
                &mut ui_fullscreen,
                &mut console,
                &mut audio,
                video.width,
                video.height,
                now_i32,
            );
        }
        let sv_ms = sv_t0.elapsed().as_secs_f32() * 1000.0;
        let game_t0 = std::time::Instant::now();

        let mut numkeys = 0_i32;
        // SAFETY: SDL returns a static keyboard-state array of numkeys bytes.
        let keys_ptr = unsafe { SDL_GetKeyboardState(&raw mut numkeys) };
        let keys: &[u8] = if keys_ptr.is_null() {
            &[]
        } else {
            // SAFETY: pointer is valid for numkeys bytes while SDL is initialized.
            unsafe { std::slice::from_raw_parts(keys_ptr, usize::try_from(numkeys).unwrap_or(512)) }
        };
        if sub.gamepad_rescan == GamepadRescan::Requested {
            sub.gamepad_rescan = GamepadRescan::Idle;
            if let Some(name) = gamepad.rescan(console.cvar_int("in_joystickNo")) {
                console.print(&format!("Gamepad active: {name}\n"));
            }
            sync_gamepad_cvar_name(&gamepad, &mut console);
        }
        let gp = gamepad.poll(&live_cvars.gamepad, dt);
        let touch_out = touch.take_frame_output();
        if touch_out.console_pressed() {
            console.toggle();
            if console.is_open() {
                sub.chat_prompt.cancel();
            }
        }
        if (gp.menu_pressed() || touch_out.menu_pressed())
            && !console.is_open()
            && !sub.chat_prompt.is_active()
        {
            if sub.active_cinematic.is_some() {
                stop_cinematic_and_advance(
                    &paks,
                    &mut renderer,
                    &mut sub,
                    &mut ui_runtime,
                    &mut ui_fullscreen,
                    &mut console,
                    &mut audio,
                    now_i32,
                );
            } else {
                dispatch_escape_menu_action(
                    &mut conn_state,
                    &mut sub,
                    &mut ui_runtime,
                    &mut ui_fullscreen,
                    &mut video,
                    &mut audio,
                    &paks,
                    &mut console,
                );
            }
        }

        let console_open = console.is_open();
        let ui_captures_input = ui_runtime
            .as_ref()
            .is_some_and(|runtime| runtime.host.catcher & KEYCATCH_UI != 0);
        let input_captured = console_open
            || sub.chat_prompt.is_active()
            || ui_captures_input
            || conn_state != ClientConnState::Active;
        if input_captured {
            sub.keybinds.release_all_actions();
            sub.gamepad_zoom = MpZoomState::Normal;
            touch.clear_gameplay_touches();
        } else {
            sub.gamepad_zoom = if gp.zoom_held() {
                MpZoomState::Zoomed
            } else {
                MpZoomState::Normal
            };
            let weapon_cycle = if touch_out.next_weapon_pressed() {
                GamepadWeaponCycle::Next
            } else {
                gp.weapon_cycle
            };
            if apply_gamepad_weapon_cycle(weapon_cycle, &mut session, &mut sub, now_i32) {
                session.weapon_select_time_ms = now_i32.max(1);
                session.pickup_time_ms = 0;
            }
        }
        let game_key = |scancode: usize| !input_captured && key_down(keys, scancode);
        let input_capture = if input_captured {
            InputCapture::Captured
        } else {
            InputCapture::Gameplay
        };
        let scores_trigger = if !input_captured && gp.scoreboard_held() {
            ScoreboardTrigger::Held
        } else {
            scores_trigger_state(input_capture, keys, &sub.keybinds)
        };
        if session.scoreboard.update(scores_trigger, now_i32)
            && let Some(mp) = sub.mp_client.as_mut()
        {
            mp.send_reliable_command("score");
        }

        let mp_is_dead = sub
            .mp_client
            .as_ref()
            .is_some_and(MpWorldClient::is_local_player_dead);
        let mut dx = 0_i32;
        let mut dy = 0_i32;
        if mouse.enabled && live_cvars.in_mouse {
            // Always drain SDL relative mouse state so closing console/menus never injects
            // an accumulated jump into the first gameplay frame.
            // SAFETY: both pointers are valid writable ints.
            let _ = unsafe { SDL_GetRelativeMouseState(&raw mut dx, &raw mut dy) };
        }
        if mouse.enabled && live_cvars.in_mouse && !input_captured {
            if let Some(mp) = sub.mp_client.as_mut() {
                if !mp_is_dead {
                    mp.apply_mouse_look(
                        dx,
                        dy,
                        live_cvars.sensitivity,
                        live_cvars.m_yaw,
                        live_cvars.m_pitch,
                        if live_cvars.freelook == FreelookMode::Enabled {
                            MpFreelook::Enabled
                        } else {
                            MpFreelook::Disabled
                        },
                    );
                }
            } else if !session.is_dead() {
                let (next_yaw, next_pitch) = apply_mouse_look(
                    session.yaw,
                    session.pitch,
                    dx,
                    dy,
                    live_cvars.sensitivity,
                    live_cvars.m_yaw,
                    live_cvars.m_pitch,
                    live_cvars.freelook,
                );
                session.yaw = next_yaw;
                session.pitch = next_pitch;
            }
        }
        if !input_captured {
            apply_gamepad_look(&gp, &mut session, &mut sub, live_cvars.freelook);
            apply_touch_look(
                &touch_out,
                live_cvars.sensitivity,
                &mut session,
                &mut sub,
                live_cvars.freelook,
            );
        }
        let mut mouse_x = 0_i32;
        let mut mouse_y = 0_i32;
        // SAFETY: pointers are valid writable ints while SDL is initialized.
        let mouse_buttons = unsafe { SDL_GetMouseState(&raw mut mouse_x, &raw mut mouse_y) };
        let keybind_attack =
            !input_captured && sub.keybinds.held_actions().is_active(HeldAction::Attack);
        let keybind_use_holdable = !input_captured
            && sub
                .keybinds
                .held_actions()
                .is_active(HeldAction::UseHoldable);
        let gamepad_fire_held = !input_captured && (gp.fire_held() || touch_out.fire_held());
        let gamepad_jump_held = !input_captured && (gp.jump_held() || touch_out.jump_held());
        let manual_fire_held = game_key(SDL_SCANCODE_F)
            || (!input_captured && (mouse_buttons & 1 != 0 || mouse1_pressed_this_frame))
            || keybind_attack
            || gamepad_fire_held;
        let firing =
            (!input_captured && config.auto_fire == AutoFireMode::Enabled) || manual_fire_held;
        let touch_dead_tap = (session.is_dead() || mp_is_dead)
            && !input_captured
            && touch_out.gameplay_tap_pressed();
        let respawn_input = if manual_fire_held
            || game_key(SDL_SCANCODE_SPACE)
            || gamepad_jump_held
            || touch_dead_tap
        {
            RespawnInput::Pressed
        } else {
            RespawnInput::Released
        };

        // Clear per-frame transient looping sounds (`CG_DrawActiveFrame` -> `S_ClearLoopingSounds`).
        audio.clear_looping_sounds();
        if let Some(mp) = sub.mp_client.as_mut() {
            if mp.state() == NetSessionState::Active && !sub.pak_downloader.is_busy() {
                let mp_weapon = mp.selected_wp_id();
                // Authentic Q3A `g_active.c`: while `PM_DEAD`, pressing fire (`BUTTON_ATTACK`)
                // or holdable (`BUTTON_USE_HOLDABLE`) respawns the player. Also map Space/touch tap
                // while dead to `BUTTON_ATTACK` so LMB, Space, and screen taps respawn reliably.
                let mp_firing = firing
                    || (mp_is_dead
                        && (game_key(SDL_SCANCODE_SPACE) || gamepad_jump_held || touch_dead_tap));
                let extra_buttons = if input_captured { BUTTON_TALK } else { 0 }
                    | if keybind_use_holdable {
                        BUTTON_USE_HOLDABLE
                    } else {
                        0
                    };
                let mut cmd = build_mp_usercmd(
                    &MovementInput {
                        server_time: 0,
                        pitch: 0.0,
                        yaw: 0.0,
                        firing: mp_firing,
                        input_captured,
                        run_mode: RunMode::from_cvar_int(console.cvar_int("cl_run")),
                        keys,
                        keybinds: &sub.keybinds,
                    },
                    mp_weapon,
                    extra_buttons,
                );
                merge_into_usercmd(
                    &mut cmd,
                    &gp,
                    if input_captured {
                        GamepadInputMode::Captured
                    } else {
                        GamepadInputMode::Gameplay
                    },
                );
                if !input_captured {
                    merge_touch_into_usercmd(&mut cmd, &touch_out);
                }
                cmd.angles = mp.viewangles_shorts();
                sub.last_usercmd = mp.push_local_usercmd(cmd, now_i32);
            }
            mp.flush_outgoing_packet(now_i32);
            if let Some(listen) = sub.listen_server.as_mut() {
                let _ = listen.poll_and_step(now_i32, 0);
            }
            update_mp_weapon_loop(
                mp,
                MpWeaponLoopInput {
                    is_dead: mp_is_dead,
                    firing,
                    auto_fire: config.auto_fire,
                    downloading: sub.pak_downloader.is_busy(),
                },
                &mut audio,
            );
        } else if conn_state == ClientConnState::Active && sub.demo_player.is_none() {
            let force_respawn_secs = console.cvar_int("g_forcerespawn");
            let current_gametype = console.cvar_int("g_gametype");
            if !session.is_dead() && session.pm.ps.stats[STAT_HEALTH] <= 0 {
                enter_player_death(
                    &mut session,
                    &mut audio,
                    &paks,
                    now_i32,
                    respawn_input,
                    force_respawn_secs,
                );
            }
            if session.is_dead() {
                match session.death_state.evaluate_respawn(
                    now_i32,
                    respawn_input,
                    force_respawn_secs,
                ) {
                    RespawnDecision::StayDead => {
                        session.center_print = Some(session.death_state.hud_hint(now_i32));
                        session.center_print_until_ms = now_i32.saturating_add(250);
                    }
                    RespawnDecision::ManualRespawn | RespawnDecision::AutoRespawn => {
                        respawn_player_in_place(
                            &mut session,
                            &map_world,
                            current_gametype,
                            now_i32,
                        );
                    }
                }
            }

            session.step_timers(now_i32);

            let player_dead = session.is_dead();
            let mut command = build_movement_usercmd(&MovementInput {
                server_time: now_i32,
                pitch: session.pitch,
                yaw: session.yaw,
                firing: firing && !player_dead,
                input_captured: input_captured || player_dead,
                run_mode: RunMode::from_cvar_int(console.cvar_int("cl_run")),
                keys,
                keybinds: &sub.keybinds,
            });
            merge_into_usercmd(
                &mut command,
                &gp,
                if input_captured || player_dead {
                    GamepadInputMode::Captured
                } else {
                    GamepadInputMode::Gameplay
                },
            );
            if !input_captured && !player_dead {
                merge_touch_into_usercmd(&mut command, &touch_out);
            }
            session.pm.ps.pm_type = if player_dead {
                PM_DEAD
            } else if session.noclip.is_enabled() {
                PM_NOCLIP
            } else {
                PM_NORMAL
            };
            expire_player_powerups(&mut session.pm.ps, now_i32);
            session.pm.ps.speed = if has_active_powerup(&session.pm.ps, PW_HASTE, now_i32) {
                f32_to_i32_round(int_to_f32(PLAYER_BASE_SPEED) * 1.3_f32)
            } else {
                PLAYER_BASE_SPEED
            };
            session.pm.cmd = command;
            pmove(
                &mut session.pm,
                &mut ClientPmoveHost {
                    map: map_world.collider.map(),
                },
            );

            // Real map triggers: jump pads (`trigger_push`), teleporters (`trigger_teleport`),
            // hurt volumes (`trigger_hurt`), and timed item pickups/respawns.
            map_world.world_sim.set_gametype(current_gametype);
            let trig = map_world
                .world_sim
                .step_player_triggers(&mut session.pm.ps, now_i32);
            if trig.jumppad_triggered.is_some() {
                audio.play_jumppad(session.pm.ps.origin);
            }
            let player_model = console.cvar_string("model");
            let footsteps_mode = FootstepAudioMode::from_cvar_int(console.cvar_int("cg_footsteps"));
            let _ = dispatch_offline_player_events(
                &mut session,
                &player_model,
                footsteps_mode,
                &paks,
                &mut audio,
            );
            if let Some(dest_yaw) = trig.teleported {
                session.yaw = dest_yaw;
                session.pitch = 0.0_f32;
                session.view_state.seed_player_state(&session.pm.ps);
                audio.play_teleport(session.pm.ps.origin);
            }
            if trig.hurt_damage > 0 && !session.god_mode {
                session.damage_flash_alpha = (session.damage_flash_alpha + 0.75_f32).min(1.0_f32);
                if session.pm.ps.stats[STAT_HEALTH] > 0
                    && let Some(hurt_snd) = trig.hurt_sound
                {
                    audio.play_sound_path(&paks, hurt_snd);
                }
            }
            for picked in &trig.picked_up {
                apply_item_pickup_to_session(picked, &mut session, live_cvars.autoswitch, now_i32);
                if picked.pickup_sound.is_empty() {
                    audio.play_pickup(picked.classname);
                } else {
                    audio.play_sound_path(&paks, picked.pickup_sound);
                }
            }
            for respawn_snd in &trig.respawn_sounds {
                if !respawn_snd.is_empty() {
                    audio.play_sound_path(&paks, respawn_snd);
                }
            }

            // Authentic Q3A powerup wearoff countdown warning (`sound/items/wearoff.wav` at
            // 5s, 4s, 3s, 2s, 1s remaining) and `PW_REGEN` health regeneration tick.
            if check_powerup_wearoff_warning(
                &session.pm.ps.powerups,
                session.last_powerup_check_ms,
                now_i32,
            ) {
                audio.play_powerup_wearoff();
            }
            session.last_powerup_check_ms = now_i32;

            let dt_ms = f32_to_i32_round(dt * 1000.0_f32).max(0);
            if tick_player_regen(
                &mut session.pm.ps,
                &mut session.regen_residual_ms,
                dt_ms,
                now_i32,
            ) {
                audio.play_regen_tick();
            }

            session.player = [
                session.pm.ps.origin[0],
                session.pm.ps.origin[1],
                session.pm.ps.origin[2] - 24.0_f32,
            ];
            let (forward, right, up) = angle_vectors(&[session.pitch, session.yaw, session.roll]);
            let step_view_axis = [forward, [-right[0], -right[1], -right[2]], up];
            session
                .view_state
                .transition_player_state(now_i32, &session.pm.ps, &step_view_axis);
            let offline_view =
                compute_offline_first_person_view(&mut session, &live_cvars.view_config, now_i32);
            session.eye_height = offline_view.origin[2] - session.player[2];
            let eye = offline_view.origin;

            // Authentic Q3A continuous weapon loops (`CG_AddPlayerWeapon`):
            // Gauntlet (`fstrun.wav` while firing), Lightning Gun (`lg_hum.wav` while firing /
            // `fsthum.wav` while ready), Railgun (`rg_hum.wav`), BFG (`bfg_hum.wav`).
            let can_fire_weapon = !session.is_dead()
                && session.pm.ps.stats[STAT_HEALTH] > 0
                && (config.auto_fire == AutoFireMode::Enabled
                    || (session.pm.ps.pm_flags & PMF_RESPAWNED) == 0);
            let selected_has_ammo =
                WeaponSlot::from_index(session.selected_weapon).is_some_and(|slot| {
                    slot.has_infinite_ammo() || session.weapons.ammo_for_slot(slot.index()) > 0
                });
            let weapon_loop_activity = if firing && can_fire_weapon && selected_has_ammo {
                WeaponLoopActivity::Firing
            } else {
                WeaponLoopActivity::Ready
            };
            if !session.is_dead() && session.pm.ps.stats[STAT_HEALTH] > 0 {
                audio.update_weapon_loop(session.selected_weapon, weapon_loop_activity, eye);
            } else {
                audio.reset_weapon_trigger_state();
            }

            // Authentic Q3A BSP `target_speaker` ambient audio (`CG_EntityEffects` + `CG_Speaker`):
            // submit active `LOOPED_ON` 3D/global looping speakers and trigger periodic speakers.
            if sub.mp_client.is_none() && sub.demo_player.is_none() {
                sub.map_speakers.submit_frame(&mut audio, eye, now_i32);
            }

            // Real 9-weapon firing (hitscan beams/pellets + ballistic projectiles + wall decals),
            // honoring `g_quadfactor` (`PW_QUAD`) damage boost and `PW_HASTE` 1.3x fire rate.
            let quad_active = has_active_powerup(&session.pm.ps, PW_QUAD, now_i32);
            let quad_factor =
                quad_damage_factor(&session.pm.ps, now_i32, console.cvar_float("g_quadfactor"));
            let haste_active = has_active_powerup(&session.pm.ps, PW_HASTE, now_i32);
            if firing
                && can_fire_weapon
                && let Some(fire_ev) = session.weapons.try_fire_with_modifiers(
                    session.selected_weapon,
                    eye,
                    forward,
                    right,
                    up,
                    now_i32,
                    map_world.collider.map(),
                    &renderer,
                    WeaponFireModifiers {
                        damage_scale: quad_factor,
                        haste_active,
                    },
                )
            {
                session.weapon_anim.record_fire(fire_ev.slot, now_i32);
                // Gauntlet `fstatck.wav` plays ONLY on actual melee hit (never stacked on air swings);
                // all other weapons play their authentic `flashSound` here (LG only on initial press)
                // plus `sound/items/damage3.wav` whenever Quad Damage is active (`CG_FireWeapon`).
                if fire_ev.slot != WeaponSlot::Gauntlet {
                    audio.play_weapon_fire(fire_ev.slot.index());
                    if quad_active {
                        audio.play_quad_fire();
                    }
                }
                sync_weapons_to_player_state(
                    &session.weapons,
                    session.selected_weapon,
                    &mut session.pm.ps,
                );
                if !fire_ev.hit_positions.is_empty() {
                    session.hit_confirm_alpha = 0.75_f32;
                }
                let mut hit_any_bot = false;
                if let Some((base_dmg, range)) = hitscan_damage_and_range(fire_ev.slot) {
                    let hitscan_mod = weapon_slot_hitscan_mod(fire_ev.slot);
                    let dmg = scale_quad_damage(base_dmg, quad_factor);
                    if fire_ev.hit_positions.is_empty() {
                        let ray_end = vector_ma(&eye, range, &forward);
                        if let Some(hit) =
                            session.bots.apply_hitscan_ray(eye, ray_end, dmg, now_i32)
                        {
                            hit_any_bot = true;
                            record_bot_hit(
                                &hit,
                                hitscan_mod,
                                &mut session,
                                &mut audio,
                                &paks,
                                &mut console,
                                now_i32,
                            );
                        }
                    } else {
                        for &hit_end in &fire_ev.hit_positions {
                            if let Some(hit) =
                                session.bots.apply_hitscan_ray(eye, hit_end, dmg, now_i32)
                            {
                                hit_any_bot = true;
                                record_bot_hit(
                                    &hit,
                                    hitscan_mod,
                                    &mut session,
                                    &mut audio,
                                    &paks,
                                    &mut console,
                                    now_i32,
                                );
                            }
                        }
                    }
                }
                if fire_ev.slot == WeaponSlot::Gauntlet && hit_any_bot {
                    audio.play_weapon_fire(WeaponSlot::Gauntlet.index());
                    if quad_active {
                        audio.play_quad_fire();
                    }
                }
            }

            let (player_mins, player_maxs) = current_player_bounds(&session.pm.ps);
            let bot_targets = session.bots.live_target_boxes();
            let weapon_step = session.weapons.step_with_targets(
                now_i32,
                session.pm.ps.origin,
                player_mins,
                player_maxs,
                &bot_targets,
                map_world.collider.map(),
                &renderer,
            );
            for (idx, proj) in session.weapons.active_projectiles().iter().enumerate() {
                if let Ok(ent_offset) = i32::try_from(idx) {
                    audio.add_projectile_loop(
                        PROJECTILE_LOOP_ENTITY_BASE.saturating_add(ent_offset),
                        proj.slot.index(),
                        proj.entity.current_origin,
                    );
                }
            }
            for exp in &weapon_step.explosions {
                audio.play_explosion_for_weapon(exp.slot.index(), exp.origin);
                if let Some(direct_bot_id) = exp.direct_hit_id
                    && exp.direct_damage > 0
                {
                    let impact_dir = [-exp.normal[0], -exp.normal[1], -exp.normal[2]];
                    if let Some(hit) = session.bots.apply_direct_damage(
                        direct_bot_id,
                        exp.direct_damage,
                        impact_dir,
                        now_i32,
                    ) {
                        record_bot_hit(
                            &hit,
                            weapon_slot_direct_mod(exp.slot),
                            &mut session,
                            &mut audio,
                            &paks,
                            &mut console,
                            now_i32,
                        );
                    }
                }
                if exp.splash_radius > 0.0 && exp.splash_damage > 0 {
                    let splash_mod = weapon_slot_splash_mod(exp.slot);
                    let bot_hits = session.bots.apply_splash_damage_excluding(
                        exp.origin,
                        exp.splash_radius,
                        exp.splash_damage,
                        exp.direct_hit_id,
                        map_world.collider.map(),
                        now_i32,
                    );
                    for hit in &bot_hits {
                        record_bot_hit(
                            hit,
                            splash_mod,
                            &mut session,
                            &mut audio,
                            &paks,
                            &mut console,
                            now_i32,
                        );
                    }
                }
            }
            for &bounce_pos in &weapon_step.bounce_positions {
                audio.play_grenade_bounce(bounce_pos);
            }
            if vector_length(&weapon_step.knockback_velocity) > 0.01_f32 {
                session.pm.ps.velocity[0] += weapon_step.knockback_velocity[0];
                session.pm.ps.velocity[1] += weapon_step.knockback_velocity[1];
                session.pm.ps.velocity[2] += weapon_step.knockback_velocity[2];
                if weapon_step.knockback_velocity[2] > 50.0_f32 {
                    session.pm.ps.ground_entity_num = ENTITYNUM_NONE;
                }
            }
            if weapon_step.self_damage > 0 && !session.god_mode && !session.is_dead() {
                if has_active_powerup(&session.pm.ps, PW_BATTLESUIT, now_i32) {
                    // Authentic `G_Damage`: Battle Suit grants full splash immunity while preserving knockback.
                    audio.play_battlesuit_protect();
                } else {
                    apply_self_damage(&mut session.pm.ps, weapon_step.self_damage);
                    session.damage_flash_alpha =
                        (session.damage_flash_alpha + 0.65_f32).min(1.0_f32);
                    if session.pm.ps.stats[STAT_HEALTH] <= 0 {
                        session.killer_name = None;
                    }
                }
            }

            // Step live 3D arena bots (`BotBrain`, `bg_pmove`, LOS combat, 3s respawn).
            session
                .bots
                .set_chat_player_name(&active_player_name(&console));
            session.bots.configure_chat(
                if console.cvar_int("bot_nochat") != 0 {
                    BotChatPolicy::Muted
                } else {
                    BotChatPolicy::Enabled
                },
                if console.cvar_int("bot_fastchat") != 0 {
                    BotChatPace::Fast
                } else {
                    BotChatPace::Standard
                },
            );
            let bot_step = session.bots.step(
                now_i32,
                session.pm.ps.origin,
                session.pm.ps.velocity,
                session.pm.ps.stats[STAT_HEALTH],
                map_world.collider.map(),
            );
            for chat_line in &bot_step.chat_lines {
                console.print(&format!("{chat_line}\n"));
                let _ = audio.play_chat_sound(&paks);
            }
            for shot in &bot_step.bot_fire_events {
                let bot_ent = i32::try_from(shot.bot_id.saturating_add(1)).unwrap_or(1);
                if let Some(slot) = WeaponSlot::from_wp_id(shot.weapon_id) {
                    audio.play_weapon_fire_at(slot.index(), bot_ent, shot.muzzle);
                    if slot == WeaponSlot::Machinegun {
                        let _ =
                            session
                                .weapons
                                .maybe_spawn_tracer(shot.muzzle, shot.target, now_i32);
                        if let Some(normal) = shot.hit_wall_normal {
                            session.weapons.spawn_bullet_impact(
                                shot.target,
                                normal,
                                now_i32,
                                &renderer,
                            );
                        }
                    }
                } else {
                    audio.play_sound_path_at(&paks, shot.muzzle, shot.sound_path);
                }
                if shot.quad_fired {
                    audio.play_quad_fire_at(bot_ent, shot.muzzle);
                }
            }
            if !session.is_dead() && vector_length(&bot_step.player_knockback) > 0.01_f32 {
                session.pm.ps.velocity[0] += bot_step.player_knockback[0];
                session.pm.ps.velocity[1] += bot_step.player_knockback[1];
                session.pm.ps.velocity[2] += bot_step.player_knockback[2];
                if bot_step.player_knockback[2] > 50.0_f32 {
                    session.pm.ps.ground_entity_num = ENTITYNUM_NONE;
                }
            }
            if bot_step.player_damage_taken > 0 && !session.god_mode && !session.is_dead() {
                let taken = if has_active_powerup(&session.pm.ps, PW_BATTLESUIT, now_i32) {
                    audio.play_battlesuit_protect();
                    (bot_step.player_damage_taken / 2).max(1)
                } else {
                    bot_step.player_damage_taken
                };
                apply_self_damage(&mut session.pm.ps, taken);
                session.damage_flash_alpha = (session.damage_flash_alpha + 0.65_f32).min(1.0_f32);
                if session.pm.ps.stats[STAT_HEALTH] > 0 {
                    audio.play_sound_path(&paks, PLAYER_PAIN_SOUND_PATH);
                } else {
                    session.killer_name = infer_offline_killer_bot_name(
                        &session.bots,
                        &bot_step,
                        session.pm.ps.origin,
                    );
                }
            }
            sub.last_usercmd = command;

            let fell_into_void =
                session.player[2] < map_world.map_center[2] - map_world.map_radius * 2.0_f32;
            if !session.is_dead() && (session.pm.ps.stats[STAT_HEALTH] <= 0 || fell_into_void) {
                if fell_into_void && session.pm.ps.stats[STAT_HEALTH] > 0 {
                    session.killer_name = None;
                }
                enter_player_death(
                    &mut session,
                    &mut audio,
                    &paks,
                    now_i32,
                    respawn_input,
                    force_respawn_secs,
                );
            }

            session.damage_flash_alpha = (session.damage_flash_alpha - dt * 1.8_f32).max(0.0_f32);
            session.hit_confirm_alpha = (session.hit_confirm_alpha - dt * 4.5_f32).max(0.0_f32);
            if session.center_print.is_some() && now_i32 >= session.center_print_until_ms {
                session.center_print = None;
            }
        } else {
            audio.reset_weapon_trigger_state();
        }

        if let Some(cin) = sub.active_cinematic.as_mut() {
            let cin_step = cin.step(now_i32);
            for chunk in &cin_step.audio_chunks {
                let _ = audio.push_cinematic_audio(
                    &chunk.samples,
                    roq_audio_channel_count(chunk.channels),
                    chunk.sample_rate,
                );
            }
            if cin_step.status == CinematicStatus::Finished {
                stop_cinematic_and_advance(
                    &paks,
                    &mut renderer,
                    &mut sub,
                    &mut ui_runtime,
                    &mut ui_fullscreen,
                    &mut console,
                    &mut audio,
                    now_i32,
                );
            }
        }

        let (listener_eye, view_angles, view_axis) = if let Some(mp) = sub.mp_client.as_ref()
            && let Some(refdef) = mp.cgame().last_refdef.as_ref()
        {
            (
                refdef.vieworg,
                mp.cgame().view.refdef_view_angles,
                refdef.viewaxis,
            )
        } else {
            let pose =
                compute_offline_first_person_view(&mut session, &live_cvars.view_config, now_i32);
            session.eye_height = pose.origin[2] - session.player[2];
            (pose.origin, pose.angles, pose.axis)
        };
        let game_ms = game_t0.elapsed().as_secs_f32() * 1000.0;
        let aud_t0 = std::time::Instant::now();
        audio.update(listener_eye, view_axis, audio_dt);
        push_avi_audio_frame(&audio, &mut sub, &mut console);
        let aud_ms = aud_t0.elapsed().as_secs_f32() * 1000.0;

        if frame.is_multiple_of(15) {
            let stats = renderer.last_frame_stats();
            let title_text = if sub.active_cinematic.is_some() {
                format!("ioquake3-rs - Cinematic - {fps:.0} fps")
            } else {
                match conn_state {
                    ClientConnState::Active => format!(
                        "ioquake3-rs - {} - {:.0} fps - HP {} AP {} - {} surfs / {} tris",
                        map_world.map_name,
                        fps,
                        session.pm.ps.stats[STAT_HEALTH],
                        session.pm.ps.stats[STAT_ARMOR],
                        stats.draw_surfs_rendered,
                        stats.triangles_drawn
                    ),
                    ClientConnState::Connecting => {
                        let target = sub.mp_target_display.as_deref().unwrap_or("server");
                        format!("ioquake3-rs - Connecting to {target} - {fps:.0} fps")
                    }
                    ClientConnState::Disconnected => {
                        format!("ioquake3-rs - Main Menu - {fps:.0} fps")
                    }
                }
            };
            let title = CString::new(title_text).unwrap_or_default();
            // SAFETY: window_ptr live; title NUL-terminated for the call.
            unsafe { SDL_SetWindowTitle(window_ptr, title.as_ptr()) };
        }

        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let want_text_input = console.is_open() || sub.chat_prompt.is_active();
            if want_text_input != mobile_text_input_active {
                if want_text_input {
                    // SAFETY: SDL video is initialized; show soft keyboard for console/chat.
                    unsafe { SDL_StartTextInput() };
                } else {
                    // SAFETY: SDL video is initialized; hide soft keyboard during gameplay/menus.
                    unsafe { SDL_StopTextInput() };
                }
                mobile_text_input_active = want_text_input;
            }
        }

        // ---- Render Frame via Real ioq3-renderer (`RefExport`) ----
        let render_start = std::time::Instant::now();
        if let Some((dw, dh)) = video.query_drawable_size()
            && (dw != video.drawable_width || dh != video.drawable_height)
        {
            video.drawable_width = dw;
            video.drawable_height = dh;
            if video.render_size_policy == RenderSizePolicy::FollowDrawable
                && (dw != video.width || dh != video.height)
            {
                sync_video_size_to_subsystems(
                    dw,
                    dh,
                    video.fullscreen,
                    &mut video,
                    &mut renderer,
                    &mut sub.gl_config,
                    &mut ui_runtime,
                    &mut ui_assets,
                    &mut ui_fullscreen,
                    conn_state,
                    &paks,
                    &mut console,
                );
            }
        }
        let frame_target = video.prepare_render_target();
        if frame_target == ScaledFrameStatus::FallbackToDrawable
            && (video.width != video.drawable_width || video.height != video.drawable_height)
        {
            video.render_size_policy = RenderSizePolicy::FollowDrawable;
            sync_video_size_to_subsystems(
                video.drawable_width,
                video.drawable_height,
                video.fullscreen,
                &mut video,
                &mut renderer,
                &mut sub.gl_config,
                &mut ui_runtime,
                &mut ui_assets,
                &mut ui_fullscreen,
                conn_state,
                &paks,
                &mut console,
            );
        }
        renderer.begin_frame(StereoFrame::Center);

        let should_render_world = sub.active_cinematic.is_none()
            && conn_state
                .should_render_world(UiFullscreenState::from_vm_flag(i32::from(ui_fullscreen)));
        let mut external_world_rendered = false;
        if should_render_world {
            if let Some(demo) = sub.demo_player.as_mut() {
                let dt_ms = f32_to_i32_round(dt * 1000.0_f32).clamp(1, 100);
                match demo.step_and_render(dt_ms, &mut renderer) {
                    DemoStepOutcome::Playing { .. } => {
                        if let Some(music) = demo.take_music_change() {
                            apply_music_configstring(&music, &paks, &mut audio, &mut console);
                        }
                        external_world_rendered = true;
                    }
                    DemoStepOutcome::Finished { summary, .. } => {
                        console.print(&format!("Demo finished: {summary}\n"));
                        audio.stop_background_track();
                        sub.demo_player = None;
                    }
                }
            } else if let Some(mp) = sub.mp_client.as_mut() {
                if mp.is_ready_to_render_world() {
                    mp.set_screen_size(video.width, video.height);
                    let mut rendered_by_qvm = false;
                    if mp.has_cgame_vm() {
                        let mut vm_res = CgameVmResources {
                            renderer: &mut renderer,
                            clip: map_world.collider.map(),
                            paks: &paks,
                            console: &mut console,
                        };
                        match mp.render_world_cgame_vm(
                            now_i32,
                            StereoFrame::Center,
                            &mut vm_res,
                            &mut audio,
                        ) {
                            Ok(Some(_)) => {
                                rendered_by_qvm = true;
                            }
                            Ok(None) => {}
                            Err(err) => {
                                mp.shutdown_cgame_vm(&mut vm_res);
                                vm_res.console.print(&format!(
                                    "^1vm/cgame.qvm trap ({err}); falling back to native cgame.\n"
                                ));
                            }
                        }
                    }
                    if !rendered_by_qvm {
                        sync_mp_cgame_cvars(mp, &console);
                        sync_mp_player_animations(mp, &paks);
                        mp.cgame_mut()
                            .set_scoreboard_visibility(ScoreboardVisibility::Hidden);
                        let (pmove_fixed, pmove_msec) = mp.pmove_params();
                        let mut predictor =
                            |ps: &mut PlayerState, cmd: &UserCmd, clip: Option<&ClipMap>| {
                                if let Some(cm) = clip {
                                    let mut tracemask = PLAYER_MASK;
                                    if ps.pm_type == PM_DEAD
                                        || ps.persistant[PERS_TEAM] == TEAM_SPECTATOR
                                    {
                                        tracemask &= !CONTENTS_BODY;
                                    }
                                    let mut pm = Pmove {
                                        ps: *ps,
                                        cmd: *cmd,
                                        tracemask,
                                        pmove_fixed,
                                        pmove_msec,
                                        ..Pmove::default()
                                    };
                                    pmove(&mut pm, &mut ClientPmoveHost { map: cm });
                                    *ps = pm.ps;
                                }
                            };
                        let render_summary = mp.render_world_predicted(
                            now_i32,
                            map_world.collider.map(),
                            &mut predictor,
                            &mut renderer,
                        );
                        if !render_summary.events.is_empty() {
                            let _ = handle_mp_events(
                                mp,
                                &render_summary.events,
                                &mut session,
                                &paks,
                                &mut audio,
                                &mut console,
                                now_i32,
                            );
                        }
                        let local_model = console.cvar_string("model");
                        let cgame = mp.cgame();
                        let _ = play_cgame_effects(
                            &cgame.last_effects,
                            cgame,
                            &local_model,
                            &paks,
                            &mut audio,
                        );
                    }
                    sync_mp_player_state_to_session(mp, &mut session);
                    tick_mp_voip(mp, &mut sub.voip, &console, &mut audio);
                }
                // Never fall back to rendering offline q3dm1 while attached to an MP session.
                external_world_rendered = true;
            }
        }
        let icon_mode = if console.cvar_int("cg_drawIcons") == 0 {
            HudIconMode::Hidden
        } else if console.cvar_int("cg_draw3dIcons") != 0 {
            HudIconMode::Models3D
        } else {
            HudIconMode::Icons2D
        };
        let force_scoreboard = if external_world_rendered && let Some(mp) = sub.mp_client.as_ref() {
            let cgame = mp.cgame();
            let pm_type = cgame
                .last_predicted_ps
                .as_ref()
                .or_else(|| cgame.snapshots.snap.as_ref().map(|s| &s.ps))
                .map_or(PM_NORMAL, |ps| ps.pm_type);
            if cgame.intermission != 0
                || pm_type == PM_DEAD
                || pm_type == PM_INTERMISSION
                || pm_type == PM_SPINTERMISSION
            {
                ScoreboardForce::DeadOrIntermission
            } else {
                ScoreboardForce::Normal
            }
        } else if session.is_dead()
            || session.pm.ps.stats[STAT_HEALTH] <= 0
            || session.pm.ps.pm_type == PM_DEAD
            || session.pm.ps.pm_type == PM_INTERMISSION
        {
            ScoreboardForce::DeadOrIntermission
        } else {
            ScoreboardForce::Normal
        };
        let scoreboard_fade = session.scoreboard.fade_alpha(now_i32, force_scoreboard);
        let scoreboard_open = session.scoreboard.is_visible(now_i32, force_scoreboard);
        let hud_scoreboard_state = if scoreboard_open {
            HudScoreboardState::Open
        } else {
            HudScoreboardState::Closed
        };

        if should_render_world && !external_world_rendered {
            renderer.clear_scene();

            // 1. Inline visible brush submodels (`*1..*N`: doors, plats, bobbing/rotating movers).
            for brush in &map_world.scene.brushes {
                let origin = bg_evaluate_trajectory(&brush.entity.s.pos, now_i32)
                    .unwrap_or(brush.entity.origin);
                let angles = bg_evaluate_trajectory(&brush.entity.s.apos, now_i32)
                    .unwrap_or(brush.entity.angles);
                renderer.add_ref_entity_to_scene(&RefEntity {
                    re_type: RefEntityType::Model,
                    h_model: brush.model,
                    origin,
                    axis: q3_axis_from_angles(angles[0], angles[1], angles[2]),
                    ..RefEntity::default()
                });
            }

            // 2. Portal / mirror camera entities (`misc_portal_surface`).
            for portal in &map_world.scene.portals {
                renderer.add_ref_entity_to_scene(&RefEntity {
                    re_type: RefEntityType::PortalSurface,
                    origin: portal.origin,
                    oldorigin: portal.camera_origin,
                    axis: portal.camera_axis,
                    frame: portal.roll_speed,
                    oldframe: portal.sway,
                    ..RefEntity::default()
                });
            }

            // 3. Active pickup items driven by `WorldTriggerSim` (respecting respawns):
            //    `cg_simpleItems != 0` renders authentic Q3A 2D billboard sprites (`CG_Item`, radius 14);
            //    otherwise renders spinning 3D MD3 models + optional attached barrel.
            let simple_items = console.cvar_int("cg_simpleItems") != 0;
            let spin_seconds = ticks_to_seconds(now % 8000);
            let spin = (spin_seconds * 45.0_f32) % 360.0_f32;
            for (idx, item) in map_world.world_sim.active_items() {
                let Some(&handles) = map_world.item_models.get(idx) else {
                    continue;
                };
                if simple_items
                    && item.category() != ItemCategory::Team
                    && handles.icon_shader.is_valid()
                {
                    let ent = RefEntity {
                        re_type: RefEntityType::Sprite,
                        origin: item.origin(),
                        oldorigin: item.origin(),
                        radius: SIMPLE_ITEM_RADIUS,
                        custom_shader: handles.icon_shader,
                        shader_rgba: [255, 255, 255, 255],
                        ..RefEntity::default()
                    };
                    renderer.add_ref_entity_to_scene(&ent);
                    continue;
                }
                if !handles.model.is_valid() {
                    continue;
                }
                let ent = RefEntity {
                    re_type: RefEntityType::Model,
                    h_model: handles.model,
                    origin: item.origin(),
                    oldorigin: item.origin(),
                    axis: q3_axis_from_angles(0.0, spin + item.yaw(), 0.0),
                    renderfx: RF_MINLIGHT,
                    ..RefEntity::default()
                };
                renderer.add_ref_entity_to_scene(&ent);
                if handles.barrel_model.is_valid() {
                    let mut barrel = RefEntity {
                        re_type: RefEntityType::Model,
                        h_model: handles.barrel_model,
                        axis: q3_axis_from_angles(0.0, 0.0, 0.0),
                        renderfx: RF_MINLIGHT,
                        ..RefEntity::default()
                    };
                    let _ = position_rotated_entity_on_tag(
                        &mut barrel,
                        &ent,
                        handles.model,
                        "tag_barrel",
                        &renderer,
                    );
                    barrel.oldorigin = barrel.origin;
                    renderer.add_ref_entity_to_scene(&barrel);
                }
            }

            // 4. Authentic Quake III first-person weapon viewmodel (`CG_AddViewWeapon` + `CG_AddPlayerWeapon`):
            //    `*_hand.md3` tag carrier -> `tag_weapon` -> `<weapon>.md3` -> `tag_barrel` -> `<weapon>_barrel.md3`.
            //    Hidden while dead (`PM_DEAD`, matching `self->s.weapon = WP_NONE` in `player_die`).
            let vm_pose = if session.is_dead() {
                None
            } else {
                let vm_params = ViewWeaponParams {
                    slot: session.selected_weapon,
                    view_origin: listener_eye,
                    view_angles,
                    view_axis,
                    bob: bob_metrics_from_ps(&session.pm.ps),
                    land_time_ms: session.view_state.land_time,
                    land_change: session.view_state.land_change,
                    gun_offset: live_cvars.gun_offset,
                    cg_fov: live_cvars.cg_fov,
                    draw_gun: live_cvars.draw_gun,
                    trigger: if firing && (session.pm.ps.pm_flags & PMF_RESPAWNED) == 0 {
                        FireTrigger::Firing
                    } else {
                        FireTrigger::Idle
                    },
                    powerups_mask: powerups_bitmask_from_ps(&session.pm.ps, now_i32),
                    now_ms: now_i32,
                };
                submit_view_weapon(
                    &mut renderer,
                    &viewmodel_models,
                    &mut session.weapon_anim,
                    &vm_params,
                )
            };

            // 5. Real projectiles, railgun trails, lightning bolt, explosions, wall decals, and `tag_flash`.
            let (vm_handle, vm_org, vm_axis) = vm_pose
                .map_or((QHandle::INVALID, listener_eye, view_axis), |pose| {
                    (pose.weapon_model, pose.origin, pose.axis)
                });
            session.weapons.submit_to_renderer(
                &mut renderer,
                &weapon_assets,
                now_i32,
                listener_eye,
                vm_handle,
                vm_org,
                vm_axis,
            );

            // 5b. Articulated 3D arena bots (`lower.md3` + `upper.md3` + `head.md3` + weapon)
            //     plus authentic `cg_shadows` floor marks / stencil / projected shadow flags.
            session.bots.submit_to_renderer_with_shadows(
                &mut renderer,
                &mut bot_assets,
                now_i32,
                Some(map_world.collider.map()),
                CgShadowMode::from_cvar_int(console.cvar_int("cg_shadows")),
            );

            let effective_fov = if session.zoomed || sub.gamepad_zoom == MpZoomState::Zoomed {
                let z = console.cvar_float("cg_zoomfov");
                if z.is_finite() && z > 0.0 {
                    z.clamp(MIN_FOV, MAX_FOV)
                } else {
                    22.5_f32
                }
            } else {
                live_cvars.cg_fov
            };
            let stretch_4_3 =
                std::env::var("IOQ3_ASPECT_STRETCH").is_ok_and(|v| v.eq_ignore_ascii_case("4:3"));
            let (fov_w, fov_h) = if stretch_4_3 && video.height > 0 {
                (video.height.saturating_mul(4) / 3, video.height)
            } else {
                (video.width, video.height)
            };
            let fov_result = calc_fov_in_world(
                effective_fov,
                fov_w,
                fov_h,
                Some(map_world.collider.map()),
                listener_eye,
                now_i32,
            );
            let refdef = RefDef {
                x: 0,
                y: 0,
                width: video.width,
                height: video.height,
                fov_x: fov_result.fov_x,
                fov_y: fov_result.fov_y,
                vieworg: listener_eye,
                viewaxis: view_axis,
                time: now_i32,
                rdflags: 0,
                ..RefDef::default()
            };
            renderer.render_scene(&refdef);

            // 6. Authentic Quake III Arena HUD (`CG_DrawStatusBar`, 3D Sarge head/armor/ammo,
            //    `CG_DrawScores`, `CG_DrawWeaponSelect`, `CG_DrawPickupItem`, `CG_DrawUpperRight`).
            //    Skipped completely when `cg_draw2D == 0` (`CG_DrawActiveFrame` in `cg_draw.c`).
            if console.cvar_int("cg_draw2D") != 0 {
                let (score1, score2) = compute_match_scores(session.score, &session.bots);
                let draw_crosshair_cvar = console.cvar_int("cg_drawCrosshair");
                let crosshair_size_cvar = console.cvar_float("cg_crosshairSize");
                let crosshair_mode = if draw_crosshair_cvar == 0 {
                    CrosshairMode::Hidden
                } else if console.cvar_int("cg_crosshairHealth") != 0 {
                    CrosshairMode::HealthColored
                } else {
                    CrosshairMode::Static
                };
                let crosshair_target = update_offline_crosshair_target(
                    &mut session,
                    &console,
                    listener_eye,
                    view_axis[0],
                    Some(map_world.collider.map()),
                    now_i32,
                );
                let hud_snap = HudSnapshot {
                    health: session.pm.ps.stats[STAT_HEALTH],
                    armor: session.pm.ps.stats[STAT_ARMOR],
                    ammo: session.weapons.ammo_for_slot(session.selected_weapon),
                    selected_weapon: session.selected_weapon,
                    owned_weapons_mask: build_hud_owned_mask(&session.weapons),
                    weapon_ammo: build_hud_weapon_ammo(&session.weapons),
                    weapon_select_time_ms: session.weapon_select_time_ms,
                    score: session.score,
                    score1,
                    score2,
                    fraglimit: console.cvar_int("fraglimit").max(0),
                    match_time_ms: now_i32.saturating_sub(session.match_start_ms),
                    fps,
                    pickup_name: session.pickup_name.clone(),
                    pickup_icon_slot: session.pickup_icon_slot,
                    pickup_time_ms: session.pickup_time_ms,
                    damage_flash_alpha: session.damage_flash_alpha,
                    hit_confirm_alpha: session.hit_confirm_alpha,
                    center_print: session.center_print.clone(),
                    crosshair_index: usize::try_from(draw_crosshair_cvar.max(0)).unwrap_or(0)
                        % CROSSHAIR_COUNT,
                    crosshair_size: if crosshair_size_cvar.is_finite() && crosshair_size_cvar > 0.0
                    {
                        crosshair_size_cvar
                    } else {
                        24.0
                    },
                    crosshair_mode,
                    icon_mode,
                    draw_status: console.cvar_int("cg_drawStatus") != 0,
                    draw_fps: console.cvar_int("cg_drawFPS") != 0,
                    draw_timer: console.cvar_int("cg_drawTimer") != 0,
                    scoreboard_state: hud_scoreboard_state,
                    powerups: session.pm.ps.powerups,
                    recording_status: None,
                    voip_meter: sub
                        .voip
                        .hud_meter_power(&VoipConfig::from_console(&console)),
                    crosshair_target,
                };
                draw_hud(
                    &mut renderer,
                    &hud_assets,
                    &hud_snap,
                    video.width,
                    video.height,
                    now_i32,
                );
            }
        } else if should_render_world
            && external_world_rendered
            && console.cvar_int("cg_draw2D") != 0
            && let Some(mp) = sub.mp_client.as_ref()
            && mp.is_ready_to_render_world()
            && !mp.has_cgame_vm()
            && let Some((mut hud_snap, effective_time, local_model)) =
                build_mp_hud_snapshot(mp, &console, fps, icon_mode, hud_scoreboard_state)
        {
            hud_snap.voip_meter = sub
                .voip
                .hud_meter_power(&VoipConfig::from_console(&console));
            let mp_hud_assets =
                resolve_mp_hud_assets(&hud_assets, &mut bot_assets, &mut renderer, &local_model);
            draw_hud(
                &mut renderer,
                &mp_hud_assets,
                &hud_snap,
                video.width,
                video.height,
                effective_time,
            );
        }

        // Authentic `SCR_DrawScreenField` (`cl_scrn.c`): wide aspect ratio screens clear
        // pillarbox sides to solid black whenever no 3D world is rendered behind the 4:3 UI.
        if !should_render_world && i64::from(video.width) * 480 > i64::from(video.height) * 640 {
            renderer.set_color(Some([0.0, 0.0, 0.0, 1.0]));
            renderer.draw_stretch_pic(
                0.0,
                0.0,
                int_to_f32(video.width),
                int_to_f32(video.height),
                0.0,
                0.0,
                0.0,
                0.0,
                white_shader,
            );
            renderer.set_color(None);
        }

        // Authentic `SCR_DrawScreenField` (`cl_scrn.c`): while connecting (`CA_CONNECTING`..
        // `CA_LOADING`), drive `vm/ui.qvm` (`UI_REFRESH` + `UI_DRAW_CONNECT_SCREEN(qfalse)`).
        // Fall back to `draw_connecting_screen` only when `--no-ui` is active (no `ui.qvm`).
        if conn_state == ClientConnState::Connecting && !ui_fullscreen {
            let rendered_via_ui_vm = if let Some(runtime) = ui_runtime.as_mut() {
                sync_console_cvars_to_host(&console, &mut runtime.host);
                sync_ui_client_state_and_configstrings(
                    conn_state,
                    sub.mp_client.as_ref(),
                    sub.mp_target_display.as_deref(),
                    &sub.pak_downloader,
                    &console,
                    &mut runtime.host,
                );
                runtime.set_time_ms(now_i32);
                let ok =
                    runtime.refresh(now_i32).is_ok() && runtime.draw_connect_screen(false).is_ok();
                if !ok {
                    runtime.host.clear_frame_draws();
                }
                ok
            } else {
                false
            };
            if !rendered_via_ui_vm {
                let target_label = sub.mp_target_display.as_deref().unwrap_or("server");
                let phase_status = sub.mp_client.as_ref().map_or_else(
                    || "Connecting...".to_owned(),
                    MpWorldClient::connect_phase_status,
                );
                let server_msg = sub
                    .mp_client
                    .as_ref()
                    .and_then(|mp| mp.session().last_server_message());
                let dl_progress = sub.pak_downloader.progress_ui();
                draw_connecting_screen(
                    &mut renderer,
                    target_label,
                    &phase_status,
                    server_msg,
                    dl_progress.as_ref(),
                    font_shader,
                    white_shader,
                    video.width,
                    video.height,
                );
            }
        }

        if should_render_world && scoreboard_open && console.cvar_int("cg_draw2D") != 0 {
            let sb_snap = if external_world_rendered && let Some(mp) = sub.mp_client.as_ref() {
                let mut snap = build_mp_snapshot(mp.cgame(), &bot_assets, &hud_assets, icon_mode);
                snap.killer_name = if mp.is_local_player_dead() {
                    mp.killer_name().map(str::to_owned)
                } else {
                    None
                };
                snap
            } else {
                let mut snap = build_offline_snapshot(
                    &console.cvar_string("name"),
                    &console.cvar_string("model"),
                    session.score,
                    now_i32.saturating_sub(session.match_start_ms),
                    &session.bots,
                    &bot_assets,
                    &hud_assets,
                    icon_mode,
                );
                if session.is_dead() {
                    snap.killer_name.clone_from(&session.killer_name);
                }
                snap
            };
            let _ = draw_scoreboard(
                &mut renderer,
                &scoreboard_assets,
                &sb_snap,
                scoreboard_fade,
                video.width,
                video.height,
                now_i32,
            );
        }

        if let Some(cin) = sub.active_cinematic.as_ref() {
            let vw = int_to_f32(video.width);
            let vh = int_to_f32(video.height);
            renderer.set_color(Some([0.0, 0.0, 0.0, 1.0]));
            renderer.draw_stretch_pic(0.0, 0.0, vw, vh, 0.0, 0.0, 1.0, 1.0, white_shader);
            renderer.set_color(None);
            if let (Some((cw, ch)), Some(rgba)) = (cin.dimensions(), cin.current_frame_rgba()) {
                let rect = letterbox_4_3_rect(vw, vh);
                let _ = renderer.draw_cinematic_frame(rect, cin.frame_tick(), cw, ch, rgba);
            }
        } else if let Some(runtime) = ui_runtime.as_mut()
            && ((runtime.host.catcher & KEYCATCH_UI) != 0 || conn_state != ClientConnState::Active)
        {
            for (old_shader, new_shader, time_offset) in runtime.host.drain_shader_remaps() {
                renderer.remap_shader(&old_shader, &new_shader, &time_offset);
            }
            ensure_ui_assets(runtime, &mut renderer, &mut ui_assets);
            draw_ui_layer(
                runtime,
                &ui_assets,
                white_shader,
                &video.ui_cursor,
                &mut renderer,
            );
        }

        if should_render_world && !input_captured && !scoreboard_open {
            draw_touch_overlay(
                &mut renderer,
                &touch,
                white_shader,
                font_shader,
                video.width,
                video.height,
            );
        }

        let console_layer_mode = if sub.active_cinematic.is_some() {
            ConsoleLayerMode::OverlayOnly
        } else {
            match conn_state {
                ClientConnState::Disconnected if !ui_fullscreen && !ui_captures_input => {
                    ConsoleLayerMode::DisconnectedFullscreen
                }
                ClientConnState::Active if !ui_fullscreen && !ui_captures_input => {
                    ConsoleLayerMode::ActiveGameplay
                }
                ClientConnState::Disconnected
                | ClientConnState::Connecting
                | ClientConnState::Active => ConsoleLayerMode::OverlayOnly,
            }
        };
        draw_console_layer(
            &mut renderer,
            &console,
            &sub.chat_prompt,
            console_shader,
            font_shader,
            white_shader,
            video.width,
            video.height,
            now,
            console_layer_mode,
        );
        if console.is_open() {
            draw_console_close_button(
                &mut renderer,
                &touch,
                white_shader,
                font_shader,
                video.width,
                video.height,
            );
        }

        if console.cvar_int("r_perfOverlay") != 0 {
            let stats = renderer.last_frame_stats();
            perf_metrics.draw_calls = stats.stages_drawn;
            perf_metrics.draw_surfs = stats.draw_surfs_rendered;
            perf_metrics.triangles = stats.triangles_drawn;
            perf_metrics.cmds_2d = stats.cmds_2d_drawn;
            perf_metrics.width = video.width;
            perf_metrics.height = video.height;
            draw_perf_overlay(
                &mut renderer,
                &perf_metrics,
                white_shader,
                font_shader,
                video.width,
                video.height,
            );
        }

        let _ = renderer.end_frame();

        if let Some(path) = config.screenshot
            && frame + 1 == config.frames.unwrap_or(1)
        {
            let shot_w = u32::try_from(video.width).unwrap_or(config.width);
            let shot_h = u32::try_from(video.height).unwrap_or(config.height);
            capture_screenshot(&mut renderer, shot_w, shot_h, path)?;
        }

        capture_avi_video_frame(
            &mut renderer,
            video.width,
            video.height,
            f64::from(dt),
            &mut sub,
            &mut console,
        );

        if frame_target == ScaledFrameStatus::ScaledFbo {
            video.present_render_target(&mut renderer);
        }

        let swap_start = std::time::Instant::now();
        // SAFETY: window_ptr is live and owns the current GL context.
        unsafe { SDL_GL_SwapWindow(window_ptr) };
        let swap_end = std::time::Instant::now();

        let sim_ms = render_start
            .saturating_duration_since(frame_start)
            .as_secs_f32()
            * 1000.0;
        let render_ms = swap_start
            .saturating_duration_since(render_start)
            .as_secs_f32()
            * 1000.0;
        let swap_ms = swap_end.saturating_duration_since(swap_start).as_secs_f32() * 1000.0;
        let total_ms = swap_end
            .saturating_duration_since(frame_start)
            .as_secs_f32()
            * 1000.0;
        perf_metrics.update_ema(
            fps, total_ms, sim_ms, ui_ms, sv_ms, game_ms, aud_ms, render_ms, swap_ms,
        );

        frame = frame.saturating_add(1);
        if let Some(limit) = config.frames
            && frame >= limit
        {
            return Ok(());
        }
        let target_ms = frame_pacer.next_target_ms(console.cvar_int("com_maxfps"), frame_dt_ms);
        FramePacer::wait_until_next_tick(now, target_ms);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InputCapture {
    Gameplay,
    Captured,
}

fn scores_trigger_state(
    capture: InputCapture,
    keys: &[u8],
    keybinds: &ClientKeyBinds,
) -> ScoreboardTrigger {
    if capture == InputCapture::Captured {
        return ScoreboardTrigger::Released;
    }
    if keybinds.held_actions().is_active(HeldAction::Scores) {
        return ScoreboardTrigger::Held;
    }
    let tab_bound_to_scores = keybinds
        .keys()
        .get_binding(K_TAB)
        .is_some_and(|cmd| cmd.eq_ignore_ascii_case("+scores"));
    if tab_bound_to_scores && key_down(keys, SDL_SCANCODE_TAB) {
        ScoreboardTrigger::Held
    } else {
        ScoreboardTrigger::Released
    }
}

struct MovementInput<'a> {
    server_time: i32,
    pitch: f32,
    yaw: f32,
    firing: bool,
    input_captured: bool,
    run_mode: RunMode,
    keys: &'a [u8],
    keybinds: &'a ClientKeyBinds,
}

fn build_movement_usercmd(input: &MovementInput<'_>) -> UserCmd {
    build_mp_usercmd(input, 0, 0)
}

fn build_mp_usercmd(input: &MovementInput<'_>, weapon: u8, extra_buttons: i32) -> UserCmd {
    let game_key = |scancode: usize| !input.input_captured && key_down(input.keys, scancode);
    let held = input.keybinds.held_actions();
    let action_held = |action: HeldAction| !input.input_captured && held.is_active(action);
    let shift_bound_to_speed = input
        .keybinds
        .keys()
        .get_binding(K_SHIFT)
        .is_some_and(|cmd| cmd.eq_ignore_ascii_case("+speed"));
    let speed_mod = if !input.input_captured
        && (held.is_active(HeldAction::Speed)
            || (shift_bound_to_speed
                && (game_key(SDL_SCANCODE_LSHIFT) || game_key(SDL_SCANCODE_RSHIFT))))
    {
        SpeedModifier::Held
    } else {
        SpeedModifier::Released
    };
    let gait = MovementGait::resolve(speed_mod, input.run_mode);
    let move_speed = gait.axis_speed();
    let mut buttons = gait.button_bits() | extra_buttons;
    if input.firing {
        buttons |= BUTTON_ATTACK;
    }
    let forward = game_key(SDL_SCANCODE_W) || action_held(HeldAction::Forward);
    let back = game_key(SDL_SCANCODE_S) || action_held(HeldAction::Back);
    let right = game_key(SDL_SCANCODE_D) || action_held(HeldAction::MoveRight);
    let left = game_key(SDL_SCANCODE_A) || action_held(HeldAction::MoveLeft);
    let up = game_key(SDL_SCANCODE_SPACE) || action_held(HeldAction::MoveUp);
    let down = game_key(SDL_SCANCODE_LCTRL)
        || game_key(SDL_SCANCODE_RCTRL)
        || game_key(SDL_SCANCODE_C)
        || action_held(HeldAction::MoveDown);
    UserCmd {
        server_time: input.server_time,
        angles: [input.pitch.clamp(-87.8_f32, 87.8_f32), input.yaw, 0.0_f32].map(angle_to_short),
        buttons,
        weapon,
        forward_move: i8::from(forward) * move_speed - i8::from(back) * move_speed,
        right_move: i8::from(right) * move_speed - i8::from(left) * move_speed,
        up_move: i8::from(up) * move_speed - i8::from(down) * move_speed,
    }
}

/// Whether footstep audio events (`EV_FOOTSTEP*` / `EV_SWIM`) are enabled (`cg_footsteps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FootstepAudioMode {
    Enabled,
    Disabled,
}

impl FootstepAudioMode {
    const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// Dispatch newly emitted `session.pm.ps.events` (`EV_JUMP`, `EV_JUMP_PAD` vocal, `EV_FALL_*`,
/// `EV_FOOTSTEP*`, `EV_WATER_*`, `EV_TAUNT`) into `ClientAudio` once per event sequence.
///
/// Mirrors `CG_CheckPlayerstateEvents` + `CG_EntityEvent` (`code/cgame/cg_event.c`):
/// - `EV_JUMP_PAD` plays only the player jump vocal (`*jump1.wav`) because `sound/world/jumppad.wav`
///   is already played by `trig.jumppad_triggered` (`audio.play_jumppad`).
/// - Returns the number of events that triggered an audible sound.
fn dispatch_offline_player_events(
    session: &mut GameplaySession,
    player_model: &str,
    footsteps_mode: FootstepAudioMode,
    paks: &PakSet,
    audio: &mut ClientAudio,
) -> usize {
    let ps = &session.pm.ps;
    if session.last_ps_event_seq > ps.event_sequence {
        session.last_ps_event_seq = ps.event_sequence;
    }
    let min_seq = ps.event_sequence.saturating_sub(2);
    let start_seq = session.last_ps_event_seq.max(min_seq);
    let mut played = 0_usize;

    for seq in start_seq..ps.event_sequence {
        let slot = usize::try_from(seq & 1).unwrap_or(0);
        let ev = ps.events[slot] & !EV_EVENT_BITS;
        let did_play = match ev {
            EV_JUMP | EV_JUMP_PAD => {
                audio.play_player_custom_sound(paks, player_model, "jump1.wav")
            }
            EV_FALL_SHORT => audio.play_land(paks),
            EV_FALL_MEDIUM => audio.play_player_custom_sound(paks, player_model, "pain100_1.wav"),
            EV_FALL_FAR => audio.play_player_custom_sound(paks, player_model, "fall1.wav"),
            EV_FOOTSTEP => {
                footsteps_mode.is_enabled() && audio.play_footstep(paks, FootstepSurface::Normal)
            }
            EV_FOOTSTEP_METAL => {
                footsteps_mode.is_enabled() && audio.play_footstep(paks, FootstepSurface::Metal)
            }
            EV_FOOTSPLASH | EV_FOOTWADE | EV_SWIM => {
                footsteps_mode.is_enabled() && audio.play_footstep(paks, FootstepSurface::Splash)
            }
            EV_WATER_TOUCH => audio.play_water_sound(paks, WATER_IN_SOUND_PATH),
            EV_WATER_LEAVE => audio.play_water_sound(paks, WATER_OUT_SOUND_PATH),
            EV_WATER_UNDER => audio.play_water_sound(paks, WATER_UNDER_SOUND_PATH),
            EV_WATER_CLEAR => audio.play_player_custom_sound(paks, player_model, "gasp.wav"),
            EV_TAUNT => audio.play_player_custom_sound(paks, player_model, "taunt.wav"),
            _ => false,
        };
        if did_play {
            played += 1;
        }
    }

    session.last_ps_event_seq = ps.event_sequence;
    played
}

/// Play audio for all [`CgameEffect::PlaySound`] effects emitted by `cgame` on the current frame,
/// resolving `*<sound>` custom player voice paths via `CS_PLAYERS` model info (falling back to
/// `local_model_fallback` for the local client and `"sarge"` otherwise).
fn play_cgame_effects(
    effects: &[CgameEffect],
    cgame: &CgRuntime,
    local_model_fallback: &str,
    paks: &PakSet,
    audio: &mut ClientAudio,
) -> usize {
    let local_client_num = cgame.last_predicted_ps.as_ref().map(|ps| ps.client_num);
    let mut played = 0_usize;

    for effect in effects {
        let CgameEffect::PlaySound {
            path,
            origin,
            entity_num,
        } = effect
        else {
            continue;
        };
        if path.is_empty() {
            continue;
        }

        let is_local = local_client_num == Some(*entity_num);
        let did_play = if path.starts_with('*') {
            let model_from_cs = usize::try_from(*entity_num)
                .ok()
                .and_then(|idx| cgame.client_info(idx))
                .map(|info| info.model.as_str())
                .filter(|m| !m.is_empty());
            let model = model_from_cs.unwrap_or(if is_local && !local_model_fallback.is_empty() {
                local_model_fallback
            } else {
                DEFAULT_PLAYER_MODEL
            });
            if is_local {
                audio.play_player_custom_sound(paks, model, path)
            } else {
                audio.play_player_custom_sound_at(paks, *entity_num, *origin, model, path)
            }
        } else if is_local {
            audio.play_local_sound(paks, path, SoundChannelKind::Auto)
        } else {
            let sfx = audio.register_sound(paks, path);
            if audio.is_default_sound(sfx) {
                false
            } else {
                audio.play_at(*origin, sfx);
                true
            }
        };
        if did_play {
            played += 1;
        }
    }

    played
}

/// Synchronize live cgame rendering/viewmodel cvars (`cg_fov`, `cg_thirdPerson`, `cg_drawGun`,
/// `cg_gunX`/`Y`/`Z`, `cg_marks`) into `MpWorldClient`'s embedded [`CgRuntime`], and keep its
/// internal barebones 2D HUD disabled because `ioquake3` renders the full authentic 3D/2D
/// [`hud::draw_hud`] and [`scoreboard::draw_scoreboard`] directly.
fn sync_mp_cgame_cvars(mp: &mut MpWorldClient, console: &ConsoleState) {
    let cgame = mp.cgame_mut();
    let cg_fov = console.cvar_float("cg_fov");
    if cg_fov.is_finite() && cg_fov >= MIN_FOV {
        cgame.set_fov(cg_fov.clamp(MIN_FOV, MAX_FOV));
    }
    cgame.set_hud_draw_2d(HudToggle::Disabled);
    cgame.set_camera_mode(if console.cvar_int("cg_thirdPerson") != 0 {
        CameraMode::ThirdPerson
    } else {
        CameraMode::FirstPerson
    });
    cgame.set_draw_gun(CgDrawGunMode::from_cvar_int(console.cvar_int("cg_drawGun")));
    cgame.set_gun_offset([
        read_gun_axis_cvar(console, "cg_gunX", "cg_gun_x"),
        read_gun_axis_cvar(console, "cg_gunY", "cg_gun_y"),
        read_gun_axis_cvar(console, "cg_gunZ", "cg_gun_z"),
    ]);
    cgame.set_marks_mode(MarksMode::from_cvar_int(console.cvar_int("cg_marks")));
    cgame.set_shadow_mode(CgShadowMode::from_cvar_int(console.cvar_int("cg_shadows")));
    cgame.set_gibs_mode(GibsMode::from_cvar_int(console.cvar_int("cg_gibs")));
}

/// Ensure every player/bot model referenced by `CS_PLAYERS` has its authentic
/// `models/players/<model>/animation.cfg` parsed and cached inside `CgRuntime` so remote
/// players animate smoothly across all 25 Q3A sequences (`LEGS_RUN`, `LEGS_BACK`, etc.).
fn sync_mp_player_animations(mp: &mut MpWorldClient, paks: &PakSet) {
    let models = mp.cgame().active_player_model_names();
    let cgame = mp.cgame_mut();
    for model in models {
        if cgame.has_player_animation_config(&model) {
            continue;
        }
        let candidates = [
            format!("models/players/{model}/animation.cfg"),
            format!("models/players/characters/{model}/animation.cfg"),
            "models/players/sarge/animation.cfg".to_owned(),
        ];
        for path in &candidates {
            if let Ok(Some(bytes)) = paks.read_file(path) {
                let text = String::from_utf8_lossy(&bytes);
                if cgame.register_player_animation_cfg(&model, &text) {
                    break;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct MpWeaponLoopInput {
    is_dead: bool,
    firing: bool,
    auto_fire: AutoFireMode,
    downloading: bool,
}

/// Update authentic Q3A continuous weapon loops (`fstrun.wav`, `lg_hum.wav`, `fsthum.wav`,
/// `rg_hum.wav`, `bfg_hum.wav`) while active and alive in multiplayer / listen-server mode.
fn update_mp_weapon_loop(mp: &MpWorldClient, input: MpWeaponLoopInput, audio: &mut ClientAudio) {
    if mp.state() == NetSessionState::Active
        && !input.downloading
        && mp.is_ready_to_render_world()
        && !input.is_dead
        && let Some(ps) = mp
            .cgame()
            .last_predicted_ps
            .as_ref()
            .or_else(|| mp.current_player_state())
            .copied()
        && ps.persistant[PERS_TEAM] != TEAM_SPECTATOR
        && ps.pm_type != PM_DEAD
        && ps.pm_type != PM_INTERMISSION
        && ps.pm_type != PM_SPINTERMISSION
        && ps.stats[STAT_HEALTH] > 0
        && let Some(slot) = usize::try_from(ps.weapon)
            .ok()
            .and_then(WeaponSlot::from_wp_id)
            .or_else(|| WeaponSlot::from_wp_id(usize::from(mp.selected_wp_id())))
    {
        let wp_id = slot.wp_id();
        let has_ammo = slot.has_infinite_ammo() || ps.ammo.get(wp_id).copied().unwrap_or(0) != 0;
        let can_fire =
            input.auto_fire == AutoFireMode::Enabled || (ps.pm_flags & PMF_RESPAWNED) == 0;
        let is_firing = has_ammo
            && ((ps.e_flags & EF_FIRING) != 0
                || ps.weaponstate == WEAPON_FIRING
                || (input.firing && can_fire));
        let activity = if is_firing {
            WeaponLoopActivity::Firing
        } else {
            WeaponLoopActivity::Ready
        };
        let loop_origin = mp
            .cgame()
            .last_refdef
            .as_ref()
            .map_or(ps.origin, |rd| rd.vieworg);
        audio.update_weapon_loop(slot.index(), activity, loop_origin);
    } else {
        audio.reset_weapon_trigger_state();
    }
}

/// Map a 1-based `bg_itemlist` item index from `CgRuntime::pickup_banner` to [`hud::HudSnapshot`]'s
/// `pickup_icon_slot` space (weapon `0..9`, health `9`, armor `10`, powerup `11 + PW_*`).
const fn mp_pickup_icon_slot(item_index: i32) -> Option<usize> {
    match item_index {
        1..=3 => Some(PICKUP_ICON_ARMOR),
        4..=7 | 27 => Some(PICKUP_ICON_HEALTH),
        8 => Some(WeaponSlot::Gauntlet.index()),
        9 | 18 => Some(WeaponSlot::Shotgun.index()),
        10 | 19 => Some(WeaponSlot::Machinegun.index()),
        11 | 20 => Some(WeaponSlot::GrenadeLauncher.index()),
        12 | 23 => Some(WeaponSlot::RocketLauncher.index()),
        13 | 22 => Some(WeaponSlot::LightningGun.index()),
        14 | 24 => Some(WeaponSlot::Railgun.index()),
        15 | 21 => Some(WeaponSlot::PlasmaGun.index()),
        16 | 25 => Some(WeaponSlot::Bfg10k.index()),
        28 => Some(PICKUP_ICON_POWERUP_BASE + 1),
        29 => Some(PICKUP_ICON_POWERUP_BASE + 2),
        30 => Some(PICKUP_ICON_POWERUP_BASE + 3),
        31 => Some(PICKUP_ICON_POWERUP_BASE + 4),
        32 => Some(PICKUP_ICON_POWERUP_BASE + 5),
        33 => Some(PICKUP_ICON_POWERUP_BASE + 6),
        _ => None,
    }
}

/// Resolve the local player's 3D head model and skin into a copy of `base` [`HudAssets`],
/// falling back cleanly to the default Sarge head when unavailable.
fn resolve_mp_hud_assets<R: RefExport>(
    base: &HudAssets,
    bot_assets: &mut BotModelAssets,
    renderer: &mut R,
    model_spec: &str,
) -> HudAssets {
    let mut effective = *base;
    let trimmed = model_spec.trim();
    if !trimmed.is_empty()
        && let Some(rig) = bot_assets.ensure_rig(renderer, trimmed)
        && rig.parts.head_model.is_valid()
    {
        effective.head_model = rig.parts.head_model;
        if rig.parts.head_skin.is_valid() {
            effective.head_skin = rig.parts.head_skin;
        }
    }
    effective
}

struct MpHudWeapons {
    owned_weapons_mask: u16,
    weapon_ammo: [i32; WEAPON_COUNT],
    selected_weapon: usize,
    ammo: i32,
}

fn extract_mp_hud_weapons(
    mp: &MpWorldClient,
    cgame: &CgRuntime,
    ps: &PlayerState,
    effective_time: i32,
) -> MpHudWeapons {
    let mut owned_weapons_mask = 0_u16;
    let raw_weapons = ps.stats[STAT_WEAPONS];
    for slot in WeaponSlot::ALL {
        if (raw_weapons & slot.wp_bit()) != 0 {
            owned_weapons_mask |= 1_u16 << slot.index();
        }
    }
    let weapon_ammo: [i32; WEAPON_COUNT] = std::array::from_fn(|slot_idx| {
        WeaponSlot::from_index(slot_idx).map_or(0, |slot| {
            if slot.has_infinite_ammo() {
                -1
            } else {
                ps.ammo.get(slot.wp_id()).copied().unwrap_or(0)
            }
        })
    });
    let active_slot = usize::try_from(ps.weapon)
        .ok()
        .and_then(WeaponSlot::from_wp_id)
        .or_else(|| WeaponSlot::from_wp_id(usize::from(mp.selected_wp_id())))
        .unwrap_or(WeaponSlot::Machinegun);
    let select_bar_active = cgame.weapon_select > 0
        && fade_color(
            cgame.weapon_select_time_ms,
            WEAPON_SELECT_TIME,
            effective_time,
        )
        .is_some();
    let selected_weapon =
        if select_bar_active && let Some(sel_slot) = WeaponSlot::from_wp_id(cgame.weapon_select) {
            sel_slot.index()
        } else {
            active_slot.index()
        };
    let ammo = if active_slot.has_infinite_ammo() {
        -1
    } else {
        ps.ammo.get(active_slot.wp_id()).copied().unwrap_or(0)
    };
    MpHudWeapons {
        owned_weapons_mask,
        weapon_ammo,
        selected_weapon,
        ammo,
    }
}

fn mp_hud_scores_and_limit(
    cgame: &CgRuntime,
    ps: &PlayerState,
    console: &ConsoleState,
) -> (i32, i32, i32, i32) {
    let is_spectator = ps.persistant[PERS_TEAM] == TEAM_SPECTATOR;
    let gametype = cgame.scoreboard.gametype;
    let (score, score1, score2) = if gametype.is_team_game() {
        let local_team_score = match ps.persistant[PERS_TEAM] {
            2 => cgame.scores2,
            _ => cgame.scores1,
        };
        (local_team_score, cgame.scores1, cgame.scores2)
    } else {
        let local_score = if is_spectator {
            cgame.scores1
        } else {
            ps.persistant[PERS_SCORE]
        };
        (local_score, cgame.scores1, cgame.scores2)
    };
    let fraglimit = if gametype.is_team_game() && cgame.server_info.capturelimit > 0 {
        cgame.server_info.capturelimit
    } else if cgame.server_info.fraglimit > 0 {
        cgame.server_info.fraglimit
    } else {
        console.cvar_int("fraglimit").max(0)
    };
    (score, score1, score2, fraglimit)
}

fn mp_hud_crosshair_config(
    console: &ConsoleState,
    ps: &PlayerState,
) -> (usize, f32, CrosshairMode) {
    let is_spectator = ps.persistant[PERS_TEAM] == TEAM_SPECTATOR;
    let draw_crosshair_cvar = console.cvar_int("cg_drawCrosshair");
    let crosshair_size_cvar = console.cvar_float("cg_crosshairSize");
    let crosshair_mode =
        if draw_crosshair_cvar == 0 || (is_spectator && (ps.pm_flags & PMF_FOLLOW) == 0) {
            CrosshairMode::Hidden
        } else if console.cvar_int("cg_crosshairHealth") != 0 {
            CrosshairMode::HealthColored
        } else {
            CrosshairMode::Static
        };
    let index = usize::try_from(draw_crosshair_cvar.max(0)).unwrap_or(0) % CROSSHAIR_COUNT;
    let size = if crosshair_size_cvar.is_finite() && crosshair_size_cvar > 0.0 {
        crosshair_size_cvar
    } else {
        24.0
    };
    (index, size, crosshair_mode)
}

fn mp_hud_local_model(cgame: &CgRuntime, ps: &PlayerState, console: &ConsoleState) -> String {
    usize::try_from(ps.client_num)
        .ok()
        .and_then(|idx| cgame.client_info(idx))
        .map(|ci| ci.model.as_str())
        .filter(|m| !m.is_empty())
        .map_or_else(
            || {
                let cvar_model = console.cvar_string("model");
                if cvar_model.trim().is_empty() {
                    DEFAULT_PLAYER_MODEL.to_owned()
                } else {
                    cvar_model
                }
            },
            str::to_owned,
        )
}

/// Port of `CG_DrawCrosshairNames` + `CG_ScanForCrosshairEntity` (`code/cgame/cg_draw.c`)
/// for offline bot matches: scans along `(eye, forward)` when alive in first-person with
/// `cg_drawCrosshair != 0` and `cg_drawCrosshairNames != 0`, updates `session`'s last-seen
/// target and timestamp on hit, and returns `(name, alpha)` faded over 1000 ms (`max 0.5`).
fn update_offline_crosshair_target(
    session: &mut GameplaySession,
    console: &ConsoleState,
    eye: [f32; 3],
    forward: [f32; 3],
    clip: Option<&ClipMap>,
    now_ms: i32,
) -> Option<(String, f32)> {
    if session.is_dead()
        || session.pm.ps.stats[STAT_HEALTH] <= 0
        || console.cvar_int("cg_drawCrosshair") == 0
        || console.cvar_int("cg_drawCrosshairNames") == 0
        || console.cvar_int("cg_thirdPerson") != 0
    {
        return None;
    }
    let effective_now = now_ms.max(1);
    if let Some(hit_name) = session
        .bots
        .scan_crosshair_target(eye, forward, clip, effective_now)
    {
        if session.crosshair_target_name.as_deref() != Some(hit_name) {
            session.crosshair_target_name = Some(hit_name.to_owned());
        }
        session.crosshair_target_time_ms = effective_now;
    }
    let alpha = compute_crosshair_name_alpha(session.crosshair_target_time_ms, effective_now)?;
    let name = session.crosshair_target_name.as_ref()?.clone();
    Some((name, alpha))
}

fn mp_hud_damage_flash_alpha(cgame: &CgRuntime, effective_time: i32) -> f32 {
    const MP_DAMAGE_FLASH_MS: i32 = 500;

    let damage_elapsed = effective_time.saturating_sub(cgame.view.damage_time);
    if cgame.view.damage_time > 0
        && (0..MP_DAMAGE_FLASH_MS).contains(&damage_elapsed)
        && cgame.view.damage_value > 0.0
    {
        let time_frac = 1.0_f32 - int_to_f32(damage_elapsed) / int_to_f32(MP_DAMAGE_FLASH_MS);
        let intensity = (cgame.view.damage_value / 25.0_f32).clamp(0.25, 1.0);
        (time_frac * intensity).clamp(0.0, 1.0)
    } else {
        0.0_f32
    }
}

/// Build an authentic Q3A [`HudSnapshot`] from [`MpWorldClient`]'s predicted/snapshot
/// [`PlayerState`], returning `(snapshot, effective_time_ms, local_model_spec)`.
///
/// All timestamps (`powerups`, `pickup_time_ms`, `weapon_select_time_ms`, `match_time_ms`, and
/// `center_print` expiration) stay strictly in the cgame server-time domain (`effective_time`).
fn build_mp_hud_snapshot(
    mp: &MpWorldClient,
    console: &ConsoleState,
    fps: f32,
    icon_mode: HudIconMode,
    scoreboard_state: HudScoreboardState,
) -> Option<(HudSnapshot, i32, String)> {
    let cgame = mp.cgame();
    let ps = cgame
        .last_predicted_ps
        .as_ref()
        .or_else(|| cgame.snapshots.snap.as_ref().map(|s| &s.ps))?;
    let effective_time = if cgame.snapshots.time > 0 {
        cgame.snapshots.time
    } else {
        mp.last_frame_report()
            .map_or(ps.command_time, |report| report.render_time_ms)
    };

    let weapons = extract_mp_hud_weapons(mp, cgame, ps, effective_time);
    let is_spectator = ps.persistant[PERS_TEAM] == TEAM_SPECTATOR;
    let (score, score1, score2, fraglimit) = mp_hud_scores_and_limit(cgame, ps, console);
    let (pickup_name, pickup_icon_slot, pickup_time_ms) =
        cgame
            .pickup_banner
            .as_ref()
            .map_or((None, None, 0), |banner| {
                (
                    Some(banner.name.clone()),
                    mp_pickup_icon_slot(banner.item_index),
                    banner.start_time_ms,
                )
            });
    let center_print = cgame.active_center_print.as_ref().and_then(|banner| {
        let elapsed = effective_time.saturating_sub(banner.start_time_ms);
        (0..DEFAULT_CENTER_PRINT_TIME)
            .contains(&elapsed)
            .then(|| banner.text.clone())
    });

    let damage_flash_alpha = mp_hud_damage_flash_alpha(cgame, effective_time);
    let (crosshair_index, crosshair_size, crosshair_mode) = mp_hud_crosshair_config(console, ps);
    let crosshair_target = if crosshair_mode != CrosshairMode::Hidden
        && console.cvar_int("cg_drawCrosshairNames") != 0
        && console.cvar_int("cg_thirdPerson") == 0
        && (is_spectator || ps.stats[STAT_HEALTH] > 0)
    {
        cgame.active_crosshair_target(effective_time)
    } else {
        None
    };
    let local_model = mp_hud_local_model(cgame, ps, console);

    let hud_snap = HudSnapshot {
        health: ps.stats[STAT_HEALTH],
        armor: ps.stats[STAT_ARMOR],
        ammo: weapons.ammo,
        selected_weapon: weapons.selected_weapon,
        owned_weapons_mask: weapons.owned_weapons_mask,
        weapon_ammo: weapons.weapon_ammo,
        weapon_select_time_ms: cgame.weapon_select_time_ms,
        score,
        score1,
        score2,
        fraglimit,
        match_time_ms: effective_time
            .saturating_sub(cgame.level_start_time_ms)
            .max(0),
        fps,
        pickup_name,
        pickup_icon_slot,
        pickup_time_ms,
        damage_flash_alpha,
        hit_confirm_alpha: 0.0,
        center_print,
        crosshair_index,
        crosshair_size,
        crosshair_mode,
        icon_mode,
        draw_status: !is_spectator && console.cvar_int("cg_drawStatus") != 0,
        draw_fps: console.cvar_int("cg_drawFPS") != 0,
        draw_timer: console.cvar_int("cg_drawTimer") != 0,
        scoreboard_state,
        powerups: ps.powerups,
        recording_status: mp
            .demo_recording_status()
            .map(|(name, bytes)| format!("RECORDING {name}: {}k", bytes / 1024)),
        voip_meter: None,
        crosshair_target,
    };

    Some((hud_snap, effective_time, local_model))
}

/// Sync the server-authoritative multiplayer [`PlayerState`] into `session` so window HUD
/// telemetry, 3D audio listener origin, and weapon-selection helpers stay aligned with the server.
fn sync_mp_player_state_to_session(mp: &MpWorldClient, session: &mut GameplaySession) {
    let Some(ps) = mp.current_player_state().copied() else {
        return;
    };
    session.pm.ps = ps;
    session.last_ps_event_seq = ps.event_sequence;
    session.player = [ps.origin[0], ps.origin[1], ps.origin[2] - 24.0_f32];
    session.eye_height = 24.0_f32 + int_to_f32(ps.viewheight);
    let owned_mask = ps.stats[STAT_WEAPONS];
    for slot in WeaponSlot::ALL {
        let wp_id = slot.wp_id();
        let ammo = ps.ammo.get(wp_id).copied().unwrap_or(0);
        if (owned_mask & (1_i32 << wp_id)) != 0 {
            session.weapons.give_weapon_by_wp(wp_id, 0);
            session.weapons.set_ammo_for_slot(slot.index(), ammo);
        }
    }
    let active_wp = usize::from(mp.selected_wp_id());
    if let Some(slot) = WeaponSlot::from_wp_id(active_wp).or_else(|| {
        usize::try_from(ps.weapon)
            .ok()
            .and_then(WeaponSlot::from_wp_id)
    }) {
        session.selected_weapon = slot.index();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ioq3_renderer::gl_state::MockGl;

    #[test]
    fn maps_sdl_keys_to_q3_keycodes() {
        assert_eq!(q3_key_from_sym(27), Some(27));
        assert_eq!(q3_key_from_sym(i32::from(b'A')), Some(i32::from(b'a')));
        assert_eq!(q3_key_from_sym(0x4000_0052), Some(132));
        assert_eq!(q3_key_from_sym(0x4000_0051), Some(133));
        assert_eq!(q3_key_from_sym(0x4000_003A), Some(145));
        assert_eq!(q3_key_from_sym(0x4000_0058), Some(169));
        assert_eq!(q3_key_from_sym(0x4000_00E1), Some(138));
        assert_eq!(q3_key_from_sym(0x7fff_ffff), None);
    }

    #[test]
    fn maps_sdl_backspace_delete_and_console_keys() {
        assert_eq!(q3_key_from_sym(8), Some(127));
        assert_eq!(q3_key_from_sym(127), Some(140));
        assert_eq!(console_key_from_sym(8), Some(127));
        assert_eq!(console_key_from_sym(127), Some(140));
        assert_eq!(console_key_from_sym(0x4000_004C), Some(140));
        assert_eq!(console_key_from_sym(0x4000_0052), Some(132));
        assert_eq!(console_key_from_sym(0x4000_0058), Some(169));
        assert_eq!(console_key_from_sym(96), None);
        assert_eq!(console_columns(1280, 1.0), 158);
        assert_eq!(console_columns(640, 4.0), 20);
    }

    #[test]
    fn sdl_event_accessors_match_sdl2_layout() {
        let mut event = SdlEvent::default();
        event.data[16..20].copy_from_slice(&0x4000_0052_i32.to_ne_bytes());
        event.data[20..22].copy_from_slice(&0x0003_u16.to_ne_bytes());
        event.data[8..14].copy_from_slice(b"hello\0");
        assert_eq!(event.data_i32(20), 0x4000_0052);
        assert_eq!(event.data_u16(24), 0x0003);
        assert_eq!(event.text_bytes(), b"hello");
        assert_eq!(event.data_u8(12), b'h');
        assert_eq!(event.data_u8(17), 0);
    }

    #[test]
    fn maps_sdl_mouse_buttons() {
        assert_eq!(q3_mouse_key(1), Some(178));
        assert_eq!(q3_mouse_key(2), Some(180));
        assert_eq!(q3_mouse_key(3), Some(179));
        assert_eq!(q3_mouse_key(4), Some(181));
        assert_eq!(q3_mouse_key(5), Some(182));
        assert_eq!(q3_mouse_key(9), None);
    }

    struct RecordingUiRenderer {
        shaders: Vec<String>,
        pics: Vec<(f32, f32, f32, f32, QHandle)>,
        pic_colors: Vec<[f32; 4]>,
        current_color: [f32; 4],
    }

    impl Default for RecordingUiRenderer {
        fn default() -> Self {
            Self {
                shaders: Vec::new(),
                pics: Vec::new(),
                pic_colors: Vec::new(),
                current_color: [1.0, 1.0, 1.0, 1.0],
            }
        }
    }

    impl RecordingUiRenderer {
        fn shader_name(&self, handle: QHandle) -> Option<&str> {
            let idx = usize::try_from(handle.raw().checked_sub(1)?).ok()?;
            self.shaders.get(idx).map(String::as_str)
        }

        fn cursor_pics(&self) -> Vec<(f32, f32, f32, f32, QHandle)> {
            self.pics
                .iter()
                .copied()
                .filter(|pic| self.shader_name(pic.4).is_some_and(is_ui_cursor_shader))
                .collect()
        }

        fn assert_single_cursor_center_x(&self, expected_x: f32, context: &str) {
            let pics = self.cursor_pics();
            assert_eq!(
                pics.len(),
                1,
                "{context}: must render exactly one cursor quad"
            );
            let center_x = pics[0].0 + pics[0].2 * 0.5;
            assert!(
                (center_x - expected_x).abs() < 1e-3,
                "{context}: cursor center must be {expected_x}, got {center_x}"
            );
        }
    }

    impl RefExport for RecordingUiRenderer {
        fn begin_registration(&mut self) -> ioq3_renderer::GlConfig {
            ioq3_renderer::GlConfig::default()
        }
        fn register_model(&mut self, _name: &str) -> QHandle {
            QHandle::default()
        }
        fn register_skin(&mut self, _name: &str) -> QHandle {
            QHandle::default()
        }
        fn register_shader(&mut self, name: &str) -> QHandle {
            self.register_shader_no_mip(name)
        }
        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            if let Some(pos) = self.shaders.iter().position(|s| s == name) {
                return QHandle::new(i32::try_from(pos + 1).unwrap_or(1));
            }
            self.shaders.push(name.to_owned());
            QHandle::new(i32::try_from(self.shaders.len()).unwrap_or(1))
        }
        fn load_world(&mut self, _name: &str) {}
        fn end_registration(&mut self) {}
        fn clear_scene(&mut self) {}
        fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}
        fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[ioq3_renderer::PolyVert]) {}
        fn light_for_point(&self, _point: [f32; 3]) -> Option<ioq3_renderer::EntityLight> {
            None
        }
        fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
        fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
        }
        fn render_scene(&mut self, _refdef: &RefDef) {}
        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.current_color = rgba.unwrap_or([1.0, 1.0, 1.0, 1.0]);
        }
        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            _s1: f32,
            _t1: f32,
            _s2: f32,
            _t2: f32,
            shader: QHandle,
        ) {
            self.pics.push((x, y, w, h, shader));
            self.pic_colors.push(self.current_color);
        }
        fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}
        fn end_frame(&mut self) -> (i32, i32) {
            (0, 0)
        }
        fn mark_fragments(
            &self,
            _points: &[[f32; 3]],
            _projection: [f32; 3],
            _max_points: usize,
            _max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::MarkFragment>) {
            (Vec::new(), Vec::new())
        }
        fn lerp_tag(
            &self,
            _model: QHandle,
            _start_frame: i32,
            _end_frame: i32,
            _frac: f32,
            _tag_name: &str,
        ) -> Option<ioq3_renderer::Orientation> {
            None
        }
        fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            None
        }
        fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}
        fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
            true
        }
    }

    #[test]
    fn ui_cursor_widescreen_1920x1080_moves_past_4_3_bounds_and_suppresses_sidebar_clicks() {
        let (xscale, yscale, bias) = ui_virtual_transform(1920, 1080);
        assert!(
            (xscale - 2.25).abs() < 1e-5
                && (yscale - 2.25).abs() < 1e-5
                && (bias - 240.0).abs() < 1e-4,
            "1920x1080 transform must match UI_Init (xscale=yscale=2.25, bias=240), got ({xscale}, {yscale}, {bias})"
        );

        let mut cursor = UiCursorState::centered(1920, 1080);
        assert_eq!(cursor.vm_pos(), (320, 240));
        assert!(
            (cursor.screen_pos().0 - 960.0).abs() < 1e-4
                && (cursor.screen_pos().1 - 540.0).abs() < 1e-4,
            "centered cursor must start at exact screen center (960, 540), got {:?}",
            cursor.screen_pos()
        );
        assert!(
            cursor.is_inside_menu_area(),
            "center of 1920x1080 must be inside 4:3 menu bounds"
        );
        assert_eq!(cursor.menu_x_bounds(), (240.0, 1680.0));

        // Move all the way to x = 0 (far past left 4:3 border at x = 240).
        cursor.move_delta(-1500, 0);
        assert!(
            (cursor.screen_pos().0 - 0.0).abs() < 1e-4,
            "left clamp must reach pixel 0, got {:?}",
            cursor.screen_pos()
        );
        assert!(
            !cursor.is_inside_menu_area(),
            "cursor at x = 0 must be outside 4:3 bounds so clicks are suppressed"
        );
        assert_eq!(cursor.desired_vm_coords(), (0, 240));
        let (draw_x, draw_y) = cursor.cursor_draw_origin(72.0, 72.0);
        assert!(
            (draw_x - (-36.0)).abs() < 1e-4 && (draw_y - 504.0).abs() < 1e-4,
            "cursor draw origin at x=0 must center 72x72 quad on (0, 540), got ({draw_x}, {draw_y})"
        );

        // Check exact left border transition (239 outside vs 240 inside).
        cursor.move_delta(239, 0);
        assert!(
            !cursor.is_inside_menu_area(),
            "x = 239 must remain outside left 4:3 boundary (240)"
        );
        cursor.move_delta(1, 0);
        assert!(
            cursor.is_inside_menu_area(),
            "x = 240 must be inside left 4:3 boundary"
        );
        assert_eq!(cursor.desired_vm_coords(), (0, 240));

        // Move all the way to x = 1919 (far past right 4:3 border at x = 1680).
        cursor.move_delta(2500, 0);
        assert!(
            (cursor.screen_pos().0 - 1919.0).abs() < 1e-4,
            "right clamp must reach pixel 1919, got {:?}",
            cursor.screen_pos()
        );
        assert!(
            !cursor.is_inside_menu_area(),
            "cursor at x = 1919 must be outside 4:3 bounds so clicks are suppressed"
        );
        assert_eq!(cursor.desired_vm_coords(), (640, 240));

        // Check exact right border transition (1681 outside vs 1680 inside).
        cursor.move_delta(-238, 0);
        assert!(
            (cursor.screen_pos().0 - 1681.0).abs() < 1e-4 && !cursor.is_inside_menu_area(),
            "x = 1681 must remain outside right 4:3 boundary (1680)"
        );
        cursor.move_delta(-1, 0);
        assert!(
            (cursor.screen_pos().0 - 1680.0).abs() < 1e-4 && cursor.is_inside_menu_area(),
            "x = 1680 must be inside right 4:3 boundary"
        );

        // Return to exact center: zero drift between screen position and VM coordinates.
        cursor.move_delta(-720, 0);
        assert!(
            (cursor.screen_pos().0 - 960.0).abs() < 1e-4,
            "returning from right edge must land exactly on x = 960, got {:?}",
            cursor.screen_pos()
        );
        assert_eq!(cursor.desired_vm_coords(), (320, 240));

        // Resizing window down clamps cursor into new bounds cleanly.
        cursor.move_delta(900, 500);
        cursor.resize(1280, 720);
        assert!(
            cursor.screen_pos().0 <= 1279.0 && cursor.screen_pos().1 <= 719.0,
            "resize(1280, 720) must clamp cursor into new viewport, got {:?}",
            cursor.screen_pos()
        );
    }

    #[test]
    fn ui_cursor_4_3_1024x768_matches_vanilla_q3() {
        let (xscale, yscale, bias) = ui_virtual_transform(1024, 768);
        assert!(
            (xscale - 1.6).abs() < 1e-5 && (yscale - 1.6).abs() < 1e-5 && bias.abs() < 1e-5,
            "4:3 1024x768 must have zero bias and uniform 1.6 scale, got ({xscale}, {yscale}, {bias})"
        );

        let mut cursor = UiCursorState::centered(1024, 768);
        assert_eq!(cursor.menu_x_bounds(), (0.0, 1024.0));
        assert!(
            cursor.is_inside_menu_area(),
            "center of 4:3 screen must be inside menu area"
        );

        cursor.move_delta(-1000, -1000);
        assert!(
            cursor.is_inside_menu_area(),
            "top-left corner on 4:3 must be inside menu area"
        );
        assert_eq!(cursor.desired_vm_coords(), (0, 0));

        cursor.move_delta(2000, 2000);
        assert!(
            cursor.is_inside_menu_area(),
            "bottom-right corner on 4:3 must be inside menu area"
        );
        assert_eq!(cursor.desired_vm_coords(), (639, 479));
    }

    fn load_stock_ui_qvm(basedir: &Path, paks: &PakSet) -> Vec<u8> {
        let pak8_path = basedir.join("pak8.pk3");
        if pak8_path.is_file() {
            PakSet::read_file_from_pk3(&pak8_path, "vm/ui.qvm")
                .expect("read stock vm/ui.qvm")
                .expect("stock vm/ui.qvm missing in pak8.pk3")
        } else {
            paks.read_file("vm/ui.qvm")
                .expect("read vm/ui.qvm")
                .expect("vm/ui.qvm missing")
        }
    }

    #[test]
    fn ui_cursor_real_ui_qvm_widescreen_zero_drift_and_draw_replacement() {
        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real UI cursor integration test: assets directory missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let gl_config = UiGlConfig {
            vid_width: 1920,
            vid_height: 1080,
            window_aspect: 1920.0 / 1080.0,
            ..UiGlConfig::default()
        };
        let stock_qvm = load_stock_ui_qvm(basedir, &paks);
        let raw_runtime = UiVmRuntime::new(&stock_qvm, &paks).expect("open stock vm/ui.qvm");
        let mut runtime = initialize_ui_runtime(raw_runtime, gl_config, None, UIMENU_MAIN)
            .expect("initialize stock vm/ui.qvm");
        let mut cursor = UiCursorState::centered(1920, 1080);
        let mut ui_assets = UiAssetCache::new();
        let mut renderer = RecordingUiRenderer::default();
        let white_shader = renderer.register_shader_no_mip("white");

        // Initial refresh at center (960, 540).
        assert_eq!(runtime.refresh(1000), Ok(0));
        cursor.observe_vm_draws(&runtime);
        assert_eq!(cursor.vm_pos(), (320, 240));
        assert!(
            (cursor.screen_pos().0 - 960.0).abs() < 1e-4,
            "initial refresh must keep cursor at screen center 960"
        );

        // Sweep all the way to the left edge x = 0 (outside 4:3 box [240..1680]).
        cursor.move_delta(-960, 0);
        assert_eq!(cursor.sync_to_vm(&mut runtime), Ok(true));
        assert_eq!(runtime.refresh(1016), Ok(0));
        cursor.observe_vm_draws(&runtime);
        assert!(
            (cursor.screen_pos().0 - 0.0).abs() < 1e-4,
            "observe_vm_draws must NOT pull cursor back into 4:3 box when VM clamps at 0; got {:?}",
            cursor.screen_pos()
        );
        assert_eq!(cursor.vm_pos(), (0, 240));
        assert!(
            !cursor.is_inside_menu_area(),
            "cursor at x = 0 must be outside 4:3 menu bounds"
        );

        // Verify draw_ui_layer replaces ui.qvm's clamped cursor draw call with true x = 0 center.
        ensure_ui_assets(&runtime, &mut renderer, &mut ui_assets);
        renderer.pics.clear();
        draw_ui_layer(&runtime, &ui_assets, white_shader, &cursor, &mut renderer);
        renderer.assert_single_cursor_center_x(0.0, "left widescreen bar");

        // Sweep all the way to the right edge x = 1919.
        cursor.move_delta(2500, 0);
        assert_eq!(cursor.sync_to_vm(&mut runtime), Ok(true));
        assert_eq!(runtime.refresh(1032), Ok(0));
        cursor.observe_vm_draws(&runtime);
        assert!(
            (cursor.screen_pos().0 - 1919.0).abs() < 1e-4,
            "cursor must reach x = 1919 in right widescreen bar, got {:?}",
            cursor.screen_pos()
        );
        assert_eq!(cursor.vm_pos(), (640, 240));

        renderer.pics.clear();
        draw_ui_layer(&runtime, &ui_assets, white_shader, &cursor, &mut renderer);
        renderer.assert_single_cursor_center_x(1919.0, "right widescreen bar");

        // Return inside the 4:3 menu region and verify ZERO drift between rendered cursor and ui.qvm!
        cursor.move_delta(-959, 0);
        assert_eq!(cursor.sync_to_vm(&mut runtime), Ok(true));
        assert_eq!(runtime.refresh(1048), Ok(0));
        cursor.observe_vm_draws(&runtime);
        let vm_cursor_draw = runtime
            .host
            .draws
            .iter()
            .rev()
            .find(|d| {
                runtime
                    .host
                    .shader_name(d.shader)
                    .is_some_and(is_ui_cursor_shader)
            })
            .expect("ui.qvm cursor draw present");
        let vm_center_x = vm_cursor_draw.x + vm_cursor_draw.w * 0.5;
        assert!(
            (vm_center_x - 960.0).abs() < 1e-3 && (cursor.screen_pos().0 - 960.0).abs() < 1e-3,
            "returning to center must have zero drift: vm_center_x={vm_center_x}, host_x={}",
            cursor.screen_pos().0
        );

        // Opening in-game menu warps uis.cursorx/y to (319, 80); observe_vm_draws picks it up.
        assert_eq!(runtime.set_active_menu(UIMENU_INGAME), Ok(0));
        assert_eq!(runtime.refresh(1064), Ok(0));
        cursor.observe_vm_draws(&runtime);
        assert_eq!(
            cursor.vm_pos(),
            (UI_INGAME_CURSOR_X, UI_INGAME_CURSOR_Y),
            "observe_vm_draws must detect UI_InGameMenu cursor warp to (319, 80)"
        );

        // When menu is closed (UIMENU_NONE / KEYCATCH_UI == 0), no cursor is drawn at all.
        assert_eq!(runtime.set_active_menu(UIMENU_NONE), Ok(0));
        assert_eq!(runtime.refresh(1080), Ok(0));
        renderer.pics.clear();
        draw_ui_layer(&runtime, &ui_assets, white_shader, &cursor, &mut renderer);
        assert!(
            renderer.pics.is_empty(),
            "closing UI menu must emit zero draws and zero cursor quads"
        );
    }

    #[test]
    fn computes_q3_axis_and_fov_and_spawns_scene_entities() {
        let axis = q3_axis_from_angles(0.0, 0.0, 0.0);
        assert!((axis[0][0] - 1.0).abs() < 1e-5);
        assert!((axis[1][1] - 1.0).abs() < 1e-5);
        assert!((axis[2][2] - 1.0).abs() < 1e-5);

        let (fx, fy) = crate::view_bob::calc_fov_xy(90.0, 1280, 720);
        assert!(
            (fx - 106.26).abs() < 0.05 && (fy - 73.74).abs() < 0.05,
            "16:9 default cg_fov=90 must produce Hor+ (106.26, 73.74), got ({fx}, {fy})"
        );

        assert!(!is_visible_brush_classname("worldspawn"));
        assert!(!is_visible_brush_classname("trigger_push"));
        assert!(is_visible_brush_classname("func_bobbing"));
        assert!(is_visible_brush_classname("func_door"));

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let entities = build_scene_entities(
            r#"
            { "classname" "worldspawn" }
            { "classname" "info_player_deathmatch" "origin" "10 20 30" "angle" "90" }
            { "classname" "func_bobbing" "model" "*1" "height" "16" }
            { "classname" "trigger_push" "model" "*2" }
            { "classname" "misc_portal_surface" "origin" "0 0 0" }
            "#,
            GT_FFA,
            &mut renderer,
        );
        let spawn = entities.spawn.expect("spawn found");
        assert_eq!(spawn.origin, [10.0, 20.0, 30.0]);
        assert!((spawn.yaw - 90.0).abs() < 1e-5);
        assert_eq!(entities.brushes.len(), 1);
        assert_eq!(entities.portals.len(), 1);
    }

    #[test]
    fn weapon_wheel_cycles_through_owned_slots_only() {
        let weapons = WeaponSystem::starter_loadout();
        assert_eq!(cycle_owned_weapon(&weapons, 0, WeaponScrollDir::Next), 1);
        assert_eq!(cycle_owned_weapon(&weapons, 1, WeaponScrollDir::Next), 0);
        assert_eq!(cycle_owned_weapon(&weapons, 0, WeaponScrollDir::Prev), 1);
    }

    #[test]
    fn live_movement_usercmd_matches_q3_cl_run_and_shift_walk_behavior() {
        use ioq3_game::bg_pmove::BUTTON_WALKING;

        let keybinds = ClientKeyBinds::with_q3_defaults();
        let mut keys = vec![0_u8; 300];
        keys[SDL_SCANCODE_W] = 1;
        keys[SDL_SCANCODE_D] = 1;

        // Default cl_run = 1, Shift NOT held -> running (127, !BUTTON_WALKING)
        let cmd_run_default = build_movement_usercmd(&MovementInput {
            server_time: 100,
            pitch: 0.0,
            yaw: 0.0,
            firing: false,
            input_captured: false,
            run_mode: RunMode::AlwaysRun,
            keys: &keys,
            keybinds: &keybinds,
        });
        assert_eq!(cmd_run_default.forward_move, 127);
        assert_eq!(cmd_run_default.right_move, 127);
        assert_eq!(cmd_run_default.buttons & BUTTON_WALKING, 0);

        // Default cl_run = 1, Left Shift HELD -> walking (64, BUTTON_WALKING)
        keys[SDL_SCANCODE_LSHIFT] = 1;
        let cmd_walk_left = build_movement_usercmd(&MovementInput {
            server_time: 116,
            pitch: 0.0,
            yaw: 0.0,
            firing: false,
            input_captured: false,
            run_mode: RunMode::AlwaysRun,
            keys: &keys,
            keybinds: &keybinds,
        });
        assert_eq!(cmd_walk_left.forward_move, 64);
        assert_eq!(cmd_walk_left.right_move, 64);
        assert_ne!(cmd_walk_left.buttons & BUTTON_WALKING, 0);

        // cl_run = 0, Left Shift HELD -> running (127, !BUTTON_WALKING)
        let cmd_run_when_cl_run_zero = build_movement_usercmd(&MovementInput {
            server_time: 132,
            pitch: 0.0,
            yaw: 0.0,
            firing: false,
            input_captured: false,
            run_mode: RunMode::WalkDefault,
            keys: &keys,
            keybinds: &keybinds,
        });
        assert_eq!(cmd_run_when_cl_run_zero.forward_move, 127);
        assert_eq!(cmd_run_when_cl_run_zero.right_move, 127);
        assert_eq!(cmd_run_when_cl_run_zero.buttons & BUTTON_WALKING, 0);

        // cl_run = 0, Shift NOT held -> walking (64, BUTTON_WALKING)
        keys[SDL_SCANCODE_LSHIFT] = 0;
        let cmd_walk_when_cl_run_zero = build_movement_usercmd(&MovementInput {
            server_time: 148,
            pitch: 0.0,
            yaw: 0.0,
            firing: false,
            input_captured: false,
            run_mode: RunMode::WalkDefault,
            keys: &keys,
            keybinds: &keybinds,
        });
        assert_eq!(cmd_walk_when_cl_run_zero.forward_move, 64);
        assert_eq!(cmd_walk_when_cl_run_zero.right_move, 64);
        assert_ne!(cmd_walk_when_cl_run_zero.buttons & BUTTON_WALKING, 0);

        // Right Shift also triggers walking when cl_run = 1
        keys[SDL_SCANCODE_RSHIFT] = 1;
        let cmd_walk_right = build_movement_usercmd(&MovementInput {
            server_time: 164,
            pitch: 0.0,
            yaw: 0.0,
            firing: false,
            input_captured: false,
            run_mode: RunMode::AlwaysRun,
            keys: &keys,
            keybinds: &keybinds,
        });
        assert_eq!(cmd_walk_right.forward_move, 64);
        assert_ne!(cmd_walk_right.buttons & BUTTON_WALKING, 0);
    }

    struct FlatFloorPmoveHost;

    impl PmoveHost for FlatFloorPmoveHost {
        fn trace(
            &mut self,
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            _maxs: [f32; 3],
            _pass: i32,
            _mask: i32,
        ) -> (TraceResult, i32) {
            let floor_z = -mins[2];
            if end[2] < floor_z && start[2] >= floor_z - 0.5 {
                let denom = start[2] - end[2];
                let fraction = if denom.abs() > 1e-6 {
                    ((start[2] - floor_z) / denom).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mut trace = TraceResult {
                    fraction,
                    endpos: [
                        start[0] + (end[0] - start[0]) * fraction,
                        start[1] + (end[1] - start[1]) * fraction,
                        floor_z,
                    ],
                    ..TraceResult::default()
                };
                trace.plane.normal = [0.0, 0.0, 1.0];
                (trace, ENTITYNUM_WORLD)
            } else {
                (
                    TraceResult {
                        fraction: 1.0,
                        endpos: end,
                        ..TraceResult::default()
                    },
                    ENTITYNUM_NONE,
                )
            }
        }

        fn point_contents(&mut self, _point: [f32; 3], _pass: i32) -> i32 {
            0
        }
    }

    fn simulate_ground_movement(speed_mod: SpeedModifier) -> (f32, usize) {
        use ioq3_game::bg_public::{EV_FOOTSTEP, EV_FOOTSTEP_METAL};

        let keybinds = ClientKeyBinds::with_q3_defaults();
        let mut keys = vec![0_u8; 300];
        keys[SDL_SCANCODE_W] = 1;
        if speed_mod == SpeedModifier::Held {
            keys[SDL_SCANCODE_LSHIFT] = 1;
        }
        let mut pm = Pmove {
            ps: PlayerState {
                origin: [0.0, 0.0, 24.0],
                gravity: 800,
                speed: PLAYER_BASE_SPEED,
                viewheight: 26,
                ..PlayerState::default()
            },
            tracemask: PLAYER_MASK,
            ..Pmove::default()
        };
        pm.ps.stats[STAT_HEALTH] = 100;
        pm.ps.pm_type = PM_NORMAL;

        let mut footsteps = 0_usize;
        let mut seen_seq = pm.ps.event_sequence;
        for step in 1_i32..=60 {
            pm.cmd = build_movement_usercmd(&MovementInput {
                server_time: step * 16,
                pitch: 0.0,
                yaw: 0.0,
                firing: false,
                input_captured: false,
                run_mode: RunMode::AlwaysRun,
                keys: &keys,
                keybinds: &keybinds,
            });
            pmove(&mut pm, &mut FlatFloorPmoveHost);
            while seen_seq < pm.ps.event_sequence {
                let slot = usize::try_from(seen_seq & 1).unwrap_or(0);
                let ev = pm.ps.events[slot] & !0x300;
                if ev == EV_FOOTSTEP || ev == EV_FOOTSTEP_METAL {
                    footsteps += 1;
                }
                seen_seq += 1;
            }
        }
        let speed = pm.ps.velocity[0].hypot(pm.ps.velocity[1]);
        (speed, footsteps)
    }

    #[test]
    fn pmove_walks_slower_and_silences_footsteps_when_shift_held() {
        let (run_speed, run_footsteps) = simulate_ground_movement(SpeedModifier::Released);
        let (walk_speed, walk_footsteps) = simulate_ground_movement(SpeedModifier::Held);

        assert!(
            (run_speed - 320.0).abs() < 5.0,
            "running speed should reach ~320 u/s, got {run_speed}"
        );
        assert!(
            (walk_speed - 161.3).abs() < 5.0,
            "walking speed with Shift held should be ~161.3 u/s (320 * 64 / 127), got {walk_speed}"
        );
        assert!(
            walk_speed < run_speed * 0.6,
            "holding Shift must slow movement down (walk={walk_speed}, run={run_speed})"
        );
        assert!(
            run_footsteps > 0,
            "running must produce footstep events, got {run_footsteps}"
        );
        assert_eq!(
            walk_footsteps, 0,
            "walking with Shift held (BUTTON_WALKING) must suppress footstep events"
        );
    }

    #[test]
    fn drain_ui_sounds_plays_real_ui_qvm_menu_audio_into_client_mixer() {
        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real UI audio integration test: assets directory missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let gl_config = UiGlConfig {
            vid_width: 1280,
            vid_height: 720,
            window_aspect: 1280.0 / 720.0,
            ..UiGlConfig::default()
        };
        let mut runtime = open_ui_runtime(&paks, gl_config).expect("open vm/ui.qvm runtime");
        let mut audio = ClientAudio::open_headless(Some(&paks));
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

        // Refresh emits menu_in_sound; draining plays it into ClientAudio.
        assert_eq!(runtime.refresh(1000), Ok(0));
        drain_ui_sounds(&mut runtime, &mut audio, &paks);
        assert!(
            audio.sound().active_channel_count() >= 1,
            "entering main menu should start at least one local audio channel"
        );
        audio.update([0.0; 3], axis, 0.05);
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "main menu enter sound must mix non-silent PCM"
        );

        // Arrow navigation emits menu_move_sound; draining plays it immediately.
        audio.stop_all();
        assert_eq!(runtime.key_event(133, 1), Ok(0));
        assert_eq!(runtime.key_event(133, 0), Ok(0));
        drain_ui_sounds(&mut runtime, &mut audio, &paks);
        assert_eq!(
            audio.sound().active_channel_count(),
            1,
            "DOWNARROW should queue exactly one menu_move_sound channel"
        );
        audio.update([0.0; 3], axis, 0.05);
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "menu_move_sound must mix non-silent PCM"
        );
    }

    #[test]
    fn parses_worldspawn_music_single_intro_loop_and_missing() {
        // Missing "music" key returns None.
        assert_eq!(
            parse_worldspawn_music(r#"{ "classname" "worldspawn" "message" "Arena Gate" }"#),
            None
        );

        // Empty "music" key returns None.
        assert_eq!(
            parse_worldspawn_music(r#"{ "classname" "worldspawn" "music" "   " }"#),
            None
        );

        // Single track with Windows backslash (as in real Q3A q3dm1.bsp) normalizes to '/'.
        assert_eq!(
            parse_worldspawn_music(
                r#"{ "classname" "worldspawn" "music" "music\sonic5.wav" "message" "Arena Gate" }"#
            ),
            Some(("music/sonic5.wav".to_owned(), String::new()))
        );

        // Intro + loop two-token specification.
        assert_eq!(
            parse_worldspawn_music(
                r#"{ "classname" "worldspawn" "music" "music/fla22k_02_intro.wav music/fla22k_02_loop.wav" }"#
            ),
            Some((
                "music/fla22k_02_intro.wav".to_owned(),
                "music/fla22k_02_loop.wav".to_owned()
            ))
        );

        // Non-worldspawn entity with a "music" key is ignored.
        assert_eq!(
            parse_worldspawn_music(
                r#"
                { "classname" "worldspawn" "message" "Silent Map" }
                { "classname" "target_speaker" "music" "music/sonic1.wav" }
                "#
            ),
            None
        );
    }

    #[test]
    fn ui_host_cvar_sync_preserves_console_r_picmip_edits() {
        let mut console = ConsoleState::new();
        let mut host = UiVmHost::new();

        // Initial console -> host sync copies `r_picmip = "0"` without marking it VM-dirty.
        sync_console_cvars_to_host(&console, &mut host);
        assert_eq!(
            host.cvars.get("r_picmip").map(|c| c.integer),
            Some(0),
            "host should receive initial console r_picmip"
        );

        // User enters `/r_picmip 5` in console while UI host still holds `"0"`.
        console.execute_line("/r_picmip 5");
        assert_eq!(console.cvar_int("r_picmip"), 5);

        // Frame-start host -> console sync MUST NOT clobber console's `/r_picmip 5` back to `0`!
        sync_host_cvars_to_console(&mut host, &mut console);
        assert_eq!(
            console.cvar_int("r_picmip"),
            5,
            "stale UiVmHost cvars must not overwrite interactive console r_picmip edits"
        );

        // Subsequent console -> host sync pushes `r_picmip = 5` into the UI host cleanly.
        sync_console_cvars_to_host(&console, &mut host);
        assert_eq!(host.cvars.get("r_picmip").map(|c| c.integer), Some(5));
    }

    #[test]
    fn build_ui_gl_config_and_format_gfxinfo_populate_all_driver_fields() {
        let driver = GlDriverInfo {
            vendor: "Mesa".to_owned(),
            renderer: "llvmpipe (LLVM 18.1, 256 bits)".to_owned(),
            version: "4.5 (Compatibility Profile) Mesa 24.2".to_owned(),
            extensions: "GL_ARB_multitexture GL_ARB_texture_compression GL_EXT_texture_compression_s3tc GL_EXT_texture_env_add"
                .to_owned(),
            max_texture_size: 16_384,
            max_texture_units: 8,
        };
        let pixel_format = SdlPixelFormat {
            red_bits: 8,
            green_bits: 8,
            blue_bits: 8,
            alpha_bits: 8,
            depth_bits: 24,
            stencil_bits: 8,
            stereo_enabled: false,
        };

        let cfg = build_ui_gl_config(driver, pixel_format, 1280, 720, WindowDisplayMode::Windowed);
        assert_eq!(cfg.vendor_string, "Mesa");
        assert_eq!(cfg.renderer_string, "llvmpipe (LLVM 18.1, 256 bits)");
        assert_eq!(cfg.version_string, "4.5 (Compatibility Profile) Mesa 24.2");
        assert_eq!(cfg.max_texture_size, 16_384);
        assert_eq!(cfg.num_texture_units, 8);
        assert_eq!(cfg.color_bits, 32);
        assert_eq!(cfg.depth_bits, 24);
        assert_eq!(cfg.stencil_bits, 8);
        assert_eq!(cfg.driver_type, 0);
        assert_eq!(cfg.hardware_type, 0);
        assert!(cfg.device_supports_gamma, "gamma support enabled");
        assert_eq!(cfg.texture_compression, 2, "TC_S3TC_ARB detected");
        assert!(
            cfg.texture_env_add_available,
            "GL_EXT_texture_env_add detected"
        );
        assert_eq!(cfg.vid_width, 1280);
        assert_eq!(cfg.vid_height, 720);
        assert!((cfg.window_aspect - (1280.0 / 720.0)).abs() < 1e-6);
        assert!(!cfg.is_fullscreen, "windowed flag preserved");

        let report = format_gfxinfo(&cfg);
        assert!(
            report.contains("GL_VENDOR: Mesa\n"),
            "gfxinfo includes vendor: {report}"
        );
        assert!(
            report.contains("GL_RENDERER: llvmpipe (LLVM 18.1, 256 bits)\n"),
            "gfxinfo includes renderer: {report}"
        );
        assert!(
            report.contains("GL_MAX_TEXTURE_SIZE: 16384\n"),
            "gfxinfo includes max texture size: {report}"
        );
        assert!(
            report.contains("PIXELFORMAT: color(32-bits) Z(24-bit) stencil(8-bits)\n"),
            "gfxinfo includes pixelformat: {report}"
        );
        assert!(
            report.contains("MODE: 1280 x 720 windowed hz:N/A\n"),
            "gfxinfo includes mode: {report}"
        );
    }

    #[test]
    fn resolve_video_mode_matches_authentic_ioq3_table_and_special_modes() {
        let expected: [(i32, (i32, i32)); 12] = [
            (0, (320, 240)),
            (1, (400, 300)),
            (2, (512, 384)),
            (3, (640, 480)),
            (4, (800, 600)),
            (5, (960, 720)),
            (6, (1024, 768)),
            (7, (1152, 864)),
            (8, (1280, 1024)),
            (9, (1600, 1200)),
            (10, (2048, 1536)),
            (11, (856, 480)),
        ];
        for (mode, (w, h)) in expected {
            assert_eq!(
                resolve_video_mode(mode, 1280, 720, 1920, 1080),
                (w, h),
                "r_mode {mode} must resolve to {w}x{h}"
            );
            assert_eq!(
                video_mode_for_dimensions(w, h),
                mode,
                "{w}x{h} must map back to builtin r_mode {mode}"
            );
        }

        // Custom mode (-1) uses r_customwidth x r_customheight, with minimum 320x240 / fallback 640x480.
        assert_eq!(resolve_video_mode(-1, 1280, 720, 1920, 1080), (1280, 720));
        assert_eq!(resolve_video_mode(-1, 100, 100, 1920, 1080), (320, 240));
        assert_eq!(resolve_video_mode(-1, 0, 720, 1920, 1080), (640, 480));
        assert_eq!(video_mode_for_dimensions(1280, 720), -1);

        // Desktop mode (-2) uses desktop dimensions or 640x480 fallback when unavailable.
        assert_eq!(resolve_video_mode(-2, 1280, 720, 2560, 1440), (2560, 1440));
        assert_eq!(resolve_video_mode(-2, 1280, 720, 0, 0), (640, 480));

        // Out-of-range modes fall back to R_MODE_FALLBACK (640x480).
        assert_eq!(resolve_video_mode(-3, 1280, 720, 1920, 1080), (640, 480));
        assert_eq!(resolve_video_mode(12, 1280, 720, 1920, 1080), (640, 480));
    }

    #[test]
    fn mouse_look_honors_m_pitch_inversion_m_yaw_and_freelook() {
        // Normal vertical mouse look (positive m_pitch = +0.022): positive dy pitches down (+).
        let (yaw, pitch) =
            apply_mouse_look(90.0, 0.0, 10, 20, 5.0, 0.022, 0.022, FreelookMode::Enabled);
        assert!((yaw - (90.0 - 10.0 * 5.0 * 0.022)).abs() < 1e-4);
        assert!((pitch - (20.0 * 5.0 * 0.022)).abs() < 1e-4);

        // Inverted mouse (negative m_pitch = -0.022 from Setup -> Controls -> Invert Mouse):
        // positive dy pitches up (-).
        let (inv_yaw, inv_pitch) =
            apply_mouse_look(90.0, 0.0, 10, 20, 5.0, 0.022, -0.022, FreelookMode::Enabled);
        assert!((inv_yaw - yaw).abs() < 1e-4);
        assert!((inv_pitch + pitch).abs() < 1e-4);

        // Pitch clamps cleanly to [-89, 89].
        let (_, max_pitch) =
            apply_mouse_look(0.0, 80.0, 0, 500, 5.0, 0.022, 0.022, FreelookMode::Enabled);
        assert!((max_pitch - 89.0).abs() < 1e-4);
        let (_, min_pitch) = apply_mouse_look(
            0.0,
            -80.0,
            0,
            500,
            5.0,
            0.022,
            -0.022,
            FreelookMode::Enabled,
        );
        assert!((min_pitch + 89.0).abs() < 1e-4);

        // cl_freelook = 0 keeps pitch fixed while still turning yaw.
        let (no_fl_yaw, no_fl_pitch) = apply_mouse_look(
            45.0,
            12.0,
            10,
            50,
            5.0,
            0.044,
            0.022,
            FreelookMode::Disabled,
        );
        assert!((no_fl_yaw - (45.0 - 10.0 * 5.0 * 0.044)).abs() < 1e-4);
        assert!((no_fl_pitch - 12.0).abs() < 1e-4);
    }

    #[test]
    fn cg_autoswitch_controls_weapon_selection_on_pickup() {
        let rocket_pickup = PickedUpItem {
            world_item_index: 0,
            item_index: 0,
            classname: "weapon_rocketlauncher",
            pickup_name: "Rocket Launcher",
            icon: "icons/iconw_rocket",
            category: ItemCategory::Weapon,
            tag: i32::try_from(WeaponSlot::RocketLauncher.wp_id()).unwrap_or(5),
            pickup_sound: "sound/misc/w_pkup.wav",
            respawn_seconds: 5,
        };
        let mg_pickup = PickedUpItem {
            classname: "weapon_machinegun",
            pickup_name: "Machinegun",
            tag: i32::try_from(WeaponSlot::Machinegun.wp_id()).unwrap_or(2),
            ..rocket_pickup
        };
        let ammo_pickup = PickedUpItem {
            classname: "ammo_rockets",
            pickup_name: "Rockets",
            category: ItemCategory::Ammo,
            ..rocket_pickup
        };

        let start_slot = WeaponSlot::Machinegun.index();
        // cg_autoswitch = 1 switches immediately to non-machinegun weapons.
        assert_eq!(
            select_weapon_on_pickup(&rocket_pickup, start_slot, AutoswitchMode::Enabled),
            Some(WeaponSlot::RocketLauncher.index())
        );
        // cg_autoswitch = 0 never switches weapons on pickup.
        assert_eq!(
            select_weapon_on_pickup(&rocket_pickup, start_slot, AutoswitchMode::Disabled),
            None
        );
        // Machinegun pickups never autoswitch (authentic Q3A CG_ItemPickup).
        assert_eq!(
            select_weapon_on_pickup(
                &mg_pickup,
                WeaponSlot::Shotgun.index(),
                AutoswitchMode::Enabled
            ),
            None
        );
        // Ammo pickups never autoswitch.
        assert_eq!(
            select_weapon_on_pickup(&ammo_pickup, start_slot, AutoswitchMode::Enabled),
            None
        );

        // Even with cg_autoswitch = 0, sync_pickup_into_weapons still grants the weapon & ammo.
        let mut weapons = WeaponSystem::new();
        assert!(!weapons.owns_slot(WeaponSlot::RocketLauncher.index()));
        let mut ps = PlayerState::default();
        ps.ammo[WeaponSlot::RocketLauncher.wp_id()] = 10;
        sync_pickup_into_weapons(&rocket_pickup, &ps, &mut weapons);
        assert!(weapons.owns_slot(WeaponSlot::RocketLauncher.index()));
        assert_eq!(
            weapons.ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            10
        );
    }

    fn make_test_session(now_i32: i32) -> GameplaySession {
        let weapons = WeaponSystem::all_weapons();
        let bots = BotArena::from_map(
            r#"
            { "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }
            { "classname" "info_player_deathmatch" "origin" "512 0 24" "angle" "180" }
            "#,
            0,
            2.0,
            now_i32,
        );
        let mut pm = Pmove {
            ps: PlayerState {
                origin: [0.0, 0.0, 24.0],
                gravity: 800,
                speed: PLAYER_BASE_SPEED,
                client_num: 0,
                viewheight: DEFAULT_VIEWHEIGHT_I32,
                command_time: now_i32,
                ..PlayerState::default()
            },
            tracemask: PLAYER_MASK,
            ..Pmove::default()
        };
        pm.ps.pm_type = PM_NORMAL;
        pm.ps.stats[STAT_HEALTH] = DEFAULT_MAX_HEALTH;
        pm.ps.stats[STAT_MAX_HEALTH] = DEFAULT_MAX_HEALTH;
        pm.ps.stats[STAT_ARMOR] = 50;
        let selected_weapon = WeaponSlot::RocketLauncher.index();
        sync_weapons_to_player_state(&weapons, selected_weapon, &mut pm.ps);

        let mut view_state = CgViewState::new();
        view_state.seed_player_state(&pm.ps);

        GameplaySession {
            player: [0.0, 0.0, 0.0],
            eye_height: PLAYER_EYE_HEIGHT,
            pm,
            yaw: 45.0,
            pitch: 10.0,
            roll: 0.0,
            selected_weapon,
            weapon_select_time_ms: 0,
            weapons,
            weapon_anim: ViewWeaponAnimState::new(),
            view_state,
            bots,
            god_mode: false,
            notarget: false,
            zoomed: false,
            noclip: NoclipMode::Disabled,
            death_state: PlayerDeathState::Alive,
            death_sound_index: 0,
            timers: ClientTimers::new(now_i32),
            last_timer_ms: now_i32,
            scoreboard: ScoreboardState::new(),
            score: 0,
            items_collected: 0,
            match_start_ms: now_i32,
            pickup_name: None,
            pickup_icon_slot: None,
            pickup_time_ms: 0,
            damage_flash_alpha: 0.0,
            hit_confirm_alpha: 0.0,
            center_print: None,
            center_print_until_ms: 0,
            crosshair_target_name: None,
            crosshair_target_time_ms: 0,
            killer_name: None,
            regen_residual_ms: 0,
            last_powerup_check_ms: now_i32,
            last_ps_event_seq: 0,
        }
    }

    #[test]
    fn lethal_damage_enters_dead_state_with_1700ms_timeout_and_cycles_death_sounds() {
        let mut session = make_test_session(10_000);
        assert!(!session.is_dead());

        // Apply lethal self-damage (200 dmg through 50 armor -> kills player).
        apply_self_damage(&mut session.pm.ps, 200);
        assert!(session.pm.ps.stats[STAT_HEALTH] <= 0);

        let snd1 = transition_session_to_dead(&mut session, 10_000, RespawnInput::Released, 20);
        assert_eq!(snd1, Some("sound/player/sarge/death1.wav"));
        assert!(session.is_dead());
        assert_eq!(session.pm.ps.pm_type, PM_DEAD);
        assert_eq!(session.pm.ps.viewheight, DEAD_VIEWHEIGHT_I32);
        assert!((session.roll - DEAD_CAMERA_ROLL_DEG).abs() < 1e-5);
        assert!((session.pitch - DEAD_CAMERA_PITCH_DEG).abs() < 1e-5);
        assert_eq!(
            session.death_state,
            PlayerDeathState::Dead {
                died_at_ms: 10_000,
                earliest_respawn_ms: 11_700,
                force_respawn_ms: Some(31_700),
                waiting_for_release: false,
            }
        );

        // Re-entering while already dead is a no-op (does not reset timer or replay sound).
        assert_eq!(
            transition_session_to_dead(&mut session, 10_500, RespawnInput::Released, 20),
            None
        );
        assert_eq!(
            session.death_state,
            PlayerDeathState::Dead {
                died_at_ms: 10_000,
                earliest_respawn_ms: 11_700,
                force_respawn_ms: Some(31_700),
                waiting_for_release: false,
            }
        );

        // Respawn then die twice more to verify cycling death1 -> death2 -> death3.
        respawn_player_at_pose(&mut session, [512.0, 0.0, 0.0], 180.0, 0, 12_000);
        session.pm.ps.stats[STAT_HEALTH] = 0;
        assert_eq!(
            transition_session_to_dead(&mut session, 13_000, RespawnInput::Released, 20),
            Some("sound/player/sarge/death2.wav")
        );
        respawn_player_at_pose(&mut session, [0.0, 0.0, 0.0], 0.0, 0, 15_000);
        session.pm.ps.stats[STAT_HEALTH] = 0;
        assert_eq!(
            transition_session_to_dead(&mut session, 16_000, RespawnInput::Released, 20),
            Some("sound/player/sarge/death3.wav")
        );
    }

    #[test]
    fn parse_connect_target_handles_flags_quotes_and_empty() {
        assert_eq!(parse_connect_target(""), None);
        assert_eq!(parse_connect_target("   "), None);
        assert_eq!(parse_connect_target("-4   "), None);
        assert_eq!(
            parse_connect_target("45.32.237.139:9000"),
            Some("45.32.237.139:9000")
        );
        assert_eq!(
            parse_connect_target("-4 45.32.237.139:9000"),
            Some("45.32.237.139:9000")
        );
        assert_eq!(
            parse_connect_target("-6 \"[::1]:27960\""),
            Some("[::1]:27960")
        );
    }

    #[test]
    fn setup_menu_cvars_sync_case_insensitively_between_console_and_ui_host() {
        let mut console = ConsoleState::new();
        let mut host = UiVmHost::new();
        sync_console_cvars_to_host(&console, &mut host);

        // Simulate ui.qvm writing mixed-case cvars (`r_vertexLight`, `r_lodBias`, `m_pitch`, `r_mode`, `r_fullscreen`).
        host.set_cvar_from_vm("r_vertexLight", "1");
        host.set_cvar_from_vm("r_mode", "6");
        host.set_cvar_from_vm("r_fullscreen", "1");
        host.set_cvar_from_vm("m_pitch", "-0.022");
        host.set_cvar_from_vm("cg_autoswitch", "0");
        host.set_cvar_from_vm("r_gamma", "1.5");

        sync_host_cvars_to_console(&mut host, &mut console);
        assert_eq!(console.cvar_int("r_vertexlight"), 1);
        assert_eq!(console.cvar_int("r_mode"), 6);
        assert_eq!(console.cvar_int("r_fullscreen"), 1);
        assert!((console.cvar_float("m_pitch") + 0.022).abs() < 1e-5);
        assert_eq!(console.cvar_int("cg_autoswitch"), 0);
        assert!((console.cvar_float("r_gamma") - 1.5).abs() < 1e-5);
    }

    #[test]
    fn com_maxfps_frame_delay_and_screenshot_paths_work() {
        assert_eq!(
            frame_delay_ms_for_maxfps(0, 0),
            0,
            "com_maxfps 0 must be uncapped"
        );
        assert_eq!(
            frame_delay_ms_for_maxfps(-10, 0),
            0,
            "negative com_maxfps must be uncapped"
        );
        assert_eq!(
            frame_delay_ms_for_maxfps(85, 0),
            11,
            "com_maxfps 85 targets ~11 ms frame period"
        );
        assert_eq!(
            frame_delay_ms_for_maxfps(125, 3),
            5,
            "com_maxfps 125 (8 ms target) minus 3 ms elapsed leaves 5 ms delay"
        );
        assert_eq!(
            frame_delay_ms_for_maxfps(125, 20),
            0,
            "elapsed >= target must not sleep"
        );

        let mut pacer = FramePacer::default();
        assert_eq!(
            pacer.next_target_ms(1000, 0),
            1,
            "com_maxfps 1000 must always enforce at least 1 ms per frame"
        );
        assert_eq!(
            pacer.next_target_ms(0, 1),
            1,
            "com_maxfps 0 (uncapped) still enforces >= 1 ms so 0ms duplicate cmds never occur"
        );
        let mut pacer_125 = FramePacer::default();
        assert_eq!(pacer_125.next_target_ms(125, 0), 8);
        assert_eq!(
            pacer_125.next_target_ms(125, 10),
            6,
            "overshoot reduces next target via bias"
        );

        let mut counter = 0_u32;
        assert_eq!(
            next_screenshot_path("", "png", &mut counter),
            PathBuf::from("screenshots/shot0000.png")
        );
        assert_eq!(
            next_screenshot_path("", "jpg", &mut counter),
            PathBuf::from("screenshots/shot0001.jpg")
        );
        assert_eq!(
            next_screenshot_path("q3dm1_test", "png", &mut counter),
            PathBuf::from("screenshots/q3dm1_test.png")
        );
        assert_eq!(
            next_screenshot_path("custom/view.jpg", "jpg", &mut counter),
            PathBuf::from("custom/view.jpg")
        );
        let baseq3 = Path::new("/games/q3a/baseq3");
        let mut dir_counter = 0_u32;
        assert_eq!(
            next_screenshot_path_in_dir(baseq3, "", "png", &mut dir_counter),
            PathBuf::from("/games/q3a/baseq3/screenshots/shot0000.png")
        );
        assert_eq!(
            next_screenshot_path_in_dir(baseq3, "frag", "jpg", &mut dir_counter),
            PathBuf::from("/games/q3a/baseq3/screenshots/frag.jpg")
        );
        assert_eq!(
            resolve_q3config_save_path(baseq3, ""),
            PathBuf::from("/games/q3a/baseq3/q3config.cfg")
        );
        assert_eq!(
            resolve_q3config_save_path(baseq3, "autoexec.cfg"),
            PathBuf::from("/games/q3a/baseq3/autoexec.cfg")
        );
    }

    fn build_test_stereo_wav(frames: &[[i16; 2]], rate: u32) -> Vec<u8> {
        let data_len = u32::try_from(frames.len() * 4).expect("data len fits u32");
        let byte_rate = rate * 4;
        let mut body = Vec::with_capacity(36 + frames.len() * 4);
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16_u32.to_le_bytes());
        body.extend_from_slice(&1_u16.to_le_bytes());
        body.extend_from_slice(&2_u16.to_le_bytes());
        body.extend_from_slice(&rate.to_le_bytes());
        body.extend_from_slice(&byte_rate.to_le_bytes());
        body.extend_from_slice(&4_u16.to_le_bytes());
        body.extend_from_slice(&16_u16.to_le_bytes());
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
    fn map_transition_starts_music_after_stop_all_and_handles_mp_music_events() {
        use ioq3_sound::music::MusicPhase;

        use crate::world_sim::parse_target_speakers;

        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let basedir = std::env::temp_dir().join(format!(
            "ioq3_platform_music_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(basedir.join("music")).expect("create music dir");
        std::fs::create_dir_all(basedir.join("sound").join("world")).expect("create sound dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");

        let theme_wav = build_test_stereo_wav(&[[10_000, -10_000]; 1024], 22_050);
        let ambient_wav = build_test_stereo_wav(&[[8_000, 8_000]; 512], 22_050);
        std::fs::write(basedir.join("music").join("sonic5.wav"), &theme_wav)
            .expect("write sonic5.wav");
        std::fs::write(
            basedir.join("sound").join("world").join("fire1.wav"),
            &ambient_wav,
        )
        .expect("write fire1.wav");

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(None);
        let mut console = ConsoleState::new();
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

        // Simulate stale SFX channel from a previous map before transition.
        let prev_sfx = audio.register_sound(&paks, "sound/world/fire1.wav");
        audio.play_local(prev_sfx);
        assert_eq!(audio.sound().active_channel_count(), 1);

        let entity_lump = r#"
        { "classname" "worldspawn" "music" "music\sonic5.wav" }
        { "classname" "target_speaker" "origin" "10 0 0" "spawnflags" "1" "noise" "sound/world/fire1.wav" }
        "#;
        let speakers = parse_target_speakers(entity_lump);
        let mut map_speakers =
            transition_map_audio(entity_lump, &speakers, &paks, &mut audio, &mut console, 500);

        // Previous transient SFX was cleared by stop_all(), while the new map's music survived!
        assert_eq!(
            audio.sound().active_channel_count(),
            0,
            "stop_all must clear stale channels from the previous map"
        );
        assert_ne!(
            audio.music_phase(),
            MusicPhase::Stopped,
            "start_map_music must NOT be silenced by stop_all during map transition"
        );
        assert_eq!(map_speakers.looped_count(), 1);

        // Submit ambient speaker loop + mix audio; both music and ambient produce PCM.
        audio.clear_looping_sounds();
        map_speakers.submit_frame(&mut audio, [0.0; 3], 516);
        audio.update([0.0; 3], axis, 0.04);
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "map music + ambient speakers must mix audible PCM after transition"
        );

        // Multiplayer CS_MUSIC events start and stop background tracks cleanly.
        audio.stop_all();
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);
        apply_music_configstring("music/sonic5.wav", &paks, &mut audio, &mut console);
        assert_ne!(
            audio.music_phase(),
            MusicPhase::Stopped,
            "CS_MUSIC configstring must start background track"
        );
        apply_music_configstring("", &paks, &mut audio, &mut console);
        assert_eq!(
            audio.music_phase(),
            MusicPhase::Stopped,
            "empty CS_MUSIC configstring must stop background track"
        );

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn snd_restart_preserves_map_music_and_rebuilds_map_speakers() {
        use ioq3_sound::music::MusicPhase;

        use crate::world_sim::parse_target_speakers;

        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let basedir = std::env::temp_dir().join(format!(
            "ioq3_platform_snd_restart_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(basedir.join("music")).expect("create music dir");
        std::fs::create_dir_all(basedir.join("sound").join("world")).expect("create sound dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");

        let theme_wav = build_test_stereo_wav(&[[10_000, -10_000]; 1024], 22_050);
        let ambient_wav = build_test_stereo_wav(&[[8_000, 8_000]; 512], 22_050);
        std::fs::write(basedir.join("music").join("sonic5.wav"), &theme_wav)
            .expect("write sonic5.wav");
        std::fs::write(
            basedir.join("sound").join("world").join("fire1.wav"),
            &ambient_wav,
        )
        .expect("write fire1.wav");

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(None);
        let mut console = ConsoleState::new();
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let entity_lump = r#"
        { "classname" "worldspawn" "music" "music\sonic5.wav" }
        { "classname" "target_speaker" "origin" "10 0 0" "spawnflags" "1" "noise" "sound/world/fire1.wav" }
        "#;
        let speakers = parse_target_speakers(entity_lump);

        let mut map_speakers = transition_map_audio(
            entity_lump,
            &speakers,
            &paks,
            &mut audio,
            &mut console,
            1000,
        );
        assert_ne!(audio.music_phase(), MusicPhase::Stopped);
        console.set_cvar_external("s_musicvolume", "0.25");
        audio.set_music_volume(console.cvar_float("s_musicvolume"));

        for frame in 0..120_i32 {
            let now_ms = 1000 + frame * 16;
            audio.clear_looping_sounds();
            map_speakers.submit_frame(&mut audio, [0.0; 3], now_ms);
            audio.update([0.0; 3], axis, 1.0 / 60.0);
            assert!(
                audio.last_mixed_pcm().iter().any(|&s| s != 0),
                "frame {frame}: loose baseq3/music/sonic5.wav must mix continuously"
            );
        }

        let mut restarted_speakers = restart_audio_subsystem(
            ClientConnState::Active,
            entity_lump,
            &speakers,
            AudioSessionKind::LocalMap,
            &paks,
            &mut audio,
            &mut console,
            3000,
        );
        assert_ne!(
            audio.music_phase(),
            MusicPhase::Stopped,
            "snd_restart must preserve active map music"
        );
        assert_eq!(
            restarted_speakers.looped_count(),
            1,
            "snd_restart must rebuild MapSpeakerAudio handles against the new SoundSystem"
        );

        audio.set_music_volume(0.0);
        audio.clear_looping_sounds();
        restarted_speakers.submit_frame(&mut audio, [0.0; 3], 3016);
        audio.update([0.0; 3], axis, 0.04);
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "rebuilt MapSpeakerAudio must mix audible PCM after snd_restart"
        );

        audio.set_music_volume(0.5);
        audio.clear_looping_sounds();
        audio.update([0.0; 3], axis, 0.04);
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "map music must remain audible after snd_restart"
        );

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn ui_vid_restart_and_map_entry_do_not_kill_active_map_music() {
        use ioq3_sound::music::MusicPhase;

        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real ui.qvm music persistence test: assets directory missing");
            return;
        }
        let real_paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let music_dir = std::env::temp_dir().join(format!(
            "ioq3_ui_music_survive_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(music_dir.join("music")).expect("create temp music dir");
        std::fs::write(music_dir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write empty pak0.pk3");
        let wav = build_test_stereo_wav(&[[12_000, -12_000]; 1024], 22_050);
        std::fs::write(music_dir.join("music").join("sonic5.wav"), &wav).expect("write sonic5.wav");
        let music_paks = PakSet::open(&music_dir).expect("open music pakset");

        let mut console = ConsoleState::new();
        let mut audio = ClientAudio::open_headless(None);
        let gl_cfg = UiGlConfig {
            vid_width: 1280,
            vid_height: 720,
            window_aspect: 1280.0 / 720.0,
            ..UiGlConfig::default()
        };
        let mut runtime =
            open_ui_runtime_with_console(&real_paks, gl_cfg.clone(), Some(&console), UIMENU_MAIN)
                .expect("load real ui.qvm");

        // 1. Entering a map from UIMENU_MAIN starts map music, closes UI to UIMENU_NONE,
        //    discards stale UI music events, and subsequent UI refreshes must NOT kill music.
        start_music_track(
            "music/sonic5.wav",
            "",
            &music_paks,
            &mut audio,
            &mut console,
        );
        assert_ne!(audio.music_phase(), MusicPhase::Stopped);
        let _ = runtime.set_active_menu(UIMENU_NONE);
        discard_ui_sounds(&mut runtime);
        for frame in 0..10_i32 {
            let now = 2000 + frame * 16;
            runtime.set_time_ms(now);
            let _ = runtime.refresh(now);
            drain_ui_music_commands(&mut runtime, &music_paks, &mut audio, &mut console);
            assert_ne!(
                audio.music_phase(),
                MusicPhase::Stopped,
                "frame {frame}: ui.qvm refresh in UIMENU_NONE must not kill active map music"
            );
        }

        // 2. Simulating `vid_restart` while active (re-initializing ui.qvm into UIMENU_INGAME
        //    + calling `discard_ui_sounds`) must NOT kill active map music.
        let mut restarted =
            open_ui_runtime_with_console(&real_paks, gl_cfg, Some(&console), UIMENU_INGAME)
                .expect("reload ui.qvm for vid_restart");
        discard_ui_sounds(&mut restarted);
        restarted.set_time_ms(3000);
        let _ = restarted.refresh(3000);
        drain_ui_music_commands(&mut restarted, &music_paks, &mut audio, &mut console);
        assert_ne!(
            audio.music_phase(),
            MusicPhase::Stopped,
            "vid_restart while active must preserve active map music"
        );

        let _ = std::fs::remove_dir_all(&music_dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end q3dm6/q3dm1/q3dm17 UI, console, and speaker/music transition test"
    )]
    fn q3dm6_ui_spmap_skirmish_console_and_map_transitions_music() {
        use ioq3_sound::music::MusicPhase;

        use crate::world_sim::parse_target_speakers;

        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let basedir = std::env::temp_dir().join(format!(
            "ioq3_q3dm6_music_ui_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(basedir.join("music")).expect("create music dir");
        std::fs::create_dir_all(basedir.join("sound").join("world")).expect("create sound dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");

        let fla_wav = build_test_stereo_wav(&[[14_000, -14_000]; 1024], 22_050);
        let sonic_wav = build_test_stereo_wav(&[[11_000, -11_000]; 1024], 22_050);
        let amb_wav = build_test_stereo_wav(&[[6_000, 6_000]; 512], 22_050);
        std::fs::write(basedir.join("music").join("fla22k_02.wav"), &fla_wav)
            .expect("write music/fla22k_02.wav");
        std::fs::write(basedir.join("music").join("sonic5.wav"), &sonic_wav)
            .expect("write music/sonic5.wav");
        std::fs::write(
            basedir.join("sound").join("world").join("wind1.wav"),
            &amb_wav,
        )
        .expect("write wind1.wav");
        std::fs::write(
            basedir.join("sound").join("world").join("fire1.wav"),
            &amb_wav,
        )
        .expect("write fire1.wav");

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(None);
        let mut console = ConsoleState::new();
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

        let camping_lump = r#"
        { "classname" "worldspawn" "music" "music/fla22k_02.wav" }
        { "classname" "target_speaker" "origin" "0 0 0" "spawnflags" "1" "noise" "sound/world/wind1.wav" }
        "#;
        let arena_gate_lump = r#"
        { "classname" "worldspawn" "music" "music\sonic5.wav" }
        { "classname" "target_speaker" "origin" "0 0 0" "spawnflags" "1" "noise" "sound/world/fire1.wav" }
        { "classname" "target_speaker" "origin" "20 0 0" "spawnflags" "1" "noise" "sound/world/fire1.wav" }
        "#;
        let longest_yard_lump = r#"
        { "classname" "worldspawn" "MUSIC" "music/sonic5.wav" }
        { "classname" "target_speaker" "origin" "0 0 0" "spawnflags" "1" "noise" "sound/world/wind1.wav" }
        "#;

        // UI Single Player (`spmap`), Skirmish/MP Create (`wait ; wait ; map`), and Console (`map`).
        for raw_batch in [
            "spmap q3dm6\n",
            "wait ; wait ; map q3dm6\nwait 3\naddbot Orbb 2\n",
            "map q3dm6",
        ] {
            console.exec_ui_command(raw_batch);
            let mut conn = ClientConnState::Disconnected;
            let mut started_q3dm6 = false;
            for cmd in console.drain_host_commands() {
                if let ConnTransition::StartMap { map_name } =
                    conn.apply_command(parse_ui_or_console_command(&cmd))
                {
                    assert_eq!(map_name, "q3dm6");
                    started_q3dm6 = true;
                }
            }
            assert!(started_q3dm6, "batch {raw_batch:?} must start q3dm6");
            assert_eq!(conn, ClientConnState::Active);
        }

        // Single-track `music/fla22k_02.wav` must transition Intro -> Looping across 130 frames.
        let camping_speakers = parse_target_speakers(camping_lump);
        let mut map_speakers = transition_map_audio(
            camping_lump,
            &camping_speakers,
            &paks,
            &mut audio,
            &mut console,
            1000,
        );
        assert_eq!(map_speakers.looped_count(), 1);
        assert_eq!(
            audio.active_music_track(),
            Some(("music/fla22k_02.wav", ""))
        );
        let mut saw_looping = false;
        for frame in 0..130_i32 {
            audio.clear_looping_sounds();
            map_speakers.submit_frame(&mut audio, [0.0; 3], 1000 + frame * 16);
            audio.update([0.0; 3], axis, 1.0 / 60.0);
            saw_looping |= audio.music_phase() == MusicPhase::Looping;
            assert!(
                audio.last_mixed_pcm().iter().any(|&s| s != 0),
                "q3dm6 frame {frame}: music/fla22k_02.wav must mix non-zero PCM"
            );
        }
        assert!(saw_looping, "q3dm6 single-track music must loop");

        // Map transitions `q3dm6` -> `q3dm1` -> `q3dm17` update both speakers and music.
        let gate_speakers = parse_target_speakers(arena_gate_lump);
        map_speakers = transition_map_audio(
            arena_gate_lump,
            &gate_speakers,
            &paks,
            &mut audio,
            &mut console,
            4000,
        );
        assert_eq!(map_speakers.looped_count(), 2);
        assert_eq!(audio.active_music_track(), Some(("music/sonic5.wav", "")));

        let yard_speakers = parse_target_speakers(longest_yard_lump);
        map_speakers = transition_map_audio(
            longest_yard_lump,
            &yard_speakers,
            &paks,
            &mut audio,
            &mut console,
            5000,
        );
        assert_eq!(map_speakers.looped_count(), 1);
        assert_eq!(audio.active_music_track(), Some(("music/sonic5.wav", "")));

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn q3dm6_mp_cs_music_fallback_and_ogg_vorbis_end_to_end() {
        use ioq3_sound::music::MusicPhase;

        use crate::world_sim::parse_target_speakers;

        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let basedir = std::env::temp_dir().join(format!(
            "ioq3_q3dm6_mp_ogg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(basedir.join("music")).expect("create music dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");

        let fla_wav = build_test_stereo_wav(&[[14_000, -14_000]; 1024], 22_050);
        let sonic_wav = build_test_stereo_wav(&[[11_000, -11_000]; 1024], 22_050);
        std::fs::write(basedir.join("music").join("fla22k_02.wav"), &fla_wav)
            .expect("write fla22k_02.wav");
        std::fs::write(basedir.join("music").join("sonic5.wav"), &sonic_wav)
            .expect("write sonic5.wav");

        let paks = PakSet::open(&basedir).expect("open temp pakset");
        let mut audio = ClientAudio::open_headless(None);
        let mut console = ConsoleState::new();
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let camping_lump = r#"{ "classname" "worldspawn" "music" "music/fla22k_02.wav" }"#;
        let intro_empty_lump = r#"{ "classname" "worldspawn" }"#;

        // 1. Empty MP CS_MUSIC falls back to loaded q3dm6 BSP worldspawn music.
        apply_mp_gamestate_music("", camping_lump, &paks, &mut audio, &mut console);
        assert_eq!(
            audio.active_music_track(),
            Some(("music/fla22k_02.wav", ""))
        );
        for frame in 0..120_usize {
            audio.update([0.0; 3], axis, 1.0 / 60.0);
            assert!(
                audio.last_mixed_pcm().iter().any(|&s| s != 0),
                "MP fallback frame {frame}: q3dm6 music must mix continuously"
            );
        }

        // 2. Empty CS_MUSIC on a map with no worldspawn music stops playback cleanly,
        //    and non-empty CS_MUSIC retried after pak hot-load starts cleanly.
        apply_mp_gamestate_music("", intro_empty_lump, &paks, &mut audio, &mut console);
        assert_eq!(audio.music_phase(), MusicPhase::Stopped);
        apply_mp_gamestate_music(
            "music/sonic5.wav",
            intro_empty_lump,
            &paks,
            &mut audio,
            &mut console,
        );
        assert_eq!(audio.active_music_track(), Some(("music/sonic5.wav", "")));

        // 3. Real Ogg Vorbis `.wav` -> `.ogg` fallback for `q3dm6`.
        if ioq3_sound::vorbis::is_vorbis_decoder_available() {
            let audible_ogg = include_bytes!("../../sound/tests/fixtures/tone_440hz.ogg");
            let ogg_dir = std::env::temp_dir().join(format!(
                "ioq3_q3dm6_ogg_e2e_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::create_dir_all(ogg_dir.join("music")).expect("create ogg music dir");
            std::fs::write(ogg_dir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");
            std::fs::write(ogg_dir.join("music").join("fla22k_02.ogg"), audible_ogg)
                .expect("write music/fla22k_02.ogg");
            let ogg_paks = PakSet::open(&ogg_dir).expect("open ogg pakset");

            let mut ogg_audio = ClientAudio::open_headless(None);
            let speakers = parse_target_speakers(camping_lump);
            let _ = transition_map_audio(
                camping_lump,
                &speakers,
                &ogg_paks,
                &mut ogg_audio,
                &mut console,
                6000,
            );
            assert_ne!(
                ogg_audio.music_phase(),
                MusicPhase::Stopped,
                "q3dm6 music/fla22k_02.wav must play via music/fla22k_02.ogg fallback"
            );
            let mut saw_ogg_looping = false;
            for frame in 0..120_usize {
                ogg_audio.update([0.0; 3], axis, 1.0 / 60.0);
                saw_ogg_looping |= ogg_audio.music_phase() == MusicPhase::Looping;
                assert!(
                    ogg_audio.last_mixed_pcm().iter().any(|&s| s != 0),
                    "q3dm6 Ogg fallback frame {frame}: must produce non-zero stereo PCM"
                );
            }
            assert!(
                saw_ogg_looping,
                "q3dm6 Ogg Vorbis fallback must loop continuously across 120 frames"
            );
            let _ = std::fs::remove_dir_all(&ogg_dir);
        }

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn draw_connecting_screen_clears_background_and_draws_2d_overlay_without_3d_world() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let white = renderer.register_shader("white");
        let font = renderer.register_shader("gfx/2d/bigchars");

        renderer.begin_frame(StereoFrame::Center);
        draw_connecting_screen(
            &mut renderer,
            "45.32.237.139:9000",
            "Awaiting challenge... (attempt 2)",
            Some("Server uses protocol version 71"),
            None,
            font,
            white,
            1280,
            720,
        );
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert_eq!(
            stats.draw_surfs_rendered, 0,
            "connecting screen must NOT render any 3D offline map surfaces"
        );
        assert!(
            stats.cmds_2d_drawn > 10,
            "connecting screen must draw black clear + panel + status text, got {}",
            stats.cmds_2d_drawn
        );

        // Also verify connecting overlay renders live download progress + progress bar.
        let dl_ui = DownloadUiProgress {
            headline: "Downloading baseq3/q3wcp9.pk3 (HTTP)".to_owned(),
            detail: "42%  (1.25 MB / 3.00 MB)".to_owned(),
            fraction: Some(0.42),
            transport: crate::pak_downloader::DownloadTransport::Http,
            remote_rel_path: "baseq3/q3wcp9.pk3".to_owned(),
            bytes_downloaded: 1_310_720,
            total_bytes: Some(3_145_728),
            started_at_ms: 1_000,
        };
        renderer.begin_frame(StereoFrame::Center);
        draw_connecting_screen(
            &mut renderer,
            "45.32.237.139:9000",
            "Downloading...",
            None,
            Some(&dl_ui),
            font,
            white,
            1280,
            720,
        );
        let _ = renderer.end_frame();
        let dl_stats = renderer.last_frame_stats();
        assert_eq!(
            dl_stats.draw_surfs_rendered, 0,
            "download overlay must not render 3D surfaces"
        );
        assert!(
            dl_stats.cmds_2d_drawn > 20,
            "download overlay must draw panel, progress bar, filename, and percentage"
        );
    }

    #[test]
    fn authentic_ui_connect_screen_state_mapping() {
        assert_eq!(
            map_mp_ui_conn_state(ClientConnState::Disconnected, None, DownloadActivity::Idle),
            UiConnState::Disconnected,
            "Disconnected maps to CA_DISCONNECTED (1)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Active,
                Some(NetSessionState::Active),
                DownloadActivity::Idle
            ),
            UiConnState::Active,
            "Active maps to CA_ACTIVE (8)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Connecting,
                Some(NetSessionState::Challenging),
                DownloadActivity::Idle
            ),
            UiConnState::Connecting,
            "NetSessionState::Challenging (getchallenge) maps to CA_CONNECTING (3)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Connecting,
                Some(NetSessionState::Connecting),
                DownloadActivity::Idle
            ),
            UiConnState::Challenging,
            "NetSessionState::Connecting (connect pkt) maps to CA_CHALLENGING (4)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Connecting,
                Some(NetSessionState::Connected),
                DownloadActivity::Idle
            ),
            UiConnState::Connected,
            "NetSessionState::Connected maps to CA_CONNECTED (5)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Connecting,
                Some(NetSessionState::Active),
                DownloadActivity::Idle
            ),
            UiConnState::Loading,
            "gamestate received while still Connecting maps to CA_LOADING (6)"
        );
        assert_eq!(
            map_mp_ui_conn_state(
                ClientConnState::Connecting,
                Some(NetSessionState::Active),
                DownloadActivity::Active
            ),
            UiConnState::Connected,
            "active pak download forces CA_CONNECTED (5) so ui.qvm runs UI_DisplayDownloadInfo"
        );
        assert_eq!(
            map_mp_ui_conn_state(ClientConnState::Connecting, None, DownloadActivity::Active),
            UiConnState::Connected,
            "disconnected HTTP download (sv_wwwDlDisconnected=1) stays CA_CONNECTED (5)"
        );
        assert_eq!(
            ClientConnState::Connecting
                .handle_escape(ConsoleVisibility::Closed, UiCatcherState::Inactive),
            EscMenuAction::CancelConnect,
            "ESC on connect screen must cancel connection and return to UIMENU_MAIN"
        );
        assert_eq!(
            ClientConnState::Connecting
                .handle_escape(ConsoleVisibility::Open, UiCatcherState::Inactive),
            EscMenuAction::CloseConsole,
            "ESC with console open over connect screen closes console first"
        );
    }

    #[test]
    fn authentic_ui_connect_screen_renders_widescreen_via_ui_qvm() {
        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let real_paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let gl_cfg = UiGlConfig {
            vid_width: 1280,
            vid_height: 720,
            window_aspect: 1280.0 / 720.0,
            ..UiGlConfig::default()
        };
        let console = ConsoleState::new();
        let Some(mut runtime) =
            open_ui_runtime_with_console(&real_paks, gl_cfg, Some(&console), UIMENU_NONE)
        else {
            return;
        };

        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let white = renderer.register_shader("white");
        let mut ui_assets = UiAssetCache::new();
        let cursor = UiCursorState::centered(1280, 720);

        runtime.host.client_state = UiClientState {
            conn_state: UiConnState::Connecting,
            connect_packet_count: 1,
            client_num: 0,
            servername: "45.32.237.139:9000".to_owned(),
            update_info_string: String::new(),
            message_string: String::new(),
        };
        runtime.set_time_ms(1_500);
        assert_eq!(runtime.refresh(1_500), Ok(0));
        assert_eq!(runtime.draw_connect_screen(false), Ok(0));

        renderer.begin_frame(StereoFrame::Center);
        renderer.set_color(Some([0.0, 0.0, 0.0, 1.0]));
        renderer.draw_stretch_pic(0.0, 0.0, 1280.0, 720.0, 0.0, 0.0, 0.0, 0.0, white);
        renderer.set_color(None);
        ensure_ui_assets(&runtime, &mut renderer, &mut ui_assets);
        draw_ui_layer(&runtime, &ui_assets, white, &cursor, &mut renderer);
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert_eq!(
            stats.draw_surfs_rendered, 0,
            "authentic ui.qvm connect screen must not render 3D map surfaces"
        );
        assert!(
            stats.cmds_2d_drawn > 50,
            "authentic ui.qvm connect screen should emit menuback + proportional text quads, got {}",
            stats.cmds_2d_drawn
        );
    }

    #[test]
    fn tab_and_custom_scores_bind_respect_capture_and_unbind() {
        let mut keybinds = ClientKeyBinds::with_q3_defaults();
        let mut keys = vec![0_u8; 300];

        assert_eq!(
            scores_trigger_state(InputCapture::Gameplay, &keys, &keybinds),
            ScoreboardTrigger::Released,
            "scores inactive when no key pressed"
        );

        // Default TAB scancode activates scoreboard during gameplay.
        keys[SDL_SCANCODE_TAB] = 1;
        assert_eq!(
            scores_trigger_state(InputCapture::Gameplay, &keys, &keybinds),
            ScoreboardTrigger::Held,
            "holding TAB activates scoreboard with default +scores binding"
        );
        assert_eq!(
            scores_trigger_state(InputCapture::Captured, &keys, &keybinds),
            ScoreboardTrigger::Released,
            "scoreboard suppressed when console or UI captures input"
        );

        // Unbinding TAB prevents SDL_SCANCODE_TAB from opening scoreboard.
        let _ = keybinds.exec_bind_command("unbind TAB");
        assert_eq!(
            scores_trigger_state(InputCapture::Gameplay, &keys, &keybinds),
            ScoreboardTrigger::Released,
            "unbinding TAB disables TAB scoreboard activation"
        );

        // Custom +scores bind via KeyEdge activates scoreboard cleanly.
        let _ = keybinds.exec_bind_command("bind g +scores");
        keys[SDL_SCANCODE_TAB] = 0;
        let _ = keybinds.handle_key_edge(i32::from(b'g'), KeyEdge::Pressed);
        assert_eq!(
            scores_trigger_state(InputCapture::Gameplay, &keys, &keybinds),
            ScoreboardTrigger::Held,
            "custom +scores binding activates scoreboard while held"
        );
        let _ = keybinds.handle_key_edge(i32::from(b'g'), KeyEdge::Released);
        assert_eq!(
            scores_trigger_state(InputCapture::Gameplay, &keys, &keybinds),
            ScoreboardTrigger::Released,
            "releasing custom +scores binding closes scoreboard"
        );
    }

    #[test]
    fn respawn_blocks_fire_and_jump_before_1700ms_and_allows_fresh_press_at_1700ms() {
        let died_at = 5_000;
        let mut state = PlayerDeathState::enter_dead(died_at, RespawnInput::Released, 20);
        assert!(state.is_dead());

        // Presses at t + 500 ms and t + 1699 ms must NOT trigger respawn.
        assert_eq!(
            state.evaluate_respawn(died_at + 500, RespawnInput::Pressed, 20),
            RespawnDecision::StayDead
        );
        assert_eq!(
            state.evaluate_respawn(died_at + 1_699, RespawnInput::Pressed, 20),
            RespawnDecision::StayDead
        );

        // Idle at t + 1700 ms stays dead waiting for button press.
        assert_eq!(
            state.evaluate_respawn(died_at + RESPAWN_DELAY_MS, RespawnInput::Released, 20),
            RespawnDecision::StayDead
        );

        // Fresh fire/jump press at t >= 1700 ms triggers ManualRespawn cleanly.
        assert_eq!(
            state.evaluate_respawn(died_at + RESPAWN_DELAY_MS, RespawnInput::Pressed, 20),
            RespawnDecision::ManualRespawn
        );
    }

    #[test]
    fn held_fire_button_at_death_must_be_released_before_respawn() {
        let died_at = 2_000;
        let mut state = PlayerDeathState::enter_dead(died_at, RespawnInput::Pressed, 20);

        // Still holding fire at 1700 ms and 2500 ms must NOT accidentally respawn.
        assert_eq!(
            state.evaluate_respawn(died_at + 1_000, RespawnInput::Pressed, 20),
            RespawnDecision::StayDead
        );
        assert_eq!(
            state.evaluate_respawn(died_at + RESPAWN_DELAY_MS, RespawnInput::Pressed, 20),
            RespawnDecision::StayDead
        );
        assert_eq!(
            state.evaluate_respawn(died_at + 2_500, RespawnInput::Pressed, 20),
            RespawnDecision::StayDead
        );

        // Releasing clears `waiting_for_release` without respawning.
        assert_eq!(
            state.evaluate_respawn(died_at + 2_600, RespawnInput::Released, 20),
            RespawnDecision::StayDead
        );

        // Subsequent fresh press triggers ManualRespawn.
        assert_eq!(
            state.evaluate_respawn(died_at + 2_650, RespawnInput::Pressed, 20),
            RespawnDecision::ManualRespawn
        );
    }

    #[test]
    fn g_forcerespawn_auto_respawns_after_timeout_and_zero_disables_it() {
        let died_at = 1_000;
        let mut state = PlayerDeathState::enter_dead(died_at, RespawnInput::Pressed, 20);

        // 1 ms before 1700 + 20_000 ms must stay dead (even with button held from death).
        assert_eq!(
            state.evaluate_respawn(
                died_at + RESPAWN_DELAY_MS + 19_999,
                RespawnInput::Pressed,
                20
            ),
            RespawnDecision::StayDead
        );

        // At exactly 1700 + 20_000 ms, auto-respawn fires even if player never released or pressed.
        assert_eq!(
            state.evaluate_respawn(
                died_at + RESPAWN_DELAY_MS + 20_000,
                RespawnInput::Pressed,
                20
            ),
            RespawnDecision::AutoRespawn
        );

        // With g_forcerespawn = 0, force_respawn_ms is None and auto-respawn never triggers.
        let mut manual_only = PlayerDeathState::enter_dead(died_at, RespawnInput::Released, 0);
        assert_eq!(
            manual_only,
            PlayerDeathState::Dead {
                died_at_ms: died_at,
                earliest_respawn_ms: died_at + RESPAWN_DELAY_MS,
                force_respawn_ms: None,
                waiting_for_release: false,
            }
        );
        assert_eq!(
            manual_only.evaluate_respawn(died_at + 600_000, RespawnInput::Released, 0),
            RespawnDecision::StayDead
        );
        // Manual press still works cleanly when g_forcerespawn = 0.
        assert_eq!(
            manual_only.evaluate_respawn(died_at + 600_016, RespawnInput::Pressed, 0),
            RespawnDecision::ManualRespawn
        );
    }

    #[test]
    fn respawn_restores_health_starter_loadout_zero_roll_and_pm_normal() {
        let mut session = make_test_session(4_000);
        session.pm.ps.stats[STAT_HEALTH] = 0;
        let _ = transition_session_to_dead(&mut session, 4_000, RespawnInput::Released, 20);
        assert!(session.is_dead());
        assert_eq!(session.pm.ps.pm_type, PM_DEAD);
        assert!((session.roll - 40.0).abs() < 1e-5);

        respawn_player_at_pose(&mut session, [512.0, 0.0, 0.0], 180.0, 0, 6_000);
        assert!(!session.is_dead());
        assert_eq!(session.death_state, PlayerDeathState::Alive);
        assert_eq!(session.pm.ps.pm_type, PM_NORMAL);
        assert_eq!(
            session.pm.ps.stats[STAT_HEALTH],
            DEFAULT_MAX_HEALTH + SPAWN_HEALTH_BONUS
        );
        assert_eq!(session.pm.ps.stats[STAT_MAX_HEALTH], DEFAULT_MAX_HEALTH);
        assert_eq!(session.pm.ps.stats[STAT_ARMOR], 0);
        assert_eq!(session.pm.ps.viewheight, DEFAULT_VIEWHEIGHT_I32);
        assert_ne!(session.pm.ps.pm_flags & PMF_RESPAWNED, 0);
        assert!((session.roll).abs() < 1e-5);
        assert!((session.pitch).abs() < 1e-5);
        assert!((session.yaw - 180.0).abs() < 1e-5);
        assert_eq!(session.player, [512.0, 0.0, 0.0]);
        assert_eq!(session.selected_weapon, WeaponSlot::Machinegun.index());
        assert_eq!(
            session.pm.ps.weapon,
            i32::try_from(WeaponSlot::Machinegun.wp_id()).unwrap_or(2)
        );
        assert!(session.weapons.owns_slot(WeaponSlot::Gauntlet.index()));
        assert!(session.weapons.owns_slot(WeaponSlot::Machinegun.index()));
        assert!(
            !session
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index())
        );
        assert_eq!(
            session
                .weapons
                .ammo_for_slot(WeaponSlot::Machinegun.index()),
            WeaponSlot::Machinegun.starting_ammo()
        );
    }

    #[test]
    fn god_and_disconnect_reset_death_state_and_pm_dead_blocks_movement() {
        let mut session = make_test_session(1_000);
        let mut console = ConsoleState::new();
        session.pm.ps.stats[STAT_HEALTH] = 0;
        let _ = transition_session_to_dead(&mut session, 1_000, RespawnInput::Released, 20);
        assert!(session.is_dead());

        // Running /pmove while PM_DEAD must set DEAD_VIEWHEIGHT (-16) and block horizontal movement.
        let keybinds = ClientKeyBinds::with_q3_defaults();
        let mut keys = vec![0_u8; 300];
        keys[SDL_SCANCODE_W] = 1;
        let start_origin = session.pm.ps.origin;
        for step in 1_i32..=10 {
            session.pm.cmd = build_movement_usercmd(&MovementInput {
                server_time: 1_000 + step * 16,
                pitch: session.pitch,
                yaw: session.yaw,
                firing: false,
                input_captured: true,
                run_mode: RunMode::AlwaysRun,
                keys: &keys,
                keybinds: &keybinds,
            });
            pmove(&mut session.pm, &mut FlatFloorPmoveHost);
        }
        assert_eq!(session.pm.ps.viewheight, DEAD_VIEWHEIGHT_I32);
        assert!(
            (session.pm.ps.origin[0] - start_origin[0]).abs() < 1e-3
                && (session.pm.ps.origin[1] - start_origin[1]).abs() < 1e-3,
            "PM_DEAD must block horizontal WASD movement"
        );

        // `/kill` while already dead must not reset the death timer.
        let mut mock_renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let mock_roster = Arc::new(BotRoster::default());
        let mock_arenas = ArenaRoster::default();
        let mut mock_assets = BotModelAssets::register(&mut mock_renderer);
        let mut bot_ctx = BotHostContext {
            roster: &mock_roster,
            arenas: &mock_arenas,
            assets: &mut mock_assets,
            default_skill: 2.0,
        };
        assert!(apply_bot_or_cheat_command(
            "kill",
            "",
            &mut mock_renderer,
            &mut bot_ctx,
            &mut session,
            &mut console,
            1_500
        ));
        assert!(session.is_dead());

        // `/god` while dead resets PlayerDeathState cleanly back to Alive.
        assert!(apply_bot_or_cheat_command(
            "god",
            "",
            &mut mock_renderer,
            &mut bot_ctx,
            &mut session,
            &mut console,
            1_600
        ));
        assert!(session.god_mode);
        assert!(!session.is_dead());
        assert_eq!(session.pm.ps.pm_type, PM_NORMAL);
        assert_eq!(session.pm.ps.stats[STAT_HEALTH], DEFAULT_MAX_HEALTH);
        assert!((session.roll).abs() < 1e-5);

        // Die again, then simulate disconnect reset (`reset_alive_state`).
        session.god_mode = false;
        session.pm.ps.stats[STAT_HEALTH] = 0;
        let _ = transition_session_to_dead(&mut session, 2_000, RespawnInput::Released, 20);
        assert!(session.is_dead());
        session.reset_alive_state();
        assert!(!session.is_dead());
        assert_eq!(session.pm.ps.pm_type, PM_NORMAL);
        assert!((session.roll).abs() < 1e-5);
    }

    #[test]
    fn ui_video_cvar_writes_sync_to_console_before_vid_restart_executes() {
        let mut console = ConsoleState::new();
        console.set_cvar_external("r_mode", "-2");
        console.set_cvar_external("r_fullscreen", "1");
        console.set_cvar_external("r_picmip", "0");

        let mut host = UiVmHost::default();
        sync_console_cvars_to_host(&console, &mut host);

        // Simulate `GraphicsOptions_ApplyChanges` inside `UI_KEY_EVENT` when clicking ACCEPT:
        // sets `r_mode 11` (856x480), `r_fullscreen 1`, `r_picmip 2`, and queues `vid_restart\n`.
        host.set_cvar_from_vm("r_mode", "11");
        host.set_cvar_from_vm("r_fullscreen", "1");
        host.set_cvar_from_vm("r_picmip", "2");
        host.commands.push("vid_restart\n".to_owned());

        // Drain UI host into console: cvars MUST be visible in console before `vid_restart` runs.
        drain_ui_host_to_console(&mut host, &mut console);

        let host_cmds = console.drain_host_commands();
        assert_eq!(
            host_cmds,
            vec!["vid_restart".to_owned()],
            "vid_restart command must be queued for host execution"
        );
        assert_eq!(
            console.cvar_int("r_mode"),
            11,
            "r_mode must sync from ui.qvm to console before vid_restart executes"
        );
        assert_eq!(
            console.cvar_int("r_fullscreen"),
            1,
            "r_fullscreen must sync from ui.qvm to console before vid_restart executes"
        );
        assert_eq!(
            console.cvar_int("r_picmip"),
            2,
            "r_picmip must sync from ui.qvm to console before vid_restart executes"
        );

        // Switching to windowed mode (`r_fullscreen 0`, `r_mode 4`) must not be clobbered
        // even if console-to-host sync runs afterward in the same event batch.
        host.set_cvar_from_vm("r_mode", "4");
        host.set_cvar_from_vm("r_fullscreen", "0");
        host.commands.push("vid_restart\n".to_owned());
        sync_host_cvars_to_console(&mut host, &mut console);
        sync_console_cvars_to_host(&console, &mut host);
        drain_ui_host_to_console(&mut host, &mut console);
        assert_eq!(
            console.cvar_int("r_mode"),
            4,
            "r_mode 4 must survive console-to-host sync in same event batch"
        );
        assert_eq!(
            console.cvar_int("r_fullscreen"),
            0,
            "r_fullscreen 0 must survive console-to-host sync in same event batch"
        );
        assert_eq!(
            console.drain_host_commands(),
            vec!["vid_restart".to_owned()],
            "second vid_restart must be queued cleanly"
        );
    }

    #[test]
    fn fullscreen_window_flags_match_authentic_ioq3_modes() {
        // 1. Windowed (r_fullscreen 0): bordered (r_noborder 0) -> 0, borderless (r_noborder 1) -> SDL_WINDOW_BORDERLESS.
        for mode in [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
            assert_eq!(
                fullscreen_window_flags(0, 0, mode),
                0,
                "windowed r_fullscreen 0, r_noborder 0, r_mode {mode} must use regular window flags (0)"
            );
            assert_eq!(
                WindowPresentation::from_cvars(0, 0, mode),
                WindowPresentation::Windowed,
                "windowed r_fullscreen 0, r_noborder 0, r_mode {mode} must be Windowed"
            );
            assert_eq!(
                WindowPresentation::from_cvars(0, 0, mode).to_renderer_fullscreen(),
                FullscreenMode::Windowed,
                "Windowed must map to FullscreenMode::Windowed"
            );

            assert_eq!(
                fullscreen_window_flags(0, 1, mode),
                SDL_WINDOW_BORDERLESS,
                "borderless windowed r_fullscreen 0, r_noborder 1, r_mode {mode} must use SDL_WINDOW_BORDERLESS (0x10)"
            );
            assert_eq!(
                WindowPresentation::from_cvars(0, 1, mode),
                WindowPresentation::BorderlessWindow,
                "r_fullscreen 0, r_noborder 1, r_mode {mode} must be BorderlessWindow"
            );
            assert_eq!(
                WindowPresentation::from_cvars(0, 1, mode).to_renderer_fullscreen(),
                FullscreenMode::Windowed,
                "BorderlessWindow must map to FullscreenMode::Windowed"
            );
        }

        // 2. True Exclusive Fullscreen (r_fullscreen 1, r_noborder 0, r_mode != -2) -> SDL_WINDOW_FULLSCREEN (0x1).
        for mode in [-1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
            assert_eq!(
                fullscreen_window_flags(1, 0, mode),
                SDL_WINDOW_FULLSCREEN,
                "r_fullscreen 1, r_noborder 0, r_mode {mode} must use true exclusive SDL_WINDOW_FULLSCREEN (0x1)"
            );
            assert_eq!(
                WindowPresentation::from_cvars(1, 0, mode),
                WindowPresentation::ExclusiveFullscreen,
                "r_fullscreen 1, r_noborder 0, r_mode {mode} must be ExclusiveFullscreen"
            );
            assert_eq!(
                WindowPresentation::from_cvars(1, 0, mode).to_renderer_fullscreen(),
                FullscreenMode::Fullscreen,
                "ExclusiveFullscreen must map to FullscreenMode::Fullscreen"
            );
        }

        // 3. Borderless Fullscreen Desktop Window -> SDL_WINDOW_FULLSCREEN_DESKTOP (0x1001):
        //    (a) r_fullscreen 1 + r_mode -2 (regardless of r_noborder)
        for noborder in [0, 1] {
            assert_eq!(
                fullscreen_window_flags(1, noborder, -2),
                SDL_WINDOW_FULLSCREEN_DESKTOP,
                "r_fullscreen 1, r_noborder {noborder}, r_mode -2 must use SDL_WINDOW_FULLSCREEN_DESKTOP (0x1001)"
            );
            assert_eq!(
                WindowPresentation::from_cvars(1, noborder, -2),
                WindowPresentation::BorderlessFullscreen,
                "r_fullscreen 1, r_noborder {noborder}, r_mode -2 must be BorderlessFullscreen"
            );
        }

        //    (b) r_fullscreen 1 + r_noborder 1 across all modes (-2, -1, 0..=11)
        for mode in [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
            assert_eq!(
                fullscreen_window_flags(1, 1, mode),
                SDL_WINDOW_FULLSCREEN_DESKTOP,
                "r_fullscreen 1, r_noborder 1, r_mode {mode} must use SDL_WINDOW_FULLSCREEN_DESKTOP (0x1001)"
            );
            assert_eq!(
                WindowPresentation::from_cvars(1, 1, mode),
                WindowPresentation::BorderlessFullscreen,
                "r_fullscreen 1, r_noborder 1, r_mode {mode} must be BorderlessFullscreen"
            );
        }

        //    (c) r_fullscreen 2 across all r_noborder (0/1) and r_mode (-2, -1, 0..=11)
        for noborder in [0, 1] {
            for mode in [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
                assert_eq!(
                    fullscreen_window_flags(2, noborder, mode),
                    SDL_WINDOW_FULLSCREEN_DESKTOP,
                    "r_fullscreen 2, r_noborder {noborder}, r_mode {mode} must use SDL_WINDOW_FULLSCREEN_DESKTOP (0x1001)"
                );
                assert_eq!(
                    WindowPresentation::from_cvars(2, noborder, mode),
                    WindowPresentation::BorderlessFullscreen,
                    "r_fullscreen 2, r_noborder {noborder}, r_mode {mode} must be BorderlessFullscreen"
                );
                assert_eq!(
                    WindowPresentation::from_cvars(2, noborder, mode).to_renderer_fullscreen(),
                    FullscreenMode::Fullscreen,
                    "BorderlessFullscreen must map to FullscreenMode::Fullscreen"
                );
            }
        }
    }

    #[test]
    fn resolve_video_sizes_handles_wayland_compositor_and_hardware_modes() {
        // Wayland/Hyprland keeps fullscreen drawable at 1920x1080 when r_mode 11 (856x480) is requested:
        // render resolution MUST stay 856x480 (locked) while drawable tracks 1920x1080 for FBO scaling.
        let wayland_mode11 = resolve_video_sizes(
            FullscreenMode::Fullscreen,
            11,
            856,
            480,
            1920,
            1080,
            Some((1920, 1080)),
        );
        assert_eq!(
            wayland_mode11,
            ResolvedVideoSizes {
                render_w: 856,
                render_h: 480,
                drawable_w: 1920,
                drawable_h: 1080,
                policy: RenderSizePolicy::LockedToMode,
            },
            "fullscreen r_mode 11 on Wayland must render at 856x480 and scale to 1920x1080 drawable"
        );

        // X11 RandR succeeds in switching hardware mode to 1024x768: render == drawable -> direct present.
        let x11_mode6 = resolve_video_sizes(
            FullscreenMode::Fullscreen,
            6,
            1024,
            768,
            1920,
            1080,
            Some((1024, 768)),
        );
        assert_eq!(
            x11_mode6,
            ResolvedVideoSizes {
                render_w: 1024,
                render_h: 768,
                drawable_w: 1024,
                drawable_h: 768,
                policy: RenderSizePolicy::LockedToMode,
            },
            "fullscreen r_mode 6 with matching drawable must keep 1024x768"
        );

        // r_mode -2 fullscreen desktop uses native desktop drawable without locking.
        let desktop_fs = resolve_video_sizes(
            FullscreenMode::Fullscreen,
            -2,
            1920,
            1080,
            1920,
            1080,
            Some((1920, 1080)),
        );
        assert_eq!(
            desktop_fs,
            ResolvedVideoSizes {
                render_w: 1920,
                render_h: 1080,
                drawable_w: 1920,
                drawable_h: 1080,
                policy: RenderSizePolicy::FollowDrawable,
            },
            "fullscreen r_mode -2 must follow native desktop drawable"
        );

        // Switching to windowed 800x600 on a tiling WM (e.g. Hyprland/Sway) where the drawable
        // stays at 1920x1080: explicit r_mode 4 MUST lock render resolution to 800x600 so
        // compositor configure events do not snap it back to the tile size.
        let windowed_mode4 = resolve_video_sizes(
            FullscreenMode::Windowed,
            4,
            800,
            600,
            1920,
            1080,
            Some((1920, 1080)),
        );
        assert_eq!(
            windowed_mode4,
            ResolvedVideoSizes {
                render_w: 800,
                render_h: 600,
                drawable_w: 1920,
                drawable_h: 1080,
                policy: RenderSizePolicy::LockedToMode,
            },
            "windowed explicit r_mode 4 must stay locked to 800x600 under tiling WMs"
        );

        // Windowed r_mode -2 follows the WM drawable/tile dimensions dynamically.
        let windowed_auto = resolve_video_sizes(
            FullscreenMode::Windowed,
            -2,
            1280,
            720,
            1920,
            1080,
            Some((960, 1080)),
        );
        assert_eq!(
            windowed_auto,
            ResolvedVideoSizes {
                render_w: 960,
                render_h: 1080,
                drawable_w: 960,
                drawable_h: 1080,
                policy: RenderSizePolicy::FollowDrawable,
            },
            "windowed r_mode -2 must follow WM tile/drawable size"
        );
    }

    #[test]
    fn r_mode_all_variants_and_q3config_persistence_round_trip() {
        // Verify all builtin modes 0..=11, custom -1, and desktop -2.
        for (idx, &(expected_w, expected_h)) in R_MODES.iter().enumerate() {
            let mode = i32::try_from(idx).expect("mode index fits i32");
            assert_eq!(
                resolve_video_mode(mode, 1440, 900, 1920, 1080),
                (expected_w, expected_h),
                "builtin r_mode {mode} must resolve to {expected_w}x{expected_h}"
            );
        }
        assert_eq!(
            resolve_video_mode(-1, 1440, 900, 1920, 1080),
            (1440, 900),
            "r_mode -1 must use r_customwidth x r_customheight"
        );
        assert_eq!(
            resolve_video_mode(-2, 1440, 900, 1920, 1080),
            (1920, 1080),
            "r_mode -2 must use desktop resolution"
        );

        // Save r_mode 11 + r_fullscreen 1 + custom dims to q3config.cfg and reload cleanly.
        let mut console = ConsoleState::new();
        console.set_cvar_external("r_mode", "11");
        console.set_cvar_external("r_fullscreen", "1");
        console.set_cvar_external("r_customwidth", "1280");
        console.set_cvar_external("r_customheight", "720");

        let binds = ClientKeyBinds::with_q3_defaults();
        let cfg_path = std::env::temp_dir().join(format!(
            "ioq3_res_mode_test_{}_{}.cfg",
            std::process::id(),
            R_MODES.len()
        ));
        let _ = std::fs::remove_file(&cfg_path);
        let saved_entries = binds
            .save_q3config(console.cvars(), &cfg_path)
            .expect("save q3config.cfg");
        assert!(
            saved_entries > 0,
            "q3config.cfg must contain persisted entries"
        );

        let mut loaded_binds = ClientKeyBinds::with_q3_defaults();
        let snapshot = loaded_binds
            .load_q3config(&cfg_path)
            .expect("load persisted q3config.cfg");
        let _ = std::fs::remove_file(&cfg_path);

        let mut reloaded_console = ConsoleState::new();
        for (name, value) in &snapshot.archived_cvars {
            reloaded_console.set_cvar_external(name, value);
        }
        assert_eq!(
            reloaded_console.cvar_int("r_mode"),
            11,
            "reloaded q3config.cfg must preserve r_mode 11"
        );
        assert_eq!(
            reloaded_console.cvar_int("r_fullscreen"),
            1,
            "reloaded q3config.cfg must preserve r_fullscreen 1"
        );
        assert_eq!(
            reloaded_console.cvar_int("r_customwidth"),
            1280,
            "reloaded q3config.cfg must preserve r_customwidth"
        );
        assert_eq!(
            reloaded_console.cvar_int("r_customheight"),
            720,
            "reloaded q3config.cfg must preserve r_customheight"
        );
    }

    #[test]
    fn resolve_startup_video_config_honors_q3config_and_cli_overrides() {
        let mut console = ConsoleState::new();
        console.set_cvar_external("r_mode", "11");
        console.set_cvar_external("r_fullscreen", "1");

        // Verify startup config uses loaded q3config.cfg (856x480 exclusive fullscreen).
        let default_win_cfg = WindowConfig {
            width: 1280,
            height: 720,
            size_override: CliOverride::Default,
            frames: None,
            map_name: None,
            bsp_bytes: None,
            start_pos: None,
            start_yaw: None,
            start_pitch: None,
            fov: 90.0,
            fov_override: CliOverride::Default,
            sensitivity: 5.0,
            sensitivity_override: CliOverride::Default,
            noclip: false,
            screenshot: None,
            console_open: false,
            console_cmd: None,
            ui_enabled: true,
            initial_weapon: None,
            auto_fire: AutoFireMode::Disabled,
            initial_bots: 0,
            bot_skill: 2.0,
            initial_connect: None,
            protocol_version: 68,
        };
        let startup = resolve_startup_video_config(
            &default_win_cfg,
            ConfigLoadStatus::Loaded,
            1920,
            1080,
            &mut console,
        );
        assert_eq!(
            startup,
            StartupVideoConfig {
                width: 856,
                height: 480,
                fullscreen: FullscreenMode::Fullscreen,
                presentation: WindowPresentation::ExclusiveFullscreen,
                r_mode: 11,
            },
            "startup with loaded q3config.cfg must select 856x480 exclusive fullscreen r_mode 11"
        );
        assert_eq!(
            startup.presentation.sdl_create_flags(),
            SDL_WINDOW_FULLSCREEN,
            "startup with r_mode 11 fullscreen must request exclusive SDL_WINDOW_FULLSCREEN"
        );

        // Verify explicit CLI --width/--height forces windowed AND updates r_fullscreen to 0
        // so frame-1 fullscreen check does not snap back to fullscreen.
        let explicit_cli_cfg = WindowConfig {
            width: 800,
            height: 600,
            size_override: CliOverride::Explicit,
            ..default_win_cfg
        };
        let cli_startup = resolve_startup_video_config(
            &explicit_cli_cfg,
            ConfigLoadStatus::Loaded,
            1920,
            1080,
            &mut console,
        );
        assert_eq!(
            cli_startup,
            StartupVideoConfig {
                width: 800,
                height: 600,
                fullscreen: FullscreenMode::Windowed,
                presentation: WindowPresentation::Windowed,
                r_mode: 4,
            },
            "explicit CLI size must override to windowed 800x600 (r_mode 4)"
        );
        assert_eq!(
            console.cvar_int("r_fullscreen"),
            0,
            "explicit CLI windowed startup must sync r_fullscreen=0 so frame 1 stays windowed"
        );
    }

    #[test]
    fn resolve_startup_video_config_supports_borderless_fullscreen_and_borderless_window() {
        let mut console = ConsoleState::new();
        console.set_cvar_external("r_mode", "11");
        console.set_cvar_external("r_fullscreen", "2");
        console.set_cvar_external("r_noborder", "0");

        let default_win_cfg = WindowConfig {
            width: 1280,
            height: 720,
            size_override: CliOverride::Default,
            frames: None,
            map_name: None,
            bsp_bytes: None,
            start_pos: None,
            start_yaw: None,
            start_pitch: None,
            fov: 90.0,
            fov_override: CliOverride::Default,
            sensitivity: 5.0,
            sensitivity_override: CliOverride::Default,
            noclip: false,
            screenshot: None,
            console_open: false,
            console_cmd: None,
            ui_enabled: true,
            initial_weapon: None,
            auto_fire: AutoFireMode::Disabled,
            initial_bots: 0,
            bot_skill: 2.0,
            initial_connect: None,
            protocol_version: 68,
        };

        // r_fullscreen 2 selects BorderlessFullscreen even with explicit r_mode 11.
        let borderless_fs = resolve_startup_video_config(
            &default_win_cfg,
            ConfigLoadStatus::Loaded,
            1920,
            1080,
            &mut console,
        );
        assert_eq!(
            borderless_fs,
            StartupVideoConfig {
                width: 856,
                height: 480,
                fullscreen: FullscreenMode::Fullscreen,
                presentation: WindowPresentation::BorderlessFullscreen,
                r_mode: 11,
            },
            "startup with r_fullscreen 2 must select BorderlessFullscreen"
        );
        assert_eq!(
            borderless_fs.presentation.sdl_create_flags(),
            SDL_WINDOW_FULLSCREEN_DESKTOP,
            "r_fullscreen 2 must request SDL_WINDOW_FULLSCREEN_DESKTOP"
        );

        // r_fullscreen 1 + r_noborder 1 also selects BorderlessFullscreen.
        console.set_cvar_external("r_fullscreen", "1");
        console.set_cvar_external("r_noborder", "1");
        let noborder_fs = resolve_startup_video_config(
            &default_win_cfg,
            ConfigLoadStatus::Loaded,
            1920,
            1080,
            &mut console,
        );
        assert_eq!(
            noborder_fs.presentation,
            WindowPresentation::BorderlessFullscreen,
            "r_fullscreen 1 + r_noborder 1 must select BorderlessFullscreen"
        );
        assert_eq!(
            noborder_fs.presentation.sdl_create_flags(),
            SDL_WINDOW_FULLSCREEN_DESKTOP,
            "r_fullscreen 1 + r_noborder 1 must request SDL_WINDOW_FULLSCREEN_DESKTOP"
        );

        // r_fullscreen 0 + r_noborder 1 selects BorderlessWindow.
        console.set_cvar_external("r_fullscreen", "0");
        let borderless_win = resolve_startup_video_config(
            &default_win_cfg,
            ConfigLoadStatus::Loaded,
            1920,
            1080,
            &mut console,
        );
        assert_eq!(
            borderless_win.presentation,
            WindowPresentation::BorderlessWindow,
            "r_fullscreen 0 + r_noborder 1 must select BorderlessWindow"
        );
        assert_eq!(
            borderless_win.presentation.sdl_create_flags(),
            SDL_WINDOW_BORDERLESS,
            "BorderlessWindow must request SDL_WINDOW_BORDERLESS"
        );
    }

    #[test]
    fn draw_console_notify_emits_zero_backdrop_quad_and_draws_at_top_left() {
        let mut renderer = RecordingUiRenderer::default();
        let console_shader = renderer.register_shader_no_mip("console");
        let font_shader = renderer.register_shader_no_mip("gfx/2d/bigchars");
        let white_shader = renderer.register_shader_no_mip("white");

        let mut console = ConsoleState::new();
        console.update(1000, 0.0);
        console.print("LineOne\n");
        console.print("LineTwo\n");

        draw_console_layer(
            &mut renderer,
            &console,
            &ChatPromptState::default(),
            console_shader,
            font_shader,
            white_shader,
            640,
            480,
            1500,
            ConsoleLayerMode::ActiveGameplay,
        );

        assert!(
            !renderer.pics.is_empty(),
            "notify lines must emit floating font glyph quads"
        );
        assert!(
            renderer.pics.iter().all(|pic| pic.4 == font_shader),
            "Con_DrawNotify must emit ONLY font glyph quads — ZERO white_shader backdrop rectangle"
        );
        assert!(
            !renderer.pics.iter().any(|pic| pic.4 == white_shader),
            "Con_DrawNotify must never draw a semi-transparent white_shader strip behind notify text"
        );
        assert!(
            !renderer.pics.iter().any(|pic| pic.4 == console_shader),
            "closed console notify overlay must not draw console_shader"
        );
        // Authentic `Con_DrawNotify`: starts at `x = SMALLCHAR_WIDTH (8.0), y = 0.0`.
        let first = renderer.pics[0];
        assert!(
            (first.0 - SMALLCHAR_WIDTH).abs() < 1e-3 && first.1.abs() < 1e-3,
            "first notify glyph must start at (8.0, 0.0), got ({}, {})",
            first.0,
            first.1
        );

        // Notify lines must be suppressed in OverlayOnly mode (e.g., UI menu / connecting).
        let mut suppressed = RecordingUiRenderer::default();
        let cs = suppressed.register_shader_no_mip("console");
        let fs = suppressed.register_shader_no_mip("gfx/2d/bigchars");
        let ws = suppressed.register_shader_no_mip("white");
        draw_console_layer(
            &mut suppressed,
            &console,
            &ChatPromptState::default(),
            cs,
            fs,
            ws,
            640,
            480,
            1500,
            ConsoleLayerMode::OverlayOnly,
        );
        assert!(
            suppressed.pics.is_empty(),
            "OverlayOnly mode with closed console must suppress notify lines"
        );
    }

    #[test]
    fn draw_solid_console_is_fully_opaque_half_screen_in_game_and_full_screen_when_disconnected() {
        let mut renderer = RecordingUiRenderer::default();
        let console_shader = renderer.register_shader_no_mip("console");
        let font_shader = renderer.register_shader_no_mip("gfx/2d/bigchars");
        let white_shader = renderer.register_shader_no_mip("white");

        let mut console = ConsoleState::new();
        console.open();
        console.update(1000, 1000.0);

        draw_console_layer(
            &mut renderer,
            &console,
            &ChatPromptState::default(),
            console_shader,
            font_shader,
            white_shader,
            640,
            480,
            1000,
            ConsoleLayerMode::ActiveGameplay,
        );

        let console_bg_idx = renderer
            .pics
            .iter()
            .position(|pic| pic.4 == console_shader)
            .expect("open solid console must draw console_shader backdrop");
        let bg_pic = renderer.pics[console_bg_idx];
        let bg_color = renderer.pic_colors[console_bg_idx];
        assert_eq!(
            bg_color,
            [1.0, 1.0, 1.0, 1.0],
            "Con_DrawSolidConsole must draw console_shader at full opacity (alpha == 1.0)"
        );
        assert!(
            (bg_pic.2 - 640.0).abs() < 1e-3 && (bg_pic.3 - 240.0).abs() < 1e-3,
            "in-game open console must cover top half-screen (640x240), got {}x{}",
            bg_pic.2,
            bg_pic.3
        );

        // Authentic 2px red separator bar directly after console background.
        let red_bar_idx = renderer
            .pics
            .iter()
            .enumerate()
            .find_map(|(i, pic)| {
                (pic.4 == white_shader
                    && (pic.2 - 640.0).abs() < 1e-3
                    && (pic.3 - 2.0).abs() < 1e-3)
                    .then_some(i)
            })
            .expect("open solid console must draw 2px red separator bar");
        assert_eq!(
            renderer.pic_colors[red_bar_idx],
            [1.0, 0.0, 0.0, 1.0],
            "console bottom separator bar must be solid red [1, 0, 0, 1]"
        );

        // Disconnected without UI catcher (`CA_DISCONNECTED`): full-screen solid console (`frac = 1.0`).
        let mut disc_renderer = RecordingUiRenderer::default();
        let d_console = disc_renderer.register_shader_no_mip("console");
        let d_font = disc_renderer.register_shader_no_mip("gfx/2d/bigchars");
        let d_white = disc_renderer.register_shader_no_mip("white");
        let closed_console = ConsoleState::new();
        draw_console_layer(
            &mut disc_renderer,
            &closed_console,
            &ChatPromptState::default(),
            d_console,
            d_font,
            d_white,
            640,
            480,
            1000,
            ConsoleLayerMode::DisconnectedFullscreen,
        );
        let d_bg_idx = disc_renderer
            .pics
            .iter()
            .position(|pic| pic.4 == d_console)
            .expect("DisconnectedFullscreen must draw full-screen console_shader");
        assert_eq!(
            disc_renderer.pic_colors[d_bg_idx],
            [1.0, 1.0, 1.0, 1.0],
            "DisconnectedFullscreen console_shader must be fully opaque"
        );
        assert!(
            (disc_renderer.pics[d_bg_idx].2 - 640.0).abs() < 1e-3
                && (disc_renderer.pics[d_bg_idx].3 - 480.0).abs() < 1e-3,
            "DisconnectedFullscreen console must cover full screen (640x480), got {}x{}",
            disc_renderer.pics[d_bg_idx].2,
            disc_renderer.pics[d_bg_idx].3
        );
    }

    fn make_synthetic_map_world(entity_string: &str) -> ActiveMapWorld {
        let clip = ClipMap::default();
        let world_sim = WorldTriggerSim::from_map(entity_string, &clip);
        ActiveMapWorld {
            map_name: "test_map".to_owned(),
            bsp_bytes: Vec::new(),
            entity_string: entity_string.to_owned(),
            collider: Collider::new(clip),
            world_sim,
            item_models: Vec::new(),
            scene: SceneEntities {
                spawn: None,
                brushes: Vec::new(),
                portals: Vec::new(),
            },
            map_center: [0.0; 3],
            map_radius: 512.0,
            spawn_feet: [0.0, 0.0, 0.0],
            spawn_yaw: 0.0,
            surf_count: 0,
            lm_count: 0,
            fog_count: 0,
        }
    }

    #[test]
    fn fresh_spawn_grants_authentic_q3a_starter_loadout_and_health_decay() {
        use ioq3_game::bg_public::{GT_FFA, WP_GAUNTLET, WP_MACHINEGUN};

        let map = make_synthetic_map_world(
            r#"{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "90" }"#,
        );
        let mut session = create_gameplay_session(
            &map,
            Arc::new(BotRoster::default()),
            None,
            None,
            None,
            None,
            0,
            2.0,
            NoclipMode::Disabled,
            GT_FFA,
            1_000,
        );
        assert_eq!(
            session.selected_weapon,
            WeaponSlot::Machinegun.index(),
            "fresh spawn must select Machinegun (slot index 1 / key 2)"
        );
        assert_eq!(
            session.pm.ps.weapon,
            i32::try_from(WP_MACHINEGUN).unwrap_or(2),
            "pm.ps.weapon must be WP_MACHINEGUN (2) on fresh spawn"
        );
        assert_eq!(
            session.pm.ps.stats[STAT_WEAPONS],
            (1 << WP_GAUNTLET) | (1 << WP_MACHINEGUN),
            "fresh spawn STAT_WEAPONS must only contain Gauntlet + Machinegun"
        );
        assert_eq!(
            session.weapons.ammo_for_slot(WeaponSlot::Gauntlet.index()),
            -1
        );
        assert_eq!(
            session
                .weapons
                .ammo_for_slot(WeaponSlot::Machinegun.index()),
            100
        );
        assert_eq!(session.pm.ps.ammo[WP_GAUNTLET], -1);
        assert_eq!(session.pm.ps.ammo[WP_MACHINEGUN], 100);
        assert_eq!(session.pm.ps.stats[STAT_HEALTH], 125);
        assert_eq!(session.pm.ps.stats[STAT_MAX_HEALTH], 100);
        assert_eq!(session.pm.ps.stats[STAT_ARMOR], 0);
        for slot in &WeaponSlot::ALL[2..] {
            assert!(
                !session.weapons.owns_slot(slot.index()),
                "fresh spawn must not own {}",
                slot.name()
            );
            assert_eq!(session.weapons.ammo_for_slot(slot.index()), 0);
        }

        // Authentic 1 Hz over-100 health decay ticks 125 -> 100 over 25 seconds and stops at 100.
        for step in 1_i32..=150 {
            session.step_timers(1_000 + step * 200);
        }
        assert_eq!(
            session.pm.ps.stats[STAT_HEALTH], 100,
            "1 Hz over-100 health decay must settle at STAT_MAX_HEALTH (100)"
        );
    }

    #[test]
    fn tdm_spawn_and_respawn_grant_50_machinegun_bullets() {
        use ioq3_game::bg_public::GT_TEAM;

        let map = make_synthetic_map_world(
            r#"{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "90" }"#,
        );
        let mut tdm_session = create_gameplay_session(
            &map,
            Arc::new(BotRoster::default()),
            None,
            None,
            None,
            None,
            0,
            2.0,
            NoclipMode::Disabled,
            GT_TEAM,
            2_000,
        );
        assert_eq!(
            tdm_session
                .weapons
                .ammo_for_slot(WeaponSlot::Machinegun.index()),
            50,
            "TDM fresh spawn must grant 50 Machinegun bullets"
        );
        assert_eq!(tdm_session.pm.ps.stats[STAT_HEALTH], 125);
        assert_eq!(tdm_session.pm.ps.stats[STAT_ARMOR], 0);

        tdm_session
            .weapons
            .give_weapon(WeaponSlot::Railgun.index(), 10);
        tdm_session.pm.ps.stats[STAT_ARMOR] = 75;
        tdm_session.pm.ps.stats[STAT_HEALTH] = 0;
        respawn_player_at_pose(&mut tdm_session, [0.0; 3], 0.0, GT_TEAM, 5_000);
        assert_eq!(tdm_session.pm.ps.stats[STAT_HEALTH], 125);
        assert_eq!(tdm_session.pm.ps.stats[STAT_ARMOR], 0);
        assert_eq!(tdm_session.selected_weapon, WeaponSlot::Machinegun.index());
        assert_eq!(
            tdm_session
                .weapons
                .ammo_for_slot(WeaponSlot::Machinegun.index()),
            50
        );
        assert!(!tdm_session.weapons.owns_slot(WeaponSlot::Railgun.index()));
    }

    #[test]
    fn switching_to_unowned_slots_refused_until_given_and_give_cheats_work() {
        use ioq3_game::bg_public::GT_FFA;

        let map = make_synthetic_map_world(
            r#"{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }"#,
        );
        let mut session = create_gameplay_session(
            &map,
            Arc::new(BotRoster::default()),
            None,
            None,
            None,
            None,
            0,
            2.0,
            NoclipMode::Disabled,
            GT_FFA,
            1_000,
        );
        let mut console = ConsoleState::new();

        // Attempting to switch to unowned slots 3..=9 (indices 2..=8) must be refused.
        for slot_idx in 2..WEAPON_COUNT {
            assert!(
                !session.select_owned_weapon(slot_idx, 1_100),
                "unowned slot index {slot_idx} must be refused"
            );
            assert_eq!(
                session.selected_weapon,
                WeaponSlot::Machinegun.index(),
                "selected weapon must remain Machinegun after refusing slot index {slot_idx}"
            );
        }
        // Switching to owned Gauntlet (slot 1 / index 0) succeeds.
        assert!(session.select_owned_weapon(WeaponSlot::Gauntlet.index(), 1_200));
        assert_eq!(session.selected_weapon, WeaponSlot::Gauntlet.index());
        assert!(session.select_owned_weapon(WeaponSlot::Machinegun.index(), 1_300));
        assert_eq!(session.selected_weapon, WeaponSlot::Machinegun.index());

        // `/give <weapon>` grants that weapon + authentic starter ammo, unlocking selection.
        apply_give_cheat("rocket launcher", &mut session, &mut console);
        assert!(
            session
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index())
        );
        assert_eq!(
            session
                .weapons
                .ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            10
        );
        assert!(session.select_owned_weapon(WeaponSlot::RocketLauncher.index(), 1_400));
        assert_eq!(session.selected_weapon, WeaponSlot::RocketLauncher.index());

        apply_give_cheat("weapon_lightning", &mut session, &mut console);
        assert!(session.weapons.owns_slot(WeaponSlot::LightningGun.index()));
        assert_eq!(
            session
                .weapons
                .ammo_for_slot(WeaponSlot::LightningGun.index()),
            100
        );

        // `/give all` grants all 9 weapons with 200 ammo, 200 health, and 200 armor.
        apply_give_cheat("all", &mut session, &mut console);
        assert_eq!(session.pm.ps.stats[STAT_HEALTH], 200);
        assert_eq!(session.pm.ps.stats[STAT_ARMOR], 200);
        for slot in WeaponSlot::ALL {
            assert!(
                session.weapons.owns_slot(slot.index()),
                "/give all must grant {}",
                slot.name()
            );
            let expected_ammo = if slot.has_infinite_ammo() { -1 } else { 200 };
            assert_eq!(session.weapons.ammo_for_slot(slot.index()), expected_ammo);
        }
    }

    #[test]
    fn explicit_cli_weapon_flag_equips_requested_weapon_with_starter_ammo() {
        use ioq3_game::bg_public::{GT_FFA, WP_LIGHTNING};

        let map = make_synthetic_map_world(
            r#"{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }"#,
        );
        // CLI `--weapon 7` maps to slot index 6 (Lightning Gun).
        let session = create_gameplay_session(
            &map,
            Arc::new(BotRoster::default()),
            None,
            None,
            None,
            Some(WeaponSlot::LightningGun.index()),
            0,
            2.0,
            NoclipMode::Disabled,
            GT_FFA,
            1_000,
        );
        assert_eq!(
            session.selected_weapon,
            WeaponSlot::LightningGun.index(),
            "explicit --weapon 7 must select Lightning Gun"
        );
        assert_eq!(
            session.pm.ps.weapon,
            i32::try_from(WP_LIGHTNING).unwrap_or(6)
        );
        assert!(session.weapons.owns_slot(WeaponSlot::Gauntlet.index()));
        assert!(session.weapons.owns_slot(WeaponSlot::Machinegun.index()));
        assert!(session.weapons.owns_slot(WeaponSlot::LightningGun.index()));
        assert_eq!(
            session
                .weapons
                .ammo_for_slot(WeaponSlot::LightningGun.index()),
            WeaponSlot::LightningGun.starting_ammo()
        );
        assert!(
            !session
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index()),
            "explicit --weapon 7 must not silently grant unrelated weapons"
        );
        assert!(
            !session.weapons.owns_slot(WeaponSlot::Railgun.index()),
            "explicit --weapon 7 must not silently grant unrelated weapons"
        );
    }

    fn run_q3dm1_rocket_pickup(clip: &ClipMap, autoswitch: AutoswitchMode) -> GameplaySession {
        use ioq3_game::bg_public::GT_FFA;

        let mut world = ActiveMapWorld {
            map_name: "q3dm1".to_owned(),
            bsp_bytes: Vec::new(),
            entity_string: clip.entity_string.clone(),
            collider: Collider::new(clip.clone()),
            world_sim: WorldTriggerSim::from_map(&clip.entity_string, clip),
            item_models: Vec::new(),
            scene: SceneEntities {
                spawn: None,
                brushes: Vec::new(),
                portals: Vec::new(),
            },
            map_center: [0.0; 3],
            map_radius: 1024.0,
            spawn_feet: [0.0; 3],
            spawn_yaw: 0.0,
            surf_count: 0,
            lm_count: 0,
            fog_count: 0,
        };
        let rl_origin = world
            .world_sim
            .items()
            .iter()
            .find(|item| item.classname() == "weapon_rocketlauncher")
            .expect("q3dm1 contains weapon_rocketlauncher")
            .origin();
        let mut session = create_gameplay_session(
            &world,
            Arc::new(BotRoster::default()),
            None,
            None,
            None,
            None,
            0,
            2.0,
            NoclipMode::Disabled,
            GT_FFA,
            1_000,
        );
        assert!(
            !session
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index()),
            "fresh q3dm1 spawn must not own Rocket Launcher"
        );
        assert_eq!(session.selected_weapon, WeaponSlot::Machinegun.index());

        session.pm.ps.origin = rl_origin;
        let trig = world
            .world_sim
            .step_player_triggers(&mut session.pm.ps, 1_500);
        let picked_rl = trig
            .picked_up
            .iter()
            .find(|p| p.classname == "weapon_rocketlauncher")
            .expect("walking onto q3dm1 rocket launcher must trigger pickup");
        apply_item_pickup_to_session(picked_rl, &mut session, autoswitch, 1_500);
        session
    }

    #[test]
    fn q3dm1_weapon_pickup_grants_ownership_ammo_and_honors_cg_autoswitch() {
        let base_dir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(base_dir) else {
            return;
        };
        let Ok(bsp_bytes) = paks.load_bsp("q3dm1") else {
            return;
        };
        let Ok(clip) = ClipMap::load(&bsp_bytes) else {
            return;
        };

        let session_on = run_q3dm1_rocket_pickup(&clip, AutoswitchMode::Enabled);
        assert!(
            session_on
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index()),
            "picking up weapon_rocketlauncher must grant ownership"
        );
        assert_eq!(
            session_on
                .weapons
                .ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            10,
            "picking up weapon_rocketlauncher must grant 10 rockets"
        );
        assert_eq!(
            session_on.selected_weapon,
            WeaponSlot::RocketLauncher.index(),
            "cg_autoswitch = 1 must switch to newly picked-up Rocket Launcher"
        );

        let session_off = run_q3dm1_rocket_pickup(&clip, AutoswitchMode::Disabled);
        assert!(
            session_off
                .weapons
                .owns_slot(WeaponSlot::RocketLauncher.index()),
            "cg_autoswitch = 0 must still grant weapon ownership"
        );
        assert_eq!(
            session_off
                .weapons
                .ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            10,
            "cg_autoswitch = 0 must still grant 10 rockets"
        );
        assert_eq!(
            session_off.selected_weapon,
            WeaponSlot::Machinegun.index(),
            "cg_autoswitch = 0 must keep Machinegun selected"
        );
    }

    fn make_chat_test_pakset(tag: &str) -> (PathBuf, PakSet) {
        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let basedir =
            std::env::temp_dir().join(format!("ioq3_chat_test_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&basedir);
        std::fs::create_dir_all(basedir.join("sound").join("player"))
            .expect("create sound/player dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");
        let talk_wav = build_test_stereo_wav(&[[9_000, 9_000]; 256], 22_050);
        std::fs::write(
            basedir.join("sound").join("player").join("talk.wav"),
            talk_wav,
        )
        .expect("write talk.wav");
        let paks = PakSet::open(&basedir).expect("open chat test pakset");
        (basedir, paks)
    }

    #[test]
    fn offline_chat_say_say_team_and_tell_echo_to_console_and_notify_lines() {
        let mut console = ConsoleState::new();
        console.update(1_000, 0.0);
        console.set_cvar_external("name", "Sarge");
        let (basedir, paks) = make_chat_test_pakset("offline");
        let mut sub = ClientSubsystems::new();
        let mut audio = ClientAudio::open_headless(None);

        // In-game plain console text routes to HostCommand::Say and prints `<name>: ^2<text>`.
        console.open();
        for ch in "hello arena".chars() {
            console.handle_char(ch);
        }
        console.handle_key_with_context(13, false, false, true);
        let cmds = console.drain_typed_host_commands();
        assert_eq!(cmds, vec![HostCommand::Say("hello arena".to_owned())]);
        for cmd in &cmds {
            assert!(apply_chat_host_command(
                cmd,
                ClientConnState::Active,
                &paks,
                &mut sub,
                &mut console,
                &mut audio,
            ));
        }
        console.close();

        assert!(
            audio.sound().active_channel_count() >= 1,
            "offline say must trigger sound/player/talk.wav"
        );
        assert_audio_mixes_nonzero(&mut audio, "offline say talk.wav");

        let notify: Vec<String> = console
            .notify_lines(1_100, 8)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert!(
            notify.iter().any(|line| line == "Sarge: ^2hello arena"),
            "offline say must echo `<player_name>: ^2<text>` to console and notify lines, got {notify:?}"
        );
        assert!(
            !notify.iter().any(|line| line.contains("Unknown command")),
            "in-game chat must never emit Unknown command"
        );

        // Team chat and tell echo cleanly in offline mode as well.
        assert!(apply_chat_host_command(
            &HostCommand::SayTeam("guard quad".to_owned()),
            ClientConnState::Active,
            &paks,
            &mut sub,
            &mut console,
            &mut audio,
        ));
        assert!(apply_chat_host_command(
            &HostCommand::Tell {
                target: "Visor".to_owned(),
                text: "nice rail".to_owned(),
            },
            ClientConnState::Active,
            &paks,
            &mut sub,
            &mut console,
            &mut audio,
        ));
        let lines: Vec<String> = console
            .lines()
            .iter()
            .map(|line| String::from_utf8_lossy(&line.text).into_owned())
            .collect();
        assert!(lines.iter().any(|l| l == "(Sarge): ^5guard quad"));
        assert!(lines.iter().any(|l| l == "[Sarge -> Visor]: ^6nice rail"));
        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn multiplayer_chat_queues_reliable_commands_and_incoming_chat_strips_escape_char() {
        let server_sock =
            std::net::UdpSocket::bind("127.0.0.1:0").expect("bind loopback test server socket");
        let server_addr = server_sock
            .local_addr()
            .expect("query loopback test server addr");
        let session =
            UdpClientSession::connect(&server_addr.to_string(), ClientUserInfo::default(), 1_000)
                .expect("connect test UDP session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let mut sub = ClientSubsystems::new();
        sub.mp_client = Some(mp);
        let mut console = ConsoleState::new();
        console.update(1_500, 0.0);
        let (basedir, paks) = make_chat_test_pakset("mp");
        let mut audio = ClientAudio::open_headless(None);

        for cmd in [
            HostCommand::Say("good game".to_owned()),
            HostCommand::SayTeam("base clear".to_owned()),
            HostCommand::Tell {
                target: "2".to_owned(),
                text: "nice shot".to_owned(),
            },
        ] {
            assert!(apply_chat_host_command(
                &cmd,
                ClientConnState::Active,
                &paks,
                &mut sub,
                &mut console,
                &mut audio,
            ));
        }
        let mp_ref = sub.mp_client.as_ref().expect("mp client present");
        assert_eq!(
            mp_ref.pending_reliable_commands(),
            vec![
                "say \"good game\"".to_owned(),
                "say_team \"base clear\"".to_owned(),
                "tell 2 \"nice shot\"".to_owned(),
            ],
            "multiplayer chat must queue quoted reliable client commands"
        );
        assert!(
            console.lines().is_empty(),
            "multiplayer chat must not double-echo locally before server broadcast"
        );
        assert_eq!(
            audio.sound().active_channel_count(),
            0,
            "multiplayer chat waits for server chat broadcast before playing talk.wav"
        );

        // Incoming server `chat "Sarge\x19: ^2gg"` renders `Sarge: ^2gg` in console + notify
        // with all 0x19 chat escape bytes stripped cleanly and plays sound/player/talk.wav.
        let mut gameplay = make_test_session(1_500);
        let parsed = ioq3_cgame::cg_snapshot::parse_server_command("chat \"Sarge\x19: ^2gg\"");
        let parsed_text = match parsed {
            ioq3_cgame::cg_snapshot::ServerCmdEvent::Chat { text, .. } => text,
            other => panic!("expected Chat server command, got {other:?}"),
        };
        assert_eq!(parsed_text, "Sarge: ^2gg");

        let events = vec![
            MpFrameEvent::Chat(parsed_text),
            // Also verify handle_mp_events strips raw `\x19` defensively even if passed directly.
            MpFrameEvent::Chat("(Visor)\x19: \x19^5incoming".to_owned()),
        ];
        let disconnected = handle_mp_events(
            mp_ref,
            &events,
            &mut gameplay,
            &paks,
            &mut audio,
            &mut console,
            1_500,
        );
        assert!(!disconnected);
        assert!(
            audio.sound().active_channel_count() >= 1,
            "incoming server chat must play sound/player/talk.wav"
        );
        assert_audio_mixes_nonzero(&mut audio, "incoming server chat talk.wav");

        let notify: Vec<String> = console
            .notify_lines(1_600, 8)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(
            notify,
            vec!["Sarge: ^2gg".to_owned(), "(Visor): ^5incoming".to_owned()],
            "incoming server chat must appear in console/notify without 0x19 escape bytes"
        );
        assert!(
            notify.iter().all(|line| !line.contains('\x19')),
            "rendered chat lines must never contain raw 0x19 bytes"
        );
        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn messagemode_t_and_y_keybinds_open_prompt_submit_chat_and_cancel_on_escape() {
        let mut sub = ClientSubsystems::new();
        let mut console = ConsoleState::new();
        let mut swallow_text_input = false;
        let mut swallow_chat_char = None;

        // Pressing `t` in-game triggers `messagemode` -> `say: ` prompt and arms swallow for `t`.
        let outcome_t = sub
            .keybinds
            .handle_key_edge(i32::from(b't'), KeyEdge::Pressed);
        dispatch_ingame_keybind_outcome(
            outcome_t,
            i32::from(b't'),
            &mut sub,
            &mut console,
            &mut swallow_text_input,
            &mut swallow_chat_char,
        );
        assert_eq!(sub.chat_prompt.mode(), Some(ChatPromptMode::Say));
        assert_eq!(swallow_chat_char, Some(b't'));

        // Simulate SDL_TEXTINPUT for the triggering `t` (swallowed), then typing `gg wp`, then Enter.
        if let Some(expected) = swallow_chat_char.take()
            && b"t".len() == 1
            && b"t"[0].to_ascii_lowercase() == expected
        {
            // swallowed cleanly
        } else {
            sub.chat_prompt.handle_char('t');
        }
        for ch in "gg wp".chars() {
            sub.chat_prompt.handle_char(ch);
        }
        assert_eq!(sub.chat_prompt.input(), b"gg wp");
        match sub.chat_prompt.handle_key(13) {
            ChatPromptAction::Submit(cmd) => console.queue_host_command(&cmd),
            other => panic!("expected Submit on Enter, got {other:?}"),
        }
        assert!(!sub.chat_prompt.is_active());
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Say("gg wp".to_owned())]
        );

        // Pressing `y` in-game triggers `messagemode2` -> `say_team: `, and Escape cancels cleanly.
        let outcome_y = sub
            .keybinds
            .handle_key_edge(i32::from(b'y'), KeyEdge::Pressed);
        dispatch_ingame_keybind_outcome(
            outcome_y,
            i32::from(b'y'),
            &mut sub,
            &mut console,
            &mut swallow_text_input,
            &mut swallow_chat_char,
        );
        assert_eq!(sub.chat_prompt.mode(), Some(ChatPromptMode::SayTeam));
        assert_eq!(swallow_chat_char, Some(b'y'));
        for ch in "aborted".chars() {
            sub.chat_prompt.handle_char(ch);
        }
        assert_eq!(sub.chat_prompt.handle_key(27), ChatPromptAction::Cancelled);
        assert!(!sub.chat_prompt.is_active());
        assert_eq!(
            console.drain_typed_host_commands(),
            Vec::<HostCommand>::new()
        );
    }

    #[test]
    fn mp_usercmd_carries_weapon_server_time_talk_and_pm_dead_respawn_buttons() {
        let mut keybinds = ClientKeyBinds::with_q3_defaults();
        let keys = vec![0_u8; 300];

        // While alive with WP_RAILGUN (7) and synced server_time = 40_000_100:
        keybinds
            .held_actions_mut()
            .set_action(HeldAction::Forward, None, KeyEdge::Pressed);
        let alive_cmd = build_mp_usercmd(
            &MovementInput {
                server_time: 40_000_100,
                pitch: -10.0,
                yaw: 90.0,
                firing: false,
                input_captured: false,
                run_mode: RunMode::AlwaysRun,
                keys: &keys,
                keybinds: &keybinds,
            },
            7,
            0,
        );
        assert_eq!(alive_cmd.server_time, 40_000_100);
        assert_eq!(
            alive_cmd.weapon, 7,
            "cmd.weapon must carry active WP_RAILGUN"
        );
        assert_eq!(
            alive_cmd.forward_move, 127,
            "HeldAction::Forward drives forward_move"
        );
        assert_eq!(alive_cmd.buttons & BUTTON_TALK, 0);

        // While PM_DEAD, pressing fire/jump sends BUTTON_ATTACK so server respawns the player.
        let respawn_cmd = build_mp_usercmd(
            &MovementInput {
                server_time: 40_002_000,
                pitch: 0.0,
                yaw: 0.0,
                firing: true,
                input_captured: false,
                run_mode: RunMode::AlwaysRun,
                keys: &keys,
                keybinds: &keybinds,
            },
            2,
            BUTTON_USE_HOLDABLE,
        );
        assert_ne!(
            respawn_cmd.buttons & BUTTON_ATTACK,
            0,
            "PM_DEAD fire/jump must set BUTTON_ATTACK"
        );
        assert_ne!(
            respawn_cmd.buttons & BUTTON_USE_HOLDABLE,
            0,
            "use_holdable must set BUTTON_USE_HOLDABLE"
        );
        assert_eq!(respawn_cmd.weapon, 2);

        // When console/UI is open, BUTTON_TALK is set and movement is zeroed.
        let talk_cmd = build_mp_usercmd(
            &MovementInput {
                server_time: 40_002_100,
                pitch: 0.0,
                yaw: 0.0,
                firing: false,
                input_captured: true,
                run_mode: RunMode::AlwaysRun,
                keys: &keys,
                keybinds: &keybinds,
            },
            2,
            BUTTON_TALK,
        );
        assert_ne!(talk_cmd.buttons & BUTTON_TALK, 0);
        assert_eq!(talk_cmd.forward_move, 0);
    }

    #[test]
    fn reload_map_world_entities_resyncs_items_and_visual_models_across_gametype_changes() {
        use ioq3_game::bg_public::GT_TEAM;

        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };
        let Ok(bytes) = paks.load_bsp("q3dm6") else {
            return;
        };
        let clip = ClipMap::load(&bytes).expect("parse maps/q3dm6.bsp");
        let entity_string = clip.entity_string.clone();
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        let initial_scene = build_scene_entities(&entity_string, GT_FFA, &mut renderer);
        let initial_sim = WorldTriggerSim::from_map_for_gametype(&entity_string, &clip, GT_FFA);
        let initial_models = register_item_render_handles(initial_sim.items(), &mut renderer);
        let (spawn_feet, spawn_yaw) = resolve_spawn_pose(&initial_scene, [0.0; 3], 1024.0);

        let mut map_world = ActiveMapWorld {
            map_name: "q3dm6".to_owned(),
            bsp_bytes: Vec::new(),
            entity_string,
            collider: Collider::new(clip),
            world_sim: initial_sim,
            item_models: initial_models,
            scene: initial_scene,
            map_center: [0.0; 3],
            map_radius: 1024.0,
            spawn_feet,
            spawn_yaw,
            surf_count: 0,
            lm_count: 0,
            fog_count: 0,
        };

        assert_eq!(
            map_world.world_sim.items().len(),
            map_world.item_models.len(),
            "FFA item_models must match world_sim.items() length"
        );
        assert!(
            map_world
                .world_sim
                .items()
                .iter()
                .any(|item| item.classname() == "holdable_teleporter"),
            "q3dm6 FFA must include holdable_teleporter"
        );

        // Simulate `g_gametype 3; map_restart` -> TDM item set and visual models re-filtered in lockstep.
        reload_map_world_entities(&mut map_world, GT_TEAM, &mut renderer);
        assert_eq!(
            map_world.world_sim.items().len(),
            map_world.item_models.len(),
            "TDM item_models must match world_sim.items() length after map_restart"
        );
        assert!(
            !map_world
                .world_sim
                .items()
                .iter()
                .any(|item| item.classname() == "holdable_teleporter"),
            "q3dm6 TDM must exclude notteam holdable_teleporter after map_restart"
        );
        assert!(
            map_world.world_sim.items().iter().any(|item| {
                let o = item.origin();
                item.classname() == "item_armor_body"
                    && (o[0] - 256.0).abs() <= 4.0
                    && (o[1] + 1344.0).abs() <= 4.0
            }),
            "q3dm6 TDM must spawn item_armor_body at (256, -1344) after map_restart"
        );

        // Switch back to FFA (`g_gametype 0; map_restart`).
        reload_map_world_entities(&mut map_world, GT_FFA, &mut renderer);
        assert_eq!(
            map_world.world_sim.items().len(),
            map_world.item_models.len(),
            "reloaded FFA item_models must match world_sim.items() length"
        );
        assert!(
            map_world
                .world_sim
                .items()
                .iter()
                .any(|item| item.classname() == "holdable_teleporter"),
            "q3dm6 FFA must restore holdable_teleporter after switching back from TDM"
        );
    }

    struct OfflineStaircaseHost {
        first_step_x: f32,
        step_count: u16,
        step_height: f32,
        step_depth: f32,
    }

    impl OfflineStaircaseHost {
        fn box_planes(
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            maxs: [f32; 3],
            bmins: [f32; 3],
            bmaxs: [f32; 3],
        ) -> [([f32; 3], f32, u8, f32, f32); 6] {
            [
                (
                    [-1.0, 0.0, 0.0],
                    -bmins[0],
                    1,
                    bmins[0] - (start[0] + maxs[0]),
                    bmins[0] - (end[0] + maxs[0]),
                ),
                (
                    [1.0, 0.0, 0.0],
                    bmaxs[0],
                    0,
                    (start[0] + mins[0]) - bmaxs[0],
                    (end[0] + mins[0]) - bmaxs[0],
                ),
                (
                    [0.0, -1.0, 0.0],
                    -bmins[1],
                    2,
                    bmins[1] - (start[1] + maxs[1]),
                    bmins[1] - (end[1] + maxs[1]),
                ),
                (
                    [0.0, 1.0, 0.0],
                    bmaxs[1],
                    0,
                    (start[1] + mins[1]) - bmaxs[1],
                    (end[1] + mins[1]) - bmaxs[1],
                ),
                (
                    [0.0, 0.0, -1.0],
                    -bmins[2],
                    4,
                    bmins[2] - (start[2] + maxs[2]),
                    bmins[2] - (end[2] + maxs[2]),
                ),
                (
                    [0.0, 0.0, 1.0],
                    bmaxs[2],
                    0,
                    (start[2] + mins[2]) - bmaxs[2],
                    (end[2] + mins[2]) - bmaxs[2],
                ),
            ]
        }

        fn trace_box_solid(
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            maxs: [f32; 3],
            bmins: [f32; 3],
            bmaxs: [f32; 3],
        ) -> TraceResult {
            use ioq3_qcommon::cm_bounds::SURFACE_CLIP_EPSILON;
            use ioq3_qcommon::cm_load::{CONTENTS_SOLID, CPlane};

            let planes = Self::box_planes(start, end, mins, maxs, bmins, bmaxs);
            let mut result = TraceResult {
                endpos: end,
                ..TraceResult::default()
            };
            let mut enter_frac = -1.0_f32;
            let mut leave_frac = 1.0_f32;
            let mut clip_plane = None;
            let mut startout = false;
            let mut getout = false;
            for (normal, dist, signbits, d1, d2) in planes {
                if d2 > 0.0 {
                    getout = true;
                }
                if d1 > 0.0 {
                    startout = true;
                }
                if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
                    return result;
                }
                if d1 <= 0.0 && d2 <= 0.0 {
                    continue;
                }
                if d1 > d2 {
                    let frac = ((d1 - SURFACE_CLIP_EPSILON) / (d1 - d2)).max(0.0);
                    if frac > enter_frac {
                        enter_frac = frac;
                        clip_plane = Some(CPlane {
                            normal,
                            dist,
                            signbits,
                        });
                    }
                } else {
                    let frac = ((d1 + SURFACE_CLIP_EPSILON) / (d1 - d2)).min(1.0);
                    if frac < leave_frac {
                        leave_frac = frac;
                    }
                }
            }
            if !startout {
                result.startsolid = true;
                if !getout {
                    result.allsolid = true;
                    result.fraction = 0.0;
                    result.endpos = start;
                    result.contents = CONTENTS_SOLID;
                }
                return result;
            }
            if enter_frac < leave_frac && enter_frac > -1.0 && enter_frac < result.fraction {
                let enter = enter_frac.max(0.0);
                result.fraction = enter;
                result.endpos = [
                    start[0] + enter * (end[0] - start[0]),
                    start[1] + enter * (end[1] - start[1]),
                    start[2] + enter * (end[2] - start[2]),
                ];
                if let Some(plane) = clip_plane {
                    result.plane = plane;
                }
                result.contents = CONTENTS_SOLID;
            }
            result
        }
    }

    impl PmoveHost for OfflineStaircaseHost {
        fn trace(
            &mut self,
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            maxs: [f32; 3],
            _pass: i32,
            _mask: i32,
        ) -> (TraceResult, i32) {
            let mut best = Self::trace_box_solid(
                start,
                end,
                mins,
                maxs,
                [-1024.0, -512.0, -64.0],
                [4096.0, 512.0, 0.0],
            );
            let mut hit = best.fraction < 1.0 || best.startsolid;
            for i in 0..self.step_count {
                let x0 = self.first_step_x + f32::from(i) * self.step_depth;
                let x1 = if i + 1 == self.step_count {
                    4096.0
                } else {
                    x0 + self.step_depth
                };
                let z1 = f32::from(i + 1) * self.step_height;
                let tr = Self::trace_box_solid(
                    start,
                    end,
                    mins,
                    maxs,
                    [x0, -512.0, 0.0],
                    [x1, 512.0, z1],
                );
                if tr.allsolid || tr.fraction < best.fraction {
                    best = tr;
                    hit = true;
                } else if tr.startsolid {
                    best.startsolid = true;
                }
                if best.allsolid {
                    break;
                }
            }
            (
                best,
                if hit || best.startsolid {
                    ENTITYNUM_WORLD
                } else {
                    ENTITYNUM_NONE
                },
            )
        }

        fn point_contents(&mut self, _point: [f32; 3], _pass: i32) -> i32 {
            0
        }
    }

    #[test]
    fn offline_staircase_camera_smooths_four_16_unit_steps_over_200ms_without_snapping() {
        use ioq3_cgame::cg_view::MAX_STEP_CHANGE;

        let mut session = make_test_session(1000);
        session.yaw = 0.0;
        session.pitch = 0.0;
        session.roll = 0.0;
        session.pm.ps.origin = [0.0, 0.0, 24.125];
        session.pm.ps.velocity = [320.0, 0.0, 0.0];
        session.pm.ps.ground_entity_num = ENTITYNUM_WORLD;
        session.view_state.seed_player_state(&session.pm.ps);

        let view_config = ViewConfig {
            bob_up: 0.0,
            bob_pitch: 0.0,
            bob_roll: 0.0,
            run_pitch: 0.0,
            run_roll: 0.0,
            ..ViewConfig::default()
        };
        let mut host = OfflineStaircaseHost {
            first_step_x: 96.0,
            step_count: 4,
            step_height: 16.0,
            step_depth: 24.0,
        };

        let mut time_ms = 1000;
        let mut prev_cam_z =
            compute_offline_first_person_view(&mut session, &view_config, time_ms).origin[2];
        let mut max_raw_origin_jump = 0.0_f32;
        let mut max_unsaturated_cam_jump = 0.0_f32;
        let mut max_cam_jump = 0.0_f32;
        let mut max_step_change = 0.0_f32;
        let mut observed_clamp = false;

        for _ in 0..80 {
            time_ms += 16;
            let prev_origin_z = session.pm.ps.origin[2];
            session.pm.cmd = UserCmd {
                server_time: time_ms,
                forward_move: 127,
                ..UserCmd::default()
            };
            pmove(&mut session.pm, &mut host);
            max_raw_origin_jump = max_raw_origin_jump.max(session.pm.ps.origin[2] - prev_origin_z);

            let (forward, right, up) = angle_vectors(&[session.pitch, session.yaw, session.roll]);
            let step_view_axis = [forward, [-right[0], -right[1], -right[2]], up];
            session
                .view_state
                .transition_player_state(time_ms, &session.pm.ps, &step_view_axis);
            max_step_change = max_step_change.max(session.view_state.step_change);
            let clamped_this_frame =
                (session.view_state.step_change - MAX_STEP_CHANGE).abs() < 1e-3;
            if clamped_this_frame {
                observed_clamp = true;
            }

            let pose = compute_offline_first_person_view(&mut session, &view_config, time_ms);
            let cam_dz = pose.origin[2] - prev_cam_z;
            assert!(
                cam_dz >= -1e-4,
                "offline stair camera must not dip downward (dz={cam_dz:.4} at t={time_ms})"
            );
            assert!(
                (session.pm.ps.origin[2] + 26.0) - pose.origin[2] <= MAX_STEP_CHANGE + 1e-3,
                "offline camera lag must never exceed MAX_STEP_CHANGE=32"
            );
            if !clamped_this_frame {
                max_unsaturated_cam_jump = max_unsaturated_cam_jump.max(cam_dz);
            }
            max_cam_jump = max_cam_jump.max(cam_dz);
            prev_cam_z = pose.origin[2];
        }

        assert!(
            max_raw_origin_jump >= 15.5,
            "pmove must climb 16-unit stairs (max raw origin jump = {max_raw_origin_jump:.2})"
        );
        assert!(
            observed_clamp && max_step_change <= MAX_STEP_CHANGE + 1e-4,
            "rapid 16-unit steps must accumulate and clamp to MAX_STEP_CHANGE=32 (max={max_step_change:.2})"
        );
        assert!(
            max_unsaturated_cam_jump < 3.5,
            "offline camera vieworg[2] must rise smoothly (< 3.5 u/frame instead of 16 u snap; got {max_unsaturated_cam_jump:.3})"
        );
        assert!(
            max_cam_jump < 8.5,
            "even when MAX_STEP_CHANGE clamps on step 4, rise must stay well below 16u snap (got {max_cam_jump:.3})"
        );
        assert!(
            (prev_cam_z - (session.pm.ps.origin[2] + 26.0)).abs() < 0.05,
            "offline camera must converge to origin[2] + 26 after STEP_TIME (cam={prev_cam_z:.3}, target={:.3})",
            session.pm.ps.origin[2] + 26.0
        );
    }

    #[test]
    fn asset_offline_real_q3dm6_and_q3dm1_staircases_smooth_camera_rise() {
        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real BSP offline stair smoothing test: assets missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open pak set");
        let view_config = ViewConfig {
            bob_up: 0.0,
            bob_pitch: 0.0,
            bob_roll: 0.0,
            run_pitch: 0.0,
            run_roll: 0.0,
            ..ViewConfig::default()
        };

        // Authentic staircases in q3dm6 (16 steps, +128u) and q3dm1 (5 steps, +40u).
        for (map_name, start_origin, yaw_deg, expected_min_rise) in [
            ("q3dm6", [888.0_f32, -768.0, 408.0], 135.0_f32, 64.0_f32),
            ("q3dm1", [416.0_f32, 824.0, -16.0], 180.0_f32, 24.0_f32),
        ] {
            let bytes = paks.load_bsp(map_name).expect("load map bsp");
            let clip = ClipMap::load(&bytes).expect("load clipmap");
            let mut session = make_test_session(1000);
            session.yaw = yaw_deg;
            session.pitch = 0.0;
            session.roll = 0.0;
            session.pm.ps.origin = start_origin;
            session.pm.ps.velocity = [0.0; 3];
            session.pm.ps.ground_entity_num = ENTITYNUM_NONE;
            session.view_state.seed_player_state(&session.pm.ps);

            let yaw_short = angle_to_short(yaw_deg);
            let mut time_ms = 1000;
            // Settle onto spawn floor.
            for _ in 0..10 {
                time_ms += 16;
                session.pm.cmd = UserCmd {
                    server_time: time_ms,
                    angles: [0, yaw_short, 0],
                    ..UserCmd::default()
                };
                pmove(&mut session.pm, &mut ClientPmoveHost { map: &clip });
                let (forward, right, up) =
                    angle_vectors(&[session.pitch, session.yaw, session.roll]);
                let axis = [forward, [-right[0], -right[1], -right[2]], up];
                session
                    .view_state
                    .transition_player_state(time_ms, &session.pm.ps, &axis);
            }

            let start_z = session.pm.ps.origin[2];
            let mut prev_cam_z =
                compute_offline_first_person_view(&mut session, &view_config, time_ms).origin[2];
            let mut max_raw_step_jump = 0.0_f32;
            let mut max_cam_jump = 0.0_f32;

            for _ in 0..95 {
                time_ms += 16;
                let prev_origin_z = session.pm.ps.origin[2];
                session.pm.cmd = UserCmd {
                    server_time: time_ms,
                    angles: [0, yaw_short, 0],
                    forward_move: 127,
                    ..UserCmd::default()
                };
                pmove(&mut session.pm, &mut ClientPmoveHost { map: &clip });
                max_raw_step_jump = max_raw_step_jump.max(session.pm.ps.origin[2] - prev_origin_z);

                let (forward, right, up) =
                    angle_vectors(&[session.pitch, session.yaw, session.roll]);
                let axis = [forward, [-right[0], -right[1], -right[2]], up];
                session
                    .view_state
                    .transition_player_state(time_ms, &session.pm.ps, &axis);

                let pose = compute_offline_first_person_view(&mut session, &view_config, time_ms);
                max_cam_jump = max_cam_jump.max(pose.origin[2] - prev_cam_z);
                prev_cam_z = pose.origin[2];
            }

            let total_rise = session.pm.ps.origin[2] - start_z;
            assert!(
                total_rise >= expected_min_rise,
                "{map_name} must climb real BSP stairs (rise={total_rise:.1}, expected >= {expected_min_rise:.1})"
            );
            assert!(
                max_raw_step_jump >= 7.5,
                "{map_name} raw pmove must step discrete 8u BSP risers (max raw jump={max_raw_step_jump:.2})"
            );
            assert!(
                max_cam_jump < 3.5,
                "{map_name} offline camera must smooth BSP stair steps (< 3.5 u/frame instead of {max_raw_step_jump:.1} u snap; got {max_cam_jump:.3})"
            );
        }
    }

    fn assert_audio_mixes_nonzero(audio: &mut ClientAudio, label: &str) {
        audio.update(
            [0.0; 3],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            0.05,
        );
        assert!(
            audio.last_mixed_pcm().iter().any(|&s| s != 0),
            "{label} must mix non-zero PCM output"
        );
    }

    fn make_movement_sound_test_pakset(tag: &str) -> (PathBuf, PakSet) {
        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let basedir = std::env::temp_dir().join(format!(
            "ioq3_movement_sound_test_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&basedir);
        std::fs::create_dir_all(basedir.join("sound").join("player").join("sarge"))
            .expect("create sarge sound dir");
        std::fs::create_dir_all(basedir.join("sound").join("player").join("footsteps"))
            .expect("create footsteps sound dir");
        std::fs::write(basedir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write pak0.pk3");

        let wav = build_test_stereo_wav(&[[10_000, 10_000]; 512], 22_050);
        for rel in [
            "sound/player/sarge/jump1.wav",
            "sound/player/sarge/fall1.wav",
            "sound/player/sarge/pain100_1.wav",
            "sound/player/land1.wav",
            "sound/player/footsteps/step1.wav",
            "sound/player/footsteps/step2.wav",
            "sound/player/footsteps/step3.wav",
            "sound/player/footsteps/step4.wav",
        ] {
            std::fs::write(basedir.join(rel), &wav).expect("write synthetic wav");
        }
        let paks = PakSet::open(&basedir).expect("open synthetic pakset");
        (basedir, paks)
    }

    #[test]
    fn offline_pmove_jump_emits_ev_jump_and_plays_jump1_once_per_jump() {
        let (basedir, paks) = make_movement_sound_test_pakset("jump");
        let mut audio = ClientAudio::open_headless(Some(&paks));
        let mut session = make_test_session(1_000);
        session.pm.ps.origin = [0.0, 0.0, 24.0];
        session.pm.ps.velocity = [0.0; 3];

        // Settle on flat floor so ground_entity_num != ENTITYNUM_NONE.
        let mut time_ms = 1_016;
        session.pm.cmd = UserCmd {
            server_time: time_ms,
            ..UserCmd::default()
        };
        pmove(&mut session.pm, &mut FlatFloorPmoveHost);
        let _ = dispatch_offline_player_events(
            &mut session,
            "sarge",
            FootstepAudioMode::Enabled,
            &paks,
            &mut audio,
        );
        audio.stop_all();

        // Press jump -> pmove emits EV_JUMP and dispatch plays jump1.wav ONCE.
        time_ms += 16;
        session.pm.cmd = UserCmd {
            server_time: time_ms,
            up_move: 127,
            ..UserCmd::default()
        };
        let seq_before_jump = session.pm.ps.event_sequence;
        pmove(&mut session.pm, &mut FlatFloorPmoveHost);
        assert!(
            session.pm.ps.event_sequence > seq_before_jump,
            "pressing jump on ground must advance ps.event_sequence"
        );
        let jumped_slot = usize::try_from((session.pm.ps.event_sequence - 1) & 1).unwrap_or(0);
        assert_eq!(
            session.pm.ps.events[jumped_slot] & !EV_EVENT_BITS,
            EV_JUMP,
            "pmove jump must emit EV_JUMP"
        );

        let played_on_jump = dispatch_offline_player_events(
            &mut session,
            "sarge",
            FootstepAudioMode::Enabled,
            &paks,
            &mut audio,
        );
        assert_eq!(
            played_on_jump, 1,
            "jump must trigger sound/player/sarge/jump1.wav once"
        );
        assert_audio_mixes_nonzero(&mut audio, "jump1.wav");

        // Stay airborne for 10 frames with jump still held -> must NEVER replay EV_JUMP.
        for frame in 0..10 {
            time_ms += 16;
            session.pm.cmd = UserCmd {
                server_time: time_ms,
                up_move: 127,
                ..UserCmd::default()
            };
            pmove(&mut session.pm, &mut FlatFloorPmoveHost);
            let played_air = dispatch_offline_player_events(
                &mut session,
                "sarge",
                FootstepAudioMode::Enabled,
                &paks,
                &mut audio,
            );
            assert_eq!(
                played_air, 0,
                "airborne frame {frame} must not repeat jump sound"
            );
        }

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn offline_fall_and_footstep_events_trigger_expected_sounds() {
        let (basedir, paks) = make_movement_sound_test_pakset("fall_step");
        let mut audio = ClientAudio::open_headless(Some(&paks));
        let mut session = make_test_session(1_000);

        for ev in [EV_FALL_SHORT, EV_FALL_MEDIUM, EV_FALL_FAR] {
            audio.stop_all();
            let slot = usize::try_from(session.pm.ps.event_sequence & 1).unwrap_or(0);
            session.pm.ps.events[slot] = ev;
            session.pm.ps.event_sequence += 1;
            assert_eq!(
                dispatch_offline_player_events(
                    &mut session,
                    "sarge",
                    FootstepAudioMode::Enabled,
                    &paks,
                    &mut audio,
                ),
                1,
                "fall event {ev} must trigger one sound"
            );
            assert_audio_mixes_nonzero(&mut audio, &format!("fall event {ev}"));
        }

        // Footsteps disabled when cg_footsteps = 0, enabled when cg_footsteps = 1.
        let slot0 = usize::try_from(session.pm.ps.event_sequence & 1).unwrap_or(0);
        session.pm.ps.events[slot0] = EV_FOOTSTEP;
        session.pm.ps.event_sequence += 1;
        assert_eq!(
            dispatch_offline_player_events(
                &mut session,
                "sarge",
                FootstepAudioMode::Disabled,
                &paks,
                &mut audio,
            ),
            0,
            "cg_footsteps = 0 must suppress footstep playback"
        );
        let slot1 = usize::try_from(session.pm.ps.event_sequence & 1).unwrap_or(0);
        session.pm.ps.events[slot1] = EV_FOOTSTEP;
        session.pm.ps.event_sequence += 1;
        assert_eq!(
            dispatch_offline_player_events(
                &mut session,
                "sarge",
                FootstepAudioMode::Enabled,
                &paks,
                &mut audio,
            ),
            1,
            "cg_footsteps = 1 must play footstep sound"
        );

        let _ = std::fs::remove_dir_all(&basedir);
    }

    #[test]
    fn real_pak0_chat_and_multiplayer_cgame_effects_mix_audible_pcm() {
        use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
        use ioq3_cgame::cg_snapshot::CS_PLAYERS;
        use ioq3_cgame::cg_view::PmovePredictor;
        use ioq3_cgame::cg_weapons::EV_JUMP as CG_EV_JUMP;

        struct NoOpTestPredictor;
        impl PmovePredictor for NoOpTestPredictor {
            fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip: Option<&ClipMap>) {}
        }

        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real_pak0_chat_and_multiplayer_cgame_effects_mix_audible_pcm");
            return;
        }
        let paks = PakSet::open(basedir).expect("open real baseq3 pak set");
        let mut audio = ClientAudio::open_headless(Some(&paks));

        // 1. Offline `say` plays real sound/player/talk.wav and mixes non-zero PCM.
        let mut console = ConsoleState::new();
        console.update(1_000, 0.0);
        console.set_cvar_external("name", "Sarge");
        let mut sub = ClientSubsystems::new();
        assert!(apply_chat_host_command(
            &HostCommand::Say("real pak0 chat".to_owned()),
            ClientConnState::Active,
            &paks,
            &mut sub,
            &mut console,
            &mut audio,
        ));
        assert_audio_mixes_nonzero(&mut audio, "real pak0 offline say talk.wav");

        // 2. Incoming MP MpFrameEvent::Chat plays real sound/player/talk.wav.
        audio.stop_all();
        let server_sock =
            std::net::UdpSocket::bind("127.0.0.1:0").expect("bind loopback test socket");
        let server_addr = server_sock.local_addr().expect("query local addr");
        let udp_session =
            UdpClientSession::connect(&server_addr.to_string(), ClientUserInfo::default(), 1_000)
                .expect("connect test UDP session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let mp = MpWorldClient::new(udp_session, MpWorldConfig::default(), &mut renderer);
        let mut gameplay = make_test_session(1_500);
        assert!(!handle_mp_events(
            &mp,
            &[MpFrameEvent::Chat("Visor: ^2glhf".to_owned())],
            &mut gameplay,
            &paks,
            &mut audio,
            &mut console,
            1_500,
        ));
        assert_audio_mixes_nonzero(&mut audio, "real pak0 MP chat talk.wav");

        // 3. Multiplayer CgameEffect::PlaySound resolves *jump1.wav via CS_PLAYERS model info.
        audio.stop_all();
        let mut cgame = CgRuntime::init(CgRuntimeConfig::default(), &mut renderer);
        let mut gs = CgameGameState::new();
        assert!(gs.set_configstring(CS_PLAYERS, r"n\Local\t\0\model\visor/blue"));
        assert!(gs.set_configstring(CS_PLAYERS + 1, r"n\Remote\t\0\model\anarki"));
        cgame.ingest_gamestate(&gs);

        let ps_init = PlayerState {
            client_num: 0,
            origin: [0.0, 0.0, 24.0],
            ..PlayerState::default()
        };
        cgame.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_000,
            ps: ps_init,
            ..CgameSnapshot::default()
        });
        let mut pred = NoOpTestPredictor;
        let _ = cgame.draw_active_frame(1_000, &[], None, &mut pred, &mut renderer);

        let mut ps_jump = ps_init;
        ps_jump.events[0] = CG_EV_JUMP;
        ps_jump.event_sequence = 1;
        cgame.ingest_parsed_snapshot(CgameSnapshot {
            server_time: 1_050,
            ps: ps_jump,
            ..CgameSnapshot::default()
        });
        let _ = cgame.draw_active_frame(1_050, &[], None, &mut pred, &mut renderer);

        assert_eq!(
            play_cgame_effects(&cgame.last_effects, &cgame, "sarge", &paks, &mut audio),
            1,
            "local multiplayer EV_JUMP must resolve *jump1.wav and play audibly"
        );
        assert_audio_mixes_nonzero(&mut audio, "local multiplayer *jump1.wav");

        audio.stop_all();
        let remote_effects = [CgameEffect::PlaySound {
            path: "*jump1.wav",
            origin: [48.0, 0.0, 24.0],
            entity_num: 1,
        }];
        assert_eq!(
            play_cgame_effects(&remote_effects, &cgame, "sarge", &paks, &mut audio),
            1,
            "remote multiplayer *jump1.wav must resolve anarki/jump1.wav and play audibly"
        );
        assert_audio_mixes_nonzero(&mut audio, "remote multiplayer *jump1.wav");
    }

    #[test]
    fn swap_interval_defaults_to_vsync_off_and_clamps_to_sdl_range() {
        let console = ConsoleState::new();
        assert_eq!(
            normalize_swap_interval(console.cvar_int("r_swapInterval")),
            0,
            "r_swapInterval must default to 0 (VSync OFF) like authentic ioquake3"
        );
        assert_eq!(normalize_swap_interval(-5), -1);
        assert_eq!(normalize_swap_interval(-1), -1);
        assert_eq!(normalize_swap_interval(0), 0);
        assert_eq!(normalize_swap_interval(1), 1);
        assert_eq!(normalize_swap_interval(2), 2);
        assert_eq!(normalize_swap_interval(9), 2);
    }

    #[test]
    fn mp_cgame_cvar_sync_disables_internal_hud_and_forwards_viewmodel_cvars() {
        let udp = UdpClientSession::connect("127.0.0.1:27960", ClientUserInfo::default(), 1_000)
            .expect("connect synthetic UDP session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(udp, MpWorldConfig::default(), &mut renderer);

        let mut console = ConsoleState::new();
        for cmd in [
            "set cg_draw2D 1",
            "set cg_drawGun 2",
            "set cg_gunX 3.5",
            "set cg_gunY -1.5",
            "set cg_gunZ 2.0",
            "set cg_fov 105",
            "set cg_thirdPerson 1",
            "set cg_marks 0",
        ] {
            console.execute_line(cmd);
        }

        sync_mp_cgame_cvars(&mut mp, &console);
        assert_eq!(
            mp.cgame().hud_config.draw_2d,
            HudToggle::Disabled,
            "hosted CgRuntime must keep barebones 2D HUD disabled even when cg_draw2D is 1"
        );
        assert_eq!(mp.cgame().draw_gun, CgDrawGunMode::StaticFrame0);
        assert_eq!(mp.cgame().gun_offset, [3.5, -1.5, 2.0]);
        assert!((mp.cgame().view_config.fov - 105.0).abs() < 1e-4);
        assert_eq!(mp.cgame().view_config.third_person, CameraMode::ThirdPerson);
        assert_eq!(mp.cgame().marks_mode, MarksMode::Disabled);
    }

    fn setup_populated_mp_hud_fixture(
        server_time: i32,
    ) -> (MpWorldClient, ConsoleState, Q3Renderer<MockGl>) {
        use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
        use ioq3_cgame::cg_runtime::{CenterPrintBanner, PickupBanner};
        use ioq3_cgame::cg_snapshot::{
            CS_LEVEL_START_TIME, CS_PLAYERS, CS_SCORES1, CS_SCORES2, CS_SERVERINFO,
        };
        use ioq3_cgame::cg_view::PmovePredictor;
        use ioq3_game::bg_public::{WP_GAUNTLET, WP_LIGHTNING, WP_MACHINEGUN, WP_RAILGUN};

        struct NoOpMpPred;
        impl PmovePredictor for NoOpMpPred {
            fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip: Option<&ClipMap>) {}
        }

        let udp = UdpClientSession::connect("127.0.0.1:27960", ClientUserInfo::default(), 1_000)
            .expect("connect synthetic UDP session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(
            udp,
            MpWorldConfig {
                draw_2d: HudToggle::Disabled,
                ..MpWorldConfig::default()
            },
            &mut renderer,
        );
        let mut console = ConsoleState::new();
        for cmd in [
            "set cg_draw2D 1",
            "set cg_drawFPS 1",
            "set cg_drawTimer 1",
            "set cg_draw3dIcons 1",
            "set cg_drawIcons 1",
            "set model visor/blue",
        ] {
            console.execute_line(cmd);
        }

        let mut gs = CgameGameState::new();
        assert!(gs.set_configstring(CS_SERVERINFO, r"\mapname\q3dm17\g_gametype\0\fraglimit\25"));
        assert!(gs.set_configstring(CS_LEVEL_START_TIME, "40000"));
        assert!(gs.set_configstring(CS_SCORES1, "12"));
        assert!(gs.set_configstring(CS_SCORES2, "8"));
        assert!(gs.set_configstring(CS_PLAYERS, r"n\Ranger\t\0\model\visor/blue"));
        mp.cgame_mut().ingest_gamestate(&gs);

        let mut ps = PlayerState {
            client_num: 0,
            command_time: server_time,
            pm_type: PM_NORMAL,
            weapon: i32::try_from(WP_RAILGUN).expect("railgun id"),
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = 125;
        ps.stats[STAT_ARMOR] = 75;
        ps.stats[STAT_WEAPONS] =
            (1 << WP_GAUNTLET) | (1 << WP_MACHINEGUN) | (1 << WP_LIGHTNING) | (1 << WP_RAILGUN);
        ps.ammo[WP_GAUNTLET] = -1;
        ps.ammo[WP_MACHINEGUN] = 88;
        ps.ammo[WP_LIGHTNING] = 100;
        ps.ammo[WP_RAILGUN] = 9;
        ps.persistant[PERS_SCORE] = 12;
        for (pw, rem) in [
            (PW_QUAD, 22_000),
            (PW_BATTLESUIT, 15_000),
            (PW_HASTE, 8_000),
            (PW_INVIS, 5_000),
            (PW_REGEN, 12_000),
            (PW_FLIGHT, 19_000),
        ] {
            ps.powerups[pw] = server_time + rem;
        }
        mp.cgame_mut().ingest_parsed_snapshot(CgameSnapshot {
            server_time,
            ps,
            ..CgameSnapshot::default()
        });
        let mut pred = NoOpMpPred;
        let _ = mp
            .cgame_mut()
            .draw_active_frame(server_time, &[], None, &mut pred, &mut renderer);

        mp.cgame_mut()
            .select_weapon(WP_LIGHTNING, server_time - 200);
        mp.cgame_mut().pickup_banner = Some(PickupBanner {
            item_index: 28,
            name: "Quad Damage".to_owned(),
            icon: QHandle::INVALID,
            start_time_ms: server_time - 300,
        });
        mp.cgame_mut().active_center_print = Some(CenterPrintBanner {
            text: "FIGHT!".to_owned(),
            start_time_ms: server_time - 500,
        });
        (mp, console, renderer)
    }

    #[test]
    fn mp_hud_snapshot_populates_3d_head_armor_ammo_fps_powerups_and_weapon_bar() {
        let server_time = 50_000_i32;
        let (mp, console, mut renderer) = setup_populated_mp_hud_fixture(server_time);

        let (snap, effective_time, local_model) = build_mp_hud_snapshot(
            &mp,
            &console,
            125.0,
            HudIconMode::Models3D,
            HudScoreboardState::Closed,
        )
        .expect("MP HUD snapshot built from predicted player state");

        assert_eq!(
            (effective_time, local_model.as_str()),
            (server_time, "visor/blue")
        );
        assert_eq!((snap.health, snap.armor, snap.ammo), (125, 75, 9));
        assert_eq!(snap.selected_weapon, WeaponSlot::LightningGun.index());
        assert_eq!(snap.weapon_select_time_ms, server_time - 200);
        assert_ne!(
            snap.owned_weapons_mask & (1_u16 << WeaponSlot::Railgun.index()),
            0
        );
        assert_ne!(
            snap.owned_weapons_mask & (1_u16 << WeaponSlot::LightningGun.index()),
            0
        );
        assert_eq!(snap.weapon_ammo[WeaponSlot::Gauntlet.index()], -1);
        assert_eq!(snap.weapon_ammo[WeaponSlot::Machinegun.index()], 88);
        assert!(snap.draw_fps && (snap.fps - 125.0).abs() < 1e-4);
        assert!(snap.draw_timer && snap.match_time_ms == 10_000);
        assert_eq!(snap.icon_mode, HudIconMode::Models3D);
        assert_eq!(
            (snap.score, snap.score1, snap.score2, snap.fraglimit),
            (12, 12, 8, 25)
        );
        assert_eq!(snap.pickup_name.as_deref(), Some("Quad Damage"));
        assert_eq!(snap.pickup_icon_slot, Some(PICKUP_ICON_POWERUP_BASE + 1));
        assert_eq!(snap.center_print.as_deref(), Some("FIGHT!"));
        for pw in [
            PW_QUAD,
            PW_BATTLESUIT,
            PW_HASTE,
            PW_INVIS,
            PW_REGEN,
            PW_FLIGHT,
        ] {
            assert!(snap.powerups[pw] > effective_time);
        }

        let mut base_hud_assets = HudAssets::register(&mut renderer);
        base_hud_assets.head_model = QHandle(9001);
        base_hud_assets.head_skin = QHandle(9002);
        base_hud_assets.armor_model = QHandle(9003);
        base_hud_assets.ammo_models[WeaponSlot::LightningGun.index()] = QHandle(9004);
        let mut bot_assets = BotModelAssets::register(&mut renderer);
        let resolved = resolve_mp_hud_assets(
            &base_hud_assets,
            &mut bot_assets,
            &mut renderer,
            &local_model,
        );
        assert_eq!(resolved.head_model, base_hud_assets.head_model);
        renderer.begin_frame(StereoFrame::Center);
        draw_hud(&mut renderer, &resolved, &snap, 640, 480, effective_time);
        let _ = renderer.end_frame();
    }

    #[test]
    fn sync_keybinds_to_ui_host_and_drain_changes_round_trip() {
        let mut keybinds = ClientKeyBinds::with_q3_defaults();
        let mut host = UiVmHost::new();

        sync_keybinds_to_ui_host(&keybinds, &mut host);
        assert_eq!(
            host.key_bindings.get(&i32::from(b'w')).map(String::as_str),
            Some("+forward")
        );
        assert_eq!(
            host.key_bindings.get(&32).map(String::as_str),
            Some("+moveup")
        );
        assert_eq!(
            host.key_bindings.get(&138).map(String::as_str),
            Some("+speed")
        );
        assert_eq!(
            host.key_bindings.get(&178).map(String::as_str),
            Some("+attack")
        );

        host.set_host_key_binding(i32::from(b'w'), None);
        keybinds.keys_mut().set_binding(i32::from(b'e'), "+forward");
        sync_keybinds_to_ui_host(&keybinds, &mut host);
        assert_eq!(
            host.key_bindings.get(&i32::from(b'e')).map(String::as_str),
            Some("+forward")
        );
    }

    #[test]
    fn clipboard_shortcuts_detect_ctrl_v_shift_insert_and_ctrl_c() {
        const LCTRL: u16 = 0x0040;
        const RCTRL: u16 = 0x0080;
        const LSHIFT: u16 = 0x0001;
        const RSHIFT: u16 = 0x0002;
        const LALT: u16 = 0x0100;

        // Paste shortcuts: Ctrl+V, Ctrl+Shift+V, Shift+Insert, Shift+KP_0 (NumLock off).
        assert!(
            is_clipboard_paste_shortcut(i32::from(b'v'), LCTRL),
            "LCtrl+v must trigger paste"
        );
        assert!(
            is_clipboard_paste_shortcut(i32::from(b'V'), RCTRL | LSHIFT),
            "RCtrl+Shift+V must trigger paste"
        );
        assert!(
            is_ctrl_v_shortcut(i32::from(b'v'), LCTRL),
            "LCtrl+v must be recognized as Ctrl+V"
        );
        assert!(
            is_clipboard_paste_shortcut(SDLK_INSERT, LSHIFT),
            "LShift+Insert must trigger paste"
        );
        assert!(
            is_clipboard_paste_shortcut(SDLK_KP_0, RSHIFT),
            "RShift+KP_0 with NumLock off must trigger paste"
        );
        assert!(
            !is_clipboard_paste_shortcut(SDLK_KP_0, RSHIFT | SDL_KMOD_NUM),
            "Shift+KP_0 with NumLock on must not trigger paste"
        );
        assert!(
            !is_clipboard_paste_shortcut(i32::from(b'v'), LCTRL | LALT),
            "Ctrl+Alt+V must not trigger paste"
        );
        assert!(
            !is_clipboard_paste_shortcut(SDLK_INSERT, 0),
            "plain Insert must not trigger paste"
        );

        // Copy shortcuts: Ctrl+C / Ctrl+Shift+C.
        assert!(
            is_clipboard_copy_shortcut(i32::from(b'c'), LCTRL),
            "LCtrl+c must trigger copy"
        );
        assert!(
            is_clipboard_copy_shortcut(i32::from(b'C'), RCTRL | LSHIFT),
            "RCtrl+Shift+C must trigger copy"
        );
        assert!(
            !is_clipboard_copy_shortcut(i32::from(b'c'), 0),
            "plain c must not trigger copy"
        );
        assert!(
            !is_clipboard_copy_shortcut(i32::from(b'c'), LCTRL | LALT),
            "Ctrl+Alt+C must not trigger copy"
        );
    }

    #[test]
    fn oob_admin_console_rcon_wire_up() {
        let mut sub = ClientSubsystems::new();
        let mut console = ConsoleState::new();

        // 1. Empty rconPassword prints authentic CL_Rcon_f rejection.
        apply_rcon_command("status", &mut sub, &mut console);
        let lines: Vec<String> = console
            .lines()
            .iter()
            .map(|l| String::from_utf8_lossy(&l.text).into_owned())
            .collect();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("You must set 'rconpassword' before issuing an rcon command.")),
            "empty rconPassword must report authentic error, got {lines:?}"
        );

        // 2. Non-empty rconPassword with empty rconAddress and disconnected prints target error.
        console.set_cvar_external("rconPassword", "secret");
        apply_rcon_command("status", &mut sub, &mut console);
        let lines: Vec<String> = console
            .lines()
            .iter()
            .map(|l| String::from_utf8_lossy(&l.text).into_owned())
            .collect();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("You must either be connected, or set the 'rconAddress' cvar")),
            "disconnected rcon without rconAddress must report missing target, got {lines:?}"
        );

        // 3. Explicit rconAddress sends OOB rcon packet over loopback and receives `print` reply.
        let rcon_sock = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap_or_else(|e| panic!("bind loopback rcon sock: {e}"));
        rcon_sock
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));
        let rcon_addr = rcon_sock
            .local_addr()
            .unwrap_or_else(|e| panic!("rcon local_addr: {e}"));
        console.set_cvar_external("rconAddress", &rcon_addr.to_string());
        apply_rcon_command("map q3dm17", &mut sub, &mut console);

        let mut buf = [0_u8; 512];
        let (len, from) = rcon_sock
            .recv_from(&mut buf)
            .unwrap_or_else(|e| panic!("recv rcon datagram: {e}"));
        assert_eq!(
            &buf[..len],
            b"\xff\xff\xff\xffrcon secret map q3dm17\n",
            "rcon command must send OOB rcon packet to rconAddress"
        );
        let _ = rcon_sock.send_to(b"\xff\xff\xff\xffprint\nChanging map to q3dm17\n", from);

        let mut polled = Vec::new();
        for _ in 0..40 {
            polled = sub.oob_admin.poll(1_000);
            if !polled.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            polled,
            vec!["Changing map to q3dm17\n".to_owned()],
            "oob_admin.poll must return rcon print response"
        );
    }

    #[test]
    fn oob_admin_console_rcon_fallback_and_serverstatus_wire_up() {
        let mut sub = ClientSubsystems::new();
        let mut console = ConsoleState::new();
        console.set_cvar_external("rconPassword", "secret");
        let mut buf = [0_u8; 512];

        // 1. Empty rconAddress falls back to connected mp_client remote_addr.
        let mp_sock = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap_or_else(|e| panic!("bind loopback mp sock: {e}"));
        mp_sock
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));
        let mp_addr = mp_sock
            .local_addr()
            .unwrap_or_else(|e| panic!("mp local_addr: {e}"));
        let session =
            UdpClientSession::connect(&mp_addr.to_string(), ClientUserInfo::default(), 1_000)
                .unwrap_or_else(|e| panic!("connect mp session: {e}"));
        let mut renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        sub.mp_client = Some(MpWorldClient::new(
            session,
            MpWorldConfig::default(),
            &mut renderer,
        ));
        console.set_cvar_external("rconAddress", "");
        apply_rcon_command("status", &mut sub, &mut console);

        // Drain initial getchallenge if present before the rcon datagram.
        let mut saw_rcon = false;
        for _ in 0..4 {
            if let Ok((n, _)) = mp_sock.recv_from(&mut buf)
                && &buf[..n] == b"\xff\xff\xff\xffrcon secret status\n"
            {
                saw_rcon = true;
                break;
            }
        }
        assert!(
            saw_rcon,
            "rcon with empty rconAddress must fall back to connected mp_client remote address"
        );

        // 5. serverstatus with explicit host[:port] sends getstatus and prints status table.
        let status_sock = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap_or_else(|e| panic!("bind loopback status sock: {e}"));
        status_sock
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));
        let status_addr = status_sock
            .local_addr()
            .unwrap_or_else(|e| panic!("status local_addr: {e}"));
        apply_serverstatus_command(&status_addr.to_string(), &mut sub, &mut console, 2_000);

        let (slen, sfrom) = status_sock
            .recv_from(&mut buf)
            .unwrap_or_else(|e| panic!("recv getstatus datagram: {e}"));
        assert_eq!(
            &buf[..slen],
            b"\xff\xff\xff\xffgetstatus\n",
            "serverstatus command must send OOB getstatus packet"
        );
        let _ = status_sock.send_to(
            b"\xff\xff\xff\xffstatusResponse\n\\sv_hostname\\Wired Server\\mapname\\q3dm17\n7 19 \"Sarge\"\n",
            sfrom,
        );
        let mut status_polled = Vec::new();
        for _ in 0..40 {
            status_polled = sub.oob_admin.poll(2_100);
            if !status_polled.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            status_polled.len(),
            1,
            "serverstatus poll must yield formatted status response"
        );
        assert!(
            status_polled[0].contains("Wired Server") && status_polled[0].contains("\"Sarge\""),
            "formatted status response must include server settings and player row: {}",
            status_polled[0]
        );
    }

    #[test]
    fn msaa_clamping_and_context_fallback_to_zero() {
        assert_eq!(clamp_multisample_samples(-8), 0);
        assert_eq!(clamp_multisample_samples(0), 0);
        assert_eq!(clamp_multisample_samples(4), 4);
        assert_eq!(clamp_multisample_samples(16), 16);
        assert_eq!(clamp_multisample_samples(32), 16);

        assert_eq!(
            MsaaRequest::from_samples(0),
            MsaaRequest {
                buffers: 0,
                samples: 0,
            }
        );
        assert_eq!(
            MsaaRequest::from_samples(4),
            MsaaRequest {
                buffers: 1,
                samples: 4,
            }
        );
        assert_eq!(
            MsaaRequest::from_samples(64),
            MsaaRequest {
                buffers: 1,
                samples: 16,
            }
        );

        // Succeeds on first attempt with 4x MSAA.
        let mut attempts = Vec::new();
        let (handle, active) =
            create_gl_window_with_msaa_fallback(4, |req| -> Result<&'static str, &'static str> {
                attempts.push(req);
                Ok("ok")
            })
            .expect("4x MSAA succeeds");
        assert_eq!(handle, "ok");
        assert_eq!(active, 4);
        assert_eq!(
            attempts,
            vec![MsaaRequest {
                buffers: 1,
                samples: 4,
            }]
        );

        // Fails on 8x MSAA -> cleanly retries with (0, 0) and reports 0 active samples.
        attempts.clear();
        let (handle, active) =
            create_gl_window_with_msaa_fallback(8, |req| -> Result<&'static str, &'static str> {
                attempts.push(req);
                if req.samples > 0 {
                    Err("unsupported MSAA")
                } else {
                    Ok("fallback")
                }
            })
            .expect("fallback to 0x succeeds");
        assert_eq!(handle, "fallback");
        assert_eq!(active, 0);
        assert_eq!(
            attempts,
            vec![
                MsaaRequest {
                    buffers: 1,
                    samples: 8,
                },
                MsaaRequest {
                    buffers: 0,
                    samples: 0,
                },
            ]
        );

        // When 0x fails immediately, does not retry and propagates error.
        attempts.clear();
        let res = create_gl_window_with_msaa_fallback(0, |req| -> Result<(), &'static str> {
            attempts.push(req);
            Err("no gl context")
        });
        assert_eq!(res, Err("no gl context"));
        assert_eq!(attempts.len(), 1);
    }

    #[test]
    fn software_gamma_fallback_and_flare_cvars_from_console() {
        assert!((clamp_gamma(0.1) - 0.5).abs() < 1e-6);
        assert!((clamp_gamma(4.5) - 3.0).abs() < 1e-6);
        assert!((clamp_gamma(f32::NAN) - 1.0).abs() < 1e-6);
        assert!((clamp_gamma(-2.0) - 1.0).abs() < 1e-6);
        assert!((clamp_gamma(1.75) - 1.75).abs() < 1e-6);

        // Hardware gamma succeeded -> software gamma stays identity (1.0).
        assert!((resolve_software_gamma_fallback(2.2, HwGammaOutcome::Applied) - 1.0).abs() < 1e-6);
        // Hardware gamma failed (Wayland) -> software gamma takes clamped target.
        assert!((resolve_software_gamma_fallback(2.2, HwGammaOutcome::Failed) - 2.2).abs() < 1e-6);
        assert!((resolve_software_gamma_fallback(9.0, HwGammaOutcome::Failed) - 3.0).abs() < 1e-6);
        assert!((resolve_software_gamma_fallback(0.2, HwGammaOutcome::Failed) - 0.5).abs() < 1e-6);

        let mut console = ConsoleState::new();
        let default_flares = flare_config_from_console(&console);
        assert!(!default_flares.enabled);
        assert!((default_flares.size - DEFAULT_FLARE_SIZE).abs() < 1e-6);
        assert!((default_flares.fade - DEFAULT_FLARE_FADE).abs() < 1e-6);
        assert!((default_flares.coeff - FLARE_STD_COEFF).abs() < 1e-6);

        console.set_cvar_external("r_flares", "1");
        console.set_cvar_external("r_flareSize", "64");
        console.set_cvar_external("r_flareFade", "12");
        console.set_cvar_external("r_flareCoeff", "200");
        let custom_flares = flare_config_from_console(&console);
        assert!(custom_flares.enabled);
        assert!((custom_flares.size - 64.0).abs() < 1e-6);
        assert!((custom_flares.fade - 12.0).abs() < 1e-6);
        assert!((custom_flares.coeff - 200.0).abs() < 1e-6);
    }

    #[test]
    fn avi_video_and_stopvideo_commands_capture_video_and_audio() {
        let dir = std::env::temp_dir().join(format!(
            "ioq3_platform_avi_cmd_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp gamedir");

        let mut sub = ClientSubsystems::with_write_gamedir(dir.clone());
        let mut console = ConsoleState::new();
        console.exec_ui_command("set cl_aviFrameRate 25");
        console.exec_ui_command("set cl_aviMotionJpeg 0");
        let mut audio = ClientAudio::open_headless(None);
        let mut renderer = Q3Renderer::headless(MockGl::default(), 8, 4);

        assert!(
            apply_avi_video_command("video", "liveclip", &mut sub, &mut console, &audio, 8, 4),
            "video command must be handled"
        );
        assert!(
            sub.avi_recorder.is_some(),
            "avi_recorder must be active after /video"
        );

        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for _ in 0..3 {
            audio.update([0.0; 3], axis, 0.04);
            push_avi_audio_frame(&audio, &mut sub, &mut console);
            capture_avi_video_frame(&mut renderer, 8, 4, 0.04, &mut sub, &mut console);
        }

        assert!(
            apply_avi_video_command("stopvideo", "", &mut sub, &mut console, &audio, 8, 4),
            "stopvideo command must be handled"
        );
        assert!(
            sub.avi_recorder.is_none(),
            "avi_recorder must be cleared after /stopvideo"
        );

        let avi_path = dir.join("videos").join("liveclip.avi");
        let bytes = std::fs::read(&avi_path).expect("read captured AVI");
        assert_eq!(&bytes[0..4], b"RIFF", "captured AVI must start with RIFF");
        assert_eq!(&bytes[8..12], b"AVI ", "captured AVI form must be AVI ");
        let riff_size = u32::from_le_bytes(bytes[4..8].try_into().expect("riff size bytes"));
        assert_eq!(
            usize::try_from(riff_size).expect("riff size usize"),
            bytes.len() - 8,
            "RIFF size must equal file length - 8"
        );
        let total_frames = u32::from_le_bytes(bytes[48..52].try_into().expect("dwTotalFrames"));
        assert_eq!(total_frames, 3, "3 video frames must be recorded");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_gl2_cvars_wires_backend_and_settings_from_console() {
        let mut console = ConsoleState::new();
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        sync_gl2_cvars(&console, &mut renderer);
        assert_eq!(renderer.renderer_backend(), RendererBackend::OpenGl1);
        assert!(renderer.gl2_settings().hdr, "r_hdr should default to 1");
        assert!(
            renderer.gl2_settings().sun_shadows,
            "r_sunShadows should default to 1"
        );

        console.set_cvar_external("cl_renderer", "opengl2");
        console.set_cvar_external("r_hdr", "1");
        console.set_cvar_external("r_sunShadows", "0");
        console.set_cvar_external("r_pshadowDist", "96");
        console.set_cvar_external("r_normalMapping", "1");
        console.set_cvar_external("r_specularMapping", "0");
        console.set_cvar_external("r_autoExposure", "0");
        sync_gl2_cvars(&console, &mut renderer);

        assert_eq!(renderer.renderer_backend(), RendererBackend::OpenGl2);
        assert_eq!(
            renderer.effective_renderer_backend(),
            RendererBackend::OpenGl2
        );
        let cfg = renderer.gl2_settings();
        assert!(cfg.hdr, "r_hdr=1 should enable HDR");
        assert!(
            !cfg.sun_shadows,
            "r_sunShadows=0 should disable sun shadows"
        );
        assert!(cfg.pshadows, "r_pshadowDist=96 should enable pshadows");
        assert!((cfg.pshadow_dist - 96.0).abs() < 1.0e-5);
        assert!(
            cfg.normal_mapping,
            "r_normalMapping=1 should enable normal mapping"
        );
        assert!(
            !cfg.specular_mapping,
            "r_specularMapping=0 should disable specular mapping"
        );
        assert!(
            !cfg.auto_exposure,
            "r_autoExposure=0 should disable auto exposure"
        );
    }

    #[test]
    fn cg_shadows_cvar_syncs_to_renderer_and_mp_cgame() {
        let mut console = ConsoleState::new();
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut audio = ClientAudio::open_headless(None);
        let Ok(udp) =
            UdpClientSession::connect("127.0.0.1:27960", ClientUserInfo::default(), 1_000)
        else {
            panic!("connect synthetic UDP session failed");
        };
        let mut mp = MpWorldClient::new(udp, MpWorldConfig::default(), &mut renderer);

        for (cvar_val, expected_cg, expected_r) in [
            ("0", CgShadowMode::Off, ShadowRenderMode::Off),
            ("1", CgShadowMode::BlobMark, ShadowRenderMode::Off),
            ("2", CgShadowMode::Stencil, ShadowRenderMode::Stencil),
            ("3", CgShadowMode::Projected, ShadowRenderMode::Projected),
        ] {
            console.execute_line(&format!("set cg_shadows {cvar_val}"));
            let _ = sync_live_cvars(&console, &mut renderer, &mut audio);
            sync_mp_cgame_cvars(&mut mp, &console);
            assert_eq!(
                renderer.shadow_mode(),
                expected_r,
                "cg_shadows={cvar_val} must sync Q3Renderer::shadow_mode"
            );
            assert_eq!(
                mp.cgame().shadow_mode,
                expected_cg,
                "cg_shadows={cvar_val} must sync CgRuntime::shadow_mode"
            );
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct SpyPic {
        y: f32,
        shader: QHandle,
        color: [f32; 4],
    }

    struct PicSpyRefExport<'a, R: RefExport> {
        inner: &'a mut R,
        current_color: [f32; 4],
        pics: Vec<SpyPic>,
    }

    impl<'a, R: RefExport> PicSpyRefExport<'a, R> {
        fn new(inner: &'a mut R) -> Self {
            Self {
                inner,
                current_color: [1.0, 1.0, 1.0, 1.0],
                pics: Vec::new(),
            }
        }
    }

    impl<R: RefExport> RefExport for PicSpyRefExport<'_, R> {
        fn begin_registration(&mut self) -> ioq3_renderer::GlConfig {
            self.inner.begin_registration()
        }
        fn register_model(&mut self, name: &str) -> QHandle {
            self.inner.register_model(name)
        }
        fn register_skin(&mut self, name: &str) -> QHandle {
            self.inner.register_skin(name)
        }
        fn register_shader(&mut self, name: &str) -> QHandle {
            self.inner.register_shader(name)
        }
        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            self.inner.register_shader_no_mip(name)
        }
        fn load_world(&mut self, name: &str) {
            self.inner.load_world(name);
        }
        fn end_registration(&mut self) {
            self.inner.end_registration();
        }
        fn clear_scene(&mut self) {
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[ioq3_renderer::PolyVert]) {
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<ioq3_renderer::EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.inner.add_light_to_scene(org, intensity, rgb);
        }
        fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.inner.add_additive_light_to_scene(org, intensity, rgb);
        }
        fn render_scene(&mut self, refdef: &RefDef) {
            self.inner.render_scene(refdef);
        }
        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.current_color = rgba.unwrap_or([1.0, 1.0, 1.0, 1.0]);
            self.inner.set_color(rgba);
        }
        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            s1: f32,
            t1: f32,
            s2: f32,
            t2: f32,
            shader: QHandle,
        ) {
            self.pics.push(SpyPic {
                y,
                shader,
                color: self.current_color,
            });
            self.inner
                .draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
        }
        fn begin_frame(&mut self, stereo_frame: StereoFrame) {
            self.inner.begin_frame(stereo_frame);
        }
        fn end_frame(&mut self) -> (i32, i32) {
            self.inner.end_frame()
        }
        fn mark_fragments(
            &self,
            points: &[[f32; 3]],
            projection: [f32; 3],
            max_points: usize,
            max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::MarkFragment>) {
            self.inner
                .mark_fragments(points, projection, max_points, max_fragments)
        }
        fn lerp_tag(
            &self,
            model: QHandle,
            start_frame: i32,
            end_frame: i32,
            frac: f32,
            tag_name: &str,
        ) -> Option<ioq3_renderer::Orientation> {
            self.inner
                .lerp_tag(model, start_frame, end_frame, frac, tag_name)
        }
        fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.inner.model_bounds(model)
        }
        fn remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str) {
            self.inner.remap_shader(old_shader, new_shader, time_offset);
        }
        fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
            self.inner.in_pvs(p1, p2)
        }
    }

    fn open_empty_test_pakset(tag: &str) -> PakSet {
        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let dir = std::env::temp_dir().join(format!(
            "ioq3_obituary_test_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("create temp pak dir");
        std::fs::write(dir.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write empty pak0.pk3");
        let paks = PakSet::open(&dir).expect("open empty test pakset");
        let _ = std::fs::remove_dir_all(&dir);
        paks
    }

    fn setup_mp_obituary_fixture(
        local_client_num: i32,
        local_pm_type: i32,
        local_health: i32,
        server_time: i32,
    ) -> (MpWorldClient, Q3Renderer<MockGl>, Vec<MpFrameEvent>) {
        use ioq3_cgame::cg_obituary::OBITUARY_EVENT_ID;
        use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
        use ioq3_cgame::cg_snapshot::{CS_SERVERINFO as CG_CS_SERVERINFO, ET_EVENTS};
        use ioq3_cgame::cg_view::PmovePredictor;
        use ioq3_game::bg_public::PERS_RANK;
        use ioq3_qcommon::entity_state::EntityState;

        struct NoopPred;
        impl PmovePredictor for NoopPred {
            fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip: Option<&ClipMap>) {}
        }

        let udp = UdpClientSession::connect("127.0.0.1:27960", ClientUserInfo::default(), 1_000)
            .expect("connect synthetic UDP session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(udp, MpWorldConfig::default(), &mut renderer);

        let mut gs = CgameGameState::new();
        assert!(
            gs.set_configstring(
                CG_CS_SERVERINFO,
                r"\mapname\q3dm17\g_gametype\0\fraglimit\20"
            ),
            "set CS_SERVERINFO"
        );
        assert!(
            gs.set_configstring(CS_PLAYERS, r"n\Ranger\t\0\model\sarge"),
            "set attacker CS_PLAYERS"
        );
        assert!(
            gs.set_configstring(CS_PLAYERS + 1, r"n\Orbb\t\0\model\orbb"),
            "set victim CS_PLAYERS"
        );
        mp.cgame_mut().ingest_gamestate(&gs);

        let mut ps = PlayerState {
            client_num: local_client_num,
            command_time: server_time,
            pm_type: local_pm_type,
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = local_health;
        ps.persistant[PERS_SCORE] = 5;
        ps.persistant[PERS_RANK] = 0;
        let obit_ent = EntityState {
            number: 70,
            e_type: ET_EVENTS + OBITUARY_EVENT_ID,
            other_entity_num: 1,
            other_entity_num2: 0,
            event_parm: MOD_RAILGUN,
            ..EntityState::default()
        };
        mp.cgame_mut().ingest_parsed_snapshot(CgameSnapshot {
            server_time,
            ps,
            entities: vec![obit_ent],
            ..CgameSnapshot::default()
        });

        let clip = ClipMap::default();
        let mut pred = NoopPred;
        let summary = mp.render_world_predicted(server_time, &clip, &mut pred, &mut renderer);
        (mp, renderer, summary.events)
    }

    #[test]
    fn mp_obituary_attacker_populates_hud_frag_banner_console_and_renders_bigchars() {
        let server_time = 10_000_i32;
        let (mp, mut renderer, mut events) =
            setup_mp_obituary_fixture(0, PM_NORMAL, 100, server_time);
        assert_eq!(
            events,
            vec![MpFrameEvent::Obituary(
                "Orbb^7 was railed by Ranger^7".to_owned()
            )],
            "render_world_predicted must emit MpFrameEvent::Obituary"
        );

        let mut console = ConsoleState::new();
        console.update(10_000, 16.0);
        let mut session = make_test_session(server_time);
        let paks = open_empty_test_pakset("attacker");
        let mut audio = ClientAudio::open_headless(None);

        events.push(MpFrameEvent::MapChanged("q3dm17".to_owned()));
        assert!(
            !handle_mp_events(
                &mp,
                &events,
                &mut session,
                &paks,
                &mut audio,
                &mut console,
                server_time,
            ),
            "handle_mp_events must not disconnect on obituary"
        );
        let notify: Vec<String> = console
            .notify_lines(10_500, 4)
            .into_iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert!(
            notify.iter().any(|l| l == "Orbb^7 was railed by Ranger^7"),
            "obituary line must appear in top-left Con_DrawNotify overlay, got {notify:?}"
        );

        let (hud_snap, effective_time, _) = build_mp_hud_snapshot(
            &mp,
            &console,
            125.0,
            HudIconMode::Icons2D,
            HudScoreboardState::Closed,
        )
        .expect("build MP HUD snapshot");
        assert_eq!(
            hud_snap.center_print.as_deref(),
            Some("You fragged Orbb^7\n^41st^7 place with 5"),
            "HudSnapshot.center_print must carry 2-line frag banner without MapChanged clobber"
        );

        let mut hud_assets = HudAssets::register(&mut renderer);
        hud_assets.bigchars = QHandle(7777);
        let mut spy = PicSpyRefExport::new(&mut renderer);
        draw_hud(&mut spy, &hud_assets, &hud_snap, 640, 480, effective_time);
        let line1_fg: Vec<SpyPic> = spy
            .pics
            .iter()
            .copied()
            .filter(|p| p.shader == QHandle(7777) && (p.y - 128.0).abs() < 0.01)
            .collect();
        let line2_fg: Vec<SpyPic> = spy
            .pics
            .iter()
            .copied()
            .filter(|p| p.shader == QHandle(7777) && (p.y - 152.0).abs() < 0.01)
            .collect();
        assert_eq!(
            (line1_fg.len(), line2_fg.len()),
            (14, 13),
            "draw_hud must render all 14 + 13 foreground bigchars glyphs across 2 centered lines"
        );
        assert_eq!(
            line2_fg[0].color,
            [0.0, 0.0, 1.0, 1.0],
            "'^41st' rank prefix must render in Q3 blue"
        );
    }

    #[test]
    fn mp_obituary_victim_sets_killer_name_without_frag_banner() {
        let server_time = 20_000_i32;
        let (mp, _renderer, events) = setup_mp_obituary_fixture(1, PM_DEAD, 0, server_time);
        assert_eq!(
            events,
            vec![MpFrameEvent::Obituary(
                "Orbb^7 was railed by Ranger^7".to_owned()
            )],
            "victim MP client must still receive obituary console event"
        );
        assert_eq!(
            mp.killer_name(),
            Some("Ranger^7"),
            "victim MP client must expose killer_name()"
        );
        assert!(
            mp.is_local_player_dead(),
            "victim PM_DEAD state must report is_local_player_dead()"
        );

        let console = ConsoleState::new();
        let (victim_hud, _, _) = build_mp_hud_snapshot(
            &mp,
            &console,
            125.0,
            HudIconMode::Icons2D,
            HudScoreboardState::Open,
        )
        .expect("build victim HUD snapshot");
        assert_eq!(
            victim_hud.center_print, None,
            "victim must never receive 'You fragged' center print"
        );
    }

    #[test]
    fn offline_bot_frag_formats_obituary_center_print_and_tied_rank() {
        let server_time = 20_000_i32;
        let mut console = ConsoleState::new();
        console.execute_line("set name Kernel64");
        console.update(20_000, 16.0);

        let mut session = make_test_session(server_time);
        session.bots = BotArena::from_map(
            r#"{ "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }"#,
            1,
            2.0,
            server_time,
        );
        session.bots.bots_mut()[0].name = "Orbb".to_owned();
        session.bots.bots_mut()[0].frags = 1;
        let paks = open_empty_test_pakset("offline");
        let mut audio = ClientAudio::open_headless(None);
        let hit = BotHitResult {
            bot_id: 0,
            bot_name: "Orbb".to_owned(),
            hit_pos: [0.0; 3],
            killed: true,
        };
        record_bot_hit(
            &hit,
            MOD_RAILGUN,
            &mut session,
            &mut audio,
            &paks,
            &mut console,
            server_time,
        );
        assert_eq!(
            session.center_print.as_deref(),
            Some("You fragged Orbb^7\nTied for ^41st^7 place with 1"),
            "offline frag must honor RANK_TIED_FLAG when tied with leading bot"
        );
        assert_eq!(
            session.center_print_until_ms,
            server_time + DEFAULT_CENTER_PRINT_TIME,
            "offline frag banner must stay active for DEFAULT_CENTER_PRINT_TIME (3000ms)"
        );
        let lines: Vec<String> = console
            .notify_lines(20_500, 4)
            .into_iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert!(
            lines.iter().any(|l| l == "Orbb^7 was railed by Kernel64^7"),
            "offline bot frag must print authentic obituary line to console, got {lines:?}"
        );
    }

    #[test]
    fn offline_crosshair_target_tracks_fade_cvars_and_resets_on_respawn() {
        let mut console = ConsoleState::new();
        let mut session = make_test_session(1_000);
        session.bots = BotArena::from_map(
            r#"
            { "classname" "info_player_deathmatch" "origin" "0 0 24" "angle" "0" }
            { "classname" "info_player_deathmatch" "origin" "200 0 24" "angle" "180" }
            "#,
            1,
            3.0,
            1_000,
        );
        session.bots.bots_mut()[0].name = "^1Orbb^7".to_owned();

        let eye = [
            session.pm.ps.origin[0],
            session.pm.ps.origin[1],
            session.pm.ps.origin[2] + int_to_f32(session.pm.ps.viewheight),
        ];
        let aim_hit = [1.0_f32, 0.0, 0.0];
        let aim_miss = [0.0_f32, 1.0, 0.0];

        // Sighted at t=1000: alpha = 0.5.
        let hit =
            update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 1_000)
                .expect("aimed-at bot must populate crosshair target");
        assert_eq!(hit.0, "^1Orbb^7");
        assert!((hit.1 - 0.5).abs() < 1e-4, "initial alpha must be 0.5");

        // Swept away: stays at 0.5 through 800ms, fades to 0.25 at 900ms, expires at 1000ms.
        let hold =
            update_offline_crosshair_target(&mut session, &console, eye, aim_miss, None, 1_800)
                .expect("crosshair name must persist at 800ms");
        assert!((hold.1 - 0.5).abs() < 1e-4, "800ms alpha must remain 0.5");
        let fading =
            update_offline_crosshair_target(&mut session, &console, eye, aim_miss, None, 1_900)
                .expect("crosshair name must fade at 900ms");
        assert!((fading.1 - 0.25).abs() < 1e-4, "900ms alpha must be 0.25");
        assert_eq!(
            update_offline_crosshair_target(&mut session, &console, eye, aim_miss, None, 2_000),
            None,
            "crosshair name must expire at 1000ms"
        );

        // Cvar guards: cg_drawCrosshairNames 0, cg_drawCrosshair 0, and cg_thirdPerson 1 suppress scan.
        let _ = update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 3_000);
        console.set_cvar_external("cg_drawCrosshairNames", "0");
        assert_eq!(
            update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 3_100),
            None,
            "cg_drawCrosshairNames 0 must suppress crosshair target"
        );
        console.set_cvar_external("cg_drawCrosshairNames", "1");
        console.set_cvar_external("cg_thirdPerson", "1");
        assert_eq!(
            update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 3_100),
            None,
            "cg_thirdPerson 1 must suppress crosshair target"
        );
        console.set_cvar_external("cg_thirdPerson", "0");
        console.set_cvar_external("cg_drawCrosshair", "0");
        assert_eq!(
            update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 3_100),
            None,
            "cg_drawCrosshair 0 must suppress crosshair target"
        );
        console.set_cvar_external("cg_drawCrosshair", "4");

        // Respawn resets sticky crosshair target state.
        let _ = update_offline_crosshair_target(&mut session, &console, eye, aim_hit, None, 3_200);
        respawn_player_at_pose(&mut session, [0.0, 0.0, 0.0], 90.0, GT_FFA, 3_300);
        assert_eq!(session.crosshair_target_name, None);
        assert_eq!(session.crosshair_target_time_ms, 0);
        assert_eq!(
            update_offline_crosshair_target(&mut session, &console, eye, aim_miss, None, 3_350),
            None,
            "respawn must clear prior crosshair target timer"
        );
    }
}
