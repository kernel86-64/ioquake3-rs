//! Port of the core of `code/qcommon/cmd.c`: command buffer, tokenizer,
//! argument handling and command registry.
//!
//! Filesystem/console builtins (`exec`, `vstr`, `echo`, `cmdlist`, completion)
//! are deferred until the `files`/`cvar`/console slices; the core APIs here
//! keep the C byte semantics and command-list behavior.

use std::fmt;

use crate::q_shared::{BIG_INFO_STRING, q_stricmp, q_strncpyz};

pub const MAX_CMD_BUFFER: usize = 128 * 1024;
pub const MAX_CMD_LINE: usize = 1024;
pub const MAX_STRING_TOKENS: usize = 1024;
const MAX_CVAR_VALUE_STRING: usize = 256;

type CommandCallback = Box<dyn FnMut(&mut CmdSystem)>;
type CompletionCallback = Box<dyn FnMut(&[u8], i32)>;

/// One registered console command.
struct CmdFunction {
    name: Vec<u8>,
    function: Option<CommandCallback>,
    complete: Option<CompletionCallback>,
}

impl fmt::Debug for CmdFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CmdFunction")
            .field("name", &String::from_utf8_lossy(&self.name))
            .field("has_function", &self.function.is_some())
            .field("has_complete", &self.complete.is_some())
            .finish()
    }
}

/// Command buffer and command registry replacing cmd.c's globals.
pub struct CmdSystem {
    text: Vec<u8>,
    wait: i32,
    argc: usize,
    argv: Vec<Vec<u8>>,
    cmd_cmd: Vec<u8>,
    functions: Vec<CmdFunction>,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "command buffer and raw cmd_cmd bytes are summarized to keep Debug bounded"
)]
impl fmt::Debug for CmdSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CmdSystem")
            .field("text_len", &self.text.len())
            .field("wait", &self.wait)
            .field("argc", &self.argc)
            .field("argv", &self.argv)
            .field("functions", &self.functions)
            .finish()
    }
}

impl Default for CmdSystem {
    fn default() -> Self {
        Self::new()
    }
}

fn c_char(byte: u8) -> i32 {
    i32::from(i8::from_ne_bytes([byte]))
}

fn copy_c_str(src: &[u8], dest: &mut [u8]) {
    if dest.is_empty() {
        return;
    }
    let max = dest.len() - 1;
    let n = src.len().min(max);
    dest[..n].copy_from_slice(&src[..n]);
    dest[n] = 0;
}

fn c_str(s: &[u8]) -> &[u8] {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    &s[..end]
}

fn byte_at(s: &[u8], idx: usize) -> u8 {
    s.get(idx).copied().unwrap_or(0)
}

