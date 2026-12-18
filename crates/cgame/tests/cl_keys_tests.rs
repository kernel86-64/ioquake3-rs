use ioq3_cgame::cl_keys::{
    ConnActiveState, EditMode, K_ALT, K_AUX1, K_AUX16, K_BACKSPACE, K_CHAR_FLAG, K_CONSOLE, K_CTRL,
    K_DEL, K_DOWNARROW, K_END, K_ENTER, K_ESCAPE, K_F1, K_F12, K_F15, K_HOME, K_INS, K_JOY1,
    K_JOY32, K_KP_ENTER, K_KP_EQUALS, K_KP_HOME, K_LAST_KEY, K_LEFTARROW, K_MOUSE1, K_MOUSE5,
    K_MWHEELDOWN, K_MWHEELUP, K_PAD0_A, K_PAD0_TOUCHPAD, K_PAUSE, K_PGDN, K_PGUP, K_RIGHTARROW,
    K_SHIFT, K_SPACE, K_SUPER, K_TAB, K_UPARROW, K_WORLD_0, K_WORLD_95, KEY_NAMES, KEYCATCH_CGAME,
    KEYCATCH_CONSOLE, KEYCATCH_MESSAGE, KEYCATCH_UI, KeyPress, KeyRouteAction, KeySystem, MAX_KEYS,
    key_keynum_to_string, key_name_completions, key_string_to_keynum,
};

#[test]
fn keycode_and_catcher_constants_match_keycodes_h() {
    assert_eq!(K_TAB, 9, "K_TAB value");
    assert_eq!(K_ENTER, 13, "K_ENTER value");
    assert_eq!(K_ESCAPE, 27, "K_ESCAPE value");
    assert_eq!(K_SPACE, 32, "K_SPACE value");
    assert_eq!(K_BACKSPACE, 127, "K_BACKSPACE value");
    assert_eq!(K_UPARROW, 132, "K_UPARROW value");
    assert_eq!(K_RIGHTARROW, 135, "K_RIGHTARROW value");
    assert_eq!(K_ALT, 136, "K_ALT value");
    assert_eq!(K_CTRL, 137, "K_CTRL value");
    assert_eq!(K_SHIFT, 138, "K_SHIFT value");
    assert_eq!(K_INS, 139, "K_INS value");
    assert_eq!(K_END, 144, "K_END value");
    assert_eq!(K_F1, 145, "K_F1 value");
    assert_eq!(K_F12, 156, "K_F12 value");
    assert_eq!(K_F15, 159, "K_F15 value");
    assert_eq!(K_KP_HOME, 160, "K_KP_HOME value");
    assert_eq!(K_KP_ENTER, 169, "K_KP_ENTER value");
    assert_eq!(K_KP_EQUALS, 177, "K_KP_EQUALS value");
    assert_eq!(K_MOUSE1, 178, "K_MOUSE1 value");
    assert_eq!(K_MOUSE5, 182, "K_MOUSE5 value");
    assert_eq!(K_MWHEELDOWN, 183, "K_MWHEELDOWN value");
    assert_eq!(K_MWHEELUP, 184, "K_MWHEELUP value");
    assert_eq!(K_JOY1, 185, "K_JOY1 value");
    assert_eq!(K_JOY32, 216, "K_JOY32 value");
    assert_eq!(K_AUX1, 217, "K_AUX1 value");
    assert_eq!(K_AUX16, 232, "K_AUX16 value");
    assert_eq!(K_WORLD_0, 233, "K_WORLD_0 value");
    assert_eq!(K_WORLD_95, 328, "K_WORLD_95 value");
    assert_eq!(K_SUPER, 329, "K_SUPER value");
    assert_eq!(K_PAD0_A, 340, "K_PAD0_A value");
    assert_eq!(K_PAD0_TOUCHPAD, 370, "K_PAD0_TOUCHPAD value");
    assert_eq!(K_CONSOLE, 371, "K_CONSOLE value");
    assert_eq!(MAX_KEYS, 372, "MAX_KEYS value");
    assert_eq!(K_LAST_KEY, 256, "K_LAST_KEY value");
    assert_eq!(K_CHAR_FLAG, 1024, "K_CHAR_FLAG value");

    assert_eq!(KEYCATCH_CONSOLE, 1, "KEYCATCH_CONSOLE bit");
    assert_eq!(KEYCATCH_UI, 2, "KEYCATCH_UI bit");
    assert_eq!(KEYCATCH_MESSAGE, 4, "KEYCATCH_MESSAGE bit");
    assert_eq!(KEYCATCH_CGAME, 8, "KEYCATCH_CGAME bit");
}

