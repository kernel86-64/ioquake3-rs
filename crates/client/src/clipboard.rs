//! Safe SDL2 system clipboard wrappers and single-line paste sanitization.

use std::ffi::{CStr, CString, c_char, c_int, c_void};

const SDL_INIT_VIDEO: u32 = 0x20;

#[link(name = "SDL2")]
unsafe extern "C" {
    fn SDL_WasInit(flags: u32) -> u32;
    fn SDL_HasClipboardText() -> c_int;
    fn SDL_GetClipboardText() -> *mut c_char;
    fn SDL_SetClipboardText(text: *const c_char) -> c_int;
    fn SDL_free(mem: *mut c_void);
}

/// RAII guard for a NUL-terminated buffer allocated by `SDL_GetClipboardText`.
struct SdlClipboardBuf(*mut c_char);

impl SdlClipboardBuf {
    fn as_str_lossy(&self) -> String {
        // SAFETY: `SdlClipboardBuf` is only constructed from a non-null pointer
        // returned by `SDL_GetClipboardText`, which is guaranteed to be a valid
        // NUL-terminated C string until `Drop` calls `SDL_free`.
        unsafe { CStr::from_ptr(self.0) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Drop for SdlClipboardBuf {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by `SDL_GetClipboardText` and is freed
        // exactly once here.
        unsafe {
            SDL_free(self.0.cast::<c_void>());
        }
    }
}

/// Read the current text from the SDL2 system clipboard, if available and non-empty.
///
/// Returns `None` when the SDL2 video subsystem is not initialized, when the
/// clipboard holds no text, or when SDL2 reports an error.
#[must_use]
pub(crate) fn get_clipboard_text() -> Option<String> {
    // SAFETY: `SDL_WasInit` is a pure subsystem query safe to call at any time.
    let video_ready = unsafe { SDL_WasInit(SDL_INIT_VIDEO) };
    if video_ready == 0 {
        return None;
    }
    // SAFETY: SDL2 video is initialized; `SDL_HasClipboardText` takes no pointers.
    let has_text = unsafe { SDL_HasClipboardText() };
    if has_text == 0 {
        return None;
    }
    // SAFETY: SDL2 video is initialized; returns either null or a caller-owned
    // NUL-terminated buffer that must be released with `SDL_free`.
    let ptr = unsafe { SDL_GetClipboardText() };
    if ptr.is_null() {
        return None;
    }
    let buf = SdlClipboardBuf(ptr);
    let text = buf.as_str_lossy();
    (!text.is_empty()).then_some(text)
}

/// Write `text` to the SDL2 system clipboard. Returns `true` on success.
///
/// Returns `false` when the SDL2 video subsystem is not initialized, if `text`
/// contains an interior NUL byte, or if `SDL_SetClipboardText` fails.
pub(crate) fn set_clipboard_text(text: &str) -> bool {
    let Ok(c_text) = CString::new(text) else {
        return false;
    };
    // SAFETY: `SDL_WasInit` is a pure subsystem query safe to call at any time.
    let video_ready = unsafe { SDL_WasInit(SDL_INIT_VIDEO) };
    if video_ready == 0 {
        return false;
    }
    // SAFETY: `c_text` is a valid NUL-terminated C string alive for this call
    // and the SDL2 video subsystem is initialized.
    let rc = unsafe { SDL_SetClipboardText(c_text.as_ptr()) };
    rc == 0
}

/// Sanitize raw clipboard text into a single-line printable ASCII string capped
/// at `max_len` bytes.
///
/// Leading `\r`/`\n` characters are skipped and scanning stops at the first
/// subsequent line break so multiline clipboard contents cannot inject extra
/// commands. Tabs are normalized to spaces and all control / non-ASCII
/// characters are stripped safely.
#[must_use]
pub(crate) fn sanitize_single_line_paste(raw: &str, max_len: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_sanitize_single_line_paste_strips_newlines_and_controls() {
        assert_eq!(
            sanitize_single_line_paste("192.168.1.5:27960\r\nquit\n", 64),
            "192.168.1.5:27960"
        );
        assert_eq!(
            sanitize_single_line_paste("\r\n\n/connect q3.example.com:27960\nnext", 64),
            "/connect q3.example.com:27960"
        );
        assert_eq!(
            sanitize_single_line_paste("a\x00b\x03c\x16d\x07e\x1bf\x7fg", 64),
            "abcdefg"
        );
        assert_eq!(sanitize_single_line_paste("café 🎮 ok", 64), "caf  ok");
        assert_eq!(sanitize_single_line_paste("\r\n\x01\x02", 64), "");
    }

    #[test]
    fn clipboard_sanitize_single_line_paste_respects_max_len_and_tabs() {
        assert_eq!(
            sanitize_single_line_paste("set\tname\tSarge", 64),
            "set name Sarge"
        );
        assert_eq!(sanitize_single_line_paste("abcdefghij", 5), "abcde");
        assert_eq!(sanitize_single_line_paste("a\tb", 2), "a ");
        assert_eq!(sanitize_single_line_paste("anything", 0), "");
    }

    #[test]
    fn clipboard_set_rejects_embedded_nul_without_panicking() {
        assert!(
            !set_clipboard_text("bad\0text"),
            "clipboard write must reject interior NUL bytes"
        );
    }
}
