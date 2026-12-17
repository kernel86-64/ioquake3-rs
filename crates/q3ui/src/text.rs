//! Port of text drawing from `code/q3_ui/ui_atoms.c`.

use crate::types::{
    BIGCHAR_HEIGHT, BIGCHAR_WIDTH, BLINK_DIVISOR, COLOR_TABLE, GIANTCHAR_HEIGHT, GIANTCHAR_WIDTH,
    PROP_GAP_WIDTH, PROP_HEIGHT, PROP_SMALL_SIZE_SCALE, PROP_SPACE_WIDTH, PULSE_DIVISOR,
    SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH, UI_BLINK, UI_CENTER, UI_DROPSHADOW, UI_FORMATMASK,
    UI_GIANTFONT, UI_INVERSE, UI_PULSE, UI_RIGHT, UI_SMALLFONT, UiRender, UiState, Vec4,
    color_index,
};

const PROPB_GAP_WIDTH: i32 = 4;
const PROPB_SPACE_WIDTH: i32 = 12;
const PROPB_HEIGHT: i32 = 36;

/// `propMap[128][3]` from `ui_atoms.c`.
const PROP_MAP: [[i32; 3]; 128] = [
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, -1],
    [0, 0, PROP_SPACE_WIDTH],
    [11, 122, 7],
    [154, 181, 14],
    [55, 122, 17],
    [79, 122, 18],
    [101, 122, 23],
    [153, 122, 18],
    [9, 93, 7],
    [207, 122, 8],
    [230, 122, 9],
    [177, 122, 18],
    [30, 152, 18],
    [85, 181, 7],
    [34, 93, 11],
    [110, 181, 6],
    [130, 152, 14],
    [22, 64, 17],
    [41, 64, 12],
    [58, 64, 17],
    [78, 64, 18],
    [98, 64, 19],
    [120, 64, 18],
    [141, 64, 18],
    [204, 64, 16],
    [162, 64, 17],
    [182, 64, 18],
    [59, 181, 7],
    [35, 181, 7],
    [203, 152, 14],
    [56, 93, 14],
    [228, 152, 14],
    [177, 181, 18],
    [28, 122, 22],
    [5, 4, 18],
    [27, 4, 18],
    [48, 4, 18],
    [69, 4, 17],
    [90, 4, 13],
    [106, 4, 13],
    [121, 4, 18],
    [143, 4, 17],
    [164, 4, 8],
    [175, 4, 16],
    [195, 4, 18],
    [216, 4, 12],
    [230, 4, 23],
    [6, 34, 18],
    [27, 34, 18],
    [48, 34, 18],
    [68, 34, 18],
    [90, 34, 17],
    [110, 34, 18],
    [130, 34, 14],
    [146, 34, 18],
    [166, 34, 19],
    [185, 34, 29],
    [215, 34, 18],
    [234, 34, 18],
    [5, 64, 14],
    [60, 152, 7],
    [106, 151, 13],
    [83, 152, 7],
    [128, 122, 17],
    [4, 152, 21],
    [134, 181, 5],
    [5, 4, 18],
    [27, 4, 18],
    [48, 4, 18],
    [69, 4, 17],
    [90, 4, 13],
    [106, 4, 13],
    [121, 4, 18],
    [143, 4, 17],
    [164, 4, 8],
    [175, 4, 16],
    [195, 4, 18],
    [216, 4, 12],
    [230, 4, 23],
    [6, 34, 18],
    [27, 34, 18],
    [48, 34, 18],
    [68, 34, 18],
    [90, 34, 17],
    [110, 34, 18],
    [130, 34, 14],
    [146, 34, 18],
    [166, 34, 19],
    [185, 34, 29],
    [215, 34, 18],
    [234, 34, 18],
    [5, 64, 14],
    [153, 152, 13],
    [11, 181, 5],
    [180, 152, 13],
    [79, 93, 17],
    [0, 0, -1],
];

/// `propMapB[26][3]` from `ui_atoms.c`.
const PROP_MAP_B: [[i32; 3]; 26] = [
    [11, 12, 33],
    [49, 12, 31],
    [85, 12, 31],
    [120, 12, 30],
    [156, 12, 21],
    [183, 12, 21],
    [207, 12, 32],
    [13, 55, 30],
    [49, 55, 13],
    [66, 55, 29],
    [101, 55, 31],
    [135, 55, 21],
    [158, 55, 40],
    [204, 55, 32],
    [12, 97, 31],
    [48, 97, 31],
    [82, 97, 30],
    [118, 97, 30],
    [153, 97, 30],
    [185, 97, 25],
    [213, 97, 30],
    [11, 139, 32],
    [42, 139, 51],
    [93, 139, 32],
    [126, 139, 31],
    [158, 139, 25],
];

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts integer coordinates and table values to float for 2D drawing"
)]
fn int_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C assigns float width calculations to int, truncating toward zero"
)]
fn float_to_i32(value: f32) -> i32 {
    value as i32
}

