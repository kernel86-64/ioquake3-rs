//! Integration tests for `ioq3_cgame::cg_newdraw` (team overlay HUD, chat area
//! feeds, player status callouts, and owner-draw widget dispatcher).

use std::collections::HashMap;

use ioq3_cgame::cg_draw::{
    AspectMode, CgHudMedia, GLYPH_CELL_UV, GameType, HudToggle, ICON_SIZE, Rect, SCORE_NOT_PRESENT,
    SCREEN_HEIGHT, SCREEN_WIDTH, ScreenScale, TINYCHAR_HEIGHT, TINYCHAR_WIDTH, Team,
    color_for_health,
};
use ioq3_cgame::cg_effects::{PW_BLUEFLAG, PW_NEUTRALFLAG, PW_REDFLAG};
use ioq3_cgame::cg_newdraw::{
    ChatFeedBackdrop, ChatFeedConfig, ChatFeedRing, ChatMessageLine, CtfFlagStatus,
    DEFAULT_BLUE_TEAM_NAME, DEFAULT_RED_TEAM_NAME, MAX_TEAM_OVERLAY_PLAYERS, MAX_TEAMCHAT_HEIGHT,
    OwnerDrawContext, OwnerDrawWidget, PlayerTaskStatus, TEAM_OVERLAY_MAXLOCATION_WIDTH,
    TEAM_OVERLAY_MAXNAME_WIDTH, TeamFlagState, TeamMateOverlay, TeamOverlayAnchor, draw_chat_feed,
    draw_owner_widget, draw_team_overlay, format_game_time, format_player_status, gametype_label,
    team_overlay_backdrop_color,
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

    /// Decodes all glyph characters emitted using `charset` in emission order.
    fn decode_chars(&self, charset: QHandle) -> String {
        let mut out = String::new();
        for call in self.pic_calls() {
            if call.shader != charset {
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
    reason = "test helper converts clamped 0..16 glyph atlas coordinate to usize"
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

fn sample_teammate(client_num: usize, name: &str, location: &str) -> TeamMateOverlay {
    TeamMateOverlay {
        client_num,
        name: name.to_owned(),
        location: location.to_owned(),
        health: 100,
        armor: 50,
        weapon: 5, // Rocket Launcher
        carrying_flag: TeamFlagState::None,
        powerups: 0,
    }
}

// ---------------------------------------------------------------------------
// 1. Team Overlay Tests
// ---------------------------------------------------------------------------

#[test]
fn draw_team_overlay_positions_all_three_anchors_accurately() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let teammates = vec![
        TeamMateOverlay {
            carrying_flag: TeamFlagState::Blue,
            ..sample_teammate(0, "Sarge", "RedBase")
        },
        sample_teammate(1, "Major", "MidHall"),
    ];

    // pwidth = 5 ("Sarge"), lwidth = 7 ("RedBase"), w = (5 + 7 + 11) * 8 = 184, h = 2 * 8 = 16
    let expected_w = 184.0_f32;
    let expected_h = 16.0_f32;
    let bottom_y = SCREEN_HEIGHT - ICON_SIZE - expected_h;

    let cases = [
        (
            TeamOverlayAnchor::TopRight,
            SCREEN_WIDTH - expected_w,
            0.0,
            SCREEN_WIDTH - expected_w,
        ),
        (
            TeamOverlayAnchor::BottomRight,
            SCREEN_WIDTH - expected_w,
            bottom_y,
            SCREEN_WIDTH - expected_w,
        ),
        (
            TeamOverlayAnchor::BottomLeft,
            0.0,
            bottom_y,
            expected_w - 8.0,
        ),
    ];

    for (anchor, expected_x, expected_y, expected_flag_x) in cases {
        renderer.clear_events();
        let emitted =
            draw_team_overlay(&teammates, anchor, Team::Red, &scale, &media, &mut renderer);
        let pics = renderer.pic_calls();
        assert_eq!(
            emitted,
            pics.len(),
            "returned draw count must equal emitted quads for {anchor:?}"
        );

        let Some(backdrop) = pics.first() else {
            panic!("expected backdrop quad for {anchor:?}");
        };
        assert_eq!(
            backdrop.shader, media.team_status_bar,
            "backdrop must use team_status_bar shader for {anchor:?}"
        );
        assert_f32_near(backdrop.x, expected_x, "backdrop x");
        assert_f32_near(backdrop.y, expected_y, "backdrop y");
        assert_f32_near(backdrop.w, expected_w, "backdrop w");
        assert_f32_near(backdrop.h, expected_h, "backdrop h");

        let Some(flag_call) = pics
            .iter()
            .find(|pic| pic.shader == media.flag_icons.blue[0])
        else {
            panic!("expected Blue flag carrier icon for {anchor:?}");
        };
        assert_f32_near(flag_call.x, expected_flag_x, "flag carrier icon x");
        assert_f32_near(flag_call.y, expected_y, "flag carrier icon y");
    }
}

#[test]
fn draw_team_overlay_tints_red_and_blue_and_skips_non_team_or_empty() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let teammates = vec![sample_teammate(0, "Visor", "Base")];

    // Red team backdrop tint.
    let red_count = draw_team_overlay(
        &teammates,
        TeamOverlayAnchor::TopRight,
        Team::Red,
        &scale,
        &media,
        &mut renderer,
    );
    assert!(red_count > 0, "Red team overlay must emit draw calls");
    let Some(red_bg) = renderer.pic_calls().first().copied() else {
        panic!("expected Red backdrop quad");
    };
    let Some(red_rgba) = red_bg.color else {
        panic!("expected Red backdrop color");
    };
    assert_rgba_near(red_rgba, [1.0, 0.0, 0.0, 0.33], "Red overlay backdrop");

    // Blue team backdrop tint.
    renderer.clear_events();
    let blue_count = draw_team_overlay(
        &teammates,
        TeamOverlayAnchor::TopRight,
        Team::Blue,
        &scale,
        &media,
        &mut renderer,
    );
    assert!(blue_count > 0, "Blue team overlay must emit draw calls");
    let Some(blue_bg) = renderer.pic_calls().first().copied() else {
        panic!("expected Blue backdrop quad");
    };
    let Some(blue_rgba) = blue_bg.color else {
        panic!("expected Blue backdrop color");
    };
    assert_rgba_near(blue_rgba, [0.0, 0.0, 1.0, 0.33], "Blue overlay backdrop");

    // Free and Spectator teams emit nothing.
    for non_team in [Team::Free, Team::Spectator] {
        renderer.clear_events();
        let count = draw_team_overlay(
            &teammates,
            TeamOverlayAnchor::TopRight,
            non_team,
            &scale,
            &media,
            &mut renderer,
        );
        assert_eq!(count, 0, "{non_team:?} should not render team overlay");
        assert!(
            renderer.pic_calls().is_empty(),
            "{non_team:?} should emit zero draw calls"
        );
        assert!(
            team_overlay_backdrop_color(non_team).is_none(),
            "{non_team:?} should have no overlay backdrop color"
        );
    }

    // Empty teammate list emits nothing.
    renderer.clear_events();
    let empty_count = draw_team_overlay(
        &[],
        TeamOverlayAnchor::TopRight,
        Team::Red,
        &scale,
        &media,
        &mut renderer,
    );
    assert_eq!(empty_count, 0, "empty teammate list must emit zero draws");
}

#[test]
fn draw_team_overlay_renders_flag_carriers_weapons_and_health_colors() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let teammates = vec![
        TeamMateOverlay {
            client_num: 0,
            name: "CarrierA".to_owned(),
            location: "Bridge".to_owned(),
            health: 20,
            armor: 0,
            weapon: 7, // Railgun
            carrying_flag: TeamFlagState::Red,
            powerups: 0,
        },
        TeamMateOverlay {
            client_num: 1,
            name: "CarrierB".to_owned(),
            location: String::new(), // falls back to "unknown"
            health: 100,
            armor: 50,
            weapon: 5, // Rocket Launcher
            carrying_flag: TeamFlagState::None,
            powerups: 1_i32 << PW_BLUEFLAG, // detected from powerups mask
        },
        TeamMateOverlay {
            client_num: 2,
            name: "NeutralC".to_owned(),
            location: "Atrium".to_owned(),
            health: 65,
            armor: 0,
            weapon: 3, // Shotgun
            carrying_flag: TeamFlagState::Neutral,
            powerups: 1_i32 << PW_NEUTRALFLAG,
        },
    ];

    let emitted = draw_team_overlay(
        &teammates,
        TeamOverlayAnchor::TopRight,
        Team::Blue,
        &scale,
        &media,
        &mut renderer,
    );
    let pics = renderer.pic_calls();
    assert_eq!(emitted, pics.len(), "draw count matches emitted quads");

    // Verify all 3 weapon icons were drawn.
    assert!(
        pics.iter().any(|p| p.shader == media.weapon_icons[7]),
        "expected Railgun icon for CarrierA"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.weapon_icons[5]),
        "expected Rocket Launcher icon for CarrierB"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.weapon_icons[3]),
        "expected Shotgun icon for NeutralC"
    );

    // Verify Red flag (explicit), Blue flag (via powerups mask), and Neutral flag (white tint).
    assert!(
        pics.iter()
            .any(|p| p.shader == media.flag_icons.red[0] && p.color.is_none()),
        "expected unmodulated Red flag icon for CarrierA"
    );
    assert!(
        pics.iter().any(|p| p.shader == media.flag_icons.blue[0]),
        "expected Blue flag icon extracted from PW_BLUEFLAG bitmask"
    );
    assert!(
        pics.iter().any(|p| {
            p.shader == media.flag_icons.red[0] && p.color == Some([1.0, 1.0, 1.0, 1.0])
        }),
        "expected white-tinted neutral flag icon for NeutralC"
    );

    // Verify health-colored HP/AP glyph colors for critical (20/0 -> red) and full (100/50 -> white).
    let expected_low = color_for_health(20, 0);
    let expected_high = color_for_health(100, 50);
    assert!(
        pics.iter()
            .any(|p| p.shader == media.charset && p.color == Some(expected_low)),
        "expected critical low-health red readout glyph"
    );
    assert!(
        pics.iter()
            .any(|p| p.shader == media.charset && p.color == Some(expected_high)),
        "expected full-health white readout glyph"
    );

    // Verify decoded text contains names, locations, and "unknown" fallback.
    let decoded = renderer.decode_chars(media.charset);
    for expected in [
        "CarrierA", "Bridge", "CarrierB", "unknown", "NeutralC", "Atrium",
    ] {
        assert!(
            decoded.contains(expected),
            "decoded overlay text missing {expected:?}: {decoded}"
        );
    }
}

