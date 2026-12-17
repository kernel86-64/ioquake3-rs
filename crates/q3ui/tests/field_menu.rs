//! Integration tests for `ioq3_q3ui::field_menu`.

use ioq3_q3ui::field_menu::{K_CHAR_FLAG, menu_field_init, menu_field_key};
use ioq3_q3ui::qmenu::{
    K_DEL, K_DOWNARROW, K_ENTER, K_HOME, K_INS, K_JOY1, K_KP_ENTER, K_LEFTARROW, K_RIGHTARROW,
    K_TAB, K_UPARROW, MENU_BUZZ_SOUND, MField, QMF_LOWERCASE, QMF_NUMBERSONLY, QMF_SMALLFONT,
    QMF_UPPERCASE,
};
use ioq3_q3ui::types::{BIGCHAR_HEIGHT, BIGCHAR_WIDTH, SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH};

fn field() -> MField {
    let mut f = MField::new(8, 64);
    f.buffer.extend_from_slice(b"hello");
    f.cursor = 5;
    f.scroll = 0;
    f
}

#[test]
fn init_default_font_bounds() {
    let mut f = field();
    let (left, top, right, bottom) = menu_field_init(&mut f, "name", 0, 100, 50);
    // clear() resets the buffer
    assert_eq!(f.buffer, Vec::<u8>::new());
    assert_eq!(f.cursor, 0);
    assert_eq!(f.scroll, 0);
    let l = (4 + 1) * BIGCHAR_WIDTH;
    assert_eq!(left, 100 - l);
    assert_eq!(top, 50);
    assert_eq!(right, 100 + BIGCHAR_WIDTH + 8 * BIGCHAR_WIDTH);
    assert_eq!(bottom, 50 + BIGCHAR_HEIGHT);
}

#[test]
fn init_small_font_bounds() {
    let mut f = field();
    let (left, _, right, bottom) = menu_field_init(&mut f, "ab", QMF_SMALLFONT, 200, 10);
    let l = (2 + 1) * SMALLCHAR_WIDTH;
    assert_eq!(left, 200 - l);
    assert_eq!(right, 200 + SMALLCHAR_WIDTH + 8 * SMALLCHAR_WIDTH);
    assert_eq!(bottom, 10 + SMALLCHAR_HEIGHT);
}

#[test]
fn init_empty_name_has_no_label() {
    let mut f = field();
    let (left, _, right, _) = menu_field_init(&mut f, "", QMF_SMALLFONT, 200, 10);
    assert_eq!(left, 200);
    assert_eq!(right, 200 + SMALLCHAR_WIDTH + 8 * SMALLCHAR_WIDTH);
}

#[test]
fn enter_keys_rewrite_to_tab() {
    for key in [K_ENTER, K_KP_ENTER, K_JOY1] {
        let mut f = field();
        let mut k = key;
        let mut overstrike = false;
        assert_eq!(
            menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None),
            0
        );
        assert_eq!(k, K_TAB);
    }
}

#[test]
fn navigation_keys_pass_through_unchanged() {
    for key in [K_TAB, K_DOWNARROW, K_UPARROW] {
        let mut f = field();
        let original = key;
        let mut k = key;
        let mut overstrike = false;
        assert_eq!(
            menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None),
            0
        );
        assert_eq!(k, original);
    }
}

#[test]
fn uppercase_and_lowercase_conversion() {
    let mut f = MField::new(8, 64);
    let mut k = K_CHAR_FLAG | i32::from(b'a');
    let mut overstrike = false;
    menu_field_key(
        &mut f,
        QMF_UPPERCASE,
        &mut k,
        &mut overstrike,
        false,
        false,
        None,
    );
    assert_eq!(f.buffer, b"A");

    let mut f = MField::new(8, 64);
    let mut k = K_CHAR_FLAG | i32::from(b'A');
    menu_field_key(
        &mut f,
        QMF_LOWERCASE,
        &mut k,
        &mut overstrike,
        false,
        false,
        None,
    );
    assert_eq!(f.buffer, b"a");

    // No conversion flags: char inserted as-is.
    let mut f = MField::new(8, 64);
    let mut k = K_CHAR_FLAG | i32::from(b'x');
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert_eq!(f.buffer, b"x");
}

#[test]
fn numbers_only_rejects_alpha_with_buzz() {
    let mut f = MField::new(8, 64);
    let before = (f.buffer.clone(), f.cursor, f.scroll);
    let mut k = K_CHAR_FLAG | i32::from(b'z');
    let mut overstrike = false;
    assert_eq!(
        menu_field_key(
            &mut f,
            QMF_NUMBERSONLY,
            &mut k,
            &mut overstrike,
            false,
            false,
            None
        ),
        MENU_BUZZ_SOUND
    );
    assert_eq!((f.buffer.clone(), f.cursor, f.scroll), before);

    // Digits still pass through.
    let mut k = K_CHAR_FLAG | i32::from(b'7');
    menu_field_key(
        &mut f,
        QMF_NUMBERSONLY,
        &mut k,
        &mut overstrike,
        false,
        false,
        None,
    );
    assert_eq!(f.buffer, b"7");
}

#[test]
fn non_char_keys_route_to_key_down_event() {
    // K_LEFTARROW moves the cursor back.
    let mut f = field();
    let mut k = K_LEFTARROW;
    let mut overstrike = false;
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert_eq!(f.cursor, 4);

    // K_RIGHTARROW moves it forward again.
    let mut k = K_RIGHTARROW;
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert_eq!(f.cursor, 5);

    // K_HOME jumps to the start.
    let mut k = K_HOME;
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert_eq!((f.cursor, f.scroll), (0, 0));

    // K_DEL removes the character at the cursor.
    let mut k = K_DEL;
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert_eq!(f.buffer, b"ello");
}

#[test]
fn insert_toggles_overstrike() {
    let mut f = field();
    let mut k = K_INS;
    let mut overstrike = false;
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert!(overstrike);
    menu_field_key(&mut f, 0, &mut k, &mut overstrike, false, false, None);
    assert!(!overstrike);
}
