//! Integration tests for `ioq3_cgame::cg_draw` (2D draw tools, HUD, and scoreboard).

use std::collections::HashMap;

use ioq3_cgame::cg_draw::{
    ATTACKER_HEAD_TIME, AspectMode, BIGCHAR_HEIGHT, BIGCHAR_WIDTH, CHAR_HEIGHT, CHAR_WIDTH,
    CgHudMedia, ColorMode, CrosshairColorMode, DAMAGE_TIME, DEFAULT_CENTER_PRINT_TIME,
    DrawStringStyle, FADE_TIME, GLYPH_CELL_UV, GameType, HudDrawConfig, HudDrawStats, HudToggle,
    ICON_SIZE, ITEM_BLOB_TIME, NUM_CROSSHAIRS, PICKUP_DISPLAY_TIME, PlayerHudData, Q3_COLORS,
    RankTie, Rect, SB_MAXCLIENTS_INTER, SCORE_NOT_PRESENT, STAT_MINUS, ScoreEntry, ScoreboardData,
    ScreenScale, Team, TextShadow, WEAPON_SELECT_TIME, color_for_health, color_index, draw_2d,
    draw_center_string, draw_char, draw_crosshair, draw_field, draw_pic, draw_pickup_item,
    draw_rect, draw_scoreboard, draw_sides, draw_status_bar, draw_string_ext, draw_strlen,
    draw_top_bottom, draw_upper_right, draw_weapon_select, fade_color, fill_rect, place_string,
    sort_scores, team_color,
};
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity,
    RefExport, StereoFrame,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct PicCall {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s1: f32,
    t1: f32,
    s2: f32,
    t2: f32,
    shader: QHandle,
    color: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RenderEvent {
    SetColor(Option<[f32; 4]>),
    DrawPic(PicCall),
}

#[derive(Debug, Default)]
struct MockRefExport {
    next_handle: i32,
    shaders: HashMap<String, QHandle>,
    registered_order: Vec<(String, QHandle)>,
    active_color: Option<[f32; 4]>,
    events: Vec<RenderEvent>,
}

impl MockRefExport {
    fn new() -> Self {
        Self {
            next_handle: 1,
            ..Self::default()
        }
    }

    fn alloc_shader(&mut self, name: &str) -> QHandle {
        if let Some(&existing) = self.shaders.get(name) {
            return existing;
        }
        let handle = QHandle::new(self.next_handle);
        self.next_handle += 1;
        self.shaders.insert(name.to_owned(), handle);
        self.registered_order.push((name.to_owned(), handle));
        handle
    }

    fn clear_events(&mut self) {
        self.events.clear();
        self.active_color = None;
    }

    fn pic_calls(&self) -> Vec<PicCall> {
        self.events
            .iter()
            .filter_map(|event| match *event {
                RenderEvent::DrawPic(call) => Some(call),
                RenderEvent::SetColor(_) => None,
            })
            .collect()
    }

    fn color_calls(&self) -> Vec<Option<[f32; 4]>> {
        self.events
            .iter()
            .filter_map(|event| match *event {
                RenderEvent::SetColor(color) => Some(color),
                RenderEvent::DrawPic(_) => None,
            })
            .collect()
    }

    /// Reconstructs non-shadow characters drawn using `charset` in emission order.
    fn decode_foreground_chars(&self, charset: QHandle) -> String {
        let mut out = String::new();
        for call in self.pic_calls() {
            if call.shader != charset {
                continue;
            }
            // Skip pure black drop-shadow glyphs.
            if let Some(c) = call.color
                && c[0] < 1e-6
                && c[1] < 1e-6
                && c[2] < 1e-6
            {
                continue;
            }
            if let Some(ch) = decode_uv_char(call.s1, call.t1) {
                out.push(ch);
            }
        }
        out
    }
}

fn decode_uv_char(s1: f32, t1: f32) -> Option<char> {
    let col = usize_from_cell(s1 / GLYPH_CELL_UV)?;
    let row = usize_from_cell(t1 / GLYPH_CELL_UV)?;
    if col >= 16 || row >= 16 {
        return None;
    }
    let byte = u8::try_from((row << 4) | col).ok()?;
    Some(char::from(byte))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test helper converts clamped 0..16 glyph atlas index back to usize"
)]
fn usize_from_cell(cell: f32) -> Option<usize> {
    if !cell.is_finite() || !(-0.1..=16.1).contains(&cell) {
        return None;
    }
    Some(cell.round() as usize)
}

impl RefExport for MockRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }

    fn register_model(&mut self, name: &str) -> QHandle {
        self.alloc_shader(name)
    }

    fn register_skin(&mut self, name: &str) -> QHandle {
        self.alloc_shader(name)
    }

    fn register_shader(&mut self, name: &str) -> QHandle {
        self.alloc_shader(name)
    }

    fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
        self.alloc_shader(name)
    }

    fn load_world(&mut self, _name: &str) {}

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {}

    fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}

    fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }

    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn render_scene(&mut self, _refdef: &RefDef) {}

    fn set_color(&mut self, rgba: Option<[f32; 4]>) {
        self.active_color = rgba;
        self.events.push(RenderEvent::SetColor(rgba));
    }

    fn draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s1: f32,
        t1: f32,
        s2: f32,
        t2: f32,
        shader: QHandle,
    ) {
        self.events.push(RenderEvent::DrawPic(PicCall {
            x,
            y,
            w,
            h,
            s1,
            t1,
            s2,
            t2,
            shader,
            color: self.active_color,
        }));
    }

    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }

    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        (Vec::new(), Vec::new())
    }

    fn lerp_tag(
        &self,
        _model: QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<Orientation> {
        None
    }

    fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }

    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

fn assert_f32_near(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "{label}: expected {expected}, got {actual}"
    );
}

fn assert_rgba_near(actual: [f32; 4], expected: [f32; 4], label: &str) {
    for (idx, (a, e)) in actual.into_iter().zip(expected).enumerate() {
        assert!(
            (a - e).abs() < 1e-4,
            "{label} channel[{idx}]: expected {e}, got {a} (full={actual:?})"
        );
    }
}

fn setup_renderer_and_media() -> (MockRefExport, CgHudMedia) {
    let mut renderer = MockRefExport::new();
    let media = CgHudMedia::register(&mut renderer);
    renderer.clear_events();
    (renderer, media)
}

#[test]
fn adjust_from_640_at_640x480_is_identity_for_both_modes() {
    for mode in [AspectMode::Stretch, AspectMode::PreserveAspect] {
        let scale = ScreenScale::new(640.0, 480.0, mode);
        assert_f32_near(scale.x_scale, 1.0, "640x480 x_scale");
        assert_f32_near(scale.y_scale, 1.0, "640x480 y_scale");
        assert_f32_near(scale.x_bias, 0.0, "640x480 x_bias");

        let (x, y, w, h) = scale.adjust_from_640(120.0, 80.0, 200.0, 48.0);
        assert_f32_near(x, 120.0, "identity x");
        assert_f32_near(y, 80.0, "identity y");
        assert_f32_near(w, 200.0, "identity w");
        assert_f32_near(h, 48.0, "identity h");
    }
}

