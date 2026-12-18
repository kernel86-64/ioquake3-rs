//! Integration tests for the Quake III: Team Arena `.menu` script parser.

use std::collections::HashMap;
use std::error::Error;
use std::fmt::Write as _;

use ioq3_q3ui::ta_menu_parser::{
    ITEM_ALIGN_CENTER, ITEM_TEXTSTYLE_SHADOWED, MAX_INCLUDE_DEPTH, TaColor, TaItemDef, TaItemType,
    TaMenuDef, TaMenuFile, TaParseError, TaRect, WINDOW_AUTOWRAPPED, WINDOW_BACKCOLORSET,
    WINDOW_BORDER_FULL, WINDOW_DECORATION, WINDOW_FORECOLORSET, WINDOW_HORIZONTAL,
    WINDOW_OOB_CLICK, WINDOW_POPUP, WINDOW_STYLE_FILLED, WINDOW_STYLE_SHADER, WINDOW_VISIBLE,
    WINDOW_WRAPPED, parse_menu_script, parse_menu_with_includes,
};

fn assert_approx(actual: f32, expected: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff < 1e-5,
        "{label}: expected {expected}, got {actual} (diff {diff})"
    );
}

fn assert_color_approx(actual: TaColor, expected: [f32; 4], label: &str) {
    assert_approx(actual.r(), expected[0], label);
    assert_approx(actual.g(), expected[1], label);
    assert_approx(actual.b(), expected[2], label);
    assert_approx(actual.a(), expected[3], label);
}

fn assert_rect_approx(actual: TaRect, expected: [f32; 4], label: &str) {
    assert_approx(actual.x, expected[0], label);
    assert_approx(actual.y, expected[1], label);
    assert_approx(actual.w, expected[2], label);
    assert_approx(actual.h, expected[3], label);
}

fn must_parse(source: &str) -> TaMenuFile {
    match parse_menu_script(source) {
        Ok(file) => file,
        Err(err) => panic!("expected script to parse cleanly, got error: {err}"),
    }
}

fn must_fail(source: &str) -> TaParseError {
    match parse_menu_script(source) {
        Ok(file) => panic!("expected parse error, but succeeded with {file:?}"),
        Err(err) => err,
    }
}

#[test]
fn parse_full_asset_global_def() {
    let script = r#"
        assetGlobalDef {
            font "fonts/fontImage_24.dat" 24
            smallFont "fonts/fontImage_16.dat" 16
            bigFont "fonts/fontImage_48.dat" 48
            cursor "ui/assets/3_cursor3"
            gradientBar "ui/assets/gradientbar2.tga"
            itemFocusSound "sound/misc/menu2.wav"
            menuEnterSound "sound/misc/menu1.wav"
            menuExitSound "sound/misc/menu3.wav"
            menuBuzzSound "sound/misc/menu4.wav"
            fadeClamp 1.0
            fadeCycle 20
            fadeAmount 0.1
            shadowX 5.0
            shadowY -3.5
            shadowColor 0.1 0.2 0.3 0.25
        }
    "#;

    let file = must_parse(script);
    assert!(file.menus.is_empty(), "expected no menus");
    let Some(assets) = file.assets else {
        panic!("expected parsed assetGlobalDef");
    };
    assert_eq!(
        assets.font,
        Some(("fonts/fontImage_24.dat".to_owned(), 24)),
        "font should match path and point size"
    );
    assert_eq!(
        assets.small_font,
        Some(("fonts/fontImage_16.dat".to_owned(), 16)),
        "smallFont should match path and point size"
    );
    assert_eq!(
        assets.big_font,
        Some(("fonts/fontImage_48.dat".to_owned(), 48)),
        "bigFont should match path and point size"
    );
    assert_eq!(
        assets.cursor.as_deref(),
        Some("ui/assets/3_cursor3"),
        "cursor shader should match"
    );
    assert_eq!(
        assets.gradient_bar.as_deref(),
        Some("ui/assets/gradientbar2.tga"),
        "gradientBar shader should match"
    );
    assert_eq!(
        assets.item_focus_sound.as_deref(),
        Some("sound/misc/menu2.wav"),
        "itemFocusSound should match"
    );
    assert_approx(assets.fade_clamp, 1.0, "fadeClamp");
    assert_eq!(assets.fade_cycle, 20, "fadeCycle should match");
    assert_approx(assets.fade_amount, 0.1, "fadeAmount");
    assert_approx(assets.shadow_x, 5.0, "shadowX");
    assert_approx(assets.shadow_y, -3.5, "shadowY");
    assert_color_approx(assets.shadow_color, [0.1, 0.2, 0.3, 0.25], "shadowColor");
}