#[test]
fn string_keynum_roundtrip_ascii_and_special_chars() {
    for byte in b'a'..=b'z' {
        let s = String::from(char::from(byte));
        let keynum = key_string_to_keynum(&s).expect("lowercase ASCII letter parses");
        assert_eq!(keynum, i32::from(byte), "lowercase letter keynum for {s}");
        assert_eq!(
            key_keynum_to_string(keynum),
            s,
            "lowercase letter round-trip for {s}"
        );

        let upper = s.to_ascii_uppercase();
        assert_eq!(
            key_string_to_keynum(&upper),
            Some(i32::from(byte)),
            "uppercase ASCII letter {upper} lowercases to {s}"
        );
    }

    for byte in *b"09-=/[]~" {
        let s = String::from(char::from(byte));
        let keynum = key_string_to_keynum(&s).expect("printable ASCII punctuation parses");
        assert_eq!(keynum, i32::from(byte), "ASCII punctuation keynum for {s}");
        assert_eq!(
            key_keynum_to_string(keynum),
            s,
            "ASCII punctuation round-trip for {s}"
        );
    }

    // Special ASCII cases: space -> SPACE, semicolon -> SEMICOLON, quote -> 0x22.
    assert_eq!(
        key_string_to_keynum(" "),
        Some(K_SPACE),
        "single space char maps to K_SPACE"
    );
    assert_eq!(
        key_keynum_to_string(K_SPACE),
        "SPACE",
        "K_SPACE formats as SPACE"
    );
    assert_eq!(
        key_string_to_keynum(";"),
        Some(i32::from(b';')),
        "raw semicolon parses"
    );
    assert_eq!(
        key_string_to_keynum("semicolon"),
        Some(i32::from(b';')),
        "SEMICOLON name parses case-insensitively"
    );
    assert_eq!(
        key_keynum_to_string(i32::from(b';')),
        "SEMICOLON",
        "semicolon formats as SEMICOLON"
    );
    assert_eq!(
        key_string_to_keynum("\""),
        Some(i32::from(b'"')),
        "raw quote parses"
    );
    assert_eq!(
        key_keynum_to_string(i32::from(b'"')),
        "0x22",
        "quote formats as hex to avoid breaking bind syntax"
    );
    assert_eq!(
        key_string_to_keynum("0x22"),
        Some(i32::from(b'"')),
        "0x22 parses back to quote keynum"
    );
}

#[test]
fn string_keynum_roundtrip_named_keys() {
    let named_samples = [
        ("ESCAPE", "escape", K_ESCAPE),
        ("MOUSE1", "MoUsE1", K_MOUSE1),
        ("MWHEELUP", "mwheelup", K_MWHEELUP),
        ("MWHEELDOWN", "MWheelDown", K_MWHEELDOWN),
        ("KP_ENTER", "kp_enter", K_KP_ENTER),
        ("F12", "f12", K_F12),
        ("SPACE", "space", K_SPACE),
        ("BACKSPACE", "BackSpace", K_BACKSPACE),
        ("DEL", "del", K_DEL),
        ("PGUP", "pgup", K_PGUP),
        ("PGDN", "pgdn", K_PGDN),
        ("HOME", "home", K_HOME),
        ("DOWNARROW", "downarrow", K_DOWNARROW),
        ("LEFTARROW", "leftarrow", K_LEFTARROW),
        ("PAUSE", "pause", K_PAUSE),
        ("WINDOWS", "windows", K_SUPER),
        ("PAD0_A", "pad0_a", K_PAD0_A),
    ];
    for (canonical, mixed, expected_keynum) in named_samples {
        assert_eq!(
            key_string_to_keynum(canonical),
            Some(expected_keynum),
            "canonical name {canonical}"
        );
        assert_eq!(
            key_string_to_keynum(mixed),
            Some(expected_keynum),
            "case-insensitive name {mixed}"
        );
        assert_eq!(
            key_keynum_to_string(expected_keynum),
            canonical,
            "keynum {expected_keynum} formats back to {canonical}"
        );
    }

    // Exhaustive round-trip across the entire KEY_NAMES table.
    assert_eq!(
        key_name_completions().count(),
        KEY_NAMES.len(),
        "completion iterator yields every named key"
    );
    for &(name, keynum) in KEY_NAMES {
        assert_eq!(
            key_string_to_keynum(name),
            Some(keynum),
            "table entry {name} parses"
        );
        assert_eq!(
            key_keynum_to_string(keynum),
            name,
            "table entry {name} formats identically"
        );
    }
}