#[test]
fn adjust_from_640_at_1280x720_stretch_and_aspect_preserving() {
    let stretch = ScreenScale::new(1280.0, 720.0, AspectMode::Stretch);
    assert_f32_near(stretch.x_scale, 2.0, "1280x720 stretch x_scale");
    assert_f32_near(stretch.y_scale, 1.5, "1280x720 stretch y_scale");
    assert_f32_near(stretch.x_bias, 0.0, "1280x720 stretch x_bias");

    let (sx, sy, sw, sh) = stretch.adjust_from_640(10.0, 20.0, 100.0, 40.0);
    assert_f32_near(sx, 20.0, "stretch x");
    assert_f32_near(sy, 30.0, "stretch y");
    assert_f32_near(sw, 200.0, "stretch w");
    assert_f32_near(sh, 60.0, "stretch h");

    let aspect = ScreenScale::new(1280.0, 720.0, AspectMode::PreserveAspect);
    assert_f32_near(aspect.x_scale, 1.5, "1280x720 aspect x_scale");
    assert_f32_near(aspect.y_scale, 1.5, "1280x720 aspect y_scale");
    assert_f32_near(aspect.x_bias, 160.0, "1280x720 aspect x_bias");

    let (ax, ay, aw, ah) = aspect.adjust_from_640(0.0, 0.0, 640.0, 480.0);
    assert_f32_near(ax, 160.0, "aspect full canvas left edge");
    assert_f32_near(ay, 0.0, "aspect full canvas top edge");
    assert_f32_near(aw, 960.0, "aspect full canvas width");
    assert_f32_near(ah, 720.0, "aspect full canvas height");

    let (cx, cy, cw, ch) = aspect.adjust_from_640(320.0, 240.0, 24.0, 24.0);
    assert_f32_near(cx, 640.0, "aspect center x");
    assert_f32_near(cy, 360.0, "aspect center y");
    assert_f32_near(cw, 36.0, "aspect square w");
    assert_f32_near(ch, 36.0, "aspect square h");
}

#[test]
fn q3_color_table_and_color_index_match_reference() {
    assert_rgba_near(Q3_COLORS[0], [0.0, 0.0, 0.0, 1.0], "^0 black");
    assert_rgba_near(Q3_COLORS[1], [1.0, 0.0, 0.0, 1.0], "^1 red");
    assert_rgba_near(Q3_COLORS[2], [0.0, 1.0, 0.0, 1.0], "^2 green");
    assert_rgba_near(Q3_COLORS[3], [1.0, 1.0, 0.0, 1.0], "^3 yellow");
    assert_rgba_near(Q3_COLORS[4], [0.0, 0.0, 1.0, 1.0], "^4 blue");
    assert_rgba_near(Q3_COLORS[5], [0.0, 1.0, 1.0, 1.0], "^5 cyan");
    assert_rgba_near(Q3_COLORS[6], [1.0, 0.0, 1.0, 1.0], "^6 magenta");
    assert_rgba_near(Q3_COLORS[7], [1.0, 1.0, 1.0, 1.0], "^7 white");

    assert_eq!(color_index(b'0'), 0, "'0' maps to 0");
    assert_eq!(color_index(b'7'), 7, "'7' maps to 7");
    assert_eq!(color_index(b'8'), 0, "'8' wraps mod 8 to 0");
    assert_eq!(color_index(b'9'), 1, "'9' wraps mod 8 to 1");
}

#[test]
fn color_for_health_thresholds_dead_red_orange_yellow_white_and_armor() {
    // Dead (health <= 0) always returns black regardless of armor.
    assert_rgba_near(color_for_health(0, 0), [0.0, 0.0, 0.0, 1.0], "dead 0/0");
    assert_rgba_near(
        color_for_health(-25, 100),
        [0.0, 0.0, 0.0, 1.0],
        "dead negative health with armor",
    );

    // Red: total < 30.
    assert_rgba_near(color_for_health(1, 0), [1.0, 0.0, 0.0, 1.0], "critical 1hp");
    assert_rgba_near(color_for_health(29, 0), [1.0, 0.0, 0.0, 1.0], "red 29hp");

    // Orange: 30..=60 interpolates green from 0.0 to 1.0.
    assert_rgba_near(
        color_for_health(30, 0),
        [1.0, 0.0, 0.0, 1.0],
        "orange start 30hp",
    );
    assert_rgba_near(
        color_for_health(45, 0),
        [1.0, 0.5, 0.0, 1.0],
        "mid orange 45hp",
    );

    // Yellow: 61..=66 has green = 1.0, blue = 0.0.
    assert_rgba_near(color_for_health(61, 0), [1.0, 1.0, 0.0, 1.0], "yellow 61hp");
    assert_rgba_near(color_for_health(66, 0), [1.0, 1.0, 0.0, 1.0], "yellow 66hp");

    // Yellow-to-white transition: 67..99 interpolates blue = (h - 66) / 33.
    assert_rgba_near(
        color_for_health(82, 0),
        [1.0, 1.0, 16.0 / 33.0, 1.0],
        "transition 82hp",
    );

    // White: >= 100.
    assert_rgba_near(
        color_for_health(100, 0),
        [1.0, 1.0, 1.0, 1.0],
        "white 100hp",
    );
    assert_rgba_near(
        color_for_health(200, 0),
        [1.0, 1.0, 1.0, 1.0],
        "white 200hp",
    );

    // Armor contribution capped by ARMOR_PROTECTION / (1 - ARMOR_PROTECTION) = 0.66 / 0.34.
    // health=50 => max_armor = trunc(50 * 0.66 / 0.34) = 97 => effective = 147 => white.
    assert_rgba_near(
        color_for_health(50, 100),
        [1.0, 1.0, 1.0, 1.0],
        "50hp + 100ap reaches white",
    );
    // health=20 => max_armor = trunc(20 * 0.66 / 0.34) = 38 => effective = 58 (green = 28/30, blue = 0).
    assert_rgba_near(
        color_for_health(20, 200),
        [1.0, 28.0 / 30.0, 0.0, 1.0],
        "20hp + 200ap capped by armor protection",
    );
}

#[test]
fn fade_color_boundaries_and_ramp() {
    assert_eq!(
        fade_color(0, 3000, 1000),
        None,
        "start_msec == 0 is inactive"
    );
    assert_eq!(
        fade_color(1000, 0, 1000),
        None,
        "total_msec == 0 is inactive"
    );
    assert_eq!(
        fade_color(1000, -100, 1000),
        None,
        "negative total_msec is inactive"
    );
    assert_eq!(
        fade_color(2000, 3000, 1500),
        None,
        "now_ms before start_msec returns None"
    );

    let Some(full_start) = fade_color(1000, 3000, 1000) else {
        panic!("expected Some at elapsed=0");
    };
    assert_rgba_near(full_start, [1.0, 1.0, 1.0, 1.0], "full alpha at start");

    let Some(just_before_fade) = fade_color(1000, 3000, 3800) else {
        panic!("expected Some at remaining == FADE_TIME");
    };
    assert_rgba_near(
        just_before_fade,
        [1.0, 1.0, 1.0, 1.0],
        "full alpha at remaining == FADE_TIME",
    );

    let Some(half_fade) = fade_color(1000, 3000, 4000 - FADE_TIME / 2) else {
        panic!("expected Some at midpoint of fade ramp");
    };
    assert_rgba_near(half_fade, [1.0, 1.0, 1.0, 0.5], "half alpha mid-ramp");

    let Some(last_ms) = fade_color(1000, 3000, 3999) else {
        panic!("expected Some at 1ms remaining");
    };
    assert_rgba_near(last_ms, [1.0, 1.0, 1.0, 1.0 / 200.0], "1ms remaining alpha");

    assert_eq!(
        fade_color(1000, 3000, 4000),
        None,
        "expired exactly at total_msec"
    );
    assert_eq!(
        fade_color(1000, 3000, 5000),
        None,
        "expired after total_msec"
    );
}