const MULTI_ITEM_MENU_SCRIPT: &str = r#"
    menuDef {
        name "setup_menu"
        fullScreen MENU_TRUE
        rect 0 0 640 480
        style WINDOW_STYLE_FILLED
        border WINDOW_BORDER_FULL
        borderSize 2.0
        visible 1
        popup
        outOfBoundsClick
        forecolor 1 1 1 1
        backcolor 0 0 0 0.75
        bordercolor 0.5 0.5 0.5 1.0
        outlinecolor 0.8 0.2 0.2 0.5
        focuscolor 1.0 0.75 0.0 1.0
        disablecolor 0.4 0.4 0.4 0.6
        background "ui/assets/bg_setup"
        soundLoop "music/sonic1.wav"
        fadeClamp 1.0
        fadeCycle 10
        fadeAmount 0.05
        onOpen { play "sound/misc/menu1.wav" ; show grp_main }
        onClose { hide grp_main }
        onESC { close setup_menu ; open main }

        itemDef {
            name "btn_apply"
            group "grp_main"
            type ITEM_TYPE_BUTTON
            text "Apply"
            rect 20 420 120 30
            style WINDOW_STYLE_SHADER
            background "ui/assets/button_back"
            textscale 0.45
            textalign ITEM_ALIGN_CENTER
            textalignx 60.0
            textaligny 22.0
            textstyle ITEM_TEXTSTYLE_SHADOWED
            forecolor 0.9 0.9 0.9 1.0
            visible 1
            action { play "sound/misc/menu1.wav" ; close setup_menu ; open main }
            mouseEnter { setcolor backcolor 0.2 0.2 0.5 1 }
            mouseExit { setcolor backcolor 0 0 0 0 }
            onFocus { show btn_hint }
            leaveFocus { hide btn_hint }
        }

        itemDef {
            name "fld_name"
            type ITEM_TYPE_EDITFIELD
            text "Name:"
            cvar "name"
            maxChars 32
            maxPaintChars 18
            rect 20 60 260 20
            visible 1
        }

        itemDef {
            name "sld_volume"
            type ITEM_TYPE_SLIDER
            text "Volume:"
            cvarFloat "s_volume" 0.8 0.0 1.0
            horizontalscroll
            rect 20 100 260 20
            visible 1
        }

        itemDef {
            name "lst_servers"
            type ITEM_TYPE_LISTBOX
            feeder FEEDER_SERVERS
            elementwidth 120
            elementheight 18
            elementtype LISTBOX_TEXT
            columns 2 0 180 32 180 80 12
            special 4.5
            rect 20 140 300 200
            visible 1
            doubleclick { uiScript JoinServer }
        }

        itemDef {
            name "od_model"
            ownerdraw UI_PLAYERMODEL
            ownerdrawFlag UI_SHOW_LEADER
            rect 360 60 240 320
            visible 1
        }

        itemDef {
            name "mlt_quality"
            type ITEM_TYPE_MULTI
            cvar "r_texturebits"
            cvarStrList { "Default", "0", "16-bit", "16", "32-bit", "32" }
            rect 20 360 260 20
            visible 1
        }

        itemDef {
            name "lbl_banner"
            type ITEM_TYPE_TEXT
            text "Settings"
            decoration
            wrapped
            autowrapped
            rect 20 12 200 24
            visible 1
        }
    }