#[test]
fn draw_team_overlay_enforces_eight_player_cap_and_field_width_caps() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();

    let mut teammates = Vec::new();
    for idx in 0..12_usize {
        teammates.push(sample_teammate(
            idx,
            &format!("Player{idx:02}_ExtraLongName"),
            &format!("Location{idx:02}_VeryLongZoneName"),
        ));
    }

    let emitted = draw_team_overlay(
        &teammates,
        TeamOverlayAnchor::TopRight,
        Team::Red,
        &scale,
        &media,
        &mut renderer,
    );
    let pics = renderer.pic_calls();
    assert_eq!(emitted, pics.len(), "returned count matches emitted quads");

    let Some(backdrop) = pics.first() else {
        panic!("expected team overlay backdrop");
    };
    let expected_w = f32::from(
        u16::try_from(
            (TEAM_OVERLAY_MAXNAME_WIDTH + TEAM_OVERLAY_MAXLOCATION_WIDTH + 11)
                * usize::try_from(TINYCHAR_WIDTH).unwrap_or(8),
        )
        .unwrap_or(0),
    );
    let expected_h = f32::from(
        u16::try_from(MAX_TEAM_OVERLAY_PLAYERS * usize::try_from(TINYCHAR_HEIGHT).unwrap_or(8))
            .unwrap_or(0),
    );
    assert_f32_near(backdrop.w, expected_w, "capped overlay width");
    assert_f32_near(backdrop.h, expected_h, "capped 8-row overlay height");

    let weapon_draws = pics
        .iter()
        .filter(|p| p.shader == media.weapon_icons[5])
        .count();
    assert_eq!(
        weapon_draws, MAX_TEAM_OVERLAY_PLAYERS,
        "exactly 8 teammate rows should emit weapon icons"
    );

    let decoded = renderer.decode_chars(media.charset);
    assert!(
        decoded.contains("Player00") && decoded.contains("Player07"),
        "first 8 teammates must be rendered: {decoded}"
    );
    assert!(
        !decoded.contains("Player08") && !decoded.contains("Player11"),
        "teammates beyond MAX_TEAM_OVERLAY_PLAYERS must be skipped: {decoded}"
    );
}

