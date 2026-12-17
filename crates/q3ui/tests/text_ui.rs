use ioq3_q3ui::text::{
    ui_draw_banner_string, ui_draw_char, ui_draw_proportional_string,
    ui_draw_proportional_string_auto_wrapped, ui_draw_string, ui_lerp_color,
    ui_proportional_size_scale, ui_proportional_string_width,
};
use ioq3_q3ui::types::{
    BIGCHAR_HEIGHT, BIGCHAR_WIDTH, GIANTCHAR_HEIGHT, GIANTCHAR_WIDTH, SMALLCHAR_HEIGHT,
    SMALLCHAR_WIDTH, UI_BLINK, UI_CENTER, UI_DROPSHADOW, UI_GIANTFONT, UI_INVERSE, UI_LEFT,
    UI_PULSE, UI_RIGHT, UI_SMALLFONT, UiRender, UiState, Vec4,
};

#[derive(Clone, Copy, Debug)]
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

#[derive(Clone, Copy, Debug)]
enum Call {
    SetColor(Option<Vec4>),
    Pic(PicCall),
}

struct MockRender {
    calls: Vec<Call>,
}

impl MockRender {
    fn new() -> Self {
        Self { calls: Vec::new() }
    }

    fn pics(&self) -> Vec<PicCall> {
        self.calls
            .iter()
            .filter_map(|call| match *call {
                Call::Pic(pic) => Some(pic),
                Call::SetColor(_) => None,
            })
            .collect()
    }

    fn set_colors(&self) -> Vec<Option<Vec4>> {
        self.calls
            .iter()
            .filter_map(|call| match *call {
                Call::SetColor(color) => Some(color),
                Call::Pic(_) => None,
            })
            .collect()
    }
}

