//! Core port of `code/qcommon/cvar.c` (cvar store, validation, flags,
//! latching, restart, info strings). Console commands and VM handles are
//! deferred to the command/files/VM integration slices.

use std::collections::HashMap;
use std::fmt;

use crate::q_shared::{
    c_atof, info_set_value_for_key, info_set_value_for_key_big, q_isanumber, q_isintegral,
};

pub const MAX_CVARS: usize = 2048;
pub const CVAR_ARCHIVE: i32 = 0x0001;
pub const CVAR_USERINFO: i32 = 0x0002;
pub const CVAR_SERVERINFO: i32 = 0x0004;
pub const CVAR_SYSTEMINFO: i32 = 0x0008;
pub const CVAR_INIT: i32 = 0x0010;
pub const CVAR_LATCH: i32 = 0x0020;
pub const CVAR_ROM: i32 = 0x0040;
pub const CVAR_USER_CREATED: i32 = 0x0080;
pub const CVAR_TEMP: i32 = 0x0100;
pub const CVAR_CHEAT: i32 = 0x0200;
pub const CVAR_NORESTART: i32 = 0x0400;
pub const CVAR_SERVER_CREATED: i32 = 0x0800;
pub const CVAR_VM_CREATED: i32 = 0x1000;
pub const CVAR_PROTECTED: i32 = 0x2000;
pub const CVAR_MODIFIED: i32 = 0x4000_0000;
pub const CVAR_NONEXISTENT: i32 = i32::MIN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CvarError {
    NullParameter,
    TooManyCvars,
    Protected,
}

impl fmt::Display for CvarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NullParameter => f.write_str("Cvar_Get: NULL parameter"),
            Self::TooManyCvars => f.write_str("Too many cvars, cannot create a new one"),
            Self::Protected => f.write_str("restricted source tried to modify protected cvar"),
        }
    }
}
impl std::error::Error for CvarError {}

#[derive(Clone, Debug)]
pub struct Cvar {
    pub name: Vec<u8>,
    pub string: Vec<u8>,
    pub reset_string: Vec<u8>,
    pub latched_string: Option<Vec<u8>>,
    pub flags: i32,
    pub modified: bool,
    pub modification_count: i32,
    pub value: f32,
    pub integer: i32,
    pub validate: bool,
    pub integral: bool,
    pub min: f32,
    pub max: f32,
    pub description: Option<Vec<u8>>,
}

#[derive(Debug)]
pub struct CvarSystem {
    slots: Vec<Option<Cvar>>,
    order: Vec<usize>,
    names: HashMap<Vec<u8>, usize>,
    cheats: Option<usize>,
    modified_flags: i32,
}

fn c_str(s: &[u8]) -> &[u8] {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    &s[..end]
}

fn lower_name(s: &[u8]) -> Vec<u8> {
    c_str(s).iter().map(u8::to_ascii_lowercase).collect()
}

fn c_atoi(s: &[u8]) -> i32 {
    let s = c_str(s);
    let mut i = 0_usize;
    while i < s.len() && i8::from_ne_bytes([s[i]]) <= 32 {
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

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C cvar validation casts float to int for integral values"
)]
fn trunc_i32(value: f32) -> i32 {
    value as i32
}

/// `Cvar_ValidateString`.
#[must_use]
pub fn cvar_validate_string(s: Option<&[u8]>) -> bool {
    let Some(s) = s else {
        return false;
    };
    let s = c_str(s);
    !s.iter().any(|&b| b == b'\\' || b == b'"' || b == b';')
}

