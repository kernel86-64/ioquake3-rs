use std::cell::Cell;

use ioq3_q3ui::atoms::{
    CHAN_LOCAL_SOUND, COLOR_BLACK, COLOR_WHITE, EXEC_APPEND, KEYCATCH_UI, MenuStack, SCREEN_HEIGHT,
    SCREEN_WIDTH, UiSys, ui_adjust_from640, ui_argv, ui_clamp_cvar, ui_console_command,
    ui_cursor_in_rect, ui_cvar_variable_string, ui_draw_handle_pic, ui_draw_named_pic,
    ui_draw_rect, ui_draw_text_box, ui_fill_rect, ui_force_menu_off, ui_init_scaling,
    ui_is_fullscreen, ui_key_event, ui_mouse_event, ui_pop_menu, ui_push_menu, ui_refresh,
    ui_set_color, ui_shutdown, ui_start_demo_loop, ui_update_screen,
};
use ioq3_q3ui::qmenu::{
    K_DOWNARROW, K_MWHEELUP, MAX_MENUDEPTH, MENU_IN_SOUND, MENU_MOVE_SOUND, MENU_NULL_SOUND,
    MENU_OUT_SOUND, MenuCommon, MenuFramework, MenuItem, MenuKind, QMF_GRAYED, QMF_HASMOUSEFOCUS,
    QMF_INACTIVE, QMF_NODEFAULTINIT, QMF_SILENT,
};
use ioq3_q3ui::types::{BIGCHAR_HEIGHT, BIGCHAR_WIDTH, UiRender, UiState, Vec4};

#[derive(Clone, Copy, Debug, PartialEq)]
struct PicCall {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s0: f32,
    t0: f32,
    s1: f32,
    t1: f32,
    shader: i32,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    SetColor(Option<Vec4>),
    Draw(PicCall),
    RegisterShader(String),
    UpdateScreen,
    StartLocalSound { sound: i32, channel: i32 },
    CmdExecuteText { exec: i32, text: String },
    KeySetCatcher(i32),
    KeyClearStates,
    CvarSet(String, String),
    Error(String),
}

struct MockSys {
    catcher: i32,
    events: Vec<Event>,
    args: Vec<Vec<u8>>,
    cvars: Vec<(String, Vec<u8>)>,
}

impl MockSys {
    fn new() -> Self {
        Self {
            catcher: 0,
            events: Vec::new(),
            args: Vec::new(),
            cvars: Vec::new(),
        }
    }

    fn pics(&self) -> Vec<PicCall> {
        self.events
            .iter()
            .filter_map(|event| match *event {
                Event::Draw(pic) => Some(pic),
                _ => None,
            })
            .collect()
    }

    fn set_colors(&self) -> Vec<Option<Vec4>> {
        self.events
            .iter()
            .filter_map(|event| match *event {
                Event::SetColor(color) => Some(color),
                _ => None,
            })
            .collect()
    }

    fn sounds(&self) -> Vec<(i32, i32)> {
        self.events
            .iter()
            .filter_map(|event| match *event {
                Event::StartLocalSound { sound, channel } => Some((sound, channel)),
                _ => None,
            })
            .collect()
    }
}

impl UiRender for MockSys {
    fn r_set_color(&mut self, color: Option<Vec4>) {
        self.events.push(Event::SetColor(color));
    }

    fn r_draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s0: f32,
        t0: f32,
        s1: f32,
        t1: f32,
        shader: i32,
    ) {
        self.events.push(Event::Draw(PicCall {
            x,
            y,
            w,
            h,
            s0,
            t0,
            s1,
            t1,
            shader,
        }));
    }
}

impl UiSys for MockSys {
    fn r_register_shader_no_mip(&mut self, name: &str) -> i32 {
        self.events.push(Event::RegisterShader(name.to_string()));
        77
    }

    fn update_screen(&mut self) {
        self.events.push(Event::UpdateScreen);
    }

    fn key_get_catcher(&mut self) -> i32 {
        self.catcher
    }

    fn key_set_catcher(&mut self, catcher: i32) {
        self.events.push(Event::KeySetCatcher(catcher));
        self.catcher = catcher;
    }

    fn key_clear_states(&mut self) {
        self.events.push(Event::KeyClearStates);
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.events
            .push(Event::CvarSet(name.to_string(), value.to_string()));
    }

    fn error(&mut self, message: &str) {
        self.events.push(Event::Error(message.to_string()));
    }

    fn s_start_local_sound(&mut self, sound: i32, channel: i32) {
        self.events.push(Event::StartLocalSound { sound, channel });
    }

    fn cmd_execute_text(&mut self, exec: i32, text: &str) {
        self.events.push(Event::CmdExecuteText {
            exec,
            text: text.to_string(),
        });
    }

    fn argv(&mut self, arg: i32) -> Vec<u8> {
        usize::try_from(arg)
            .ok()
            .and_then(|index| self.args.get(index))
            .cloned()
            .unwrap_or_default()
    }