/// Returns the bytes before the first NUL, mirroring C string semantics.
fn c_str(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&byte| byte == 0) {
        Some(end) => &bytes[..end],
        None => bytes,
    }
}

/// C `Q_IsColorString` for a NUL-free byte slice at `index`.
fn is_color_string(text: &[u8], index: usize) -> bool {
    text.get(index) == Some(&b'^') && text.get(index + 1).is_some_and(u8::is_ascii_alphanumeric)
}

/// `UI_LerpColor` from `ui_atoms.c`.
pub fn ui_lerp_color(a: &Vec4, b: &Vec4, c: &mut Vec4, t: f32) {
    for ((&av, &bv), cv) in a.iter().zip(b).zip(c.iter_mut()) {
        let value = av + t * (bv - av);
        *cv = value.clamp(0.0, 1.0);
    }
}

fn ui_draw_banner_string2(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    y: i32,
    text: &[u8],
    color: Vec4,
) {
    render.r_set_color(Some(color));

    let mut ax = int_to_f32(x) * uis.xscale + uis.bias;
    let ay = int_to_f32(y) * uis.yscale;

    for &raw in c_str(text) {
        let ch = raw & 127;
        if ch == b' ' {
            ax += (int_to_f32(PROPB_SPACE_WIDTH) + int_to_f32(PROPB_GAP_WIDTH)) * uis.xscale;
        } else if ch.is_ascii_uppercase() {
            let entry = &PROP_MAP_B[usize::from(ch - b'A')];
            let fcol = int_to_f32(entry[0]) / 256.0;
            let frow = int_to_f32(entry[1]) / 256.0;
            let fwidth = int_to_f32(entry[2]) / 256.0;
            let fheight = int_to_f32(PROPB_HEIGHT) / 256.0;
            let aw = int_to_f32(entry[2]) * uis.xscale;
            let ah = int_to_f32(PROPB_HEIGHT) * uis.yscale;
            render.r_draw_stretch_pic(
                ax,
                ay,
                aw,
                ah,
                fcol,
                frow,
                fcol + fwidth,
                frow + fheight,
                uis.charset_prop_b,
            );
            ax += aw + int_to_f32(PROPB_GAP_WIDTH) * uis.xscale;
        }
    }

    render.r_set_color(None);
}

/// `UI_DrawBannerString` from `ui_atoms.c`.
pub fn ui_draw_banner_string(
    render: &mut impl UiRender,
    uis: &UiState,
    mut x: i32,
    y: i32,
    text: &[u8],
    style: i32,
    color: Vec4,
) {
    let mut width = 0;
    for &ch in c_str(text) {
        if ch == b' ' {
            width += PROPB_SPACE_WIDTH;
        } else if ch.is_ascii_uppercase() {
            width += PROP_MAP_B[usize::from(ch - b'A')][2] + PROPB_GAP_WIDTH;
        }
    }
    width -= PROPB_GAP_WIDTH;

    match style & UI_FORMATMASK {
        UI_CENTER => x -= width / 2,
        UI_RIGHT => x -= width,
        _ => {}
    }

    if style & UI_DROPSHADOW != 0 {
        let drawcolor = [0.0, 0.0, 0.0, color[3]];
        ui_draw_banner_string2(render, uis, x + 2, y + 2, text, drawcolor);
    }

    ui_draw_banner_string2(render, uis, x, y, text, color);
}