#[test]
fn string_keynum_roundtrip_hex_and_invalid_inputs() {
    assert_eq!(key_string_to_keynum("0x00"), Some(0), "0x00 parses to 0");
    assert_eq!(key_keynum_to_string(0), "0x00", "0 formats as 0x00");
    assert_eq!(key_string_to_keynum("0x11"), Some(0x11), "0x11 parses");
    assert_eq!(key_keynum_to_string(0x11), "0x11", "0x11 formats as hex");
    assert_eq!(
        key_string_to_keynum("0x1b"),
        Some(K_ESCAPE),
        "0x1b parses to K_ESCAPE"
    );
    assert_eq!(
        key_string_to_keynum("0x1B"),
        Some(K_ESCAPE),
        "0x1B parses uppercase hex digits"
    );
    assert_eq!(
        key_string_to_keynum("0x173"),
        Some(K_CONSOLE),
        "0x173 parses to K_CONSOLE"
    );
    assert_eq!(
        key_keynum_to_string(K_CONSOLE),
        "0x173",
        "K_CONSOLE falls back to round-trippable hex"
    );

    // Invalid inputs and out-of-range sentinels.
    assert_eq!(key_string_to_keynum(""), None, "empty string returns None");
    assert_eq!(key_string_to_keynum("\0"), None, "NUL byte returns None");
    assert_eq!(key_string_to_keynum("0x"), None, "bare 0x returns None");
    assert_eq!(
        key_string_to_keynum("0X1b"),
        None,
        "uppercase 0X prefix rejected like Com_HexStrToInt"
    );
    assert_eq!(
        key_string_to_keynum("0x1g"),
        None,
        "non-hex digit returns None"
    );
    assert_eq!(
        key_string_to_keynum("0x174"),
        None,
        "hex == MAX_KEYS is out of range"
    );
    assert_eq!(
        key_string_to_keynum("0x100000001"),
        None,
        "overflowing hex string rejected safely"
    );
    assert_eq!(
        key_string_to_keynum("NOT_A_KEY"),
        None,
        "unknown key name returns None"
    );
    assert_eq!(
        key_string_to_keynum("é"),
        None,
        "multi-byte UTF-8 returns None"
    );

    assert_eq!(
        key_keynum_to_string(-1),
        "<KEY NOT FOUND>",
        "-1 returns <KEY NOT FOUND>"
    );
    assert_eq!(
        key_keynum_to_string(-2),
        "<OUT OF RANGE>",
        "-2 returns <OUT OF RANGE>"
    );
    let max_i32 = i32::try_from(MAX_KEYS).expect("MAX_KEYS fits in i32");
    assert_eq!(
        key_keynum_to_string(max_i32),
        "<OUT OF RANGE>",
        "MAX_KEYS returns <OUT OF RANGE>"
    );
}

