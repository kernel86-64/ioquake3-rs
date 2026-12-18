//! Client console model: scrollback, input editing, history, completion and
//! command/cvar dispatch. Rendering lives in the platform layer.
#![expect(
    unreachable_pub,
    reason = "the console API is consumed by the client binary root, not by other crates"
)]

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CvarSystem};

/// Default number of console columns.
pub const CONSOLE_COLUMNS: usize = 78;
/// Maximum number of input history entries retained.
pub const MAX_HISTORY: usize = 64;
/// Maximum number of bytes in the input line.
pub const MAX_INPUT_LEN: usize = 255;

const MAX_LINES: usize = 512;
const MIN_COLUMNS: usize = 20;
const MAX_COLUMNS: usize = 512;
const OPEN_FRAC: f32 = 0.5;

const KEY_TAB: i32 = 9;
const KEY_ENTER: i32 = 13;
const KEY_ESCAPE: i32 = 27;
const KEY_BACKSPACE: i32 = 127;
const KEY_UPARROW: i32 = 132;
const KEY_DOWNARROW: i32 = 133;
const KEY_LEFTARROW: i32 = 134;
const KEY_RIGHTARROW: i32 = 135;
const KEY_DEL: i32 = 140;
const KEY_PGDN: i32 = 141;
const KEY_PGUP: i32 = 142;
const KEY_HOME: i32 = 143;
const KEY_END: i32 = 144;
const KEY_KP_ENTER: i32 = 169;
const KEY_L: i32 = 108; // 'l'
const KEY_N: i32 = 110; // 'n'
const KEY_P: i32 = 112; // 'p'

const BUILTIN_COMMANDS: &[&str] = &[
    "addbot",
    "bind",
    "bindlist",
    "clear",
    "cmdlist",
    "connect",
    "cvarlist",
    "d1",
    "demo",
    "devmap",
    "disconnect",
    "echo",
    "exec",
    "exit",
    "gfxinfo",
    "give",
    "globalservers",
    "god",
    "in_restart",
    "kick",
    "kill",
    "localservers",
    "map",
    "messagemode",
    "messagemode2",
    "music",
    "nextdemo",
    "noclip",
    "ping",
    "print",
    "quit",
    "say",
    "say_team",
    "set",
    "seta",
    "sets",
    "setu",
    "snd_restart",
    "spdevmap",
    "spmap",
    "status",
    "stopdemo",
    "stopmusic",
    "toggle",
    "toggleconsole",
    "togglemenu",
    "unbind",
    "unbindall",
    "vid_restart",
    "writeconfig",
];

const DEFAULT_CVARS: &[(&str, &str)] = &[
    ("con_notifytime", "3"),
    ("con_notifylines", "3"),
    ("scr_conspeed", "3"),
    ("con_autoclear", "1"),
    ("con_scale", "1"),
    ("cg_fov", "90"),
    ("cg_drawStatus", "1"),
    ("cg_draw3dIcons", "1"),
    ("cg_drawIcons", "1"),
    ("cg_drawCrosshair", "4"),
    ("cg_crosshairSize", "24"),
    ("cg_crosshairHealth", "1"),
    ("cg_drawFPS", "0"),
    ("cg_drawTimer", "0"),
    ("fraglimit", "20"),
    ("cg_drawGun", "1"),
    ("cg_gunX", "0"),
    ("cg_gunY", "0"),
    ("cg_gunZ", "0"),
    ("cg_viewsize", "100"),
    ("cg_autoswitch", "1"),
    ("cg_simpleItems", "0"),
    ("cg_marks", "1"),
    ("cg_brassTime", "2500"),
    ("cg_drawCrosshairNames", "1"),
    ("cg_forceModel", "0"),
    ("cg_drawTeamOverlay", "0"),
    ("cg_shadows", "1"),
    ("sensitivity", "5"),
    ("m_pitch", "0.022"),
    ("m_yaw", "0.022"),
    ("m_filter", "0"),
    ("in_mouse", "1"),
    ("in_joystick", "0"),
    ("joy_threshold", "0.15"),
    ("cl_freelook", "1"),
    ("cl_run", "1"),
    ("cl_allowDownload", "0"),
    ("sv_allowDownload", "0"),
    ("r_mode", "3"),
    ("r_fullscreen", "0"),
    ("r_customwidth", "1600"),
    ("r_customheight", "1024"),
    ("r_colorbits", "0"),
    ("r_depthbits", "0"),
    ("r_stencilbits", "0"),
    ("r_texturebits", "0"),
    ("r_allowExtensions", "1"),
    ("r_ext_compressed_textures", "0"),
    ("r_detailtextures", "1"),
    ("r_picmip", "0"),
    ("r_vertexLight", "0"),
    ("r_lodBias", "0"),
    ("r_subdivisions", "4"),
    ("r_textureMode", "GL_LINEAR_MIPMAP_NEAREST"),
    ("r_dynamiclight", "1"),
    ("r_finish", "0"),
    ("r_swapInterval", "0"),
    ("r_overBrightBits", "0"),
    ("r_mapOverBrightBits", "2"),
    ("r_fastsky", "0"),
    ("r_gamma", "1"),
    ("s_volume", "0.8"),
    ("s_musicvolume", "0.25"),
    ("s_khz", "22"),
    ("s_sdlSpeed", "22050"),
    ("s_useOpenAL", "0"),
    ("s_doppler", "1"),
    ("rate", "25000"),
    ("cl_protocol", "68"),
    ("protocol", "68"),
    ("cl_maxPing", "800"),
    ("sv_master1", "master.ioquake3.org"),
    ("sv_master2", "master.quake3arena.com"),
    ("sv_master3", "master.maverickservers.com"),
    ("sv_master4", "master.q3retro.com"),
    ("sv_master5", ""),
    ("name", "UnnamedPlayer"),
    ("model", "sarge"),
    ("sv_cheats", "1"),
    ("timedemo", "0"),
];

