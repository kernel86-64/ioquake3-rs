//! Port of `code/botlib/l_libvar.c` bot library variable list.

#[derive(Clone, Debug)]
pub struct LibVar {
    pub name: Vec<u8>,
    pub string: Vec<u8>,
    pub value: f32,
    pub modified: bool,
}

#[derive(Debug, Default)]
pub struct LibVarSystem {
    vars: Vec<LibVar>,
}

fn c_str(s: &[u8]) -> &[u8] {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    &s[..end]
}

/// `LibVarStringValue`.
#[must_use]
pub fn lib_var_string_value(s: &[u8]) -> f32 {
    let s = c_str(s);
    let mut dotfound = 0_i32;
    let mut value = 0.0_f32;
    let mut i = 0_usize;
    while i < s.len() && s[i] != 0 {
        let ch = s[i];
        if !ch.is_ascii_digit() {
            if dotfound != 0 || ch != b'.' {
                return 0.0;
            }
            dotfound = 10;
            i += 1;
        }
        let Some(&digit_byte) = s.get(i) else { break };
        if dotfound != 0 {
            #[expect(
                clippy::as_conversions,
                clippy::cast_precision_loss,
                reason = "C converts char/int to float in LibVarStringValue"
            )]
            {
                value += (f32::from(digit_byte) - f32::from(b'0')) / (dotfound as f32);
            }
            dotfound *= 10;
        } else {
            value = value * 10.0_f32 + (f32::from(digit_byte) - f32::from(b'0'));
        }
        i += 1;
    }
    value
}

impl LibVarSystem {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn find(&self, name: &[u8]) -> Option<usize> {
        let name = c_str(name);
        self.vars
            .iter()
            .position(|v| bot_c_stricmp(&v.name, name) == 0)
    }

    /// `LibVar`.
    pub fn lib_var(&mut self, name: &[u8], value: &[u8]) -> usize {
        if let Some(idx) = self.find(name) {
            return idx;
        }
        let value = c_str(value).to_vec();
        let var = LibVar {
            name: c_str(name).to_vec(),
            value: lib_var_string_value(&value),
            string: value,
            modified: true,
        };
        self.vars.insert(0, var);
        0
    }

    /// `LibVarGetString`.
    #[must_use]
    pub fn get_string(&self, name: &[u8]) -> Vec<u8> {
        self.find(name)
            .map_or_else(Vec::new, |idx| self.vars[idx].string.clone())
    }

    /// `LibVarGetValue`.
    #[must_use]
    pub fn get_value(&self, name: &[u8]) -> f32 {
        self.find(name).map_or(0.0, |idx| self.vars[idx].value)
    }

    /// `LibVarString`.
    pub fn lib_var_string(&mut self, name: &[u8], value: &[u8]) -> Vec<u8> {
        let idx = self.lib_var(name, value);
        self.vars[idx].string.clone()
    }

    /// `LibVarValue`.
    pub fn lib_var_value(&mut self, name: &[u8], value: &[u8]) -> f32 {
        let idx = self.lib_var(name, value);
        self.vars[idx].value
    }

    /// `LibVarSet`.
    pub fn set(&mut self, name: &[u8], value: &[u8]) {
        let value = c_str(value).to_vec();
        let Some(idx) = self.find(name) else {
            let var = LibVar {
                name: c_str(name).to_vec(),
                string: Vec::new(),
                value: 0.0,
                modified: false,
            };
            self.vars.insert(0, var);
            self.vars[0].string.clone_from(&value);
            self.vars[0].value = lib_var_string_value(&value);
            self.vars[0].modified = true;
            return;
        };
        self.vars[idx].string.clone_from(&value);
        self.vars[idx].value = lib_var_string_value(&value);
        self.vars[idx].modified = true;
    }

    /// `LibVarChanged`.
    #[must_use]
    pub fn changed(&self, name: &[u8]) -> bool {
        self.find(name).is_some_and(|idx| self.vars[idx].modified)
    }

    /// `LibVarSetNotModified`.
    pub fn set_not_modified(&mut self, name: &[u8]) {
        if let Some(idx) = self.find(name) {
            self.vars[idx].modified = false;
        }
    }

    /// `LibVarDeAllocAll`.
    pub fn clear(&mut self) {
        self.vars.clear();
    }

    #[must_use]
    pub fn var_exists(&self, name: &[u8]) -> bool {
        self.find(name).is_some()
    }
}

/// Compare names case-insensitively (`Q_stricmp` behavior for ASCII names).
pub(crate) fn bot_c_stricmp(a: &[u8], b: &[u8]) -> i32 {
    use ioq3_qcommon::q_shared::q_stricmp;
    q_stricmp(Some(a), Some(b))
}