#[test]
fn draw_team_overlay_falls_back_to_white_backdrop_and_scales_on_widescreen() {
    let (mut renderer, mut media) = setup_renderer_and_media();
    media.team_status_bar = QHandle::INVALID;
    let scale = ScreenScale::new(1280.0, 720.0, AspectMode::PreserveAspect);
    let teammates = vec![sample_teammate(0, "Anarki", "")];

    let emitted = draw_team_overlay(
        &teammates,
        TeamOverlayAnchor::BottomLeft,
        Team::Blue,
        &scale,
        &media,
        &mut renderer,
    );
    let pics = renderer.pic_calls();
    assert_eq!(emitted, pics.len(), "returned count matches emitted quads");

    let Some(backdrop) = pics.first() else {
        panic!("expected fallback white backdrop");
    };
    assert_eq!(
        backdrop.shader, media.white,
        "must fall back to white shader when team_status_bar is invalid"
    );
    // Aspect-preserving 1280x720 has x_bias = 160.0 and y_scale = 1.5.
    assert_f32_near(backdrop.x, 160.0, "widescreen pillarboxed left x");
    assert_f32_near(
        backdrop.y,
        (SCREEN_HEIGHT - ICON_SIZE - 8.0) * 1.5,
        "widescreen scaled bottom-left y",
    );
}

