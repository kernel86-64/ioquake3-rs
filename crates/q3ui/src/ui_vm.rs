//! Runtime for the original `vm/ui.qvm` bytecode using the Rust QVM interpreter.
//!
//! The host implements the `UI_*` syscall surface needed to initialize the
//! original Quake III UI QVM, open menus, refresh/draw and handle basic input.
//! This allows running the genuine `q3_ui` bytecode side-by-side with the
//! native Rust `q3_ui` port.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::vm::{Vm, VmError};

use crate::server_browser::{
    DEFAULT_MAX_PING_MS, ServerBrowserState, ServerVisibility, StatusBufferMode,
};
use crate::ui_md3::UiMd3Data;
use crate::ui_pc::{PC_TOKEN_STRUCT_SIZE, UiPrecompiler};

/// Byte size of authentic ioquake3 `refEntity_t` (`code/renderercommon/tr_types.h`).
pub const REFENTITY_STRUCT_SIZE: usize = 140;
/// Byte size of authentic ioquake3 `refdef_t` (`code/renderercommon/tr_types.h`).
pub const REFDEF_STRUCT_SIZE: usize = 368;
/// Byte size of authentic ioquake3 `orientation_t` (`code/qcommon/q_shared.h`).
pub const ORIENTATION_STRUCT_SIZE: usize = 48;

const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Captured `UI_R_ADDREFENTITYTOSCENE` (`refEntity_t`) entity descriptor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRefEntity {
    pub re_type: i32,
    pub renderfx: i32,
    pub h_model: i32,
    pub lighting_origin: [f32; 3],
    pub shadow_plane: f32,
    pub axis: [[f32; 3]; 3],
    pub non_normalized_axes: bool,
    pub origin: [f32; 3],
    pub frame: i32,
    pub oldorigin: [f32; 3],
    pub oldframe: i32,
    pub backlerp: f32,
    pub skin_num: i32,
    pub custom_skin: i32,
    pub custom_shader: i32,
    pub shader_rgba: [u8; 4],
    pub shader_tex_coord: [f32; 2],
    pub shader_time: f32,
    pub radius: f32,
    pub rotation: f32,
}

impl Default for UiRefEntity {
    fn default() -> Self {
        Self {
            re_type: 0,
            renderfx: 0,
            h_model: 0,
            lighting_origin: [0.0; 3],
            shadow_plane: 0.0,
            axis: IDENTITY_AXIS,
            non_normalized_axes: false,
            origin: [0.0; 3],
            frame: 0,
            oldorigin: [0.0; 3],
            oldframe: 0,
            backlerp: 0.0,
            skin_num: 0,
            custom_skin: 0,
            custom_shader: 0,
            shader_rgba: [0; 4],
            shader_tex_coord: [0.0; 2],
            shader_time: 0.0,
            radius: 0.0,
            rotation: 0.0,
        }
    }
}

/// Captured `UI_R_RENDERSCENE` (`refdef_t`) view definition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRefDef {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub fov_x: f32,
    pub fov_y: f32,
    pub vieworg: [f32; 3],
    pub viewaxis: [[f32; 3]; 3],
    pub time: i32,
    pub rdflags: i32,
}

impl Default for UiRefDef {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 73.739_79,
            vieworg: [0.0; 3],
            viewaxis: IDENTITY_AXIS,
            time: 0,
            rdflags: 0,
        }
    }
}

/// Captured `UI_R_ADDLIGHTTOSCENE` dynamic light inside a UI 3D scene.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiSceneLight {
    pub origin: [f32; 3],
    pub intensity: f32,
    pub rgb: [f32; 3],
}

/// Captured `UI_R_RENDERSCENE` 3D scene emitted during `UI_REFRESH`, interleaved
/// with `UiVmHost::draws` at `draw_order_index`.
#[derive(Clone, Debug, PartialEq)]
pub struct UiRenderSceneCmd {
    pub refdef: UiRefDef,
    pub entities: Vec<UiRefEntity>,
    pub lights: Vec<UiSceneLight>,
    pub draw_order_index: usize,
}

/// Captured `UI_R_DrawStretchPic` call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawCall {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub s0: f32,
    pub t0: f32,
    pub s1: f32,
    pub t1: f32,
    pub shader: i32,
    pub color: [f32; 4],
}

/// Cvar value mirrored into the UI VM.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CvarValue {
    pub string: String,
    pub value: f32,
    pub integer: i32,
}

/// Byte size of authentic ioquake3 `glconfig_t` (`code/renderercommon/tr_types.h`).
pub const GLCONFIG_STRUCT_SIZE: usize = 11_332;
/// `MAX_STRING_CHARS` (`code/qcommon/q_shared.h`).
const GLCONFIG_STRING_LEN: usize = 1_024;
/// `BIG_INFO_STRING` (`code/qcommon/q_shared.h`).
const GLCONFIG_EXTENSIONS_LEN: usize = 8_192;

const GLCONFIG_OFF_RENDERER: usize = 0;
const GLCONFIG_OFF_VENDOR: usize = 1_024;
const GLCONFIG_OFF_VERSION: usize = 2_048;
const GLCONFIG_OFF_EXTENSIONS: usize = 3_072;
const GLCONFIG_OFF_MAX_TEXTURE_SIZE: usize = 11_264;
const GLCONFIG_OFF_NUM_TEXTURE_UNITS: usize = 11_268;
const GLCONFIG_OFF_COLOR_BITS: usize = 11_272;
const GLCONFIG_OFF_DEPTH_BITS: usize = 11_276;
const GLCONFIG_OFF_STENCIL_BITS: usize = 11_280;
const GLCONFIG_OFF_DRIVER_TYPE: usize = 11_284;
const GLCONFIG_OFF_HARDWARE_TYPE: usize = 11_288;
const GLCONFIG_OFF_DEVICE_SUPPORTS_GAMMA: usize = 11_292;
const GLCONFIG_OFF_TEXTURE_COMPRESSION: usize = 11_296;
const GLCONFIG_OFF_TEXTURE_ENV_ADD_AVAILABLE: usize = 11_300;
const GLCONFIG_OFF_VID_WIDTH: usize = 11_304;
const GLCONFIG_OFF_VID_HEIGHT: usize = 11_308;
const GLCONFIG_OFF_WINDOW_ASPECT: usize = 11_312;
const GLCONFIG_OFF_DISPLAY_FREQUENCY: usize = 11_316;
const GLCONFIG_OFF_IS_FULLSCREEN: usize = 11_320;
const GLCONFIG_OFF_STEREO_ENABLED: usize = 11_324;
const GLCONFIG_OFF_SMP_ACTIVE: usize = 11_328;

/// OpenGL driver configuration serialized for `UI_GETGLCONFIG` (syscall 43),
/// matching authentic ioquake3 `glconfig_t` (`code/renderercommon/tr_types.h`).
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors authentic ioquake3 glconfig_t qboolean fields"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct UiGlConfig {
    pub renderer_string: String,
    pub vendor_string: String,
    pub version_string: String,
    pub extensions_string: String,
    pub max_texture_size: i32,
    pub num_texture_units: i32,
    pub color_bits: i32,
    pub depth_bits: i32,
    pub stencil_bits: i32,
    pub driver_type: i32,
    pub hardware_type: i32,
    pub device_supports_gamma: bool,
    pub texture_compression: i32,
    pub texture_env_add_available: bool,
    pub vid_width: i32,
    pub vid_height: i32,
    pub window_aspect: f32,
    pub display_frequency: i32,
    pub is_fullscreen: bool,
    pub stereo_enabled: bool,
    pub smp_active: bool,
}

impl Default for UiGlConfig {
    fn default() -> Self {
        Self {
            renderer_string: String::new(),
            vendor_string: String::new(),
            version_string: String::new(),
            extensions_string: String::new(),
            max_texture_size: 0,
            num_texture_units: 0,
            color_bits: 0,
            depth_bits: 0,
            stencil_bits: 0,
            driver_type: 0,
            hardware_type: 0,
            device_supports_gamma: false,
            texture_compression: 0,
            texture_env_add_available: false,
            vid_width: 640,
            vid_height: 480,
            window_aspect: 640.0 / 480.0,
            display_frequency: 0,
            is_fullscreen: false,
            stereo_enabled: false,
            smp_active: false,
        }
    }
}

/// Byte size of authentic ioquake3 `uiClientState_t` (`code/ui/ui_public.h`).
pub const UI_CLIENT_STATE_STRUCT_SIZE: usize = 3_084;
/// `MAX_STRING_CHARS` for `uiClientState_t` string fields (`code/qcommon/q_shared.h`).
const UI_CLIENT_STATE_STRING_LEN: usize = 1_024;

const UI_CLIENT_STATE_OFF_CONN_STATE: usize = 0;
const UI_CLIENT_STATE_OFF_CONNECT_PACKET_COUNT: usize = 4;
const UI_CLIENT_STATE_OFF_CLIENT_NUM: usize = 8;
const UI_CLIENT_STATE_OFF_SERVERNAME: usize = 12;
const UI_CLIENT_STATE_OFF_UPDATE_INFO_STRING: usize = 1_036;
const UI_CLIENT_STATE_OFF_MESSAGE_STRING: usize = 2_060;

/// Maximum configstring table slots (`MAX_CONFIGSTRINGS`, `code/qcommon/q_shared.h`).
pub const MAX_CONFIGSTRINGS: usize = 1_024;
/// `CS_SERVERINFO` (`code/qcommon/q_shared.h`).
pub const CS_SERVERINFO: i32 = 0;
/// `CS_SYSTEMINFO` (`code/qcommon/q_shared.h`).
pub const CS_SYSTEMINFO: i32 = 1;
/// `CS_MOTD` (`code/game/bg_public.h`).
pub const CS_MOTD: i32 = 4;

/// Authentic Quake III Arena `connstate_t` (`code/qcommon/q_shared.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(i32)]
pub enum UiConnState {
    /// `CA_UNINITIALIZED = 0`.
    Uninitialized = 0,
    /// `CA_DISCONNECTED = 1` — not talking to a server.
    #[default]
    Disconnected = 1,
    /// `CA_AUTHORIZING = 2` — legacy CD-key authorization state.
    Authorizing = 2,
    /// `CA_CONNECTING = 3` — sending `getchallenge` packets to the server.
    Connecting = 3,
    /// `CA_CHALLENGING = 4` — sending `connect` packets with challenge to the server.
    Challenging = 4,
    /// `CA_CONNECTED = 5` — `netchan_t` established, awaiting gamestate or downloading paks.
    Connected = 5,
    /// `CA_LOADING = 6` — loading cgame / map assets.
    Loading = 6,
    /// `CA_PRIMED = 7` — got gamestate, waiting for first snapshot.
    Primed = 7,
    /// `CA_ACTIVE = 8` — game views displayed.
    Active = 8,
    /// `CA_CINEMATIC = 9` — playing a cinematic or static pic.
    Cinematic = 9,
}

impl UiConnState {
    /// Convert to the exact integer wire value of `connstate_t` (`code/qcommon/q_shared.h`).
    #[must_use]
    pub const fn as_raw(self) -> i32 {
        match self {
            Self::Uninitialized => 0,
            Self::Disconnected => 1,
            Self::Authorizing => 2,
            Self::Connecting => 3,
            Self::Challenging => 4,
            Self::Connected => 5,
            Self::Loading => 6,
            Self::Primed => 7,
            Self::Active => 8,
            Self::Cinematic => 9,
        }
    }
}

/// Client connection snapshot serialized for `UI_GETCLIENTSTATE` (syscall 44),
/// matching authentic ioquake3 `uiClientState_t` (`code/ui/ui_public.h`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UiClientState {
    pub conn_state: UiConnState,
    pub connect_packet_count: i32,
    pub client_num: i32,
    pub servername: String,
    pub update_info_string: String,
    pub message_string: String,
}

/// Default available hunk memory (64 MiB) reported by `UI_MEMORY_REMAINING` (syscall 52).
///
/// Must exceed `LOW_MEMORY` (`5 * 1024 * 1024`) checked by `code/q3_ui/ui_playermodel.c`
/// so player models and UI assets load normally.
pub const DEFAULT_UI_MEMORY_REMAINING: i32 = 64 * 1024 * 1024;

/// Byte size of authentic ioquake3 `qtime_t` (`9 * sizeof(int)` in `code/qcommon/q_shared.h`).
pub const QTIME_STRUCT_SIZE: usize = 36;

/// Civil calendar breakdown serialized for `UI_REAL_TIME` (syscall 64),
/// matching authentic ioquake3 `qtime_t` (`code/qcommon/q_shared.h`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UiRealTime {
    /// Seconds after the minute (`0..=59`).
    pub tm_sec: i32,
    /// Minutes after the hour (`0..=59`).
    pub tm_min: i32,
    /// Hours since midnight (`0..=23`).
    pub tm_hour: i32,
    /// Day of the month (`1..=31`).
    pub tm_mday: i32,
    /// Months since January (`0..=11`).
    pub tm_mon: i32,
    /// Years since 1900.
    pub tm_year: i32,
    /// Days since Sunday (`0..=6`, Sunday = 0).
    pub tm_wday: i32,
    /// Days since January 1 (`0..=365`).
    pub tm_yday: i32,
    /// Daylight saving time flag (`0` for UTC).
    pub tm_isdst: i32,
}

/// Convert Unix timestamp seconds (UTC) into a [`UiRealTime`] using Howard Hinnant's
/// proleptic Gregorian `civil_from_days` algorithm.
#[must_use]
pub fn qtime_from_unix_secs(unix_secs: i64) -> UiRealTime {
    const CUMULATIVE_DAYS: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let wday = (days + 4).rem_euclid(7);

    // Howard Hinnant's `civil_from_days`: shift epoch from 1970-01-01 to 0000-03-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let mday = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(month <= 2);

    let is_leap = (year % 4 == 0) && (year % 100 != 0 || year % 400 == 0);
    let month_idx = usize::try_from(month - 1).unwrap_or(0);
    let yday = CUMULATIVE_DAYS[month_idx] + i64::from(is_leap && month > 2) + (mday - 1);

    let to_i32 = |v: i64| i32::try_from(v).unwrap_or(0);
    UiRealTime {
        tm_sec: to_i32(sec),
        tm_min: to_i32(min),
        tm_hour: to_i32(hour),
        tm_mday: to_i32(mday),
        tm_mon: to_i32(month - 1),
        tm_year: to_i32(year - 1_900),
        tm_wday: to_i32(wday),
        tm_yday: to_i32(yday),
        tm_isdst: 0,
    }
}

/// Maximum concurrent embedded UI cinematic handles (`MAX_VIDEO_HANDLES`).
pub const MAX_UI_CINEMATIC_HANDLES: usize = 16;
/// Cinematic status `FMV_IDLE` (`code/qcommon/q_shared.h`).
pub const FMV_IDLE: i32 = 0;
/// Cinematic status `FMV_PLAY` (`code/qcommon/q_shared.h`).
pub const FMV_PLAY: i32 = 1;
/// Cinematic status `FMV_EOF` (`code/qcommon/q_shared.h`).
pub const FMV_EOF: i32 = 2;

/// Cinematic flag `CIN_system` (`code/qcommon/q_shared.h`).
pub const CIN_SYSTEM: i32 = 1;
/// Cinematic flag `CIN_loop` (`code/qcommon/q_shared.h`).
pub const CIN_LOOP: i32 = 2;
/// Cinematic flag `CIN_hold` (`code/qcommon/q_shared.h`).
pub const CIN_HOLD: i32 = 4;
/// Cinematic flag `CIN_silent` (`code/qcommon/q_shared.h`).
pub const CIN_SILENT: i32 = 8;
/// Cinematic flag `CIN_shader` (`code/qcommon/q_shared.h`).
pub const CIN_SHADER: i32 = 16;

/// Active or stopped UI embedded cinematic handle tracked by `UI_CIN_*` (syscalls `75..=79`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiCinematicSlot {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub flags: i32,
    pub status: i32,
    pub drawn_frames: u64,
}

/// Byte size of authentic ioquake3 `polyVert_t` (`code/renderercommon/tr_types.h`).
pub const POLY_VERT_STRUCT_SIZE: usize = 24;
/// Maximum vertices accepted per `UI_R_ADDPOLYTOSCENE` call.
const MAX_UI_POLY_VERTS: usize = 256;

/// Single polygon vertex captured from `UI_R_ADDPOLYTOSCENE` (syscall 23).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiPolyVert {
    pub xyz: [f32; 3],
    pub st: [f32; 2],
    pub modulate: [u8; 4],
}

/// Captured polygon submission from `UI_R_ADDPOLYTOSCENE` (syscall 23).
#[derive(Clone, Debug, PartialEq)]
pub struct UiScenePoly {
    pub shader: i32,
    pub verts: Vec<UiPolyVert>,
}

/// Captured `UI_S_STARTBACKGROUNDTRACK` / `UI_S_STOPBACKGROUNDTRACK` syscall event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiBackgroundTrackEvent {
    /// `UI_S_STARTBACKGROUNDTRACK(intro, loop_track)`.
    Start { intro: String, loop_track: String },
    /// `UI_S_STOPBACKGROUNDTRACK()`.
    Stop,
}

/// Syscall host state for the UI QVM.
#[derive(Debug, Default)]
pub struct UiVmHost {
    pub cvars: HashMap<String, CvarValue>,
    pub prints: Vec<String>,
    pub commands: Vec<String>,
    pub shaders: Vec<String>,
    pub sounds: Vec<String>,
    pub models: Vec<String>,
    pub skins: Vec<String>,
    pub fonts: Vec<String>,
    pub draws: Vec<DrawCall>,
    pub scene_cmds: Vec<UiRenderSceneCmd>,
    pub render_scenes: usize,
    pub sounds_played: Vec<(i32, i32)>,
    pub catcher: i32,
    pub overstrike: i32,
    pub time_ms: i32,
    pub gl_config: UiGlConfig,
    pub client_state: UiClientState,
    pub clipboard: String,
    pub configstrings: HashMap<i32, String>,
    pub argv: Vec<Vec<u8>>,
    pub unhandled: Vec<i32>,
    pub keys_down: HashSet<i32>,
    pub key_bindings: HashMap<i32, String>,
    pub entity_model: Option<i32>,
    pub server_browser: ServerBrowserState,
    pub pending_shader_remaps: Vec<(String, String, String)>,
    pub scene_lights: Vec<UiSceneLight>,
    pub scene_polys: Vec<UiScenePoly>,
    cvar_defaults: HashMap<String, String>,
    cvar_handles: HashMap<i32, String>,
    dirty_cvars: Vec<String>,
    pending_key_binding_changes: Vec<(i32, String)>,
    next_cvar_handle: i32,
    files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
    next_shader: i32,
    sound_handles: HashMap<String, i32>,
    pending_local_sounds: Vec<(String, i32)>,
    pending_background_tracks: Vec<UiBackgroundTrackEvent>,
    cinematics: [Option<UiCinematicSlot>; MAX_UI_CINEMATIC_HANDLES],
    precompiler: UiPrecompiler,
    pending_scene_entities: Vec<UiRefEntity>,
    pending_scene_lights: Vec<UiSceneLight>,
    model_md3_cache: Vec<Option<UiMd3Data>>,
    color: Option<[f32; 4]>,
    cdkey: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CvarWriteOrigin {
    Host,
    Vm,
}

fn parse_cvar_int(raw: &str) -> i32 {
    let trimmed = raw.trim();
    if let Ok(int_val) = trimmed.parse::<i32>() {
        return int_val;
    }
    let bytes = trimmed.as_bytes();
    let mut idx = 0_usize;
    let negative = match bytes.first() {
        Some(&b'-') => {
            idx = 1;
            true
        }
        Some(&b'+') => {
            idx = 1;
            false
        }
        _ => false,
    };
    let mut acc = 0_i64;
    let mut saw_digit = false;
    while let Some(&b) = bytes.get(idx) {
        if !b.is_ascii_digit() {
            break;
        }
        saw_digit = true;
        acc = acc.saturating_mul(10).saturating_add(i64::from(b - b'0'));
        idx += 1;
    }
    if !saw_digit {
        return 0;
    }
    let signed = if negative { -acc } else { acc };
    i32::try_from(signed.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
}

fn normalize_sound_key(name: &str) -> String {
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

fn bits_f32(v: i32) -> f32 {
    f32::from_ne_bytes(v.to_ne_bytes())
}

fn f32_bits(v: f32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}

fn masked(ptr: i32, mask: u32) -> usize {
    let raw = u32::from_ne_bytes(ptr.to_ne_bytes()) & mask;
    usize::try_from(raw).unwrap_or(0)
}

fn read_cstr(image: &[u8], ptr: i32, mask: u32) -> String {
    if ptr == 0 {
        return String::new();
    }
    let start = masked(ptr, mask);
    let mut out = Vec::new();
    if let Some(bytes) = image.get(start..) {
        for &byte in bytes {
            if byte == 0 {
                break;
            }
            out.push(byte);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_bytes(image: &mut [u8], ptr: i32, mask: u32, data: &[u8]) {
    if ptr == 0 {
        return;
    }
    let start = masked(ptr, mask);
    let Some(slice) = image.get_mut(start..) else {
        return;
    };
    let n = data.len().min(slice.len());
    slice[..n].copy_from_slice(&data[..n]);
}

fn write_i32(image: &mut [u8], ptr: i32, mask: u32, value: i32) {
    write_bytes(image, ptr, mask, &value.to_ne_bytes());
}

fn read_i32_at(image: &[u8], offset: usize) -> Option<i32> {
    let bytes = image.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_f32_at(image: &[u8], offset: usize) -> Option<f32> {
    let bytes = image.get(offset..offset.checked_add(4)?)?;
    Some(f32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_vec3(image: &[u8], ptr: i32, mask: u32) -> Option<[f32; 3]> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    Some([
        read_f32_at(image, base)?,
        read_f32_at(image, base.checked_add(4)?)?,
        read_f32_at(image, base.checked_add(8)?)?,
    ])
}

fn write_f32_at(image: &mut [u8], offset: usize, value: f32) {
    if let Some(dst) = image.get_mut(offset..offset.saturating_add(4)) {
        dst.copy_from_slice(&value.to_ne_bytes());
    }
}

fn write_vec3_at(image: &mut [u8], offset: usize, vec: [f32; 3]) {
    write_f32_at(image, offset, vec[0]);
    write_f32_at(image, offset.saturating_add(4), vec[1]);
    write_f32_at(image, offset.saturating_add(8), vec[2]);
}

fn write_vec3(image: &mut [u8], ptr: i32, mask: u32, vec: [f32; 3]) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if image.get(base..base.saturating_add(12)).is_some() {
        write_vec3_at(image, base, vec);
    }
}

fn write_orientation(image: &mut [u8], ptr: i32, mask: u32, origin: [f32; 3], axis: [[f32; 3]; 3]) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if image
        .get(base..base.saturating_add(ORIENTATION_STRUCT_SIZE))
        .is_none()
    {
        return;
    }
    write_vec3_at(image, base, origin);
    for (row_idx, row) in axis.iter().enumerate() {
        write_vec3_at(image, base + 12 + row_idx * 12, *row);
    }
}

fn read_ui_ref_entity(image: &[u8], ptr: i32, mask: u32) -> Option<UiRefEntity> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    image.get(base..base.checked_add(REFENTITY_STRUCT_SIZE)?)?;
    let mut axis = [[0.0_f32; 3]; 3];
    for (row_idx, row) in axis.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            *slot = read_f32_at(image, base + 28 + (row_idx * 3 + col_idx) * 4)?;
        }
    }
    let rgba = image.get(base + 116..base + 120)?;
    Some(UiRefEntity {
        re_type: read_i32_at(image, base)?,
        renderfx: read_i32_at(image, base + 4)?,
        h_model: read_i32_at(image, base + 8)?,
        lighting_origin: [
            read_f32_at(image, base + 12)?,
            read_f32_at(image, base + 16)?,
            read_f32_at(image, base + 20)?,
        ],
        shadow_plane: read_f32_at(image, base + 24)?,
        axis,
        non_normalized_axes: read_i32_at(image, base + 64)? != 0,
        origin: [
            read_f32_at(image, base + 68)?,
            read_f32_at(image, base + 72)?,
            read_f32_at(image, base + 76)?,
        ],
        frame: read_i32_at(image, base + 80)?,
        oldorigin: [
            read_f32_at(image, base + 84)?,
            read_f32_at(image, base + 88)?,
            read_f32_at(image, base + 92)?,
        ],
        oldframe: read_i32_at(image, base + 96)?,
        backlerp: read_f32_at(image, base + 100)?,
        skin_num: read_i32_at(image, base + 104)?,
        custom_skin: read_i32_at(image, base + 108)?,
        custom_shader: read_i32_at(image, base + 112)?,
        shader_rgba: [rgba[0], rgba[1], rgba[2], rgba[3]],
        shader_tex_coord: [
            read_f32_at(image, base + 120)?,
            read_f32_at(image, base + 124)?,
        ],
        shader_time: read_f32_at(image, base + 128)?,
        radius: read_f32_at(image, base + 132)?,
        rotation: read_f32_at(image, base + 136)?,
    })
}

fn read_ui_ref_def(image: &[u8], ptr: i32, mask: u32) -> Option<UiRefDef> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    image.get(base..base.checked_add(REFDEF_STRUCT_SIZE)?)?;
    let mut viewaxis = [[0.0_f32; 3]; 3];
    for (row_idx, row) in viewaxis.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            *slot = read_f32_at(image, base + 36 + (row_idx * 3 + col_idx) * 4)?;
        }
    }
    Some(UiRefDef {
        x: read_i32_at(image, base)?,
        y: read_i32_at(image, base + 4)?,
        width: read_i32_at(image, base + 8)?,
        height: read_i32_at(image, base + 12)?,
        fov_x: read_f32_at(image, base + 16)?,
        fov_y: read_f32_at(image, base + 20)?,
        vieworg: [
            read_f32_at(image, base + 24)?,
            read_f32_at(image, base + 28)?,
            read_f32_at(image, base + 32)?,
        ],
        viewaxis,
        time: read_i32_at(image, base + 72)?,
        rdflags: read_i32_at(image, base + 76)?,
    })
}

