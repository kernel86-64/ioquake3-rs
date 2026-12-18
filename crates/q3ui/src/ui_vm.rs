//! Runtime for the original `vm/ui.qvm` bytecode using the Rust QVM interpreter.
//!
//! The host implements the `UI_*` syscall surface needed to initialize the
//! original Quake III UI QVM, open menus, refresh/draw and handle basic input.
//! This allows running the genuine `q3_ui` bytecode side-by-side with the
//! native Rust `q3_ui` port.

use std::collections::{HashMap, HashSet};

use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::vm::{Vm, VmError};

use crate::server_browser::{
    DEFAULT_MAX_PING_MS, ServerBrowserState, ServerVisibility, StatusBufferMode,
};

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
    pub fonts: Vec<String>,
    pub draws: Vec<DrawCall>,
    pub render_scenes: usize,
    pub sounds_played: Vec<(i32, i32)>,
    pub catcher: i32,
    pub overstrike: i32,
    pub time_ms: i32,
    pub vid_width: i32,
    pub vid_height: i32,
    pub argv: Vec<Vec<u8>>,
    pub unhandled: Vec<i32>,
    pub keys_down: HashSet<i32>,
    pub entity_model: Option<i32>,
    pub server_browser: ServerBrowserState,
    cvar_handles: HashMap<i32, String>,
    dirty_cvars: Vec<String>,
    next_cvar_handle: i32,
    files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
    next_shader: i32,
    sound_handles: HashMap<String, i32>,
    pending_local_sounds: Vec<(String, i32)>,
    pending_background_tracks: Vec<UiBackgroundTrackEvent>,
    next_model: i32,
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
        178 => "MOUSE1".to_string(),
        179 => "MOUSE2".to_string(),
        180 => "MOUSE3".to_string(),
        181 => "MOUSE4".to_string(),
        182 => "MOUSE5".to_string(),
        183 => "MWHEELDOWN".to_string(),
        184 => "MWHEELUP".to_string(),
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
            vid_width: 640,
            vid_height: 480,
            next_cvar_handle: 1,
            next_file_handle: 1,
            next_shader: 1,
            next_model: 1,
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
            .get("cl_maxPing")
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
        self.set_cvar_with_origin(name.to_string(), value.to_string(), CvarWriteOrigin::Host);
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

    /// Drain queued `UI_S_STARTLOCALSOUND` calls as `(sound_path, channel_num)` pairs.
    pub fn take_pending_local_sounds(&mut self) -> Vec<(String, i32)> {
        std::mem::take(&mut self.pending_local_sounds)
    }

    /// Drain queued `UI_S_STARTBACKGROUNDTRACK` / `UI_S_STOPBACKGROUNDTRACK` calls.
    pub fn take_pending_background_tracks(&mut self) -> Vec<UiBackgroundTrackEvent> {
        std::mem::take(&mut self.pending_background_tracks)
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

    fn set_cvar_with_origin(&mut self, name: String, value: String, origin: CvarWriteOrigin) {
        let parsed_float = value.trim().parse::<f32>().unwrap_or(0.0);
        let parsed_int = parse_cvar_int(&value);
        if origin == CvarWriteOrigin::Vm {
            self.dirty_cvars.push(name.clone());
        }
        self.cvars.insert(
            name,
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

    #[expect(
        clippy::match_same_arms,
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
                0
            }
            22 => {
                if parms[1] != 0 {
                    let base = masked(parms[1], mask);
                    if let Some(bytes) = image.get(base + 8..base + 12) {
                        let handle = i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                        self.entity_model = Some(handle);
                    }
                }
                0
            }
            17 | 23 | 24 | 28 | 35 | 45 | 56 | 64 | 71 | 72 | 76..=80 | 87 | 88 => 0,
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
            75 => -1,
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
            34 => {
                write_str(image, parms[2], mask, parms[3], "");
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
                self.set_cvar_with_origin(name, value, CvarWriteOrigin::Vm);
                0
            }
            4 => {
                let name = read_cstr(image, parms[1], mask);
                f32_bits(self.cvars.get(&name).map_or(0.0, |c| c.value))
            }
            5 => {
                let name = read_cstr(image, parms[1], mask);
                let value = self
                    .cvars
                    .get(&name)
                    .map_or(String::new(), |c| c.string.clone());
                write_str(image, parms[2], mask, parms[3], &value);
                0
            }
            6 => {
                let name = read_cstr(image, parms[1], mask);
                let raw = bits_f32(parms[2]);
                let normalized = if raw == 0.0 { 0.0 } else { raw };
                self.set_cvar_with_origin(name, normalized.to_string(), CvarWriteOrigin::Vm);
                0
            }
            7 => {
                let name = read_cstr(image, parms[1], mask);
                self.cvars.remove(&name);
                0
            }
            8 => {
                let name = read_cstr(image, parms[1], mask);
                if !self.cvars.contains_key(&name) {
                    let value = read_cstr(image, parms[2], mask);
                    self.set_cvar_with_origin(name, value, CvarWriteOrigin::Vm);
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
            18 => {
                let name = read_cstr(image, parms[1], mask);
                self.models.push(name);
                let h = self.next_model;
                self.next_model = self.next_model.saturating_add(1);
                h
            }
            19 => {
                let h = self.next_model;
                self.next_model = self.next_model.saturating_add(1);
                h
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
            42 => {
                write_str(image, parms[1], mask, parms[2], "");
                0
            }
            43 => {
                if parms[1] == 0 {
                    return 0;
                }
                let base = masked(parms[1], mask);
                if base + 11_332 <= image.len() {
                    image[base..base + 11_332].fill(0);
                    image[base + 11_288..base + 11_292].copy_from_slice(&0_i32.to_ne_bytes());
                    image[base + 11_304..base + 11_308]
                        .copy_from_slice(&self.vid_width.to_ne_bytes());
                    image[base + 11_308..base + 11_312]
                        .copy_from_slice(&self.vid_height.to_ne_bytes());
                }
                0
            }
            44 => {
                if parms[1] == 0 {
                    return 0;
                }
                let base = masked(parms[1], mask);
                if let Some(slice) = image.get_mut(base..base.saturating_add(3_084)) {
                    slice.fill(0);
                }
                0
            }
            50 => {
                let name = read_cstr(image, parms[2], mask);
                let init = read_cstr(image, parms[3], mask);
                if !self.cvars.contains_key(&name) {
                    self.set_cvar_with_origin(name.clone(), init, CvarWriteOrigin::Vm);
                }
                let handle =
                    if let Some((h, _)) = self.cvar_handles.iter().find(|(_, n)| **n == name) {
                        *h
                    } else {
                        let h = self.next_cvar_handle;
                        self.next_cvar_handle = self.next_cvar_handle.saturating_add(1);
                        self.cvar_handles.insert(h, name.clone());
                        h
                    };
                if parms[1] != 0
                    && let Some(value) = self.cvars.get(&name)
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
            52 => 1024 * 1024,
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

/// Owns the UI QVM interpreter plus syscall host state.
#[derive(Debug)]
pub struct UiVmRuntime<'a> {
    pub vm: Vm,
    pub host: UiVmHost,
    paks: &'a PakSet,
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
            paks,
        })
    }

    /// Borrow the asset archive set used by the UI host.
    #[must_use]
    pub fn paks(&self) -> &'a PakSet {
        self.paks
    }

    /// Call `vmMain(command, args...)` with 12 argument words.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn call(&mut self, command: i32, args: &[i32; 12]) -> Result<i32, VmError> {
        let mask = self.vm.data_mask;
        let Self { vm, host, paks } = self;
        vm.call_mem(command, args, |parms, image| {
            host.syscall(parms, image, mask, Some(paks))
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
        self.host.draws.clear();
        self.host.entity_model = None;
        let mut args = [0_i32; 12];
        args[0] = realtime;
        self.call(5, &args)
    }

    /// Update the millisecond clock returned by `UI_MILLISECONDS`.
    pub fn set_time_ms(&mut self, time_ms: i32) {
        self.host.time_ms = time_ms;
    }

    /// Update the GL config dimensions used by `UI_GetGlconfig`.
    pub fn set_vid_size(&mut self, width: i32, height: i32) {
        self.host.vid_width = width;
        self.host.vid_height = height;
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
        let qvm = paks
            .read_file("vm/ui.qvm")
            .expect("read vm/ui.qvm")
            .expect("vm/ui.qvm missing");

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
}
