use std::sync::atomic::{AtomicI32, Ordering};

use ioq3_q3ui::qmenu::*;
use ioq3_q3ui::types::UiState;

static CALLBACK_EVENT: AtomicI32 = AtomicI32::new(0);

fn record_callback(_item: &mut MenuItem, event: i32) {
    CALLBACK_EVENT.store(event, Ordering::SeqCst);
}

fn action(name: &str, x: i32, y: i32, flags: u32) -> MenuItem {
    MenuItem {
        common: MenuCommon {
            name: name.to_string(),
            id: x + y,
            x,
            y,
            flags,
            ..MenuCommon::default()
        },
        kind: MenuKind::Action,
        ..MenuItem::default()
    }
}

#[test]
fn menu_bounds_navigation_and_callbacks() {
    let mut menu = MenuFramework::new(false, true, false);
    menu.add_item(action("Play", 100, 50, 0)).expect("add");
    menu.add_item(action("Gray", 10, 20, QMF_GRAYED))
        .expect("add");
    menu.add_item(action("Quit", 0, 0, 0)).expect("add");
    assert_eq!(menu.items[0].common.left, 100);
    assert_eq!(menu.items[0].common.right, 100 + 4 * 16);
    assert_eq!(menu.items[0].common.bottom, 66);
    assert_eq!(menu.cursor, 0);
    let uis = UiState::new();
    assert_eq!(menu.default_key(K_DOWNARROW, &uis), MENU_MOVE_SOUND);
    assert_eq!(menu.cursor, 2);
    // No wrap-around: stays on last item.
    assert_eq!(menu.default_key(K_DOWNARROW, &uis), 0);
    assert_eq!(menu.cursor, 2);
    // Up skips only none (cursor 1 is grayed) -> adjust lands on 0.
    assert_eq!(menu.default_key(K_UPARROW, &uis), MENU_MOVE_SOUND);
    assert_eq!(menu.cursor, 0);

    menu.wrap_around = true;
    menu.set_cursor(2).expect("set");
    assert_eq!(menu.default_key(K_DOWNARROW, &uis), MENU_MOVE_SOUND);
    assert_eq!(menu.cursor, 0);

    CALLBACK_EVENT.store(0, Ordering::SeqCst);
    menu.items[0].callback = Some(record_callback);
    assert_eq!(menu.default_key(K_ENTER, &uis), MENU_MOVE_SOUND);
    assert_eq!(CALLBACK_EVENT.load(Ordering::SeqCst), QM_ACTIVATED);
    menu.items[0].common.flags |= QMF_SILENT;
    CALLBACK_EVENT.store(0, Ordering::SeqCst);
    assert_eq!(menu.activate_item(0), 0);
    assert_eq!(CALLBACK_EVENT.load(Ordering::SeqCst), QM_ACTIVATED);
    // Escape returns out sound (caller pops menu).
    assert_eq!(menu.default_key(K_ESCAPE, &uis), MENU_OUT_SOUND);
    assert_eq!(menu.nitems(), 3);
    assert_eq!(menu.set_cursor(99), Err(MenuError::BadCursor));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single widget key/typeahead differential scenario"
)]
fn menu_widgets_keys_and_typeahead() {
    let mut uis = UiState::new();
    let mut menu = MenuFramework::new(false, false, false);
    menu.add_item(MenuItem {
        common: MenuCommon {
            name: "Sensitivity".to_string(),
            x: 100,
            y: 30,
            flags: 0,
            ..MenuCommon::default()
        },
        kind: MenuKind::Slider {
            minvalue: 0.0,
            maxvalue: 10.0,
            curvalue: 5.0,
            range: 0.0,
        },
        ..MenuItem::default()
    })
    .expect("slider");
    assert_eq!(menu.items[0].common.left, 100 - 12 * 8);
    assert_eq!(menu.items[0].common.right, 100 + 13 * 8);
    assert_eq!(menu.default_key(K_RIGHTARROW, &uis), MENU_MOVE_SOUND);
    if let MenuKind::Slider { curvalue, .. } = &menu.items[0].kind {
        assert!((*curvalue - 6.0).abs() < f32::EPSILON);
    }
    assert_eq!(menu.default_key(K_LEFTARROW, &uis), MENU_MOVE_SOUND);
    assert_eq!(menu.default_key(K_LEFTARROW, &uis), MENU_MOVE_SOUND);
    // Mouse set from cursor x.
    uis.cursorx = 100 + 2 * 8 + 5 * 8;
    assert_eq!(menu.default_key(K_MOUSE1, &uis), MENU_MOVE_SOUND);
    if let MenuKind::Slider { curvalue, .. } = &menu.items[0].kind {
        assert!((*curvalue - 5.0).abs() < f32::EPSILON);
    }

    let mut radio = MenuFramework::new(false, false, false);
    radio
        .add_item(MenuItem {
            common: MenuCommon {
                name: "Friendly Fire".to_string(),
                x: 200,
                y: 100,
                flags: 0,
                ..MenuCommon::default()
            },
            kind: MenuKind::RadioButton { curvalue: 0 },
            ..MenuItem::default()
        })
        .expect("radio");
    assert_eq!(radio.default_key(K_ENTER, &uis), MENU_MOVE_SOUND);
    if let MenuKind::RadioButton { curvalue } = &radio.items[0].kind {
        assert_eq!(*curvalue, 1);
    }
    assert_eq!(radio.default_key(K_SPACE_DUMMY, &uis), 0);

    let mut spin = MenuFramework::new(false, false, false);
    spin.add_item(MenuItem {
        common: MenuCommon {
            name: "Bots".to_string(),
            x: 100,
            y: 100,
            flags: 0,
            ..MenuCommon::default()
        },
        kind: MenuKind::SpinControl {
            curvalue: 0,
            itemnames: vec!["Low".to_string(), "Medium".to_string(), "High".to_string()],
        },
        ..MenuItem::default()
    })
    .expect("spin");
    assert_eq!(spin.default_key(K_LEFTARROW, &uis), MENU_MOVE_SOUND);
    if let MenuKind::SpinControl { curvalue, .. } = &spin.items[0].kind {
        assert_eq!(*curvalue, 2);
    }
    assert_eq!(spin.default_key(K_RIGHTARROW, &uis), MENU_MOVE_SOUND);
    if let MenuKind::SpinControl { curvalue, .. } = &spin.items[0].kind {
        assert_eq!(*curvalue, 0);
    }

    let mut list = MenuFramework::new(false, false, false);
    let names: Vec<String> = [
        "Alpha", "Beta", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    list.add_item(MenuItem {
        common: MenuCommon {
            name: "Map".to_string(),
            x: 50,
            y: 60,
            flags: 0,
            ..MenuCommon::default()
        },
        kind: MenuKind::ScrollList {
            oldvalue: 0,
            curvalue: 0,
            top: 0,
            itemnames: names,
            width: 10,
            height: 3,
            columns: 1,
            separation: 0,
        },
        ..MenuItem::default()
    })
    .expect("list");
    list.items[0].callback = Some(record_callback);
    assert_eq!(list.default_key(K_DOWNARROW, &uis), MENU_MOVE_SOUND);
    assert_eq!(list.default_key(K_END, &uis), MENU_MOVE_SOUND);
    if let MenuKind::ScrollList { curvalue, top, .. } = &list.items[0].kind {
        assert_eq!(*curvalue, 8);
        assert_eq!(*top, 6);
    }
    assert_eq!(list.default_key(K_HOME, &uis), MENU_MOVE_SOUND);
    // Type-ahead selects 'd' -> Delta (index 3).
    assert_eq!(list.default_key(i32::from(b'd'), &uis), MENU_MOVE_SOUND);
    if let MenuKind::ScrollList { curvalue, top, .. } = &list.items[0].kind {
        assert_eq!(*curvalue, 3);
        assert_eq!(*top, 1);
    }
    assert_eq!(list.default_key(K_PGDN, &uis), MENU_MOVE_SOUND);
    assert_eq!(list.default_key(K_MWHEELUP, &uis), MENU_NULL_SOUND);
    assert_eq!(list.default_key(K_ESCAPE, &uis), MENU_OUT_SOUND);
}

const K_SPACE_DUMMY: i32 = 32;

#[test]
fn ptext_and_text_bounds() {
    let mut menu = MenuFramework::new(false, false, false);
    let ptext = MenuItem {
        common: MenuCommon {
            x: 640,
            y: 480,
            flags: QMF_CENTER_JUSTIFY,
            ..MenuCommon::default()
        },
        kind: MenuKind::Text {
            string: "Hello".to_string(),
            style: 0,
            color: [1.0; 4],
            text_kind: TextKind::Proportional,
        },
        ..MenuItem::default()
    };
    menu.add_item(ptext).expect("ptext");
    assert!(menu.items[0].common.right > menu.items[0].common.left);
    let bitmap = MenuItem {
        common: MenuCommon {
            x: 100,
            y: 20,
            flags: QMF_RIGHT_JUSTIFY,
            ..MenuCommon::default()
        },
        kind: MenuKind::Bitmap(BitmapData {
            width: 64,
            height: 32,
            ..BitmapData::default()
        }),
        ..MenuItem::default()
    };
    menu.add_item(bitmap).expect("bitmap");
    assert_eq!(menu.items[1].common.left, 36);
    assert_eq!(menu.items[1].common.right, 100);
    let mut too_many = MenuFramework::new(false, false, false);
    for _ in 0..MAX_MENUITEMS {
        too_many
            .add_item(MenuItem {
                kind: MenuKind::Action,
                common: MenuCommon {
                    flags: QMF_NODEFAULTINIT,
                    ..MenuCommon::default()
                },
                ..MenuItem::default()
            })
            .expect("item");
    }
    assert_eq!(
        too_many.add_item(action("overflow", 0, 0, QMF_NODEFAULTINIT)),
        Err(MenuError::TooManyItems)
    );
}