fn write_str(image: &mut [u8], ptr: i32, mask: u32, cap: i32, text: &str) {
    let cap = usize::try_from(cap.max(0)).unwrap_or(0);
    if cap == 0 {
        return;
    }
    let mut bytes = text.as_bytes().to_vec();
    bytes.truncate(cap - 1);
    bytes.push(0);
    write_bytes(image, ptr, mask, &bytes);
}

fn sanitize_clipboard_text(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' {
            if !out.is_empty() {
                break;
            }
            continue;
        }
        if ch == '\t' {
            if out.len() >= max_len {
                break;
            }
            out.push(' ');
            continue;
        }
        if ch.is_ascii_graphic() || ch == ' ' {
            if out.len() >= max_len {
                break;
            }
            out.push(ch);
        }
    }
    out
}

fn write_cstr_slot(dst: &mut [u8], text: &str) {
    if dst.is_empty() {
        return;
    }
    let max_len = dst.len() - 1;
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(max_len);
    dst[..copy_len].copy_from_slice(&bytes[..copy_len]);
    dst[copy_len] = 0;
}

fn aspect_ratio(width: i32, height: i32) -> f32 {
    let w = f32::from(u16::try_from(width.max(1)).unwrap_or(u16::MAX));
    let h = f32::from(u16::try_from(height.max(1)).unwrap_or(u16::MAX));
    w / h
}

fn write_glconfig(image: &mut [u8], ptr: i32, mask: u32, cfg: &UiGlConfig) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slot) = image.get_mut(base..base.saturating_add(GLCONFIG_STRUCT_SIZE)) else {
        return;
    };
    slot.fill(0);

    write_cstr_slot(
        &mut slot[GLCONFIG_OFF_RENDERER..GLCONFIG_OFF_RENDERER + GLCONFIG_STRING_LEN],
        &cfg.renderer_string,
    );
    write_cstr_slot(
        &mut slot[GLCONFIG_OFF_VENDOR..GLCONFIG_OFF_VENDOR + GLCONFIG_STRING_LEN],
        &cfg.vendor_string,
    );
    write_cstr_slot(
        &mut slot[GLCONFIG_OFF_VERSION..GLCONFIG_OFF_VERSION + GLCONFIG_STRING_LEN],
        &cfg.version_string,
    );
    write_cstr_slot(
        &mut slot[GLCONFIG_OFF_EXTENSIONS..GLCONFIG_OFF_EXTENSIONS + GLCONFIG_EXTENSIONS_LEN],
        &cfg.extensions_string,
    );

    let put_i32 = |buf: &mut [u8], off: usize, val: i32| {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    };

    put_i32(slot, GLCONFIG_OFF_MAX_TEXTURE_SIZE, cfg.max_texture_size);
    put_i32(slot, GLCONFIG_OFF_NUM_TEXTURE_UNITS, cfg.num_texture_units);
    put_i32(slot, GLCONFIG_OFF_COLOR_BITS, cfg.color_bits);
    put_i32(slot, GLCONFIG_OFF_DEPTH_BITS, cfg.depth_bits);
    put_i32(slot, GLCONFIG_OFF_STENCIL_BITS, cfg.stencil_bits);
    put_i32(slot, GLCONFIG_OFF_DRIVER_TYPE, cfg.driver_type);
    put_i32(slot, GLCONFIG_OFF_HARDWARE_TYPE, cfg.hardware_type);
    put_i32(
        slot,
        GLCONFIG_OFF_DEVICE_SUPPORTS_GAMMA,
        i32::from(cfg.device_supports_gamma),
    );
    put_i32(
        slot,
        GLCONFIG_OFF_TEXTURE_COMPRESSION,
        cfg.texture_compression,
    );
    put_i32(
        slot,
        GLCONFIG_OFF_TEXTURE_ENV_ADD_AVAILABLE,
        i32::from(cfg.texture_env_add_available),
    );
    put_i32(slot, GLCONFIG_OFF_VID_WIDTH, cfg.vid_width);
    put_i32(slot, GLCONFIG_OFF_VID_HEIGHT, cfg.vid_height);
    slot[GLCONFIG_OFF_WINDOW_ASPECT..GLCONFIG_OFF_WINDOW_ASPECT + 4]
        .copy_from_slice(&cfg.window_aspect.to_le_bytes());
    put_i32(slot, GLCONFIG_OFF_DISPLAY_FREQUENCY, cfg.display_frequency);
    put_i32(
        slot,
        GLCONFIG_OFF_IS_FULLSCREEN,
        i32::from(cfg.is_fullscreen),
    );
    put_i32(
        slot,
        GLCONFIG_OFF_STEREO_ENABLED,
        i32::from(cfg.stereo_enabled),
    );
    put_i32(slot, GLCONFIG_OFF_SMP_ACTIVE, i32::from(cfg.smp_active));
}

fn current_unix_secs() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(dur) => i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
        Err(err) => -i64::try_from(err.duration().as_secs()).unwrap_or(0),
    }
}

fn unix_secs_to_qvm_i32(unix_secs: i64) -> i32 {
    let bytes = unix_secs.to_le_bytes();
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn write_qtime(image: &mut [u8], ptr: i32, mask: u32, qtime: &UiRealTime) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slot) = image.get_mut(base..base.saturating_add(QTIME_STRUCT_SIZE)) else {
        return;
    };
    let fields = [
        qtime.tm_sec,
        qtime.tm_min,
        qtime.tm_hour,
        qtime.tm_mday,
        qtime.tm_mon,
        qtime.tm_year,
        qtime.tm_wday,
        qtime.tm_yday,
        qtime.tm_isdst,
    ];
    for (idx, field) in fields.iter().enumerate() {
        let off = idx * 4;
        slot[off..off + 4].copy_from_slice(&field.to_le_bytes());
    }
}

fn read_le_f32_at(bytes: &[u8], off: usize) -> Option<f32> {
    let chunk = bytes.get(off..off + 4)?;
    Some(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

fn normalize_cinematic_name(raw_name: &str) -> String {
    if raw_name.contains('/') || raw_name.contains('\\') {
        raw_name.replace('\\', "/")
    } else {
        format!("video/{raw_name}")
    }
}

fn write_client_state(image: &mut [u8], ptr: i32, mask: u32, state: &UiClientState) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slot) = image.get_mut(base..base.saturating_add(UI_CLIENT_STATE_STRUCT_SIZE)) else {
        return;
    };
    slot.fill(0);

    slot[UI_CLIENT_STATE_OFF_CONN_STATE..UI_CLIENT_STATE_OFF_CONN_STATE + 4]
        .copy_from_slice(&state.conn_state.as_raw().to_le_bytes());
    slot[UI_CLIENT_STATE_OFF_CONNECT_PACKET_COUNT..UI_CLIENT_STATE_OFF_CONNECT_PACKET_COUNT + 4]
        .copy_from_slice(&state.connect_packet_count.to_le_bytes());
    slot[UI_CLIENT_STATE_OFF_CLIENT_NUM..UI_CLIENT_STATE_OFF_CLIENT_NUM + 4]
        .copy_from_slice(&state.client_num.to_le_bytes());

    write_cstr_slot(
        &mut slot[UI_CLIENT_STATE_OFF_SERVERNAME
            ..UI_CLIENT_STATE_OFF_SERVERNAME + UI_CLIENT_STATE_STRING_LEN],
        &state.servername,
    );
    write_cstr_slot(
        &mut slot[UI_CLIENT_STATE_OFF_UPDATE_INFO_STRING
            ..UI_CLIENT_STATE_OFF_UPDATE_INFO_STRING + UI_CLIENT_STATE_STRING_LEN],
        &state.update_info_string,
    );
    write_cstr_slot(
        &mut slot[UI_CLIENT_STATE_OFF_MESSAGE_STRING
            ..UI_CLIENT_STATE_OFF_MESSAGE_STRING + UI_CLIENT_STATE_STRING_LEN],
        &state.message_string,
    );
}

/// Serialize discovered sibling mods into `listbuf` as `dir_name\0description\0`
/// pairs and return the mod count, matching authentic ioquake3 `FS_GetModList`
/// (`code/qcommon/files.c`) called by `UI_Mods_LoadMods` (`code/q3_ui/ui_mods.c`).
fn write_ui_mod_list(
    image: &mut [u8],
    listbuf: i32,
    bufsize: usize,
    mask: u32,
    paks: &PakSet,
) -> i32 {
    let base = masked(listbuf, mask);
    if let Some(first) = image.get_mut(base) {
        *first = 0;
    } else {
        return 0;
    }
    let mods = paks.discover_mods();
    let mut written = 0_usize;
    let mut count = 0_i32;
    for (dir_name, description) in mods {
        let dir_bytes = dir_name.as_bytes().split(|&b| b == 0).next().unwrap_or(&[]);
        let desc_bytes = description
            .as_bytes()
            .split(|&b| b == 0)
            .next()
            .unwrap_or(&[]);
        let dir_len = dir_bytes.len().saturating_add(1);
        let desc_len = desc_bytes.len().saturating_add(1);
        let pair_len = dir_len.saturating_add(desc_len);
        if written.saturating_add(pair_len) > bufsize {
            break;
        }
        let Some(slot) = image.get_mut(base + written..base + written + pair_len) else {
            break;
        };
        slot[..dir_bytes.len()].copy_from_slice(dir_bytes);
        slot[dir_bytes.len()] = 0;
        let desc_off = dir_len;
        slot[desc_off..desc_off + desc_bytes.len()].copy_from_slice(desc_bytes);
        slot[desc_off + desc_bytes.len()] = 0;
        written += pair_len;
        count = count.saturating_add(1);
    }
    count
}

fn collect_ui_file_list(paks: &PakSet, dir: &str, ext: &str) -> Vec<String> {
    let ext_trim = ext.trim();
    if ext_trim == "/" {
        let mut seen = std::collections::BTreeSet::new();
        let dir_norm = dir.replace('\\', "/");
        let dir_norm = dir_norm.trim_matches('/');
        let prefix = if dir_norm.is_empty() {
            String::new()
        } else {
            format!("{dir_norm}/")
        };
        let filter = if prefix.is_empty() {
            "*".to_owned()
        } else {
            format!("{prefix}*")
        };
        for entry in paks.filtered_file_list(&filter) {
            let norm = entry.replace('\\', "/");
            if let Some(rest) = norm.get(prefix.len()..)
                && let Some((subdir, _)) = rest.split_once('/')
                && !subdir.is_empty()
            {
                seen.insert(subdir.to_owned());
            }
        }
        return seen.into_iter().collect();
    }

    let mut seen_lower = std::collections::HashSet::new();
    let mut results = Vec::new();
    for name in paks.file_list(dir, ext_trim) {
        if seen_lower.insert(name.to_ascii_lowercase()) {
            results.push(name);
        }
    }

    // Also scan loose files under `<basedir>/<dir>` (e.g., locally recorded demos).
    let dir_clean = dir.replace('\\', "/");
    let dir_clean = dir_clean.trim_matches('/');
    if let Some(basedir) = paks.basedir() {
        let loose_dir = if dir_clean.is_empty() {
            basedir.to_path_buf()
        } else {
            basedir.join(dir_clean)
        };
        if let Ok(read_dir) = std::fs::read_dir(loose_dir) {
            let ext_lower = ext_trim.to_ascii_lowercase();
            let dot_ext_lower = if ext_lower.is_empty() || ext_lower.starts_with('.') {
                ext_lower.clone()
            } else {
                format!(".{ext_lower}")
            };
            for entry in read_dir.flatten() {
                if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                let matches_ext = ext_lower.is_empty()
                    || lower.ends_with(&dot_ext_lower)
                    || lower.ends_with(&ext_lower);
                if matches_ext && seen_lower.insert(lower) {
                    results.push(name);
                }
            }
        }
    }

    results.sort_by_key(|name| name.to_ascii_lowercase());
    results
}

fn key_to_string(key: i32) -> String {
    match key {
        9 => "TAB".to_string(),
        13 => "ENTER".to_string(),
        27 => "ESCAPE".to_string(),
        32 => "SPACE".to_string(),
        127 => "BACKSPACE".to_string(),
        128 => "COMMAND".to_string(),
        129 => "CAPSLOCK".to_string(),
        130 => "POWER".to_string(),
        131 => "PAUSE".to_string(),
        132 => "UPARROW".to_string(),
        133 => "DOWNARROW".to_string(),
        134 => "LEFTARROW".to_string(),
        135 => "RIGHTARROW".to_string(),
        136 => "ALT".to_string(),
        137 => "CTRL".to_string(),
        138 => "SHIFT".to_string(),
        139 => "INS".to_string(),
        140 => "DEL".to_string(),
        141 => "PGDN".to_string(),
        142 => "PGUP".to_string(),
        143 => "HOME".to_string(),
        144 => "END".to_string(),
        145..=159 => format!("F{}", key - 144),
        160 => "KP_HOME".to_string(),
        161 => "KP_UPARROW".to_string(),
        162 => "KP_PGUP".to_string(),
        163 => "KP_LEFTARROW".to_string(),
        164 => "KP_5".to_string(),
        165 => "KP_RIGHTARROW".to_string(),
        166 => "KP_END".to_string(),
        167 => "KP_DOWNARROW".to_string(),
        168 => "KP_PGDN".to_string(),
        169 => "KP_ENTER".to_string(),
        170 => "KP_INS".to_string(),
        171 => "KP_DEL".to_string(),
        172 => "KP_SLASH".to_string(),
        173 => "KP_MINUS".to_string(),
        174 => "KP_PLUS".to_string(),
        175 => "KP_NUMLOCK".to_string(),
        176 => "KP_STAR".to_string(),
        177 => "KP_EQUALS".to_string(),
        178 => "MOUSE1".to_string(),
        179 => "MOUSE2".to_string(),
        180 => "MOUSE3".to_string(),
        181 => "MOUSE4".to_string(),
        182 => "MOUSE5".to_string(),
        183 => "MWHEELDOWN".to_string(),
        184 => "MWHEELUP".to_string(),
        59 => "SEMICOLON".to_string(),
        33..=126 => {
            let ch = u8::try_from(key).map_or('?', char::from);
            ch.to_ascii_uppercase().to_string()
        }
        _ => format!("KEY{key}"),
    }
}

fn valid_cdkey(key: &str, checksum: Option<&str>) -> bool {
    if key.len() != 16 {
        return false;
    }
    if checksum.is_some_and(|value| value.len() != 2) {
        return false;
    }
    let mut sum = 0_u8;
    for ch in key.chars() {
        let lower = ch.to_ascii_lowercase();
        if !matches!(
            lower,
            '2' | '3'
                | '7'
                | 'a'
                | 'b'
                | 'c'
                | 'd'
                | 'g'
                | 'h'
                | 'j'
                | 'l'
                | 'p'
                | 'r'
                | 's'
                | 't'
                | 'w'
        ) {
            return false;
        }
        let byte = u8::try_from(ch).unwrap_or(0);
        sum = sum.wrapping_add(byte);
    }
    let computed = format!("{sum:02x}");
    match checksum {
        Some(value) => computed.eq_ignore_ascii_case(value),
        None => true,
    }
}

impl UiVmHost {
    /// Create a fresh host with default 640x480 GL config and zeroed state.
    #[must_use]
    pub fn new() -> Self {
        let mut host = Self {
            time_ms: 1000,
            gl_config: UiGlConfig::default(),
            next_cvar_handle: 1,
            next_file_handle: 1,
            next_shader: 1,
            cdkey: "2222222222222222".to_string(),
            ..Self::default()
        };
        host.set_cvar_from_string("protocol", "68");
        host.set_cvar_from_string("cl_maxPing", "800");
        host.set_cvar_from_string("sv_master1", "master.ioquake3.org");
        host.set_cvar_from_string("sv_master2", "master.quake3arena.com");
        host.set_cvar_from_string("sv_master3", "master.maverickservers.com");
        host.set_cvar_from_string("sv_master4", "master.q3retro.com");
        host
    }

    fn max_ping_ms(&self) -> i32 {
        self.cvars
            .get("cl_maxping")
            .map_or(DEFAULT_MAX_PING_MS, |c| {
                if c.integer > 0 {
                    c.integer
                } else {
                    DEFAULT_MAX_PING_MS
                }
            })
    }

    /// Set a cvar string value from the client console/sync path without marking it VM-dirty.
    pub fn set_cvar_from_string(&mut self, name: &str, value: &str) {
        self.set_cvar_with_origin(name, value.to_string(), CvarWriteOrigin::Host);
    }

    /// Set a cvar string value as if written by `ui.qvm`, marking it VM-dirty for console sync.
    pub fn set_cvar_from_vm(&mut self, name: &str, value: &str) {
        self.set_cvar_with_origin(name, value.to_string(), CvarWriteOrigin::Vm);
    }

    /// Set a cvar string value and record its default/reset value for `UI_CVAR_RESET`
    /// without marking it VM-dirty.
    pub fn set_cvar_with_default(&mut self, name: &str, value: &str, default: &str) {
        let key = name.to_ascii_lowercase();
        self.cvar_defaults.insert(key, default.to_string());
        self.set_cvar_with_origin(name, value.to_string(), CvarWriteOrigin::Host);
    }

    /// Drain cvars created or modified by the UI QVM since the previous call, returning
    /// `(name, value)` pairs in modification order (deduplicated to the latest value).
    pub fn take_dirty_cvars(&mut self) -> Vec<(String, String)> {
        let pending = std::mem::take(&mut self.dirty_cvars);
        let mut seen = HashSet::with_capacity(pending.len());
        let mut out = Vec::with_capacity(pending.len());
        for name in pending {
            if seen.insert(name.clone())
                && let Some(val) = self.cvars.get(&name)
            {
                out.push((name, val.string.clone()));
            }
        }
        out
    }

