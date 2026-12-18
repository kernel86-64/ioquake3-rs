//! Integration tests for the Quake III: Team Arena `.menu` runtime engine.

use ioq3_q3ui::atoms::UiSys;
use ioq3_q3ui::qmenu::{
    K_DOWNARROW, K_END, K_ENTER, K_ESCAPE, K_HOME, K_LEFTARROW, K_MOUSE1, K_MWHEELDOWN, K_MWHEELUP,
    K_RIGHTARROW, K_TAB, K_UPARROW,
};
use ioq3_q3ui::ta_menu_runtime::{
    FEEDER_BOTS, FEEDER_DEMOS, FEEDER_HEADS, FEEDER_MAPS, FEEDER_MODS, FEEDER_SERVERS, FeederId,
    FeederTable, RuntimeItem, RuntimeItemKind, RuntimeMenu, RuntimeRect, TaMenuRuntime,
    TaUiCommand,
};
use ioq3_q3ui::types::{UiRender, Vec4};

#[derive(Clone, Debug)]
struct DrawCall {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    shader: i32,
    color: Option<Vec4>,
}

#[derive(Debug, Default)]
struct RecordingUiSys {
    current_color: Option<Vec4>,
    draws: Vec<DrawCall>,
    color_sets: Vec<Option<Vec4>>,
}

impl UiRender for RecordingUiSys {
    fn r_set_color(&mut self, color: Option<Vec4>) {
        self.current_color = color;
        self.color_sets.push(color);
    }

    fn r_draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        _s0: f32,
        _t0: f32,
        _s1: f32,
        _t1: f32,
        shader: i32,
    ) {
        self.draws.push(DrawCall {
            x,
            y,
            w,
            h,
            shader,
            color: self.current_color,
        });
    }
}

impl UiSys for RecordingUiSys {
    fn r_register_shader_no_mip(&mut self, _name: &str) -> i32 {
        10
    }

    fn update_screen(&mut self) {}

    fn key_get_catcher(&mut self) -> i32 {
        0
    }

    fn key_set_catcher(&mut self, _catcher: i32) {}

    fn key_clear_states(&mut self) {}

    fn cvar_set(&mut self, _name: &str, _value: &str) {}

    fn error(&mut self, _message: &str) {}

    fn s_start_local_sound(&mut self, _sound: i32, _channel: i32) {}

    fn cmd_execute_text(&mut self, _exec: i32, _text: &str) {}
}

fn make_button(name: &str, text: &str, rect: RuntimeRect) -> RuntimeItem {
    RuntimeItem {
        name: name.to_owned(),
        text: text.to_owned(),
        rect,
        kind: RuntimeItemKind::Button,
        ..RuntimeItem::default()
    }
}

#[test]
fn runtime_rect_contains_half_open_and_empty_bounds() {
    let rect = RuntimeRect::new(10.0, 20.0, 100.0, 40.0);
    assert!(
        rect.contains(10.0, 20.0),
        "top-left corner should be inside half-open rect"
    );
    assert!(
        rect.contains(55.0, 35.0),
        "interior point should be inside rect"
    );
    assert!(
        !rect.contains(110.0, 35.0),
        "right edge should be outside half-open rect"
    );
    assert!(
        !rect.contains(55.0, 60.0),
        "bottom edge should be outside half-open rect"
    );
    assert!(
        !rect.contains(9.9, 20.0),
        "point left of origin should be outside rect"
    );

    let empty = RuntimeRect::new(10.0, 20.0, 0.0, 40.0);
    assert!(
        !empty.contains(10.0, 25.0),
        "zero-width rect should never contain any point"
    );
}