impl Default for CvarSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl CvarSystem {
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: std::iter::repeat_with(|| None).take(MAX_CVARS).collect(),
            order: Vec::new(),
            names: HashMap::new(),
            cheats: None,
            modified_flags: 0,
        }
    }

    /// `Cvar_Init` core: creates the `sv_cheats` ROM/system cvar. Command
    /// registrations (`print`, `set`, `toggle`, `cvarlist`, ...) are deferred
    /// until the command/cvar integration slice.
    pub fn init(&mut self) {
        if let Ok(idx) = self.get(Some(b"sv_cheats"), Some(b"1"), CVAR_ROM | CVAR_SYSTEMINFO) {
            self.cheats = Some(idx);
        }
    }

    fn find_index(&self, name: &[u8]) -> Option<usize> {
        let key = lower_name(name);
        self.names
            .get(&key)
            .copied()
            .filter(|&idx| self.slots.get(idx).is_some_and(Option::is_some))
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "C truncates validated float to int then converts back to float"
    )]
    fn validate_at(&self, idx: usize, value: &[u8]) -> Vec<u8> {
        let Some(var) = self.slots.get(idx).and_then(Option::as_ref) else {
            return c_str(value).to_vec();
        };
        let value = c_str(value);
        if !var.validate {
            return value.to_vec();
        }
        let mut changed = false;
        let mut valuef;
        if q_isanumber(value) {
            valuef = c_atof(value);
            if var.integral && !q_isintegral(valuef) {
                valuef = trunc_i32(valuef) as f32;
                changed = true;
            }
        } else {
            valuef = c_atof(&var.reset_string);
            changed = true;
        }
        if valuef < var.min {
            valuef = var.min;
            changed = true;
        } else if valuef > var.max {
            valuef = var.max;
            changed = true;
        }
        if changed {
            if q_isintegral(valuef) {
                trunc_i32(valuef).to_string().into_bytes()
            } else {
                format!("{:.6}", f64::from(valuef)).into_bytes()
            }
        } else {
            value.to_vec()
        }
    }

    /// `Cvar_Get`.
    ///
    /// # Errors
    ///
    /// Returns an error for null parameters or when the 2048-slot table is full.
    pub fn get(
        &mut self,
        var_name: Option<&[u8]>,
        var_value: Option<&[u8]>,
        flags: i32,
    ) -> Result<usize, CvarError> {
        let (Some(var_name), Some(var_value)) = (var_name, var_value) else {
            return Err(CvarError::NullParameter);
        };
        let var_name = if cvar_validate_string(Some(var_name)) {
            c_str(var_name).to_vec()
        } else {
            b"BADNAME".to_vec()
        };
        let var_value = c_str(var_value).to_vec();
        if let Some(idx) = self.find_index(&var_name) {
            let mut value = self.validate_at(idx, &var_value);
            let mut flags = flags;
            {
                let Some(var) = self.slots.get_mut(idx).and_then(Option::as_mut) else {
                    return Err(CvarError::TooManyCvars);
                };
                if var.flags & CVAR_VM_CREATED != 0 {
                    if flags & CVAR_VM_CREATED == 0 {
                        var.flags &= !CVAR_VM_CREATED;
                    }
                } else if var.flags & CVAR_USER_CREATED == 0 && flags & CVAR_VM_CREATED != 0 {
                    flags &= !CVAR_VM_CREATED;
                }
                if var.flags & CVAR_USER_CREATED != 0 {
                    var.flags &= !CVAR_USER_CREATED;
                    var.reset_string.clone_from(&value);
                    if flags & CVAR_ROM != 0 {
                        var.latched_string = Some(value.clone());
                    }
                }
                if var.flags & CVAR_SERVER_CREATED != 0 {
                    if flags & CVAR_SERVER_CREATED == 0 {
                        var.flags &= !CVAR_SERVER_CREATED;
                    }
                } else if flags & CVAR_SERVER_CREATED != 0 {
                    flags &= !CVAR_SERVER_CREATED;
                }
                var.flags |= flags;
                if var.reset_string.is_empty() {
                    var.reset_string.clone_from(&value);
                }
            }
            if let Some(latched) = self.slots[idx]
                .as_mut()
                .and_then(|v| v.latched_string.take())
            {
                value = latched;
                let _ = self.set2(&var_name, Some(&value), true);
            }
            self.modified_flags |= flags;
            return Ok(idx);
        }
        let Some(index) = self.slots.iter().position(Option::is_none) else {
            return Err(CvarError::TooManyCvars);
        };
        let var = Cvar {
            name: var_name.clone(),
            string: var_value.clone(),
            reset_string: var_value.clone(),
            latched_string: None,
            flags,
            modified: true,
            modification_count: 1,
            value: c_atof(&var_value),
            integer: c_atoi(&var_value),
            validate: false,
            integral: false,
            min: 0.0,
            max: 0.0,
            description: None,
        };
        self.slots[index] = Some(var);
        self.order.insert(0, index);
        self.names.insert(lower_name(&var_name), index);
        self.modified_flags |= flags;
        Ok(index)
    }

    /// `Cvar_Set2`; returns the cvar slot handle when the variable exists/was
    /// created.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean force parameter"
    )]
    pub fn set2(&mut self, var_name: &[u8], value: Option<&[u8]>, force: bool) -> Option<usize> {
        let var_name = if cvar_validate_string(Some(var_name)) {
            c_str(var_name).to_vec()
        } else {
            b"BADNAME".to_vec()
        };
        let Some(idx) = self.find_index(&var_name) else {
            let value = value?;
            return self
                .get(
                    Some(&var_name),
                    Some(value),
                    if force { 0 } else { CVAR_USER_CREATED },
                )
                .ok();
        };
        let mut value = match value {
            Some(v) => c_str(v).to_vec(),
            None => self.slots[idx]
                .as_ref()
                .map_or_else(Vec::new, |v| v.reset_string.clone()),
        };
        value = self.validate_at(idx, &value);
        let flags = self.slots[idx].as_ref().map_or(0, |v| v.flags);
        let current = self.slots[idx]
            .as_ref()
            .map_or_else(Vec::new, |v| v.string.clone());
        if flags & CVAR_LATCH != 0
            && self.slots[idx]
                .as_ref()
                .is_some_and(|v| v.latched_string.is_some())
        {
            let latched = self.slots[idx]
                .as_ref()
                .and_then(|v| v.latched_string.clone());
            if value == current {
                if let Some(var) = self.slots[idx].as_mut() {
                    var.latched_string = None;
                }
                return Some(idx);
            }
            if latched.as_deref() == Some(value.as_slice()) {
                return Some(idx);
            }
        } else if value == current {
            return Some(idx);
        }
        self.modified_flags |= flags;
        if !force {
            if flags & CVAR_ROM != 0 {
                return Some(idx);
            }
            if flags & CVAR_INIT != 0 {
                return Some(idx);
            }
            if flags & CVAR_CHEAT != 0 {
                let cheats_enabled = self
                    .cheats
                    .and_then(|i| self.slots.get(i))
                    .and_then(Option::as_ref)
                    .is_some_and(|v| v.integer != 0);
                if !cheats_enabled {
                    return Some(idx);
                }
            }
            if flags & CVAR_LATCH != 0 {
                if let Some(var) = self.slots[idx].as_mut() {
                    if var.latched_string.is_some() {
                        if var.latched_string.as_deref() == Some(value.as_slice()) {
                            return Some(idx);
                        }
                        var.latched_string = None;
                    } else if var.string == value {
                        return Some(idx);
                    }
                    var.latched_string = Some(value);
                    var.modified = true;
                    var.modification_count = var.modification_count.wrapping_add(1);
                }
                return Some(idx);
            }
        } else if let Some(var) = self.slots[idx].as_mut() {
            var.latched_string = None;
        }
        if self.slots[idx].as_ref().is_some_and(|v| v.string == value) {
            return Some(idx);
        }
        if let Some(var) = self.slots[idx].as_mut() {
            var.modified = true;
            var.modification_count = var.modification_count.wrapping_add(1);
            var.string.clone_from(&value);
            var.value = c_atof(&value);
            var.integer = c_atoi(&value);
        }
        Some(idx)
    }

    /// `Cvar_Set` (force).
    pub fn set(&mut self, var_name: &[u8], value: &[u8]) {
        let _ = self.set2(var_name, Some(value), true);
    }

    /// `Cvar_SetLatched` (non-force).
    pub fn set_latched(&mut self, var_name: &[u8], value: &[u8]) {
        let _ = self.set2(var_name, Some(value), false);
    }

    /// `Cvar_SetSafe`.
    ///
    /// # Errors
    ///
    /// Returns [`CvarError::Protected`] when the cvar has `CVAR_PROTECTED`.
    pub fn set_safe(&mut self, var_name: &[u8], value: Option<&[u8]>) -> Result<(), CvarError> {
        let flags = self.flags(var_name);
        if flags != CVAR_NONEXISTENT && flags & CVAR_PROTECTED != 0 {
            return Err(CvarError::Protected);
        }
        if let Some(value) = value {
            self.set(var_name, value);
        } else {
            let _ = self.set2(var_name, None, true);
        }
        Ok(())
    }

    fn format_value(value: f32) -> Vec<u8> {
        if q_isintegral(value) {
            trunc_i32(value).to_string().into_bytes()
        } else {
            format!("{:.6}", f64::from(value)).into_bytes()
        }
    }

    /// `Cvar_SetValue`.
    pub fn set_value(&mut self, var_name: &[u8], value: f32) {
        let val = Self::format_value(value);
        self.set(var_name, &val);
    }

    /// `Cvar_SetValueSafe`.
    ///
    /// # Errors
    ///
    /// Returns [`CvarError::Protected`] for protected cvars.
    pub fn set_value_safe(&mut self, var_name: &[u8], value: f32) -> Result<(), CvarError> {
        let val = Self::format_value(value);
        self.set_safe(var_name, Some(&val))
    }

    /// `Cvar_Reset`.
    pub fn reset(&mut self, var_name: &[u8]) {
        let _ = self.set2(var_name, None, false);
    }

    /// `Cvar_ForceReset`.
    pub fn force_reset(&mut self, var_name: &[u8]) {
        let _ = self.set2(var_name, None, true);
    }

    /// `Cvar_SetCheatState`.
    pub fn set_cheat_state(&mut self) {
        let order = self.order.clone();
        for idx in order {
            let Some(var) = self.slots.get(idx).and_then(Option::as_ref) else {
                continue;
            };
            if var.flags & CVAR_CHEAT != 0 {
                let name = var.name.clone();
                let reset = var.reset_string.clone();
                let differs = var.string != reset;
                if let Some(slot) = self.slots.get_mut(idx).and_then(Option::as_mut) {
                    slot.latched_string = None;
                }
                if differs {
                    self.set(&name, &reset);
                }
            }
        }
    }

    /// `Cvar_Flags`.
    #[must_use]
    pub fn flags(&self, var_name: &[u8]) -> i32 {
        match self.find_index(var_name) {
            None => CVAR_NONEXISTENT,
            Some(idx) => {
                let var = self.slots[idx].as_ref();
                var.map_or(CVAR_NONEXISTENT, |v| {
                    if v.modified {
                        v.flags | CVAR_MODIFIED
                    } else {
                        v.flags
                    }
                })
            }
        }
    }

    /// `Cvar_VariableValue`.
    #[must_use]
    pub fn variable_value(&self, var_name: &[u8]) -> f32 {
        self.find_index(var_name)
            .and_then(|idx| self.slots[idx].as_ref())
            .map_or(0.0, |v| v.value)
    }

    /// `Cvar_VariableIntegerValue`.
    #[must_use]
    pub fn variable_integer_value(&self, var_name: &[u8]) -> i32 {
        self.find_index(var_name)
            .and_then(|idx| self.slots[idx].as_ref())
            .map_or(0, |v| v.integer)
    }

    /// `Cvar_VariableString`.
    #[must_use]
    pub fn variable_string(&self, var_name: &[u8]) -> Vec<u8> {
        self.find_index(var_name)
            .and_then(|idx| self.slots[idx].as_ref())
            .map_or_else(Vec::new, |v| v.string.clone())
    }

    /// `Cvar_Flags != CVAR_NONEXISTENT`.
    #[must_use]
    pub fn exists(&self, var_name: &[u8]) -> bool {
        self.find_index(var_name).is_some()
    }

    #[must_use]
    pub fn reset_string(&self, var_name: &[u8]) -> Option<Vec<u8>> {
        self.slots
            .get(self.find_index(var_name)?)?
            .as_ref()
            .map(|v| v.reset_string.clone())
    }

    #[must_use]
    pub fn latched_string(&self, var_name: &[u8]) -> Option<Vec<u8>> {
        self.slots
            .get(self.find_index(var_name)?)?
            .as_ref()
            .and_then(|v| v.latched_string.clone())
    }

    #[must_use]
    pub fn modification_count(&self, var_name: &[u8]) -> i32 {
        self.find_index(var_name)
            .and_then(|idx| self.slots[idx].as_ref())
            .map_or(-1, |v| v.modification_count)
    }

    /// `Cvar_Unset` by name.
    pub fn unset(&mut self, var_name: &[u8]) -> bool {
        let Some(idx) = self.find_index(var_name) else {
            return false;
        };
        self.remove_index(idx);
        true
    }

    fn remove_index(&mut self, idx: usize) {
        let Some(var) = self.slots[idx].take() else {
            return;
        };
        self.modified_flags |= var.flags;
        let key = lower_name(&var.name);
        self.names.remove(&key);
        if let Some(pos) = self.order.iter().position(|&i| i == idx) {
            self.order.remove(pos);
        }
    }

    /// `Cvar_Restart`.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean unsetVM parameter"
    )]
    pub fn restart(&mut self, unset_vm: bool) {
        let mut i = 0_usize;
        while i < self.order.len() {
            let idx = self.order[i];
            let Some(var) = self.slots.get(idx).and_then(Option::as_ref) else {
                i += 1;
                continue;
            };
            let flags = var.flags;
            if flags & CVAR_USER_CREATED != 0 || (unset_vm && flags & CVAR_VM_CREATED != 0) {
                self.remove_index(idx);
                continue;
            }
            if flags & (CVAR_ROM | CVAR_INIT | CVAR_NORESTART) == 0 {
                let name = var.name.clone();
                let reset = var.reset_string.clone();
                let _ = self.set2(&name, Some(&reset), false);
            }
            i += 1;
        }
    }

    /// `Cvar_InfoString`.
    #[must_use]
    pub fn info_string(&self, bit: i32) -> Vec<u8> {
        let mut info = Vec::new();
        for &idx in &self.order {
            if let Some(var) = self.slots.get(idx).and_then(Option::as_ref)
                && !var.name.is_empty()
                && var.flags & bit != 0
            {
                let _ = info_set_value_for_key(&mut info, &var.name, &var.string);
            }
        }
        info
    }

    /// `Cvar_InfoString_Big`.
    #[must_use]
    pub fn info_string_big(&self, bit: i32) -> Vec<u8> {
        let mut info = Vec::new();
        for &idx in &self.order {
            if let Some(var) = self.slots.get(idx).and_then(Option::as_ref)
                && !var.name.is_empty()
                && var.flags & bit != 0
            {
                let _ = info_set_value_for_key_big(&mut info, &var.name, &var.string);
            }
        }
        info
    }

    /// `Cvar_CheckRange`.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean integral parameter"
    )]
    pub fn check_range(&mut self, var_name: &[u8], min: f32, max: f32, integral: bool) {
        let Some(idx) = self.find_index(var_name) else {
            return;
        };
        let (name, string) = {
            let Some(var) = self.slots[idx].as_mut() else {
                return;
            };
            var.validate = true;
            var.min = min;
            var.max = max;
            var.integral = integral;
            (var.name.clone(), var.string.clone())
        };
        self.set(&name, &string);
    }

    /// `Cvar_SetDescription`.
    pub fn set_description(&mut self, var_name: &[u8], description: &[u8]) {
        let desc = c_str(description);
        if desc.is_empty() {
            return;
        }
        if let Some(idx) = self.find_index(var_name)
            && let Some(var) = self.slots[idx].as_mut()
        {
            var.description = Some(desc.to_vec());
        }
    }

    #[must_use]
    pub fn description(&self, var_name: &[u8]) -> Option<Vec<u8>> {
        self.find_index(var_name)
            .and_then(|idx| self.slots[idx].as_ref())
            .and_then(|v| v.description.clone())
    }

    #[must_use]
    pub const fn modified_flags(&self) -> i32 {
        self.modified_flags
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.order.len()
    }

    #[must_use]
    pub fn ordered_names(&self) -> Vec<Vec<u8>> {
        self.order
            .iter()
            .filter_map(|&idx| self.slots.get(idx).and_then(Option::as_ref))
            .map(|v| v.name.clone())
            .collect()
    }
}