#[test]
fn team_color_and_place_string_match_q3() {
    assert_rgba_near(
        team_color(Team::Red),
        [1.0, 0.2, 0.2, 1.0],
        "red team color",
    );
    assert_rgba_near(
        team_color(Team::Blue),
        [0.2, 0.2, 1.0, 1.0],
        "blue team color",
    );
    assert_rgba_near(
        team_color(Team::Spectator),
        [0.7, 0.7, 0.7, 1.0],
        "spectator color",
    );
    assert_rgba_near(
        team_color(Team::Free),
        [1.0, 1.0, 1.0, 1.0],
        "free team color",
    );

    assert_eq!(place_string(1, RankTie::Untied), "^41st^7", "1st place");
    assert_eq!(
        place_string(2, RankTie::Tied),
        "Tied for ^12nd^7",
        "tied 2nd"
    );
    assert_eq!(place_string(3, RankTie::Untied), "^33rd^7", "3rd place");
    assert_eq!(place_string(11, RankTie::Untied), "11th", "11th exception");
    assert_eq!(place_string(12, RankTie::Untied), "12th", "12th exception");
    assert_eq!(place_string(13, RankTie::Untied), "13th", "13th exception");
    assert_eq!(place_string(21, RankTie::Untied), "21st", "21st suffix");
    assert_eq!(place_string(22, RankTie::Untied), "22nd", "22nd suffix");
    assert_eq!(place_string(23, RankTie::Untied), "23rd", "23rd suffix");
    assert_eq!(place_string(4, RankTie::Untied), "4th", "4th suffix");
}

#[test]
fn geometry_primitives_emit_expected_rects_and_borders() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::stretch(1280.0, 720.0);

    draw_pic(
        &mut renderer,
        &scale,
        Rect::new(10.0, 20.0, 32.0, 48.0),
        media.select_shader,
    );
    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 1, "draw_pic emits 1 pic");
    assert_f32_near(pics[0].x, 20.0, "draw_pic x");
    assert_f32_near(pics[0].y, 30.0, "draw_pic y");
    assert_f32_near(pics[0].w, 64.0, "draw_pic w");
    assert_f32_near(pics[0].h, 72.0, "draw_pic h");
    assert_f32_near(pics[0].s1, 0.0, "draw_pic s1");
    assert_f32_near(pics[0].t1, 0.0, "draw_pic t1");
    assert_f32_near(pics[0].s2, 1.0, "draw_pic s2");
    assert_f32_near(pics[0].t2, 1.0, "draw_pic t2");
    assert_eq!(pics[0].shader, media.select_shader, "draw_pic shader");

    renderer.clear_events();
    let fill_col = [0.2, 0.4, 0.6, 0.8];
    fill_rect(
        &mut renderer,
        &scale,
        media.white,
        Rect::new(50.0, 100.0, 100.0, 20.0),
        fill_col,
    );
    let fill_pics = renderer.pic_calls();
    assert_eq!(fill_pics.len(), 1, "fill_rect emits 1 pic");
    assert_eq!(
        fill_pics[0].shader, media.white,
        "fill_rect uses white shader"
    );
    assert_f32_near(fill_pics[0].s2, 0.0, "fill_rect solid UV s2");
    assert_eq!(
        renderer.color_calls(),
        vec![Some(fill_col), None],
        "fill_rect sets and resets color"
    );

    renderer.clear_events();
    draw_sides(
        &mut renderer,
        &scale,
        media.white,
        Rect::new(10.0, 20.0, 100.0, 50.0),
        2.0,
    );
    let side_pics = renderer.pic_calls();
    assert_eq!(side_pics.len(), 2, "draw_sides emits left and right strips");
    assert_f32_near(side_pics[0].x, 20.0, "left side x");
    assert_f32_near(side_pics[0].w, 4.0, "left side scaled width");
    assert_f32_near(side_pics[1].x, 20.0 + 200.0 - 4.0, "right side x");

    renderer.clear_events();
    draw_top_bottom(
        &mut renderer,
        &scale,
        media.white,
        Rect::new(10.0, 20.0, 100.0, 50.0),
        2.0,
    );
    let tb_pics = renderer.pic_calls();
    assert_eq!(
        tb_pics.len(),
        2,
        "draw_top_bottom emits top and bottom strips"
    );
    assert_f32_near(tb_pics[0].y, 30.0, "top edge y");
    assert_f32_near(tb_pics[0].h, 3.0, "top edge scaled height");
    assert_f32_near(tb_pics[1].y, 30.0 + 75.0 - 3.0, "bottom edge y");

    renderer.clear_events();
    draw_rect(
        &mut renderer,
        &scale,
        media.white,
        Rect::new(10.0, 20.0, 100.0, 50.0),
        2.0,
        [1.0, 1.0, 0.0, 1.0],
    );
    assert_eq!(
        renderer.pic_calls().len(),
        4,
        "draw_rect emits 4 border quads"
    );
    assert_eq!(
        renderer.color_calls(),
        vec![Some([1.0, 1.0, 0.0, 1.0]), None],
        "draw_rect sets border color and resets to None"
    );
}

#[test]
fn draw_char_computes_16x16_glyph_atlas_uvs_and_skips_spaces() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let skipped = draw_char(
        &mut renderer,
        &scale,
        media.charset,
        Rect::new(0.0, 0.0, 16.0, 16.0),
        b' ',
    );
    assert_eq!(skipped, 0, "space glyph returns 0");
    assert!(
        renderer.pic_calls().is_empty(),
        "space glyph emits no draw_stretch_pic calls"
    );

    // 'A' = 0x41 -> row 4, col 1.
    let drawn = draw_char(
        &mut renderer,
        &scale,
        media.charset,
        Rect::new(16.0, 32.0, 16.0, 16.0),
        b'A',
    );
    assert_eq!(drawn, 1, "'A' glyph returns 1");
    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 1, "'A' emits 1 pic");
    assert_f32_near(pics[0].s1, 1.0 * GLYPH_CELL_UV, "'A' s1");
    assert_f32_near(pics[0].t1, 4.0 * GLYPH_CELL_UV, "'A' t1");
    assert_f32_near(pics[0].s2, 2.0 * GLYPH_CELL_UV, "'A' s2");
    assert_f32_near(pics[0].t2, 5.0 * GLYPH_CELL_UV, "'A' t2");
    assert_eq!(
        pics[0].shader, media.charset,
        "draw_char uses charset shader"
    );
}