// ---------------------------------------------------------------------------
// 2. Chat Feed Ring & Draw Chat Feed Tests
// ---------------------------------------------------------------------------

#[test]
fn chat_feed_ring_enforces_fifo_overflow_and_capacity_clamping() {
    let mut ring = ChatFeedRing::new();
    assert_eq!(
        ring.capacity(),
        MAX_TEAMCHAT_HEIGHT,
        "default ring capacity must equal MAX_TEAMCHAT_HEIGHT"
    );
    assert!(ring.is_empty(), "new ring must start empty");

    for idx in 0..12_i32 {
        ring.push(ChatMessageLine::new(format!("msg{idx}"), idx * 100));
    }
    assert_eq!(
        ring.len(),
        MAX_TEAMCHAT_HEIGHT,
        "ring must retain at most 8 messages"
    );

    let active = ring.active_lines(2_000, 10_000);
    let texts: Vec<&str> = active.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "msg4", "msg5", "msg6", "msg7", "msg8", "msg9", "msg10", "msg11"
        ],
        "FIFO overflow must evict oldest messages msg0..msg3 first"
    );

    // Capacity clamping: > 8 clamps to 8; 0 disables storage.
    let huge = ChatFeedRing::with_capacity(64);
    assert_eq!(
        huge.capacity(),
        MAX_TEAMCHAT_HEIGHT,
        "capacity above MAX_TEAMCHAT_HEIGHT must clamp to 8"
    );

    let mut disabled = ChatFeedRing::with_capacity(0);
    disabled.push_text("ignored", 500);
    assert!(disabled.is_empty(), "capacity 0 ring must not store lines");
}

