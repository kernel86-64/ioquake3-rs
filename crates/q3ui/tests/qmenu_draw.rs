use ioq3_q3ui::atoms::UiSys;
use ioq3_q3ui::qmenu::*;
use ioq3_q3ui::types::{UiRender, UiState, Vec4};

type PicCall = (f32, f32, f32, f32, f32, f32, f32, f32, i32);

#[derive(Default)]
struct MockSys {
    colors: Vec<Option<Vec4>>,
    pics: Vec<PicCall>,
    registered: Vec<String>,
    next_shader: i32,
    catcher: i32,
    sounds: Vec<(i32, i32)>,
    errors: Vec<String>,
    commands: Vec<(i32, String)>,
    cvars: Vec<(String, String)>,
    updated: usize,
}

impl UiRender for MockSys {
    fn r_set_color(&mut self, color: Option<Vec4>) {
        self.colors.push(color);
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
        self.pics.push((x, y, w, h, s0, t0, s1, t1, shader));
    }
}

impl UiSys for MockSys {
    fn r_register_shader_no_mip(&mut self, name: &str) -> i32 {
        self.registered.push(name.to_string());
        self.next_shader += 1;
        self.next_shader
    }
    fn update_screen(&mut self) {
        self.updated += 1;
    }
    fn key_get_catcher(&mut self) -> i32 {
        self.catcher
    }
    fn key_set_catcher(&mut self, catcher: i32) {
        self.catcher = catcher;
    }
    fn key_clear_states(&mut self) {}
    fn cvar_set(&mut self, name: &str, value: &str) {
        self.cvars.push((name.to_string(), value.to_string()));
    }
    fn error(&mut self, message: &str) {
        self.errors.push(message.to_string());
    }
    fn s_start_local_sound(&mut self, sound: i32, channel: i32) {
        self.sounds.push((sound, channel));
    }
    fn cmd_execute_text(&mut self, exec: i32, text: &str) {
        self.commands.push((exec, text.to_string()));
    }
}

fn state() -> UiState {
    UiState {
        xscale: 1.0,
        yscale: 1.0,
        bias: 0.0,
        charset: 1,
        charset_prop: 2,
        charset_prop_glow: 3,
        charset_prop_b: 4,
        white_shader: 5,
        cursor: 6,
        rb_on: 7,
        rb_off: 8,
        ..UiState::default()
    }
}

fn item(kind: MenuKind, x: i32, y: i32, flags: u32, name: &str) -> MenuItem {
    MenuItem {
        common: MenuCommon {
            name: name.to_string(),
            x,
            y,
            flags,
            ..MenuCommon::default()
        },
        kind,
        ..MenuItem::default()
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single mock-renderer draw test covering all widget draw paths"
)]
fn menu_draw_renders_widgets_and_updates_slider_range() {
    let uis = state();
    let mut sys = MockSys::default();
    let shaders = MenuShaders {
        slider_bar: 100,
        slider_button_0: 101,
        slider_button_1: 102,
    };
    let mut menu = MenuFramework::new(true, true, false);
    menu.add_item(item(
        MenuKind::Slider {
            minvalue: 0.0,
            maxvalue: 10.0,
            curvalue: 5.0,
            range: 0.0,
        },
        100,
        20,
        0,
        "Sensitivity",
    ))
    .expect("slider");
    menu.add_item(item(
        MenuKind::RadioButton { curvalue: 1 },
        100,
        40,
        0,
        "Friendly Fire",
    ))
    .expect("radio");
    menu.add_item(item(
        MenuKind::SpinControl {
            curvalue: 1,
            itemnames: vec!["Low".into(), "Medium".into()],
        },
        100,
        60,
        0,
        "Bots",
    ))
    .expect("spin");
    menu.add_item(item(
        MenuKind::ScrollList {
            oldvalue: 0,
            curvalue: 0,
            top: 0,
            itemnames: vec!["Alpha".into(), "Beta".into()],
            width: 10,
            height: 2,
            columns: 1,
            separation: 0,
        },
        20,
        80,
        0,
        "Map",
    ))
    .expect("list");
    menu.add_item(item(
        MenuKind::Text {
            string: " value".into(),
            style: 0,
            color: [1.0; 4],
            text_kind: TextKind::Text,
        },
        20,
        120,
        0,
        "Label",
    ))
    .expect("text");
    menu.add_item(item(
        MenuKind::Bitmap(BitmapData {
            focuspic: "focus.tga".into(),
            errorpic: "error.tga".into(),
            width: 64,
            height: 32,
            ..BitmapData::default()
        }),
        200,
        20,
        QMF_HIGHLIGHT_IF_FOCUS,
        "image.tga",
    ))
    .expect("bitmap");
    for flags in [QMF_GRAYED, QMF_HIDDEN] {
        menu.add_item(item(
            MenuKind::Text {
                string: " hidden".into(),
                style: 0,
                color: [1.0; 4],
                text_kind: TextKind::Banner,
            },
            0,
            0,
            flags,
            "Hidden",
        ))
        .expect("hidden");
    }
    menu.items[0].common.flags |= QMF_PULSEIFFOCUS;
    menu.draw(&mut sys, &uis, &shaders);
    assert_ne!(sys.pics.len(), 0);
    assert!(sys.registered.contains(&"image.tga".to_string()));
    assert!(sys.registered.contains(&"focus.tga".to_string()));
    if let MenuKind::Slider { range, .. } = &menu.items[0].kind {
        assert!((*range - 0.5).abs() < f32::EPSILON);
    } else {
        panic!("slider missing");
    }
    // Hidden banner item must not draw; its text shader registration remains unused.
    assert!(!sys.registered.iter().any(|s| s == "Hidden"));
    // Slider bar and thumb shaders were used.
    assert!(sys.pics.iter().any(|p| p.8 == 100));
    assert!(sys.pics.iter().any(|p| p.8 == 102));
}

#[test]
fn hidden_items_and_empty_statusbar_do_not_draw() {
    let uis = state();
    let mut sys = MockSys::default();
    let shaders = MenuShaders::default();
    let mut menu = MenuFramework::new(false, false, false);
    menu.add_item(item(
        MenuKind::Text {
            string: "hidden".into(),
            style: 0,
            color: [1.0; 4],
            text_kind: TextKind::Text,
        },
        0,
        0,
        QMF_HIDDEN,
        "",
    ))
    .expect("item");
    menu.draw(&mut sys, &uis, &shaders);
    assert_eq!(sys.pics.len(), 0);
    // No active items, cursor is out of range: draw must be a safe no-op.
    let mut empty = MenuFramework::new(false, false, false);
    empty.cursor = 5;
    empty.draw(&mut sys, &uis, &shaders);
    assert_eq!(sys.pics.len(), 0);
}