#[test]
fn feeder_id_roundtrip_and_table_operations() {
    let pairs = [
        (FEEDER_HEADS, FeederId::PlayerModels),
        (FEEDER_MAPS, FeederId::Maps),
        (FEEDER_SERVERS, FeederId::Servers),
        (FEEDER_BOTS, FeederId::Bots),
        (FEEDER_MODS, FeederId::Mods),
        (FEEDER_DEMOS, FeederId::Demos),
        (42, FeederId::Custom(42)),
    ];
    for (raw, id) in pairs {
        assert_eq!(
            FeederId::from(raw),
            id,
            "FeederId::from({raw}) should produce expected variant"
        );
        assert_eq!(
            i32::from(id),
            raw,
            "i32::from({id:?}) should round-trip to {raw}"
        );
    }

    let mut table = FeederTable::new();
    assert_eq!(
        table.count(FeederId::Maps),
        0,
        "unpopulated feeder should have zero items"
    );
    assert_eq!(
        table.selected_index(FeederId::Maps),
        None,
        "unpopulated feeder should have no selection"
    );
    assert!(
        !table.select(FeederId::Maps, 0),
        "selecting on an empty feeder must return false"
    );

    table.set_items(
        FeederId::Maps,
        vec![
            "q3dm17".to_owned(),
            "q3tourney2".to_owned(),
            "mpctf1".to_owned(),
        ],
    );
    assert_eq!(
        table.count(FeederId::Maps),
        3,
        "maps feeder should report 3 items"
    );
    assert_eq!(
        table.selected_index(FeederId::Maps),
        Some(0),
        "populating feeder should initialize selection to index 0"
    );
    assert_eq!(
        table.item_text(FeederId::Maps, 1),
        Some("q3tourney2"),
        "item_text should return entry at index 1"
    );

    assert!(
        table.select(FeederId::Maps, 2),
        "selecting valid index 2 should succeed"
    );
    assert_eq!(
        table.selected_text(FeederId::Maps),
        Some("mpctf1"),
        "selected_text should match selected entry"
    );
    assert!(
        !table.select(FeederId::Maps, 9),
        "out-of-bounds selection must fail"
    );

    table.set_scroll_offset(FeederId::Maps, 2);
    assert_eq!(
        table.scroll_offset(FeederId::Maps),
        2,
        "scroll offset should update within bounds"
    );
    assert!(
        table.select(FeederId::Maps, 0),
        "selecting earlier index should succeed"
    );
    assert_eq!(
        table.scroll_offset(FeederId::Maps),
        0,
        "selecting above scroll offset should pull scroll offset back"
    );

    table.set_items(FeederId::Maps, vec!["only_map".to_owned()]);
    assert_eq!(
        table.selected_index(FeederId::Maps),
        Some(0),
        "shrinking list should clamp selected index"
    );
}

#[test]
fn menu_stack_open_nested_close_and_lifecycle_scripts() {
    let mut rt = TaMenuRuntime::new();

    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        fullscreen: true,
        on_open: vec!["play sound/misc/open_main.wav".to_owned()],
        on_close: vec!["play sound/misc/close_main.wav".to_owned()],
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "setup".to_owned(),
        on_open: vec!["play sound/misc/open_setup.wav".to_owned()],
        on_close: vec!["play sound/misc/close_setup.wav".to_owned()],
        ..RuntimeMenu::default()
    });

    assert!(
        !rt.activate_by_name("missing"),
        "activating unknown menu must return false"
    );
    assert!(
        rt.activate_by_name("MAIN"),
        "menu activation should be case-insensitive"
    );
    assert_eq!(
        rt.open_menu_names(),
        vec!["main"],
        "stack should contain main"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound(
            "sound/misc/open_main.wav".to_owned()
        )],
        "activating main should run its on_open script"
    );

    assert!(
        rt.activate_by_name("setup"),
        "nested menu activation should succeed"
    );
    assert_eq!(
        rt.open_menu_names(),
        vec!["main", "setup"],
        "nested activation should push setup above main"
    );
    assert_eq!(
        rt.active_menu_name(),
        Some("setup"),
        "active menu should be setup"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound(
            "sound/misc/open_setup.wav".to_owned()
        )],
        "nested activation should run setup's on_open"
    );

    assert!(rt.close_by_name("setup"), "closing setup should succeed");
    assert_eq!(
        rt.open_menu_names(),
        vec!["main"],
        "closing setup should leave main active"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound(
            "sound/misc/close_setup.wav".to_owned()
        )],
        "closing setup should run its on_close script"
    );
    assert!(
        !rt.close_by_name("setup"),
        "closing an already closed menu should return false"
    );

    assert!(rt.close_by_name("main"), "closing main should succeed");
    assert_eq!(rt.stack_depth(), 0, "menu stack should now be empty");
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound(
            "sound/misc/close_main.wav".to_owned()
        )],
        "closing main should run its on_close script"
    );
}