    fn cvar_variable_string(&mut self, var_name: &str) -> Vec<u8> {
        self.cvars
            .iter()
            .find(|(name, _)| name == var_name)
            .map_or_else(Vec::new, |(_, value)| value.clone())
    }
}

fn assert_close(actual: f32, expected: f32, message: &str) {
    assert!(
        (actual - expected).abs() < 1e-5,
        "{message}: expected {expected}, got {actual}"
    );
}

fn assert_pic_close(actual: &PicCall, expected: &PicCall, message: &str) {
    assert_close(actual.x, expected.x, &format!("{message} x"));
    assert_close(actual.y, expected.y, &format!("{message} y"));
    assert_close(actual.w, expected.w, &format!("{message} w"));
    assert_close(actual.h, expected.h, &format!("{message} h"));
    assert_close(actual.s0, expected.s0, &format!("{message} s0"));
    assert_close(actual.t0, expected.t0, &format!("{message} t0"));
    assert_close(actual.s1, expected.s1, &format!("{message} s1"));
    assert_close(actual.t1, expected.t1, &format!("{message} t1"));
    assert_eq!(
        actual.shader, expected.shader,
        "{message}: shader handle mismatch"
    );
}

fn action(flags: u32) -> MenuItem {
    MenuItem {
        common: MenuCommon {
            flags,
            ..MenuCommon::default()
        },
        kind: MenuKind::Action,
        ..MenuItem::default()
    }
}

fn bounded_item(flags: u32, left: i32, top: i32, right: i32, bottom: i32) -> MenuItem {
    MenuItem {
        common: MenuCommon {
            flags: flags | QMF_NODEFAULTINIT,
            left,
            top,
            right,
            bottom,
            ..MenuCommon::default()
        },
        kind: MenuKind::Action,
        ..MenuItem::default()
    }
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "test helper mirrors C MenuFramework fullscreen flag"
)]
fn menu_with(fullscreen: bool, items: Vec<MenuItem>) -> MenuFramework {
    let mut menu = MenuFramework::new(fullscreen, false, false);
    for item in items {
        assert!(
            menu.add_item(item).is_ok(),
            "test menu item should be within capacity"
        );
    }
    menu
}

fn info() -> UiState {
    let mut uis = UiState::new();
    uis.white_shader = 9;
    uis.charset = 13;
    uis.charset_prop = 14;
    uis.charset_prop_glow = 15;
    uis.charset_prop_b = 16;
    uis
}

fn to_f32(value: i32) -> f32 {
    f32::from(i16::try_from(value).unwrap_or(i16::MAX))
}

#[test]
fn clamp_cvar_bounds() {
    assert_close(ui_clamp_cvar(0.0, 1.0, -0.5), 0.0, "below min");
    assert_close(ui_clamp_cvar(0.0, 1.0, 0.25), 0.25, "inside range");
    assert_close(ui_clamp_cvar(0.0, 1.0, 2.0), 1.0, "above max");
}

#[test]
fn start_demo_loop_executes_append_command() {
    let mut sys = MockSys::new();
    ui_start_demo_loop(&mut sys);
    assert_eq!(
        sys.events,
        vec![Event::CmdExecuteText {
            exec: EXEC_APPEND,
            text: "d1\n".to_string(),
        }],
        "demo loop appends d1"
    );
}