#[test]
fn draw_string_ext_parses_color_escapes_shadow_and_uvs() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let text = "^1Red ^2Green";

    assert_eq!(
        draw_strlen(text),
        9,
        "draw_strlen skips ^1 and ^2 color escapes"
    );

    // Without drop shadow: verify exact color switching, positions, and glyph UVs.
    let style = DrawStringStyle {
        color: [1.0, 1.0, 1.0, 0.75],
        color_mode: ColorMode::AllowColorEscapes,
        shadow: TextShadow::None,
        char_width: BIGCHAR_WIDTH,
        char_height: BIGCHAR_HEIGHT,
        max_chars: None,
    };
    let emitted = draw_string_ext(
        &mut renderer,
        &scale,
        media.charset,
        10.0,
        20.0,
        text,
        &style,
    );
    assert_eq!(emitted, 8, "8 non-space glyphs emitted for 'Red Green'");

    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 8, "8 stretch pic calls emitted");
    assert_eq!(
        renderer.decode_foreground_chars(media.charset),
        "RedGreen",
        "decoded glyph UVs match 'RedGreen' (space skipped)"
    );

    // First 3 chars ('R','e','d') are red with alpha 0.75 at x = 10, 26, 42.
    for (idx, pic) in pics[..3].iter().enumerate() {
        let Some(col) = pic.color else {
            panic!("expected color set for Red glyph {idx}");
        };
        assert_rgba_near(col, [1.0, 0.0, 0.0, 0.75], "Red glyph color");
        let expected_x = 10.0 + f32::from(u16::try_from(idx * 16).unwrap_or(0));
        assert_f32_near(pic.x, expected_x, "Red glyph x");
    }

    // Space at slot 3 (x = 58) is skipped; 'G','r','e','e','n' start at x = 74 in green.
    for (idx, pic) in pics[3..].iter().enumerate() {
        let Some(col) = pic.color else {
            panic!("expected color set for Green glyph {idx}");
        };
        assert_rgba_near(col, [0.0, 1.0, 0.0, 0.75], "Green glyph color");
        let expected_x = 10.0 + f32::from(u16::try_from((idx + 4) * 16).unwrap_or(0));
        assert_f32_near(pic.x, expected_x, "Green glyph x");
    }

    assert_eq!(
        renderer.color_calls().last().copied().flatten(),
        None,
        "draw_string_ext resets renderer color to None"
    );

    // With drop shadow + ForceBaseColor + max_chars = Some(4).
    renderer.clear_events();
    let forced_shadow = DrawStringStyle {
        color: [0.3, 0.6, 0.9, 0.5],
        color_mode: ColorMode::ForceBaseColor,
        shadow: TextShadow::DropShadow,
        char_width: BIGCHAR_WIDTH,
        char_height: BIGCHAR_HEIGHT,
        max_chars: Some(4),
    };
    let emitted_shadow = draw_string_ext(
        &mut renderer,
        &scale,
        media.charset,
        10.0,
        20.0,
        text,
        &forced_shadow,
    );
    // Visible first 4 chars are "Red " -> 3 non-space shadow + 3 non-space foreground = 6.
    assert_eq!(
        emitted_shadow, 6,
        "3 shadow + 3 foreground glyphs for 'Red '"
    );
    let spics = renderer.pic_calls();
    assert_eq!(spics.len(), 6, "6 total glyph calls with shadow");
    assert_f32_near(spics[0].x, 12.0, "shadow x offset +2");
    assert_f32_near(spics[0].y, 22.0, "shadow y offset +2");
    let Some(shadow_col) = spics[0].color else {
        panic!("expected shadow color");
    };
    assert_rgba_near(shadow_col, [0.0, 0.0, 0.0, 0.5], "drop shadow color");
    let Some(fg_col) = spics[3].color else {
        panic!("expected foreground color");
    };
    assert_rgba_near(
        fg_col,
        [0.3, 0.6, 0.9, 0.5],
        "ForceBaseColor ignores ^1 escape",
    );
}

#[test]
fn draw_field_positive_negative_zero_clamping_and_right_alignment() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    // width = 0 draws nothing.
    assert_eq!(
        draw_field(&mut renderer, &scale, &media.numbers, 100.0, 432.0, 0, 42),
        0,
        "width 0 draws no digits"
    );
    assert!(
        renderer.pic_calls().is_empty(),
        "width 0 emits no renderer calls"
    );

    // Positive 3-digit value "125": x starts at 185 + 2 + 32*(3-3) = 187, right edge = 283.
    let count_pos = draw_field(&mut renderer, &scale, &media.numbers, 185.0, 432.0, 3, 125);
    assert_eq!(count_pos, 3, "125 draws 3 digits");
    let pos_pics = renderer.pic_calls();
    assert_eq!(pos_pics[0].shader, media.numbers[1], "first digit '1'");
    assert_eq!(pos_pics[1].shader, media.numbers[2], "second digit '2'");
    assert_eq!(pos_pics[2].shader, media.numbers[5], "third digit '5'");
    assert_f32_near(pos_pics[0].x, 187.0, "3-digit start x");
    let right_edge_3 = pos_pics[2].x + pos_pics[2].w;
    assert_f32_near(right_edge_3, 187.0 + 3.0 * 32.0, "3-digit right edge");
    assert_f32_near(
        pos_pics[0].w,
        f32::from(u16::try_from(CHAR_WIDTH).unwrap_or(0)),
        "digit width",
    );
    assert_f32_near(
        pos_pics[0].h,
        f32::from(u16::try_from(CHAR_HEIGHT).unwrap_or(0)),
        "digit height",
    );

    // Zero value "0" with width 3: 1 digit right-aligned to the exact same right edge.
    renderer.clear_events();
    let count_zero = draw_field(&mut renderer, &scale, &media.numbers, 185.0, 432.0, 3, 0);
    assert_eq!(count_zero, 1, "0 draws 1 digit");
    let zero_pics = renderer.pic_calls();
    assert_eq!(
        zero_pics[0].shader, media.numbers[0],
        "zero uses numbers[0]"
    );
    assert_f32_near(
        zero_pics[0].x + zero_pics[0].w,
        right_edge_3,
        "zero right edge aligns with 3-digit number",
    );

    // Negative value "-5" with width 3: 2 glyphs ('-' and '5'), same right edge.
    renderer.clear_events();
    let count_neg = draw_field(&mut renderer, &scale, &media.numbers, 185.0, 432.0, 3, -5);
    assert_eq!(count_neg, 2, "-5 draws minus sign and 5");
    let neg_pics = renderer.pic_calls();
    assert_eq!(
        neg_pics[0].shader, media.numbers[STAT_MINUS],
        "minus shader"
    );
    assert_eq!(neg_pics[1].shader, media.numbers[5], "digit 5 shader");
    assert_f32_near(
        neg_pics[1].x + neg_pics[1].w,
        right_edge_3,
        "negative value right edge aligns with 3-digit number",
    );

    // Clamping verification: width=3 clamps -500 -> -99 and 1500 -> 999.
    renderer.clear_events();
    let count_min = draw_field(&mut renderer, &scale, &media.numbers, 0.0, 0.0, 3, -500);
    assert_eq!(count_min, 3, "-500 clamped to -99 draws 3 glyphs");
    let min_pics = renderer.pic_calls();
    assert_eq!(min_pics[0].shader, media.numbers[STAT_MINUS], "-99 minus");
    assert_eq!(min_pics[1].shader, media.numbers[9], "-99 first 9");
    assert_eq!(min_pics[2].shader, media.numbers[9], "-99 second 9");

    renderer.clear_events();
    let count_max = draw_field(&mut renderer, &scale, &media.numbers, 0.0, 0.0, 1, -7);
    assert_eq!(count_max, 1, "width=1 clamps -7 to 0");
    assert_eq!(
        renderer.pic_calls()[0].shader,
        media.numbers[0],
        "width=1 negative clamps to 0"
    );
}