#[test]
fn menu_close_all_runs_all_on_close_scripts_and_emits_command() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        on_close: vec!["setcvar closed_main 1".to_owned()],
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "popup".to_owned(),
        on_close: vec!["setcvar closed_popup 1".to_owned()],
        ..RuntimeMenu::default()
    });

    assert!(rt.activate_by_name("main"), "main should open");
    assert!(rt.activate_by_name("popup"), "popup should open");
    rt.drain_commands();

    rt.close_all();

    assert_eq!(rt.stack_depth(), 0, "close_all must clear the menu stack");
    assert!(
        rt.menu("main").is_some_and(|m| !m.visible),
        "main should be hidden after close_all"
    );
    assert!(
        rt.menu("popup").is_some_and(|m| !m.visible),
        "popup should be hidden after close_all"
    );

    let cmds = rt.drain_commands();
    assert_eq!(
        cmds,
        vec![
            TaUiCommand::SetCvar {
                name: "closed_popup".to_owned(),
                value: "1".to_owned(),
            },
            TaUiCommand::SetCvar {
                name: "closed_main".to_owned(),
                value: "1".to_owned(),
            },
            TaUiCommand::CloseAll,
        ],
        "close_all should run on_close top-down and emit CloseAll"
    );
}

#[test]
fn escape_runs_on_esc_script_or_closes_by_default() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "options".to_owned(),
        on_esc: vec!["play sound/misc/esc.wav ; close options ; open main".to_owned()],
        ..RuntimeMenu::default()
    });

    assert!(rt.activate_by_name("options"), "options should open");
    rt.handle_key(K_ESCAPE);

    assert_eq!(
        rt.active_menu_name(),
        Some("main"),
        "on_esc script should close options and open main"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("sound/misc/esc.wav".to_owned())],
        "on_esc should emit play sound command"
    );

    // Menu with empty on_esc closes on Escape by default.
    rt.handle_key(K_ESCAPE);
    assert_eq!(
        rt.stack_depth(),
        0,
        "Escape on menu with empty on_esc should close it"
    );
}

#[test]
fn script_vm_open_close_play_setcvar_and_exec() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "a".to_owned(),
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "b".to_owned(),
        ..RuntimeMenu::default()
    });

    rt.run_script_line(
        "open a ; play \"sound/misc/menu 1.wav\" ; setcvar ui_fragLimit 25 ; exec \"map q3dm17; wait\" ; close a ; open b",
    );

    assert_eq!(
        rt.open_menu_names(),
        vec!["b"],
        "script should close menu a and leave menu b open"
    );
    assert_eq!(
        rt.cvar_value("ui_fragLimit"),
        Some("25"),
        "setcvar should update internal cvar mirror"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::PlaySound("sound/misc/menu 1.wav".to_owned()),
            TaUiCommand::SetCvar {
                name: "ui_fragLimit".to_owned(),
                value: "25".to_owned(),
            },
            TaUiCommand::ExecConsole("map q3dm17; wait".to_owned()),
        ],
        "script VM should emit commands in statement order while preserving quoted tokens"
    );

    rt.run_script_line("setcvar fs_game \"\"");
    assert_eq!(
        rt.cvar_value("fs_game"),
        Some(""),
        "empty quoted string token should be preserved for setcvar"
    );
}

#[test]
fn script_vm_show_and_hide_groups() {
    let mut rt = TaMenuRuntime::new();
    let mut item_a = make_button(
        "btn_video_1",
        "Res",
        RuntimeRect::new(10.0, 10.0, 80.0, 20.0),
    );
    item_a.group = Some("grp_video".to_owned());
    item_a.focused = true;

    let mut item_b = make_button(
        "btn_video_2",
        "FOV",
        RuntimeRect::new(10.0, 40.0, 80.0, 20.0),
    );
    item_b.group = Some("grp_video".to_owned());

    let mut item_c = make_button("btn_audio", "Vol", RuntimeRect::new(10.0, 70.0, 80.0, 20.0));
    item_c.group = Some("grp_audio".to_owned());
    item_c.visible = false;

    rt.register_menu(RuntimeMenu {
        name: "setup".to_owned(),
        items: vec![item_a, item_b, item_c],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("setup"), "setup menu should activate");

    rt.run_script_line("hide grp_video ; show grp_audio");

    let menu = rt.menu("setup");
    assert!(menu.is_some(), "setup menu must exist");
    if let Some(menu) = menu {
        assert!(
            !menu.items[0].visible && !menu.items[0].focused,
            "hide should make grp_video items invisible and clear focus"
        );
        assert!(
            !menu.items[1].visible,
            "hide should affect all items in grp_video"
        );
        assert!(
            menu.items[2].visible,
            "show should make grp_audio items visible"
        );
    }

    // Matching by item name directly should also work.
    rt.run_script_line("show btn_video_1");
    assert!(
        rt.menu("setup").is_some_and(|m| m.items[0].visible),
        "show by item name should make that item visible"
    );
}

#[test]
fn script_vm_setfocus_fires_exit_and_enter_scripts() {
    let mut rt = TaMenuRuntime::new();
    let mut btn1 = make_button(
        "btn_play",
        "Play",
        RuntimeRect::new(10.0, 10.0, 100.0, 20.0),
    );
    btn1.on_enter = vec!["play sound/enter1.wav".to_owned()];
    btn1.on_exit = vec!["play sound/exit1.wav".to_owned()];

    let mut btn2 = make_button(
        "btn_quit",
        "Quit",
        RuntimeRect::new(10.0, 40.0, 100.0, 20.0),
    );
    btn2.on_enter = vec!["play sound/enter2.wav".to_owned()];

    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        items: vec![btn1, btn2],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("main"), "main should activate");

    rt.run_script_line("setfocus btn_play");
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("sound/enter1.wav".to_owned())],
        "setfocus should fire on_enter on newly focused item"
    );

    rt.run_script_line("setfocus btn_quit");
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::PlaySound("sound/exit1.wav".to_owned()),
            TaUiCommand::PlaySound("sound/enter2.wav".to_owned()),
        ],
        "switching focus via setfocus should fire old on_exit then new on_enter"
    );

    assert!(
        rt.menu("main")
            .is_some_and(|m| !m.items[0].focused && m.items[1].focused),
        "only btn_quit should hold focus after setfocus"
    );
}