#[test]
fn bind_unbind_bindlist_and_write_bindings_config() {
    let mut keys = KeySystem::new();
    assert_eq!(
        keys.write_bindings(),
        "unbindall\n",
        "empty key system still emits unbindall header"
    );
    assert!(keys.bind_list().is_empty(), "initial bind_list is empty");

    // Out-of-range operations are safe no-ops.
    keys.set_binding(-1, "quit");
    keys.set_binding(999, "quit");
    assert_eq!(keys.get_binding(-1), None, "negative key has no binding");
    assert_eq!(keys.get_binding(999), None, "high OOB key has no binding");

    // Bind several keys via keynum and key name.
    keys.set_binding(K_TAB, "+scores");
    keys.set_binding(K_SPACE, "+moveup");
    keys.set_binding(i32::from(b'"'), "say quote");
    keys.set_binding(i32::from(b';'), "say semi");
    assert_eq!(
        keys.bind_name("W", "+forward"),
        Some(i32::from(b'w')),
        "bind_name resolves uppercase W to lowercase w"
    );
    assert_eq!(
        keys.bind_name("mouse1", "+attack"),
        Some(K_MOUSE1),
        "bind_name resolves mouse1 case-insensitively"
    );
    assert_eq!(
        keys.bind_name("NO_SUCH_KEY", "cmd"),
        None,
        "bind_name returns None for unknown key"
    );

    assert_eq!(
        keys.get_binding(i32::from(b'w')),
        Some("+forward"),
        "w binding stored"
    );
    assert_eq!(
        keys.get_key("+FORWARD"),
        Some(i32::from(b'w')),
        "get_key matches case-insensitively"
    );
    assert_eq!(keys.get_key(""), None, "get_key ignores empty string");
    assert_eq!(
        keys.get_key("+unbound"),
        None,
        "get_key returns None when missing"
    );

    let expected_cfg = concat!(
        "unbindall\n",
        "bind TAB \"+scores\"\n",
        "bind SPACE \"+moveup\"\n",
        "bind 0x22 \"say quote\"\n",
        "bind SEMICOLON \"say semi\"\n",
        "bind w \"+forward\"\n",
        "bind MOUSE1 \"+attack\"\n",
    );
    assert_eq!(
        keys.write_bindings(),
        expected_cfg,
        "write_bindings emits unbindall + sorted bind lines"
    );

    assert_eq!(
        keys.bind_list(),
        vec![
            (String::from("TAB"), String::from("+scores")),
            (String::from("SPACE"), String::from("+moveup")),
            (String::from("0x22"), String::from("say quote")),
            (String::from("SEMICOLON"), String::from("say semi")),
            (String::from("w"), String::from("+forward")),
            (String::from("MOUSE1"), String::from("+attack")),
        ],
        "bind_list matches bindings in ascending keynum order"
    );

    // Unbind single key by number and by name, and via empty binding.
    keys.unbind(K_TAB);
    assert_eq!(keys.get_binding(K_TAB), None, "unbind clears K_TAB");
    assert_eq!(
        keys.unbind_name("MOUSE1"),
        Some(K_MOUSE1),
        "unbind_name resolves MOUSE1"
    );
    assert_eq!(
        keys.get_binding(K_MOUSE1),
        None,
        "unbind_name cleared MOUSE1"
    );
    keys.set_binding(K_SPACE, "");
    assert_eq!(
        keys.get_binding(K_SPACE),
        None,
        "setting empty binding clears key"
    );

    // Unbind all clears remaining bindings.
    keys.unbind_all();
    assert!(
        keys.bind_list().is_empty(),
        "unbind_all removes all bindings"
    );
    assert_eq!(
        keys.write_bindings(),
        "unbindall\n",
        "write_bindings after unbind_all emits only header"
    );
}