#[test]
fn menu_stack_push_pop_force_off_and_fullscreen() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    assert_eq!(stack.depth(), 0, "new stack is empty");
    assert!(
        !ui_is_fullscreen(&stack, &mut sys),
        "no menu is not fullscreen"
    );

    let first = menu_with(true, vec![action(QMF_GRAYED), action(0)]);
    ui_push_menu(&mut stack, &mut sys, first);
    assert_eq!(stack.depth(), 1, "first menu pushed");
    assert_eq!(stack.uis.menusp, 1, "menusp tracks stack depth");
    assert!(stack.entersound, "push schedules enter sound");
    assert!(stack.uis.firstdraw, "push requests first draw");
    assert_eq!(sys.catcher, KEYCATCH_UI, "UI key catcher set");
    let Some(active) = stack.active_menu() else {
        panic!("expected active menu after push");
    };
    assert_eq!(active.cursor, 1, "cursor focuses first usable item");
    assert!(
        ui_is_fullscreen(&stack, &mut sys),
        "fullscreen menu is fullscreen"
    );

    let second = menu_with(false, Vec::new());
    stack.push_menu(&mut sys, second);
    assert_eq!(stack.depth(), 2, "second menu pushed");
    assert_eq!(stack.uis.menusp, 2, "menusp updated to 2");
    assert!(
        !ui_is_fullscreen(&stack, &mut sys),
        "non-fullscreen top menu wins"
    );

    sys.events.clear();
    ui_pop_menu(&mut stack, &mut sys);
    assert_eq!(
        sys.events,
        vec![Event::StartLocalSound {
            sound: MENU_OUT_SOUND,
            channel: CHAN_LOCAL_SOUND,
        }],
        "pop plays out sound"
    );
    assert_eq!(stack.depth(), 1, "pop removes top menu");
    assert_eq!(stack.uis.menusp, 1, "menusp decremented on pop");
    assert!(stack.uis.firstdraw, "returning to menu requests first draw");
    assert!(
        ui_is_fullscreen(&stack, &mut sys),
        "previous fullscreen active again"
    );

    sys.catcher = KEYCATCH_UI | 0x1;
    sys.events.clear();
    ui_pop_menu(&mut stack, &mut sys);
    assert_eq!(stack.depth(), 0, "last pop empties stack");
    assert_eq!(stack.uis.menusp, 0, "menusp zero after force off");
    assert!(
        stack.active_menu().is_none(),
        "no active menu after force off"
    );
    assert_eq!(
        sys.events,
        vec![
            Event::StartLocalSound {
                sound: MENU_OUT_SOUND,
                channel: CHAN_LOCAL_SOUND,
            },
            Event::KeySetCatcher(0x1),
            Event::KeyClearStates,
            Event::CvarSet("cl_paused".to_string(), "0".to_string()),
        ],
        "last pop releases UI catcher bits and unpauses"
    );
    assert!(
        !ui_is_fullscreen(&stack, &mut sys),
        "menu off is not fullscreen"
    );

    // Non-UI catcher bits survive force off.
    let menu = menu_with(true, Vec::new());
    ui_push_menu(&mut stack, &mut sys, menu);
    sys.catcher = KEYCATCH_UI | 0x4;
    sys.events.clear();
    ui_force_menu_off(&mut stack, &mut sys);
    assert_eq!(
        sys.events,
        vec![
            Event::KeySetCatcher(0x4),
            Event::KeyClearStates,
            Event::CvarSet("cl_paused".to_string(), "0".to_string()),
        ],
        "force off preserves non-UI catchers"
    );
}