#[test]
fn script_vm_setitemcolor_forecolor_and_backcolor() {
    let mut rt = TaMenuRuntime::new();
    let mut item1 = make_button("opt1", "One", RuntimeRect::new(0.0, 0.0, 50.0, 20.0));
    item1.group = Some("grp_opts".to_owned());
    let mut item2 = make_button("opt2", "Two", RuntimeRect::new(0.0, 30.0, 50.0, 20.0));
    item2.group = Some("grp_opts".to_owned());

    rt.register_menu(RuntimeMenu {
        name: "colors".to_owned(),
        items: vec![item1, item2],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("colors"), "colors menu should activate");

    rt.run_script_line(
        "setitemcolor grp_opts forecolor 1.0 0.5 0.25 0.9 ; setitemcolor opt2 backcolor 0.1 0.2 0.3 0.8",
    );

    if let Some(menu) = rt.menu("colors") {
        assert_eq!(
            menu.items[0].forecolor,
            [1.0, 0.5, 0.25, 0.9],
            "forecolor should update for first item in group"
        );
        assert_eq!(
            menu.items[1].forecolor,
            [1.0, 0.5, 0.25, 0.9],
            "forecolor should update for second item in group"
        );
        assert_eq!(
            menu.items[0].backcolor,
            [0.0, 0.0, 0.0, 0.0],
            "backcolor of opt1 should stay unchanged"
        );
        assert_eq!(
            menu.items[1].backcolor,
            [0.1, 0.2, 0.3, 0.8],
            "backcolor of opt2 should update by item name"
        );
    } else {
        panic!("colors menu should be registered");
    }
}

#[test]
fn script_vm_uiscript_args_quit_and_closeingame() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "ingame".to_owned(),
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("ingame"), "ingame menu should activate");

    rt.run_script_line("uiScript ServerSort 2 asc ; uiScript Quit");
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::UiScript {
                name: "ServerSort".to_owned(),
                args: vec!["2".to_owned(), "asc".to_owned()],
            },
            TaUiCommand::UiScript {
                name: "Quit".to_owned(),
                args: Vec::new(),
            },
            TaUiCommand::Quit,
        ],
        "uiScript should preserve args and also emit Quit for Quit action"
    );

    rt.run_script_line("uiScript closeingame");
    assert_eq!(
        rt.stack_depth(),
        0,
        "uiScript closeingame should close all menus"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::UiScript {
                name: "closeingame".to_owned(),
                args: Vec::new(),
            },
            TaUiCommand::CloseAll,
        ],
        "uiScript closeingame should emit UiScript and CloseAll"
    );
}