/// `UI_ProportionalStringWidth` from `ui_atoms.c`.
pub fn ui_proportional_string_width(text: &[u8]) -> i32 {
    let mut width = 0;
    for &raw in c_str(text) {
        let ch = raw & 127;
        let char_width = PROP_MAP[usize::from(ch)][2];
        if char_width != -1 {
            width += char_width;
            width += PROP_GAP_WIDTH;
        }
    }

    width -= PROP_GAP_WIDTH;
    width
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the C UI_DrawProportionalString2 arguments"
)]
fn ui_draw_proportional_string2(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    y: i32,
    text: &[u8],
    color: Vec4,
    size_scale: f32,
    charset: i32,
) {
    render.r_set_color(Some(color));

    let mut ax = int_to_f32(x) * uis.xscale + uis.bias;
    let ay = int_to_f32(y) * uis.yscale;
    let mut aw = 0.0_f32;

    for &raw in c_str(text) {
        let ch = raw & 127;
        let index = usize::from(ch);
        if ch == b' ' {
            aw = int_to_f32(PROP_SPACE_WIDTH) * uis.xscale * size_scale;
        } else if PROP_MAP[index][2] != -1 {
            let entry = &PROP_MAP[index];
            let fcol = int_to_f32(entry[0]) / 256.0;
            let frow = int_to_f32(entry[1]) / 256.0;
            let fwidth = int_to_f32(entry[2]) / 256.0;
            let fheight = int_to_f32(PROP_HEIGHT) / 256.0;
            aw = int_to_f32(entry[2]) * uis.xscale * size_scale;
            let ah = int_to_f32(PROP_HEIGHT) * uis.yscale * size_scale;
            render.r_draw_stretch_pic(
                ax,
                ay,
                aw,
                ah,
                fcol,
                frow,
                fcol + fwidth,
                frow + fheight,
                charset,
            );
        }

        ax += aw + int_to_f32(PROP_GAP_WIDTH) * uis.xscale * size_scale;
    }

    render.r_set_color(None);
}

/// `UI_ProportionalSizeScale` from `ui_atoms.c`.
pub fn ui_proportional_size_scale(style: i32) -> f32 {
    if style & UI_SMALLFONT != 0 {
        return PROP_SMALL_SIZE_SCALE;
    }

    1.0
}

/// `UI_DrawProportionalString` from `ui_atoms.c`.
pub fn ui_draw_proportional_string(
    render: &mut impl UiRender,
    uis: &UiState,
    mut x: i32,
    y: i32,
    text: &[u8],
    style: i32,
    color: Vec4,
) {
    let size_scale = ui_proportional_size_scale(style);

    match style & UI_FORMATMASK {
        UI_CENTER => {
            let width = float_to_i32(int_to_f32(ui_proportional_string_width(text)) * size_scale);
            x -= width / 2;
        }
        UI_RIGHT => {
            let width = float_to_i32(int_to_f32(ui_proportional_string_width(text)) * size_scale);
            x -= width;
        }
        _ => {}
    }

    if style & UI_DROPSHADOW != 0 {
        let drawcolor = [0.0, 0.0, 0.0, color[3]];
        ui_draw_proportional_string2(
            render,
            uis,
            x + 2,
            y + 2,
            text,
            drawcolor,
            size_scale,
            uis.charset_prop,
        );
    }

    if style & UI_INVERSE != 0 {
        let drawcolor = [color[0] * 0.7, color[1] * 0.7, color[2] * 0.7, color[3]];
        ui_draw_proportional_string2(
            render,
            uis,
            x,
            y,
            text,
            drawcolor,
            size_scale,
            uis.charset_prop,
        );
        return;
    }

    if style & UI_PULSE != 0 {
        ui_draw_proportional_string2(render, uis, x, y, text, color, size_scale, uis.charset_prop);

        let glow = [
            color[0],
            color[1],
            color[2],
            0.5 + 0.5 * (int_to_f32(uis.realtime) / PULSE_DIVISOR).sin(),
        ];
        ui_draw_proportional_string2(
            render,
            uis,
            x,
            y,
            text,
            glow,
            size_scale,
            uis.charset_prop_glow,
        );
        return;
    }

    ui_draw_proportional_string2(render, uis, x, y, text, color, size_scale, uis.charset_prop);
}