/// One line of console scrollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLine {
    /// Raw line bytes (Quake color codes are preserved).
    pub text: Vec<u8>,
    /// Timestamp at which the line was printed, if it should be notified.
    pub notify_ms: Option<u32>,
}

#[derive(Debug)]
struct CompletionState {
    token_start: usize,
    matches: Vec<Vec<u8>>,
    index: Option<usize>,
    current: Vec<u8>,
}

/// Console model: scrollback, editing and command execution.
#[derive(Debug)]
pub struct ConsoleState {
    cmd: CmdSystem,
    cvars: CvarSystem,
    open: bool,
    display_frac: f32,
    final_frac: f32,
    columns: usize,
    input: Vec<u8>,
    cursor: usize,
    history: Vec<Vec<u8>>,
    history_pos: usize,
    history_draft: Vec<u8>,
    completion: Option<CompletionState>,
    scroll: usize,
    lines: Vec<ConsoleLine>,
    clock_ms: u32,
    quit_requested: bool,
    host_commands: Vec<String>,
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleState {
    /// Create a console with default cvars and an empty scrollback.
    #[must_use]
    pub fn new() -> Self {
        let mut cmd = CmdSystem::new();
        cmd.cbuf_init();
        let mut cvars = CvarSystem::new();
        cvars.init();
        for &(name, value) in DEFAULT_CVARS {
            let _ = cvars.get(Some(name.as_bytes()), Some(value.as_bytes()), CVAR_ARCHIVE);
        }
        Self {
            cmd,
            cvars,
            open: false,
            display_frac: 0.0,
            final_frac: 0.0,
            columns: CONSOLE_COLUMNS,
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            history_pos: 0,
            history_draft: Vec::new(),
            completion: None,
            scroll: 0,
            lines: Vec::new(),
            clock_ms: 0,
            quit_requested: false,
            host_commands: Vec::new(),
        }
    }

    /// Flip the console open or closed.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    /// Open the console (idempotent).
    pub fn open(&mut self) {
        if self.open {
            return;
        }
        self.open = true;
        self.final_frac = OPEN_FRAC;
        self.scroll = 0;
        self.history_pos = self.history.len();
        self.history_draft.clear();
        self.completion = None;
    }

    /// Close the console (idempotent). Clears the input when `con_autoclear`.
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.final_frac = 0.0;
        if self.cvar_int("con_autoclear") != 0 {
            self.input.clear();
            self.cursor = 0;
            self.completion = None;
        }
    }

    /// Whether the console is logically open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Advance the drop-down animation and notification clock.
    pub fn update(&mut self, now_ms: u32, dt_ms: f32) {
        self.clock_ms = now_ms;
        self.final_frac = if self.open { OPEN_FRAC } else { 0.0 };
        if dt_ms <= 0.0 {
            return;
        }
        let speed = self.cvar_float("scr_conspeed").max(0.0);
        let step = speed * dt_ms / 1000.0;
        if self.display_frac < self.final_frac {
            self.display_frac = (self.display_frac + step).min(self.final_frac);
        } else {
            self.display_frac = (self.display_frac - step).max(self.final_frac);
        }
        self.display_frac = self.display_frac.clamp(0.0, 1.0);
    }

    /// Current drop-down fraction.
    #[must_use]
    pub const fn display_frac(&self) -> f32 {
        self.display_frac
    }

    /// Set the wrap width, clamped to a usable range.
    pub fn set_columns(&mut self, columns: usize) {
        self.columns = columns.clamp(MIN_COLUMNS, MAX_COLUMNS);
    }

    /// Current wrap width.
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Append text to the scrollback, wrapping and splitting on line breaks.
    pub fn print(&mut self, text: &str) {
        let width = self.columns.max(MIN_COLUMNS);
        let was_scrolled = self.scroll > 0;
        let mut inserted = 0_usize;
        for segment in output_segments(text) {
            if segment.is_empty() {
                self.lines.push(ConsoleLine {
                    text: Vec::new(),
                    notify_ms: Some(self.clock_ms),
                });
                inserted += 1;
            } else {
                for chunk in segment.as_bytes().chunks(width) {
                    self.lines.push(ConsoleLine {
                        text: chunk.to_vec(),
                        notify_ms: Some(self.clock_ms),
                    });
                    inserted += 1;
                }
            }
        }
        if was_scrolled {
            self.scroll += inserted;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        if excess > 0 {
            self.lines.drain(0..excess);
        }
        self.scroll = self.scroll.min(self.lines.len());
    }

    /// Execute a console line, dispatching builtins before `CmdSystem`.
    pub fn execute_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let command_line = trimmed
            .strip_prefix('/')
            .or_else(|| trimmed.strip_prefix('\\'))
            .unwrap_or(trimmed)
            .trim();
        if command_line.is_empty() {
            return;
        }
        self.cmd.tokenize_string(Some(command_line.as_bytes()));
        let tokens: Vec<String> = (0..self.cmd.argc())
            .map(|index| String::from_utf8_lossy(self.cmd.argv(index)).into_owned())
            .collect();
        let Some(name) = tokens.first() else {
            return;
        };
        let lowered = name.to_ascii_lowercase();
        if self.run_builtin(&lowered, &tokens) {
            return;
        }
        if self.cmd.find_command(name.as_bytes()) {
            self.cmd.execute_string(command_line.as_bytes());
        } else if self.cvars.exists(name.as_bytes()) {
            self.exec_bare_cvar(name, &tokens[1..]);
        } else {
            self.print(&format!("Unknown command \"{name}\"\n"));
        }
    }