"#;

fn assert_setup_menu_properties(menu: &TaMenuDef) {
    assert_eq!(menu.window.name, "setup_menu", "menu name should match");
    assert!(menu.full_screen, "menu should be fullscreen");
    assert_rect_approx(menu.window.rect, [0.0, 0.0, 640.0, 480.0], "menu rect");
    assert_eq!(menu.window.style, WINDOW_STYLE_FILLED, "menu style");
    assert_eq!(menu.window.border, WINDOW_BORDER_FULL, "menu border");
    assert_approx(menu.window.border_size, 2.0, "menu borderSize");
    assert!(menu.window.visible, "menu should be visible");
    let expected_flags = WINDOW_VISIBLE
        | WINDOW_POPUP
        | WINDOW_OOB_CLICK
        | WINDOW_FORECOLORSET
        | WINDOW_BACKCOLORSET;
    assert_eq!(
        menu.window.flags & expected_flags,
        expected_flags,
        "menu window flags should all be set"
    );
    assert_color_approx(menu.window.forecolor, [1.0, 1.0, 1.0, 1.0], "forecolor");
    assert_color_approx(menu.window.backcolor, [0.0, 0.0, 0.0, 0.75], "backcolor");
    assert_color_approx(menu.window.bordercolor, [0.5, 0.5, 0.5, 1.0], "bordercolor");
    assert_color_approx(
        menu.window.outlinecolor,
        [0.8, 0.2, 0.2, 0.5],
        "outlinecolor",
    );
    assert_color_approx(menu.focus_color, [1.0, 0.75, 0.0, 1.0], "focuscolor");
    assert_color_approx(menu.disable_color, [0.4, 0.4, 0.4, 0.6], "disablecolor");
    assert_eq!(
        menu.window.background.as_deref(),
        Some("ui/assets/bg_setup"),
        "menu background"
    );
    assert_eq!(
        menu.sound_loop.as_deref(),
        Some("music/sonic1.wav"),
        "menu soundLoop"
    );
    assert_approx(menu.fade_clamp, 1.0, "menu fadeClamp");
    assert_eq!(menu.fade_cycle, 10, "menu fadeCycle");
    assert_approx(menu.fade_amount, 0.05, "menu fadeAmount");

    let Some(on_open) = menu.on_open.as_ref() else {
        panic!("expected onOpen block");
    };
    assert_eq!(
        on_open.commands,
        vec![
            vec!["play".to_owned(), "sound/misc/menu1.wav".to_owned()],
            vec!["show".to_owned(), "grp_main".to_owned()],
        ],
        "onOpen commands should split on semicolons"
    );
    let Some(on_close) = menu.on_close.as_ref() else {
        panic!("expected onClose block");
    };
    assert_eq!(
        on_close.commands,
        vec![vec!["hide".to_owned(), "grp_main".to_owned()]],
        "onClose commands should match"
    );
    let Some(on_esc) = menu.on_esc.as_ref() else {
        panic!("expected onESC block");
    };
    assert_eq!(
        on_esc.commands,
        vec![
            vec!["close".to_owned(), "setup_menu".to_owned()],
            vec!["open".to_owned(), "main".to_owned()],
        ],
        "onESC commands should match"
    );
}