    /// Return the registered shader name for a VM shader handle.
    #[must_use]
    pub fn shader_name(&self, handle: i32) -> Option<&str> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.shaders.get(index).map(String::as_str)
    }

    /// Return the registered sound path for a 1-based VM `sfxHandle_t`.
    #[must_use]
    pub fn sound_name(&self, handle: i32) -> Option<&str> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.sounds.get(index).map(String::as_str)
    }

    /// Return the registered model path for a 1-based VM `qhandle_t`.
    #[must_use]
    pub fn model_name(&self, handle: i32) -> Option<&str> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.models.get(index).map(String::as_str)
    }

    /// Return the registered skin path for a 1-based VM `qhandle_t`.
    #[must_use]
    pub fn skin_name(&self, handle: i32) -> Option<&str> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.skins.get(index).map(String::as_str)
    }

    /// Clear all per-frame 2D draw calls and 3D scene commands emitted by `ui.qvm`.
    pub fn clear_frame_draws(&mut self) {
        self.draws.clear();
        self.scene_cmds.clear();
        self.pending_scene_entities.clear();
        self.pending_scene_lights.clear();
        self.entity_model = None;
    }

    fn ensure_model_md3(&mut self, handle: i32, paks: Option<&PakSet>) -> Option<&UiMd3Data> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        if index >= self.models.len() {
            return None;
        }
        if self.model_md3_cache.len() < self.models.len() {
            self.model_md3_cache.resize(self.models.len(), None);
        }
        if self.model_md3_cache[index].is_none()
            && let Some(set) = paks
            && let Some(bytes) = set.read_file(&self.models[index]).ok().flatten()
        {
            self.model_md3_cache[index] = UiMd3Data::parse(&bytes);
        }
        self.model_md3_cache[index].as_ref()
    }

    /// Synchronize a single key binding from the client keybind table into the UI VM
    /// without marking it as a VM-initiated change.
    pub fn set_host_key_binding(&mut self, keynum: i32, binding: Option<&str>) {
        match binding {
            Some(cmd) if !cmd.is_empty() => {
                self.key_bindings.insert(keynum, cmd.to_owned());
            }
            _ => {
                self.key_bindings.remove(&keynum);
            }
        }
    }

    /// Drain `(keynum, binding)` updates emitted by `ui.qvm` via `UI_KEY_SETBINDING`.
    /// An empty `binding` string indicates unbinding `keynum`.
    pub fn drain_key_binding_changes(&mut self) -> Vec<(i32, String)> {
        std::mem::take(&mut self.pending_key_binding_changes)
    }

    /// Drain queued `UI_S_STARTLOCALSOUND` calls as `(sound_path, channel_num)` pairs.
    pub fn take_pending_local_sounds(&mut self) -> Vec<(String, i32)> {
        std::mem::take(&mut self.pending_local_sounds)
    }

    /// Drain queued `UI_S_STARTBACKGROUNDTRACK` / `UI_S_STOPBACKGROUNDTRACK` calls.
    pub fn take_pending_background_tracks(&mut self) -> Vec<UiBackgroundTrackEvent> {
        std::mem::take(&mut self.pending_background_tracks)
    }

    /// Drain queued `(old_shader, new_shader, time_offset)` remaps from `UI_R_REMAP_SHADER`
    /// (syscall 80).
    pub fn drain_shader_remaps(&mut self) -> Vec<(String, String, String)> {
        std::mem::take(&mut self.pending_shader_remaps)
    }

    /// Drain recorded scene lights submitted via `UI_R_ADDLIGHTTOSCENE` (syscall 24).
    pub fn drain_scene_lights(&mut self) -> Vec<UiSceneLight> {
        std::mem::take(&mut self.scene_lights)
    }

    /// Drain recorded scene polygons submitted via `UI_R_ADDPOLYTOSCENE` (syscall 23).
    pub fn drain_scene_polys(&mut self) -> Vec<UiScenePoly> {
        std::mem::take(&mut self.scene_polys)
    }

    /// Inspect a UI embedded cinematic slot by 1-based handle (`1..=16`).
    #[must_use]
    pub fn cinematic(&self, handle: i32) -> Option<&UiCinematicSlot> {
        let idx = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.cinematics.get(idx)?.as_ref()
    }

    /// Return all currently playing (`status == FMV_PLAY`) cinematic slots with their 1-based handles.
    #[must_use]
    pub fn active_cinematics(&self) -> Vec<(i32, &UiCinematicSlot)> {
        self.cinematics
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let active = slot.as_ref().filter(|s| s.status == FMV_PLAY)?;
                let handle = i32::try_from(idx + 1).ok()?;
                Some((handle, active))
            })
            .collect()
    }

    /// Borrow the `UI_PC_*` script precompiler state.
    #[must_use]
    pub const fn precompiler(&self) -> &UiPrecompiler {
        &self.precompiler
    }

    /// Mutably borrow the `UI_PC_*` script precompiler state.
    pub fn precompiler_mut(&mut self) -> &mut UiPrecompiler {
        &mut self.precompiler
    }

    /// Set a configstring slot exposed to `vm/ui.qvm` via `UI_GETCONFIGSTRING` (syscall 45).
    ///
    /// Out-of-range indices (`< 0` or `>= MAX_CONFIGSTRINGS`) are ignored. Setting an empty
    /// string clears the slot so `UI_GETCONFIGSTRING` returns `0` (`qfalse`), matching
    /// authentic ioquake3 `GetConfigString` (`code/client/cl_ui.c`).
    pub fn set_configstring(&mut self, index: i32, value: impl Into<String>) {
        let max_cs = i32::try_from(MAX_CONFIGSTRINGS).unwrap_or(1_024);
        if index < 0 || index >= max_cs {
            return;
        }
        let text = value.into();
        if text.is_empty() {
            self.configstrings.remove(&index);
        } else {
            self.configstrings.insert(index, text);
        }
    }

    /// Clear all configstrings exposed via `UI_GETCONFIGSTRING`.
    pub fn clear_configstrings(&mut self) {
        self.configstrings.clear();
    }

    /// Update clipboard text exposed to `vm/ui.qvm` via `UI_GETCLIPBOARDDATA` (syscall 42).
    pub fn set_clipboard(&mut self, text: &str) {
        self.clipboard = sanitize_clipboard_text(text, usize::MAX);
    }

    /// Look up a populated configstring slot.
    #[must_use]
    pub fn configstring(&self, index: i32) -> Option<&str> {
        self.configstrings
            .get(&index)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    fn register_sound(&mut self, name: String) -> i32 {
        if name.is_empty() {
            return 0;
        }
        let key = normalize_sound_key(&name);
        if let Some(&existing) = self.sound_handles.get(&key) {
            return existing;
        }
        if let Some(pos) = self
            .sounds
            .iter()
            .position(|existing| normalize_sound_key(existing) == key)
        {
            let handle = i32::try_from(pos.saturating_add(1)).unwrap_or(i32::MAX);
            self.sound_handles.insert(key, handle);
            return handle;
        }
        self.sounds.push(name);
        let handle = i32::try_from(self.sounds.len()).unwrap_or(i32::MAX);
        self.sound_handles.insert(key, handle);
        handle
    }

    fn set_cvar_with_origin(&mut self, name: &str, value: String, origin: CvarWriteOrigin) {
        let key = name.to_ascii_lowercase();
        let parsed_float = value.trim().parse::<f32>().unwrap_or(0.0);
        let parsed_int = parse_cvar_int(&value);
        self.cvar_defaults
            .entry(key.clone())
            .or_insert_with(|| value.clone());
        if origin == CvarWriteOrigin::Vm {
            self.dirty_cvars.push(key.clone());
        }
        self.cvars.insert(
            key,
            CvarValue {
                string: value,
                value: parsed_float,
                integer: parsed_int,
            },
        );
    }

    fn write_vmcvar(image: &mut [u8], ptr: i32, mask: u32, handle: i32, value: &CvarValue) {
        if ptr == 0 {
            return;
        }
        let base = masked(ptr, mask);
        if base + 272 > image.len() {
            return;
        }
        image[base..base + 272].fill(0);
        image[base..base + 4].copy_from_slice(&handle.to_ne_bytes());
        image[base + 8..base + 12].copy_from_slice(&value.value.to_ne_bytes());
        image[base + 12..base + 16].copy_from_slice(&value.integer.to_ne_bytes());
        let mut text = value.string.as_bytes().to_vec();
        text.truncate(255);
        text.push(0);
        image[base + 16..base + 16 + text.len()].copy_from_slice(&text);
    }

    fn add_poly_to_scene(&mut self, parms: &[i32; 16], image: &[u8], mask: u32) {
        let shader = parms[1];
        let num_verts = usize::try_from(parms[2].max(0))
            .unwrap_or(0)
            .min(MAX_UI_POLY_VERTS);
        let verts_ptr = parms[3];
        if num_verts == 0 || verts_ptr == 0 {
            return;
        }
        let base = masked(verts_ptr, mask);
        let byte_len = num_verts.saturating_mul(POLY_VERT_STRUCT_SIZE);
        let Some(slice) = image.get(base..base.saturating_add(byte_len)) else {
            return;
        };
        let mut verts = Vec::with_capacity(num_verts);
        for idx in 0..num_verts {
            let off = idx * POLY_VERT_STRUCT_SIZE;
            let (Some(px), Some(py), Some(pz), Some(tex_s), Some(tex_t)) = (
                read_le_f32_at(slice, off),
                read_le_f32_at(slice, off + 4),
                read_le_f32_at(slice, off + 8),
                read_le_f32_at(slice, off + 12),
                read_le_f32_at(slice, off + 16),
            ) else {
                break;
            };
            let modulate = [
                slice[off + 20],
                slice[off + 21],
                slice[off + 22],
                slice[off + 23],
            ];
            verts.push(UiPolyVert {
                xyz: [px, py, pz],
                st: [tex_s, tex_t],
                modulate,
            });
        }
        if !verts.is_empty() {
            self.scene_polys.push(UiScenePoly { shader, verts });
        }
    }

    fn add_light_to_scene(&mut self, parms: &[i32; 16], image: &[u8], mask: u32) {
        let org_ptr = parms[1];
        if org_ptr == 0 {
            return;
        }
        let base = masked(org_ptr, mask);
        let Some(slice) = image.get(base..base.saturating_add(12)) else {
            return;
        };
        let (Some(ox), Some(oy), Some(oz)) = (
            read_le_f32_at(slice, 0),
            read_le_f32_at(slice, 4),
            read_le_f32_at(slice, 8),
        ) else {
            return;
        };
        let light = UiSceneLight {
            origin: [ox, oy, oz],
            intensity: bits_f32(parms[2]),
            rgb: [bits_f32(parms[3]), bits_f32(parms[4]), bits_f32(parms[5])],
        };
        self.scene_lights.push(light);
        self.pending_scene_lights.push(light);
    }

    fn cin_play(
        &mut self,
        parms: &[i32; 16],
        image: &[u8],
        mask: u32,
        paks: Option<&PakSet>,
    ) -> i32 {
        let raw_name = read_cstr(image, parms[1], mask);
        if raw_name.is_empty() {
            return -1;
        }
        let name = normalize_cinematic_name(&raw_name);
        let x = parms[2];
        let y = parms[3];
        let w = parms[4];
        let h = parms[5];
        let flags = parms[6];

        if (flags & CIN_SYSTEM) == 0 {
            for (idx, slot) in self.cinematics.iter().enumerate() {
                if let Some(existing) = slot
                    && existing.status != FMV_EOF
                    && existing.name.eq_ignore_ascii_case(&name)
                {
                    return i32::try_from(idx + 1).unwrap_or(-1);
                }
            }
        }

        if let Some(set) = paks {
            let exists = set.contains_file(&name)
                || set.basedir().is_some_and(|dir| dir.join(&name).is_file());
            if !exists {
                return -1;
            }
        }

        let slot_idx = self
            .cinematics
            .iter()
            .position(Option::is_none)
            .or_else(|| {
                self.cinematics
                    .iter()
                    .position(|slot| slot.as_ref().is_some_and(|s| s.status == FMV_EOF))
            });
        let Some(idx) = slot_idx else {
            return -1;
        };
        self.cinematics[idx] = Some(UiCinematicSlot {
            name,
            x,
            y,
            w,
            h,
            flags,
            status: FMV_PLAY,
            drawn_frames: 0,
        });
        i32::try_from(idx + 1).unwrap_or(-1)
    }

    fn cin_stop(&mut self, handle: i32) -> i32 {
        if let Some(idx) = handle.checked_sub(1).and_then(|v| usize::try_from(v).ok())
            && let Some(Some(slot)) = self.cinematics.get_mut(idx)
        {
            slot.status = FMV_EOF;
        }
        FMV_EOF
    }

    fn cin_run(&self, handle: i32) -> i32 {
        self.cinematic(handle).map_or(FMV_EOF, |slot| slot.status)
    }

    fn cin_draw(&mut self, handle: i32) {
        if let Some(idx) = handle.checked_sub(1).and_then(|v| usize::try_from(v).ok())
            && let Some(Some(slot)) = self.cinematics.get_mut(idx)
            && slot.status == FMV_PLAY
        {
            slot.drawn_frames = slot.drawn_frames.saturating_add(1);
        }
    }

    fn cin_set_extents(&mut self, handle: i32, x: i32, y: i32, w: i32, h: i32) {
        if let Some(idx) = handle.checked_sub(1).and_then(|v| usize::try_from(v).ok())
            && let Some(Some(slot)) = self.cinematics.get_mut(idx)
        {
            slot.x = x;
            slot.y = y;
            slot.w = w;
            slot.h = h;
        }
    }

    fn pc_read_token(
        &mut self,
        handle: i32,
        token_ptr: i32,
        image: &mut [u8],
        mask: u32,
        paks: Option<&PakSet>,
    ) -> i32 {
        let Some(token) = self.precompiler.read_token(handle, paks) else {
            return 0;
        };
        if token_ptr != 0 {
            let base = masked(token_ptr, mask);
            if let Some(dst) = image.get_mut(base..base.saturating_add(PC_TOKEN_STRUCT_SIZE)) {
                token.write_to_bytes(dst);
            }
        }
        1
    }

    fn pc_source_file_and_line(
        &self,
        handle: i32,
        file_ptr: i32,
        line_ptr: i32,
        image: &mut [u8],
        mask: u32,
    ) -> i32 {
        let Some((filename, line)) = self.precompiler.source_file_and_line(handle) else {
            return 0;
        };
        // `code/ui/ui_shared.c` passes `char filename[128]`.
        write_str(image, file_ptr, mask, 128, filename);
        write_i32(image, line_ptr, mask, line);
        1
    }

    #[expect(
        clippy::too_many_lines,
        reason = "central UI trap dispatcher mirrors CL_UISystemCalls"
    )]
    fn syscall(
        &mut self,
        parms: &mut [i32; 16],
        image: &mut [u8],
        mask: u32,
        paks: Option<&PakSet>,
    ) -> i32 {
        let num = parms[0];
        match num {
            0 | 1 => {
                self.prints.push(read_cstr(image, parms[1], mask));
                0
            }
            2 => self.time_ms,
            21 => {
                self.entity_model = None;
                self.pending_scene_entities.clear();
                self.pending_scene_lights.clear();
                0
            }
            22 => {
                if let Some(ent) = read_ui_ref_entity(image, parms[1], mask) {
                    self.entity_model = Some(ent.h_model);
                    self.pending_scene_entities.push(ent);
                }
                0
            }
            // UI_R_ADDPOLYTOSCENE (23)
            23 => {
                self.add_poly_to_scene(parms, image, mask);
                0
            }
            // UI_R_ADDLIGHTTOSCENE (24)
            24 => {
                self.add_light_to_scene(parms, image, mask);
                0
            }
            28 | 71 | 72 | 87 | 88 => 0,
            // UI_FS_GETFILELIST (17): list files in `dir` matching `extension` into NUL-separated
            // `listbuf`, or `$modlist` pairs (`dir\0description\0`) matching `FS_GetModList`.
            17 => {
                let dir = read_cstr(image, parms[1], mask);
                let ext = read_cstr(image, parms[2], mask);
                let listbuf = parms[3];
                let bufsize = usize::try_from(parms[4].max(0)).unwrap_or(0);
                if listbuf == 0 || bufsize == 0 {
                    return 0;
                }
                let Some(set) = paks else {
                    return 0;
                };
                if dir.eq_ignore_ascii_case("$modlist") {
                    return write_ui_mod_list(image, listbuf, bufsize, mask, set);
                }
                let entries = collect_ui_file_list(set, &dir, &ext);
                let mut written = 0_usize;
                let mut count = 0_i32;
                let base = masked(listbuf, mask);
                for name in entries {
                    let bytes = name.as_bytes();
                    let needed = bytes.len().saturating_add(1);
                    if written.saturating_add(needed) > bufsize {
                        break;
                    }
                    if let Some(dst) = image.get_mut(base + written..base + written + bytes.len()) {
                        dst.copy_from_slice(bytes);
                    } else {
                        break;
                    }
                    if let Some(nul) = image.get_mut(base + written + bytes.len()) {
                        *nul = 0;
                    } else {
                        break;
                    }
                    written += needed;
                    count = count.saturating_add(1);
                }
                count
            }
            // UI_LAN_GETPINGQUEUECOUNT
            46 => self.server_browser.get_ping_queue_count(),
            // UI_LAN_CLEARPING
            47 => {
                self.server_browser.clear_ping(parms[1]);
                0
            }
            // UI_LAN_GETPING
            48 => {
                let max_ping = self.max_ping_ms();
                let (addr_str, ping_time) =
                    self.server_browser
                        .get_ping(parms[1], self.time_ms, max_ping);
                write_str(image, parms[2], mask, parms[3], &addr_str);
                write_i32(image, parms[4], mask, ping_time);
                0
            }
            // UI_LAN_GETPINGINFO
            49 => {
                let info = self.server_browser.get_ping_info(parms[1]);
                write_str(image, parms[2], mask, parms[3], &info);
                0
            }
            // UI_LAN_GETSERVERCOUNT
            65 => self.server_browser.get_server_count(parms[1]),
            // UI_LAN_GETSERVERADDRESSSTRING
            66 => {
                let addr = self
                    .server_browser
                    .get_server_address_string(parms[1], parms[2]);
                write_str(image, parms[3], mask, parms[4], &addr);
                0
            }
            // UI_LAN_GETSERVERINFO
            67 => {
                let info = self.server_browser.get_server_info(parms[1], parms[2]);
                write_str(image, parms[3], mask, parms[4], &info);
                0
            }
            // UI_LAN_MARKSERVERVISIBLE
            68 => {
                self.server_browser.mark_server_visible(
                    parms[1],
                    parms[2],
                    ServerVisibility::from_qbool(parms[3]),
                );
                0
            }
            // UI_LAN_UPDATEVISIBLEPINGS
            69 => {
                let max_ping = self.max_ping_ms();
                i32::from(self.server_browser.update_visible_pings(
                    parms[1],
                    self.time_ms,
                    max_ping,
                ))
            }
            // UI_LAN_RESETPINGS
            70 => {
                self.server_browser.reset_pings(parms[1]);
                0
            }
            // UI_LAN_ADDSERVER
            73 => {
                let name = read_cstr(image, parms[2], mask);
                let addr = read_cstr(image, parms[3], mask);
                self.server_browser.add_server(parms[1], &name, &addr)
            }
            // UI_LAN_REMOVESERVER
            74 => {
                let addr = read_cstr(image, parms[2], mask);
                self.server_browser.remove_server(parms[1], &addr);
                0
            }
            // UI_CIN_PLAYCINEMATIC (75)
            75 => self.cin_play(parms, image, mask, paks),
            // UI_CIN_STOPCINEMATIC (76)
            76 => self.cin_stop(parms[1]),
            // UI_CIN_RUNCINEMATIC (77)
            77 => self.cin_run(parms[1]),
            // UI_CIN_DRAWCINEMATIC (78)
            78 => {
                self.cin_draw(parms[1]);
                0
            }
            // UI_CIN_SETEXTENTS (79)
            79 => {
                self.cin_set_extents(parms[1], parms[2], parms[3], parms[4], parms[5]);
                0
            }
            // UI_R_REMAP_SHADER (80)
            80 => {
                let old_shader = read_cstr(image, parms[1], mask);
                let new_shader = read_cstr(image, parms[2], mask);
                let time_offset = read_cstr(image, parms[3], mask);
                if !old_shader.is_empty() && !new_shader.is_empty() {
                    self.pending_shader_remaps
                        .push((old_shader, new_shader, time_offset));
                }
                0
            }
            // UI_LAN_SERVERSTATUS
            82 => {
                let addr = (parms[1] != 0).then(|| read_cstr(image, parms[1], mask));
                let has_buf = parms[2] != 0 && parms[3] > 0;
                let mode = if has_buf {
                    StatusBufferMode::WriteStatus
                } else {
                    StatusBufferMode::ResetOnly
                };
                let (ready, status) =
                    self.server_browser
                        .server_status(addr.as_deref(), mode, self.time_ms);
                if has_buf {
                    write_str(image, parms[2], mask, parms[3], &status);
                }
                i32::from(ready)
            }
            // UI_LAN_GETSERVERPING
            83 => self.server_browser.get_server_ping(parms[1], parms[2]),
            // UI_LAN_SERVERISVISIBLE
            84 => i32::from(self.server_browser.server_is_visible(parms[1], parms[2])),
            // UI_LAN_COMPARESERVERS
            85 => self
                .server_browser
                .compare_servers(parms[1], parms[2], parms[3], parms[4], parms[5]),
            33 => {
                let key = parms[1];
                let text = key_to_string(key);
                write_str(image, parms[2], mask, parms[3], &text);
                0
            }
            // UI_KEY_GETBINDINGBUF (34)
            34 => {
                let binding = self.key_bindings.get(&parms[1]).map_or("", String::as_str);
                write_str(image, parms[2], mask, parms[3], binding);
                0
            }
            // UI_KEY_SETBINDING (35)
            35 => {
                let key = parms[1];
                let binding = read_cstr(image, parms[2], mask);
                if binding.is_empty() {
                    self.key_bindings.remove(&key);
                } else {
                    self.key_bindings.insert(key, binding.clone());
                }
                self.pending_key_binding_changes.push((key, binding));
                0
            }
            36 => i32::from(self.keys_down.contains(&parms[1])),
            39 => {
                self.keys_down.clear();
                0
            }
            3 => {
                let name = read_cstr(image, parms[1], mask);
                let value = read_cstr(image, parms[2], mask);
                self.set_cvar_with_origin(&name, value, CvarWriteOrigin::Vm);
                0
            }
            4 => {
                let key = read_cstr(image, parms[1], mask).to_ascii_lowercase();
                f32_bits(self.cvars.get(&key).map_or(0.0, |c| c.value))
            }
            5 => {
                let key = read_cstr(image, parms[1], mask).to_ascii_lowercase();
                let value = self
                    .cvars
                    .get(&key)
                    .map_or(String::new(), |c| c.string.clone());
                write_str(image, parms[2], mask, parms[3], &value);
                0
            }
            6 => {
                let name = read_cstr(image, parms[1], mask);
                let raw = bits_f32(parms[2]);
                let normalized = if raw == 0.0 { 0.0 } else { raw };
                self.set_cvar_with_origin(&name, normalized.to_string(), CvarWriteOrigin::Vm);
                0
            }
            7 => {
                let key = read_cstr(image, parms[1], mask).to_ascii_lowercase();
                if let Some(default) = self.cvar_defaults.get(&key).cloned() {
                    self.set_cvar_with_origin(&key, default, CvarWriteOrigin::Vm);
                } else {
                    self.cvars.remove(&key);
                }
                0
            }
            8 => {
                let key = read_cstr(image, parms[1], mask).to_ascii_lowercase();
                let value = read_cstr(image, parms[2], mask);
                self.cvar_defaults
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
                if !self.cvars.contains_key(&key) {
                    self.set_cvar_with_origin(&key, value, CvarWriteOrigin::Vm);
                }
                0
            }
            9 => {
                write_str(image, parms[2], mask, parms[3], "");
                0
            }
            10 => i32::try_from(self.argv.len()).unwrap_or(i32::MAX),
            11 => {
                let idx = usize::try_from(parms[1]).unwrap_or(usize::MAX);
                let value = self.argv.get(idx).map_or(&[][..], Vec::as_slice);
                let text = String::from_utf8_lossy(value);
                write_str(image, parms[2], mask, parms[3], &text);
                0
            }
            12 => {
                let text = read_cstr(image, parms[2], mask);
                let exec_when = parms[1];
                let trimmed = text.trim();
                // `ui_servers2.c` issues `trap_Cmd_ExecuteText(EXEC_NOW, "ping <addr>\n")`
                // and immediately queries `trap_LAN_GetPingQueueCount()` before returning
                // from `UI_REFRESH`. Handle `ping` synchronously so the slot is visible
                // on the very next QVM instruction.
                if exec_when == 0
                    && !trimmed.contains(';')
                    && let Some((cmd, rest)) = trimmed.split_once(char::is_whitespace)
                    && cmd.eq_ignore_ascii_case("ping")
                {
                    let _ = self
                        .server_browser
                        .queue_ping_command(rest.trim(), self.time_ms);
                } else {
                    self.commands.push(text);
                }
                0
            }
            13 => {
                let name = read_cstr(image, parms[1], mask);
                let Some(data) = paks.and_then(|set| set.read_file(&name).ok().flatten()) else {
                    write_i32(image, parms[2], mask, 0);
                    return 0;
                };
                let handle = self.next_file_handle;
                self.next_file_handle = self.next_file_handle.saturating_add(1);
                let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
                self.files.insert(handle, (data, 0));
                write_i32(image, parms[2], mask, handle);
                len
            }
            14 => {
                let handle = parms[3];
                let cap = usize::try_from(parms[2].max(0)).unwrap_or(0);
                if let Some((data, pos)) = self.files.get_mut(&handle) {
                    let n = cap.min(data.len().saturating_sub(*pos));
                    if let Some(chunk) = data.get(*pos..*pos + n) {
                        write_bytes(image, parms[1], mask, chunk);
                    }
                    *pos += n;
                    i32::try_from(n).unwrap_or(0)
                } else {
                    0
                }
            }
            15 => parms[2].max(0),
            16 => {
                self.files.remove(&parms[1]);
                0
            }
            // UI_R_REGISTERMODEL (18): deduplicate by normalized path and return the exact
            // 1-based index into `self.models` so `UI_R_REGISTERSKIN` never shifts handles.
            18 => {
                let name = read_cstr(image, parms[1], mask);
                if name.is_empty() {
                    return 0;
                }
                let key = normalize_sound_key(&name);
                if let Some(pos) = self
                    .models
                    .iter()
                    .position(|existing| normalize_sound_key(existing) == key)
                {
                    return i32::try_from(pos.saturating_add(1)).unwrap_or(i32::MAX);
                }
                let md3_data = if let Some(set) = paks {
                    let Some(bytes) = set.read_file(&name).ok().flatten() else {
                        return 0;
                    };
                    UiMd3Data::parse(&bytes)
                } else {
                    None
                };
                self.models.push(name);
                if self.model_md3_cache.len() + 1 < self.models.len() {
                    self.model_md3_cache
                        .resize(self.models.len().saturating_sub(1), None);
                }
                self.model_md3_cache.push(md3_data);
                i32::try_from(self.models.len()).unwrap_or(i32::MAX)
            }
            // UI_R_REGISTERSKIN (19): deduplicate by normalized path into `self.skins`
            // (separate 1-based handle namespace from `self.models`).
            19 => {
                let name = read_cstr(image, parms[1], mask);
                if name.is_empty() {
                    return 0;
                }
                let key = normalize_sound_key(&name);
                if let Some(pos) = self
                    .skins
                    .iter()
                    .position(|existing| normalize_sound_key(existing) == key)
                {
                    return i32::try_from(pos.saturating_add(1)).unwrap_or(i32::MAX);
                }
                if let Some(set) = paks
                    && !set.contains_file(&name)
                {
                    return 0;
                }
                self.skins.push(name);
                i32::try_from(self.skins.len()).unwrap_or(i32::MAX)
            }
            20 => {
                let name = read_cstr(image, parms[1], mask);
                self.shaders.push(name);
                let h = self.next_shader;
                self.next_shader = self.next_shader.saturating_add(1);
                h
            }
            25 => {
                self.render_scenes += 1;
                if let Some(refdef) = read_ui_ref_def(image, parms[1], mask) {
                    self.scene_cmds.push(UiRenderSceneCmd {
                        refdef,
                        entities: self.pending_scene_entities.clone(),
                        lights: self.pending_scene_lights.clone(),
                        draw_order_index: self.draws.len(),
                    });
                }
                0
            }
            26 => {
                if parms[1] != 0 {
                    let base = masked(parms[1], mask);
                    if let Some(c) = image.get(base..base + 16) {
                        let mut color = [0.0_f32; 4];
                        for (i, slot) in color.iter_mut().enumerate() {
                            *slot = bits_f32(i32::from_ne_bytes([
                                c[i * 4],
                                c[i * 4 + 1],
                                c[i * 4 + 2],
                                c[i * 4 + 3],
                            ]));
                        }
                        self.color = Some(color);
                    }
                } else {
                    self.color = None;
                }
                0
            }
            27 => {
                self.draws.push(DrawCall {
                    x: bits_f32(parms[1]),
                    y: bits_f32(parms[2]),
                    w: bits_f32(parms[3]),
                    h: bits_f32(parms[4]),
                    s0: bits_f32(parms[5]),
                    t0: bits_f32(parms[6]),
                    s1: bits_f32(parms[7]),
                    t1: bits_f32(parms[8]),
                    shader: parms[9],
                    color: self.color.unwrap_or([1.0; 4]),
                });
                0
            }
            // UI_CM_LERPTAG (29): interpolate an MD3 attachment tag for UI player models.
            29 => {
                let tag_name = read_cstr(image, parms[6], mask);
                let frac = bits_f32(parms[5]);
                if let Some((origin, axis)) = self
                    .ensure_model_md3(parms[2], paks)
                    .and_then(|md3| md3.lerp_tag(parms[3], parms[4], frac, &tag_name))
                {
                    write_orientation(image, parms[1], mask, origin, axis);
                    1
                } else {
                    write_orientation(image, parms[1], mask, [0.0; 3], IDENTITY_AXIS);
                    0
                }
            }
            31 => {
                if parms[1] == 0 {
                    return 0;
                }
                let name = read_cstr(image, parms[1], mask);
                self.register_sound(name)
            }
            32 => {
                let sfx = parms[1];
                let channel = parms[2];
                self.sounds_played.push((sfx, channel));
                if let Some(path) = self.sound_name(sfx).map(str::to_owned) {
                    self.pending_local_sounds.push((path, channel));
                }
                0
            }
            37 => self.overstrike,
            38 => {
                self.overstrike = parms[1];
                0
            }
            40 => self.catcher,
            41 => {
                self.catcher = parms[1];
                0
            }
            // UI_GETCLIPBOARDDATA (42)
            42 => {
                let cap = usize::try_from(parms[2].max(0)).unwrap_or(0);
                if cap > 0 {
                    let sanitized = sanitize_clipboard_text(&self.clipboard, cap - 1);
                    write_str(image, parms[1], mask, parms[2], &sanitized);
                }
                0
            }
            43 => {
                write_glconfig(image, parms[1], mask, &self.gl_config);
                0
            }
            // UI_GETCLIENTSTATE
            44 => {
                write_client_state(image, parms[1], mask, &self.client_state);
                0
            }
            // UI_GETCONFIGSTRING
            45 => {
                let index = parms[1];
                let buf_ptr = parms[2];
                let buf_size = parms[3];
                let max_cs = i32::try_from(MAX_CONFIGSTRINGS).unwrap_or(1_024);
                if index < 0 || index >= max_cs {
                    return 0;
                }
                if let Some(value) = self.configstrings.get(&index).filter(|v| !v.is_empty()) {
                    write_str(image, buf_ptr, mask, buf_size, value);
                    1
                } else {
                    if buf_size > 0 {
                        write_str(image, buf_ptr, mask, buf_size, "");
                    }
                    0
                }
            }
            50 => {
                let key = read_cstr(image, parms[2], mask).to_ascii_lowercase();
                let init = read_cstr(image, parms[3], mask);
                self.cvar_defaults
                    .entry(key.clone())
                    .or_insert_with(|| init.clone());
                if !self.cvars.contains_key(&key) {
                    self.set_cvar_with_origin(&key, init, CvarWriteOrigin::Vm);
                }
                let handle =
                    if let Some((h, _)) = self.cvar_handles.iter().find(|(_, n)| **n == key) {
                        *h
                    } else {
                        let h = self.next_cvar_handle;
                        self.next_cvar_handle = self.next_cvar_handle.saturating_add(1);
                        self.cvar_handles.insert(h, key.clone());
                        h
                    };
                if parms[1] != 0
                    && let Some(value) = self.cvars.get(&key)
                {
                    Self::write_vmcvar(image, parms[1], mask, handle, value);
                }
                0
            }
            51 => {
                if parms[1] == 0 {
                    return 0;
                }
                let base = masked(parms[1], mask);
                if base + 4 <= image.len() {
                    let handle = i32::from_ne_bytes([
                        image[base],
                        image[base + 1],
                        image[base + 2],
                        image[base + 3],
                    ]);
                    if let Some(name) = self.cvar_handles.get(&handle)
                        && let Some(value) = self.cvars.get(name)
                    {
                        Self::write_vmcvar(image, parms[1], mask, handle, value);
                    }
                }
                0
            }
            // UI_MEMORY_REMAINING (52)
            52 => DEFAULT_UI_MEMORY_REMAINING,
            53 => {
                let key = self.cdkey.clone();
                write_str(image, parms[1], mask, parms[2], &key);
                0
            }
            54 => {
                self.cdkey = read_cstr(image, parms[1], mask);
                0
            }
            55 => {
                let name = read_cstr(image, parms[1], mask);
                self.fonts.push(name);
                0
            }
            // UI_R_MODELBOUNDS (56): return frame-0 MD3 bounding box `(mins, maxs)`.
            56 => {
                let (mins, maxs) = self
                    .ensure_model_md3(parms[1], paks)
                    .map_or(([0.0; 3], [0.0; 3]), UiMd3Data::model_bounds);
                write_vec3(image, parms[2], mask, mins);
                write_vec3(image, parms[3], mask, maxs);
                0
            }
            // UI_PC_ADD_GLOBAL_DEFINE (57)
            57 => {
                let def = read_cstr(image, parms[1], mask);
                i32::from(self.precompiler.add_global_define(&def))
            }
            // UI_PC_LOAD_SOURCE (58)
            58 => {
                let filename = read_cstr(image, parms[1], mask);
                self.precompiler.load_source(&filename, paks)
            }
            // UI_PC_FREE_SOURCE (59)
            59 => i32::from(self.precompiler.free_source(parms[1])),
            // UI_PC_READ_TOKEN (60)
            60 => self.pc_read_token(parms[1], parms[2], image, mask, paks),
            // UI_PC_SOURCE_FILE_AND_LINE (61)
            61 => self.pc_source_file_and_line(parms[1], parms[2], parms[3], image, mask),
            62 => {
                self.pending_background_tracks
                    .push(UiBackgroundTrackEvent::Stop);
                0
            }
            63 => {
                let intro = read_cstr(image, parms[1], mask);
                let loop_track = read_cstr(image, parms[2], mask);
                self.pending_background_tracks
                    .push(UiBackgroundTrackEvent::Start { intro, loop_track });
                0
            }
            // UI_REAL_TIME (64)
            64 => {
                let now_secs = current_unix_secs();
                if parms[1] != 0 {
                    let qtime = qtime_from_unix_secs(now_secs);
                    write_qtime(image, parms[1], mask, &qtime);
                }
                unix_secs_to_qvm_i32(now_secs)
            }
            81 => {
                let key = read_cstr(image, parms[1], mask);
                let checksum = (parms[2] != 0).then(|| read_cstr(image, parms[2], mask));
                i32::from(valid_cdkey(&key, checksum.as_deref()))
            }
            86 => {
                let handle = parms[1];
                let offset = parms[2];
                let origin = parms[3];
                if let Some((data, pos)) = self.files.get_mut(&handle) {
                    let computed = match origin {
                        0 => offset,
                        1 => i32::try_from(*pos).unwrap_or(0) + offset,
                        _ => i32::try_from(data.len()).unwrap_or(0) + offset,
                    };
                    *pos = usize::try_from(computed.max(0))
                        .unwrap_or(0)
                        .min(data.len());
                }
                0
            }
            100 => {
                let base = masked(parms[1], mask);
                let value = u8::try_from(parms[2] & 0xff).unwrap_or(0);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if let Some(slice) = image.get_mut(base..base.saturating_add(len)) {
                    slice.fill(value);
                }
                0
            }
            101 => {
                let dst = masked(parms[1], mask);
                let src = masked(parms[2], mask);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if let (Some(copy), Some(dest)) = (
                    image.get(src..src.saturating_add(len)).map(<[u8]>::to_vec),
                    image.get_mut(dst..dst.saturating_add(len)),
                ) {
                    dest.copy_from_slice(&copy);
                }
                0
            }
            102 => {
                let dst = masked(parms[1], mask);
                let src = masked(parms[2], mask);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if dst.saturating_add(len) <= image.len() {
                    for i in 0..len {
                        let byte = image.get(src.saturating_add(i)).copied().unwrap_or(0);
                        image[dst + i] = byte;
                        if byte == 0 {
                            for slot in image.iter_mut().skip(dst + i + 1).take(len - i - 1) {
                                *slot = 0;
                            }
                            break;
                        }
                    }
                }
                parms[1]
            }
            103 => f32_bits(bits_f32(parms[1]).sin()),
            104 => f32_bits(bits_f32(parms[1]).cos()),
            105 => f32_bits(bits_f32(parms[1]).atan2(bits_f32(parms[2]))),
            106 => f32_bits(bits_f32(parms[1]).sqrt()),
            107 => f32_bits(bits_f32(parms[1]).floor()),
            108 => f32_bits(bits_f32(parms[1]).ceil()),
            other => {
                self.unhandled.push(other);
                0
            }
        }
    }
}