#[test]
fn script_vm_transition_animates_and_completes() {
    let mut rt = TaMenuRuntime::new();
    let mut banner = make_button("banner", "TA", RuntimeRect::new(0.0, 0.0, 10.0, 10.0));
    banner.visible = false;

    rt.register_menu(RuntimeMenu {
        name: "intro".to_owned(),
        items: vec![banner],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("intro"), "intro should activate");

    // 4 steps of 25ms each: (0,0,100,20) -> (100,40,200,60)
    rt.run_script_line("transition banner 0 0 100 20 100 40 200 60 25 4");

    assert_eq!(
        rt.active_transition_count(),
        1,
        "transition command should schedule one active transition"
    );
    assert!(
        rt.menu("intro")
            .is_some_and(|m| m.items[0].visible
                && m.items[0].rect == RuntimeRect::new(0.0, 0.0, 100.0, 20.0)),
        "transition should make item visible at start rect"
    );

    rt.advance_transitions(50);
    assert!(
        rt.menu("intro")
            .is_some_and(|m| m.items[0].rect == RuntimeRect::new(50.0, 20.0, 150.0, 40.0)),
        "after 2 steps of 4, rect should be halfway to target"
    );

    rt.advance_transitions(50);
    assert_eq!(
        rt.active_transition_count(),
        0,
        "completed transition should be removed"
    );
    assert!(
        rt.menu("intro")
            .is_some_and(|m| m.items[0].rect == RuntimeRect::new(100.0, 40.0, 200.0, 60.0)),
        "item rect should reach exact target after final step"
    );
}

#[test]
fn script_vm_conditionalopen_branches_on_cvar() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "menu_on".to_owned(),
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "menu_off".to_owned(),
        ..RuntimeMenu::default()
    });

    rt.seed_cvar("ui_teamArena", "0");
    rt.run_script_line("conditionalopen ui_teamArena menu_on menu_off");
    assert_eq!(
        rt.active_menu_name(),
        Some("menu_off"),
        "zero cvar should open second menu"
    );

    rt.seed_cvar("ui_teamArena", "1");
    rt.run_script_line("conditionalopen ui_teamArena menu_on menu_off");
    assert_eq!(
        rt.active_menu_name(),
        Some("menu_on"),
        "non-zero cvar should open first menu"
    );
}

#[test]
fn mouse_move_hover_hit_testing_fires_on_exit_and_on_enter() {
    let mut rt = TaMenuRuntime::new();
    let mut a = make_button("btn_a", "A", RuntimeRect::new(10.0, 10.0, 80.0, 20.0));
    a.on_enter = vec!["play enter_a".to_owned()];
    a.on_exit = vec!["play exit_a".to_owned()];

    let mut b = make_button("btn_b", "B", RuntimeRect::new(10.0, 40.0, 80.0, 20.0));
    b.on_enter = vec!["play enter_b".to_owned()];
    b.on_exit = vec!["play exit_b".to_owned()];

    let mut disabled = make_button("btn_off", "Off", RuntimeRect::new(10.0, 70.0, 80.0, 20.0));
    disabled.enabled = false;
    disabled.on_enter = vec!["play enter_off".to_owned()];

    rt.register_menu(RuntimeMenu {
        name: "hover".to_owned(),
        items: vec![a, b, disabled],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("hover"), "hover menu should activate");

    rt.handle_mouse_move(25.0, 15.0);
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("enter_a".to_owned())],
        "entering item A should fire on_enter"
    );

    // Moving within item A must not re-fire on_enter.
    rt.handle_mouse_move(50.0, 20.0);
    assert!(
        rt.drain_commands().is_empty(),
        "moving inside already-focused item should not re-fire scripts"
    );

    // Moving directly to item B fires exit_a then enter_b.
    rt.handle_mouse_move(25.0, 45.0);
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::PlaySound("exit_a".to_owned()),
            TaUiCommand::PlaySound("enter_b".to_owned()),
        ],
        "moving from A to B should fire exit_a then enter_b"
    );

    // Moving onto disabled item clears B without entering disabled.
    rt.handle_mouse_move(25.0, 75.0);
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("exit_b".to_owned())],
        "disabled item must not receive hover focus"
    );
}

#[test]
fn mouse_click_triggers_on_action_and_ignores_empty_background() {
    let mut rt = TaMenuRuntime::new();
    let mut start = make_button(
        "start",
        "Start",
        RuntimeRect::new(100.0, 100.0, 120.0, 30.0),
    );
    start.on_action = vec!["play click.wav ; exec \"map q3dm1\"".to_owned()];

    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        items: vec![start],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("main"), "main should activate");

    rt.handle_mouse_move(5.0, 5.0);
    rt.handle_key(K_MOUSE1);
    assert!(
        rt.drain_commands().is_empty(),
        "clicking empty background should not trigger any action"
    );

    rt.handle_mouse_move(150.0, 115.0);
    rt.handle_key(K_MOUSE1);
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::PlaySound("click.wav".to_owned()),
            TaUiCommand::ExecConsole("map q3dm1".to_owned()),
        ],
        "clicking over button should execute its on_action script"
    );
}