#[test]
fn parse_binding_button_translation_and_semicolon_multi_commands() {
    let mut keys = KeySystem::new();
    let w = i32::from(b'w');
    let f = i32::from(b'f');
    let g = i32::from(b'g');
    let t = i32::from(b't');

    keys.set_binding(w, "+forward");
    keys.set_binding(f, "  +forward; weapon 3; \t +attack; ");
    keys.set_binding(g, "say hello");
    keys.set_binding(t, "ToggleConsole");

    // Simple +action press and release.
    assert_eq!(
        keys.parse_binding(w, KeyPress::Down, 1000, ConnActiveState::Active),
        vec!["+forward 119 1000"],
        "+forward emits +action with keynum and timestamp on Down"
    );
    assert_eq!(
        keys.parse_binding(w, KeyPress::Up, 1250, ConnActiveState::Active),
        vec!["-forward 119 1250"],
        "+forward translates to -forward with keynum and timestamp on Up"
    );

    // Multi-command semicolon binding.
    assert_eq!(
        keys.parse_binding(f, KeyPress::Down, 500, ConnActiveState::Active),
        vec!["+forward 102 500", "weapon 3", "+attack 102 500"],
        "multi-command binding runs all segments on Down"
    );
    assert_eq!(
        keys.parse_binding(f, KeyPress::Up, 620, ConnActiveState::Active),
        vec!["-forward 102 620", "-attack 102 620"],
        "multi-command binding only emits -action segments on Up"
    );

    // Normal command only runs on Down, never on Up.
    assert_eq!(
        keys.parse_binding(g, KeyPress::Down, 700, ConnActiveState::Active),
        vec!["say hello"],
        "normal command executes on Down"
    );
    assert!(
        keys.parse_binding(g, KeyPress::Up, 750, ConnActiveState::Active)
            .is_empty(),
        "normal command does not execute on Up"
    );

    // Disconnected with no catcher suppresses all bindings.
    assert!(
        keys.parse_binding(w, KeyPress::Down, 800, ConnActiveState::Disconnected)
            .is_empty(),
        "disconnected with no catcher suppresses Down binding"
    );
    assert!(
        keys.parse_binding(w, KeyPress::Up, 800, ConnActiveState::Disconnected)
            .is_empty(),
        "disconnected with no catcher suppresses Up binding"
    );

    // With KEYCATCH_UI active: regular commands and +down suppressed, but +up (when connected)
    // and CL_BindUICommand ("toggleconsole"/"togglemenu") are allowed.
    keys.set_catcher(KEYCATCH_UI);
    assert!(
        keys.parse_binding(w, KeyPress::Down, 900, ConnActiveState::Active)
            .is_empty(),
        "UI catcher suppresses +forward Down"
    );
    assert_eq!(
        keys.parse_binding(w, KeyPress::Up, 910, ConnActiveState::Active),
        vec!["-forward 119 910"],
        "UI catcher still allows -forward release while connected"
    );
    assert!(
        keys.parse_binding(w, KeyPress::Up, 910, ConnActiveState::Disconnected)
            .is_empty(),
        "UI catcher suppresses -forward release when disconnected"
    );
    assert_eq!(
        keys.parse_binding(t, KeyPress::Down, 920, ConnActiveState::Disconnected),
        vec!["ToggleConsole"],
        "UI catcher allows toggleconsole even while disconnected"
    );

    // With KEYCATCH_CONSOLE set, even CL_BindUICommand is blocked, but -action release still fires.
    keys.set_catcher(KEYCATCH_UI | KEYCATCH_CONSOLE);
    assert!(
        keys.parse_binding(t, KeyPress::Down, 930, ConnActiveState::Active)
            .is_empty(),
        "console catcher blocks toggleconsole bind"
    );
    assert_eq!(
        keys.parse_binding(w, KeyPress::Up, 940, ConnActiveState::Active),
        vec!["-forward 119 940"],
        "console catcher still allows -forward release while connected"
    );
}