#[test]
fn chat_feed_ring_handles_timeout_expiration_boundaries_and_pruning() {
    let mut ring = ChatFeedRing::new();
    ring.push(ChatMessageLine::new("oldest", 1_000));
    ring.push(ChatMessageLine::new("middle", 2_500));
    ring.push(ChatMessageLine::new("newest", 4_000));

    // At now = 4_000 with timeout = 3_000:
    // oldest age = 3_000 (inclusive boundary -> active), middle = 1_500, newest = 0.
    let at_boundary = ring.active_lines(4_000, 3_000);
    assert_eq!(
        at_boundary.len(),
        3,
        "age == chat_time_ms must still be active"
    );

    // At now = 4_001: oldest age = 3_001 -> expired!
    let after_boundary = ring.active_lines(4_001, 3_000);
    let texts: Vec<&str> = after_boundary.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["middle", "newest"],
        "oldest message must expire once age exceeds chat_time_ms"
    );

    // Future message (now_ms < time_ms) is not active yet.
    let early = ring.active_lines(2_600, 3_000);
    let early_texts: Vec<&str> = early.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        early_texts,
        vec!["oldest", "middle"],
        "messages stamped in the future must not be returned"
    );

    // Zero or negative timeout disables display.
    assert!(
        ring.active_lines(4_000, 0).is_empty(),
        "chat_time_ms == 0 must return no active lines"
    );
    assert!(
        ring.active_lines(4_000, -100).is_empty(),
        "negative chat_time_ms must return no active lines"
    );

    // Prune removes expired lines in place.
    let pruned = ring.prune_expired(5_600, 3_000);
    assert_eq!(pruned, 2, "oldest and middle should be pruned at t=5600");
    assert_eq!(ring.len(), 1, "only newest should remain after pruning");

    ring.clear();
    assert!(ring.is_empty(), "clear must empty the ring");
}

#[test]
fn draw_chat_feed_emits_backdrop_text_and_respects_rect_clipping() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let mut ring = ChatFeedRing::new();
    ring.push_text("ExpiredLine", 100);
    ring.push_text("LineOne", 3_000);
    ring.push_text("LineTwo", 3_500);
    ring.push_text("LineThree", 4_000);

    // Rect height = 16.0 fits 2 lines of TINYCHAR_HEIGHT (8.0) -> shows newest two ("LineTwo", "LineThree").
    let rect = Rect::new(10.0, 400.0, 200.0, 16.0);
    let cfg = ChatFeedConfig {
        now_ms: 4_200,
        chat_time_ms: 3_000,
        text_color: [1.0, 1.0, 0.5, 1.0],
        backdrop: ChatFeedBackdrop::TeamTinted(Team::Red),
    };

    let emitted = draw_chat_feed(&ring, rect, &cfg, &scale, &media, &mut renderer);
    let pics = renderer.pic_calls();
    assert_eq!(emitted, pics.len(), "returned count matches emitted quads");

    let Some(backdrop) = pics.first() else {
        panic!("expected team-tinted chat backdrop");
    };
    assert_eq!(
        backdrop.shader, media.team_status_bar,
        "team chat backdrop uses team_status_bar"
    );
    let Some(bg_color) = backdrop.color else {
        panic!("expected backdrop color");
    };
    assert_rgba_near(bg_color, [1.0, 0.0, 0.0, 0.33], "Red team chat tint");
    assert_f32_near(backdrop.h, 16.0, "clipped 2-line backdrop height");

    let decoded = renderer.decode_chars(media.charset);
    assert!(
        !decoded.contains("ExpiredLine") && !decoded.contains("LineOne"),
        "expired and vertically clipped older lines must not be drawn: {decoded}"
    );
    assert_eq!(
        decoded, "LineTwoLineThree",
        "newest two active lines must render in FIFO order"
    );

    // Without backdrop and when all lines have expired: zero draws.
    renderer.clear_events();
    let expired_cfg = ChatFeedConfig {
        now_ms: 10_000,
        chat_time_ms: 3_000,
        text_color: [1.0, 1.0, 1.0, 1.0],
        backdrop: ChatFeedBackdrop::None,
    };
    let expired_count = draw_chat_feed(&ring, rect, &expired_cfg, &scale, &media, &mut renderer);
    assert_eq!(
        expired_count, 0,
        "all-expired feed must return zero draw calls"
    );
    assert!(
        renderer.pic_calls().is_empty(),
        "all-expired feed must emit nothing"
    );
}

// ---------------------------------------------------------------------------
// 3. Player Status Formatting & Owner-Draw Widget Dispatcher Tests
// ---------------------------------------------------------------------------