#[test]
fn menu_stack_underflow_and_overflow_errors() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();

    stack.pop_menu(&mut sys);
    assert_eq!(
        stack.uis.menusp, -1,
        "underflow mirrors C decrement before error"
    );
    assert_eq!(stack.depth(), 0, "underflow leaves stack empty");
    assert_eq!(
        sys.events,
        vec![
            Event::StartLocalSound {
                sound: MENU_OUT_SOUND,
                channel: CHAN_LOCAL_SOUND,
            },
            Event::Error("UI_PopMenu: menu stack underflow".to_string()),
        ],
        "underflow plays sound then reports trap error"
    );
    stack.force_menu_off(&mut sys);
    assert_eq!(stack.uis.menusp, 0, "force off repairs menusp");

    sys.events.clear();
    for index in 0..MAX_MENUDEPTH {
        let menu = menu_with(index % 2 == 0, Vec::new());
        stack.push_menu(&mut sys, menu);
    }
    assert_eq!(stack.depth(), MAX_MENUDEPTH, "stack holds maximum depth");
    assert_eq!(
        stack.uis.menusp,
        i32::try_from(MAX_MENUDEPTH).unwrap_or(i32::MAX),
        "menusp matches max depth"
    );
    sys.events.clear();
    let overflow = menu_with(true, Vec::new());
    stack.push_menu(&mut sys, overflow);
    assert_eq!(
        sys.events,
        vec![Event::Error("UI_PushMenu: menu stack overflow".to_string())],
        "overflow reports trap error without other traps"
    );
    assert_eq!(stack.depth(), MAX_MENUDEPTH, "overflow leaves stack full");
    let Some(active) = stack.active_menu() else {
        panic!("expected active menu at max depth");
    };
    assert!(
        !active.fullscreen,
        "failed push does not replace active menu"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single test covers adjust, color, fill, rect outline and update traps"
)]
fn primitives_adjust_and_draw_calls() {
    let mut sys = MockSys::new();
    let mut uis = info();
    uis.xscale = 2.0;
    uis.yscale = 3.0;
    uis.bias = 10.0;

    let (x, y, w, h) = ui_adjust_from640(&uis, 5.0, 4.0, 7.0, 6.0);
    assert_close(x, 20.0, "adjusted x includes bias");
    assert_close(y, 12.0, "adjusted y");
    assert_close(w, 14.0, "adjusted width");
    assert_close(h, 18.0, "adjusted height");

    ui_set_color(&mut sys, Some([0.25, 0.5, 0.75, 1.0]));
    ui_set_color(&mut sys, None);
    assert_eq!(
        sys.set_colors(),
        vec![Some([0.25, 0.5, 0.75, 1.0]), None],
        "set color forwards color and reset"
    );

    sys.events.clear();
    ui_fill_rect(&mut sys, &uis, 5.0, 4.0, 7.0, 6.0, [1.0, 0.0, 0.0, 1.0]);
    let fill = sys.pics();
    assert_eq!(fill.len(), 1, "fill rect draws once");
    assert_pic_close(
        &fill[0],
        &PicCall {
            x: 20.0,
            y: 12.0,
            w: 14.0,
            h: 18.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        "fill rect",
    );
    assert_eq!(
        sys.set_colors(),
        vec![Some([1.0, 0.0, 0.0, 1.0]), None],
        "fill rect sets and resets color"
    );

    sys.events.clear();
    ui_draw_rect(&mut sys, &uis, 5.0, 4.0, 10.0, 20.0, [0.0, 1.0, 0.0, 1.0]);
    let rect = sys.pics();
    assert_eq!(rect.len(), 4, "draw rect draws four edges");
    let expected = [
        PicCall {
            x: 20.0,
            y: 12.0,
            w: 20.0,
            h: 1.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        PicCall {
            x: 20.0,
            y: 12.0,
            w: 1.0,
            h: 60.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        PicCall {
            x: 20.0,
            y: 71.0,
            w: 20.0,
            h: 1.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        PicCall {
            x: 39.0,
            y: 12.0,
            w: 1.0,
            h: 60.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
    ];
    for (index, (actual, expected)) in rect.iter().zip(expected.iter()).enumerate() {
        assert_pic_close(actual, expected, &format!("rect edge {index}"));
    }
    assert_eq!(
        sys.set_colors(),
        vec![Some([0.0, 1.0, 0.0, 1.0]), None],
        "draw rect sets and resets color"
    );

    sys.events.clear();
    ui_update_screen(&mut sys);
    assert_eq!(sys.events, vec![Event::UpdateScreen], "update screen trap");
}

#[test]
fn draw_handle_pic_flips_and_scales() {
    let mut sys = MockSys::new();
    let mut uis = info();
    uis.xscale = 1.5;
    uis.yscale = 0.5;
    uis.bias = 4.0;

    ui_draw_handle_pic(&mut sys, &uis, 10.0, 20.0, 30.0, 40.0, 55);
    ui_draw_handle_pic(&mut sys, &uis, 10.0, 20.0, -30.0, -40.0, 56);
    let pics = sys.pics();
    assert_eq!(pics.len(), 2, "two handle draws recorded");
    assert_pic_close(
        &pics[0],
        &PicCall {
            x: 19.0,
            y: 10.0,
            w: 45.0,
            h: 20.0,
            s0: 0.0,
            t0: 0.0,
            s1: 1.0,
            t1: 1.0,
            shader: 55,
        },
        "normal handle pic",
    );
    assert_pic_close(
        &pics[1],
        &PicCall {
            x: 19.0,
            y: 10.0,
            w: 45.0,
            h: 20.0,
            s0: 1.0,
            t0: 1.0,
            s1: 0.0,
            t1: 0.0,
            shader: 56,
        },
        "flipped handle pic",
    );
}

#[test]
fn draw_named_pic_registers_and_draws_shader() {
    let mut sys = MockSys::new();
    let uis = info();
    sys.events.clear();
    ui_draw_named_pic(&mut sys, &uis, 10.0, 20.0, 64.0, 32.0, "menu/art/test");
    assert_eq!(
        sys.events.first(),
        Some(&Event::RegisterShader("menu/art/test".to_string())),
        "named pic registers shader first"
    );
    let pics = sys.pics();
    assert_eq!(pics.len(), 1, "named pic draws once");
    assert_pic_close(
        &pics[0],
        &PicCall {
            x: 10.0,
            y: 20.0,
            w: 64.0,
            h: 32.0,
            s0: 0.0,
            t0: 0.0,
            s1: 1.0,
            t1: 1.0,
            shader: 77,
        },
        "named pic draw",
    );
}

#[test]
fn draw_text_box_fills_black_and_outlines_white() {
    let mut sys = MockSys::new();
    let uis = info();
    ui_draw_text_box(&mut sys, &uis, 0, 0, 10, 2);
    let bx = to_f32(BIGCHAR_WIDTH / 2);
    let by = to_f32(BIGCHAR_HEIGHT / 2);
    let bw = to_f32(11 * BIGCHAR_WIDTH);
    let bh = to_f32(3 * BIGCHAR_HEIGHT);

    let pics = sys.pics();
    assert_eq!(pics.len(), 5, "text box has one fill plus four edges");
    assert_eq!(
        sys.set_colors(),
        vec![Some(COLOR_BLACK), None, Some(COLOR_WHITE), None],
        "text box uses black fill and white outline"
    );
    let fill = pics[0];
    assert_pic_close(
        &fill,
        &PicCall {
            x: bx,
            y: by,
            w: bw,
            h: bh,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        "text box fill geometry",
    );
    let edge = pics[1];
    assert_pic_close(
        &edge,
        &PicCall {
            x: bx,
            y: by,
            w: bw,
            h: 1.0,
            s0: 0.0,
            t0: 0.0,
            s1: 0.0,
            t1: 0.0,
            shader: 9,
        },
        "text box top edge",
    );
}

#[test]
fn cursor_in_rect_is_inclusive() {
    let mut uis = info();
    uis.cursorx = 10;
    uis.cursory = 20;
    assert!(ui_cursor_in_rect(&uis, 10, 20, 30, 40), "top-left included");
    assert!(ui_cursor_in_rect(&uis, 0, 0, 40, 60), "interior included");
    assert!(
        ui_cursor_in_rect(&uis, -20, 0, 30, 20),
        "right/bottom boundary included"
    );
    assert!(!ui_cursor_in_rect(&uis, 11, 20, 30, 40), "left outside");
    assert!(!ui_cursor_in_rect(&uis, 10, 21, 30, 40), "top outside");
    assert!(!ui_cursor_in_rect(&uis, 0, 20, 9, 40), "right outside");
    assert!(!ui_cursor_in_rect(&uis, 10, 0, 30, 19), "bottom outside");
}

#[test]
fn ui_init_scaling_handles_wide_and_non_wide_screens() {
    let mut uis = UiState::new();

    ui_init_scaling(&mut uis, 640, 480);
    assert_close(uis.xscale, 1.0, "640x480 xscale");
    assert_close(uis.yscale, 1.0, "640x480 yscale");
    assert_close(uis.bias, 0.0, "640x480 bias");

    ui_init_scaling(&mut uis, 800, 600);
    assert_close(uis.xscale, 1.25, "800x600 xscale");
    assert_close(uis.yscale, 1.25, "800x600 yscale");
    assert_close(uis.bias, 0.0, "800x600 bias");

    ui_init_scaling(&mut uis, 1024, 768);
    assert_close(uis.xscale, 1.6, "1024x768 xscale");
    assert_close(uis.yscale, 1.6, "1024x768 yscale");
    assert_close(uis.bias, 0.0, "1024x768 bias");

    ui_init_scaling(&mut uis, 1280, 720);
    assert_close(uis.yscale, 1.5, "1280x720 yscale");
    assert_close(uis.xscale, 1.5, "wide xscale matches yscale");
    assert_close(uis.bias, 160.0, "wide bias centers 4:3 content");

    ui_shutdown();
}

#[test]
fn ui_key_event_ignores_release_and_filters_sounds() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    let menu = menu_with(
        false,
        vec![
            bounded_item(0, 0, 0, 100, 20),
            bounded_item(0, 0, 30, 100, 50),
        ],
    );
    ui_push_menu(&mut stack, &mut sys, menu);
    sys.events.clear();

    ui_key_event(&mut stack, &mut sys, K_DOWNARROW, false);
    assert_eq!(
        stack.active_menu().map(|menu| menu.cursor),
        Some(0),
        "key up leaves cursor unchanged"
    );
    assert_eq!(sys.events, Vec::new(), "key up has no traps");

    ui_key_event(&mut stack, &mut sys, 0, true);
    assert_eq!(sys.events, Vec::new(), "unbound key stays silent");

    ui_key_event(&mut stack, &mut sys, K_DOWNARROW, true);
    assert_eq!(
        stack.active_menu().map(|menu| menu.cursor),
        Some(1),
        "down arrow moves cursor"
    );
    assert_eq!(
        sys.sounds(),
        vec![(MENU_MOVE_SOUND, CHAN_LOCAL_SOUND)],
        "move sound plays on local channel"
    );

    let mut empty = MenuStack::new();
    sys.events.clear();
    ui_key_event(&mut empty, &mut sys, K_DOWNARROW, true);
    assert_eq!(sys.events, Vec::new(), "no active menu ignores key");

    // A scroll list with multiple columns returns MENU_NULL_SOUND on wheel up.
    let mut scroll_stack = MenuStack::new();
    let mut scroll_menu = MenuFramework::new(false, false, false);
    scroll_menu
        .add_item(MenuItem {
            common: MenuCommon::default(),
            kind: MenuKind::ScrollList {
                oldvalue: 0,
                curvalue: 0,
                top: 0,
                itemnames: vec!["A".to_string(), "B".to_string()],
                width: 10,
                height: 3,
                columns: 2,
                separation: 0,
            },
            ..MenuItem::default()
        })
        .expect("scroll list item fits");
    ui_push_menu(&mut scroll_stack, &mut sys, scroll_menu);
    sys.events.clear();
    let sound = scroll_stack
        .stack
        .last_mut()
        .expect("scroll menu")
        .default_key(K_MWHEELUP, &scroll_stack.uis);
    assert_eq!(sound, MENU_NULL_SOUND, "scroll list reports null sound");
    ui_key_event(&mut scroll_stack, &mut sys, K_MWHEELUP, true);
    assert_eq!(sys.events, Vec::new(), "MENU_NULL_SOUND is filtered");
}

#[test]
fn ui_mouse_event_clamps_cursor_and_tracks_mouse_focus() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    stack.uis.xscale = 1.0;
    stack.uis.bias = 10.0;
    let menu = menu_with(
        false,
        vec![
            bounded_item(0, 100, 50, 200, 100),
            bounded_item(QMF_SILENT, 300, 50, 400, 100),
            bounded_item(QMF_INACTIVE, 500, 50, 600, 100),
        ],
    );
    ui_push_menu(&mut stack, &mut sys, menu);
    sys.events.clear();

    // Exact left/top boundary is inside.
    ui_mouse_event(&mut stack, &mut sys, 100, 50);
    assert_eq!((stack.uis.cursorx, stack.uis.cursory), (100, 50));
    assert_eq!(stack.active_menu().map(|menu| menu.cursor), Some(0));
    let active = stack.active_menu().expect("active menu");
    assert_ne!(active.items[0].common.flags & QMF_HASMOUSEFOCUS, 0);
    assert_eq!(sys.sounds(), Vec::new(), "same item plays no move sound");

    // Exact right/bottom boundary is also inside.
    ui_mouse_event(&mut stack, &mut sys, 100, 50);
    assert_eq!((stack.uis.cursorx, stack.uis.cursory), (200, 100));
    let active = stack.active_menu().expect("active menu");
    assert_ne!(active.items[0].common.flags & QMF_HASMOUSEFOCUS, 0);
    assert_eq!(sys.sounds(), Vec::new(), "still same item");

    // One pixel outside clears focus on the current item.
    ui_mouse_event(&mut stack, &mut sys, 1, 0);
    assert_eq!(stack.uis.cursorx, 201);
    let active = stack.active_menu().expect("active menu");
    assert_eq!(active.items[0].common.flags & QMF_HASMOUSEFOCUS, 0);
    assert_eq!(sys.sounds(), Vec::new(), "leaving item plays no sound");

    // Silent item gains focus without a move sound; previous focus is cleared.
    ui_mouse_event(&mut stack, &mut sys, 99, -50);
    assert_eq!((stack.uis.cursorx, stack.uis.cursory), (300, 50));
    let active = stack.active_menu().expect("active menu");
    assert_eq!(active.cursor, 1);
    assert_eq!(active.items[0].common.flags & QMF_HASMOUSEFOCUS, 0);
    assert_ne!(active.items[1].common.flags & QMF_HASMOUSEFOCUS, 0);
    assert_eq!(sys.sounds(), Vec::new(), "silent item stays silent");

    // Returning to the non-silent item plays the move sound.
    ui_mouse_event(&mut stack, &mut sys, -200, 0);
    assert_eq!(stack.active_menu().map(|menu| menu.cursor), Some(0));
    assert_eq!(sys.sounds(), vec![(MENU_MOVE_SOUND, CHAN_LOCAL_SOUND)]);

    // Inactive items are skipped: no hit means the current item loses focus.
    ui_mouse_event(&mut stack, &mut sys, 450, 0);
    assert_eq!(stack.uis.cursorx, 550);
    let active = stack.active_menu().expect("active menu");
    assert_eq!(active.cursor, 0);
    assert_eq!(active.items[0].common.flags & QMF_HASMOUSEFOCUS, 0);

    // Clamp horizontally to [-bias, SCREEN_WIDTH + bias] and vertically to
    // [0, SCREEN_HEIGHT].
    ui_mouse_event(&mut stack, &mut sys, -10_000, -10_000);
    assert_eq!((stack.uis.cursorx, stack.uis.cursory), (-10, 0));
    ui_mouse_event(&mut stack, &mut sys, 10_000, 10_000);
    assert_eq!(
        (stack.uis.cursorx, stack.uis.cursory),
        (SCREEN_WIDTH + 10, SCREEN_HEIGHT)
    );
}

#[test]
fn ui_refresh_early_returns_without_ui_catcher() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    stack.stack.push(menu_with(true, Vec::new()));
    stack.uis.realtime = 100;
    stack.uis.frametime = -1;
    stack.uis.firstdraw = true;
    stack.entersound = true;
    sys.catcher = 0;

    let mut draw_calls = 0;
    let mut draw_menu = |_menu: &mut MenuFramework| {
        draw_calls += 1;
    };
    ui_refresh(&mut stack, &mut sys, 150, &mut draw_menu);

    assert_eq!(
        stack.uis.frametime, 50,
        "frametime updates before early return"
    );
    assert_eq!(
        stack.uis.realtime, 150,
        "realtime updates before early return"
    );
    assert_eq!(draw_calls, 0, "menu is not drawn without UI catcher");
    assert!(stack.uis.firstdraw, "firstdraw is untouched");
    assert!(stack.entersound, "enter sound waits for a rendered frame");
    assert_eq!(sys.events, Vec::new(), "early return emits no traps");
}

#[test]
fn ui_refresh_draws_fullscreen_menu_cursor_and_enter_sound() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    let mut menu = menu_with(true, vec![bounded_item(0, 0, 0, 100, 100)]);
    menu.show_logo = true;
    stack.stack.push(menu);
    stack.uis.menu_back_shader = 31;
    stack.uis.menu_back_no_logo_shader = 32;
    stack.uis.cursor = 41;
    stack.uis.cursorx = 100;
    stack.uis.cursory = 200;
    stack.uis.firstdraw = false;
    stack.uis.realtime = 10;
    stack.entersound = true;
    sys.catcher = KEYCATCH_UI;

    let mut draw_calls = 0;
    let mut drawn_cursor = -1;
    let mut draw_menu = |menu: &mut MenuFramework| {
        draw_calls += 1;
        drawn_cursor = menu.cursor;
    };
    ui_refresh(&mut stack, &mut sys, 40, &mut draw_menu);

    assert_eq!(stack.uis.frametime, 30);
    assert_eq!(stack.uis.realtime, 40);
    assert_eq!(draw_calls, 1);
    assert_eq!(drawn_cursor, 0);
    assert!(!stack.entersound, "enter sound is consumed");

    let pics = sys.pics();
    assert_eq!(pics.len(), 2, "background and cursor draws recorded");
    assert_pic_close(
        &pics[0],
        &PicCall {
            x: 0.0,
            y: 0.0,
            w: 640.0,
            h: 480.0,
            s0: 0.0,
            t0: 0.0,
            s1: 1.0,
            t1: 1.0,
            shader: 31,
        },
        "fullscreen logo background",
    );
    assert_pic_close(
        &pics[1],
        &PicCall {
            x: 84.0,
            y: 184.0,
            w: 32.0,
            h: 32.0,
            s0: 0.0,
            t0: 0.0,
            s1: 1.0,
            t1: 1.0,
            shader: 41,
        },
        "cursor draw",
    );
    assert_eq!(sys.set_colors(), vec![None], "cursor draw resets color");
    assert_eq!(
        sys.sounds(),
        vec![(MENU_IN_SOUND, CHAN_LOCAL_SOUND)],
        "enter sound plays after drawing"
    );
}

#[test]
fn ui_refresh_uses_no_logo_background_and_skips_non_fullscreen_background() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    let mut menu = menu_with(true, Vec::new());
    menu.show_logo = false;
    stack.stack.push(menu);
    stack.uis.menu_back_shader = 31;
    stack.uis.menu_back_no_logo_shader = 32;
    stack.uis.cursor = 41;
    stack.uis.firstdraw = false;
    stack.entersound = false;
    sys.catcher = KEYCATCH_UI;

    let draw_calls = Cell::new(0);
    let mut draw_menu = |_menu: &mut MenuFramework| {
        draw_calls.set(draw_calls.get() + 1);
    };
    ui_refresh(&mut stack, &mut sys, 0, &mut draw_menu);
    let pics = sys.pics();
    assert_eq!(pics.len(), 2, "no-logo background plus cursor");
    assert_eq!(pics[0].shader, 32, "no-logo shader used");
    assert_eq!(draw_calls.get(), 1);

    // Non-fullscreen menus draw no background, only the cursor.
    sys.events.clear();
    stack.active_menu_mut().expect("active menu").fullscreen = false;
    ui_refresh(&mut stack, &mut sys, 0, &mut draw_menu);
    let pics = sys.pics();
    assert_eq!(pics.len(), 1, "non-fullscreen draws only cursor");
    assert_eq!(pics[0].shader, 41, "cursor shader");
    assert_eq!(draw_calls.get(), 2);
}

#[test]
fn ui_refresh_firstdraw_runs_mouse_event_once() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    let menu = menu_with(false, vec![bounded_item(0, 0, 0, 100, 100)]);
    stack.stack.push(menu);
    stack.uis.xscale = 1.0;
    stack.uis.bias = 0.0;
    stack.uis.cursorx = 50;
    stack.uis.cursory = 50;
    stack.uis.cursor = 7;
    stack.uis.firstdraw = true;
    stack.entersound = false;
    sys.catcher = KEYCATCH_UI;

    let draw_calls = Cell::new(0);
    let mut draw_menu = |_menu: &mut MenuFramework| {
        draw_calls.set(draw_calls.get() + 1);
    };
    ui_refresh(&mut stack, &mut sys, 0, &mut draw_menu);
    assert_eq!(draw_calls.get(), 1);
    assert!(
        !stack.uis.firstdraw,
        "firstdraw is cleared after mouse event"
    );
    let active = stack.active_menu().expect("active menu");
    assert_eq!(active.cursor, 0);
    assert_ne!(
        active.items[0].common.flags & QMF_HASMOUSEFOCUS,
        0,
        "cursor focus applied by firstdraw mouse event"
    );

    // A second refresh does not re-run the mouse event.
    stack.active_menu_mut().expect("active menu").items[0]
        .common
        .flags &= !QMF_HASMOUSEFOCUS;
    sys.events.clear();
    ui_refresh(&mut stack, &mut sys, 0, &mut draw_menu);
    assert_eq!(draw_calls.get(), 2);
    assert_eq!(
        stack.active_menu().expect("active menu").items[0]
            .common
            .flags
            & QMF_HASMOUSEFOCUS,
        0,
        "firstdraw mouse event runs only once"
    );
}

