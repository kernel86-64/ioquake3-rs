//! Minimal MD3 frame-bounds and attachment-tag parser for `UI_R_MODELBOUNDS`
//! and `UI_CM_LERPTAG` inside `vm/ui.qvm`.
//!
//! Mirrors `R_LoadMD3`, `R_GetTag`, `R_LerpTag`, and `R_ModelBounds`
//! (`code/renderergl1/tr_model.c`) without pulling the full renderer crate into
//! `ioq3-q3ui`.

use ioq3_qcommon::q_math::vector_normalize;

/// MD3 little-endian magic (`"IDP3"`).
const MD3_IDENT: i32 = 0x3350_4449;
/// MD3 format version.
const MD3_VERSION: i32 = 15;
/// `MAX_QPATH` string field width in MD3 headers and tags.
const MAX_QPATH: usize = 64;
/// Byte size of `md3Header_t`.
const MD3_HEADER_SIZE: usize = 108;
/// Byte size of `md3Frame_t`.
const MD3_FRAME_SIZE: usize = 56;
/// Byte size of `md3Tag_t`.
const MD3_TAG_SIZE: usize = 112;

/// Single MD3 attachment tag (`md3Tag_t`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiMd3Tag {
    pub name: String,
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
}

/// Parsed MD3 per-frame bounds and attachment tags used by the UI VM host.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiMd3Data {
    frame_bounds: Vec<([f32; 3], [f32; 3])>,
    num_tags: usize,
    tags: Vec<UiMd3Tag>,
}

impl UiMd3Data {
    /// Parse frame bounds and tags from raw `.md3` bytes.
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < MD3_HEADER_SIZE {
            return None;
        }
        if read_le_i32(bytes, 0)? != MD3_IDENT || read_le_i32(bytes, 4)? != MD3_VERSION {
            return None;
        }
        let num_frames = usize::try_from(read_le_i32(bytes, 76)?).ok()?;
        if num_frames == 0 {
            return None;
        }
        let num_tags = usize::try_from(read_le_i32(bytes, 80)?).ok()?;
        let ofs_frames = usize::try_from(read_le_i32(bytes, 92)?).ok()?;
        let ofs_tags = usize::try_from(read_le_i32(bytes, 96)?).ok()?;

        let frames_end = ofs_frames.checked_add(num_frames.checked_mul(MD3_FRAME_SIZE)?)?;
        if frames_end > bytes.len() {
            return None;
        }
        let mut frame_bounds = Vec::with_capacity(num_frames);
        for idx in 0..num_frames {
            let base = ofs_frames + idx * MD3_FRAME_SIZE;
            let mins = read_le_vec3(bytes, base)?;
            let maxs = read_le_vec3(bytes, base + 12)?;
            frame_bounds.push((mins, maxs));
        }

        let total_tags = num_frames.checked_mul(num_tags)?;
        let tags_end = ofs_tags.checked_add(total_tags.checked_mul(MD3_TAG_SIZE)?)?;
        if tags_end > bytes.len() {
            return None;
        }
        let mut tags = Vec::with_capacity(total_tags);
        for idx in 0..total_tags {
            let base = ofs_tags + idx * MD3_TAG_SIZE;
            let name = read_c_string(bytes, base, MAX_QPATH)?;
            let origin = read_le_vec3(bytes, base + 64)?;
            let axis = [
                read_le_vec3(bytes, base + 76)?,
                read_le_vec3(bytes, base + 88)?,
                read_le_vec3(bytes, base + 100)?,
            ];
            tags.push(UiMd3Tag { name, origin, axis });
        }

        Some(Self {
            frame_bounds,
            num_tags,
            tags,
        })
    }

    /// Return frame-0 `(mins, maxs)` bounding box (`R_ModelBounds`).
    pub(crate) fn model_bounds(&self) -> ([f32; 3], [f32; 3]) {
        self.frame_bounds
            .first()
            .copied()
            .unwrap_or(([0.0; 3], [0.0; 3]))
    }

    /// Interpolate a named attachment tag between `start_frame` and `end_frame` (`R_LerpTag`).
    pub(crate) fn lerp_tag(
        &self,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<([f32; 3], [[f32; 3]; 3])> {
        let start = self.get_tag(start_frame, tag_name)?;
        let end = self.get_tag(end_frame, tag_name)?;

        let front_lerp = frac;
        let back_lerp = 1.0 - frac;

        let mut origin = [0.0_f32; 3];
        let mut axis = [[0.0_f32; 3]; 3];
        for i in 0..3 {
            origin[i] = start.origin[i].mul_add(back_lerp, end.origin[i] * front_lerp);
            axis[0][i] = start.axis[0][i].mul_add(back_lerp, end.axis[0][i] * front_lerp);
            axis[1][i] = start.axis[1][i].mul_add(back_lerp, end.axis[1][i] * front_lerp);
            axis[2][i] = start.axis[2][i].mul_add(back_lerp, end.axis[2][i] * front_lerp);
        }

        vector_normalize(&mut axis[0]);
        vector_normalize(&mut axis[1]);
        vector_normalize(&mut axis[2]);

        Some((origin, axis))
    }

    fn get_tag(&self, frame: i32, tag_name: &str) -> Option<&UiMd3Tag> {
        let num_frames = self.frame_bounds.len();
        if num_frames == 0 || self.num_tags == 0 {
            return None;
        }
        let clamped = if frame < 0 {
            0
        } else {
            usize::try_from(frame)
                .unwrap_or(num_frames - 1)
                .min(num_frames - 1)
        };
        let start = clamped.checked_mul(self.num_tags)?;
        let end = start.checked_add(self.num_tags)?;
        self.tags
            .get(start..end)?
            .iter()
            .find(|tag| tag.name == tag_name)
    }
}

fn read_le_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_le_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_le_vec3(bytes: &[u8], offset: usize) -> Option<[f32; 3]> {
    Some([
        read_le_f32(bytes, offset)?,
        read_le_f32(bytes, offset.checked_add(4)?)?,
        read_le_f32(bytes, offset.checked_add(8)?)?,
    ])
}

fn read_c_string(bytes: &[u8], offset: usize, max_len: usize) -> Option<String> {
    let slice = bytes.get(offset..offset.checked_add(max_len)?)?;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}