#[derive(Debug)]
enum UiPakSource<'a> {
    Borrowed(&'a PakSet),
    Shared(Arc<PakSet>),
}

impl UiPakSource<'_> {
    fn as_pak_set(&self) -> &PakSet {
        match self {
            Self::Borrowed(paks) => paks,
            Self::Shared(paks) => paks.as_ref(),
        }
    }
}

/// Owns the UI QVM interpreter plus syscall host state.
#[derive(Debug)]
pub struct UiVmRuntime<'a> {
    pub vm: Vm,
    pub host: UiVmHost,
    paks: UiPakSource<'a>,
}

impl UiVmRuntime<'static> {
    /// Load and prepare a UI QVM (`vm/ui.qvm`) backed by a shared [`Arc<PakSet>`]
    /// that can be hot-swapped after downloading new `.pk3` archives.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] if the QVM header/bytecode is invalid.
    pub fn with_shared_paks(qvm: &[u8], paks: Arc<PakSet>) -> Result<Self, VmError> {
        let vm = Vm::from_qvm(qvm)?;
        Ok(Self {
            vm,
            host: UiVmHost::new(),
            paks: UiPakSource::Shared(paks),
        })
    }

    /// Replace the shared [`Arc<PakSet>`] backing this UI runtime (for example
    /// after auto-downloading new `.pk3` archives).
    pub fn set_shared_paks(&mut self, paks: Arc<PakSet>) {
        self.paks = UiPakSource::Shared(paks);
    }
}

impl<'a> UiVmRuntime<'a> {
    /// Load and prepare a UI QVM (`vm/ui.qvm`) with its asset archive set.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] if the QVM header/bytecode is invalid.
    pub fn new(qvm: &[u8], paks: &'a PakSet) -> Result<Self, VmError> {
        let vm = Vm::from_qvm(qvm)?;
        Ok(Self {
            vm,
            host: UiVmHost::new(),
            paks: UiPakSource::Borrowed(paks),
        })
    }

    /// Borrow the asset archive set used by the UI host.
    #[must_use]
    pub fn paks(&self) -> &PakSet {
        self.paks.as_pak_set()
    }

