use ioq3_q3ui::credits_draw::{ui_credit_menu_draw_id, ui_credit_menu_draw_ioq3};
use ioq3_q3ui::types::{UiRender, UiState};

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

#[derive(Default)]
struct Mock {
    colors: Vec<Option<[f32; 4]>>,
    pics: Vec<(f32, f32)>,
}

impl UiRender for Mock {
    fn r_set_color(&mut self, color: Option<[f32; 4]>) {
        self.colors.push(color);
    }

    fn r_draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        _w: f32,
        _h: f32,
        _s: f32,
        _t: f32,
        _sw: f32,
        _sh: f32,
        _sort: i32,
    ) {
        self.pics.push((x, y));
    }
}

fn uis() -> UiState {
    UiState::default()
}

#[test]
fn id_credits_draws_white_then_red() {
    let mut render = Mock::default();
    ui_credit_menu_draw_id(&mut render, &uis());

    assert!(!render.colors.is_empty(), "expected color changes");
    assert!(
        render.pics.iter().any(|&(_, y)| y >= 0.0),
        "expected glyph draws"
    );

    // First draw is white ("id Software is:"), last non-reset color is red.
    assert_eq!(render.colors.first().copied().flatten(), Some(WHITE));
    let last = render
        .colors
        .iter()
        .rev()
        .find(|c| c.is_some())
        .copied()
        .flatten();
    assert_eq!(last, Some(RED), "final draw should be red");

    // 20 text lines: 18 proportional + 2 fixed.
    let set_colors = render.colors.iter().filter(|c| c.is_some()).count();
    assert_eq!(set_colors, 20);
}

#[test]
fn ioq3_credits_draws_contributors_then_red_url() {
    let mut render = Mock::default();
    ui_credit_menu_draw_ioq3(&mut render, &uis());

    assert!(!render.colors.is_empty(), "expected color changes");
    assert!(
        render.pics.iter().any(|&(_, y)| y >= 0.0),
        "expected glyph draws"
    );

    // Header is white; the URL draw at y=459 is red and comes last.
    assert_eq!(render.colors.first().copied().flatten(), Some(WHITE));
    let last = render
        .colors
        .iter()
        .rev()
        .find(|c| c.is_some())
        .copied()
        .flatten();
    assert_eq!(last, Some(RED), "URL draw should be red");

    // Header + 13 names are white, then the red URL.
    let whites = render.colors.iter().filter(|c| **c == Some(WHITE)).count();
    assert_eq!(whites, 14);
}