#[test]
fn hud_media_register_registers_all_expected_shaders() {
    let mut renderer = MockRefExport::new();
    let media = CgHudMedia::register(&mut renderer);

    for (idx, handle) in media.numbers.iter().enumerate() {
        assert!(handle.is_valid(), "number shader [{idx}] must be valid");
    }
    assert!(media.charset.is_valid(), "charset must be valid");
    assert!(media.white.is_valid(), "white must be valid");
    for (idx, handle) in media.crosshairs.iter().enumerate() {
        assert!(handle.is_valid(), "crosshair [{idx}] must be valid");
    }
    assert_eq!(
        media.crosshairs.len(),
        NUM_CROSSHAIRS,
        "10 crosshairs registered"
    );
    assert!(media.health_icon.is_valid(), "health_icon must be valid");
    assert!(media.armor_icon.is_valid(), "armor_icon must be valid");
    assert!(media.ammo_icon.is_valid(), "ammo_icon must be valid");
    assert_eq!(
        media.weapon_icons[0],
        QHandle::INVALID,
        "WP_NONE slot 0 remains INVALID"
    );
    for (slot, handle) in media.weapon_icons.iter().enumerate().skip(1) {
        assert!(handle.is_valid(), "weapon icon [{slot}] must be valid");
    }
    assert!(
        media.select_shader.is_valid(),
        "select_shader must be valid"
    );
    assert!(
        media.medal_icons.impressive.is_valid()
            && media.medal_icons.excellent.is_valid()
            && media.medal_icons.gauntlet.is_valid()
            && media.medal_icons.defend.is_valid()
            && media.medal_icons.assist.is_valid()
            && media.medal_icons.capture.is_valid(),
        "all 6 medal icons must be valid"
    );
    assert!(
        media.flag_icons.red.iter().copied().all(QHandle::is_valid)
            && media.flag_icons.blue.iter().copied().all(QHandle::is_valid),
        "all red and blue flag icons must be valid"
    );
}

#[test]
fn draw_status_bar_handles_health_colors_damage_pulse_and_optional_blocks() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let data = PlayerHudData {
        health: 125,
        armor: 50,
        ammo: 18,
        weapon: 5,
        time_ms: 5100,
        damage_time_ms: 5000,
        damage_value: 20,
        ..PlayerHudData::default()
    };
    let stats = draw_status_bar(&mut renderer, &scale, &media, &data);
    // Ammo: "18" (2) + ammo icon (1) = 3
    // Health: "125" (3) + health icon (1) = 4
    // Armor: "50" (2) + armor icon (1) = 3
    // Total = 10 pics, 0 chars.
    assert_eq!(
        stats,
        HudDrawStats { pics: 10, chars: 0 },
        "status bar pic count matches digits + icons"
    );
    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 10, "status bar emits 10 pics");

    // Health > 100 digits are white.
    let Some(health_digit_col) = pics[3].color else {
        panic!("expected health digit color");
    };
    assert_rgba_near(
        health_digit_col,
        [1.0, 1.0, 1.0, 1.0],
        "health > 100 digits are white",
    );

    // Health icon is stretched during DAMAGE_TIME (elapsed = 100 / 500 = 0.2 -> 1.2 * ICON_SIZE).
    let expected_icon_size = ICON_SIZE
        * (1.0 + 0.25 * (1.0 - 100.0 / f32::from(u16::try_from(DAMAGE_TIME).unwrap_or(500))));
    assert_eq!(pics[6].shader, media.health_icon, "health icon at index 6");
    assert_f32_near(
        pics[6].w,
        expected_icon_size,
        "health icon stretched during damage reaction",
    );

    // Low health flashing (health = 15) flips color between normal amber and red by (time >> 8) & 1.
    renderer.clear_events();
    let low_a = PlayerHudData {
        health: 15,
        armor: 0,
        ammo: -1,
        weapon: 1,
        time_ms: 0,
        ..PlayerHudData::default()
    };
    let low_stats = draw_status_bar(&mut renderer, &scale, &media, &low_a);
    assert_eq!(
        low_stats,
        HudDrawStats { pics: 3, chars: 0 },
        "no ammo/armor blocks when ammo=-1 and armor=0; only 2 health digits + 1 health icon"
    );
    let Some(col_even) = renderer.pic_calls()[0].color else {
        panic!("expected low-health digit color on even flash");
    };

    renderer.clear_events();
    let low_b = PlayerHudData {
        time_ms: 256,
        ..low_a
    };
    let _ = draw_status_bar(&mut renderer, &scale, &media, &low_b);
    let Some(col_odd) = renderer.pic_calls()[0].color else {
        panic!("expected low-health digit color on odd flash");
    };
    assert!(
        (col_even[1] - col_odd[1]).abs() > 0.1,
        "low health digit color flashes between normal and red across 256ms half-periods ({col_even:?} vs {col_odd:?})"
    );
}

#[test]
fn draw_crosshair_coloring_centering_wrapping_and_pulse() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::new(1280.0, 720.0, AspectMode::PreserveAspect);
    let data = PlayerHudData {
        health: 20,
        armor: 0,
        time_ms: 2100,
        pickup_time_ms: 2000, // mid ITEM_BLOB_TIME (100 / 200 = 0.5 => size * 1.5)
        ..PlayerHudData::default()
    };
    let config = HudDrawConfig {
        draw_crosshair: HudToggle::Enabled,
        crosshair_size: 24.0,
        crosshair_health: CrosshairColorMode::HealthBased,
        crosshair_index: 13, // wraps % 10 -> 3
        ..HudDrawConfig::default()
    };

    let stats = draw_crosshair(&mut renderer, &scale, &media, &config, &data);
    assert_eq!(
        stats,
        HudDrawStats { pics: 1, chars: 0 },
        "crosshair emits 1 pic"
    );
    let pics = renderer.pic_calls();
    assert_eq!(
        pics[0].shader, media.crosshairs[3],
        "crosshair_index 13 wraps to crosshairs[3]"
    );
    let Some(col) = pics[0].color else {
        panic!("expected health-tinted crosshair color");
    };
    assert_rgba_near(col, [1.0, 0.0, 0.0, 1.0], "20hp crosshair is red");

    // Pulsed size = 24 * (1 + 100/200) = 36 virtual -> 36 * 1.5 = 54 physical pixels, centered at (640, 360).
    let expected_size_px =
        24.0 * (1.0 + 100.0 / f32::from(u16::try_from(ITEM_BLOB_TIME).unwrap_or(200))) * 1.5;
    assert_f32_near(pics[0].w, expected_size_px, "pulsed crosshair physical w");
    assert_f32_near(
        pics[0].x + pics[0].w * 0.5,
        640.0,
        "crosshair horizontally centered on 1280px screen",
    );
    assert_f32_near(
        pics[0].y + pics[0].h * 0.5,
        360.0,
        "crosshair vertically centered on 720px screen",
    );

    // FixedWhite uses None color, Disabled emits 0 calls.
    renderer.clear_events();
    let white_cfg = HudDrawConfig {
        crosshair_health: CrosshairColorMode::FixedWhite,
        ..config
    };
    let _ = draw_crosshair(&mut renderer, &scale, &media, &white_cfg, &data);
    assert_eq!(
        renderer.pic_calls()[0].color,
        None,
        "FixedWhite crosshair uses unmodulated None color"
    );

    renderer.clear_events();
    let off_cfg = HudDrawConfig {
        draw_crosshair: HudToggle::Disabled,
        ..config
    };
    assert_eq!(
        draw_crosshair(&mut renderer, &scale, &media, &off_cfg, &data),
        HudDrawStats::default(),
        "disabled crosshair emits nothing"
    );
}