    /// Call `vmMain(command, args...)` with 12 argument words.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn call(&mut self, command: i32, args: &[i32; 12]) -> Result<i32, VmError> {
        let mask = self.vm.data_mask;
        let Self { vm, host, paks } = self;
        let pak_ref = paks.as_pak_set();
        vm.call_mem(command, args, |parms, image| {
            host.syscall(parms, image, mask, Some(pak_ref))
        })
    }

    /// `UI_GETAPIVERSION`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn api_version(&mut self) -> Result<i32, VmError> {
        self.call(0, &[0; 12])
    }

    /// `UI_INIT` (`active` matches `clc.state >= CA_AUTHORIZING && < CA_ACTIVE`).
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn init(&mut self, active: i32) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = active;
        self.call(1, &args)
    }

    /// `UI_REFRESH`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn refresh(&mut self, realtime: i32) -> Result<i32, VmError> {
        self.host.clear_frame_draws();
        let mut args = [0_i32; 12];
        args[0] = realtime;
        self.call(5, &args)
    }

    /// Update the millisecond clock returned by `UI_MILLISECONDS`.
    pub fn set_time_ms(&mut self, time_ms: i32) {
        self.host.time_ms = time_ms;
    }

    /// Replace the OpenGL configuration exposed via `UI_GETGLCONFIG`.
    pub fn set_gl_config(&mut self, gl_config: UiGlConfig) {
        self.host.gl_config = gl_config;
    }

    /// Borrow the OpenGL configuration exposed via `UI_GETGLCONFIG`.
    #[must_use]
    pub const fn gl_config(&self) -> &UiGlConfig {
        &self.host.gl_config
    }

    /// Update the GL config dimensions used by `UI_GETGLCONFIG`.
    pub fn set_vid_size(&mut self, width: i32, height: i32) {
        self.host.gl_config.vid_width = width;
        self.host.gl_config.vid_height = height;
        self.host.gl_config.window_aspect = aspect_ratio(width, height);
    }

    /// Update the GL config fullscreen state (`0` = windowed, nonzero = fullscreen) used by
    /// `UI_GetGlconfig`.
    pub fn set_fullscreen_flag(&mut self, is_fullscreen: i32) {
        self.host.gl_config.is_fullscreen = is_fullscreen != 0;
    }

    /// `UI_IS_FULLSCREEN` (nonzero when the active menu is fullscreen).
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn is_fullscreen(&mut self) -> Result<i32, VmError> {
        self.call(6, &[0; 12])
    }

    /// `UI_SET_ACTIVE_MENU`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn set_active_menu(&mut self, menu: i32) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = menu;
        self.call(7, &args)
    }

    /// `UI_CONSOLE_COMMAND` (export 8) — dispatch a tokenized console command
    /// (such as `["ui_cinematics", "0"]`) to `vm/ui.qvm`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn console_command(&mut self, realtime: i32, tokens: &[&str]) -> Result<bool, VmError> {
        self.host.argv = tokens.iter().map(|tok| tok.as_bytes().to_vec()).collect();
        self.host.time_ms = realtime;
        let mut args = [0_i32; 12];
        args[0] = realtime;
        let result = self.call(8, &args);
        self.host.argv.clear();
        result.map(|handled| handled != 0)
    }

    /// `UI_KEY_EVENT`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn key_event(&mut self, key: i32, down: i32) -> Result<i32, VmError> {
        if down != 0 {
            self.host.keys_down.insert(key);
        } else {
            self.host.keys_down.remove(&key);
        }
        let mut args = [0_i32; 12];
        args[0] = key;
        args[1] = down;
        self.call(3, &args)
    }

    /// `UI_MOUSE_EVENT`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn mouse_event(&mut self, dx: i32, dy: i32) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = dx;
        args[1] = dy;
        self.call(4, &args)
    }

    /// `UI_DRAW_CONNECT_SCREEN` (export 9).
    ///
    /// When `overlay` is `false`, `vm/ui.qvm` draws the full Q3A connecting screen
    /// (`menuback` background, optional `CS_SERVERINFO` map title, `Connecting to ...`,
    /// handshake status or active download progress, server message, and MOTD).
    /// When `overlay` is `true`, the background is skipped so the text overlays the
    /// cgame loading screen (`CA_LOADING` / `CA_PRIMED`).
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors authentic ioquake3 UI_DrawConnectScreen(qboolean overlay)"
    )]
    pub fn draw_connect_screen(&mut self, overlay: bool) -> Result<i32, VmError> {
        self.host.clear_frame_draws();
        let mut args = [0_i32; 12];
        args[0] = i32::from(overlay);
        self.call(9, &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdkey_validation_matches_q3_rules() {
        assert!(valid_cdkey("2222222222222222", None));
        assert!(valid_cdkey("abcdghjlprst2222", None));
        assert!(!valid_cdkey("short", None));
        assert!(!valid_cdkey("zzzzzzzzzzzzzzzz", None));
        assert!(valid_cdkey("2222222222222222", Some("20")));
        assert!(!valid_cdkey("2222222222222222", Some("00")));
        assert!(!valid_cdkey("2222222222222222", Some("2")));
    }

    #[test]
    fn key_names_cover_letters_and_named_keys() {
        assert_eq!(key_to_string(27), "ESCAPE");
        assert_eq!(key_to_string(133), "DOWNARROW");
        assert_eq!(key_to_string(145), "F1");
        assert_eq!(key_to_string(178), "MOUSE1");
        assert_eq!(key_to_string(i32::from(b'a')), "A");
    }

    #[test]
    fn host_registers_shader_and_maps_handles() {
        let host = UiVmHost {
            shaders: vec!["white".to_string(), "menuback".to_string()],
            ..UiVmHost::default()
        };
        assert_eq!(host.shader_name(1), Some("white"));
        assert_eq!(host.shader_name(2), Some("menuback"));
        assert_eq!(host.shader_name(0), None);
        assert_eq!(host.shader_name(3), None);
    }

    #[test]
    fn host_sound_syscalls_deduplicate_and_queue_local_and_bg_sounds() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 256];
        let mask = 0xff_u32;

        write_str(&mut image, 16, mask, 64, "sound/misc/menu1.wav");
        write_str(&mut image, 80, mask, 64, "SOUND\\MISC\\MENU1.WAV");
        write_str(&mut image, 144, mask, 64, "sound/misc/menu2.wav");
        write_str(&mut image, 200, mask, 32, "");

        let mut parms = [0_i32; 16];
        // Null and empty paths return 0 (unregistered).
        parms[0] = 31;
        parms[1] = 0;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[1] = 200;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);

        // Register menu1.wav -> handle 1, case/slash duplicate -> still handle 1.
        parms[1] = 16;
        let h1 = host.syscall(&mut parms, &mut image, mask, None);
        assert_eq!(h1, 1);
        parms[1] = 80;
        let h1_dup = host.syscall(&mut parms, &mut image, mask, None);
        assert_eq!(h1_dup, 1);
        assert_eq!(host.sounds.len(), 1);

        // Register menu2.wav -> handle 2.
        parms[1] = 144;
        let h2 = host.syscall(&mut parms, &mut image, mask, None);
        assert_eq!(h2, 2);
        assert_eq!(host.sound_name(0), None);
        assert_eq!(host.sound_name(-1), None);
        assert_eq!(host.sound_name(1), Some("sound/misc/menu1.wav"));
        assert_eq!(host.sound_name(2), Some("sound/misc/menu2.wav"));
        assert_eq!(host.sound_name(3), None);

        // UI_S_STARTLOCALSOUND queues valid handles and ignores 0 / -1 / invalid.
        parms[0] = 32;
        parms[1] = 0;
        parms[2] = 6;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[1] = -1;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[1] = 99;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[1] = h1;
        parms[2] = 6;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[1] = h2;
        parms[2] = 7;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);

        assert_eq!(
            host.take_pending_local_sounds(),
            vec![
                ("sound/misc/menu1.wav".to_string(), 6),
                ("sound/misc/menu2.wav".to_string(), 7),
            ]
        );
        assert_eq!(host.take_pending_local_sounds(), Vec::new());

        // UI_S_STARTBACKGROUNDTRACK (63) and UI_S_STOPBACKGROUNDTRACK (62).
        write_str(&mut image, 16, mask, 64, "music/sonic1.wav");
        write_str(&mut image, 80, mask, 64, "music/sonic2.wav");
        parms[0] = 63;
        parms[1] = 16;
        parms[2] = 80;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        parms[0] = 62;
        parms[1] = 0;
        parms[2] = 0;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(
            host.take_pending_background_tracks(),
            vec![
                UiBackgroundTrackEvent::Start {
                    intro: "music/sonic1.wav".to_string(),
                    loop_track: "music/sonic2.wav".to_string(),
                },
                UiBackgroundTrackEvent::Stop,
            ]
        );
        assert_eq!(host.take_pending_background_tracks(), Vec::new());
    }

    #[test]
    fn real_ui_qvm_registers_menu_sounds_and_emits_local_sounds_on_navigation() {
        use std::path::Path;

        use ioq3_qcommon::pak::DEFAULT_BASEDIR;

        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real ui.qvm sound test: assets directory missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let pak8_path = basedir.join("pak8.pk3");
        let qvm = if pak8_path.is_file() {
            PakSet::read_file_from_pk3(&pak8_path, "vm/ui.qvm")
                .expect("read stock vm/ui.qvm")
                .expect("stock vm/ui.qvm missing in pak8.pk3")
        } else {
            paks.read_file("vm/ui.qvm")
                .expect("read vm/ui.qvm")
                .expect("vm/ui.qvm missing")
        };

        let mut runtime = UiVmRuntime::new(&qvm, &paks).expect("load vm/ui.qvm");
        runtime.set_vid_size(1280, 720);
        assert_eq!(runtime.init(0), Ok(0));

        // Menu_Cache in ui_qmenu.c registers menu1..menu4 + weapons/change.wav.
        for expected in [
            "sound/misc/menu1.wav",
            "sound/misc/menu2.wav",
            "sound/misc/menu3.wav",
            "sound/misc/menu4.wav",
            "sound/weapons/change.wav",
        ] {
            assert!(
                runtime
                    .host
                    .sounds
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(expected)),
                "expected ui.qvm init to register {expected}, got {:?}",
                runtime.host.sounds
            );
        }

        // Opening main menu + first refresh emits menu_in_sound (menu1.wav, CHAN_LOCAL_SOUND=6).
        assert_eq!(runtime.set_active_menu(1), Ok(0));
        assert_eq!(runtime.refresh(1000), Ok(0));
        let enter_sounds = runtime.host.take_pending_local_sounds();
        assert!(
            enter_sounds
                .iter()
                .any(|(path, ch)| path.eq_ignore_ascii_case("sound/misc/menu1.wav") && *ch == 6),
            "opening main menu should emit menu1.wav on CHAN_LOCAL_SOUND, got {enter_sounds:?}"
        );
        assert_eq!(runtime.host.take_pending_local_sounds(), Vec::new());

        // Down arrow moves menu cursor -> menu_move_sound (menu2.wav, CHAN_LOCAL_SOUND=6).
        assert_eq!(runtime.key_event(133, 1), Ok(0));
        assert_eq!(runtime.key_event(133, 0), Ok(0));
        let move_sounds = runtime.host.take_pending_local_sounds();
        assert!(
            move_sounds
                .iter()
                .any(|(path, ch)| path.eq_ignore_ascii_case("sound/misc/menu2.wav") && *ch == 6),
            "DOWNARROW should emit menu2.wav on CHAN_LOCAL_SOUND, got {move_sounds:?}"
        );

        // Enter activates a submenu -> refresh emits menu_in_sound (menu1.wav).
        assert_eq!(runtime.key_event(13, 1), Ok(0));
        assert_eq!(runtime.key_event(13, 0), Ok(0));
        assert_eq!(runtime.refresh(1032), Ok(0));
        let submenu_sounds = runtime.host.take_pending_local_sounds();
        assert!(
            submenu_sounds
                .iter()
                .any(|(path, ch)| path.eq_ignore_ascii_case("sound/misc/menu1.wav") && *ch == 6),
            "entering submenu should emit menu1.wav on CHAN_LOCAL_SOUND, got {submenu_sounds:?}"
        );

        // Escape pops submenu -> emits menu_out_sound (menu3.wav, CHAN_LOCAL_SOUND=6).
        assert_eq!(runtime.key_event(27, 1), Ok(0));
        assert_eq!(runtime.key_event(27, 0), Ok(0));
        let back_sounds = runtime.host.take_pending_local_sounds();
        assert!(
            back_sounds
                .iter()
                .any(|(path, ch)| path.eq_ignore_ascii_case("sound/misc/menu3.wav") && *ch == 6),
            "ESCAPE from submenu should emit menu3.wav on CHAN_LOCAL_SOUND, got {back_sounds:?}"
        );
    }

    fn write_test_cstr(image: &mut [u8], addr: usize, text: &str) -> i32 {
        let bytes = text.as_bytes();
        image[addr..addr + bytes.len()].copy_from_slice(bytes);
        image[addr + bytes.len()] = 0;
        i32::try_from(addr).unwrap_or(0)
    }

    fn call_sys(host: &mut UiVmHost, image: &mut [u8], mask: u32, args: &[i32]) -> i32 {
        let mut parms = [0_i32; 16];
        for (dst, &src) in parms.iter_mut().zip(args.iter()) {
            *dst = src;
        }
        host.syscall(&mut parms, image, mask, None)
    }

    #[test]
    fn ui_lan_global_servers_and_ping_syscall_round_trip() {
        use std::net::SocketAddr;

        use crate::server_browser::{AS_GLOBAL, AS_LOCAL, info_value_for_key};
        use ioq3_qcommon::master::{MasterProtocol, encode_getservers_response};
        use ioq3_qcommon::net::{NetAdr, NetAdrType};

        let mut host = UiVmHost::new();
        host.time_ms = 2000;
        let mut image = vec![0_u8; 4096];
        let mask = 0xfff_u32;

        host.server_browser.begin_global_scan();
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[65, AS_GLOBAL]),
            -1,
            "UI_LAN_GETSERVERCOUNT returns -1 while awaiting master"
        );

        let make_adr = |port: u16| NetAdr {
            kind: NetAdrType::Ip,
            ip: [127, 0, 0, 1],
            port: port.to_be(),
            ..NetAdr::default()
        };
        let master_pkt = encode_getservers_response(
            &[make_adr(27960), make_adr(27961)],
            MasterProtocol::LegacyIpv4,
        );
        assert_eq!(
            host.server_browser
                .ingest_getservers_response(&master_pkt)
                .ok(),
            Some(2),
            "master response parsed 2 servers"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[65, AS_GLOBAL]),
            2,
            "UI_LAN_GETSERVERCOUNT returns 2 after master reply"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[66, AS_GLOBAL, 0, 256, 64]);
        assert_eq!(
            read_cstr(&image, 256, mask),
            "127.0.0.1:27960",
            "UI_LAN_GETSERVERADDRESSSTRING writes ip:port"
        );

        // EXEC_NOW ping must synchronously populate the ping queue inside UI_REFRESH.
        let cmd_ptr = write_test_cstr(&mut image, 64, "ping 127.0.0.1:27960\n");
        let _ = call_sys(&mut host, &mut image, mask, &[12, 0, cmd_ptr]);
        assert!(
            host.commands.is_empty(),
            "EXEC_NOW ping is handled inline and not duplicated in commands"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[46]),
            1,
            "UI_LAN_GETPINGQUEUECOUNT immediately reports 1 after EXEC_NOW ping"
        );

        let info_pkt = b"\xff\xff\xff\xffinfoResponse\n\\challenge\\q3p0001\\protocol\\68\\hostname\\Arena One\\mapname\\q3dm17\\clients\\5\\sv_maxclients\\16\\gametype\\0\\pure\\1";
        let from: SocketAddr = "127.0.0.1:27960"
            .parse()
            .unwrap_or_else(|e| panic!("valid addr: {e}"));
        assert!(
            host.server_browser
                .ingest_info_response(from, info_pkt, 2025),
            "infoResponse matched queued ping"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[48, 0, 512, 64, 600]);
        let ping_ms = i32::from_ne_bytes([image[600], image[601], image[602], image[603]]);
        assert_eq!(
            (read_cstr(&image, 512, mask), ping_ms),
            ("127.0.0.1:27960".to_owned(), 25),
            "UI_LAN_GETPING writes matching address and 25ms RTT"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[49, 0, 1024, 512]);
        let ping_info = read_cstr(&image, 1024, mask);
        assert_eq!(
            (
                info_value_for_key(&ping_info, "hostname"),
                info_value_for_key(&ping_info, "nettype"),
            ),
            (Some("Arena One"), Some("1")),
            "UI_LAN_GETPINGINFO returns hostname and nettype=1"
        );

        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[83, AS_GLOBAL, 0]),
            25,
            "UI_LAN_GETSERVERPING returns updated ping"
        );
        let _ = call_sys(&mut host, &mut image, mask, &[67, AS_GLOBAL, 0, 2048, 512]);
        assert_eq!(
            info_value_for_key(&read_cstr(&image, 2048, mask), "mapname"),
            Some("q3dm17"),
            "UI_LAN_GETSERVERINFO returns mapname"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[47, 0]);
        assert_eq!(
            (
                call_sys(&mut host, &mut image, mask, &[46]),
                call_sys(&mut host, &mut image, mask, &[65, AS_LOCAL]),
            ),
            (0, 0),
            "UI_LAN_CLEARPING empties queue and AS_LOCAL starts at 0"
        );
    }

    #[test]
    fn captures_background_music_start_and_stop_syscalls() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 256];
        let mask = 0xff;
        let intro_ptr = 16_i32;
        let loop_ptr = 64_i32;
        write_str(&mut image, intro_ptr, mask, 48, "music/fla22k_02.wav");
        write_str(&mut image, loop_ptr, mask, 48, "music/sonic1.wav");

        // UI_S_STARTBACKGROUNDTRACK (syscall 63) with intro + loop.
        let mut parms = [0_i32; 16];
        parms[0] = 63;
        parms[1] = intro_ptr;
        parms[2] = loop_ptr;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);

        // UI_S_STARTBACKGROUNDTRACK (syscall 63) with intro only (NULL loop).
        let mut parms_single = [0_i32; 16];
        parms_single[0] = 63;
        parms_single[1] = intro_ptr;
        parms_single[2] = 0;
        assert_eq!(host.syscall(&mut parms_single, &mut image, mask, None), 0);

        // UI_S_STOPBACKGROUNDTRACK (syscall 62).
        let mut parms_stop = [0_i32; 16];
        parms_stop[0] = 62;
        assert_eq!(host.syscall(&mut parms_stop, &mut image, mask, None), 0);

        assert!(
            host.unhandled.is_empty(),
            "music syscalls 62 and 63 must not be recorded as unhandled"
        );
        assert_eq!(
            host.take_pending_background_tracks(),
            vec![
                UiBackgroundTrackEvent::Start {
                    intro: "music/fla22k_02.wav".to_string(),
                    loop_track: "music/sonic1.wav".to_string(),
                },
                UiBackgroundTrackEvent::Start {
                    intro: "music/fla22k_02.wav".to_string(),
                    loop_track: String::new(),
                },
                UiBackgroundTrackEvent::Stop,
            ]
        );
    }

    #[test]
    fn ui_lan_favorites_compare_reset_and_status_syscalls() {
        use std::net::SocketAddr;

        use crate::server_browser::{AS_FAVORITES, SORT_PING};

        let mut host = UiVmHost::new();
        host.time_ms = 2000;
        let mut image = vec![0_u8; 4096];
        let mask = 0xfff_u32;

        let name1 = write_test_cstr(&mut image, 1600, "FavOne");
        let addr1 = write_test_cstr(&mut image, 1664, "127.0.0.1:27960");
        let name2 = write_test_cstr(&mut image, 1728, "FavTwo");
        let addr2 = write_test_cstr(&mut image, 1792, "192.0.2.55:27960");

        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[73, AS_FAVORITES, name1, addr1]
            ),
            1,
            "UI_LAN_ADDSERVER adds first favorite"
        );
        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[73, AS_FAVORITES, name2, addr2]
            ),
            1,
            "UI_LAN_ADDSERVER adds second favorite"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[68, AS_FAVORITES, 0, 0]);
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[84, AS_FAVORITES, 0]),
            0,
            "UI_LAN_SERVERISVISIBLE reflects mark_server_visible(Hidden)"
        );

        host.server_browser.favorite_servers[0].ping = 25;
        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[85, AS_FAVORITES, SORT_PING, 0, 0, 1],
            ),
            1,
            "ping 25 sorts after ping -1 ascending"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[70, AS_FAVORITES]);
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[83, AS_FAVORITES, 0]),
            -1,
            "UI_LAN_RESETPINGS resets ping to -1"
        );

        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[82, addr1, 3072, 512]),
            0,
            "UI_LAN_SERVERSTATUS returns 0 while status request is pending"
        );
        let from: SocketAddr = "127.0.0.1:27960"
            .parse()
            .unwrap_or_else(|e| panic!("valid addr: {e}"));
        let status_pkt = b"\xff\xff\xff\xffstatusResponse\n\\sv_hostname\\Arena One\\mapname\\q3dm17\n10 15 \"Sarge\"\n";
        assert!(
            host.server_browser.ingest_status_response(from, status_pkt),
            "statusResponse ingested"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[82, addr1, 3072, 512]),
            1,
            "UI_LAN_SERVERSTATUS returns 1 once statusResponse arrives"
        );
        let status_str = read_cstr(&image, 3072, mask);
        assert!(
            status_str.contains("q3dm17") && status_str.contains("Sarge"),
            "status string contains mapname and player line"
        );

        let _ = call_sys(&mut host, &mut image, mask, &[74, AS_FAVORITES, addr2]);
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[65, AS_FAVORITES]),
            1,
            "UI_LAN_REMOVESERVER removes second favorite"
        );
    }

    #[test]
    fn dirty_cvars_tracks_only_vm_writes_not_host_sync() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 4096];
        let mask = 4095_u32;

        // Host sync writes must NOT be marked VM-dirty.
        host.set_cvar_from_string("r_picmip", "0");
        assert_eq!(host.take_dirty_cvars(), Vec::<(String, String)>::new());

        // `trap_Cvar_SetValue("r_picmip", 3.0)` (syscall 6) marks `r_picmip` dirty.
        let name_ptr = 64_i32;
        write_str(&mut image, name_ptr, mask, 32, "r_picmip");
        let _ = call_sys(&mut host, &mut image, mask, &[6, name_ptr, f32_bits(3.0)]);
        let dirty = host.take_dirty_cvars();
        assert_eq!(dirty, vec![("r_picmip".to_owned(), "3".to_owned())]);
        assert_eq!(host.take_dirty_cvars(), Vec::<(String, String)>::new());
        assert_eq!(host.cvars.get("r_picmip").map(|c| c.integer), Some(3));
        assert_eq!(parse_cvar_int("2.5"), 2);
        assert_eq!(parse_cvar_int("-3.7"), -3);
    }

    fn read_le_i32(image: &[u8], off: usize) -> i32 {
        i32::from_le_bytes([image[off], image[off + 1], image[off + 2], image[off + 3]])
    }

    fn read_le_f32(image: &[u8], off: usize) -> f32 {
        f32::from_le_bytes([image[off], image[off + 1], image[off + 2], image[off + 3]])
    }

    #[test]
    fn ui_getglconfig_serializes_every_field_at_exact_c_offsets() {
        let mut host = UiVmHost::new();
        host.gl_config = UiGlConfig {
            renderer_string: "Mesa Intel(R) UHD Graphics".to_owned(),
            vendor_string: "Intel".to_owned(),
            version_string: "4.6 (Compatibility Profile) Mesa 24.1".to_owned(),
            extensions_string:
                "GL_ARB_multitexture GL_EXT_texture_env_add GL_EXT_compiled_vertex_array".to_owned(),
            max_texture_size: 16_384,
            num_texture_units: 8,
            color_bits: 32,
            depth_bits: 24,
            stencil_bits: 8,
            driver_type: 1,
            hardware_type: 2,
            device_supports_gamma: true,
            texture_compression: 2,
            texture_env_add_available: true,
            vid_width: 1920,
            vid_height: 1080,
            window_aspect: 16.0 / 9.0,
            display_frequency: 144,
            is_fullscreen: true,
            stereo_enabled: true,
            smp_active: true,
        };

        let mut image = vec![0xA5_u8; 16_384];
        let mask = 0x3fff_u32;
        let base = 64_usize;
        let ptr = i32::try_from(base).unwrap_or(0);

        // Null pointer is a safe no-op.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[43, 0]),
            0,
            "UI_GETGLCONFIG with NULL pointer must return 0"
        );
        assert_eq!(
            image[base], 0xA5,
            "UI_GETGLCONFIG with NULL pointer must not modify memory"
        );

        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[43, ptr]),
            0,
            "UI_GETGLCONFIG returns 0"
        );

        // Strings at exact C struct offsets (0, 1024, 2048, 3072).
        assert_eq!(
            read_cstr(&image, ptr, mask),
            "Mesa Intel(R) UHD Graphics",
            "renderer_string at offset 0"
        );
        assert_eq!(
            read_cstr(&image, ptr + 1_024, mask),
            "Intel",
            "vendor_string at offset 1024"
        );
        assert_eq!(
            read_cstr(&image, ptr + 2_048, mask),
            "4.6 (Compatibility Profile) Mesa 24.1",
            "version_string at offset 2048"
        );
        assert_eq!(
            read_cstr(&image, ptr + 3_072, mask),
            "GL_ARB_multitexture GL_EXT_texture_env_add GL_EXT_compiled_vertex_array",
            "extensions_string at offset 3072"
        );
        // Zero-padding inside string slots (no stale 0xA5 bytes).
        assert_eq!(image[base + 1_023], 0, "renderer_string slot NUL-padded");
        assert_eq!(image[base + 2_047], 0, "vendor_string slot NUL-padded");
        assert_eq!(image[base + 3_071], 0, "version_string slot NUL-padded");
        assert_eq!(image[base + 11_263], 0, "extensions_string slot NUL-padded");

        // Scalar fields at exact C struct offsets (11264..11332).
        for (offset, expected, label) in [
            (11_264, 16_384, "maxTextureSize"),
            (11_268, 8, "numTextureUnits"),
            (11_272, 32, "colorBits"),
            (11_276, 24, "depthBits"),
            (11_280, 8, "stencilBits"),
            (11_284, 1, "driverType"),
            (11_288, 2, "hardwareType"),
            (11_292, 1, "deviceSupportsGamma"),
            (11_296, 2, "textureCompression"),
            (11_300, 1, "textureEnvAddAvailable"),
            (11_304, 1920, "vidWidth"),
            (11_308, 1080, "vidHeight"),
            (11_316, 144, "displayFrequency"),
            (11_320, 1, "isFullscreen"),
            (11_324, 1, "stereoEnabled"),
            (11_328, 1, "smpActive"),
        ] {
            assert_eq!(
                read_le_i32(&image, base + offset),
                expected,
                "{label} at offset {offset}"
            );
        }
        assert!(
            (read_le_f32(&image, base + 11_312) - (16.0_f32 / 9.0_f32)).abs() < 1e-6,
            "windowAspect at offset 11312"
        );
        assert_eq!(
            image[base + 11_332],
            0xA5,
            "bytes past glconfig_t (11332 bytes) must not be overwritten"
        );
    }

    #[test]
    fn ui_getglconfig_clamps_overlong_strings_with_nul_terminator() {
        let mut host = UiVmHost::new();
        host.gl_config.renderer_string = "R".repeat(1_500);
        host.gl_config.vendor_string = "V".repeat(1_500);
        host.gl_config.version_string = "N".repeat(1_500);
        host.gl_config.extensions_string = "E".repeat(9_000);
        host.gl_config.max_texture_size = 16_384;

        let mut image = vec![0xA5_u8; 16_384];
        let mask = 0x3fff_u32;
        let base = 64_usize;
        let ptr = i32::try_from(base).unwrap_or(0);

        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[43, ptr]),
            0,
            "UI_GETGLCONFIG with overlong strings returns 0"
        );
        assert_eq!(
            read_cstr(&image, ptr, mask).len(),
            1_023,
            "renderer_string clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(image[base + 1_023], 0, "renderer_string NUL-terminated");
        assert_eq!(
            read_cstr(&image, ptr + 1_024, mask).len(),
            1_023,
            "vendor_string clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(image[base + 2_047], 0, "vendor_string NUL-terminated");
        assert_eq!(
            read_cstr(&image, ptr + 2_048, mask).len(),
            1_023,
            "version_string clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(image[base + 3_071], 0, "version_string NUL-terminated");
        assert_eq!(
            read_cstr(&image, ptr + 3_072, mask).len(),
            8_191,
            "extensions_string clamped to BIG_INFO_STRING - 1"
        );
        assert_eq!(image[base + 11_263], 0, "extensions_string NUL-terminated");
        assert_eq!(
            read_le_i32(&image, base + 11_264),
            16_384,
            "extensions_string clamping must not corrupt maxTextureSize"
        );
    }

    fn decode_bigchars_text(host: &UiVmHost) -> String {
        let font_handles: Vec<i32> = host
            .shaders
            .iter()
            .enumerate()
            .filter(|&(_, name)| name.eq_ignore_ascii_case("gfx/2d/bigchars"))
            .map(|(idx, _)| i32::try_from(idx + 1).unwrap_or(0))
            .collect();
        if font_handles.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        let mut prev_pos: Option<(f32, f32)> = None;
        for draw in &host.draws {
            if !font_handles.contains(&draw.shader) {
                continue;
            }
            if let Some((last_x, last_y)) = prev_pos {
                if (draw.y - last_y).abs() > 1.0 {
                    out.push('\n');
                } else if draw.x - last_x > draw.w * 1.5 {
                    out.push(' ');
                }
            }
            prev_pos = Some((draw.x, draw.y));
            let col_f = (draw.s0 * 16.0).round();
            let row_f = (draw.t0 * 16.0).round();
            if (0.0..16.0).contains(&col_f) && (0.0..16.0).contains(&row_f) {
                let mut col_idx = 0_u8;
                while f32::from(col_idx) + 0.5 < col_f && col_idx < 15 {
                    col_idx += 1;
                }
                let mut row_idx = 0_u8;
                while f32::from(row_idx) + 0.5 < row_f && row_idx < 15 {
                    row_idx += 1;
                }
                let code = (row_idx << 4) | col_idx;
                if (32..=126).contains(&code) {
                    out.push(char::from(code));
                }
            }
        }
        out
    }

    #[test]
    fn real_ui_qvm_driver_info_displays_glconfig_fields() {
        use std::path::Path;

        use ioq3_qcommon::pak::DEFAULT_BASEDIR;

        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real ui.qvm Driver Info test: assets directory missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 pak set");
        let pak8_path = basedir.join("pak8.pk3");
        let qvm = if pak8_path.is_file() {
            PakSet::read_file_from_pk3(&pak8_path, "vm/ui.qvm")
                .expect("read stock vm/ui.qvm")
                .expect("stock vm/ui.qvm missing in pak8.pk3")
        } else {
            paks.read_file("vm/ui.qvm")
                .expect("read vm/ui.qvm")
                .expect("vm/ui.qvm missing")
        };

        let mut runtime = UiVmRuntime::new(&qvm, &paks).expect("load vm/ui.qvm");
        runtime.set_gl_config(UiGlConfig {
            renderer_string: "TestGPU RTX 4090".to_owned(),
            vendor_string: "TestVendor Corp".to_owned(),
            version_string: "4.6.0 TestDriver".to_owned(),
            extensions_string: "GL_ARB_multitexture GL_EXT_texture_env_add GL_ARB_texture_cube_map"
                .to_owned(),
            max_texture_size: 16_384,
            num_texture_units: 8,
            color_bits: 32,
            depth_bits: 24,
            stencil_bits: 8,
            driver_type: 0,
            hardware_type: 0,
            device_supports_gamma: true,
            texture_compression: 2,
            texture_env_add_available: true,
            vid_width: 1280,
            vid_height: 720,
            window_aspect: 1280.0 / 720.0,
            display_frequency: 60,
            is_fullscreen: false,
            stereo_enabled: false,
            smp_active: false,
        });
        assert_eq!(runtime.init(0), Ok(0));
        assert_eq!(runtime.set_active_menu(1), Ok(0));
        assert_eq!(runtime.refresh(1000), Ok(0));

        let tap_key = |rt: &mut UiVmRuntime<'_>, key: i32, time_ms: i32| {
            rt.set_time_ms(time_ms);
            assert_eq!(rt.key_event(key, 1), Ok(0));
            assert_eq!(rt.key_event(key, 0), Ok(0));
            assert_eq!(rt.refresh(time_ms), Ok(0));
        };

        // Main Menu -> SETUP (DOWN x2, ENTER).
        tap_key(&mut runtime, 133, 1050);
        tap_key(&mut runtime, 133, 1100);
        tap_key(&mut runtime, 13, 1150);

        // Setup Menu -> SYSTEM (DOWN x2, ENTER).
        tap_key(&mut runtime, 133, 1200);
        tap_key(&mut runtime, 133, 1250);
        tap_key(&mut runtime, 13, 1300);

        // Graphics Options Menu -> DRIVER INFO (UP x3 wraps past GRAPHICS & BACK to Driver Info, then ENTER).
        tap_key(&mut runtime, 132, 1350);
        tap_key(&mut runtime, 132, 1400);
        tap_key(&mut runtime, 132, 1450);
        tap_key(&mut runtime, 13, 1500);

        let rendered = decode_bigchars_text(&runtime.host);
        for expected in [
            "VENDOR",
            "PIXELFORMAT",
            "EXTENSIONS",
            "TestVendor Corp",
            "4.6.0 TestDriver",
            "TestGPU RTX 4090",
            "color(32-bits) Z(24-bits) stencil(8-bits)",
            "GL_ARB_multitexture",
            "GL_EXT_texture_env_add",
            "GL_ARB_texture_cube_map",
        ] {
            assert!(
                rendered.contains(expected),
                "expected Driver Info screen to render {expected:?}, shaders={:?}, draw_count={}, decoded text:\n{rendered}",
                runtime.host.shaders,
                runtime.host.draws.len(),
            );
        }
    }

    #[test]
    fn ui_getclientstate_serializes_exact_c_layout_and_clamps_strings() {
        let mut host = UiVmHost::new();
        host.client_state = UiClientState {
            conn_state: UiConnState::Challenging,
            connect_packet_count: 7,
            client_num: 3,
            servername: "45.32.237.139:9000".to_owned(),
            update_info_string: "\\motd\\Welcome".to_owned(),
            message_string: "Server is full.".to_owned(),
        };

        let mut image = vec![0x5A_u8; 8_192];
        let mask = 0x1fff_u32;
        let base = 64_usize;
        let ptr = i32::try_from(base).unwrap_or(0);

        // Null pointer is a safe no-op.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[44, 0]),
            0,
            "UI_GETCLIENTSTATE with NULL pointer must return 0"
        );
        assert_eq!(
            image[base], 0x5A,
            "UI_GETCLIENTSTATE with NULL pointer must not modify memory"
        );

        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[44, ptr]),
            0,
            "UI_GETCLIENTSTATE must return 0"
        );
        assert_eq!(
            read_le_i32(&image, base),
            4,
            "connState (CA_CHALLENGING=4) at offset 0"
        );
        assert_eq!(
            read_le_i32(&image, base + 4),
            7,
            "connectPacketCount at offset 4"
        );
        assert_eq!(read_le_i32(&image, base + 8), 3, "clientNum at offset 8");
        assert_eq!(
            read_cstr(&image, ptr + 12, mask),
            "45.32.237.139:9000",
            "servername at offset 12"
        );
        assert_eq!(
            read_cstr(&image, ptr + 1_036, mask),
            "\\motd\\Welcome",
            "updateInfoString at offset 1036"
        );
        assert_eq!(
            read_cstr(&image, ptr + 2_060, mask),
            "Server is full.",
            "messageString at offset 2060"
        );
        assert_eq!(image[base + 1_035], 0, "servername slot NUL-padded");
        assert_eq!(image[base + 2_059], 0, "updateInfoString slot NUL-padded");
        assert_eq!(image[base + 3_083], 0, "messageString slot NUL-padded");
        assert_eq!(
            image[base + UI_CLIENT_STATE_STRUCT_SIZE],
            0x5A,
            "bytes past uiClientState_t (3084 bytes) must not be overwritten"
        );

        // Overlong strings are clamped to 1023 bytes + NUL without overflowing adjacent fields.
        host.client_state.servername = "S".repeat(1_400);
        host.client_state.update_info_string = "U".repeat(1_400);
        host.client_state.message_string = "M".repeat(1_400);
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[44, ptr]),
            0,
            "UI_GETCLIENTSTATE with overlong strings returns 0"
        );
        assert_eq!(
            read_cstr(&image, ptr + 12, mask).len(),
            1_023,
            "servername clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(
            read_cstr(&image, ptr + 1_036, mask).len(),
            1_023,
            "updateInfoString clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(
            read_cstr(&image, ptr + 2_060, mask).len(),
            1_023,
            "messageString clamped to MAX_STRING_CHARS - 1"
        );
        assert_eq!(
            image[base + UI_CLIENT_STATE_STRUCT_SIZE],
            0x5A,
            "clamped overlong strings must not overwrite past struct end"
        );
    }

    #[test]
    fn ui_getconfigstring_handles_bounds_empty_and_truncation() {
        let mut host = UiVmHost::new();
        host.set_configstring(CS_SERVERINFO, "\\mapname\\q3dm17\\sv_hostname\\Arena");
        host.set_configstring(CS_SYSTEMINFO, "\\sv_pure\\1");
        host.set_configstring(CS_MOTD, "Frag on!");

        let mut image = vec![0xCC_u8; 2_048];
        let mask = 0x7ff_u32;

        // Out-of-bounds indices return 0 (qfalse).
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, -1, 64, 128]),
            0,
            "negative configstring index must return 0"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, 1_024, 64, 128]),
            0,
            "index == MAX_CONFIGSTRINGS must return 0"
        );

        // Missing slot writes empty string and returns 0.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, 9, 64, 128]),
            0,
            "missing configstring must return 0"
        );
        assert_eq!(
            read_cstr(&image, 64, mask),
            "",
            "missing configstring writes NUL terminator"
        );

        // Populated slots return 1 (qtrue) and copy full text.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, CS_SERVERINFO, 64, 128]),
            1,
            "CS_SERVERINFO must return 1"
        );
        assert_eq!(
            read_cstr(&image, 64, mask),
            "\\mapname\\q3dm17\\sv_hostname\\Arena",
            "CS_SERVERINFO text must match"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, CS_MOTD, 256, 64]),
            1,
            "CS_MOTD must return 1"
        );
        assert_eq!(read_cstr(&image, 256, mask), "Frag on!", "CS_MOTD text");

        // Truncates cleanly to buf_size - 1 + NUL.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, CS_SERVERINFO, 512, 9]),
            1,
            "truncated CS_SERVERINFO still returns 1"
        );
        assert_eq!(
            read_cstr(&image, 512, mask),
            "\\mapname",
            "CS_SERVERINFO truncated to buf_size - 1"
        );

        // Setting empty string removes the slot so subsequent queries return 0.
        host.set_configstring(CS_SERVERINFO, "");
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[45, CS_SERVERINFO, 64, 128]),
            0,
            "cleared CS_SERVERINFO must return 0"
        );
    }

    /// Authentic `propMap[128][3]` from `code/q3_ui/ui_atoms.c` (`menu/art/font1_prop`).
    const PROP_FONT_GLYPHS: &[(u8, i32, i32, i32)] = &[
        (b'!', 11, 122, 7),
        (b'"', 154, 181, 14),
        (b'#', 55, 122, 17),
        (b'$', 79, 122, 18),
        (b'%', 101, 122, 23),
        (b'&', 153, 122, 18),
        (b'\'', 9, 93, 7),
        (b'(', 207, 122, 8),
        (b')', 230, 122, 9),
        (b'*', 177, 122, 18),
        (b'+', 30, 152, 18),
        (b',', 85, 181, 7),
        (b'-', 34, 93, 11),
        (b'.', 110, 181, 6),
        (b'/', 130, 152, 14),
        (b'0', 22, 64, 17),
        (b'1', 41, 64, 12),
        (b'2', 58, 64, 17),
        (b'3', 78, 64, 18),
        (b'4', 98, 64, 19),
        (b'5', 120, 64, 18),
        (b'6', 141, 64, 18),
        (b'7', 204, 64, 16),
        (b'8', 162, 64, 17),
        (b'9', 182, 64, 18),
        (b':', 59, 181, 7),
        (b';', 35, 181, 7),
        (b'<', 203, 152, 14),
        (b'=', 56, 93, 14),
        (b'>', 228, 152, 14),
        (b'?', 177, 181, 18),
        (b'@', 28, 122, 22),
        (b'A', 5, 4, 18),
        (b'B', 27, 4, 18),
        (b'C', 48, 4, 18),
        (b'D', 69, 4, 17),
        (b'E', 90, 4, 13),
        (b'F', 106, 4, 13),
        (b'G', 121, 4, 18),
        (b'H', 143, 4, 17),
        (b'I', 164, 4, 8),
        (b'J', 175, 4, 16),
        (b'K', 195, 4, 18),
        (b'L', 216, 4, 12),
        (b'M', 230, 4, 23),
        (b'N', 6, 34, 18),
        (b'O', 27, 34, 18),
        (b'P', 48, 34, 18),
        (b'Q', 68, 34, 18),
        (b'R', 90, 34, 17),
        (b'S', 110, 34, 18),
        (b'T', 130, 34, 14),
        (b'U', 146, 34, 18),
        (b'V', 166, 34, 19),
        (b'W', 185, 34, 29),
        (b'X', 215, 34, 18),
        (b'Y', 234, 34, 18),
        (b'Z', 5, 64, 14),
        (b'[', 60, 152, 7),
        (b'\\', 106, 151, 13),
        (b']', 83, 152, 7),
        (b'^', 128, 122, 17),
        (b'_', 4, 152, 21),
    ];

    fn decode_prop_font_text(host: &UiVmHost) -> String {
        let font_handles: Vec<i32> = host
            .shaders
            .iter()
            .enumerate()
            .filter(|&(_, name)| {
                let lower = name.to_ascii_lowercase();
                lower.contains("font1_prop") && !lower.contains("glo")
            })
            .map(|(idx, _)| i32::try_from(idx + 1).unwrap_or(0))
            .collect();
        if font_handles.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        let mut prev_pos: Option<(f32, f32)> = None;
        for draw in &host.draws {
            if !font_handles.contains(&draw.shader) {
                continue;
            }
            // Skip black dropshadow pass (`UI_DROPSHADOW` draws `[0, 0, 0, a]` at x+2, y+2).
            if draw.color[0] == 0.0 && draw.color[1] == 0.0 && draw.color[2] == 0.0 {
                continue;
            }
            if let Some((last_right, last_y)) = prev_pos {
                if (draw.y - last_y).abs() > 2.0 {
                    out.push('\n');
                } else if draw.x - last_right > draw.h * 0.25 {
                    out.push(' ');
                }
            }
            prev_pos = Some((draw.x + draw.w, draw.y));
            let s_px = (draw.s0 * 256.0).round();
            let t_px = (draw.t0 * 256.0).round();
            let w_px = ((draw.s1 - draw.s0) * 256.0).round();
            if let Some(&(ch, _, _, _)) = PROP_FONT_GLYPHS.iter().find(|&&(_, gx, gy, gw)| {
                (f32::from(i16::try_from(gx).unwrap_or(0)) - s_px).abs() <= 1.0
                    && (f32::from(i16::try_from(gy).unwrap_or(0)) - t_px).abs() <= 1.0
                    && (f32::from(i16::try_from(gw).unwrap_or(0)) - w_px).abs() <= 1.0
            }) {
                out.push(char::from(ch));
            }
        }
        out
    }

    fn open_stock_paks(basedir: &std::path::Path) -> PakSet {
        #[cfg(unix)]
        use std::fs;
        #[cfg(unix)]
        use std::os::unix::fs::symlink;

        #[cfg(unix)]
        {
            let stock_names: Vec<String> = (0..=8)
                .map(|idx| format!("pak{idx}.pk3"))
                .filter(|name| basedir.join(name).is_file())
                .collect();
            if !stock_names.is_empty() {
                let unique = format!(
                    "ioq3_stock_paks_{}_{:?}",
                    std::process::id(),
                    std::thread::current().id()
                );
                let tmp_dir = std::env::temp_dir().join(unique);
                let _ = fs::remove_dir_all(&tmp_dir);
                if fs::create_dir_all(&tmp_dir).is_ok() {
                    let mut linked = true;
                    for name in &stock_names {
                        if symlink(basedir.join(name), tmp_dir.join(name)).is_err() {
                            linked = false;
                            break;
                        }
                    }
                    let opened = if linked {
                        PakSet::open(&tmp_dir).ok()
                    } else {
                        None
                    };
                    let _ = fs::remove_dir_all(&tmp_dir);
                    if let Some(paks) = opened {
                        return paks;
                    }
                }
            }
        }
        PakSet::open(basedir).expect("open baseq3 pak set")
    }

    fn open_real_ui_qvm_for_connect_test() -> Option<UiVmRuntime<'static>> {
        use std::path::Path;

        use ioq3_qcommon::pak::DEFAULT_BASEDIR;

        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real ui.qvm connect screen test: assets directory missing");
            return None;
        }
        let paks = Arc::new(open_stock_paks(basedir));
        let qvm = paks
            .read_file("vm/ui.qvm")
            .expect("read vm/ui.qvm")
            .expect("vm/ui.qvm missing");

        let mut runtime = UiVmRuntime::with_shared_paks(&qvm, paks).expect("load vm/ui.qvm");
        runtime.set_vid_size(1280, 720);
        assert_eq!(runtime.init(0), Ok(0), "UI_INIT succeeds");
        assert_eq!(
            runtime.set_active_menu(0),
            Ok(0),
            "UIMENU_NONE closes menus before connecting"
        );
        Some(runtime)
    }

    #[test]
    fn real_ui_qvm_draw_connect_screen_renders_handshake_and_loading_states() {
        let Some(mut runtime) = open_real_ui_qvm_for_connect_test() else {
            return;
        };

        // 1. CA_CONNECTING: authentic menuback + Connecting to + Awaiting challenge + server message + MOTD.
        runtime.host.client_state = UiClientState {
            conn_state: UiConnState::Connecting,
            connect_packet_count: 3,
            client_num: 0,
            servername: "45.32.237.139:9000".to_owned(),
            update_info_string: "\\motd\\WELCOME TO ARENA".to_owned(),
            message_string: "SERVER USES PROTOCOL 71".to_owned(),
        };
        runtime.host.clear_configstrings();
        runtime.set_time_ms(1_000);
        assert_eq!(runtime.refresh(1_000), Ok(0), "UI_REFRESH updates realtime");
        assert_eq!(
            runtime.draw_connect_screen(false),
            Ok(0),
            "UI_DRAW_CONNECT_SCREEN(false) in CA_CONNECTING"
        );
        assert!(
            runtime.host.unhandled.is_empty(),
            "connect screen must not emit unhandled syscalls: {:?}",
            runtime.host.unhandled
        );

        let bg = runtime
            .host
            .draws
            .iter()
            .find(|d| {
                runtime
                    .host
                    .shader_name(d.shader)
                    .is_some_and(|name| name.eq_ignore_ascii_case("menuback"))
            })
            .expect("connect screen must draw authentic menuback background");
        let is_full_stretch =
            bg.x.abs() < 1.0 && (bg.w - 1280.0).abs() < 1.0 && (bg.h - 720.0).abs() < 1.0;
        let is_pillarboxed =
            (bg.x - 160.0).abs() < 1.0 && (bg.w - 960.0).abs() < 1.0 && (bg.h - 720.0).abs() < 1.0;
        assert!(
            bg.y.abs() < 1.0 && (is_full_stretch || is_pillarboxed),
            "menuback should fill screen or be 4:3 pillarboxed on 1280x720, got x={} y={} w={} h={}",
            bg.x,
            bg.y,
            bg.w,
            bg.h
        );

        let text_connecting = decode_prop_font_text(&runtime.host);
        for expected in [
            "CONNECTING TO 45.32.237.139:9000",
            "AWAITING CHALLENGE...3",
            "SERVER USES PROTOCOL 71",
            "WELCOME TO ARENA",
        ] {
            assert!(
                text_connecting.contains(expected),
                "CA_CONNECTING connect screen missing {expected:?}; decoded:\n{text_connecting}"
            );
        }
        assert!(
            !text_connecting.contains("LOADING"),
            "CA_CONNECTING without CS_SERVERINFO must not draw Loading header; decoded:\n{text_connecting}"
        );

        // 2. CA_CHALLENGING: "Awaiting connection...N".
        runtime.host.client_state.conn_state = UiConnState::Challenging;
        runtime.host.client_state.connect_packet_count = 2;
        assert_eq!(runtime.refresh(2_000), Ok(0));
        assert_eq!(runtime.draw_connect_screen(false), Ok(0));
        let text_challenging = decode_prop_font_text(&runtime.host);
        assert!(
            text_challenging.contains("AWAITING CONNECTION...2"),
            "CA_CHALLENGING missing 'Awaiting connection...2'; decoded:\n{text_challenging}"
        );

        // 3. CA_CONNECTED (no download) + CS_SERVERINFO: "Loading q3dm17" + "Awaiting gamestate...".
        runtime.host.client_state.conn_state = UiConnState::Connected;
        runtime
            .host
            .set_configstring(CS_SERVERINFO, "\\mapname\\q3dm17\\sv_hostname\\Arena");
        runtime.host.set_cvar_from_string("cl_downloadName", "");
        assert_eq!(runtime.refresh(3_000), Ok(0));
        assert_eq!(runtime.draw_connect_screen(false), Ok(0));
        let text_connected = decode_prop_font_text(&runtime.host);
        for expected in [
            "LOADING Q3DM17",
            "CONNECTING TO 45.32.237.139:9000",
            "AWAITING GAMESTATE...",
        ] {
            assert!(
                text_connected.contains(expected),
                "CA_CONNECTED missing {expected:?}; decoded:\n{text_connected}"
            );
        }
    }

    #[test]
    fn real_ui_qvm_draw_connect_screen_renders_active_download_and_overlay() {
        let Some(mut runtime) = open_real_ui_qvm_for_connect_test() else {
            return;
        };

        runtime.host.client_state = UiClientState {
            conn_state: UiConnState::Connected,
            connect_packet_count: 1,
            client_num: 0,
            servername: "45.32.237.139:9000".to_owned(),
            update_info_string: "\\motd\\WELCOME TO ARENA".to_owned(),
            message_string: String::new(),
        };
        runtime
            .host
            .set_configstring(CS_SERVERINFO, "\\mapname\\q3dm17\\sv_hostname\\Arena");
        runtime
            .host
            .set_cvar_from_string("cl_downloadName", "baseq3/q3wcp9.pk3");
        runtime
            .host
            .set_cvar_from_string("cl_downloadSize", "3145728");
        runtime
            .host
            .set_cvar_from_string("cl_downloadCount", "1572864");
        runtime.host.set_cvar_from_string("cl_downloadTime", "1000");
        runtime.set_time_ms(6_000);
        assert_eq!(runtime.refresh(6_000), Ok(0));
        assert_eq!(runtime.draw_connect_screen(false), Ok(0));

        let text_download = decode_prop_font_text(&runtime.host);
        for expected in [
            "LOADING Q3DM17",
            "CONNECTING TO 45.32.237.139:9000",
            "DOWNLOADING:",
            "Q3WCP9.PK3 (50%)",
            "ESTIMATED TIME LEFT:",
            "5 SEC",
            "(1.50 MB OF 3.00 MB COPIED)",
            "TRANSFER RATE:",
            "307 KB/SEC",
        ] {
            assert!(
                text_download.contains(expected),
                "active download connect screen missing {expected:?}; decoded:\n{text_download}"
            );
        }

        // Overlay mode (`overlay = true`) omits `menuback` while keeping Loading + Connecting text.
        runtime.host.client_state.conn_state = UiConnState::Loading;
        assert_eq!(runtime.refresh(7_000), Ok(0));
        assert_eq!(runtime.draw_connect_screen(true), Ok(0));
        assert!(
            !runtime.host.draws.iter().any(|d| {
                runtime
                    .host
                    .shader_name(d.shader)
                    .is_some_and(|name| name.eq_ignore_ascii_case("menuback"))
            }),
            "overlay=true must skip menuback background"
        );
        let text_overlay = decode_prop_font_text(&runtime.host);
        assert!(
            text_overlay.contains("LOADING Q3DM17")
                && text_overlay.contains("CONNECTING TO 45.32.237.139:9000"),
            "overlay=true must still render map title and server name; decoded:\n{text_overlay}"
        );
        assert!(
            runtime.host.unhandled.is_empty(),
            "no unhandled syscalls across download/overlay connect screen states: {:?}",
            runtime.host.unhandled
        );
    }

    #[test]
    fn real_ui_qvm_lists_pak8_four_dm68_demo_and_handles_ui_cinematics_command() {
        let Some(mut runtime) = open_real_ui_qvm_for_connect_test() else {
            return;
        };

        // 1. `collect_ui_file_list` (backing syscall 17 `UI_FS_GETFILELIST`) must expose
        //    `four.dm_68` from pak8.pk3 for both `"dm_68"` and `".dm_68"` extension queries.
        let paks = runtime.paks.as_pak_set();
        let demos_no_dot = collect_ui_file_list(paks, "demos", "dm_68");
        let demos_with_dot = collect_ui_file_list(paks, "demos", ".dm_68");
        assert!(
            demos_no_dot
                .iter()
                .any(|name| name.eq_ignore_ascii_case("four.dm_68")),
            "UI_FS_GETFILELIST(demos, dm_68) must find four.dm_68, got {demos_no_dot:?}"
        );
        assert!(
            demos_with_dot
                .iter()
                .any(|name| name.eq_ignore_ascii_case("four.dm_68")),
            "UI_FS_GETFILELIST(demos, .dm_68) must find four.dm_68, got {demos_with_dot:?}"
        );

        // 2. `UI_CONSOLE_COMMAND` with `["ui_cinematics", "0"]` opens the fullscreen
        //    Cinematics menu (used by `nextmap` after playing a cinematic from the menu).
        assert_eq!(
            runtime.console_command(1_000, &["ui_cinematics", "0"]),
            Ok(true),
            "ui.qvm must handle ui_cinematics console command"
        );
        assert_eq!(runtime.is_fullscreen(), Ok(1));
        assert_eq!(runtime.refresh(1_050), Ok(0));
        let text = decode_prop_font_text(&runtime.host);
        assert!(
            text.contains("ID LOGO") && text.contains("INTRO") && text.contains("END"),
            "ui_cinematics 0 must render CINEMATICS menu; decoded:\n{text}"
        );
    }

    #[test]
    fn ui_key_binding_syscalls_and_register_skin_model_handle_stability() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 4096];
        let mask = u32::try_from(image.len() - 1).expect("mask");

        // 1. Registering a skin (syscall 19) must NEVER shift model handles (syscall 18).
        let write_input = |buf: &mut [u8], offset: usize, text: &str| {
            let bytes = text.as_bytes();
            buf[offset..offset + bytes.len()].copy_from_slice(bytes);
            buf[offset + bytes.len()] = 0;
        };
        write_input(&mut image, 64, "models/mapobjects/banner/banner5.md3");
        write_input(&mut image, 192, "models/players/sarge/head_default.skin");

        let mut p_reg_model = [0_i32; 16];
        p_reg_model[0] = 18;
        p_reg_model[1] = 64;
        let h1 = host.syscall(&mut p_reg_model, &mut image, mask, None);
        assert_eq!(h1, 1);
        assert_eq!(
            host.model_name(h1),
            Some("models/mapobjects/banner/banner5.md3")
        );

        let mut p_reg_skin = [0_i32; 16];
        p_reg_skin[0] = 19;
        p_reg_skin[1] = 192;
        let _skin1 = host.syscall(&mut p_reg_skin, &mut image, mask, None);
        let _skin2 = host.syscall(&mut p_reg_skin, &mut image, mask, None);

        // Re-registering banner5 after skins returns the same valid 1-based model handle.
        let h2 = host.syscall(&mut p_reg_model, &mut image, mask, None);
        assert_eq!(h2, h1);
        assert_eq!(
            host.model_name(h2),
            Some("models/mapobjects/banner/banner5.md3")
        );

        // Registering a brand-new model also resolves cleanly via `model_name`.
        write_input(&mut image, 320, "models/players/sarge/lower.md3");
        p_reg_model[1] = 320;
        let h3 = host.syscall(&mut p_reg_model, &mut image, mask, None);
        assert_eq!(h3, 2);
        assert_eq!(host.model_name(h3), Some("models/players/sarge/lower.md3"));

        // 2. `UI_KEY_GETBINDINGBUF` (34) reads host bindings and `UI_KEY_SETBINDING` (35)
        //    updates them and queues host changes.
        host.set_host_key_binding(i32::from(b'w'), Some("+forward"));
        let mut p_get = [0_i32; 16];
        p_get[0] = 34;
        p_get[1] = i32::from(b'w');
        p_get[2] = 512;
        p_get[3] = 64;
        assert_eq!(host.syscall(&mut p_get, &mut image, mask, None), 0);
        assert_eq!(read_cstr(&image, 512, mask), "+forward");

        write_input(&mut image, 640, "+moveup");
        let mut p_set = [0_i32; 16];
        p_set[0] = 35;
        p_set[1] = 32; // SPACE
        p_set[2] = 640;
        assert_eq!(host.syscall(&mut p_set, &mut image, mask, None), 0);
        assert_eq!(
            host.key_bindings.get(&32).map(String::as_str),
            Some("+moveup")
        );
        assert_eq!(
            host.drain_key_binding_changes(),
            vec![(32, "+moveup".to_owned())]
        );
    }

    #[test]
    fn real_ui_qvm_banner5_survives_returning_from_server_after_skins() {
        let Some(mut runtime) = open_real_ui_qvm_for_connect_test() else {
            return;
        };

        // 1. Open main menu initially -> `banner5.md3` is rendered.
        assert_eq!(runtime.set_active_menu(1), Ok(0));
        assert_eq!(runtime.refresh(1_000), Ok(0));
        let initial_banner = runtime
            .host
            .entity_model
            .and_then(|h| runtime.host.model_name(h))
            .map(str::to_owned);
        assert!(
            initial_banner
                .as_deref()
                .is_some_and(|name| name.contains("banner5")),
            "initial UIMENU_MAIN must render banner5.md3, got {initial_banner:?}"
        );

        // 2. Simulate visiting menus that register skins, entering an online server
        //    (`UIMENU_NONE` -> `UIMENU_INGAME`), then returning to `UIMENU_MAIN`.
        for idx in 0..10 {
            runtime
                .host
                .skins
                .push(format!("models/players/sarge/head_skin{idx}.skin"));
        }
        assert_eq!(runtime.set_active_menu(0), Ok(0));
        runtime.host.client_state.conn_state = UiConnState::Active;
        assert_eq!(runtime.set_active_menu(2), Ok(0));
        assert_eq!(runtime.refresh(2_000), Ok(0));

        runtime.host.client_state = UiClientState::default();
        runtime.host.clear_configstrings();
        assert_eq!(runtime.set_active_menu(1), Ok(0));
        assert_eq!(runtime.refresh(3_000), Ok(0));

        let returned_banner = runtime
            .host
            .entity_model
            .and_then(|h| runtime.host.model_name(h))
            .map(str::to_owned);
        assert!(
            returned_banner
                .as_deref()
                .is_some_and(|name| name.contains("banner5")),
            "returning from server to UIMENU_MAIN must still render banner5.md3, got {returned_banner:?}"
        );
    }

    #[test]
    fn ui_getclipboarddata_copies_sanitizes_truncates_and_nul_terminates() {
        let mut host = UiVmHost::default();
        let mut image = vec![0xAA_u8; 256];
        let mask = 0xFF_u32;

        // 1. Empty clipboard writes NUL terminator at buf[0].
        let mut parms = [0_i32; 16];
        parms[0] = 42;
        parms[1] = 32;
        parms[2] = 16;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(image[32], 0);
        assert_eq!(read_cstr(&image, 32, mask), "");

        // 2. Normal single-line text via `set_clipboard` copies cleanly and NUL-terminates.
        host.set_clipboard("192.168.1.42:27960");
        parms[1] = 64;
        parms[2] = 32;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(read_cstr(&image, 64, mask), "192.168.1.42:27960");
        assert_eq!(image[64 + "192.168.1.42:27960".len()], 0);

        // 3. Direct clipboard mutation with CRLF, second line, tabs, controls, and non-ASCII
        //    is sanitized on syscall 42.
        host.clipboard = "\r\nquake3\tarena\x03\x16\x7fé\r\nsecond line".to_owned();
        parms[1] = 128;
        parms[2] = 32;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(read_cstr(&image, 128, mask), "quake3 arena");

        // 4. Truncation respects `bufsize`, preserves NUL terminator, and never overwrites past `bufsize`.
        image[192..208].fill(0x55);
        host.set_clipboard("0123456789abcdef");
        parms[1] = 192;
        parms[2] = 8;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(&image[192..200], b"0123456\0");
        assert_eq!(image[200], 0x55);

        // 5. Edge cases: `bufsize == 1` writes only NUL; `bufsize <= 0` and `ptr == 0` are no-ops.
        image[208..212].fill(0x77);
        parms[1] = 208;
        parms[2] = 1;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(image[208], 0);
        assert_eq!(image[209], 0x77);

        image[212..216].fill(0x88);
        parms[1] = 212;
        parms[2] = 0;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(&image[212..216], &[0x88; 4]);

        parms[1] = 212;
        parms[2] = -4;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
        assert_eq!(&image[212..216], &[0x88; 4]);

        parms[1] = 0;
        parms[2] = 16;
        assert_eq!(host.syscall(&mut parms, &mut image, mask, None), 0);
    }

    const fn qtime_tuple(fields: [i32; 8]) -> UiRealTime {
        UiRealTime {
            tm_sec: fields[0],
            tm_min: fields[1],
            tm_hour: fields[2],
            tm_mday: fields[3],
            tm_mon: fields[4],
            tm_year: fields[5],
            tm_wday: fields[6],
            tm_yday: fields[7],
            tm_isdst: 0,
        }
    }

    #[test]
    fn ui_real_time_civil_date_math_handles_epoch_and_leap_years() {
        let cases: &[(i64, [i32; 8])] = &[
            // (unix_secs, [sec, min, hour, mday, mon, year-1900, wday, yday])
            (0, [0, 0, 0, 1, 0, 70, 4, 0]), // 1970-01-01 00:00:00 (Thu)
            (951_868_799, [59, 59, 23, 29, 1, 100, 2, 59]), // 2000-02-29 23:59:59 (400-yr leap)
            (951_868_800, [0, 0, 0, 1, 2, 100, 3, 60]), // 2000-03-01 00:00:00
            (1_009_802_096, [56, 34, 12, 31, 11, 101, 1, 364]), // 2001-12-31 12:34:56 (non-leap)
            (1_709_217_005, [5, 30, 14, 29, 1, 124, 4, 59]), // 2024-02-29 14:30:05 (leap)
            (1_735_603_200, [0, 0, 0, 31, 11, 124, 2, 365]), // 2024-12-31 00:00:00 (leap day 365)
            (4_107_542_400, [0, 0, 0, 1, 2, 200, 1, 59]), // 2100-03-01 00:00:00 (100-yr non-leap)
            (-58_038_300, [0, 15, 6, 29, 1, 68, 4, 59]), // 1968-02-29 06:15:00 (pre-epoch leap)
        ];

        for &(ts, expected) in cases {
            assert_eq!(
                qtime_from_unix_secs(ts),
                qtime_tuple(expected),
                "civil breakdown mismatch for unix timestamp {ts}"
            );
        }
    }

    #[test]
    fn ui_real_time_syscall_populates_qtime_struct() {
        // Syscall 64 (UI_REAL_TIME): NULL pointer returns unix seconds without mutating memory.
        let mut host = UiVmHost::new();
        let mut image = vec![0x5A_u8; 256];
        let mask = 0xff_u32;
        let ts_null = call_sys(&mut host, &mut image, mask, &[64, 0]);
        assert_ne!(
            ts_null, 0,
            "UI_REAL_TIME(NULL) must return non-zero timestamp"
        );
        assert_eq!(image[64], 0x5A, "UI_REAL_TIME(NULL) must not write memory");

        // Syscall 64 with valid qtime_t pointer populates all 9 little-endian i32 fields.
        let ts = call_sys(&mut host, &mut image, mask, &[64, 64]);
        assert!(
            ts > 1_500_000_000,
            "UI_REAL_TIME timestamp should be modern: {ts}"
        );
        let second = read_le_i32(&image, 64);
        let minute = read_le_i32(&image, 68);
        let hour = read_le_i32(&image, 72);
        let day_of_month = read_le_i32(&image, 76);
        let month_index = read_le_i32(&image, 80);
        let year_offset = read_le_i32(&image, 84);
        let weekday = read_le_i32(&image, 88);
        let day_of_year = read_le_i32(&image, 92);
        let is_dst = read_le_i32(&image, 96);
        assert!((0..=59).contains(&second), "tm_sec in 0..=59: {second}");
        assert!((0..=59).contains(&minute), "tm_min in 0..=59: {minute}");
        assert!((0..=23).contains(&hour), "tm_hour in 0..=23: {hour}");
        assert!(
            (1..=31).contains(&day_of_month),
            "tm_mday in 1..=31: {day_of_month}"
        );
        assert!(
            (0..=11).contains(&month_index),
            "tm_mon in 0..=11: {month_index}"
        );
        assert!(year_offset >= 120, "tm_year >= 2020 - 1900: {year_offset}");
        assert!((0..=6).contains(&weekday), "tm_wday in 0..=6: {weekday}");
        assert!(
            (0..=365).contains(&day_of_year),
            "tm_yday in 0..=365: {day_of_year}"
        );
        assert_eq!(is_dst, 0, "UTC tm_isdst must be 0");
        assert_eq!(
            image[64 + QTIME_STRUCT_SIZE],
            0x5A,
            "bytes past qtime_t (36 bytes) must remain untouched"
        );
    }

    #[test]
    fn ui_memory_remaining_and_remap_shader_syscalls() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 512];
        let mask = 0x1ff_u32;

        // Syscall 52: UI_MEMORY_REMAINING returns 64 MiB (above Q3 LOW_MEMORY 5 MiB).
        let mem = call_sys(&mut host, &mut image, mask, &[52]);
        assert_eq!(
            mem, DEFAULT_UI_MEMORY_REMAINING,
            "UI_MEMORY_REMAINING must return 64 MiB"
        );
        assert!(
            mem > 5 * 1024 * 1024,
            "UI_MEMORY_REMAINING must exceed LOW_MEMORY (5 MiB)"
        );

        // Syscall 80: UI_R_REMAP_SHADER queues (old, new, time_offset) and drains cleanly.
        let old_ptr = write_test_cstr(&mut image, 32, "textures/base_wall/metaltech");
        let new_ptr = write_test_cstr(&mut image, 128, "textures/sfx/portal");
        let time_ptr = write_test_cstr(&mut image, 224, "12.5");
        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[80, old_ptr, new_ptr, time_ptr]
            ),
            0,
            "UI_R_REMAP_SHADER returns 0"
        );
        // Empty old or new shader is safely ignored.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[80, 0, new_ptr, time_ptr]),
            0,
            "UI_R_REMAP_SHADER with NULL old shader returns 0"
        );
        assert_eq!(
            host.drain_shader_remaps(),
            vec![(
                "textures/base_wall/metaltech".to_owned(),
                "textures/sfx/portal".to_owned(),
                "12.5".to_owned(),
            )],
            "drain_shader_remaps returns queued remap entry"
        );
        assert!(
            host.drain_shader_remaps().is_empty(),
            "drain_shader_remaps clears queue"
        );
    }

    #[test]
    fn ui_cinematic_syscalls_manage_handles_extents_and_lifecycle() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 1024];
        let mask = 0x3ff_u32;

        // Play bare cinematic name -> normalized to `video/idlogo.roq` on handle 1.
        let name1 = write_test_cstr(&mut image, 32, "idlogo.roq");
        let h1 = call_sys(
            &mut host,
            &mut image,
            mask,
            &[75, name1, 10, 20, 320, 240, CIN_LOOP | CIN_SILENT],
        );
        assert_eq!(h1, 1, "first UI_CIN_PLAYCINEMATIC handle must be 1");
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[77, h1]),
            FMV_PLAY,
            "UI_CIN_RUNCINEMATIC reports FMV_PLAY for active slot"
        );

        // Non-system duplicate play returns the existing handle rather than leaking slots.
        let h1_dup = call_sys(
            &mut host,
            &mut image,
            mask,
            &[75, name1, 0, 0, 0, 0, CIN_LOOP | CIN_SILENT],
        );
        assert_eq!(
            h1_dup, h1,
            "duplicate non-system play reuses existing handle"
        );

        // Update extents (79) and draw (78).
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[79, h1, 50, 60, 400, 300]),
            0,
            "UI_CIN_SETEXTENTS returns 0"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[78, h1]),
            0,
            "UI_CIN_DRAWCINEMATIC returns 0"
        );
        let slot1 = host.cinematic(h1).expect("slot 1 present");
        assert_eq!(slot1.name, "video/idlogo.roq");
        assert_eq!((slot1.x, slot1.y, slot1.w, slot1.h), (50, 60, 400, 300));
        assert_eq!(slot1.flags, CIN_LOOP | CIN_SILENT);
        assert_eq!(slot1.status, FMV_PLAY);
        assert_eq!(slot1.drawn_frames, 1);

        // Fill remaining 15 slots (`2..=16`); 17th must return -1.
        for idx in 2..=MAX_UI_CINEMATIC_HANDLES {
            let p = write_test_cstr(&mut image, 128, &format!("video/clip{idx}.roq"));
            let handle = call_sys(
                &mut host,
                &mut image,
                mask,
                &[75, p, 0, 0, 64, 64, CIN_SILENT],
            );
            assert_eq!(
                handle,
                i32::try_from(idx).unwrap_or(0),
                "allocated sequential handle {idx}"
            );
        }
        let overflow_name = write_test_cstr(&mut image, 128, "video/overflow.roq");
        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[75, overflow_name, 0, 0, 64, 64, CIN_SILENT]
            ),
            -1,
            "17th concurrent cinematic must fail with -1"
        );
        assert_eq!(
            host.active_cinematics().len(),
            MAX_UI_CINEMATIC_HANDLES,
            "all 16 slots active"
        );

        // Stop handle 1 -> transitions to FMV_EOF and allows slot reuse.
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[76, h1]),
            FMV_EOF,
            "UI_CIN_STOPCINEMATIC returns FMV_EOF"
        );
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[77, h1]),
            FMV_EOF,
            "UI_CIN_RUNCINEMATIC returns FMV_EOF after stop"
        );
        let reused = call_sys(
            &mut host,
            &mut image,
            mask,
            &[75, overflow_name, 0, 0, 128, 96, CIN_SILENT],
        );
        assert_eq!(reused, 1, "stopped slot 1 is reused on next PlayCinematic");
        assert_eq!(
            host.cinematic(reused).map(|s| s.name.as_str()),
            Some("video/overflow.roq")
        );
    }

    fn build_test_pk3(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central = Vec::new();
        let mut count = 0_u16;
        for &(name, data) in entries {
            let offset = u32::try_from(zip.len()).expect("zip offset fits u32");
            let mut crc = 0xffff_ffff_u32;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            crc = !crc;
            let len = u32::try_from(data.len()).expect("entry len fits u32");
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

            zip.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            zip.extend_from_slice(&20_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&len.to_le_bytes());
            zip.extend_from_slice(&len.to_le_bytes());
            zip.extend_from_slice(&name_len.to_le_bytes());
            zip.extend_from_slice(&0_u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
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
    fn ui_pc_syscalls_load_and_tokenize_menu_script_via_pakset() {
        use std::fs;

        use crate::ui_pc::{TT_NAME, TT_NUMBER, TT_PUNCTUATION, TT_STRING};

        let unique = format!(
            "ioq3_ui_pc_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let tmp_dir = std::env::temp_dir().join(unique);
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).expect("create temp pak dir");
        let pk3_bytes = build_test_pk3(&[
            (
                "ui/menudef.h",
                b"#define ITEM_TYPE_BUTTON 1\n#define WINDOW_STYLE_FILLED 1\n",
            ),
            (
                "ui/sample.menu",
                b"#include \"ui/menudef.h\"\n#define MENU_NAME \"team_main\"\n{\n  menuDef {\n    name MENU_NAME\n    type ITEM_TYPE_BUTTON\n    #ifdef MISSIONPACK\n    style WINDOW_STYLE_FILLED\n    #endif\n  }\n}\n",
            ),
        ]);
        fs::write(tmp_dir.join("pak0.pk3"), pk3_bytes).expect("write test pak0.pk3");

        let paks = PakSet::open(&tmp_dir).expect("open temp pakset");
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 8_192];
        let mask = 0x1fff_u32;

        let call_with_paks = |h: &mut UiVmHost, img: &mut [u8], args: &[i32]| -> i32 {
            let mut parms = [0_i32; 16];
            for (dst, &src) in parms.iter_mut().zip(args.iter()) {
                *dst = src;
            }
            h.syscall(&mut parms, img, mask, Some(&paks))
        };

        // Syscall 57: UI_PC_ADD_GLOBAL_DEFINE("MISSIONPACK")
        let def_ptr = write_test_cstr(&mut image, 64, "MISSIONPACK");
        assert_eq!(
            call_with_paks(&mut host, &mut image, &[57, def_ptr]),
            1,
            "UI_PC_ADD_GLOBAL_DEFINE succeeds"
        );

        // Syscall 58: UI_PC_LOAD_SOURCE("ui/sample.menu")
        let path_ptr = write_test_cstr(&mut image, 128, "ui/sample.menu");
        let handle = call_with_paks(&mut host, &mut image, &[58, path_ptr]);
        assert_eq!(handle, 1, "UI_PC_LOAD_SOURCE returns handle 1");

        // Syscall 60: UI_PC_READ_TOKEN reads every expanded token into pc_token_t at offset 1024.
        let token_buf_addr = 1_024_i32;
        let mut observed = Vec::new();
        while call_with_paks(&mut host, &mut image, &[60, handle, token_buf_addr]) == 1 {
            let tok_type = read_le_i32(&image, 1_024);
            let tok_int = read_le_i32(&image, 1_032);
            let token_text = read_cstr(&image, token_buf_addr + 16, mask);
            observed.push((tok_type, tok_int, token_text));
        }

        assert_eq!(
            observed,
            vec![
                (TT_PUNCTUATION, 0, "{".to_owned()),
                (TT_NAME, 0, "menuDef".to_owned()),
                (TT_PUNCTUATION, 0, "{".to_owned()),
                (TT_NAME, 0, "name".to_owned()),
                (TT_STRING, 0, "team_main".to_owned()),
                (TT_NAME, 0, "type".to_owned()),
                (TT_NUMBER, 1, "1".to_owned()),
                (TT_NAME, 0, "style".to_owned()),
                (TT_NUMBER, 1, "1".to_owned()),
                (TT_PUNCTUATION, 0, "}".to_owned()),
                (TT_PUNCTUATION, 0, "}".to_owned()),
            ],
            "UI_PC_READ_TOKEN must expand #include, #define, and #ifdef global define"
        );

        // Syscall 61: UI_PC_SOURCE_FILE_AND_LINE
        assert_eq!(
            call_with_paks(&mut host, &mut image, &[61, handle, 256, 512]),
            1,
            "UI_PC_SOURCE_FILE_AND_LINE succeeds for open handle"
        );
        assert_eq!(read_cstr(&image, 256, mask), "ui/sample.menu");

        // Syscall 59: UI_PC_FREE_SOURCE
        assert_eq!(
            call_with_paks(&mut host, &mut image, &[59, handle]),
            1,
            "UI_PC_FREE_SOURCE returns 1"
        );
        assert_eq!(
            call_with_paks(&mut host, &mut image, &[59, handle]),
            0,
            "double UI_PC_FREE_SOURCE returns 0"
        );
        assert!(
            host.unhandled.is_empty(),
            "UI_PC_* syscalls must not be marked unhandled: {:?}",
            host.unhandled
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn ui_scene_poly_and_light_syscalls_record_geometry_and_lights() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 1024];
        let mask = 0x3ff_u32;

        // Write 3 polyVert_t records (24 bytes each) at offset 64.
        let verts_base = 64_usize;
        let expected_verts = [
            UiPolyVert {
                xyz: [1.0, 2.0, 3.0],
                st: [0.0, 0.0],
                modulate: [255, 128, 64, 255],
            },
            UiPolyVert {
                xyz: [4.0, 5.0, 6.0],
                st: [1.0, 0.0],
                modulate: [200, 100, 50, 255],
            },
            UiPolyVert {
                xyz: [7.0, 8.0, 9.0],
                st: [0.5, 1.0],
                modulate: [10, 20, 30, 40],
            },
        ];
        for (idx, vert) in expected_verts.iter().enumerate() {
            let off = verts_base + idx * POLY_VERT_STRUCT_SIZE;
            image[off..off + 4].copy_from_slice(&vert.xyz[0].to_le_bytes());
            image[off + 4..off + 8].copy_from_slice(&vert.xyz[1].to_le_bytes());
            image[off + 8..off + 12].copy_from_slice(&vert.xyz[2].to_le_bytes());
            image[off + 12..off + 16].copy_from_slice(&vert.st[0].to_le_bytes());
            image[off + 16..off + 20].copy_from_slice(&vert.st[1].to_le_bytes());
            image[off + 20..off + 24].copy_from_slice(&vert.modulate);
        }
        assert_eq!(
            call_sys(&mut host, &mut image, mask, &[23, 7, 3, 64]),
            0,
            "UI_R_ADDPOLYTOSCENE returns 0"
        );
        let polys = host.drain_scene_polys();
        assert_eq!(polys.len(), 1, "one scene poly recorded");
        assert_eq!(polys[0].shader, 7);
        assert_eq!(polys[0].verts, expected_verts);

        // Write vec3_t light origin at offset 256 and invoke syscall 24 (UI_R_ADDLIGHTTOSCENE).
        let org_base = 256_usize;
        image[org_base..org_base + 4].copy_from_slice(&10.0_f32.to_le_bytes());
        image[org_base + 4..org_base + 8].copy_from_slice(&(-20.0_f32).to_le_bytes());
        image[org_base + 8..org_base + 12].copy_from_slice(&30.5_f32.to_le_bytes());
        assert_eq!(
            call_sys(
                &mut host,
                &mut image,
                mask,
                &[
                    24,
                    256,
                    f32_bits(250.0),
                    f32_bits(1.0),
                    f32_bits(0.5),
                    f32_bits(0.25),
                ]
            ),
            0,
            "UI_R_ADDLIGHTTOSCENE returns 0"
        );
        let lights = host.drain_scene_lights();
        assert_eq!(
            lights,
            vec![UiSceneLight {
                origin: [10.0, -20.0, 30.5],
                intensity: 250.0,
                rgb: [1.0, 0.5, 0.25],
            }],
            "scene light matches exact origin, intensity, and RGB"
        );
    }

    #[test]
    fn real_missionpack_menus_txt_parses_via_ui_pc_syscalls() {
        use std::path::Path;

        use ioq3_qcommon::pak::DEFAULT_BASEDIR;

        let Some(missionpack_dir) = Path::new(DEFAULT_BASEDIR)
            .parent()
            .map(|p| p.join("missionpack"))
        else {
            return;
        };
        if !missionpack_dir.is_dir() {
            eprintln!("skipping real missionpack test: missionpack directory missing");
            return;
        }
        let Ok(paks) = PakSet::open(&missionpack_dir) else {
            return;
        };
        if !paks.contains_file("ui/menus.txt") {
            return;
        }

        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 4_096];
        let mask = 0xfff_u32;

        let path_ptr = write_test_cstr(&mut image, 64, "ui/menus.txt");
        let mut parms = [0_i32; 16];
        parms[0] = 58;
        parms[1] = path_ptr;
        let handle = host.syscall(&mut parms, &mut image, mask, Some(&paks));
        assert!(handle >= 1, "UI_PC_LOAD_SOURCE must open ui/menus.txt");

        let mut menu_paths = Vec::new();
        let mut saw_load_menu = false;
        let tok_addr = 512_i32;
        loop {
            let mut read_parms = [0_i32; 16];
            read_parms[0] = 60;
            read_parms[1] = handle;
            read_parms[2] = tok_addr;
            if host.syscall(&mut read_parms, &mut image, mask, Some(&paks)) != 1 {
                break;
            }
            let text = read_cstr(&image, tok_addr + 16, mask);
            if text.eq_ignore_ascii_case("loadMenu") {
                saw_load_menu = true;
            } else if saw_load_menu
                && Path::new(&text)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("menu"))
            {
                menu_paths.push(text);
                saw_load_menu = false;
            }
        }
        assert!(
            menu_paths.iter().any(|p| p == "ui/main.menu")
                && menu_paths.iter().any(|p| p == "ui/joinserver.menu"),
            "missionpack ui/menus.txt should list main.menu and joinserver.menu, got {menu_paths:?}"
        );

        let mut free_parms = [0_i32; 16];
        free_parms[0] = 59;
        free_parms[1] = handle;
        assert_eq!(
            host.syscall(&mut free_parms, &mut image, mask, Some(&paks)),
            1,
            "UI_PC_FREE_SOURCE frees ui/menus.txt handle"
        );
    }

    #[test]
    fn ui_fs_getfilelist_modlist_writes_dir_and_description_pairs() {
        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let root = std::env::temp_dir().join(format!(
            "ioq3_ui_modlist_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&root);
        let baseq3 = root.join("baseq3");
        let cpma = root.join("cpma");
        let osp = root.join("osp");
        let docs = root.join("docs");
        for dir in [&baseq3, &cpma, &osp, &docs] {
            std::fs::create_dir_all(dir).expect("create dir");
        }
        std::fs::write(baseq3.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write baseq3 pak0");
        std::fs::write(cpma.join("z-cpma.pk3"), EMPTY_ZIP_EOCD).expect("write cpma pk3");
        std::fs::write(cpma.join("description.txt"), b"Challenge ProMode Arena\n")
            .expect("write cpma description");
        std::fs::write(osp.join("z-osp.pk3"), EMPTY_ZIP_EOCD).expect("write osp pk3");
        std::fs::write(docs.join("readme.txt"), b"ignored").expect("write docs readme");

        let paks = PakSet::open(&baseq3).expect("open baseq3 pak set");
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 4096];
        let mask = u32::try_from(image.len() - 1).expect("mask");

        let write_input = |buf: &mut [u8], offset: usize, text: &str| {
            let bytes = text.as_bytes();
            buf[offset..offset + bytes.len()].copy_from_slice(bytes);
            buf[offset + bytes.len()] = 0;
        };
        write_input(&mut image, 64, "$modlist");
        write_input(&mut image, 128, "");

        let mut parms = [0_i32; 16];
        parms[0] = 17; // UI_FS_GETFILELIST
        parms[1] = 64; // dir = "$modlist"
        parms[2] = 128; // ext = ""
        parms[3] = 256; // listbuf
        parms[4] = 512; // bufsize
        let count = host.syscall(&mut parms, &mut image, mask, Some(&paks));
        assert_eq!(count, 2, "must return count of sibling mods (cpma, osp)");

        // Parse pairs exactly like `UI_Mods_LoadMods` (`code/q3_ui/ui_mods.c`).
        let mut cursor = 256_i32;
        let mut pairs = Vec::new();
        for _ in 0..count {
            let dir_name = read_cstr(&image, cursor, mask);
            cursor += i32::try_from(dir_name.len() + 1).expect("dir len");
            let desc = read_cstr(&image, cursor, mask);
            cursor += i32::try_from(desc.len() + 1).expect("desc len");
            pairs.push((dir_name, desc));
        }
        assert_eq!(
            pairs,
            vec![
                ("cpma".to_owned(), "Challenge ProMode Arena".to_owned()),
                ("osp".to_owned(), "osp".to_owned()),
            ]
        );

        // Tight buffer only fitting the first pair must return 1 without truncating mid-pair.
        let first_pair_bytes = "cpma\0Challenge ProMode Arena\0".len();
        write_input(&mut image, 64, "$MODLIST");
        parms[3] = 1024;
        parms[4] = i32::try_from(first_pair_bytes + 3).expect("tight cap");
        let tight_count = host.syscall(&mut parms, &mut image, mask, Some(&paks));
        assert_eq!(tight_count, 1, "tight buffer must fit only complete pairs");
        assert_eq!(read_cstr(&image, 1024, mask), "cpma");
        assert_eq!(read_cstr(&image, 1024 + 5, mask), "Challenge ProMode Arena");

        let _ = std::fs::remove_dir_all(&root);
    }

    fn put_ne_i32(buf: &mut [u8], off: usize, val: i32) {
        buf[off..off + 4].copy_from_slice(&val.to_ne_bytes());
    }

    fn put_ne_f32(buf: &mut [u8], off: usize, val: f32) {
        buf[off..off + 4].copy_from_slice(&val.to_ne_bytes());
    }

    fn write_test_ref_entity(
        image: &mut [u8],
        ent_base: usize,
        h_model: i32,
        h_skin: i32,
        h_shader: i32,
    ) {
        put_ne_i32(image, ent_base, 0); // reType = RT_MODEL
        put_ne_i32(image, ent_base + 4, 0x00c0); // RF_LIGHTING_ORIGIN | RF_NOSHADOW
        put_ne_i32(image, ent_base + 8, h_model);
        put_ne_f32(image, ent_base + 12, 80.0); // lightingOrigin.x
        put_ne_f32(image, ent_base + 24, 1.5); // shadowPlane
        put_ne_f32(image, ent_base + 32, 1.0); // axis[0][1]
        put_ne_f32(image, ent_base + 40, -1.0); // axis[1][0]
        put_ne_f32(image, ent_base + 60, 1.0); // axis[2][2]
        put_ne_i32(image, ent_base + 64, 1); // nonNormalizedAxes
        put_ne_f32(image, ent_base + 68, 95.0); // origin.x
        put_ne_f32(image, ent_base + 72, 2.0); // origin.y
        put_ne_f32(image, ent_base + 76, -4.0); // origin.z
        put_ne_i32(image, ent_base + 80, 14); // frame
        put_ne_f32(image, ent_base + 84, 94.0); // oldorigin.x
        put_ne_i32(image, ent_base + 96, 13); // oldframe
        put_ne_f32(image, ent_base + 100, 0.25); // backlerp
        put_ne_i32(image, ent_base + 104, 2); // skinNum
        put_ne_i32(image, ent_base + 108, h_skin); // customSkin
        put_ne_i32(image, ent_base + 112, h_shader); // customShader
        image[ent_base + 116..ent_base + 120].copy_from_slice(&[255, 128, 64, 200]);
        put_ne_f32(image, ent_base + 120, 0.5); // shaderTexCoord[0]
        put_ne_f32(image, ent_base + 124, 0.75); // shaderTexCoord[1]
        put_ne_f32(image, ent_base + 128, 3.5); // shaderTime
        put_ne_f32(image, ent_base + 132, 10.0); // radius
        put_ne_f32(image, ent_base + 136, 45.0); // rotation
    }

    fn write_test_ref_def(image: &mut [u8], rd_base: usize) {
        put_ne_i32(image, rd_base, 400);
        put_ne_i32(image, rd_base + 4, 72);
        put_ne_i32(image, rd_base + 8, 240);
        put_ne_i32(image, rd_base + 12, 360);
        put_ne_f32(image, rd_base + 16, 33.0);
        put_ne_f32(image, rd_base + 20, 48.0);
        put_ne_f32(image, rd_base + 24, 1.0);
        put_ne_f32(image, rd_base + 36, 1.0);
        put_ne_f32(image, rd_base + 52, 1.0);
        put_ne_f32(image, rd_base + 68, 1.0);
        put_ne_i32(image, rd_base + 72, 4200);
        put_ne_i32(image, rd_base + 76, 1); // RDF_NOWORLDMODEL
    }

    #[test]
    fn scene_syscalls_capture_full_refdef_refentity_lights_skins_and_draw_order() {
        let mut host = UiVmHost::new();
        let mut image = vec![0_u8; 4096];
        let mask = 0xfff_u32;

        // Register model + deduplicated skin (separate 1-based namespaces).
        let model_ptr = write_test_cstr(&mut image, 64, "models/players/sarge/lower.md3");
        let skin_ptr = write_test_cstr(&mut image, 128, "models/players/sarge/lower_default.skin");
        let skin_dup_ptr = write_test_cstr(
            &mut image,
            192,
            "MODELS\\PLAYERS\\SARGE\\LOWER_DEFAULT.SKIN",
        );
        let shader_ptr = write_test_cstr(&mut image, 256, "menuback");

        let h_model = call_sys(&mut host, &mut image, mask, &[18, model_ptr]);
        let h_skin = call_sys(&mut host, &mut image, mask, &[19, skin_ptr]);
        let h_skin_dup = call_sys(&mut host, &mut image, mask, &[19, skin_dup_ptr]);
        let h_shader = call_sys(&mut host, &mut image, mask, &[20, shader_ptr]);
        assert_eq!(h_model, 1, "first model handle must be 1");
        assert_eq!(h_skin, 1, "first skin handle must be 1");
        assert_eq!(h_skin_dup, 1, "duplicate skin path must return same handle");
        assert_eq!(
            host.skin_name(h_skin),
            Some("models/players/sarge/lower_default.skin"),
            "skin_name must resolve 1-based skin handle"
        );
        assert_eq!(host.skin_name(0), None, "handle 0 is invalid");

        // Emit one 2D draw before the 3D scene to verify `draw_order_index == 1`.
        let _ = call_sys(
            &mut host,
            &mut image,
            mask,
            &[
                27,
                f32_bits(0.0),
                f32_bits(0.0),
                f32_bits(640.0),
                f32_bits(480.0),
                f32_bits(0.0),
                f32_bits(0.0),
                f32_bits(1.0),
                f32_bits(1.0),
                h_shader,
            ],
        );

        // Clear scene, populate a full `refEntity_t` at offset 512, add a light, and render.
        let _ = call_sys(&mut host, &mut image, mask, &[21]);
        write_test_ref_entity(&mut image, 512, h_model, h_skin, h_shader);
        let _ = call_sys(&mut host, &mut image, mask, &[22, 512]);

        let light_base = 768_usize;
        put_ne_f32(&mut image, light_base, -10.0);
        put_ne_f32(&mut image, light_base + 4, 100.0);
        put_ne_f32(&mut image, light_base + 8, 96.0);
        let _ = call_sys(
            &mut host,
            &mut image,
            mask,
            &[
                24,
                768,
                f32_bits(500.0),
                f32_bits(1.0),
                f32_bits(0.5),
                f32_bits(0.25),
            ],
        );

        write_test_ref_def(&mut image, 1024);
        let _ = call_sys(&mut host, &mut image, mask, &[25, 1024]);

        assert_eq!(host.entity_model, Some(h_model), "entity_model preserved");
        assert_eq!(host.scene_cmds.len(), 1, "one scene cmd captured");
        let cmd = &host.scene_cmds[0];
        assert_eq!(cmd.draw_order_index, 1, "scene interleaved after draw 0");
        assert_eq!(
            (
                cmd.refdef.x,
                cmd.refdef.y,
                cmd.refdef.width,
                cmd.refdef.height
            ),
            (400, 72, 240, 360),
            "refdef viewport captured"
        );
        assert_eq!(cmd.refdef.time, 4200, "refdef time captured");
        assert_eq!(cmd.refdef.rdflags, 1, "refdef rdflags captured");
        assert_eq!(cmd.entities.len(), 1, "one entity captured");
        let ent = &cmd.entities[0];
        assert_eq!(ent.h_model, h_model, "entity h_model");
        assert_eq!(ent.custom_skin, h_skin, "entity custom_skin");
        assert_eq!(ent.origin, [95.0, 2.0, -4.0], "entity origin");
        assert_eq!(ent.frame, 14, "entity frame");
        assert_eq!(ent.oldframe, 13, "entity oldframe");
        assert!((ent.backlerp - 0.25).abs() < 1e-6, "entity backlerp");
        assert_eq!(ent.shader_rgba, [255, 128, 64, 200], "entity shader_rgba");
        assert_eq!(cmd.lights.len(), 1, "one light captured");
        assert_eq!(cmd.lights[0].origin, [-10.0, 100.0, 96.0], "light origin");
    }

    #[test]
    fn real_ui_qvm_lerp_tag_model_bounds_and_player_settings_3d_scene() {
        let Some(mut runtime) = open_real_ui_qvm_for_connect_test() else {
            return;
        };

        // 1. Direct verification of UI_R_MODELBOUNDS (56) and UI_CM_LERPTAG (29) on sarge lower.md3.
        let paks = runtime.paks.as_pak_set();
        let mut scratch = vec![0_u8; 4096];
        let mask = 0xfff_u32;
        let model_ptr = write_test_cstr(&mut scratch, 64, "models/players/sarge/lower.md3");
        let tag_ptr = write_test_cstr(&mut scratch, 128, "tag_torso");
        let mut reg_parms = [0_i32; 16];
        reg_parms[0] = 18;
        reg_parms[1] = model_ptr;
        let lower_handle = runtime
            .host
            .syscall(&mut reg_parms, &mut scratch, mask, Some(paks));
        assert!(lower_handle > 0, "lower.md3 must register cleanly");

        let mut bounds_parms = [0_i32; 16];
        bounds_parms[0] = 56;
        bounds_parms[1] = lower_handle;
        bounds_parms[2] = 256;
        bounds_parms[3] = 288;
        let _ = runtime
            .host
            .syscall(&mut bounds_parms, &mut scratch, mask, Some(paks));
        let mins = [
            read_le_f32(&scratch, 256),
            read_le_f32(&scratch, 260),
            read_le_f32(&scratch, 264),
        ];
        let maxs = [
            read_le_f32(&scratch, 288),
            read_le_f32(&scratch, 292),
            read_le_f32(&scratch, 296),
        ];
        assert!(
            maxs[2] > mins[2],
            "UI_R_MODELBOUNDS must populate non-empty MD3 bounds, got mins={mins:?} maxs={maxs:?}"
        );

        let mut lerp_parms = [0_i32; 16];
        lerp_parms[0] = 29;
        lerp_parms[1] = 512;
        lerp_parms[2] = lower_handle;
        lerp_parms[3] = 0;
        lerp_parms[4] = 1;
        lerp_parms[5] = f32_bits(0.5);
        lerp_parms[6] = tag_ptr;
        let found = runtime
            .host
            .syscall(&mut lerp_parms, &mut scratch, mask, Some(paks));
        assert_eq!(found, 1, "UI_CM_LERPTAG must find tag_torso on lower.md3");
        let axis_norm_sq = read_le_f32(&scratch, 524).powi(2)
            + read_le_f32(&scratch, 528).powi(2)
            + read_le_f32(&scratch, 532).powi(2);
        assert!(
            (axis_norm_sq - 1.0).abs() < 1e-3,
            "UI_CM_LERPTAG axis[0] must be normalized, got norm^2={axis_norm_sq}"
        );

        // 2. Navigate real vm/ui.qvm: Main Menu -> Setup -> Player and inspect emitted 3D scene.
        runtime.host.set_cvar_from_string("model", "sarge");
        runtime.host.set_cvar_from_string("headmodel", "sarge");
        assert_eq!(runtime.set_active_menu(1), Ok(0));
        assert_eq!(runtime.refresh(1_000), Ok(0));
        assert!(
            !runtime.host.scene_cmds.is_empty(),
            "Main Menu must emit banner5.md3 UiRenderSceneCmd"
        );

        for step in 0..2 {
            assert_eq!(runtime.key_event(133, 1), Ok(0));
            assert_eq!(runtime.key_event(133, 0), Ok(0));
            assert_eq!(runtime.refresh(1_050 + step * 32), Ok(0));
        }
        assert_eq!(runtime.key_event(13, 1), Ok(0));
        assert_eq!(runtime.key_event(13, 0), Ok(0));
        assert_eq!(runtime.refresh(1_200), Ok(0));
        assert_eq!(runtime.key_event(13, 1), Ok(0));
        assert_eq!(runtime.key_event(13, 0), Ok(0));
        assert_eq!(runtime.refresh(1_400), Ok(0));

        assert!(
            runtime.host.unhandled.is_empty(),
            "Player Settings must have zero unhandled syscalls, got {:?}",
            runtime.host.unhandled
        );
        assert!(
            !runtime.host.scene_cmds.is_empty(),
            "Player Settings must emit 3D player model scene"
        );
        let scene = &runtime.host.scene_cmds[0];
        assert!(
            scene.entities.len() >= 4,
            "expected legs + torso + head + weapon entities, got {}",
            scene.entities.len()
        );
        assert!(
            scene
                .entities
                .iter()
                .filter(|e| runtime.host.skin_name(e.custom_skin).is_some())
                .count()
                >= 3,
            "legs, torso, and head must carry valid registered skin handles"
        );
    }
}