fn c_atoi(s: &[u8]) -> i32 {
    let s = c_str(s);
    let mut i = 0_usize;
    while i < s.len() && c_char(s[i]) <= 32 {
        i += 1;
    }
    let mut sign = 1_i32;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        if s[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let mut value = 0_i32;
    while i < s.len() && s[i].is_ascii_digit() {
        value = value.wrapping_mul(10).wrapping_add(i32::from(s[i] - b'0'));
        i += 1;
    }
    value.wrapping_mul(sign)
}

impl CmdSystem {
    #[must_use]
    pub fn new() -> Self {
        Self {
            text: Vec::new(),
            wait: 0,
            argc: 0,
            argv: Vec::new(),
            cmd_cmd: Vec::new(),
            functions: Vec::new(),
        }
    }

    /// `Cmd_Wait_f`.
    pub fn wait_f(&mut self) {
        if self.argc == 2 {
            self.wait = c_atoi(&self.argv[1]);
            if self.wait < 0 {
                self.wait = 1;
            }
        } else {
            self.wait = 1;
        }
    }

    /// `Cbuf_Init`.
    pub fn cbuf_init(&mut self) {
        self.text.clear();
    }

    /// `Cbuf_AddText`.
    pub fn cbuf_add_text(&mut self, text: &[u8]) {
        let text = c_str(text);
        if self.text.len() + text.len() >= MAX_CMD_BUFFER {
            return;
        }
        self.text.extend_from_slice(text);
    }

    /// `Cbuf_InsertText`.
    pub fn cbuf_insert_text(&mut self, text: &[u8]) {
        let text = c_str(text);
        let len = text.len() + 1;
        if len + self.text.len() > MAX_CMD_BUFFER {
            return;
        }
        let mut new_text = Vec::with_capacity(len + self.text.len());
        new_text.extend_from_slice(text);
        new_text.push(b'\n');
        new_text.extend_from_slice(&self.text);
        self.text = new_text;
    }

    /// `Cbuf_Execute`.
    pub fn cbuf_execute(&mut self) {
        let mut in_star_comment = false;
        let mut in_slash_comment = false;
        while !self.text.is_empty() {
            if self.wait > 0 {
                self.wait -= 1;
                break;
            }
            let len = self.text.len();
            let mut i = 0_usize;
            let mut quotes = 0_i32;
            while i < len {
                let ch = self.text[i];
                if ch == b'"' {
                    quotes += 1;
                }
                if quotes & 1 == 0 {
                    if i < len - 1 {
                        let next = self.text[i + 1];
                        if !in_star_comment && ch == b'/' && next == b'/' {
                            in_slash_comment = true;
                        } else if !in_slash_comment && ch == b'/' && next == b'*' {
                            in_star_comment = true;
                        } else if in_star_comment && ch == b'*' && next == b'/' {
                            in_star_comment = false;
                            i += 1;
                            break;
                        }
                    }
                    if !in_slash_comment && !in_star_comment && ch == b';' {
                        break;
                    }
                }
                if !in_star_comment && (ch == b'\n' || ch == b'\r') {
                    in_slash_comment = false;
                    break;
                }
                i += 1;
            }
            if i >= MAX_CMD_LINE - 1 {
                i = MAX_CMD_LINE - 1;
            }
            let line = self.text[..i].to_vec();
            if i == len {
                self.text.clear();
            } else {
                self.text.drain(..=i.min(len - 1));
            }
            self.execute_string(&line);
        }
    }

    /// `Cbuf_ExecuteText` (only insertion/appending/non-printing behavior).
    pub fn cbuf_execute_text(&mut self, exec_when: i32, text: &[u8]) {
        match exec_when {
            0 => {
                if c_str(text).is_empty() {
                    self.cbuf_execute();
                } else {
                    self.execute_string(text);
                }
            }
            1 => self.cbuf_insert_text(text),
            2 => self.cbuf_add_text(text),
            _ => {}
        }
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean ignoreQuotes flag"
    )]
    fn tokenize_string2(&mut self, text_in: Option<&[u8]>, ignore_quotes: bool) {
        self.argc = 0;
        self.argv.clear();
        let Some(text_in) = text_in else {
            return;
        };
        let text_in = c_str(text_in);
        self.cmd_cmd = q_strncpyz(text_in, BIG_INFO_STRING);
        let cmd_len = self
            .cmd_cmd
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.cmd_cmd.len());
        self.cmd_cmd.truncate(cmd_len);

        let text = text_in;
        let len = text.len();
        let mut pos = 0_usize;
        loop {
            if self.argc == MAX_STRING_TOKENS {
                return;
            }
            loop {
                while pos < len && byte_at(text, pos) != 0 && c_char(text[pos]) <= 32 {
                    pos += 1;
                }
                if pos >= len || text[pos] == 0 {
                    return;
                }
                if text[pos] == b'/' && byte_at(text, pos + 1) == b'/' {
                    return;
                }
                if text[pos] == b'/' && byte_at(text, pos + 1) == b'*' {
                    pos += 2;
                    while pos < len
                        && text[pos] != 0
                        && !(text[pos] == b'*' && byte_at(text, pos + 1) == b'/')
                    {
                        pos += 1;
                    }
                    if pos >= len || text[pos] == 0 {
                        return;
                    }
                    pos += 2;
                } else {
                    break;
                }
            }
            if !ignore_quotes && byte_at(text, pos) == b'"' {
                pos += 1;
                let mut token = Vec::new();
                while pos < len && text[pos] != 0 && text[pos] != b'"' {
                    token.push(text[pos]);
                    pos += 1;
                }
                self.argv.push(token);
                self.argc += 1;
                if pos >= len || text[pos] == 0 {
                    return;
                }
                pos += 1;
                continue;
            }
            let mut token = Vec::new();
            while pos < len && c_char(text[pos]) > 32 {
                let ch = text[pos];
                if !ignore_quotes && ch == b'"' {
                    break;
                }
                if ch == b'/' && byte_at(text, pos + 1) == b'/' {
                    break;
                }
                if ch == b'/' && byte_at(text, pos + 1) == b'*' {
                    break;
                }
                token.push(ch);
                pos += 1;
            }
            self.argv.push(token);
            self.argc += 1;
            if pos >= len || text[pos] == 0 {
                return;
            }
        }
    }

    /// `Cmd_TokenizeString`.
    pub fn tokenize_string(&mut self, text_in: Option<&[u8]>) {
        self.tokenize_string2(text_in, false);
    }

    /// `Cmd_TokenizeStringIgnoreQuotes`.
    pub fn tokenize_string_ignore_quotes(&mut self, text_in: Option<&[u8]>) {
        self.tokenize_string2(text_in, true);
    }

    /// `Cmd_Argc`.
    #[must_use]
    pub fn argc(&self) -> i32 {
        i32::try_from(self.argc).unwrap_or(i32::MAX)
    }

    /// `Cmd_Argv`.
    #[must_use]
    pub fn argv(&self, arg: i32) -> &[u8] {
        usize::try_from(arg)
            .ok()
            .and_then(|index| self.argv.get(index))
            .map_or(&[], Vec::as_slice)
    }

    /// `Cmd_ArgvBuffer`: copy one argument into `dest` (NUL-terminated, truncated).
    pub fn argv_buffer(&self, arg: i32, dest: &mut [u8]) {
        copy_c_str(self.argv(arg), dest);
    }

    /// `Cmd_ArgsBuffer`: copy `Cmd_Args()` into `dest` (NUL-terminated, truncated).
    pub fn args_buffer(&self, dest: &mut [u8]) {
        copy_c_str(&self.args(), dest);
    }

    /// `Cmd_Args`.
    #[must_use]
    pub fn args(&self) -> Vec<u8> {
        self.args_from_inner(1)
    }

    /// `Cmd_ArgsFrom`.
    #[must_use]
    pub fn args_from(&self, arg: i32) -> Vec<u8> {
        self.args_from_inner(usize::try_from(arg.max(0)).unwrap_or(0))
    }

    fn args_from_inner(&self, start: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, arg) in self.argv.iter().enumerate().skip(start) {
            if i > start {
                out.push(b' ');
            }
            out.extend_from_slice(arg);
        }
        out
    }

    /// `Cmd_Cmd`.
    #[must_use]
    pub fn cmd_cmd(&self) -> &[u8] {
        &self.cmd_cmd
    }

    /// `Cmd_Args_Sanitize`.
    pub fn args_sanitize(&mut self) {
        for arg in self.argv.iter_mut().skip(1) {
            if arg.len() > MAX_CVAR_VALUE_STRING - 1 {
                arg.truncate(MAX_CVAR_VALUE_STRING - 1);
            }
            for slot in arg.iter_mut() {
                if *slot == b'\n' || *slot == b'\r' || *slot == b';' {
                    *slot = b' ';
                }
            }
        }
    }

    /// `Cmd_FindCommand` (case-insensitive).
    #[must_use]
    pub fn find_command(&self, cmd_name: &[u8]) -> bool {
        let name = c_str(cmd_name);
        self.functions
            .iter()
            .any(|function| q_stricmp(Some(&function.name), Some(name)) == 0)
    }

    /// `Cmd_AddCommand`.
    pub fn add_command(&mut self, cmd_name: &[u8], function: Option<CommandCallback>) {
        let name = c_str(cmd_name).to_vec();
        if self.find_command(&name) {
            return;
        }
        self.functions.insert(
            0,
            CmdFunction {
                name,
                function,
                complete: None,
            },
        );
    }

    /// `Cmd_SetCommandCompletionFunc`.
    pub fn set_command_completion_func(&mut self, command: &[u8], complete: CompletionCallback) {
        let name = c_str(command);
        for function in &mut self.functions {
            if q_stricmp(Some(&function.name), Some(name)) == 0 {
                function.complete = Some(complete);
                return;
            }
        }
    }

    /// `Cmd_RemoveCommand` (case-sensitive strcmp in C).
    pub fn remove_command(&mut self, cmd_name: &[u8]) {
        let name = c_str(cmd_name);
        if let Some(index) = self
            .functions
            .iter()
            .position(|function| function.name == name)
        {
            self.functions.remove(index);
        }
    }

    /// `Cmd_RemoveCommandSafe`: remove only completion-only commands
    /// (`function == None`). Returns true when removed; commands with a
    /// handler would make C `Com_Error` and are left untouched here.
    pub fn remove_command_safe(&mut self, cmd_name: &[u8]) -> bool {
        let name = c_str(cmd_name);
        let Some(function) = self
            .functions
            .iter()
            .find(|function| q_stricmp(Some(&function.name), Some(name)) == 0)
        else {
            return false;
        };
        if function.function.is_some() {
            return false;
        }
        self.remove_command(cmd_name);
        true
    }

    /// `Cmd_CommandCompletion` names in list order.
    #[must_use]
    pub fn command_names(&self) -> Vec<Vec<u8>> {
        self.functions.iter().map(|f| f.name.clone()).collect()
    }

    /// `Cmd_ExecuteString` core command dispatch.
    pub fn execute_string(&mut self, text: &[u8]) {
        self.tokenize_string(Some(text));
        if self.argc == 0 {
            return;
        }
        let Some(index) = self
            .functions
            .iter()
            .position(|function| q_stricmp(Some(&function.name), Some(&self.argv[0])) == 0)
        else {
            return;
        };
        let mut entry = self.functions.remove(index);
        let func = entry.function.take();
        self.functions.insert(0, entry);
        if let Some(mut func) = func {
            func(self);
            if let Some(entry) = self.functions.first_mut() {
                entry.function = Some(func);
            }
        }
    }

    /// `Cbuf_ExecuteText` with `EXEC_NOW`, `EXEC_INSERT`, `EXEC_APPEND`.
    pub fn exec_now(&mut self, text: &[u8]) {
        self.cbuf_execute_text(0, text);
    }
    /// Execute appended buffer text.
    pub fn exec_insert(&mut self, text: &[u8]) {
        self.cbuf_execute_text(1, text);
    }
    /// Append text to the buffer.
    pub fn exec_append(&mut self, text: &[u8]) {
        self.cbuf_execute_text(2, text);
    }

    /// Current command buffer size.
    #[must_use]
    pub fn buffer_size(&self) -> usize {
        self.text.len()
    }
    /// Current command buffer bytes.
    #[must_use]
    pub fn buffer(&self) -> &[u8] {
        &self.text
    }
    /// Current `cmd_wait`.
    #[must_use]
    pub const fn wait(&self) -> i32 {
        self.wait
    }
    /// Set `cmd_wait` directly.
    pub fn set_wait(&mut self, value: i32) {
        self.wait = value;
    }
}