    /// Execute a batch of UI-produced commands separated by newlines or `;`.
    pub fn exec_ui_command(&mut self, text: &str) {
        for piece in text.split(['\n', '\r', ';']) {
            let command = piece.trim();
            if !command.is_empty() {
                self.execute_line(command);
            }
        }
    }

    /// Handle a printable character.
    pub fn handle_char(&mut self, ch: char) {
        if !self.open || !(ch.is_ascii_graphic() || ch == ' ') {
            return;
        }
        if self.input.len() >= MAX_INPUT_LEN {
            return;
        }
        let Ok(byte) = u8::try_from(ch) else {
            return;
        };
        let cursor = self.cursor.min(self.input.len());
        self.input.insert(cursor, byte);
        self.cursor = cursor + 1;
        self.completion = None;
    }

    /// Handle a Quake key code.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors Q3 key handling modifier flags"
    )]
    pub fn handle_key(&mut self, key: i32, ctrl: bool, _shift: bool) {
        if !self.open {
            return;
        }
        if ctrl && key == KEY_L {
            self.lines.clear();
            self.scroll = 0;
            return;
        }
        if ctrl && key == KEY_P {
            self.history_up();
            return;
        }
        if ctrl && key == KEY_N {
            self.history_down();
            return;
        }
        match key {
            KEY_TAB => self.complete(),
            KEY_ENTER | KEY_KP_ENTER => self.submit(),
            KEY_ESCAPE => self.close(),
            KEY_UPARROW => self.history_up(),
            KEY_DOWNARROW => self.history_down(),
            KEY_PGUP => {
                self.scroll = (self.scroll + 2).min(self.lines.len());
            }
            KEY_PGDN => {
                self.scroll = self.scroll.saturating_sub(2);
            }
            KEY_HOME => {
                if ctrl {
                    self.scroll = self.lines.len();
                } else {
                    self.cursor = 0;
                }
            }
            KEY_END => {
                if ctrl {
                    self.scroll = 0;
                } else {
                    self.cursor = self.input.len();
                }
            }
            KEY_LEFTARROW => self.move_left(ctrl),
            KEY_RIGHTARROW => self.move_right(ctrl),
            KEY_BACKSPACE => self.backspace(),
            KEY_DEL => self.delete(),
            _ => {}
        }
    }

    /// Current input bytes.
    #[must_use]
    pub fn input(&self) -> &[u8] {
        &self.input
    }

    /// Current input cursor byte offset.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Scrollback lines.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "console inspection API kept for tests and future client tools"
        )
    )]
    pub fn lines(&self) -> &[ConsoleLine] {
        &self.lines
    }

    /// Lines scrolled up from the bottom.
    #[must_use]
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// Return the last `rows` lines before the scroll offset, chronologically.
    #[must_use]
    pub fn visible_lines(&self, rows: usize) -> Vec<&[u8]> {
        let end = self.lines.len().saturating_sub(self.scroll);
        let start = end.saturating_sub(rows);
        self.lines[start..end]
            .iter()
            .map(|line| line.text.as_slice())
            .collect()
    }

    /// Return recent notified lines, newest-last.
    #[must_use]
    pub fn notify_lines(&self, now_ms: u32, rows: usize) -> Vec<&[u8]> {
        let seconds = self.cvar_float("con_notifytime").max(0.0);
        let duration = notify_duration_ms(seconds);
        let configured = usize::try_from(self.cvar_int("con_notifylines").max(1)).unwrap_or(1);
        let limit = rows.min(configured);
        if limit == 0 {
            return Vec::new();
        }
        let mut lines: Vec<&[u8]> = self
            .lines
            .iter()
            .rev()
            .filter(|line| {
                line.notify_ms
                    .is_some_and(|stamp| now_ms.wrapping_sub(stamp) <= duration)
            })
            .take(limit)
            .map(|line| line.text.as_slice())
            .collect();
        lines.reverse();
        lines
    }

    /// Read a cvar as `f32`.
    #[must_use]
    pub fn cvar_float(&self, name: &str) -> f32 {
        self.cvars.variable_value(name.as_bytes())
    }

    /// Read a cvar as `i32`.
    #[must_use]
    pub fn cvar_int(&self, name: &str) -> i32 {
        self.cvars.variable_integer_value(name.as_bytes())
    }

    /// Read a cvar as a lossy UTF-8 string.
    #[must_use]
    pub fn cvar_string(&self, name: &str) -> String {
        let value = self.cvars.variable_string(name.as_bytes());
        String::from_utf8_lossy(&value).into_owned()
    }

    /// Read a cvar's registered default/reset string, if any.
    #[must_use]
    pub fn cvar_default(&self, name: &str) -> Option<String> {
        self.cvars
            .reset_string(name.as_bytes())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Read-only access to the underlying [`CvarSystem`] (used by `writeconfig`).
    #[must_use]
    pub const fn cvars(&self) -> &CvarSystem {
        &self.cvars
    }

    /// All cvar names as lossy UTF-8 strings.
    #[must_use]
    pub fn cvar_names(&self) -> Vec<String> {
        self.cvars
            .ordered_names()
            .into_iter()
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .collect()
    }

    /// Set a cvar from outside the console (UI, config, ...).
    pub fn set_cvar_external(&mut self, name: &str, value: &str) {
        if !name.is_empty() {
            self.cvars.set(name.as_bytes(), value.as_bytes());
        }
    }

    /// Whether a quit has been requested.
    #[must_use]
    pub const fn should_quit(&self) -> bool {
        self.quit_requested
    }

    /// Take the quit request, resetting it.
    pub fn take_quit(&mut self) -> bool {
        let requested = self.quit_requested;
        self.quit_requested = false;
        requested
    }

    /// Drain pending host-level commands (`map`, `spmap`, `devmap`, `spdevmap`, `disconnect`)
    /// queued from the console or `ui.qvm`.
    pub fn drain_host_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.host_commands)
    }

    fn push_line(&mut self, text: Vec<u8>) {
        let was_scrolled = self.scroll > 0;
        self.lines.push(ConsoleLine {
            text,
            notify_ms: Some(self.clock_ms),
        });
        if was_scrolled {
            self.scroll += 1;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        if excess > 0 {
            self.lines.drain(0..excess);
        }
        self.scroll = self.scroll.min(self.lines.len());
    }

    fn submit(&mut self) {
        if self.input.is_empty() {
            return;
        }
        let input = self.input.clone();
        let mut echoed = Vec::with_capacity(input.len() + 1);
        echoed.push(b']');
        echoed.extend_from_slice(&input);
        self.push_line(echoed);
        self.history.push(input.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        self.history_pos = self.history.len();
        self.history_draft.clear();
        self.input.clear();
        self.cursor = 0;
        self.completion = None;
        let line = String::from_utf8_lossy(&input).into_owned();
        self.execute_line(&line);
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        if self.history_pos == self.history.len() {
            self.history_draft = self.input.clone();
        }
        if self.history_pos > 0 {
            self.history_pos -= 1;
            self.input = self.history[self.history_pos].clone();
            self.cursor = self.input.len();
            self.completion = None;
        }
    }

    fn history_down(&mut self) {
        if self.history_pos >= self.history.len() {
            return;
        }
        self.history_pos += 1;
        if self.history_pos == self.history.len() {
            self.input = self.history_draft.clone();
        } else {
            self.input = self.history[self.history_pos].clone();
        }
        self.cursor = self.input.len();
        self.completion = None;
    }

    fn backspace(&mut self) {
        if self.cursor > 0 {
            let cursor = self.cursor.min(self.input.len());
            if cursor > 0 {
                self.input.remove(cursor - 1);
                self.cursor = cursor - 1;
            }
        }
        self.completion = None;
    }

    fn delete(&mut self) {
        let cursor = self.cursor.min(self.input.len());
        if cursor < self.input.len() {
            self.input.remove(cursor);
        }
        self.completion = None;
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "ctrl selects word-wise cursor movement"
    )]
    fn move_left(&mut self, ctrl: bool) {
        if ctrl {
            let mut index = self.cursor.min(self.input.len());
            while index > 0 && self.input[index - 1].is_ascii_whitespace() {
                index -= 1;
            }
            while index > 0 && !self.input[index - 1].is_ascii_whitespace() {
                index -= 1;
            }
            self.cursor = index;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
        self.completion = None;
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "ctrl selects word-wise cursor movement"
    )]
    fn move_right(&mut self, ctrl: bool) {
        if ctrl {
            let mut index = self.cursor.min(self.input.len());
            while index < self.input.len() && !self.input[index].is_ascii_whitespace() {
                index += 1;
            }
            while index < self.input.len() && self.input[index].is_ascii_whitespace() {
                index += 1;
            }
            self.cursor = index;
        } else {
            self.cursor = (self.cursor + 1).min(self.input.len());
        }
        self.completion = None;
    }

    fn complete(&mut self) {
        let cursor = self.cursor.min(self.input.len());
        let token_start = self.input[..cursor]
            .iter()
            .rposition(u8::is_ascii_whitespace)
            .map_or(0, |index| index + 1);
        let prefix = String::from_utf8_lossy(&self.input[token_start..cursor]).into_owned();

        let mut cycle = None;
        if let Some(state) = &mut self.completion
            && state.token_start == token_start
            && state.current.as_slice() == &self.input[token_start..cursor]
        {
            let index = state
                .index
                .map_or(0, |current| (current + 1) % state.matches.len());
            let candidate = state.matches[index].clone();
            state.index = Some(index);
            state.current.clone_from(&candidate);
            cycle = Some(candidate);
        }
        if let Some(candidate) = cycle {
            self.replace_token(token_start, cursor, &candidate, false);
            return;
        }

        let is_first = !self.input[..token_start]
            .iter()
            .any(u8::is_ascii_whitespace);
        let candidates = if is_first {
            command_candidates(&self.cmd, &self.cvars)
        } else {
            let first = self.input[..token_start]
                .split(u8::is_ascii_whitespace)
                .find(|part| !part.is_empty());
            let Some(first) = first else {
                return;
            };
            let first_lower = String::from_utf8_lossy(first).to_ascii_lowercase();
            if matches!(
                first_lower.as_str(),
                "set" | "seta" | "sets" | "setu" | "toggle" | "print"
            ) {
                self.cvars.ordered_names()
            } else {
                return;
            }
        };
        let matches: Vec<Vec<u8>> = candidates
            .into_iter()
            .filter(|candidate| starts_with_ignore_case(candidate, prefix.as_bytes()))
            .collect();
        if matches.is_empty() {
            return;
        }
        if matches.len() == 1 {
            let candidate = matches[0].clone();
            self.replace_token(token_start, cursor, &candidate, true);
            self.completion = None;
            return;
        }
        let common = longest_common_prefix(&matches);
        if common.len() > prefix.len() {
            self.replace_token(token_start, cursor, &common, false);
            self.completion = Some(CompletionState {
                token_start,
                matches,
                index: None,
                current: common,
            });
        } else {
            self.completion = Some(CompletionState {
                token_start,
                matches,
                index: None,
                current: prefix.into_bytes(),
            });
        }
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "command completions append a separating space"
    )]
    fn replace_token(&mut self, start: usize, end: usize, candidate: &[u8], append_space: bool) {
        if start > end || end > self.input.len() {
            return;
        }
        self.input.splice(start..end, candidate.iter().copied());
        self.cursor = start + candidate.len();
        if append_space && self.cursor == self.input.len() {
            self.input.push(b' ');
            self.cursor += 1;
        }
    }

    fn run_builtin(&mut self, name: &str, tokens: &[String]) -> bool {
        match name {
            "echo" => {
                let message = tokens[1..].join(" ");
                self.print(&format!("{message}\n"));
                true
            }
            "clear" => {
                self.lines.clear();
                self.scroll = 0;
                true
            }
            "toggleconsole" => {
                self.toggle();
                true
            }
            "quit" | "exit" => {
                self.quit_requested = true;
                true
            }
            "cmdlist" => {
                self.builtin_cmdlist();
                true
            }
            "cvarlist" => {
                self.builtin_cvarlist();
                true
            }
            "set" | "seta" => {
                self.builtin_set(tokens, false);
                true
            }
            "sets" => {
                self.builtin_set(tokens, true);
                true
            }
            "setu" => {
                self.builtin_setu(tokens);
                true
            }
            "toggle" => {
                self.builtin_toggle(tokens);
                true
            }
            "print" => {
                self.builtin_print(tokens);
                true
            }
            "connect" => {
                if tokens.len() < 2 {
                    self.print("usage: connect <host[:port]>\n");
                } else {
                    self.host_commands.push(format!("connect {}", tokens[1]));
                }
                true
            }
            "map" | "spmap" | "devmap" | "spdevmap" => {
                if tokens.len() < 2 {
                    self.print(&format!("usage: {name} <mapname>\n"));
                } else {
                    self.host_commands.push(format!("{name} {}", tokens[1]));
                }
                true
            }
            "music" => {
                if tokens.len() == 2 {
                    self.host_commands.push(format!("music {}", tokens[1]));
                } else if tokens.len() == 3 {
                    self.host_commands
                        .push(format!("music {} {}", tokens[1], tokens[2]));
                } else {
                    self.print("Usage: music <musicfile> [loopfile]\n");
                }
                true
            }
            "disconnect" | "vid_restart" | "gfxinfo" | "god" | "noclip" | "kill" | "status"
            | "stopdemo" | "stopmusic" | "localservers" | "bindlist" | "unbindall" => {
                self.host_commands.push(name.to_owned());
                true
            }
            "addbot" | "kick" | "give" | "exec" | "writeconfig" | "say" | "demo" | "bind"
            | "unbind" | "globalservers" | "ping" => {
                let args = tokens[1..].join(" ");
                if args.is_empty() {
                    self.host_commands.push(name.to_owned());
                } else {
                    self.host_commands.push(format!("{name} {args}"));
                }
                true
            }
            "togglemenu" | "d1" | "nextdemo" | "say_team" | "messagemode" | "messagemode2"
            | "wait" | "in_restart" | "snd_restart" => true,
            _ => false,
        }
    }

    fn builtin_cmdlist(&mut self) {
        let mut names: Vec<Vec<u8>> = BUILTIN_COMMANDS
            .iter()
            .map(|name| name.as_bytes().to_vec())
            .collect();
        names.extend(self.cmd.command_names());
        names.sort();
        names.dedup();
        let mut output = String::new();
        for name in &names {
            output.push_str(&String::from_utf8_lossy(name));
            output.push('\n');
        }
        if output.is_empty() {
            output.push_str("0 commands\n");
        }
        self.print(&output);
    }

    fn builtin_cvarlist(&mut self) {
        let mut names = self.cvars.ordered_names();
        names.sort();
        names.dedup();
        if names.is_empty() {
            self.print("0 total variables\n");
            return;
        }
        let mut output = String::new();
        for name in &names {
            let value = self.cvars.variable_string(name);
            output.push_str(&String::from_utf8_lossy(name));
            output.push_str(" = \"");
            output.push_str(&String::from_utf8_lossy(&value));
            output.push_str("\"\n");
        }
        self.print(&output);
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "set and sets share implementation with/without latching"
    )]
    fn builtin_set(&mut self, tokens: &[String], latched: bool) {
        if tokens.len() < 2 {
            self.print("usage: set <variable> <value>\n");
            return;
        }
        let name = &tokens[1];
        if tokens.len() == 2 {
            let value = self.cvar_string(name);
            self.print(&format!("{name} = \"{value}\"\n"));
            return;
        }
        let value = tokens[2..].join(" ");
        let value = value.trim();
        if latched {
            self.cvars.set_latched(name.as_bytes(), value.as_bytes());
        } else {
            self.cvars.set(name.as_bytes(), value.as_bytes());
        }
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn builtin_setu(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: setu <variable> [value]\n");
            return;
        }
        let name = &tokens[1];
        if tokens.len() == 2 {
            let _ = self.cvars.unset(name.as_bytes());
            self.print(&format!("{name} removed\n"));
            return;
        }
        let value = tokens[2..].join(" ");
        let value = value.trim();
        self.cvars.set(name.as_bytes(), value.as_bytes());
    }

    fn builtin_toggle(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: toggle <variable> [value...]\n");
            return;
        }
        let name = &tokens[1];
        let current = self.cvar_string(name);
        let value = if tokens.len() == 2 {
            if current == "0" {
                "1".to_owned()
            } else {
                "0".to_owned()
            }
        } else {
            let values = &tokens[2..];
            let index = values
                .iter()
                .position(|candidate| candidate.as_str() == current.as_str());
            match index {
                Some(position) => values[(position + 1) % values.len()].clone(),
                None => values[0].clone(),
            }
        };
        self.cvars.set(name.as_bytes(), value.as_bytes());
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn builtin_print(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: print <variable>\n");
            return;
        }
        self.print_cvar_value(&tokens[1]);
    }

    fn exec_bare_cvar(&mut self, name: &str, args: &[String]) {
        if args.is_empty() {
            self.print_cvar_value(name);
            return;
        }
        let value = args.join(" ");
        let value = value.trim();
        self.cvars.set(name.as_bytes(), value.as_bytes());
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn print_cvar_value(&mut self, name: &str) {
        let value = self.cvar_string(name);
        match self.cvars.reset_string(name.as_bytes()) {
            Some(reset) => {
                let reset = String::from_utf8_lossy(&reset);
                self.print(&format!("\"{name}\" is:\"{value}\" default:\"{reset}\"\n"));
            }
            None => self.print(&format!("\"{name}\" is:\"{value}\"\n")),
        }
    }
}

