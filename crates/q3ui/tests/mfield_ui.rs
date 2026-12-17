use ioq3_q3ui::qmenu::*;

fn field() -> MField {
    MField::new(10, 0)
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "test helper mirrors the C overstrike flag"
)]
fn type_text(edit: &mut MField, text: &[u8], overstrike: bool) {
    for &b in text {
        edit.char_event(i32::from(b), overstrike, None);
    }
}

#[test]
fn mfield_editing_matches_c_rules() {
    let mut edit = field();
    type_text(&mut edit, b"hello", false);
    assert_eq!(edit.as_str_bytes(), b"hello");
    assert_eq!(edit.cursor, 5);
    edit.key_down_event(K_LEFTARROW, false, false, &mut false, None);
    edit.key_down_event(K_LEFTARROW, false, false, &mut false, None);
    assert_eq!(edit.cursor, 3);
    edit.char_event(i32::from(b'X'), false, None);
    assert_eq!(edit.as_str_bytes(), b"helXlo");
    assert_eq!(edit.cursor, 4);
    edit.key_down_event(K_HOME, false, false, &mut false, None);
    assert_eq!(edit.cursor, 0);
    edit.char_event(1, false, None); // ctrl-a home
    edit.key_down_event(K_END, false, false, &mut false, None);
    assert_eq!(edit.cursor, edit.len());
    edit.key_down_event(K_DEL, false, false, &mut false, None);
    assert_eq!(edit.as_str_bytes(), b"helXlo");
    edit.key_down_event(K_HOME, false, false, &mut false, None);
    edit.key_down_event(K_DEL, false, false, &mut false, None);
    assert_eq!(edit.as_str_bytes(), b"elXlo");
    edit.char_event(8, false, None); // cursor 0 -> backspace no-op
    assert_eq!(edit.as_str_bytes(), b"elXlo");
    edit.key_down_event(K_END, false, false, &mut false, None);
    edit.char_event(8, false, None); // ctrl-h backspace
    assert_eq!(edit.as_str_bytes(), b"elXl");
    edit.char_event(3, false, None); // ctrl-c clear
    assert!(edit.is_empty());
    assert_eq!(edit.cursor, 0);
    assert_eq!(edit.scroll, 0);
}

#[test]
fn mfield_overstrike_limits_and_scroll() {
    let mut edit = MField::new(4, 6);
    type_text(&mut edit, b"abcdef", false);
    assert_eq!(edit.as_str_bytes(), b"abcdef");
    assert_eq!(edit.cursor, 5); // C stops incrementing at maxchars-1
    assert_eq!(edit.scroll, 3);
    edit.char_event(i32::from(b'g'), false, None);
    assert_eq!(edit.as_str_bytes(), b"abcdef");
    edit.key_down_event(K_HOME, false, false, &mut false, None);
    let mut overstrike = true;
    edit.char_event(i32::from(b'Z'), overstrike, None);
    assert_eq!(edit.as_str_bytes(), b"Zbcdef");
    edit.key_down_event(K_INS, false, false, &mut overstrike, None);
    assert!(!overstrike);
    edit.paste(b"123", overstrike);
    assert_eq!(edit.as_str_bytes(), b"Zbcdef");
    edit.key_down_event(K_INS, true, false, &mut overstrike, Some(b"XY"));
    assert_eq!(edit.as_str_bytes(), b"Zbcdef");
    edit.char_event(22, false, Some(b"Q")); // ctrl-v paste
    assert_eq!(edit.as_str_bytes(), b"Zbcdef");
    let mut edit2 = MField::new(16, 0);
    edit2.paste(b"abc", false);
    assert_eq!(edit2.as_str_bytes(), b"abc");
    let mut over = false;
    edit2.key_down_event(K_INS, true, false, &mut over, Some(b"XY"));
    assert_eq!(edit2.as_str_bytes(), b"abcXY");
    edit2.char_event(22, false, Some(b"Q"));
    assert_eq!(edit2.as_str_bytes(), b"abcXYQ");
    edit2.key_down_event(K_HOME, false, false, &mut over, None);
    edit2.key_down_event(K_INS, false, false, &mut over, None);
    assert!(over);
    edit2.char_event(i32::from(b'Z'), over, None);
    assert_eq!(edit2.as_str_bytes(), b"ZbcXYQ");
}