#[test]
fn key_event_tracks_down_repeats_clear_states_and_special_combos() {
    let mut keys = KeySystem::new();
    let w = i32::from(b'w');
    keys.set_binding(w, "+forward");

    // Press, autorepeat, and release tracking.
    let act1 = keys.key_event(w, KeyPress::Down, 100, ConnActiveState::Active);
    assert_eq!(
        act1,
        KeyRouteAction::ExecCommands(vec![String::from("+forward 119 100")]),
        "first w press runs +forward"
    );
    assert!(keys.is_down(w), "w is marked down");
    assert_eq!(keys.repeats(w), 1, "initial press has repeats == 1");
    assert_eq!(keys.any_key_down(), 1, "any_key_down == 1");

    let _ = keys.key_event(w, KeyPress::Down, 150, ConnActiveState::Active);
    assert_eq!(keys.repeats(w), 2, "second press increments repeats to 2");
    assert_eq!(
        keys.any_key_down(),
        1,
        "autorepeat does not double-increment any_key_down"
    );

    let act_up = keys.key_event(w, KeyPress::Up, 200, ConnActiveState::Active);
    assert_eq!(
        act_up,
        KeyRouteAction::ExecCommands(vec![String::from("-forward 119 200")]),
        "w release runs -forward"
    );
    assert!(!keys.is_down(w), "w is up after release");
    assert_eq!(keys.repeats(w), 0, "repeats reset to 0 on release");
    assert_eq!(keys.any_key_down(), 0, "any_key_down returns to 0");

    // Extra release clamps any_key_down at 0.
    let _ = keys.key_event(w, KeyPress::Up, 210, ConnActiveState::Active);
    assert_eq!(keys.any_key_down(), 0, "any_key_down saturates at 0");

    // clear_states_commands emits release commands for held keys and preserves bindings.
    let _ = keys.key_event(w, KeyPress::Down, 300, ConnActiveState::Active);
    let flushed = keys.clear_states_commands(ConnActiveState::Active);
    assert_eq!(
        flushed,
        vec![String::from("-forward 119 0")],
        "clear_states_commands flushes -forward at time 0"
    );
    assert!(!keys.is_down(w), "clear_states_commands releases key");
    assert_eq!(
        keys.get_binding(w),
        Some("+forward"),
        "clearing states preserves bindings"
    );

    // set_catcher clears states on change, preserves when unchanged.
    let _ = keys.key_event(w, KeyPress::Down, 400, ConnActiveState::Active);
    keys.set_catcher(0);
    assert!(keys.is_down(w), "set_catcher with same value keeps state");
    keys.set_catcher(KEYCATCH_UI);
    assert!(!keys.is_down(w), "set_catcher with new value clears states");
    keys.set_catcher(0);

    // K_CONSOLE toggles console and clears states; K_CONSOLE Up is ignored.
    let _ = keys.key_event(w, KeyPress::Down, 500, ConnActiveState::Active);
    assert_eq!(
        keys.key_event(K_CONSOLE, KeyPress::Down, 510, ConnActiveState::Active),
        KeyRouteAction::ToggleConsole,
        "K_CONSOLE toggles console"
    );
    assert!(!keys.is_down(w), "K_CONSOLE clears held key states");
    assert_eq!(
        keys.key_event(K_CONSOLE, KeyPress::Up, 520, ConnActiveState::Active),
        KeyRouteAction::None,
        "K_CONSOLE Up does not dispatch"
    );

    // Shift+Escape toggles console and clears states.
    let _ = keys.key_event(K_SHIFT, KeyPress::Down, 600, ConnActiveState::Active);
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 610, ConnActiveState::Active),
        KeyRouteAction::ToggleConsole,
        "Shift+Escape toggles console"
    );
    assert!(!keys.is_down(K_SHIFT), "Shift+Escape clears K_SHIFT state");

    // Alt+Enter toggles fullscreen once per press (no autorepeat).
    let _ = keys.key_event(K_ALT, KeyPress::Down, 700, ConnActiveState::Active);
    assert_eq!(
        keys.key_event(K_ENTER, KeyPress::Down, 710, ConnActiveState::Active),
        KeyRouteAction::ToggleFullscreen,
        "Alt+Enter triggers fullscreen toggle on initial press"
    );
    assert_eq!(
        keys.key_event(K_ENTER, KeyPress::Down, 720, ConnActiveState::Active),
        KeyRouteAction::None,
        "Alt+Enter suppresses autorepeat"
    );
    let _ = keys.key_event(K_ENTER, KeyPress::Up, 730, ConnActiveState::Active);
    assert_eq!(
        keys.key_event(K_ENTER, KeyPress::Down, 740, ConnActiveState::Active),
        KeyRouteAction::ToggleFullscreen,
        "Alt+Enter triggers again after release"
    );

    // EditMode accessors.
    assert_eq!(
        keys.edit_mode(),
        EditMode::Insert,
        "default edit mode is Insert"
    );
    keys.set_edit_mode(EditMode::Overstrike);
    assert_eq!(
        keys.edit_mode(),
        EditMode::Overstrike,
        "set_edit_mode switches to Overstrike"
    );
}