#[test]
fn format_player_status_matches_all_q3_task_strings() {
    let status_cases = [
        (PlayerTaskStatus::Defense, 2, "is defending the base"),
        (PlayerTaskStatus::Offense, 1, "is getting the enemy flag"),
        (PlayerTaskStatus::Patrol, 3, "is patrolling"),
        (PlayerTaskStatus::Follow, 4, "is accompanying"),
        (PlayerTaskStatus::Camp, 7, "is camping"),
        (PlayerTaskStatus::Retrieve, 5, "is returning the flag"),
        (PlayerTaskStatus::Escort, 6, "is escorting the flag carrier"),
        (PlayerTaskStatus::None, 0, ""),
    ];
    for (status, q3_code, expected) in status_cases {
        assert_eq!(
            format_player_status(status),
            expected,
            "status text mismatch for {status:?}"
        );
        assert_eq!(
            PlayerTaskStatus::from_q3_task(q3_code),
            status,
            "from_q3_task mismatch for code {q3_code}"
        );
    }
    assert_eq!(
        PlayerTaskStatus::from_q3_task(99),
        PlayerTaskStatus::None,
        "unknown task code must default to None"
    );
}

#[test]
fn gametype_time_and_flag_helpers_match_q3_reference() {
    let flag_mask_cases = [
        (1_i32 << PW_REDFLAG, TeamFlagState::Red),
        (1_i32 << PW_BLUEFLAG, TeamFlagState::Blue),
        (1_i32 << PW_NEUTRALFLAG, TeamFlagState::Neutral),
        (0, TeamFlagState::None),
    ];
    for (mask, expected) in flag_mask_cases {
        assert_eq!(
            TeamFlagState::from_powerups(mask),
            expected,
            "powerups mask {mask:#x} decoding mismatch"
        );
    }

    let ctf_code_cases = [
        (0, CtfFlagStatus::AtBase),
        (1, CtfFlagStatus::Taken),
        (2, CtfFlagStatus::Dropped),
        (99, CtfFlagStatus::AtBase),
    ];
    for (code, expected) in ctf_code_cases {
        assert_eq!(
            CtfFlagStatus::from_q3_code(code),
            expected,
            "flag status code {code} mismatch"
        );
    }

    let gametype_cases = [
        (GameType::Ffa, "Free For All"),
        (GameType::Tournament, "Tournament"),
        (GameType::SinglePlayer, "Single Player"),
        (GameType::Team, "Team Deathmatch"),
        (GameType::Ctf, "Capture the Flag"),
    ];
    for (gt, expected) in gametype_cases {
        assert_eq!(gametype_label(gt), expected, "gametype label for {gt:?}");
    }

    assert_eq!(format_game_time(10_000, 10_000), "0:00", "zero elapsed");
    assert_eq!(
        format_game_time(5_000, 10_000),
        "0:00",
        "negative elapsed clamps to 0:00"
    );
    assert_eq!(
        format_game_time(197_000, 10_000),
        "3:07",
        "187 seconds formats as 3:07"
    );
}

fn sample_owner_context() -> OwnerDrawContext {
    let mut system_chat = ChatFeedRing::new();
    system_chat.push_text("ServerRestart", 196_000);
    let mut team_chat = ChatFeedRing::new();
    team_chat.push_text("AttackBase", 196_500);

    OwnerDrawContext {
        status_visibility: HudToggle::Enabled,
        player_health: 125,
        player_armor: 75,
        player_ammo: 42,
        player_location: "Red Base".to_owned(),
        selected_player_name: "Sarge".to_owned(),
        selected_player_location: "Mid Bridge".to_owned(),
        selected_player_status: PlayerTaskStatus::Defense,
        red_score: 5,
        blue_score: 3,
        red_name: DEFAULT_RED_TEAM_NAME.to_owned(),
        blue_name: DEFAULT_BLUE_TEAM_NAME.to_owned(),
        red_flag_status: CtfFlagStatus::Taken,
        blue_flag_status: CtfFlagStatus::Dropped,
        gametype: GameType::Ctf,
        time_ms: 197_000,
        level_start_time_ms: 10_000,
        team: Team::Red,
        team_overlay_anchor: TeamOverlayAnchor::TopRight,
        teammates: vec![TeamMateOverlay {
            carrying_flag: TeamFlagState::Blue,
            ..sample_teammate(0, "Major", "BlueBase")
        }],
        system_chat,
        team_chat,
        chat_time_ms: 3_000,
        text_color: [1.0, 1.0, 1.0, 1.0],
    }
}