#[test]
fn draw_upper_right_renders_fps_timer_scores_and_attacker_banner() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let config = HudDrawConfig {
        draw_fps: HudToggle::Enabled,
        draw_timer: HudToggle::Enabled,
        ..HudDrawConfig::default()
    };
    let data = PlayerHudData {
        health: 100,
        fps: 125,
        level_start_time_ms: 10_000,
        time_ms: 10_000 + 125_000, // 2:05
        score: 14,
        score2: 9,
        gametype: GameType::Team,
        attacker_name: String::from("Visor"),
        attacker_time_ms: 10_000 + 120_000, // 5s ago (<= ATTACKER_HEAD_TIME)
        ..PlayerHudData::default()
    };

    let stats = draw_upper_right(&mut renderer, &scale, &media, &config, &data);
    assert_eq!(
        stats.total(),
        renderer.pic_calls().len(),
        "upper_right stats equal total draw_stretch_pic calls"
    );
    let text = renderer.decode_foreground_chars(media.charset);
    assert!(
        text.contains("125fps"),
        "upper right should render FPS readout, got {text:?}"
    );
    assert!(
        text.contains("2:05"),
        "upper right should render M:SS timer, got {text:?}"
    );
    assert!(
        text.contains("14") && text.contains('9'),
        "upper right should render team scores, got {text:?}"
    );
    assert!(
        text.contains("Visor"),
        "upper right should render active attacker banner, got {text:?}"
    );

    // Expired attacker banner (> ATTACKER_HEAD_TIME) must not render.
    renderer.clear_events();
    let expired_attacker = PlayerHudData {
        time_ms: data.attacker_time_ms + ATTACKER_HEAD_TIME + 1,
        ..data
    };
    let _ = draw_upper_right(&mut renderer, &scale, &media, &config, &expired_attacker);
    let expired_text = renderer.decode_foreground_chars(media.charset);
    assert!(
        !expired_text.contains("Visor"),
        "expired attacker banner must not be rendered, got {expired_text:?}"
    );
}

#[test]
fn draw_pickup_item_fades_over_3000ms_and_expires() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let rail_icon = media.weapon_icons[7];
    let base = PlayerHudData {
        health: 100,
        pickup_name: String::from("Railgun"),
        pickup_icon: rail_icon,
        pickup_time_ms: 1000,
        time_ms: 2500, // full alpha
        ..PlayerHudData::default()
    };

    let stats = draw_pickup_item(&mut renderer, &scale, &media, &base);
    assert_eq!(stats.pics, 1, "pickup draws 1 item icon");
    assert_eq!(
        stats.chars, 14,
        "Railgun (7 chars) with drop shadow = 14 glyphs"
    );
    assert_eq!(
        renderer.decode_foreground_chars(media.charset),
        "Railgun",
        "pickup text matches 'Railgun'"
    );
    let Some(icon_col) = renderer.pic_calls()[0].color else {
        panic!("expected color on pickup icon");
    };
    assert_rgba_near(
        icon_col,
        [1.0, 1.0, 1.0, 1.0],
        "full alpha before fade window",
    );

    // Mid-fade at 2900ms elapsed (100ms remaining out of 200ms FADE_TIME -> alpha 0.5).
    renderer.clear_events();
    let mid_fade = PlayerHudData {
        time_ms: 1000 + PICKUP_DISPLAY_TIME - FADE_TIME / 2,
        ..base.clone()
    };
    let _ = draw_pickup_item(&mut renderer, &scale, &media, &mid_fade);
    let Some(fade_col) = renderer.pic_calls()[0].color else {
        panic!("expected faded color on pickup icon");
    };
    assert_rgba_near(fade_col, [1.0, 1.0, 1.0, 0.5], "pickup fades to alpha 0.5");

    // Expired at 3000ms elapsed.
    renderer.clear_events();
    let expired = PlayerHudData {
        time_ms: 1000 + PICKUP_DISPLAY_TIME,
        ..base
    };
    assert_eq!(
        draw_pickup_item(&mut renderer, &scale, &media, &expired),
        HudDrawStats::default(),
        "pickup banner expires at 3000ms"
    );
    assert!(
        renderer.pic_calls().is_empty(),
        "expired pickup banner emits zero draw calls"
    );
}

#[test]
fn draw_center_string_centers_multiline_text_and_fades() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let data = PlayerHudData {
        center_print: String::from("FIGHT!\n^1GO"),
        center_print_time_ms: 5000,
        time_ms: 5000 + DEFAULT_CENTER_PRINT_TIME - FADE_TIME / 2,
        ..PlayerHudData::default()
    };

    let stats = draw_center_string(&mut renderer, &scale, &media, &data);
    assert_eq!(
        stats.total(),
        renderer.pic_calls().len(),
        "center_string stats match total pic calls"
    );
    assert_eq!(
        renderer.decode_foreground_chars(media.charset),
        "FIGHT!GO",
        "center string draws both lines without color escape chars"
    );

    // Line 1 ("FIGHT!", len 6 -> width 96 -> x = (640 - 96) / 2 = 272).
    // Line 2 ("^1GO", visible len 2 -> width 32 -> x = (640 - 32) / 2 = 304).
    let fg_pics: Vec<PicCall> = renderer
        .pic_calls()
        .into_iter()
        .filter(|p| {
            p.color
                .is_some_and(|c| c[0] > 0.1 || c[1] > 0.1 || c[2] > 0.1)
        })
        .collect();
    assert_eq!(fg_pics.len(), 8, "6 + 2 foreground glyphs");
    assert_f32_near(fg_pics[0].x, 272.0, "line 1 centered x");
    assert_f32_near(fg_pics[6].x, 304.0, "line 2 centered x");
    assert!(
        fg_pics[6].y > fg_pics[0].y,
        "line 2 y must be below line 1 y"
    );
    let Some(line2_col) = fg_pics[6].color else {
        panic!("expected color on line 2");
    };
    assert_rgba_near(
        line2_col,
        [1.0, 0.0, 0.0, 0.5],
        "line 2 carries red escape and 0.5 fade alpha",
    );

    // Expired center print emits nothing.
    renderer.clear_events();
    let expired = PlayerHudData {
        time_ms: 5000 + DEFAULT_CENTER_PRINT_TIME,
        ..data
    };
    assert_eq!(
        draw_center_string(&mut renderer, &scale, &media, &expired),
        HudDrawStats::default(),
        "expired center print draws nothing"
    );
}

#[test]
fn draw_weapon_select_draws_bar_highlight_and_weapon_name() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    // Own Gauntlet (1), Machinegun (2), Rocket Launcher (5), Railgun (7).
    let mask = (1_u32 << 1) | (1_u32 << 2) | (1_u32 << 5) | (1_u32 << 7);
    let data = PlayerHudData {
        health: 100,
        weapons_mask: mask,
        weapon_select: 7,
        weapon_select_time_ms: 1000,
        time_ms: 1500,
        ..PlayerHudData::default()
    };

    let stats = draw_weapon_select(&mut renderer, &scale, &media, &data);
    // 4 weapon icons + 1 select highlight = 5 pics; "Railgun" (7 chars) * 2 (shadow) = 14 chars.
    assert_eq!(
        stats,
        HudDrawStats { pics: 5, chars: 14 },
        "weapon select emits 4 weapon icons, 1 highlight, and shadowed weapon name"
    );
    let pics = renderer.pic_calls();
    assert_eq!(
        pics.iter()
            .filter(|p| p.shader == media.select_shader)
            .count(),
        1,
        "exactly one selection highlight drawn"
    );
    assert_eq!(
        renderer.decode_foreground_chars(media.charset),
        "Railgun",
        "selected weapon name rendered as Railgun"
    );
    // 4 weapons -> start x = 320 - 4*20 = 240; slots at 240, 280, 320, 360.
    assert_f32_near(pics[0].x, 240.0, "first weapon icon centered x");
    assert_f32_near(pics[3].x, 360.0, "fourth weapon icon x");
    assert_f32_near(pics[4].x, 356.0, "highlight frame offset -4 around slot 7");

    // Expired after WEAPON_SELECT_TIME.
    renderer.clear_events();
    let expired = PlayerHudData {
        time_ms: 1000 + WEAPON_SELECT_TIME,
        ..data
    };
    assert_eq!(
        draw_weapon_select(&mut renderer, &scale, &media, &expired),
        HudDrawStats::default(),
        "weapon select hides after WEAPON_SELECT_TIME"
    );
}