#[test]
fn key_event_escape_routing_across_catchers_and_connection_states() {
    let mut keys = KeySystem::new();

    // Priority 1: KEYCATCH_MESSAGE cleared first even when CGAME, UI, and CONSOLE are set.
    keys.set_catcher(KEYCATCH_MESSAGE | KEYCATCH_CGAME | KEYCATCH_UI | KEYCATCH_CONSOLE);
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 10, ConnActiveState::Active),
        KeyRouteAction::ClearMessage,
        "Escape clears KEYCATCH_MESSAGE first"
    );
    assert_eq!(
        keys.catcher(),
        KEYCATCH_CGAME | KEYCATCH_UI | KEYCATCH_CONSOLE,
        "KEYCATCH_MESSAGE bit cleared"
    );

    // Priority 2: KEYCATCH_CGAME cleared next even when UI and CONSOLE are set.
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 20, ConnActiveState::Active),
        KeyRouteAction::ClearCgame,
        "Escape clears KEYCATCH_CGAME second"
    );
    assert_eq!(
        keys.catcher(),
        KEYCATCH_UI | KEYCATCH_CONSOLE,
        "KEYCATCH_CGAME bit cleared"
    );

    // Priority 3: With KEYCATCH_UI set, Escape forwards to UI.
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 30, ConnActiveState::Active),
        KeyRouteAction::SendToUi(K_ESCAPE, KeyPress::Down),
        "Escape forwards to UI when KEYCATCH_UI is set"
    );

    // Priority 4: Without KEYCATCH_UI, Escape depends on connection state.
    keys.set_catcher(0);
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 40, ConnActiveState::Active),
        KeyRouteAction::OpenInGameMenu,
        "Escape in Active state opens in-game menu"
    );
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 50, ConnActiveState::Connecting),
        KeyRouteAction::ForceMainMenu,
        "Escape while Connecting forces main menu"
    );
    assert_eq!(
        keys.key_event(
            K_ESCAPE,
            KeyPress::Down,
            60,
            ConnActiveState::DemoOrCinematic
        ),
        KeyRouteAction::ForceMainMenu,
        "Escape during DemoOrCinematic forces main menu"
    );
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 70, ConnActiveState::Disconnected),
        KeyRouteAction::None,
        "Escape while Disconnected without UI does nothing"
    );

    // Even with KEYCATCH_CONSOLE set (and no KEYCATCH_UI), Escape opens in-game menu when active.
    keys.set_catcher(KEYCATCH_CONSOLE);
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 80, ConnActiveState::Active),
        KeyRouteAction::OpenInGameMenu,
        "Escape with console open in Active game opens in-game menu"
    );
    assert_eq!(
        keys.key_event(K_ESCAPE, KeyPress::Down, 90, ConnActiveState::Disconnected),
        KeyRouteAction::None,
        "Escape with console open while Disconnected returns None"
    );

    // Demo/cinematic remaps ASCII keys and MOUSE1 (with catcher == 0) to K_ESCAPE -> ForceMainMenu.
    keys.set_catcher(0);
    keys.set_binding(K_F1, "screenshot");
    assert_eq!(
        keys.key_event(
            i32::from(b'a'),
            KeyPress::Down,
            100,
            ConnActiveState::DemoOrCinematic
        ),
        KeyRouteAction::ForceMainMenu,
        "ASCII key during demo/cinematic remaps to Escape -> ForceMainMenu"
    );
    assert_eq!(
        keys.key_event(
            K_MOUSE1,
            KeyPress::Down,
            110,
            ConnActiveState::DemoOrCinematic
        ),
        KeyRouteAction::ForceMainMenu,
        "MOUSE1 during demo/cinematic remaps to Escape -> ForceMainMenu"
    );
    assert_eq!(
        keys.key_event(K_F1, KeyPress::Down, 120, ConnActiveState::DemoOrCinematic),
        KeyRouteAction::ExecCommands(vec![String::from("screenshot")]),
        "F1 (>= 128, != MOUSE1) does not remap to Escape during demo/cinematic"
    );
}