#[test]
fn draw_owner_widget_renders_all_thirteen_text_variants() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let rect = Rect::new(20.0, 40.0, 240.0, 32.0);
    let ctx = sample_owner_context();

    let text_widgets = [
        (OwnerDrawWidget::PlayerHealth, "125"),
        (OwnerDrawWidget::PlayerArmor, "75"),
        (OwnerDrawWidget::PlayerAmmoValue, "42"),
        (OwnerDrawWidget::PlayerLocation, "RedBase"),
        (OwnerDrawWidget::SelectedPlayerName, "Sarge"),
        (OwnerDrawWidget::SelectedPlayerLocation, "MidBridge"),
        (OwnerDrawWidget::SelectedPlayerStatus, "isdefendingthebase"),
        (OwnerDrawWidget::RedScore, "5"),
        (OwnerDrawWidget::BlueScore, "3"),
        (OwnerDrawWidget::RedName, "Stroggs"),
        (OwnerDrawWidget::BlueName, "Pagans"),
        (OwnerDrawWidget::GameType, "CapturetheFlag"),
        (OwnerDrawWidget::GameTime, "3:07"),
    ];

    for (widget, expected_chars) in text_widgets {
        renderer.clear_events();
        let emitted = draw_owner_widget(widget, rect, &ctx, &scale, &media, &mut renderer);
        assert_eq!(
            emitted,
            renderer.pic_calls().len(),
            "draw count mismatch for {widget:?}"
        );
        assert_eq!(
            emitted,
            expected_chars.len(),
            "glyph count mismatch for {widget:?}"
        );
        assert_eq!(
            renderer.decode_chars(media.charset),
            expected_chars,
            "decoded glyphs mismatch for {widget:?}"
        );
    }
}

#[test]
fn draw_owner_widget_renders_flag_overlay_and_chat_variants() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let rect = Rect::new(20.0, 40.0, 240.0, 32.0);
    let ctx = sample_owner_context();

    // FlagStatus: emits Red Taken (index 1) and Blue Dropped (index 2).
    let flag_draws = draw_owner_widget(
        OwnerDrawWidget::FlagStatus,
        rect,
        &ctx,
        &scale,
        &media,
        &mut renderer,
    );
    let flag_pics = renderer.pic_calls();
    assert_eq!(
        flag_draws, 2,
        "CTF FlagStatus emits both Red and Blue icons"
    );
    assert_eq!(
        flag_pics[0].shader, media.flag_icons.red[1],
        "Red flag icon must match Taken status"
    );
    assert_eq!(
        flag_pics[1].shader, media.flag_icons.blue[2],
        "Blue flag icon must match Dropped status"
    );
    assert_f32_near(flag_pics[0].w, rect.w * 0.5, "Red flag half-width");
    assert_f32_near(
        flag_pics[1].x,
        rect.x + rect.w * 0.5,
        "Blue flag second-half x",
    );

    // TeamOverlay widget.
    renderer.clear_events();
    let overlay_draws = draw_owner_widget(
        OwnerDrawWidget::TeamOverlay,
        rect,
        &ctx,
        &scale,
        &media,
        &mut renderer,
    );
    assert!(
        overlay_draws > 0 && overlay_draws == renderer.pic_calls().len(),
        "TeamOverlay widget must emit backdrop and teammate draws"
    );
    assert!(
        renderer.decode_chars(media.charset).contains("Major"),
        "TeamOverlay widget must render teammate names"
    );

    // AreaSystemChat widget (no backdrop).
    renderer.clear_events();
    let sys_draws = draw_owner_widget(
        OwnerDrawWidget::AreaSystemChat,
        rect,
        &ctx,
        &scale,
        &media,
        &mut renderer,
    );
    assert_eq!(
        sys_draws,
        renderer.pic_calls().len(),
        "AreaSystemChat draw count mismatch"
    );
    assert!(
        renderer
            .pic_calls()
            .iter()
            .all(|p| p.shader == media.charset),
        "AreaSystemChat must not draw a team backdrop"
    );
    assert_eq!(
        renderer.decode_chars(media.charset),
        "ServerRestart",
        "AreaSystemChat decoded text mismatch"
    );

    // AreaTeamChat widget (team-tinted backdrop + text).
    renderer.clear_events();
    let team_chat_draws = draw_owner_widget(
        OwnerDrawWidget::AreaTeamChat,
        rect,
        &ctx,
        &scale,
        &media,
        &mut renderer,
    );
    assert_eq!(
        team_chat_draws,
        renderer.pic_calls().len(),
        "AreaTeamChat draw count mismatch"
    );
    assert!(
        renderer
            .pic_calls()
            .iter()
            .any(|p| p.shader == media.team_status_bar),
        "AreaTeamChat must emit team-tinted backdrop"
    );
    assert_eq!(
        renderer.decode_chars(media.charset),
        "AttackBase",
        "AreaTeamChat decoded text mismatch"
    );
}