fn full_hud_fixture(media: &CgHudMedia) -> (HudDrawConfig, PlayerHudData) {
    let data = PlayerHudData {
        health: 85,
        armor: 40,
        ammo: 12,
        weapon: 5,
        weapons_mask: (1_u32 << 1) | (1_u32 << 2) | (1_u32 << 5) | (1_u32 << 7),
        score: 18,
        score2: 15,
        rank: 0,
        is_tied: false,
        time_ms: 65_850,
        level_start_time_ms: 5_000, // 1:00
        fps: 125,
        pickup_name: String::from("Rocket Launcher"),
        pickup_icon: media.weapon_icons[5],
        pickup_time_ms: 63_000, // 2850ms elapsed -> mid-fade
        attacker_name: String::from("Xaero"),
        attacker_time_ms: 64_000,
        center_print: String::from("You have taken the lead!"),
        center_print_time_ms: 64_500,
        weapon_select: 5,
        weapon_select_time_ms: 65_000,
        damage_time_ms: 65_700,
        damage_value: 15,
        gametype: GameType::Ffa,
        powerups: [0; 16],
    };

    let config = HudDrawConfig {
        draw_2d: HudToggle::Enabled,
        draw_status: HudToggle::Enabled,
        draw_fps: HudToggle::Enabled,
        draw_timer: HudToggle::Enabled,
        draw_crosshair: HudToggle::Enabled,
        crosshair_size: 24.0,
        crosshair_health: CrosshairColorMode::HealthBased,
        crosshair_index: 2,
        lagometer: HudToggle::Enabled,
    };

    (config, data)
}

#[test]
fn draw_2d_full_hud_pass_emits_all_active_sections() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::stretch(1280.0, 720.0);
    let (full_config, full_data) = full_hud_fixture(&media);

    let stats = draw_2d(&mut renderer, &scale, &media, &full_config, &full_data);
    let pics = renderer.pic_calls();
    assert_eq!(
        stats.total(),
        pics.len(),
        "draw_2d HudDrawStats total must exactly match emitted draw_stretch_pic count"
    );
    assert!(
        stats.pics > 10,
        "full HUD pass draws status, crosshair, weapon bar, pickup, lagometer"
    );
    assert!(
        stats.chars > 50,
        "full HUD pass draws FPS, timer, scores, attacker, pickup, center print, weapon name"
    );

    assert!(
        pics.iter().any(|p| p.shader == media.crosshairs[2]),
        "full HUD pass draws selected crosshair"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.armor_icon),
        "full HUD pass draws armor icon"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.lagometer_shader),
        "full HUD pass draws lagometer"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.select_shader),
        "full HUD pass draws selection highlight"
    );

    let rendered_text = renderer.decode_foreground_chars(media.charset);
    assert!(
        rendered_text.contains("125fps"),
        "full HUD contains FPS, got {rendered_text:?}"
    );
    assert!(
        rendered_text.contains("1:00"),
        "full HUD contains timer 1:00, got {rendered_text:?}"
    );
    assert!(
        rendered_text.contains("Xaero"),
        "full HUD contains attacker banner, got {rendered_text:?}"
    );
    assert!(
        rendered_text.contains("RocketLauncher"),
        "full HUD contains pickup / weapon select name, got {rendered_text:?}"
    );
    assert!(
        rendered_text.contains("Youhavetakenthelead!"),
        "full HUD contains center print, got {rendered_text:?}"
    );
}

#[test]
fn draw_2d_master_toggle_and_dead_player_filtering() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::stretch(1280.0, 720.0);
    let (full_config, full_data) = full_hud_fixture(&media);

    // Master switch off emits zero draw calls.
    let disabled_cfg = HudDrawConfig {
        draw_2d: HudToggle::Disabled,
        ..full_config
    };
    assert_eq!(
        draw_2d(&mut renderer, &scale, &media, &disabled_cfg, &full_data),
        HudDrawStats::default(),
        "draw_2d disabled emits zero stats"
    );
    assert!(
        renderer.pic_calls().is_empty(),
        "draw_2d disabled emits zero renderer calls"
    );

    // Dead player suppresses status bar, crosshair, weapon select, and pickup banner,
    // while keeping upper right and center print.
    let dead_data = PlayerHudData {
        health: 0,
        ..full_data
    };
    let dead_stats = draw_2d(&mut renderer, &scale, &media, &full_config, &dead_data);
    let dead_pics = renderer.pic_calls();
    assert_eq!(
        dead_stats.total(),
        dead_pics.len(),
        "dead draw_2d stats match emitted pic calls"
    );
    assert!(
        !dead_pics.iter().any(|p| p.shader == media.crosshairs[2]),
        "dead player does not draw crosshair"
    );
    assert!(
        !dead_pics.iter().any(|p| p.shader == media.health_icon),
        "dead player does not draw status bar"
    );
    let dead_text = renderer.decode_foreground_chars(media.charset);
    assert!(
        dead_text.contains("125fps") && dead_text.contains("Youhavetakenthelead!"),
        "dead player still renders FPS and center print, got {dead_text:?}"
    );
}

fn make_entry(client_num: usize, name: &str, score: i32, ping: i32, team: Team) -> ScoreEntry {
    ScoreEntry {
        client_num,
        name: String::from(name),
        score,
        ping,
        time_min: 10,
        team,
        is_local_player: false,
        is_ready: false,
        is_spectator: matches!(team, Team::Spectator),
    }
}

#[test]
fn sort_scores_matches_q3_sort_ranks_order() {
    let mut flagged_spec = make_entry(5, "FlaggedSpec", 50, 5, Team::Free);
    flagged_spec.is_spectator = true;
    let mut team_spec = make_entry(4, "SpecHighScore", 99, 10, Team::Spectator);
    team_spec.is_spectator = false; // Team::Spectator implies spectator

    let mut entries = vec![
        team_spec,
        make_entry(3, "TiedHighClient", 20, 40, Team::Free),
        make_entry(1, "TiedLowClient", 20, 40, Team::Free),
        make_entry(2, "TiedLowPing", 20, 15, Team::Free),
        make_entry(0, "Leader", 35, 80, Team::Free),
        flagged_spec,
        make_entry(6, "NegativeScore", -2, 25, Team::Free),
    ];

    sort_scores(&mut entries);
    let ordered_clients: Vec<usize> = entries.iter().map(|e| e.client_num).collect();
    assert_eq!(
        ordered_clients,
        vec![0, 2, 1, 3, 6, 4, 5],
        "active players sorted by (-score, +ping, +client_num), followed by spectators"
    );
}