#[test]
fn key_event_and_char_event_catcher_priority_routing() {
    let mut keys = KeySystem::new();
    let a = i32::from(b'a');
    let k = i32::from(b'k');
    keys.set_binding(k, "togglemenu");

    // KEYCATCH_CONSOLE has highest priority on normal key down.
    keys.set_catcher(KEYCATCH_CONSOLE | KEYCATCH_UI | KEYCATCH_CGAME | KEYCATCH_MESSAGE);
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 10, ConnActiveState::Active),
        KeyRouteAction::SendToConsole(a),
        "console catcher wins over UI/cgame/message on key down"
    );
    assert_eq!(
        keys.char_event(a, ConnActiveState::Active),
        KeyRouteAction::SendToConsole(a),
        "char_event routes to console first"
    );

    // KEYCATCH_UI next on key down, key up, and char event (with K_CHAR_FLAG).
    keys.set_catcher(KEYCATCH_UI | KEYCATCH_CGAME | KEYCATCH_MESSAGE);
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 20, ConnActiveState::Active),
        KeyRouteAction::SendToUi(a, KeyPress::Down),
        "UI catcher wins over cgame/message on key down"
    );
    assert_eq!(
        keys.key_event(a, KeyPress::Up, 25, ConnActiveState::Active),
        KeyRouteAction::SendToUi(a, KeyPress::Up),
        "UI catcher receives key up"
    );
    assert_eq!(
        keys.key_event(k, KeyPress::Down, 26, ConnActiveState::Active),
        KeyRouteAction::ExecCommands(vec![String::from("togglemenu")]),
        "UI catcher allows togglemenu bind execution"
    );
    assert_eq!(
        keys.char_event(a, ConnActiveState::Active),
        KeyRouteAction::SendToUi(a | K_CHAR_FLAG, KeyPress::Down),
        "char_event ORs K_CHAR_FLAG for UI"
    );

    // KEYCATCH_CGAME next on key down and key up.
    keys.set_catcher(KEYCATCH_CGAME | KEYCATCH_MESSAGE);
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 30, ConnActiveState::Active),
        KeyRouteAction::SendToCgame(a, KeyPress::Down),
        "cgame catcher wins over message on key down"
    );
    assert_eq!(
        keys.key_event(a, KeyPress::Up, 35, ConnActiveState::Active),
        KeyRouteAction::SendToCgame(a, KeyPress::Up),
        "cgame catcher receives key up"
    );

    // KEYCATCH_MESSAGE handles key down and char events; ignores key up.
    keys.set_catcher(KEYCATCH_MESSAGE);
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 40, ConnActiveState::Active),
        KeyRouteAction::SendToMessage(a),
        "message catcher receives key down"
    );
    assert_eq!(
        keys.key_event(a, KeyPress::Up, 45, ConnActiveState::Active),
        KeyRouteAction::None,
        "message catcher does not receive unbound key up"
    );
    assert_eq!(
        keys.char_event(a, ConnActiveState::Active),
        KeyRouteAction::SendToMessage(a),
        "char_event routes to message field"
    );

    // No catcher: Disconnected falls back to console; Active returns None for unbound keys.
    keys.set_catcher(0);
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 50, ConnActiveState::Disconnected),
        KeyRouteAction::SendToConsole(a),
        "disconnected with no catcher routes key down to console"
    );
    assert_eq!(
        keys.char_event(a, ConnActiveState::Disconnected),
        KeyRouteAction::SendToConsole(a),
        "disconnected with no catcher routes char to console"
    );
    assert_eq!(
        keys.key_event(a, KeyPress::Down, 60, ConnActiveState::Active),
        KeyRouteAction::None,
        "active game with unbound key returns None"
    );
    assert_eq!(
        keys.char_event(a, ConnActiveState::Active),
        KeyRouteAction::None,
        "active game with no catcher drops char_event"
    );

    // ASCII DEL (127 / K_BACKSPACE) is always ignored by char_event.
    keys.set_catcher(KEYCATCH_CONSOLE);
    assert_eq!(
        keys.char_event(K_BACKSPACE, ConnActiveState::Active),
        KeyRouteAction::None,
        "char_event ignores ASCII DEL (127)"
    );
}
