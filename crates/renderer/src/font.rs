//! Bitmap/TrueType glyph font metrics (`tr_font.c`).

use std::fmt;

use ioq3_qcommon::q_shared::q_is_color_string;

/// Number of glyph entries in a Quake 3 `.dat` font file.
pub const GLYPHS_PER_FONT: usize = 256;

const SHADER_NAME_LEN: usize = 32;
const FONT_NAME_LEN: usize = 64; // MAX_QPATH
const GLYPH_BYTE_SIZE: usize = 12 * 4 + SHADER_NAME_LEN; // 11 ints/floats + 1 qhandle_t + char[32] = 80
const FONT_DAT_SIZE: usize = GLYPHS_PER_FONT * GLYPH_BYTE_SIZE + 4 + FONT_NAME_LEN; // 20548

/// Errors returned when parsing a binary `.dat` font file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FontError {
    /// Input buffer length did not match the expected `fontInfo_t` binary size.
    InvalidSize { expected: usize, actual: usize },
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { expected, actual } => {
                write!(
                    f,
                    "invalid font .dat size: expected {expected} bytes, got {actual}"
                )
            }
        }
    }
}

impl std::error::Error for FontError {}

/// Metrics and texture coordinates for a single font glyph (`glyphInfo_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GlyphInfo {
    pub height: i32,
    pub top: i32,
    pub bottom: i32,
    pub pitch: i32,
    pub x_skip: i32,
    pub image_width: i32,
    pub image_height: i32,
    pub s: f32,
    pub t: f32,
    pub s2: f32,
    pub t2: f32,
    pub glyph_shader_name: String,
}

/// Loaded Quake 3 font (`fontInfo_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontInfo {
    pub glyphs: Vec<GlyphInfo>,
    pub glyph_scale: f32,
    pub name: String,
}

fn read_i32_le(bytes: &[u8], offset: &mut usize) -> Result<i32, FontError> {
    let slice = bytes
        .get(*offset..*offset + 4)
        .ok_or(FontError::InvalidSize {
            expected: FONT_DAT_SIZE,
            actual: bytes.len(),
        })?;
    let &[b0, b1, b2, b3] = slice else {
        return Err(FontError::InvalidSize {
            expected: FONT_DAT_SIZE,
            actual: bytes.len(),
        });
    };
    *offset += 4;
    Ok(i32::from_le_bytes([b0, b1, b2, b3]))
}

fn read_f32_le(bytes: &[u8], offset: &mut usize) -> Result<f32, FontError> {
    let slice = bytes
        .get(*offset..*offset + 4)
        .ok_or(FontError::InvalidSize {
            expected: FONT_DAT_SIZE,
            actual: bytes.len(),
        })?;
    let &[b0, b1, b2, b3] = slice else {
        return Err(FontError::InvalidSize {
            expected: FONT_DAT_SIZE,
            actual: bytes.len(),
        });
    };
    *offset += 4;
    Ok(f32::from_le_bytes([b0, b1, b2, b3]))
}

fn read_c_string(bytes: &[u8], offset: &mut usize, len: usize) -> Result<String, FontError> {
    let slice = bytes
        .get(*offset..*offset + len)
        .ok_or(FontError::InvalidSize {
            expected: FONT_DAT_SIZE,
            actual: bytes.len(),
        })?;
    *offset += len;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(len);
    Ok(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn f64_to_f32(v: f64) -> f32 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "matches C narrowing from double/int arithmetic to float"
    )]
    {
        v as f32
    }
}

impl FontInfo {
    /// Parses a binary `fontImage_*.dat` buffer (`RE_RegisterFont`).
    ///
    /// # Errors
    ///
    /// Returns [`FontError::InvalidSize`] if `bytes.len()` does not equal `20548`.
    pub fn from_dat_bytes(bytes: &[u8]) -> Result<Self, FontError> {
        if bytes.len() != FONT_DAT_SIZE {
            return Err(FontError::InvalidSize {
                expected: FONT_DAT_SIZE,
                actual: bytes.len(),
            });
        }

        let mut offset = 0;
        let mut glyphs = Vec::with_capacity(GLYPHS_PER_FONT);

        for _ in 0..GLYPHS_PER_FONT {
            let height = read_i32_le(bytes, &mut offset)?;
            let top = read_i32_le(bytes, &mut offset)?;
            let bottom = read_i32_le(bytes, &mut offset)?;
            let pitch = read_i32_le(bytes, &mut offset)?;
            let x_skip = read_i32_le(bytes, &mut offset)?;
            let image_width = read_i32_le(bytes, &mut offset)?;
            let image_height = read_i32_le(bytes, &mut offset)?;
            let s = read_f32_le(bytes, &mut offset)?;
            let t = read_f32_le(bytes, &mut offset)?;
            let s2 = read_f32_le(bytes, &mut offset)?;
            let t2 = read_f32_le(bytes, &mut offset)?;
            let _glyph_handle = read_i32_le(bytes, &mut offset)?;
            let glyph_shader_name = read_c_string(bytes, &mut offset, SHADER_NAME_LEN)?;

            glyphs.push(GlyphInfo {
                height,
                top,
                bottom,
                pitch,
                x_skip,
                image_width,
                image_height,
                s,
                t,
                s2,
                t2,
                glyph_shader_name,
            });
        }

        let glyph_scale = read_f32_le(bytes, &mut offset)?;
        let name = read_c_string(bytes, &mut offset, FONT_NAME_LEN)?;

        Ok(Self {
            glyphs,
            glyph_scale,
            name,
        })
    }

    /// Measures the rendered width of `text` at `scale`, skipping Q3 `^X` color escapes
    /// (`CG_Text_Width` / `UI_Text_Width`).
    pub fn measure_text_width(&self, text: &str, scale: f32) -> f32 {
        let bytes = text.as_bytes();
        let mut total_x_skip = 0.0_f64;
        let mut i = 0;

        while i < bytes.len() {
            if q_is_color_string(Some(&bytes[i..])) {
                i += 2;
                continue;
            }
            if let Some(glyph) = self.glyphs.get(usize::from(bytes[i])) {
                total_x_skip += f64::from(glyph.x_skip);
            }
            i += 1;
        }

        let use_scale = f64::from(scale) * f64::from(self.glyph_scale);
        f64_to_f32(total_x_skip * use_scale)
    }
}