fn output_segments(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0_usize;
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                segments.push(&text[start..index]);
                start = index + 1;
            }
            b'\r' => {
                segments.push(&text[start..index]);
                if bytes.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if start < bytes.len() {
        segments.push(&text[start..]);
    } else if segments.is_empty() {
        segments.push("");
    }
    segments
}

fn command_candidates(cmd: &CmdSystem, cvars: &CvarSystem) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = BUILTIN_COMMANDS
        .iter()
        .map(|name| name.as_bytes().to_vec())
        .collect();
    names.extend(cmd.command_names());
    names.extend(cvars.ordered_names());
    names.sort();
    names.dedup();
    names
}

fn starts_with_ignore_case(candidate: &[u8], prefix: &[u8]) -> bool {
    candidate.len() >= prefix.len() && candidate[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn longest_common_prefix(matches: &[Vec<u8>]) -> Vec<u8> {
    let Some(first) = matches.first() else {
        return Vec::new();
    };
    let mut length = first.len();
    for candidate in &matches[1..] {
        let max = length.min(candidate.len());
        let mut index = 0_usize;
        while index < max && first[index].eq_ignore_ascii_case(&candidate[index]) {
            index += 1;
        }
        length = index;
        if length == 0 {
            break;
        }
    }
    first[..length].to_vec()
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "notification seconds are clamped to a non-negative millisecond range"
)]
fn notify_duration_ms(seconds: f32) -> u32 {
    (seconds * 1000.0).clamp(0.0, 4_000_000_000.0) as u32
}

#[cfg(test)]
mod tests {
    use super::{ConsoleState, MAX_HISTORY};

    fn type_text(console: &mut ConsoleState, text: &str) {
        for ch in text.chars() {
            console.handle_char(ch);
        }
    }

    fn line_texts(console: &ConsoleState) -> Vec<String> {
        console
            .lines()
            .iter()
            .map(|line| String::from_utf8_lossy(&line.text).into_owned())
            .collect()
    }

    #[test]
    fn toggle_open_close_and_animation() {
        let mut console = ConsoleState::new();
        assert!(!console.is_open());
        assert!((console.display_frac() - 0.0).abs() < f32::EPSILON);
        console.toggle();
        assert!(console.is_open());
        console.update(100, 100.0);
        assert!((console.display_frac() - 0.3).abs() < 1.0e-4);
        console.update(200, 1000.0);
        assert!((console.display_frac() - 0.5).abs() < 1.0e-4);
        console.close();
        assert!(!console.is_open());
        console.update(300, 1000.0);
        assert!((console.display_frac() - 0.0).abs() < 1.0e-4);
        console.open();
        assert!(console.is_open());
        console.open();
        assert!(console.is_open());
    }

    #[test]
    fn print_wraps_preserves_colors_and_clear() {
        let mut console = ConsoleState::new();
        console.set_columns(20);
        console.print("^1abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ");
        assert_eq!(console.lines().len(), 3);
        assert_eq!(console.lines()[0].text, b"^1abcdefghijklmnopqr".to_vec());
        assert_eq!(console.lines()[1].text, b"stuvwxyz0123456789AB".to_vec());
        assert_eq!(console.lines()[2].text, b"CDEFGHIJ".to_vec());
        console.execute_line("clear");
        assert_eq!(console.lines().len(), 0);
        assert_eq!(console.scroll(), 0);
    }

    #[test]
    fn set_columns_clamps() {
        let mut console = ConsoleState::new();
        console.set_columns(1);
        assert_eq!(console.columns(), 20);
        console.set_columns(10_000);
        assert_eq!(console.columns(), 512);
    }

    #[test]
    fn editing_chars_backspace_delete_and_cursor() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "ac");
        console.handle_key(134, false, false);
        type_text(&mut console, "b");
        assert_eq!(console.input(), &b"abc"[..]);
        assert_eq!(console.cursor(), 2);
        console.handle_key(143, false, false);
        assert_eq!(console.cursor(), 0);
        console.handle_key(144, false, false);
        assert_eq!(console.cursor(), 3);
        console.handle_key(127, false, false);
        assert_eq!(console.input(), &b"ab"[..]);
        console.handle_key(143, false, false);
        console.handle_key(140, false, false);
        assert_eq!(console.input(), &b"b"[..]);
        assert_eq!(console.cursor(), 0);
    }

    #[test]
    fn submit_echo_and_history_navigation() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "echo hi");
        console.handle_key(13, false, false);
        assert_eq!(console.input(), &b""[..]);
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line == "]echo hi"));
        assert!(texts.iter().any(|line| line == "hi"));
        console.handle_key(132, false, false);
        assert_eq!(console.input(), &b"echo hi"[..]);
        console.handle_key(133, false, false);
        assert_eq!(console.input(), &b""[..]);

        type_text(&mut console, "draft");
        console.handle_key(132, false, false);
        assert_eq!(console.input(), &b"echo hi"[..]);
        console.handle_key(133, false, false);
        assert_eq!(console.input(), &b"draft"[..]);
    }

    #[test]
    fn history_is_bounded() {
        let mut console = ConsoleState::new();
        console.open();
        for index in 0..(MAX_HISTORY + 5) {
            type_text(&mut console, &format!("echo {index}"));
            console.handle_key(13, false, false);
        }
        assert_eq!(console.history.len(), MAX_HISTORY);
        console.handle_key(132, false, false);
        assert_eq!(console.input(), b"echo 68".as_slice());
    }

    #[test]
    fn set_print_and_toggle_cvars() {
        let mut console = ConsoleState::new();
        console.execute_line("set myvar 5");
        assert_eq!(console.cvar_int("myvar"), 5);
        console.execute_line("set greeting hello world");
        assert_eq!(console.cvar_string("greeting"), "hello world");
        console.execute_line("print myvar");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line.contains("\"myvar\" is:\"5\"")));
        console.execute_line("toggle myvar");
        assert_eq!(console.cvar_int("myvar"), 0);
        console.execute_line("toggle myvar");
        assert_eq!(console.cvar_int("myvar"), 1);
        console.execute_line("setu myvar");
        assert!(!console.cvar_names().iter().any(|name| name == "myvar"));
    }

    #[test]
    fn tab_completes_command_and_cvar() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "ech");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"echo "[..]);
        assert_eq!(console.cursor(), 5);

        console.handle_key(143, false, false);
        for _ in 0..10 {
            console.handle_key(140, false, false);
        }
        type_text(&mut console, "set con_s");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"set con_scale "[..]);
        assert_eq!(console.cursor(), 14);
    }

    #[test]
    fn tab_completion_cycles_multiple_matches() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "set con_");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"set con_"[..]);
        console.handle_key(9, false, false);
        let first = String::from_utf8_lossy(console.input()).into_owned();
        assert!(first.starts_with("set con_"));
        assert!(first.len() > "set con_".len());
        console.handle_key(9, false, false);
        let second = String::from_utf8_lossy(console.input()).into_owned();
        assert!(second.starts_with("set con_"));
        assert_ne!(first, second);
    }

    #[test]
    fn scrollback_visible_lines_and_paging() {
        let mut console = ConsoleState::new();
        console.open();
        console.print("1\n2\n3\n4\n5");
        let visible: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(visible, vec!["4".to_string(), "5".to_string()]);
        console.handle_key(142, false, false);
        assert_eq!(console.scroll(), 2);
        let scrolled: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(scrolled, vec!["2".to_string(), "3".to_string()]);
        console.print("6");
        assert_eq!(console.scroll(), 3);
        let stable: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(stable, vec!["2".to_string(), "3".to_string()]);
        console.handle_key(141, false, false);
        assert_eq!(console.scroll(), 1);
        console.handle_key(141, false, false);
        assert_eq!(console.scroll(), 0);
        console.handle_key(143, true, false);
        assert_eq!(console.scroll(), 6);
        assert_eq!(console.visible_lines(2).len(), 0);
        console.handle_key(144, true, false);
        assert_eq!(console.scroll(), 0);
    }

    #[test]
    fn notify_expiry_and_line_limit() {
        let mut console = ConsoleState::new();
        console.set_cvar_external("con_notifytime", "1");
        console.set_cvar_external("con_notifylines", "1");
        console.update(1000, 0.0);
        console.print("first\nsecond");
        assert_eq!(console.notify_lines(1500, 10).len(), 1);
        assert_eq!(console.notify_lines(1500, 10)[0], b"second");
        assert_eq!(console.notify_lines(3000, 10).len(), 0);
        assert_eq!(console.notify_lines(1500, 0).len(), 0);
    }

    #[test]
    fn unknown_command_and_quit() {
        let mut console = ConsoleState::new();
        console.execute_line("definitely_not_a_command");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line.contains("Unknown command")));
        assert!(!console.should_quit());
        console.execute_line("quit");
        assert!(console.should_quit());
        assert!(console.take_quit());
        assert!(!console.should_quit());
        console.execute_line("exit");
        assert!(console.take_quit());
    }

    #[test]
    fn exec_ui_command_splits_lines_and_semicolons() {
        let mut console = ConsoleState::new();
        console.exec_ui_command("echo one;echo two\necho three");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line == "one"));
        assert!(texts.iter().any(|line| line == "two"));
        assert!(texts.iter().any(|line| line == "three"));
        assert!(!texts.iter().any(|line| line.starts_with(']')));
    }

    #[test]
    fn escape_respects_autoclear() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "abc");
        console.handle_key(27, false, false);
        assert!(!console.is_open());
        assert_eq!(console.input(), &b""[..]);

        console.set_cvar_external("con_autoclear", "0");
        console.open();
        type_text(&mut console, "abc");
        console.handle_key(27, false, false);
        assert!(!console.is_open());
        assert_eq!(console.input(), &b"abc"[..]);
    }

    #[test]
    fn word_movement_and_ctrl_l() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "one two three");
        console.handle_key(134, true, false);
        assert_eq!(console.cursor(), 8);
        console.handle_key(134, true, false);
        assert_eq!(console.cursor(), 4);
        console.handle_key(135, true, false);
        assert_eq!(console.cursor(), 8);
        console.print("hello");
        assert_eq!(console.lines().len(), 1);
        console.handle_key(108, true, false);
        assert_eq!(console.lines().len(), 0);
    }

    #[test]
    fn cvar_external_and_defaults() {
        let mut console = ConsoleState::new();
        let names = console.cvar_names();
        assert!(names.iter().any(|name| name == "con_scale"));
        assert!(names.iter().any(|name| name == "con_notifytime"));
        assert!(names.iter().any(|name| name == "scr_conspeed"));
        console.set_cvar_external("external_var", "42");
        assert_eq!(console.cvar_int("external_var"), 42);
        console.set_cvar_external("", "ignored");
        assert_eq!(console.cvar_string(""), "");
    }

    #[test]
    fn bare_cvar_commands_and_tab_completion_work() {
        let mut console = ConsoleState::new();
        console.execute_line("/r_picmip");
        assert!(
            line_texts(&console)
                .iter()
                .any(|line| line.contains("\"r_picmip\" is:\"0\""))
        );
        console.execute_line("/r_picmip 4");
        assert_eq!(console.cvar_int("r_picmip"), 4);
        console.execute_line("/cg_fov 110");
        assert_eq!(console.cvar_int("cg_fov"), 110);

        console.open();
        type_text(&mut console, "r_pic");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"r_picmip "[..]);
    }

    #[test]
    fn queues_connect_bots_cheats_vid_restart_and_config_host_commands() {
        let mut console = ConsoleState::new();
        console.execute_line("/connect 127.0.0.1:27960");
        console.execute_line("/addbot sarge 3");
        console.execute_line("/god");
        console.execute_line("/noclip");
        console.execute_line("/give all");
        console.execute_line("/vid_restart");
        console.execute_line("/gfxinfo");
        console.execute_line("/writeconfig q3config.cfg");
        console.execute_line("/exec autoexec.cfg");
        let queued = console.drain_host_commands();
        assert_eq!(
            queued,
            vec![
                "connect 127.0.0.1:27960",
                "addbot sarge 3",
                "god",
                "noclip",
                "give all",
                "vid_restart",
                "gfxinfo",
                "writeconfig q3config.cfg",
                "exec autoexec.cfg",
            ]
        );
    }

    #[test]
    fn cl_run_defaults_to_one_archived_and_toggles_in_console() {
        let mut console = ConsoleState::new();
        assert_eq!(console.cvar_int("cl_run"), 1);
        assert_eq!(console.cvar_string("cl_run"), "1");
        assert!(console.cvar_names().iter().any(|name| name == "cl_run"));

        let snap = ioq3_qcommon::config_io::ConfigSnapshot::from_state(console.cvars(), &[]);
        assert!(
            snap.archived_cvars
                .contains(&("cl_run".to_owned(), "1".to_owned())),
            "cl_run must be registered with CVAR_ARCHIVE for q3config.cfg persistence"
        );

        console.execute_line("/cl_run 0");
        assert_eq!(console.cvar_int("cl_run"), 0);
        console.execute_line("/cl_run 1");
        assert_eq!(console.cvar_int("cl_run"), 1);
    }

    #[test]
    fn music_cvar_default_and_music_commands() {
        let mut console = ConsoleState::new();
        assert!(
            (console.cvar_float("s_musicvolume") - 0.25).abs() < 1e-6,
            "s_musicvolume must default to 0.25"
        );
        console.execute_line("/s_musicvolume 0.5");
        assert!((console.cvar_float("s_musicvolume") - 0.5).abs() < 1e-6);

        console.execute_line("/music");
        assert!(
            line_texts(&console)
                .iter()
                .any(|line| line.contains("Usage: music <musicfile> [loopfile]")),
            "bare music command must print usage"
        );
        assert_eq!(console.drain_host_commands(), Vec::<String>::new());

        console.execute_line("/music music/sonic1.wav");
        console.execute_line("/music music/intro.wav music/loop.wav");
        console.execute_line("/stopmusic");
        assert_eq!(
            console.drain_host_commands(),
            vec![
                "music music/sonic1.wav",
                "music music/intro.wav music/loop.wav",
                "stopmusic",
            ]
        );
    }
}
