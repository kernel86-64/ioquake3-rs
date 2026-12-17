//! Port of the text-field menu helpers from `code/q3_ui/ui_mfield.c`.

#![expect(clippy::fn_params_excessive_bools, reason = "mirrors C trap flags")]
#![expect(
    clippy::many_single_char_names,
    reason = "mirrors C MenuField_Init/Key parameter names"
)]

use crate::qmenu::{
    K_DOWNARROW, K_ENTER, K_JOY1, K_JOY2, K_JOY3, K_JOY4, K_KP_DOWNARROW, K_KP_ENTER, K_KP_UPARROW,
    K_TAB, K_UPARROW, MENU_BUZZ_SOUND, MField, QMF_LOWERCASE, QMF_NUMBERSONLY, QMF_SMALLFONT,
    QMF_UPPERCASE,
};
use crate::types::{BIGCHAR_HEIGHT, BIGCHAR_WIDTH, SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH};

/// Flag marking a key value as a literal character (from `ui_menu.c`).
pub const K_CHAR_FLAG: i32 = 1024;

const LOWER_A: i32 = 97; // b'a'
const UPPER_A: i32 = 65; // b'A'

/// Port of `MenuField_Init`: clears the field and computes its bounds.
#[must_use]
pub fn menu_field_init(
    field: &mut MField,
    name: &str,
    flags: u32,
    x: i32,
    y: i32,
) -> (i32, i32, i32, i32) {
    field.clear();

    let (w, h) = if flags & QMF_SMALLFONT != 0 {
        (SMALLCHAR_WIDTH, SMALLCHAR_HEIGHT)
    } else {
        (BIGCHAR_WIDTH, BIGCHAR_HEIGHT)
    };

    let len = i32::try_from(name.len()).unwrap_or(i32::MAX);
    let l = if name.is_empty() { 0 } else { (len + 1) * w };

    let left = x - l;
    let top = y;
    let right = x + w + field.width_in_chars * w;
    let bottom = y + h;

    (left, top, right, bottom)
}

/// Port of `MenuField_Key`: routes a key event to the text field.
pub fn menu_field_key(
    field: &mut MField,
    flags: u32,
    key: &mut i32,
    overstrike_mode: &mut bool,
    shift_down: bool,
    ctrl_down: bool,
    paste: Option<&[u8]>,
) -> i32 {
    let keycode = *key;

    if keycode == K_KP_ENTER
        || keycode == K_ENTER
        || keycode == K_JOY1
        || keycode == K_JOY2
        || keycode == K_JOY3
        || keycode == K_JOY4
    {
        *key = K_TAB;
        return 0;
    }

    if keycode == K_TAB
        || keycode == K_KP_DOWNARROW
        || keycode == K_DOWNARROW
        || keycode == K_KP_UPARROW
        || keycode == K_UPARROW
    {
        return 0;
    }

    if keycode & K_CHAR_FLAG != 0 {
        let mut ch = keycode & !K_CHAR_FLAG;
        if flags & QMF_UPPERCASE != 0 && (LOWER_A..=LOWER_A + 25).contains(&ch) {
            ch -= LOWER_A - UPPER_A;
        } else if flags & QMF_LOWERCASE != 0 && (UPPER_A..=UPPER_A + 25).contains(&ch) {
            ch -= UPPER_A - LOWER_A;
        } else if flags & QMF_NUMBERSONLY != 0
            && ((LOWER_A..=LOWER_A + 25).contains(&ch) || (UPPER_A..=UPPER_A + 25).contains(&ch))
        {
            return MENU_BUZZ_SOUND;
        }
        field.char_event(ch, *overstrike_mode, paste);
    } else {
        field.key_down_event(keycode, shift_down, ctrl_down, overstrike_mode, paste);
    }

    0
}
