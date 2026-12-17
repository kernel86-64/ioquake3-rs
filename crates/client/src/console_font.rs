//! Console glyph UV geometry and Quake color-code parsing helpers.

pub(crate) const SMALLCHAR_WIDTH: f32 = 8.0;
pub(crate) const SMALLCHAR_HEIGHT: f32 = 16.0;
pub(crate) const GLYPH_SIZE: f32 = 0.0625;
pub(crate) const COLOR_TABLE: [[f32; 4]; 8] = [
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
    [0.0, 1.0, 1.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColoredChar {
    pub ch: u8,
    pub color: u8,
}

/// Quake III `bigchars` atlas uses a 16x16 grid of glyph cells; row = ch >> 4,
/// col = ch & 15. Returns `(u0, v0, u1, v1)` with cell size 1/16.
pub(crate) fn glyph_uv(ch: u8) -> (f32, f32, f32, f32) {
    let col = f32::from(ch & 15);
    let row = f32::from(ch >> 4);
    let u0 = col * GLYPH_SIZE;
    let v0 = row * GLYPH_SIZE;
    (u0, v0, u0 + GLYPH_SIZE, v0 + GLYPH_SIZE)
}

/// Parse `^<digit>` color escapes (0..=7) and return each remaining byte with
/// its active color index (starting at 7/white). A `^` not followed by a digit
/// is emitted literally with the current color. Color escapes are removed.
pub(crate) fn parse_colored(text: &[u8]) -> Vec<ColoredChar> {
    let mut out = Vec::new();
    let mut color = 7_u8;
    let mut index = 0_usize;
    while index < text.len() {
        let byte = text[index];
        if byte == b'^'
            && let Some(&next) = text.get(index + 1)
            && next.is_ascii_digit()
        {
            color = next.wrapping_sub(b'0') & 7;
            index += 2;
            continue;
        }
        out.push(ColoredChar { ch: byte, color });
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_uv_maps_ascii_grid_rows_and_columns() {
        assert_eq!(glyph_uv(b'A'), (0.0625, 0.25, 0.125, 0.3125));
        assert_eq!(glyph_uv(b' '), (0.0, 0.125, 0.0625, 0.1875));
        assert_eq!(glyph_uv(63), (0.9375, 0.1875, 1.0, 0.25));
        assert_eq!(glyph_uv(b'Z'), (0.625, 0.3125, 0.6875, 0.375));
        assert_eq!(glyph_uv(0), (0.0, 0.0, 0.0625, 0.0625));
    }

    #[test]
    fn parse_colored_handles_color_escapes_and_literals() {
        let parsed = parse_colored(b"hi ^1red^7 white");
        let text: Vec<u8> = parsed.iter().map(|cell| cell.ch).collect();
        assert_eq!(text, b"hi red white");
        let colors: Vec<u8> = parsed.iter().map(|cell| cell.color).collect();
        assert_eq!(colors, [7, 7, 7, 1, 1, 1, 7, 7, 7, 7, 7, 7]);
    }

    #[test]
    fn parse_colored_keeps_non_digit_caret_and_trailing_caret() {
        let parsed = parse_colored(b"a^xb^");
        let text: Vec<u8> = parsed.iter().map(|cell| cell.ch).collect();
        assert_eq!(text, b"a^xb^");
        assert!(parsed.iter().all(|cell| cell.color == 7));

        let reset = parse_colored(b"^9x^8");
        assert_eq!(reset.len(), 1);
        assert_eq!(reset[0].ch, b'x');
        assert_eq!(reset[0].color, 1);
    }

    #[test]
    fn parse_colored_empty_input() {
        assert_eq!(parse_colored(b"").len(), 0);
    }
}