impl UiRender for MockRender {
    fn r_set_color(&mut self, color: Option<Vec4>) {
        self.calls.push(Call::SetColor(color));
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
        self.calls.push(Call::Pic(PicCall {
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

fn assert_close(actual: f32, expected: f32, message: &str) {
    assert!(
        (actual - expected).abs() < 1e-5,
        "{message}: expected {expected}, got {actual}"
    );
}

fn assert_opt_color(actual: Option<Vec4>, expected: Vec4, message: &str) {
    assert!(actual.is_some(), "{message}: expected a color, got None");
    if let Some(color) = actual {
        for index in 0..4 {
            assert_close(color[index], expected[index], message);
        }
    }
}

fn state() -> UiState {
    let mut uis = UiState::new();
    uis.charset = 7;
    uis.charset_prop = 8;
    uis.charset_prop_glow = 9;
    uis.charset_prop_b = 10;
    uis
}

#[test]
fn lerp_color_interpolates_and_clamps() {
    let a = [0.0, 0.5, 1.0, 0.0];
    let b = [1.0, 0.5, 1.0, 2.0];
    let mut out = [0.0; 4];
    ui_lerp_color(&a, &b, &mut out, 0.5);
    assert_close(out[0], 0.5, "midpoint red");
    assert_close(out[1], 0.5, "midpoint green");
    assert_close(out[2], 1.0, "midpoint blue");
    assert_close(out[3], 1.0, "midpoint alpha");

    ui_lerp_color(&a, &b, &mut out, 2.0);
    assert_close(out[0], 1.0, "clamped high red");
    assert_close(out[3], 1.0, "clamped high alpha");

    ui_lerp_color(&a, &b, &mut out, -1.0);
    assert_close(out[0], 0.0, "clamped low red");
    assert_close(out[3], 0.0, "clamped low alpha");
}

#[test]
fn proportional_string_width_uses_prop_table_and_masks_bytes() {
    assert_eq!(ui_proportional_string_width(b""), -3, "empty string width");
    assert_eq!(ui_proportional_string_width(b"A"), 18, "single A width");
    assert_eq!(
        ui_proportional_string_width(b"a"),
        18,
        "lowercase aliases A"
    );
    assert_eq!(ui_proportional_string_width(b"AB"), 39, "two glyph widths");
    assert_eq!(
        ui_proportional_string_width(b" A"),
        29,
        "space plus glyph width"
    );
    assert_eq!(
        ui_proportional_string_width(b"\x01"),
        -3,
        "unmapped control"
    );
    assert_eq!(ui_proportional_string_width(b"\x7f"), -3, "DEL is unmapped");
    assert_eq!(
        ui_proportional_string_width(&[0xc1]),
        18,
        "high bit masked to A"
    );
    assert_eq!(ui_proportional_string_width(b"AB\0C"), 39, "stops at NUL");
}

#[test]
fn proportional_size_scale_checks_small_font_flag() {
    assert_close(ui_proportional_size_scale(UI_LEFT), 1.0, "default scale");
    assert_close(
        ui_proportional_size_scale(UI_SMALLFONT),
        0.75,
        "small scale",
    );
    assert_close(
        ui_proportional_size_scale(UI_SMALLFONT | UI_DROPSHADOW),
        0.75,
        "small scale with extra flags",
    );
}

#[test]
fn banner_string_draws_scaled_glyphs() {
    let mut uis = state();
    uis.xscale = 2.0;
    uis.yscale = 3.0;
    uis.bias = 5.0;
    let color = [1.0, 0.5, 0.25, 0.75];
    let mut render = MockRender::new();

    ui_draw_banner_string(&mut render, &uis, 10, 20, b"A ", UI_LEFT, color);

    let pics = render.pics();
    assert_eq!(pics.len(), 1, "one glyph drawn");
    let pic = pics[0];
    assert_close(pic.x, 25.0, "banner x");
    assert_close(pic.y, 60.0, "banner y");
    assert_close(pic.w, 66.0, "banner width");
    assert_close(pic.h, 108.0, "banner height");
    assert_close(pic.s0, 11.0 / 256.0, "banner s0");
    assert_close(pic.t0, 12.0 / 256.0, "banner t0");
    assert_close(pic.s1, 44.0 / 256.0, "banner s1");
    assert_close(pic.t1, 48.0 / 256.0, "banner t1");
    assert_eq!(pic.shader, 10, "banner charset");

    let colors = render.set_colors();
    assert_eq!(colors.len(), 2, "set color and reset");
    assert_opt_color(colors[0], color, "banner color");
    assert!(colors[1].is_none(), "banner resets color");
}

#[test]
fn banner_string_aligns_and_dropshadow() {
    let uis = state();
    let color = [0.2, 0.4, 0.6, 0.5];
    let mut render = MockRender::new();

    // "AA" = 33 + 4 + 33 = 70 wide (last gap not counted).
    ui_draw_banner_string(
        &mut render,
        &uis,
        100,
        20,
        b"AA",
        UI_CENTER | UI_DROPSHADOW,
        color,
    );

    let pics = render.pics();
    assert_eq!(pics.len(), 4, "two shadow and two normal glyphs");
    // Center: x = 100 - 70 / 2 = 65. Shadow is drawn at (67, 22).
    assert_close(pics[0].x, 67.0, "shadow first glyph x");
    assert_close(pics[0].y, 22.0, "shadow y");
    assert_close(pics[1].x, 67.0 + 37.0, "shadow second glyph x");
    assert_close(pics[2].x, 65.0, "normal first glyph x");
    assert_close(pics[2].y, 20.0, "normal y");
    assert_close(pics[3].x, 65.0 + 37.0, "normal second glyph x");

    let colors = render.set_colors();
    assert_eq!(colors.len(), 4, "two color scopes");
    assert_opt_color(colors[0], [0.0, 0.0, 0.0, 0.5], "shadow color");
    assert!(colors[1].is_none(), "shadow reset");
    assert_opt_color(colors[2], color, "banner normal color");
    assert!(colors[3].is_none(), "banner reset");

    let mut right = MockRender::new();
    ui_draw_banner_string(&mut right, &uis, 100, 0, b"AA", UI_RIGHT, color);
    assert_close(right.pics()[0].x, 30.0, "right aligned banner");
}

#[test]
fn banner_string_ignores_non_uppercase_in_draw() {
    let uis = state();
    let mut render = MockRender::new();
    ui_draw_banner_string(&mut render, &uis, 0, 0, b"ab!", UI_LEFT, [1.0; 4]);
    assert!(
        render.pics().is_empty(),
        "lowercase and punctuation are skipped"
    );
    assert_eq!(render.set_colors().len(), 2, "still scopes color");
}

#[test]
fn proportional_string_alignment_scale_and_glyph_rects() {
    let uis = state();
    let color = [1.0, 1.0, 1.0, 1.0];
    let mut render = MockRender::new();

    // "AB" width 39, small scale 0.75 => 29.25 -> 29. Center: 100 - 29/2 = 86.
    ui_draw_proportional_string(
        &mut render,
        &uis,
        100,
        10,
        b"AB",
        UI_CENTER | UI_SMALLFONT,
        color,
    );

    let pics = render.pics();
    assert_eq!(pics.len(), 2, "two proportional glyphs");
    assert_close(pics[0].x, 86.0, "first glyph x");
    assert_close(pics[0].y, 10.0, "first glyph y");
    assert_close(pics[0].w, 13.5, "first glyph width");
    assert_close(pics[0].h, 20.25, "first glyph height");
    assert_close(pics[1].x, 86.0 + 13.5 + 2.25, "second glyph x");
    assert_close(pics[1].w, 13.5, "second glyph width");
    assert_eq!(pics[0].shader, 8, "uses prop charset");

    let mut right = MockRender::new();
    ui_draw_proportional_string(&mut right, &uis, 100, 0, b"AB", UI_RIGHT, color);
    // width 39 => x = 61.
    assert_close(right.pics()[0].x, 61.0, "right aligned proportional string");
    assert_close(right.pics()[0].w, 18.0, "normal scale width");
    assert_close(right.pics()[0].h, 27.0, "normal scale height");
}

#[test]
fn proportional_string_dropshadow_inverse_and_pulse() {
    let mut uis = state();
    let color = [1.0, 0.5, 0.25, 0.8];
    let mut render = MockRender::new();

    ui_draw_proportional_string(
        &mut render,
        &uis,
        20,
        30,
        b"A",
        UI_DROPSHADOW | UI_INVERSE,
        color,
    );
    let pics = render.pics();
    assert_eq!(pics.len(), 2, "shadow plus inverse glyph");
    assert_close(pics[0].x, 22.0, "shadow x");
    assert_close(pics[0].y, 32.0, "shadow y");
    assert_close(pics[1].x, 20.0, "inverse x");
    assert_close(pics[1].y, 30.0, "inverse y");

    let colors = render.set_colors();
    assert_eq!(colors.len(), 4, "shadow and inverse scopes");
    assert_opt_color(colors[0], [0.0, 0.0, 0.0, 0.8], "shadow color");
    assert!(colors[1].is_none(), "shadow reset");
    let inverse = colors[2];
    assert_opt_color(inverse, [0.7, 0.35, 0.175, 0.8], "inverse color");
    assert!(colors[3].is_none(), "inverse reset");

    uis.realtime = 0;
    let mut pulse = MockRender::new();
    ui_draw_proportional_string(&mut pulse, &uis, 5, 6, b"A", UI_PULSE, color);
    let glow_pics = pulse.pics();
    assert_eq!(glow_pics.len(), 2, "base and glow pass");
    assert_eq!(glow_pics[0].shader, 8, "base uses prop charset");
    assert_eq!(glow_pics[1].shader, 9, "glow uses prop glow charset");
    assert_close(glow_pics[1].x, glow_pics[0].x, "glow aligned with base");
    let pulse_colors = pulse.set_colors();
    assert_eq!(pulse_colors.len(), 4, "two pulse scopes");
    assert_opt_color(pulse_colors[0], color, "pulse base color");
    assert_opt_color(pulse_colors[2], [1.0, 0.5, 0.25, 0.5], "pulse glow color");
}

#[test]
fn proportional_string_preserves_aw_for_unmapped_chars() {
    let uis = state();
    let mut render = MockRender::new();
    // Space sets aw = 8; the following unmapped DEL keeps aw at 8 for its advance.
    ui_draw_proportional_string(&mut render, &uis, 0, 0, b" \x7fA", UI_LEFT, [1.0; 4]);
    let pics = render.pics();
    assert_eq!(pics.len(), 1, "only A is drawn");
    assert_close(
        pics[0].x,
        8.0 + 3.0 + 8.0 + 3.0,
        "unmapped char kept prior aw",
    );
}

#[test]
fn fixed_string_alignment_color_codes_and_scaling() {
    let mut uis = state();
    uis.xscale = 2.0;
    uis.yscale = 2.0;
    uis.bias = 1.0;
    let color = [0.2, 0.3, 0.4, 0.5];
    let mut render = MockRender::new();

    // "^1A B" has strlen 5, so center offset is 5 * 16 / 2 = 40; x = 60.
    ui_draw_string(&mut render, &uis, 100, 10, b"^1A B", UI_CENTER, color);

    let pics = render.pics();
    assert_eq!(pics.len(), 2, "color code and space do not draw glyphs");
    assert_close(pics[0].x, 60.0 * 2.0 + 1.0, "first glyph scaled x");
    assert_close(pics[0].y, 20.0, "first glyph scaled y");
    assert_close(pics[0].w, 32.0, "glyph scaled width");
    assert_close(pics[0].h, 32.0, "glyph scaled height");
    assert_close(pics[0].s0, 1.0 / 16.0, "A s0");
    assert_close(pics[0].t0, 4.0 / 16.0, "A t0");
    assert_close(pics[0].s1, 2.0 / 16.0, "A s1");
    assert_close(pics[0].t1, 5.0 / 16.0, "A t1");
    assert_eq!(pics[0].shader, 7, "uses fixed charset");
    // 'A' advances 32, space advances 32, so 'B' is at 121 + 64.
    assert_close(pics[1].x, 121.0 + 64.0, "B after color code and space");
    assert_close(pics[1].s0, 2.0 / 16.0, "B s0");

    let colors = render.set_colors();
    assert_eq!(colors.len(), 3, "initial, color code, reset");
    assert_opt_color(colors[0], color, "initial color");
    assert_opt_color(
        colors[1],
        [1.0, 0.0, 0.0, 0.5],
        "color code palette with alpha",
    );
    assert!(colors[2].is_none(), "color reset");

    let mut right = MockRender::new();
    ui_draw_string(&mut right, &state(), 100, 0, b"ABC", UI_RIGHT, color);
    // len 3 * 16 = 48, so x = 52.
    assert_close(right.pics()[0].x, 52.0, "right aligned fixed string");

    let mut unknown_code = MockRender::new();
    ui_draw_string(&mut unknown_code, &state(), 0, 0, b"^/", UI_LEFT, color);
    assert_eq!(
        unknown_code.pics().len(),
        2,
        "non-alnum after caret is drawn"
    );
    assert_eq!(
        unknown_code.set_colors().len(),
        2,
        "no palette switch for ^/"
    );
}

#[test]
fn fixed_string_font_sizes_offscreen_and_char() {
    let uis = state();
    let color = [1.0; 4];

    let mut small = MockRender::new();
    ui_draw_string(&mut small, &uis, 0, 0, b"A", UI_SMALLFONT, color);
    assert_close(small.pics()[0].w, 8.0, "small char width");
    assert_close(small.pics()[0].h, 16.0, "small char height");
    assert_eq!(SMALLCHAR_WIDTH, 8, "small width const");

    let mut giant = MockRender::new();
    ui_draw_string(&mut giant, &uis, 0, 0, b"A", UI_GIANTFONT, color);
    assert_close(giant.pics()[0].w, 32.0, "giant char width");
    assert_close(giant.pics()[0].h, 48.0, "giant char height");
    assert_eq!(GIANTCHAR_WIDTH, 32, "giant width const");
    assert_eq!(GIANTCHAR_HEIGHT, 48, "giant height const");

    let mut big = MockRender::new();
    ui_draw_string(&mut big, &uis, 0, 0, b"A", UI_LEFT, color);
    assert_close(big.pics()[0].w, 16.0, "big char width");
    assert_close(big.pics()[0].h, 16.0, "big char height");
    assert_eq!(BIGCHAR_WIDTH, 16, "big width const");
    assert_eq!(BIGCHAR_HEIGHT, 16, "big height const");

    // y < -charh is culled before any color call.
    let mut offscreen = MockRender::new();
    ui_draw_string(&mut offscreen, &uis, 0, -17, b"A", UI_LEFT, color);
    assert!(offscreen.calls.is_empty(), "offscreen string is culled");
    ui_draw_string(&mut offscreen, &uis, 0, -16, b"A", UI_LEFT, color);
    assert_eq!(offscreen.pics().len(), 1, "boundary y = -charh is drawn");

    let mut ch = MockRender::new();
    ui_draw_char(&mut ch, &uis, 4, 5, i32::from(b'A'), UI_LEFT, color);
    assert_eq!(ch.pics().len(), 1, "draw char draws one glyph");
    assert_close(ch.pics()[0].x, 4.0, "char x");
    assert_close(ch.pics()[0].y, 5.0, "char y");

    let mut masked_ch = MockRender::new();
    ui_draw_char(&mut masked_ch, &uis, 0, 0, 0x141, UI_LEFT, color);
    assert_close(masked_ch.pics()[0].s0, 1.0 / 16.0, "char masks to low byte");
    assert_eq!(SMALLCHAR_HEIGHT, 16, "small height const");
}

#[test]
fn fixed_string_blink_and_pulse() {
    let mut uis = state();
    let color = [1.0, 0.0, 0.0, 1.0];

    uis.realtime = 0;
    let mut visible = MockRender::new();
    ui_draw_string(&mut visible, &uis, 0, 0, b"A", UI_BLINK, color);
    assert_eq!(visible.pics().len(), 1, "blink visible at time 0");

    uis.realtime = 200;
    let mut hidden = MockRender::new();
    ui_draw_string(&mut hidden, &uis, 0, 0, b"A", UI_BLINK, color);
    assert!(hidden.calls.is_empty(), "blink hidden between 200 and 399");

    uis.realtime = 400;
    let mut visible_again = MockRender::new();
    ui_draw_string(&mut visible_again, &uis, 0, 0, b"A", UI_BLINK, color);
    assert_eq!(visible_again.pics().len(), 1, "blink visible again at 400");

    uis.realtime = 0;
    let mut pulse = MockRender::new();
    ui_draw_string(&mut pulse, &uis, 0, 0, b"A", UI_PULSE, color);
    let colors = pulse.set_colors();
    assert_eq!(colors.len(), 2, "pulse string sets color and resets");
    assert_opt_color(colors[0], [0.9, 0.0, 0.0, 0.9], "midpoint pulse color");
    assert_eq!(pulse.pics().len(), 1, "pulse string still draws one glyph");

    uis.realtime = 75;
    let mut pulse_peak = MockRender::new();
    ui_draw_string(&mut pulse_peak, &uis, 0, 0, b"A", UI_PULSE, color);
    let peak_colors = pulse_peak.set_colors();
    let phase = 0.5_f32 + 0.5_f32 * 1.0_f32.sin();
    assert_opt_color(
        peak_colors[0],
        [
            1.0 + phase * (0.8 - 1.0),
            0.0,
            0.0,
            1.0 + phase * (0.8 - 1.0),
        ],
        "pulse peak formula",
    );
}

#[test]
fn auto_wrapped_string_wraps_words_at_ystep() {
    let uis = state();
    let color = [1.0; 4];
    let mut render = MockRender::new();

    ui_draw_proportional_string_auto_wrapped(
        &mut render,
        &uis,
        10,
        20,
        70,
        30,
        b"AAA BBB CCC",
        UI_LEFT,
        color,
    );

    let pics = render.pics();
    assert_eq!(pics.len(), 9, "three words of three glyphs");
    // "AAA" fits at y=20; "BBB" and "CCC" each overflow and split.
    assert_close(pics[0].y, 20.0, "first line y");
    assert_close(pics[0].x, 10.0, "first line x");
    assert_close(pics[3].y, 50.0, "second line y");
    assert_close(pics[3].x, 10.0, "second line x");
    assert_close(pics[6].y, 80.0, "third line y");
    assert_close(pics[6].x, 10.0, "third line resets x");
}

#[test]
fn auto_wrapped_string_handles_single_long_word_and_last_overflow() {
    let uis = state();
    let color = [1.0; 4];

    let mut single = MockRender::new();
    ui_draw_proportional_string_auto_wrapped(
        &mut single,
        &uis,
        0,
        0,
        50,
        20,
        b"AAAAA",
        UI_LEFT,
        color,
    );
    assert_eq!(
        single.pics().len(),
        5,
        "long single word drawn once despite overflow"
    );
    let mut expected_x = 0.0_f32;
    for pic in single.pics() {
        assert_close(pic.y, 0.0, "single long word stays on first line");
        assert_close(pic.x, expected_x, "single long word x");
        expected_x += 21.0;
    }

    let mut last = MockRender::new();
    ui_draw_proportional_string_auto_wrapped(
        &mut last,
        &uis,
        0,
        0,
        70,
        20,
        b"AAA BBBBBB",
        UI_LEFT,
        color,
    );
    let last_pics = last.pics();
    assert_eq!(last_pics.len(), 9, "AAA and BBBBBB both drawn");
    assert_close(last_pics[0].y, 0.0, "first line y");
    assert_close(last_pics[2].y, 0.0, "first line third glyph");
    assert_close(last_pics[3].y, 20.0, "overflowing last word on next line");

    let mut empty = MockRender::new();
    ui_draw_proportional_string_auto_wrapped(&mut empty, &uis, 0, 0, 70, 20, b"", UI_LEFT, color);
    assert!(
        empty.calls.is_empty(),
        "empty auto-wrap returns immediately"
    );
    let mut nul = MockRender::new();
    ui_draw_proportional_string_auto_wrapped(
        &mut nul, &uis, 0, 0, 70, 20, b"\0abc", UI_LEFT, color,
    );
    assert!(
        nul.calls.is_empty(),
        "leading NUL auto-wrap returns immediately"
    );
}