fn assert_setup_menu_items(items: &[TaItemDef]) {
    assert_eq!(items.len(), 7, "expected 7 parsed items");

    let btn = &items[0];
    assert_eq!(btn.window.name, "btn_apply", "button name");
    assert_eq!(
        btn.window.group.as_deref(),
        Some("grp_main"),
        "button group"
    );
    assert_eq!(btn.item_type, TaItemType::Button, "button type");
    assert_eq!(btn.text.as_deref(), Some("Apply"), "button text");
    assert_eq!(btn.window.style, WINDOW_STYLE_SHADER, "button style");
    assert_eq!(
        btn.window.background.as_deref(),
        Some("ui/assets/button_back"),
        "button background"
    );
    assert_approx(btn.text_scale, 0.45, "button textscale");
    assert_eq!(btn.text_align, ITEM_ALIGN_CENTER, "button textalign");
    assert_approx(btn.text_align_x, 60.0, "button textalignx");
    assert_approx(btn.text_align_y, 22.0, "button textaligny");
    assert_eq!(btn.text_style, ITEM_TEXTSTYLE_SHADOWED, "button textstyle");
    let Some(action) = btn.action.as_ref() else {
        panic!("expected button action");
    };
    assert_eq!(action.commands.len(), 3, "button action should have 3 cmds");
    assert!(btn.mouse_enter.is_some(), "mouseEnter should be present");
    assert!(btn.mouse_exit.is_some(), "mouseExit should be present");
    assert!(btn.on_focus.is_some(), "onFocus should be present");
    assert!(btn.leave_focus.is_some(), "leaveFocus should be present");

    let fld = &items[1];
    assert_eq!(fld.item_type, TaItemType::EditField, "editfield type");
    assert_eq!(fld.cvar.as_deref(), Some("name"), "editfield cvar");
    assert_approx(fld.text_scale, 0.55, "default textscale from Item_Init");

    let sld = &items[2];
    assert_eq!(sld.item_type, TaItemType::Slider, "slider type");
    assert_eq!(sld.cvar.as_deref(), Some("s_volume"), "slider cvar");
    let Some((def_v, min_v, max_v)) = sld.cvar_float_range else {
        panic!("expected slider cvarFloat range");
    };
    assert_approx(def_v, 0.8, "slider def");
    assert_approx(min_v, 0.0, "slider min");
    assert_approx(max_v, 1.0, "slider max");
    assert_ne!(
        sld.window.flags & WINDOW_HORIZONTAL,
        0,
        "WINDOW_HORIZONTAL should be set"
    );

    let lst = &items[3];
    assert_eq!(lst.item_type, TaItemType::ListBox, "listbox type");
    assert_eq!(lst.feeder, Some(2), "FEEDER_SERVERS == 2");
    assert_approx(lst.special, 4.5, "listbox special");

    let od = &items[4];
    assert_eq!(od.item_type, TaItemType::OwnerDraw, "ownerdraw type");
    assert_eq!(od.window.owner_draw, 202, "UI_PLAYERMODEL == 202");
    assert_eq!(od.window.owner_draw_flags, 1, "UI_SHOW_LEADER == 1");

    let mlt = &items[5];
    assert_eq!(mlt.item_type, TaItemType::Multi, "multi type");
    assert_eq!(mlt.cvar.as_deref(), Some("r_texturebits"), "multi cvar");
    assert_eq!(
        mlt.cvar_str_list,
        vec!["Default", "0", "16-bit", "16", "32-bit", "32"],
        "cvarStrList entries should match"
    );

    let lbl = &items[6];
    assert!(lbl.decoration, "decoration flag should be true");
    let deco_flags = WINDOW_DECORATION | WINDOW_WRAPPED | WINDOW_AUTOWRAPPED;
    assert_eq!(
        lbl.window.flags & deco_flags,
        deco_flags,
        "decoration/wrap flags should all be set"
    );
}

#[test]
fn parse_complete_multi_item_menu_def() {
    let file = must_parse(MULTI_ITEM_MENU_SCRIPT);
    assert_eq!(file.menus.len(), 1, "expected 1 menu");
    assert_setup_menu_properties(&file.menus[0]);
    assert_setup_menu_items(&file.menus[0].items);
}