#[test]
fn draw_owner_widget_handles_fallbacks_and_empty_states() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let rect = Rect::new(0.0, 0.0, 160.0, 24.0);

    let ctx = OwnerDrawContext {
        red_score: SCORE_NOT_PRESENT,
        blue_score: SCORE_NOT_PRESENT,
        gametype: GameType::Team,
        ..OwnerDrawContext::default()
    };

    for widget in [
        OwnerDrawWidget::PlayerAmmoValue,
        OwnerDrawWidget::SelectedPlayerStatus,
        OwnerDrawWidget::FlagStatus,
    ] {
        renderer.clear_events();
        let count = draw_owner_widget(widget, rect, &ctx, &scale, &media, &mut renderer);
        assert_eq!(
            count, 0,
            "{widget:?} must emit zero draws in inactive state"
        );
    }

    let fallback_cases = [
        (OwnerDrawWidget::PlayerLocation, "unknown"),
        (OwnerDrawWidget::SelectedPlayerName, "Everyone"),
        (OwnerDrawWidget::SelectedPlayerLocation, "unknown"),
        (OwnerDrawWidget::RedScore, "-"),
        (OwnerDrawWidget::BlueScore, "-"),
    ];
    for (widget, expected) in fallback_cases {
        renderer.clear_events();
        let count = draw_owner_widget(widget, rect, &ctx, &scale, &media, &mut renderer);
        assert_eq!(
            count,
            expected.len(),
            "fallback glyph count mismatch for {widget:?}"
        );
        assert_eq!(
            renderer.decode_chars(media.charset),
            expected,
            "fallback text mismatch for {widget:?}"
        );
    }
}

#[test]
fn draw_owner_widget_disabled_visibility_suppresses_all_seventeen_variants() {
    let (mut renderer, media) = setup_renderer_and_media();
    let scale = ScreenScale::default();
    let rect = Rect::new(0.0, 0.0, 160.0, 24.0);
    let disabled_ctx = OwnerDrawContext {
        status_visibility: HudToggle::Disabled,
        ..sample_owner_context()
    };

    let all_widgets = [
        OwnerDrawWidget::PlayerHealth,
        OwnerDrawWidget::PlayerArmor,
        OwnerDrawWidget::PlayerAmmoValue,
        OwnerDrawWidget::PlayerLocation,
        OwnerDrawWidget::SelectedPlayerName,
        OwnerDrawWidget::SelectedPlayerLocation,
        OwnerDrawWidget::SelectedPlayerStatus,
        OwnerDrawWidget::RedScore,
        OwnerDrawWidget::BlueScore,
        OwnerDrawWidget::RedName,
        OwnerDrawWidget::BlueName,
        OwnerDrawWidget::FlagStatus,
        OwnerDrawWidget::GameType,
        OwnerDrawWidget::GameTime,
        OwnerDrawWidget::TeamOverlay,
        OwnerDrawWidget::AreaSystemChat,
        OwnerDrawWidget::AreaTeamChat,
    ];
    for widget in all_widgets {
        renderer.clear_events();
        let count = draw_owner_widget(widget, rect, &disabled_ctx, &scale, &media, &mut renderer);
        assert_eq!(count, 0, "HudToggle::Disabled must suppress {widget:?}");
        assert!(
            renderer.pic_calls().is_empty(),
            "HudToggle::Disabled must emit zero quads for {widget:?}"
        );
    }
}