#[test]
fn argv_and_cvar_variable_string_return_mock_data() {
    let mut sys = MockSys::new();
    sys.args = vec![b"levelselect".to_vec(), b"arg one\0ignored".to_vec()];
    sys.cvars = vec![
        ("ui_teamOrders".to_string(), b"1".to_vec()),
        ("cl_paused".to_string(), b"0".to_vec()),
    ];

    assert_eq!(ui_argv(&mut sys, 0), b"levelselect");
    assert_eq!(ui_argv(&mut sys, 1), b"arg one\0ignored");
    assert!(ui_argv(&mut sys, 2).is_empty(), "missing argument is empty");
    assert!(
        ui_argv(&mut sys, -1).is_empty(),
        "negative argument is empty"
    );

    assert_eq!(ui_cvar_variable_string(&mut sys, "cl_paused"), b"0");
    assert_eq!(ui_cvar_variable_string(&mut sys, "ui_teamOrders"), b"1");
    assert!(
        ui_cvar_variable_string(&mut sys, "missing").is_empty(),
        "missing cvar is empty"
    );
}

#[test]
fn console_command_updates_timing_and_dispatches_known_names() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    stack.uis.realtime = 100;
    stack.uis.frametime = 0;

    let commands = [
        ("levelselect", "levelselect"),
        ("postgame", "postgame"),
        ("ui_cache", "ui_cache"),
        ("ui_cinematics", "ui_cinematics"),
        ("ui_teamOrders", "ui_teamOrders"),
        ("iamacheater", "iamacheater"),
        ("iamamonkey", "iamamonkey"),
        ("ui_cdkey", "ui_cdkey"),
    ];

    for (index, (input, canonical)) in commands.iter().enumerate() {
        let mut seen = Vec::new();
        let handled = ui_console_command(
            &mut stack,
            &mut sys,
            200 + i32::try_from(index).expect("command index fits"),
            input.as_bytes(),
            |name| seen.push(name.to_string()),
        );
        assert!(handled, "known command {input} should be handled");
        assert_eq!(
            seen,
            vec![canonical.to_string()],
            "handler receives canonical name for {input}"
        );
    }
    assert_eq!(stack.uis.realtime, 207, "realtime tracks last command time");
    assert_eq!(
        stack.uis.frametime, 1,
        "frametime is delta from previous call"
    );

    // Case-insensitive matching still passes the canonical spelling.
    for (input, canonical) in commands {
        let mut seen = Vec::new();
        let upper = input.to_ascii_uppercase();
        let handled = ui_console_command(&mut stack, &mut sys, 300, upper.as_bytes(), |name| {
            seen.push(name.to_string());
        });
        assert!(handled, "uppercase {upper} should match");
        assert_eq!(seen, vec![canonical.to_string()]);
    }

    // Mixed case and NUL-terminated payloads use the prefix before NUL.
    let mut seen = Vec::new();
    let handled = ui_console_command(
        &mut stack,
        &mut sys,
        350,
        b"UI_TEAMORDERS\0trailing",
        |name| seen.push(name.to_string()),
    );
    assert!(handled, "NUL-trimmed mixed-case command matches");
    assert_eq!(seen, vec!["ui_teamOrders".to_string()]);
    assert_eq!(stack.uis.frametime, 50);
    assert_eq!(stack.uis.realtime, 350);

    let mut seen = Vec::new();
    let handled = ui_console_command(&mut stack, &mut sys, 400, b"ui_cache\0junk", |name| {
        seen.push(name.to_string());
    });
    assert!(handled, "NUL-terminated command matches");
    assert_eq!(seen, vec!["ui_cache".to_string()]);
    assert_eq!(stack.uis.frametime, 50);
    assert_eq!(stack.uis.realtime, 400);
}

#[test]
fn console_command_rejects_unknown_and_empty_commands() {
    let mut sys = MockSys::new();
    let mut stack = MenuStack::new();
    stack.uis.realtime = 10;

    for (index, input) in [
        b"".as_slice(),
        b"notacommand".as_slice(),
        b"levelselect2".as_slice(),
        b" levelselect".as_slice(),
        b"\0levelselect".as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let mut called = false;
        let handled = ui_console_command(&mut stack, &mut sys, 60, input, |_| called = true);
        assert!(!handled, "unknown command should not be handled");
        assert!(!called, "handler must not run for unknown commands");
        assert_eq!(stack.uis.realtime, 60);
        let expected_frametime = if index == 0 { 50 } else { 0 };
        assert_eq!(
            stack.uis.frametime, expected_frametime,
            "frametime still updates for unknown commands"
        );
    }

    // Timing advances even when the command is unknown.
    stack.uis.realtime = 10;
    let handled = ui_console_command(&mut stack, &mut sys, 25, b"unknown", |_| {});
    assert!(!handled);
    assert_eq!(stack.uis.frametime, 15);
    assert_eq!(stack.uis.realtime, 25);
}