#[test]
fn parse_all_fourteen_item_types() {
    let expected = [
        (0, TaItemType::Text),
        (1, TaItemType::Button),
        (2, TaItemType::RadioButton),
        (3, TaItemType::CheckBox),
        (4, TaItemType::EditField),
        (5, TaItemType::Combo),
        (6, TaItemType::ListBox),
        (7, TaItemType::Model),
        (8, TaItemType::OwnerDraw),
        (9, TaItemType::NumericField),
        (10, TaItemType::Slider),
        (11, TaItemType::YesNo),
        (12, TaItemType::Multi),
        (13, TaItemType::Bind),
    ];

    let mut script = String::from("menuDef {\n name \"all_types\"\n");
    for (num, _) in expected {
        let _ = writeln!(script, " itemDef {{ type {num} }}");
    }
    script.push_str("}\n");

    let file = must_parse(&script);
    assert_eq!(
        file.menus[0].items.len(),
        expected.len(),
        "expected all 14 item types"
    );
    for (idx, (num, variant)) in expected.into_iter().enumerate() {
        assert_eq!(
            file.menus[0].items[idx].item_type, variant,
            "item {idx} type should match {variant:?}"
        );
        assert_eq!(i32::from(variant), num, "round-trip i32 conversion");
    }
}

#[test]
fn parse_comments_line_and_block() {
    let script = r#"
        // leading line comment
        /* multi-line
           block comment
           before menu */
        menuDef { // inline after brace
            name "commented"//no space before line comment
            visible 1/*inline block comment*/
            rect 10 /*x*/ 20 /*y*/ 300 /*w*/ 200 /*h*/
            itemDef {
                /* comment inside item */
                text "Hello /* not a comment */ // also not"
                action {
                    // comment inside script block
                    play "sound/misc/menu1.wav" ; /* mid-script */
                    close commented
                }
            }
        }
    "#;

    let file = must_parse(script);
    assert_eq!(file.menus.len(), 1, "expected 1 menu");
    let menu = &file.menus[0];
    assert_eq!(menu.window.name, "commented", "name before // comment");
    assert!(menu.window.visible, "visible before /* comment");
    assert_rect_approx(menu.window.rect, [10.0, 20.0, 300.0, 200.0], "rect");
    assert_eq!(
        menu.items[0].text.as_deref(),
        Some("Hello /* not a comment */ // also not"),
        "comment tokens inside string literals must be preserved"
    );
    let Some(action) = menu.items[0].action.as_ref() else {
        panic!("expected action block");
    };
    assert_eq!(
        action.commands,
        vec![
            vec!["play".to_owned(), "sound/misc/menu1.wav".to_owned()],
            vec!["close".to_owned(), "commented".to_owned()],
        ],
        "comments inside action blocks should be stripped"
    );
}

#[test]
fn parse_script_block_semicolons_and_quoted_strings() {
    let script = r#"
        menuDef {
            name "main"
            itemDef {
                action {
                    play "sound/misc/menu1.wav" ;
                    exec "set foo 1; set bar 2" ;
                    close main ;
                    open setup ;
                }
            }
        }
    "#;

    let file = must_parse(script);
    let Some(action) = file.menus[0].items[0].action.as_ref() else {
        panic!("expected action block");
    };
    assert_eq!(
        action.commands,
        vec![
            vec!["play".to_owned(), "sound/misc/menu1.wav".to_owned()],
            vec!["exec".to_owned(), "set foo 1; set bar 2".to_owned()],
            vec!["close".to_owned(), "main".to_owned()],
            vec!["open".to_owned(), "setup".to_owned()],
        ],
        "semicolons inside quotes must not split commands, and trailing semicolon must not add empty command"
    );
    assert!(
        action.raw.contains("\"sound/misc/menu1.wav\""),
        "raw script text should retain quoted arguments"
    );
}

#[test]
fn parse_nested_braces_in_action_script() {
    let script = r#"
        menuDef {
            name "nested"
            itemDef {
                name "btn"
                action {
                    setcvar ui_combo { alpha beta } ;
                    { play "sound/a.wav" ; show grp_a } ;
                    close nested
                }
                text "AfterAction"
            }
        }
    "#;

    let file = must_parse(script);
    let item = &file.menus[0].items[0];
    assert_eq!(
        item.text.as_deref(),
        Some("AfterAction"),
        "parser must stay synchronized after nested braces in action"
    );
    let Some(action) = item.action.as_ref() else {
        panic!("expected action block");
    };
    assert_eq!(action.commands.len(), 3, "expected 3 top-level commands");
    assert_eq!(
        action.commands[0],
        vec!["setcvar", "ui_combo", "{", "alpha", "beta", "}"],
        "nested brace group should stay within first command"
    );
    assert_eq!(
        action.commands[1],
        vec!["{", "play", "sound/a.wav", ";", "show", "grp_a", "}"],
        "semicolon inside nested braces must not split outer command"
    );
    assert_eq!(
        action.commands[2],
        vec!["close", "nested"],
        "final command after nested braces should parse cleanly"
    );
}

