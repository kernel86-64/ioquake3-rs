//! Port of `code/q3_ui/ui_gameinfo.c` arena/bot info parsing.

use ioq3_qcommon::q_shared::{MAX_TOKEN_CHARS, Parser, info_set_value_for_key, q_strncpyz};

/// `POOLSIZE` from `ui_gameinfo.c`.
pub const POOL_SIZE: usize = 128 * 1024;
/// `MAX_ARENAS` from `ui_gameinfo.c`.
pub const MAX_ARENAS: usize = 1024;

/// State replacing the static arena/bot info allocator globals in `ui_gameinfo.c`.
#[derive(Clone, Debug)]
pub struct UiMemoryPool {
    /// `memoryPool` bytes.
    pub memory: Vec<u8>,
    /// `allocPoint`.
    pub alloc_point: usize,
    /// `outOfMemory`.
    pub out_of_memory: bool,
    /// Diagnostics that C would emit through `Com_Printf`.
    pub messages: Vec<String>,
    /// Parsed info strings that were successfully allocated.
    pub infos: Vec<Vec<u8>>,
}

impl Default for UiMemoryPool {
    fn default() -> Self {
        Self::new()
    }
}

impl UiMemoryPool {
    /// Creates a fresh pool with zeroed memory.
    #[must_use]
    pub fn new() -> Self {
        Self {
            memory: vec![0; POOL_SIZE],
            alloc_point: 0,
            out_of_memory: false,
            messages: Vec::new(),
            infos: Vec::new(),
        }
    }

    /// `UI_InitMemory`.
    pub fn ui_init_memory(&mut self) {
        self.alloc_point = 0;
        self.out_of_memory = false;
    }

    /// `UI_Alloc`.
    ///
    /// Returns the byte offset of the 32-byte-aligned allocation, or `None`
    /// when the pool is exhausted. No bytes are written.
    #[must_use]
    pub fn ui_alloc(&mut self, size: usize) -> Option<usize> {
        if self
            .alloc_point
            .checked_add(size)
            .is_none_or(|end| end > POOL_SIZE)
        {
            self.out_of_memory = true;
            return None;
        }

        let offset = self.alloc_point;
        let aligned = size.saturating_add(31) & !31_usize;
        self.alloc_point = self.alloc_point.saturating_add(aligned);
        Some(offset)
    }

    /// `UI_ParseInfos`.
    ///
    /// Parses `{ key value ... }` blocks from `buf`, up to `max` infos, storing
    /// each resulting info string in the memory pool and in [`Self::infos`].
    /// Returns the number of infos stored.
    pub fn ui_parse_infos(&mut self, buf: &[u8], max: usize) -> usize {
        let mut parser = Parser::new();
        let mut cursor = Some(buf);
        let mut count = 0_usize;

        loop {
            let token = parser.parse(&mut cursor);
            if token.is_empty() {
                break;
            }
            if token != b"{" {
                self.messages.push("Missing { in info file".to_string());
                break;
            }
            if count == max {
                self.messages.push("Max infos exceeded".to_string());
                break;
            }

            let mut info: Vec<u8> = Vec::new();
            loop {
                let key_token = parser.parse_ext(&mut cursor, true);
                if key_token.is_empty() {
                    self.messages
                        .push("Unexpected end of info file".to_string());
                    break;
                }
                if key_token == b"}" {
                    break;
                }
                let key = q_strncpyz(&key_token, MAX_TOKEN_CHARS);

                let value_token = parser.parse_ext(&mut cursor, false);
                let value = if value_token.is_empty() {
                    b"<NULL>".to_vec()
                } else {
                    value_token
                };
                // C ignores the Info_SetValueForKey return value; on error the
                // info string is left unchanged.
                let _ = info_set_value_for_key(&mut info, &key, &value);
            }

            // NOTE: extra space for arena number:
            // strlen("\\num\\") + strlen("1024") + 1 = 10.
            let size = info.len() + b"\\num\\".len() + 4 + 1;
            if let Some(offset) = self.ui_alloc(size) {
                self.memory[offset..offset + info.len()].copy_from_slice(&info);
                self.infos.push(info);
                count += 1;
            }
        }
        count
    }
}