#[test]
fn keyboard_focus_cycling_and_enter_action() {
    let mut rt = TaMenuRuntime::new();
    let mut first = make_button("first", "1", RuntimeRect::new(10.0, 10.0, 60.0, 20.0));
    first.on_action = vec!["play act1".to_owned()];

    let mut hidden = make_button("hidden", "H", RuntimeRect::new(10.0, 40.0, 60.0, 20.0));
    hidden.visible = false;

    let mut disabled = make_button("disabled", "D", RuntimeRect::new(10.0, 70.0, 60.0, 20.0));
    disabled.enabled = false;

    let mut last = make_button("last", "2", RuntimeRect::new(10.0, 100.0, 60.0, 20.0));
    last.on_action = vec!["play act2".to_owned()];

    rt.register_menu(RuntimeMenu {
        name: "nav".to_owned(),
        items: vec![first, hidden, disabled, last],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("nav"), "nav should activate");

    rt.handle_key(K_TAB);
    assert!(
        rt.menu("nav").is_some_and(|m| m.items[0].focused),
        "first Tab should focus first interactive item"
    );

    rt.handle_key(K_DOWNARROW);
    assert!(
        rt.menu("nav").is_some_and(|m| m.items[3].focused),
        "Down arrow should skip hidden and disabled items to focus last"
    );

    rt.handle_key(K_ENTER);
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("act2".to_owned())],
        "Enter should activate currently focused item"
    );

    rt.handle_key(K_UPARROW);
    assert!(
        rt.menu("nav").is_some_and(|m| m.items[0].focused),
        "Up arrow should move focus back to first item"
    );

    rt.handle_key(K_UPARROW);
    assert!(
        rt.menu("nav").is_some_and(|m| m.items[3].focused),
        "Up arrow from first item should wrap to last interactive item"
    );
}