#[test]
fn parse_top_level_braced_wrapper_and_includes_recorded() {
    let script = r#"
        #include "ui/menudef.h"
        #include "ui/common.menu"
        {
            assetGlobalDef {
                cursor "ui/assets/cursor"
            }
            menuDef {
                name "first"
            }
            menuDef {
                name "second"
            }
        }
    "#;

    let file = must_parse(script);
    assert_eq!(
        file.includes,
        vec!["ui/menudef.h".to_owned(), "ui/common.menu".to_owned()],
        "includes should be recorded in order"
    );
    assert!(file.assets.is_some(), "assets should be parsed");
    assert_eq!(file.menus.len(), 2, "expected 2 menus");
    assert_eq!(file.menus[0].window.name, "first", "first menu name");
    assert_eq!(file.menus[1].window.name, "second", "second menu name");
}

#[test]
fn parse_with_includes_resolves_nested_and_diamond_files() {
    let mut vfs: HashMap<&str, &str> = HashMap::new();
    vfs.insert(
        "ui/defs.h",
        r"
            #define CUSTOM_STYLE 3
            #define CUSTOM_TYPE 1
        ",
    );
    vfs.insert(
        "ui/shared_btn.menu",
        r#"
            itemDef {
                name "shared_ok"
                type CUSTOM_TYPE
                style CUSTOM_STYLE
                text "OK"
            }
        "#,
    );
    vfs.insert(
        "ui/assets.menu",
        r#"
            {
                assetGlobalDef {
                    cursor "ui/assets/cursor_inc"
                    fadeCycle 15
                }
            }
        "#,
    );

    let root = r#"
        #include "ui/defs.h"
        #include "ui/assets.menu"
        menuDef {
            name "menu_a"
            #include "ui/shared_btn.menu"
        }
        menuDef {
            name "menu_b"
            #include "ui/shared_btn.menu"
        }
    "#;

    let file =
        match parse_menu_with_includes(root, |path| vfs.get(path).copied().map(str::to_owned)) {
            Ok(f) => f,
            Err(err) => panic!("expected include expansion to succeed, got: {err}"),
        };

    assert_eq!(
        file.includes,
        vec![
            "ui/defs.h",
            "ui/assets.menu",
            "ui/shared_btn.menu",
            "ui/shared_btn.menu",
        ],
        "all resolved includes should be recorded"
    );
    let Some(assets) = file.assets else {
        panic!("expected included assetGlobalDef");
    };
    assert_eq!(
        assets.cursor.as_deref(),
        Some("ui/assets/cursor_inc"),
        "included cursor should match"
    );
    assert_eq!(assets.fade_cycle, 15, "included fadeCycle should match");
    assert_eq!(file.menus.len(), 2, "expected 2 menus");
    for menu in &file.menus {
        assert_eq!(menu.items.len(), 1, "each menu should have shared item");
        assert_eq!(
            menu.items[0].window.name, "shared_ok",
            "shared item name should match"
        );
        assert_eq!(
            menu.items[0].item_type,
            TaItemType::Button,
            "macro CUSTOM_TYPE should resolve to Button"
        );
        assert_eq!(
            menu.items[0].window.style, 3,
            "macro CUSTOM_STYLE should resolve to 3"
        );
    }
}

