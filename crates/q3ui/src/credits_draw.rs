use crate::atoms::SCREEN_HEIGHT;
use crate::qmenu::{COLOR_RED, COLOR_WHITE};
use crate::text::{ui_draw_proportional_string, ui_draw_string};
use crate::types::{
    PROP_HEIGHT, PROP_SMALL_SIZE_SCALE, SMALLCHAR_HEIGHT, UI_CENTER, UI_SMALLFONT, UiRender,
    UiState, Vec4,
};

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "mirrors C int y arithmetic"
)]
fn f32_to_i32(v: f32) -> i32 {
    v as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "mirrors C int y arithmetic"
)]
fn i32_to_f32(v: i32) -> f32 {
    v as f32
}

const _: Vec4 = COLOR_WHITE;

#[expect(
    clippy::too_many_lines,
    reason = "mirrors the long C UI_CreditMenu_Draw function"
)]
pub fn ui_credit_menu_draw_id(render: &mut impl UiRender, uis: &UiState) {
    let mut y = 12;

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"id Software is:",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Programming",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"John Carmack, Robert A. Duffy, Jim Dose'",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Art",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Adrian Carmack, Kevin Cloud,",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Kenneth Scott, Seneca Menard, Fred Nilsson",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Game Designer",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Graeme Devine",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Level Design",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Tim Willits, Christian Antkow, Paul Jaquays",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"CEO",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Todd Hollenshead",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Director of Business Development",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Marty Stratton",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Biz Assist and id Mom",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Donna Jackson",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Development Assistance",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"Eric Webb",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(1.35 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE);

    ui_draw_string(
        render,
        uis,
        320,
        y,
        b"To order: 1-800-idgames     www.quake3arena.com     www.idsoftware.com",
        UI_CENTER | UI_SMALLFONT,
        COLOR_RED,
    );
    y += SMALLCHAR_HEIGHT;

    ui_draw_string(
        render,
        uis,
        320,
        y,
        b"Quake III Arena(c) 1999-2000, Id Software, Inc.  All Rights Reserved",
        UI_CENTER | UI_SMALLFONT,
        COLOR_RED,
    );
}

pub fn ui_credit_menu_draw_ioq3(render: &mut impl UiRender, uis: &UiState) {
    const NAMES: [&[u8]; 13] = [
        b"Tim Angus",
        b"James Canete",
        b"Vincent Cojot",
        b"Ryan C. Gordon",
        b"Aaron Gyes",
        b"Zack Middleton",
        b"Ludwig Nussel",
        b"Julian Priestley",
        b"Scirocco Six",
        b"Thilo Schulz",
        b"Zachary J. Slater",
        b"Tony J. White",
        b"...and many, many others!",
    ];

    // C: ARRAY_LEN(names) includes the NULL terminator -> 14 entries.
    const NAMES_LEN_WITH_NULL: f32 = 14.0;

    let step = 1.42 * i32_to_f32(PROP_HEIGHT) * PROP_SMALL_SIZE_SCALE;
    let mut y = f32_to_i32((i32_to_f32(SCREEN_HEIGHT) - NAMES_LEN_WITH_NULL * step) / 2.0);

    ui_draw_proportional_string(
        render,
        uis,
        320,
        y,
        b"ioquake3 contributors:",
        UI_CENTER | UI_SMALLFONT,
        COLOR_WHITE,
    );
    y += f32_to_i32(step);

    for name in NAMES {
        ui_draw_proportional_string(
            render,
            uis,
            320,
            y,
            name,
            UI_CENTER | UI_SMALLFONT,
            COLOR_WHITE,
        );
        y += f32_to_i32(step);
    }

    ui_draw_string(
        render,
        uis,
        320,
        459,
        b"https://www.ioquake3.org/",
        UI_CENTER | UI_SMALLFONT,
        COLOR_RED,
    );
}