#[test]
fn listbox_keyboard_and_mouse_feeder_selection() {
    let mut rt = TaMenuRuntime::new();
    rt.feeders_mut().set_items(
        FeederId::Maps,
        vec![
            "q3dm1".to_owned(),
            "q3dm7".to_owned(),
            "q3dm17".to_owned(),
            "mpq3ctf1".to_owned(),
        ],
    );

    let listbox = RuntimeItem {
        name: "map_list".to_owned(),
        rect: RuntimeRect::new(20.0, 40.0, 200.0, 80.0),
        kind: RuntimeItemKind::ListBox,
        feeder_id: Some(FeederId::Maps),
        on_action: vec!["play list_select".to_owned()],
        ..RuntimeItem::default()
    };
    let next_btn = make_button("btn_go", "Go", RuntimeRect::new(20.0, 140.0, 80.0, 20.0));

    rt.register_menu(RuntimeMenu {
        name: "skirmish".to_owned(),
        items: vec![listbox, next_btn],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("skirmish"), "skirmish should activate");
    rt.run_script_line("setfocus map_list");

    rt.handle_key(K_DOWNARROW);
    assert_eq!(
        rt.feeders().selected_index(FeederId::Maps),
        Some(1),
        "Down arrow on focused ListBox should select next feeder row"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![TaUiCommand::PlaySound("list_select".to_owned())],
        "ListBox selection change should fire on_action"
    );

    rt.handle_key(K_END);
    assert_eq!(
        rt.feeders().selected_index(FeederId::Maps),
        Some(3),
        "End key should jump to last feeder entry"
    );

    rt.handle_key(K_HOME);
    assert_eq!(
        rt.feeders().selected_index(FeederId::Maps),
        Some(0),
        "Home key should jump to first feeder entry"
    );

    rt.handle_key(K_MWHEELDOWN);
    assert_eq!(
        rt.feeders().scroll_offset(FeederId::Maps),
        1,
        "Mouse wheel down should increment scroll offset"
    );
    rt.handle_key(K_MWHEELUP);
    assert_eq!(
        rt.feeders().scroll_offset(FeederId::Maps),
        0,
        "Mouse wheel up should decrement scroll offset"
    );

    // Click row 2 (y = 40 + 2 * 16 + 4 = 76).
    rt.drain_commands();
    rt.handle_mouse_move(60.0, 76.0);
    rt.handle_key(K_MOUSE1);
    assert_eq!(
        rt.feeders().selected_index(FeederId::Maps),
        Some(2),
        "clicking row 2 in ListBox should select index 2"
    );

    // Tab should still move focus out of the ListBox to the next button.
    rt.handle_key(K_TAB);
    assert!(
        rt.menu("skirmish")
            .is_some_and(|m| !m.items[0].focused && m.items[1].focused),
        "Tab should cycle focus away from ListBox to btn_go"
    );
}

#[test]
fn checkbox_toggle_via_keyboard_and_mouse() {
    let mut rt = TaMenuRuntime::new();
    rt.seed_cvar("cg_drawFPS", "0");

    let checkbox = RuntimeItem {
        name: "chk_fps".to_owned(),
        text: "Draw FPS".to_owned(),
        rect: RuntimeRect::new(20.0, 20.0, 140.0, 20.0),
        kind: RuntimeItemKind::CheckBox,
        cvar: Some("cg_drawFPS".to_owned()),
        on_action: vec!["play toggle.wav".to_owned()],
        ..RuntimeItem::default()
    };

    rt.register_menu(RuntimeMenu {
        name: "hud".to_owned(),
        items: vec![checkbox],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("hud"), "hud should activate");
    rt.run_script_line("setfocus chk_fps");

    rt.handle_key(K_ENTER);
    assert_eq!(
        rt.cvar_value("cg_drawFPS"),
        Some("1"),
        "Enter on unchecked CheckBox should toggle cvar to 1"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::SetCvar {
                name: "cg_drawFPS".to_owned(),
                value: "1".to_owned(),
            },
            TaUiCommand::PlaySound("toggle.wav".to_owned()),
        ],
        "CheckBox toggle should emit SetCvar then on_action"
    );

    rt.handle_mouse_move(40.0, 30.0);
    rt.handle_key(K_MOUSE1);
    assert_eq!(
        rt.cvar_value("cg_drawFPS"),
        Some("0"),
        "Mouse click on checked CheckBox should toggle cvar back to 0"
    );
}

#[test]
fn slider_keyboard_stepping_and_mouse_click_update() {
    let mut rt = TaMenuRuntime::new();
    rt.seed_cvar("s_volume", "0.5");

    let slider = RuntimeItem {
        name: "sld_vol".to_owned(),
        text: "Volume".to_owned(),
        rect: RuntimeRect::new(100.0, 50.0, 200.0, 20.0),
        kind: RuntimeItemKind::Slider,
        cvar: Some("s_volume".to_owned()),
        slider_range: Some((0.0, 1.0)),
        on_action: vec!["play slide.wav".to_owned()],
        ..RuntimeItem::default()
    };

    rt.register_menu(RuntimeMenu {
        name: "audio".to_owned(),
        items: vec![slider],
        ..RuntimeMenu::default()
    });
    assert!(rt.activate_by_name("audio"), "audio menu should activate");
    rt.run_script_line("setfocus sld_vol");

    // Step right by (1.0 - 0.0) / 20 = 0.05 -> 0.55.
    rt.handle_key(K_RIGHTARROW);
    assert!(
        (rt.cvar_float("s_volume") - 0.55).abs() < 1e-4,
        "Right arrow should step slider up by 1/20th of range"
    );
    assert_eq!(
        rt.drain_commands(),
        vec![
            TaUiCommand::SetCvar {
                name: "s_volume".to_owned(),
                value: "0.55".to_owned(),
            },
            TaUiCommand::PlaySound("slide.wav".to_owned()),
        ],
        "Slider change should emit SetCvar and run on_action"
    );

    // Step left twice: 0.55 -> 0.50 -> 0.45.
    rt.handle_key(K_LEFTARROW);
    rt.handle_key(K_LEFTARROW);
    assert!(
        (rt.cvar_float("s_volume") - 0.45).abs() < 1e-4,
        "Left arrow should step slider down"
    );

    // Click at 75% across the slider rect (x = 100 + 150 = 250).
    rt.drain_commands();
    rt.handle_mouse_move(250.0, 60.0);
    rt.handle_key(K_MOUSE1);
    assert!(
        (rt.cvar_float("s_volume") - 0.75).abs() < 1e-4,
        "Mouse click at 75% width should set slider value to 0.75"
    );
}

#[test]
fn paint_renders_visible_menus_and_skips_hidden_groups() {
    let mut rt = TaMenuRuntime::new();
    rt.seed_cvar("cg_drawFPS", "1");
    rt.seed_cvar("s_volume", "0.5");
    rt.feeders_mut().set_items(
        FeederId::Maps,
        vec!["q3dm17".to_owned(), "mpctf1".to_owned()],
    );

    let mut visible_btn = make_button("btn_ok", "OK", RuntimeRect::new(20.0, 20.0, 80.0, 20.0));
    visible_btn.backcolor = [0.2, 0.2, 0.2, 1.0];

    let mut group_btn = make_button(
        "btn_secret",
        "SEC",
        RuntimeRect::new(200.0, 200.0, 80.0, 20.0),
    );
    group_btn.group = Some("grp_secret".to_owned());
    group_btn.backcolor = [0.9, 0.1, 0.1, 1.0];

    let chk = RuntimeItem {
        name: "chk".to_owned(),
        text: "F".to_owned(),
        rect: RuntimeRect::new(20.0, 50.0, 80.0, 16.0),
        kind: RuntimeItemKind::CheckBox,
        cvar: Some("cg_drawFPS".to_owned()),
        ..RuntimeItem::default()
    };
    let sld = RuntimeItem {
        name: "sld".to_owned(),
        rect: RuntimeRect::new(20.0, 80.0, 100.0, 16.0),
        kind: RuntimeItemKind::Slider,
        cvar: Some("s_volume".to_owned()),
        slider_range: Some((0.0, 1.0)),
        ..RuntimeItem::default()
    };
    let lb = RuntimeItem {
        name: "lb".to_owned(),
        rect: RuntimeRect::new(20.0, 110.0, 120.0, 48.0),
        kind: RuntimeItemKind::ListBox,
        feeder_id: Some(FeederId::Maps),
        ..RuntimeItem::default()
    };

    rt.register_menu(RuntimeMenu {
        name: "main".to_owned(),
        fullscreen: true,
        items: vec![visible_btn, group_btn, chk, sld, lb],
        ..RuntimeMenu::default()
    });

    // Painting with no active menus emits zero draw calls.
    let mut sys_empty = RecordingUiSys::default();
    rt.paint(&mut sys_empty);
    assert!(
        sys_empty.draws.is_empty(),
        "no draw calls should be emitted when menu stack is empty"
    );

    assert!(rt.activate_by_name("main"), "main should activate");
    let mut sys_all = RecordingUiSys::default();
    rt.paint(&mut sys_all);
    assert!(
        !sys_all.draws.is_empty(),
        "active visible menu must emit draw calls"
    );
    assert!(
        sys_all.draws.iter().any(|d| {
            (d.x - 0.0).abs() < 1e-4
                && (d.y - 0.0).abs() < 1e-4
                && (d.w - 640.0).abs() < 1e-4
                && (d.h - 480.0).abs() < 1e-4
        }),
        "fullscreen menu should draw 640x480 background quad"
    );
    assert!(
        sys_all.draws.iter().any(|d| {
            (d.x - 200.0).abs() < 1e-4
                && (d.y - 200.0).abs() < 1e-4
                && (d.w - 80.0).abs() < 1e-4
                && (d.h - 20.0).abs() < 1e-4
                && d.shader == 1
                && d.color == Some([0.9, 0.1, 0.1, 1.0])
        }),
        "visible group item should be drawn with its backcolor and white shader before hide"
    );

    // Hide grp_secret and verify its quads disappear.
    rt.run_script_line("hide grp_secret");
    let mut sys_hidden = RecordingUiSys::default();
    rt.paint(&mut sys_hidden);
    assert!(
        sys_hidden.draws.len() < sys_all.draws.len(),
        "hiding a group should reduce emitted draw calls"
    );
    assert!(
        !sys_hidden
            .draws
            .iter()
            .any(|d| (d.x - 200.0).abs() < 1e-4 && (d.y - 200.0).abs() < 1e-4),
        "hidden group item must not emit any draw calls"
    );
}

#[test]
fn cyclic_open_scripts_terminate_safely() {
    let mut rt = TaMenuRuntime::new();
    rt.register_menu(RuntimeMenu {
        name: "loop_a".to_owned(),
        on_open: vec!["open loop_b".to_owned()],
        ..RuntimeMenu::default()
    });
    rt.register_menu(RuntimeMenu {
        name: "loop_b".to_owned(),
        on_open: vec!["open loop_a".to_owned()],
        ..RuntimeMenu::default()
    });

    assert!(
        rt.activate_by_name("loop_a"),
        "cyclic on_open scripts must terminate cleanly without overflowing"
    );
    assert_eq!(
        rt.stack_depth(),
        2,
        "stack should contain both menus without duplicates"
    );
}