#[test]
fn parse_with_includes_rejects_direct_and_indirect_cycles() {
    // Direct self-include cycle: a.menu -> a.menu
    let direct_root = "#include \"a.menu\"\n";
    let Err(direct_err) = parse_menu_with_includes(direct_root, |path| {
        (path == "a.menu").then(|| "\n#include \"a.menu\"\n".to_owned())
    }) else {
        panic!("expected direct include cycle error");
    };
    assert_eq!(
        direct_err.line, 2,
        "direct cycle error should report line of recursive #include"
    );
    assert!(
        direct_err.message.contains("cycle"),
        "error message should mention cycle: {}",
        direct_err.message
    );

    // Indirect cycle: a.menu -> b.menu -> a.menu
    let Err(indirect_err) = parse_menu_with_includes("#include \"a.menu\"\n", |path| match path {
        "a.menu" => Some("#include \"b.menu\"\n".to_owned()),
        "b.menu" => Some("// line 1\n// line 2\n#include \"a.menu\"\n".to_owned()),
        _ => None,
    }) else {
        panic!("expected indirect include cycle error");
    };
    assert_eq!(
        indirect_err.line, 3,
        "indirect cycle error should report line 3 in b.menu"
    );
    assert!(
        indirect_err.message.contains("cycle"),
        "error message should mention cycle: {}",
        indirect_err.message
    );
}

#[test]
fn parse_with_includes_enforces_max_include_depth() {
    let root = "#include \"level_0.menu\"\n";
    let Err(err) = parse_menu_with_includes(root, |path| {
        let num_str = path.strip_prefix("level_")?.strip_suffix(".menu")?;
        let n: usize = num_str.parse().ok()?;
        let next = n + 1;
        Some(format!("#include \"level_{next}.menu\"\n"))
    }) else {
        panic!("expected depth limit error");
    };
    assert_eq!(err.line, 1, "depth overflow occurs on line 1");
    assert!(
        err.message.contains(&MAX_INCLUDE_DEPTH.to_string()),
        "error message should mention MAX_INCLUDE_DEPTH ({MAX_INCLUDE_DEPTH}): {}",
        err.message
    );
}

#[test]
fn parse_with_includes_missing_file_reports_line() {
    let root = "menuDef {\n    name \"ok\"\n}\n#include \"does_not_exist.menu\"\n";
    let Err(err) = parse_menu_with_includes(root, |_| None) else {
        panic!("expected missing include error");
    };
    assert_eq!(err.line, 4, "missing include is on line 4");
    assert!(
        err.message.contains("does_not_exist.menu"),
        "error should name missing file: {}",
        err.message
    );
}

#[test]
fn error_unclosed_braces_report_accurate_lines() {
    let unclosed_menu = "\n\nmenuDef {\n    name \"oops\"\n";
    let err1 = must_fail(unclosed_menu);
    assert_eq!(err1.line, 3, "unclosed menuDef opened on line 3");
    assert!(
        err1.to_string().starts_with("line 3:"),
        "Display impl should include line number: {err1}"
    );
    let _: &dyn Error = &err1;

    let unclosed_item = "menuDef {\n    itemDef {\n        name \"x\"\n";
    let err2 = must_fail(unclosed_item);
    assert_eq!(err2.line, 2, "unclosed itemDef opened on line 2");

    let unclosed_action = "menuDef {\n    itemDef {\n        action {\n            close main\n";
    let err3 = must_fail(unclosed_action);
    assert_eq!(err3.line, 3, "unclosed action opened on line 3");

    let unclosed_assets = "assetGlobalDef {\n    fadeCycle 5\n";
    let err4 = must_fail(unclosed_assets);
    assert_eq!(err4.line, 1, "unclosed assetGlobalDef opened on line 1");
}

#[test]
fn error_truncated_rect_and_color_report_accurate_lines() {
    let truncated_rect = "menuDef {\n    name \"bad_rect\"\n    rect 10 20 30 }\n";
    let err_rect = must_fail(truncated_rect);
    assert_eq!(err_rect.line, 3, "truncated rect hits `}}` on line 3");

    let truncated_color =
        "menuDef {\n    name \"bad_color\"\n    itemDef {\n        forecolor 1.0 0.5 }\n    }\n}\n";
    let err_color = must_fail(truncated_color);
    assert_eq!(err_color.line, 4, "truncated forecolor hits `}}` on line 4");

    let bad_component = "menuDef {\n    bordercolor 1 0 nope 1\n}\n";
    let err_comp = must_fail(bad_component);
    assert_eq!(
        err_comp.line, 2,
        "invalid color component `nope` is on line 2"
    );
}