/// `UI_DrawProportionalString_AutoWrapped` from `ui_atoms.c`.
#[expect(
    clippy::too_many_arguments,
    reason = "public port keeps the C UI_DrawProportionalString_AutoWrapped signature"
)]
pub fn ui_draw_proportional_string_auto_wrapped(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    mut y: i32,
    xmax: i32,
    ystep: i32,
    text: &[u8],
    style: i32,
    color: Vec4,
) {
    if c_str(text).is_empty() {
        return;
    }

    let size_scale = ui_proportional_size_scale(style);

    // Q_strncpyz(buf, str, sizeof(buf)): at most 1023 bytes plus NUL.
    let mut buf = [0_u8; 1025];
    for (copied, &byte) in text.iter().enumerate() {
        if byte == 0 || copied == 1023 {
            break;
        }
        buf[copied] = byte;
    }

    let mut line_start = 0_usize;
    let mut cut = 0_usize;
    let mut scan = 0_usize;

    loop {
        loop {
            scan += 1;
            if buf[scan] == b' ' || buf[scan] == 0 {
                break;
            }
        }
        let saved = buf[scan];
        buf[scan] = 0;
        let width = float_to_i32(
            int_to_f32(ui_proportional_string_width(&buf[line_start..scan])) * size_scale,
        );
        buf[scan] = saved;
        if width > xmax {
            if line_start == cut {
                cut = scan;
            }
            buf[cut] = 0;
            ui_draw_proportional_string(render, uis, x, y, &buf[line_start..cut], style, color);
            y += ystep;
            if saved == 0 {
                cut += 1;
                if buf[cut] != 0 {
                    ui_draw_proportional_string(render, uis, x, y, &buf[cut..], style, color);
                }
                break;
            }
            cut += 1;
            line_start = cut;
            scan = cut;
        } else {
            cut = scan;
            if saved == 0 {
                ui_draw_proportional_string(render, uis, x, y, &buf[line_start..cut], style, color);
                break;
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the C UI_DrawString2 arguments"
)]
fn ui_draw_string2(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    y: i32,
    text: &[u8],
    color: Vec4,
    char_width: i32,
    char_height: i32,
) {
    if y < -char_height {
        return;
    }

    render.r_set_color(Some(color));

    let mut ax = int_to_f32(x) * uis.xscale + uis.bias;
    let ay = int_to_f32(y) * uis.yscale;
    let aw = int_to_f32(char_width) * uis.xscale;
    let ah = int_to_f32(char_height) * uis.yscale;

    let text = c_str(text);
    let mut index = 0_usize;
    while index < text.len() {
        if is_color_string(text, index) {
            let mut tempcolor = COLOR_TABLE[color_index(text[index + 1])];
            tempcolor[3] = color[3];
            render.r_set_color(Some(tempcolor));
            index += 2;
            continue;
        }

        let ch = text[index];
        if ch != b' ' {
            let frow = f32::from(ch >> 4) * 0.0625;
            let fcol = f32::from(ch & 15) * 0.0625;
            render.r_draw_stretch_pic(
                ax,
                ay,
                aw,
                ah,
                fcol,
                frow,
                fcol + 0.0625,
                frow + 0.0625,
                uis.charset,
            );
        }

        ax += aw;
        index += 1;
    }

    render.r_set_color(None);
}

/// `UI_DrawString` from `ui_atoms.c`.
pub fn ui_draw_string(
    render: &mut impl UiRender,
    uis: &UiState,
    mut x: i32,
    y: i32,
    text: &[u8],
    style: i32,
    color: Vec4,
) {
    if style & UI_BLINK != 0 && (uis.realtime / BLINK_DIVISOR) & 1 != 0 {
        return;
    }

    let (char_width, char_height) = if style & UI_SMALLFONT != 0 {
        (SMALLCHAR_WIDTH, SMALLCHAR_HEIGHT)
    } else if style & UI_GIANTFONT != 0 {
        (GIANTCHAR_WIDTH, GIANTCHAR_HEIGHT)
    } else {
        (BIGCHAR_WIDTH, BIGCHAR_HEIGHT)
    };

    let drawcolor = if style & UI_PULSE != 0 {
        let lowlight = [
            0.8 * color[0],
            0.8 * color[1],
            0.8 * color[2],
            0.8 * color[3],
        ];
        let mut newcolor = [0.0; 4];
        let phase = 0.5 + 0.5 * (int_to_f32(uis.realtime) / PULSE_DIVISOR).sin();
        ui_lerp_color(&color, &lowlight, &mut newcolor, phase);
        newcolor
    } else {
        color
    };

    match style & UI_FORMATMASK {
        UI_CENTER => {
            let len = i32::try_from(c_str(text).len()).unwrap_or(i32::MAX);
            x -= len * char_width / 2;
        }
        UI_RIGHT => {
            let len = i32::try_from(c_str(text).len()).unwrap_or(i32::MAX);
            x -= len * char_width;
        }
        _ => {}
    }

    if style & UI_DROPSHADOW != 0 {
        let dropcolor = [0.0, 0.0, 0.0, drawcolor[3]];
        ui_draw_string2(
            render,
            uis,
            x + 2,
            y + 2,
            text,
            dropcolor,
            char_width,
            char_height,
        );
    }

    ui_draw_string2(render, uis, x, y, text, drawcolor, char_width, char_height);
}

/// `UI_DrawChar` from `ui_atoms.c`.
pub fn ui_draw_char(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    y: i32,
    ch: i32,
    style: i32,
    color: Vec4,
) {
    let buff = [u8::try_from(ch & 0xff).unwrap_or(0)];
    ui_draw_string(render, uis, x, y, &buff, style, color);
}