#[test]
fn draw_scoreboard_ffa_renders_header_highlight_and_sorted_rows() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let mut local = make_entry(0, "Ranger", 25, 20, Team::Free);
    local.is_local_player = true;
    local.is_ready = true;

    let scoreboard = ScoreboardData {
        gametype: GameType::Ffa,
        team_scores: [0, 0],
        entries: vec![
            make_entry(2, "^1Sarge", 12, 45, Team::Free),
            local,
            make_entry(3, "Watcher", 0, 30, Team::Spectator),
            make_entry(4, "Newcomer", 0, -1, Team::Free),
        ],
        frag_limit: 30,
        capture_limit: 0,
        time_limit: 15,
        now_ms: 600_000,
    };

    let stats = draw_scoreboard(&mut renderer, &scale, &media, &scoreboard);
    let pics = renderer.pic_calls();
    assert_eq!(
        stats.total(),
        pics.len(),
        "FFA scoreboard stats must match total emitted draw_stretch_pic calls"
    );
    assert_eq!(
        stats.pics, 5,
        "FFA scoreboard draws 4 column header tabs and 1 local highlight bar"
    );

    let Some(highlight) = pics.iter().find(|p| p.shader == media.white) else {
        panic!("expected local player highlight bar using white shader");
    };
    let Some(hcol) = highlight.color else {
        panic!("expected color on highlight bar");
    };
    assert_rgba_near(hcol, [0.0, 0.0, 0.7, 0.7], "1st place highlight is blue");

    let text = renderer.decode_foreground_chars(media.charset);
    assert!(
        text.contains("Fraglimit:30") && text.contains("Timelimit:15"),
        "FFA scoreboard displays match limits, got {text:?}"
    );
    assert!(
        text.contains("1stplacewith25") && text.contains("READY"),
        "FFA scoreboard displays 1st place headline and READY marker, got {text:?}"
    );
    assert!(
        text.contains("connecting") && text.contains("SPECT"),
        "FFA scoreboard renders connecting and SPECT rows, got {text:?}"
    );
    assert!(
        text.find("Ranger") < text.find("Sarge") && text.find("Sarge") < text.find("Watcher"),
        "FFA rows must be emitted in sorted order: Ranger < Sarge < Watcher (text={text:?})"
    );
}

#[test]
fn draw_scoreboard_ffa_pins_local_player_when_beyond_interleaved_cap() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let mut entries = Vec::new();
    for client in 0..20 {
        let score = 100 - i32::try_from(client).unwrap_or(0);
        let name = if client == 19 {
            String::from("LocalTail")
        } else {
            format!("Bot{client}")
        };
        let mut entry = make_entry(client, &name, score, 25, Team::Free);
        entry.is_local_player = client == 19;
        entries.push(entry);
    }
    assert!(
        entries.len() > SB_MAXCLIENTS_INTER,
        "test must exceed SB_MAXCLIENTS_INTER to exercise pinned local row"
    );

    let scoreboard = ScoreboardData {
        gametype: GameType::Ffa,
        entries,
        ..ScoreboardData::default()
    };
    let stats = draw_scoreboard(&mut renderer, &scale, &media, &scoreboard);
    assert_eq!(
        stats.total(),
        renderer.pic_calls().len(),
        "compact FFA scoreboard stats match emitted calls"
    );
    let text = renderer.decode_foreground_chars(media.charset);
    assert!(
        text.contains("LocalTail"),
        "local player past SB_MAXCLIENTS_INTER must still be rendered at bottom, got {text:?}"
    );
}

#[test]
fn draw_scoreboard_ctf_two_column_layout_and_sorting() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let mut red_local = make_entry(0, "RedLead", 30, 20, Team::Red);
    red_local.is_local_player = true;
    red_local.is_ready = true;

    let scoreboard = ScoreboardData {
        gametype: GameType::Ctf,
        team_scores: [5, 2],
        entries: vec![
            make_entry(1, "BlueSecond", 8, 50, Team::Blue),
            red_local,
            make_entry(2, "BlueTop", 22, 30, Team::Blue),
            make_entry(3, "RedTwo", 14, 35, Team::Red),
            make_entry(4, "Obs", 0, 15, Team::Spectator),
        ],
        frag_limit: 0,
        capture_limit: 8,
        time_limit: 20,
        now_ms: 400_000,
    };

    let stats = draw_scoreboard(&mut renderer, &scale, &media, &scoreboard);
    let pics = renderer.pic_calls();
    assert_eq!(
        stats.total(),
        pics.len(),
        "CTF scoreboard stats match emitted calls"
    );

    let Some(red_flag_pic) = pics.iter().find(|p| p.shader == media.flag_icons.red[0]) else {
        panic!("expected Red CTF flag icon on CTF scoreboard");
    };
    let Some(blue_flag_pic) = pics.iter().find(|p| p.shader == media.flag_icons.blue[0]) else {
        panic!("expected Blue CTF flag icon on CTF scoreboard");
    };
    assert!(
        red_flag_pic.x < 320.0 && blue_flag_pic.x >= 320.0,
        "Red flag must be in left column ({}) and Blue flag in right column ({})",
        red_flag_pic.x,
        blue_flag_pic.x
    );

    let white_fills: Vec<PicCall> = pics
        .iter()
        .copied()
        .filter(|p| p.shader == media.white)
        .collect();
    assert_eq!(
        white_fills.len(),
        3,
        "CTF scoreboard draws Red bg, local highlight in Red column, and Blue bg"
    );
    assert!(
        white_fills[0].x < 320.0 && white_fills[1].x < 320.0 && white_fills[2].x >= 320.0,
        "Red bg and highlight must be in left column and Blue bg in right column"
    );

    let text = renderer.decode_foreground_chars(media.charset);
    assert!(
        text.contains("Capturelimit:8")
            && text.contains("Timelimit:20")
            && text.contains("Redleads5to2"),
        "CTF scoreboard renders limits and Red lead headline, got {text:?}"
    );
    assert!(
        text.contains("RDY") && text.contains("SPECT") && text.contains("Obs"),
        "CTF scoreboard renders RDY tag and spectator row, got {text:?}"
    );
    assert!(
        text.find("RedLead") < text.find("RedTwo")
            && text.find("BlueTop") < text.find("BlueSecond"),
        "each team column is sorted descending by score (text={text:?})"
    );
}

#[test]
fn draw_scoreboard_team_tied_and_blue_lead_headlines() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let tied_tdm = ScoreboardData {
        gametype: GameType::Team,
        team_scores: [10, 10],
        entries: Vec::new(),
        frag_limit: 50,
        capture_limit: 0,
        time_limit: 0,
        now_ms: 100_000,
    };
    let _ = draw_scoreboard(&mut renderer, &scale, &media, &tied_tdm);
    let tied_text = renderer.decode_foreground_chars(media.charset);
    assert!(
        tied_text.contains("Teamsaretiedat10"),
        "TDM tied headline rendered, got {tied_text:?}"
    );

    renderer.clear_events();
    let blue_lead = ScoreboardData {
        team_scores: [3, 9],
        ..tied_tdm
    };
    let _ = draw_scoreboard(&mut renderer, &scale, &media, &blue_lead);
    let blue_text = renderer.decode_foreground_chars(media.charset);
    assert!(
        blue_text.contains("Blueleads9to3"),
        "TDM Blue lead headline rendered, got {blue_text:?}"
    );
    assert_eq!(
        SCORE_NOT_PRESENT, -9999,
        "SCORE_NOT_PRESENT constant matches Q3 bg_public.h"
    );
}