#[test]
fn error_invalid_item_type_and_unknown_keywords() {
    let bad_type_num = "menuDef {\n    itemDef {\n        name \"x\"\n        type 99\n    }\n}\n";
    let err_num = must_fail(bad_type_num);
    assert_eq!(err_num.line, 4, "invalid type 99 is on line 4");
    assert!(
        err_num.message.contains("99"),
        "error should mention invalid type value: {}",
        err_num.message
    );

    let bad_type_neg = "menuDef {\n    itemDef {\n        type -1\n    }\n}\n";
    let err_neg = must_fail(bad_type_neg);
    assert_eq!(err_neg.line, 3, "invalid type -1 is on line 3");

    let bad_type_str = "menuDef {\n    itemDef {\n        type \"button\"\n    }\n}\n";
    let err_str = must_fail(bad_type_str);
    assert_eq!(err_str.line, 3, "quoted type value is on line 3");

    let unknown_kw = "menuDef {\n    name \"ok\"\n    bogusKeyword 123\n}\n";
    let err_kw = must_fail(unknown_kw);
    assert_eq!(err_kw.line, 3, "unknown keyword is on line 3");
    assert!(
        err_kw.message.contains("bogusKeyword"),
        "error should mention unknown keyword: {}",
        err_kw.message
    );
}

#[test]
fn error_unterminated_string_and_block_comment() {
    let bad_str = "menuDef {\n    name \"unterminated\n}\n";
    let err_str = must_fail(bad_str);
    assert_eq!(err_str.line, 2, "unterminated string starts on line 2");

    let bad_comment = "menuDef {\n    name \"ok\"\n    /* never closed\n}\n";
    let err_comment = must_fail(bad_comment);
    assert_eq!(
        err_comment.line, 3,
        "unterminated block comment starts on line 3"
    );
}

#[test]
fn parse_negative_numbers_hex_flags_and_case_insensitivity() {
    let script = r#"
        MENUDEF {
            NAME "CaseTest"
            BorderSize .5
            RECT -10 - 20 640.5 480.25f
            ForEColor .25 .5 .75 1
            OnEsc { close CaseTest }
            ITEMDEF {
                TEXT "Offset"
                TextAlignX -.5
                TextAlignY - 12.25
                OwnerDraw 205
                OwnerDrawFlag 0x00000010 | 0x00000004
                Visible 0
            }
        }
    "#;

    let file = must_parse(script);
    let menu = &file.menus[0];
    assert_eq!(menu.window.name, "CaseTest", "case-insensitive menuDef");
    assert_approx(menu.window.border_size, 0.5, "leading-dot float");
    assert_rect_approx(
        menu.window.rect,
        [-10.0, -20.0, 640.5, 480.25],
        "negative, space-separated minus, and f-suffixed floats",
    );
    assert_color_approx(
        menu.window.forecolor,
        [0.25, 0.5, 0.75, 1.0],
        "leading-dot color components",
    );
    assert!(menu.on_esc.is_some(), "case-insensitive OnEsc");

    let item = &menu.items[0];
    assert_approx(item.text_align_x, -0.5, "negative leading-dot float");
    assert_approx(item.text_align_y, -12.25, "space-separated negative float");
    assert_eq!(item.window.owner_draw, 205, "UI_GAMETYPE");
    assert_eq!(
        item.window.owner_draw_flags, 0x14,
        "hex bitwise OR ownerdrawFlag"
    );
    assert!(!item.window.visible, "visible 0 should keep visible false");
    assert_eq!(
        item.window.flags & WINDOW_VISIBLE,
        0,
        "visible 0 should not set WINDOW_VISIBLE"
    );
}
