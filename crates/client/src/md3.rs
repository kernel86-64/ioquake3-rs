//! Minimal Quake III MD3 model parser for static frame rendering.

use std::fmt;

const MD3_IDENT: u32 = 0x3350_4449;
const MD3_VERSION: i32 = 15;
const HEADER_SIZE: usize = 108;
const FRAME_SIZE: usize = 56;
const SURFACE_SIZE: usize = 108;
const SHADER_SIZE: usize = 68;
const TRIANGLE_SIZE: usize = 12;
const ST_SIZE: usize = 8;
const XYZ_NORMAL_SIZE: usize = 8;
const TAG_SIZE: usize = 112;
const NAME_LEN: usize = 64;
const MAX_SURFACES: usize = 256;
const MAX_VERTS: usize = 65_536;
const MAX_TRIANGLES: usize = 65_536;
const MD3_XYZ_SCALE: f32 = 1.0 / 64.0;

/// MD3 parsing error.
#[derive(Debug)]
pub(crate) struct Md3Error(String);

impl fmt::Display for Md3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Md3Error {}

fn err<T>(message: impl Into<String>) -> Result<T, Md3Error> {
    Err(Md3Error(message.into()))
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_i16(data: &[u8], offset: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(i16::from_le_bytes(bytes))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_i32(data: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}

fn read_f32(data: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_bits(read_u32(data, offset)?))
}

fn read_vec3(data: &[u8], offset: usize) -> Option<[f32; 3]> {
    Some([
        read_f32(data, offset)?,
        read_f32(data, offset.checked_add(4)?)?,
        read_f32(data, offset.checked_add(8)?)?,
    ])
}

fn read_name(data: &[u8], offset: usize, length: usize) -> Option<String> {
    let raw = data.get(offset..offset.checked_add(length)?)?;
    let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
    Some(String::from_utf8_lossy(&raw[..end]).into_owned())
}

fn required<T>(value: Option<T>, field: &str) -> Result<T, Md3Error> {
    value.ok_or_else(|| Md3Error(format!("truncated MD3 {field}")))
}

fn count_from_i32(value: i32, field: &str) -> Result<usize, Md3Error> {
    usize::try_from(value)
        .map_err(|error| Md3Error(format!("invalid MD3 {field} {value}: {error}")))
}

fn subtable_start(
    data_len: usize,
    surface_offset: usize,
    relative_offset: usize,
    entry_size: usize,
    count: usize,
    what: &str,
) -> Result<usize, Md3Error> {
    if relative_offset < SURFACE_SIZE {
        return err(format!("invalid MD3 {what} offset: {relative_offset}"));
    }
    let bytes = count
        .checked_mul(entry_size)
        .ok_or_else(|| Md3Error(format!("MD3 {what} size overflow")))?;
    let start = surface_offset
        .checked_add(relative_offset)
        .ok_or_else(|| Md3Error(format!("MD3 {what} offset overflow")))?;
    let end = start
        .checked_add(bytes)
        .ok_or_else(|| Md3Error(format!("MD3 {what} range overflow")))?;
    if end > data_len {
        return err(format!("MD3 {what} out of range"));
    }
    Ok(start)
}

/// One renderable MD3 surface from frame 0.
#[derive(Clone, Debug)]
pub(crate) struct Md3Surface {
    pub name: String,
    pub shader: String,
    pub positions: Vec<[f32; 3]>,
    pub texcoords: Vec<[f32; 2]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

/// Parsed MD3 model with static frame 0 geometry.
#[derive(Clone, Debug)]
pub(crate) struct Md3Model {
    pub name: String,
    pub frame_count: usize,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub radius: f32,
    pub surfaces: Vec<Md3Surface>,
}

struct FrameInfo {
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
    radius: f32,
}

struct VertexData {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
}

struct SurfaceHeader {
    name: String,
    surface_frames: usize,
    shader_count: usize,
    vertex_count: usize,
    triangle_count: usize,
    ofs_triangles: usize,
    ofs_shaders: usize,
    ofs_st: usize,
    ofs_xyz_normals: usize,
    ofs_end: usize,
}

fn parse_frame(data: &[u8], offset: usize) -> Result<FrameInfo, Md3Error> {
    let bounds_min = required(read_vec3(data, offset), "frame bounds")?;
    let bounds_max_offset = offset
        .checked_add(12)
        .ok_or_else(|| Md3Error("MD3 frame offset overflow".to_string()))?;
    let bounds_max = required(read_vec3(data, bounds_max_offset), "frame bounds")?;
    let radius_offset = offset
        .checked_add(36)
        .ok_or_else(|| Md3Error("MD3 frame offset overflow".to_string()))?;
    let radius = required(read_f32(data, radius_offset), "frame radius")?;
    Ok(FrameInfo {
        bounds_min,
        bounds_max,
        radius,
    })
}

fn parse_surface_header(data: &[u8], offset: usize) -> Result<SurfaceHeader, Md3Error> {
    let ident = required(read_u32(data, offset), "surface magic")?;
    if ident != MD3_IDENT {
        return err(format!("invalid MD3 surface magic {ident:#x}"));
    }
    let name_offset = offset
        .checked_add(4)
        .ok_or_else(|| Md3Error("MD3 surface offset overflow".to_string()))?;
    let name =
        required(read_name(data, name_offset, NAME_LEN), "surface name")?.to_ascii_lowercase();
    let surface_frames = count_from_i32(
        required(read_i32(data, offset + 72), "surface frame count")?,
        "surface frame count",
    )?;
    if surface_frames == 0 {
        return err("MD3 surface has no frames");
    }
    let shader_count = count_from_i32(
        required(read_i32(data, offset + 76), "surface shader count")?,
        "surface shader count",
    )?;
    let vertex_count = count_from_i32(
        required(read_i32(data, offset + 80), "surface vertex count")?,
        "surface vertex count",
    )?;
    if vertex_count == 0 || vertex_count > MAX_VERTS {
        return err(format!("invalid MD3 surface vertex count: {vertex_count}"));
    }
    let triangle_count = count_from_i32(
        required(read_i32(data, offset + 84), "surface triangle count")?,
        "surface triangle count",
    )?;
    if triangle_count == 0 || triangle_count > MAX_TRIANGLES {
        return err(format!(
            "invalid MD3 surface triangle count: {triangle_count}"
        ));
    }
    let ofs_triangles = count_from_i32(
        required(read_i32(data, offset + 88), "triangle offset")?,
        "triangle offset",
    )?;
    let ofs_shaders = count_from_i32(
        required(read_i32(data, offset + 92), "shader offset")?,
        "shader offset",
    )?;
    let ofs_st = count_from_i32(
        required(read_i32(data, offset + 96), "texcoord offset")?,
        "texcoord offset",
    )?;
    let ofs_xyz_normals = count_from_i32(
        required(read_i32(data, offset + 100), "vertex offset")?,
        "vertex offset",
    )?;
    let ofs_end = count_from_i32(
        required(read_i32(data, offset + 104), "surface end offset")?,
        "surface end offset",
    )?;
    if ofs_end < SURFACE_SIZE {
        return err(format!("invalid MD3 surface end offset: {ofs_end}"));
    }
    let surface_end = offset
        .checked_add(ofs_end)
        .ok_or_else(|| Md3Error("MD3 surface end offset overflow".to_string()))?;
    if surface_end > data.len() {
        return err("MD3 surface end out of range");
    }
    Ok(SurfaceHeader {
        name,
        surface_frames,
        shader_count,
        vertex_count,
        triangle_count,
        ofs_triangles,
        ofs_shaders,
        ofs_st,
        ofs_xyz_normals,
        ofs_end,
    })
}

fn read_triangles(
    data: &[u8],
    start: usize,
    count: usize,
    vertex_count: usize,
) -> Result<Vec<u32>, Md3Error> {
    let capacity = count
        .checked_mul(3)
        .ok_or_else(|| Md3Error("MD3 index count overflow".to_string()))?;
    let mut indices = Vec::with_capacity(capacity);
    for triangle in 0..count {
        let base = start + triangle * TRIANGLE_SIZE;
        let i0 = required(read_u32(data, base), "triangle index")?;
        let i1 = required(read_u32(data, base + 4), "triangle index")?;
        let i2 = required(read_u32(data, base + 8), "triangle index")?;
        for index in [i0, i1, i2] {
            if usize::try_from(index).map_or(true, |value| value >= vertex_count) {
                return err(format!("MD3 triangle index {index} out of range"));
            }
        }
        if i0 == i1 || i1 == i2 || i0 == i2 {
            continue;
        }
        indices.extend_from_slice(&[i0, i1, i2]);
    }
    Ok(indices)
}

fn read_texcoords(data: &[u8], start: usize, count: usize) -> Result<Vec<[f32; 2]>, Md3Error> {
    let mut texcoords = Vec::with_capacity(count);
    for vertex in 0..count {
        let base = start + vertex * ST_SIZE;
        let s = required(read_f32(data, base), "texcoord")?;
        let t = required(read_f32(data, base + 4), "texcoord")?;
        texcoords.push([s, t]);
    }
    Ok(texcoords)
}

fn read_vertices(data: &[u8], start: usize, count: usize) -> Result<VertexData, Md3Error> {
    let mut positions = Vec::with_capacity(count);
    let mut normals = Vec::with_capacity(count);
    for vertex in 0..count {
        let base = start + vertex * XYZ_NORMAL_SIZE;
        let x = required(read_i16(data, base), "vertex position")?;
        let y = required(read_i16(data, base + 2), "vertex position")?;
        let z = required(read_i16(data, base + 4), "vertex position")?;
        let normal = required(read_u16(data, base + 6), "vertex normal")?;
        positions.push([
            f32::from(x) * MD3_XYZ_SCALE,
            f32::from(y) * MD3_XYZ_SCALE,
            f32::from(z) * MD3_XYZ_SCALE,
        ]);
        normals.push(crate::md3_normal::decode_normal(normal));
    }
    Ok(VertexData { positions, normals })
}

fn parse_surface(data: &[u8], offset: usize) -> Result<(Md3Surface, usize), Md3Error> {
    let header_end = offset
        .checked_add(SURFACE_SIZE)
        .ok_or_else(|| Md3Error("MD3 surface offset overflow".to_string()))?;
    if header_end > data.len() {
        return err("truncated MD3 surface header");
    }
    let header = parse_surface_header(data, offset)?;
    let shader = if header.shader_count > 0 {
        let shader_start = subtable_start(
            data.len(),
            offset,
            header.ofs_shaders,
            SHADER_SIZE,
            header.shader_count,
            "shader table",
        )?;
        required(read_name(data, shader_start, NAME_LEN), "shader name")?
    } else {
        String::new()
    };
    let triangle_start = subtable_start(
        data.len(),
        offset,
        header.ofs_triangles,
        TRIANGLE_SIZE,
        header.triangle_count,
        "triangle table",
    )?;
    let st_start = subtable_start(
        data.len(),
        offset,
        header.ofs_st,
        ST_SIZE,
        header.vertex_count,
        "texcoord table",
    )?;
    let xyz_count = header
        .vertex_count
        .checked_mul(header.surface_frames)
        .ok_or_else(|| Md3Error("MD3 vertex table size overflow".to_string()))?;
    let xyz_start = subtable_start(
        data.len(),
        offset,
        header.ofs_xyz_normals,
        XYZ_NORMAL_SIZE,
        xyz_count,
        "vertex table",
    )?;
    let indices = read_triangles(
        data,
        triangle_start,
        header.triangle_count,
        header.vertex_count,
    )?;
    let texcoords = read_texcoords(data, st_start, header.vertex_count)?;
    let vertices = read_vertices(data, xyz_start, header.vertex_count)?;
    Ok((
        Md3Surface {
            name: header.name,
            shader,
            positions: vertices.positions,
            texcoords,
            normals: vertices.normals,
            indices,
        },
        header.ofs_end,
    ))
}

/// Parse an MD3 model, extracting static frame 0 geometry for every surface.
pub(crate) fn parse(data: &[u8]) -> Result<Md3Model, Md3Error> {
    if data.len() < HEADER_SIZE {
        return err("MD3 file too small");
    }
    let ident = required(read_u32(data, 0), "magic")?;
    if ident != MD3_IDENT {
        return err(format!("invalid MD3 magic {ident:#x}"));
    }
    let version = required(read_i32(data, 4), "version")?;
    if version != MD3_VERSION {
        return err(format!("unsupported MD3 version {version}"));
    }
    let name = required(read_name(data, 8, NAME_LEN), "model name")?;
    let frame_count = count_from_i32(required(read_i32(data, 76), "frame count")?, "frame count")?;
    if frame_count == 0 {
        return err("MD3 model has no frames");
    }
    let tag_count = count_from_i32(required(read_i32(data, 80), "tag count")?, "tag count")?;
    let surface_count = count_from_i32(
        required(read_i32(data, 84), "surface count")?,
        "surface count",
    )?;
    if surface_count > MAX_SURFACES {
        return err(format!("MD3 model has too many surfaces: {surface_count}"));
    }
    let _skin_count = count_from_i32(required(read_i32(data, 88), "skin count")?, "skin count")?;
    let ofs_frames = count_from_i32(
        required(read_i32(data, 92), "frame offset")?,
        "frame offset",
    )?;
    let ofs_tags = count_from_i32(required(read_i32(data, 96), "tag offset")?, "tag offset")?;
    let ofs_surfaces = count_from_i32(
        required(read_i32(data, 100), "surface offset")?,
        "surface offset",
    )?;
    let ofs_end = count_from_i32(required(read_i32(data, 104), "end offset")?, "end offset")?;
    if ofs_end < HEADER_SIZE || ofs_end > data.len() {
        return err(format!("MD3 end offset out of range: {ofs_end}"));
    }
    if ofs_frames < HEADER_SIZE {
        return err(format!("invalid MD3 frame offset: {ofs_frames}"));
    }
    let frame_bytes = frame_count
        .checked_mul(FRAME_SIZE)
        .ok_or_else(|| Md3Error("MD3 frame table size overflow".to_string()))?;
    let frames_end = ofs_frames
        .checked_add(frame_bytes)
        .ok_or_else(|| Md3Error("MD3 frame table offset overflow".to_string()))?;
    if frames_end > data.len() {
        return err("MD3 frame data out of range");
    }
    if tag_count > 0 {
        let tag_entries = tag_count
            .checked_mul(frame_count)
            .ok_or_else(|| Md3Error("MD3 tag table size overflow".to_string()))?;
        let tag_bytes = tag_entries
            .checked_mul(TAG_SIZE)
            .ok_or_else(|| Md3Error("MD3 tag table size overflow".to_string()))?;
        let tags_end = ofs_tags
            .checked_add(tag_bytes)
            .ok_or_else(|| Md3Error("MD3 tag table offset overflow".to_string()))?;
        if ofs_tags < HEADER_SIZE || tags_end > data.len() {
            return err("MD3 tag data out of range");
        }
    }
    let frame = parse_frame(data, ofs_frames)?;
    if surface_count > 0 && ofs_surfaces < HEADER_SIZE {
        return err(format!("invalid MD3 surface offset: {ofs_surfaces}"));
    }
    let mut surfaces = Vec::with_capacity(surface_count);
    let mut surface_offset = ofs_surfaces;
    for _ in 0..surface_count {
        let (surface, surface_size) = parse_surface(data, surface_offset)?;
        surfaces.push(surface);
        surface_offset = surface_offset
            .checked_add(surface_size)
            .ok_or_else(|| Md3Error("MD3 surface chain offset overflow".to_string()))?;
        if surface_offset > data.len() {
            return err("MD3 surface chain extends past end of file");
        }
    }
    Ok(Md3Model {
        name,
        frame_count,
        bounds_min: frame.bounds_min,
        bounds_max: frame.bounds_max,
        radius: frame.radius,
        surfaces,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use super::{HEADER_SIZE, MD3_IDENT, MD3_VERSION, Md3Model, parse};

    const HEADER_NUM_FRAMES: usize = 76;
    const SURFACE_OFS: usize = 164;
    const SURFACE_OFS_END: usize = SURFACE_OFS + 104;
    const SURFACE_TRIANGLE_INDEX: usize = SURFACE_OFS + 108;

    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_i32(out: &mut Vec<u8>, value: i32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_i16(out: &mut Vec<u8>, value: i16) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_f32(out: &mut Vec<u8>, value: f32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_name(out: &mut Vec<u8>, name: &str, length: usize) {
        let bytes = name.as_bytes();
        let copy_len = bytes.len().min(length);
        out.extend_from_slice(&bytes[..copy_len]);
        for _ in copy_len..length {
            out.push(0);
        }
    }

    fn build_minimal_md3() -> Vec<u8> {
        let mut data = Vec::new();
        push_u32(&mut data, MD3_IDENT);
        push_i32(&mut data, MD3_VERSION);
        push_name(&mut data, "models/test.md3", 64);
        push_i32(&mut data, 0);
        push_i32(&mut data, 1);
        push_i32(&mut data, 0);
        push_i32(&mut data, 1);
        push_i32(&mut data, 0);
        push_i32(&mut data, 108);
        push_i32(&mut data, 164);
        push_i32(&mut data, 164);
        push_i32(&mut data, 400);
        assert_eq!(data.len(), HEADER_SIZE, "synthetic MD3 header size");

        push_f32(&mut data, -1.0);
        push_f32(&mut data, -2.0);
        push_f32(&mut data, -3.0);
        push_f32(&mut data, 2.0);
        push_f32(&mut data, 4.0);
        push_f32(&mut data, 8.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 5.0);
        push_name(&mut data, "frame0", 16);
        assert_eq!(data.len(), SURFACE_OFS, "synthetic MD3 frame size");

        push_u32(&mut data, MD3_IDENT);
        push_name(&mut data, "Test_Surface", 64);
        push_i32(&mut data, 0);
        push_i32(&mut data, 1);
        push_i32(&mut data, 1);
        push_i32(&mut data, 3);
        push_i32(&mut data, 1);
        push_i32(&mut data, 108);
        push_i32(&mut data, 120);
        push_i32(&mut data, 188);
        push_i32(&mut data, 212);
        push_i32(&mut data, 236);
        assert_eq!(data.len(), 272, "synthetic MD3 surface header size");

        push_u32(&mut data, 0);
        push_u32(&mut data, 1);
        push_u32(&mut data, 2);
        push_name(&mut data, "models/test.tga", 64);
        push_i32(&mut data, 0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 1.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 0.0);
        push_f32(&mut data, 1.0);
        for (x, y, z, normal) in [
            (64_i16, 0_i16, 0_i16, 0_i16),
            (0_i16, 64_i16, 0_i16, 0_i16),
            (0_i16, 0_i16, -64_i16, 0_i16),
        ] {
            push_i16(&mut data, x);
            push_i16(&mut data, y);
            push_i16(&mut data, z);
            push_i16(&mut data, normal);
        }
        assert_eq!(data.len(), 400, "synthetic MD3 file size");
        data
    }

    fn write_i32(data: &mut [u8], offset: usize, value: i32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn expect_err(data: &[u8], what: &str) {
        assert!(parse(data).is_err(), "expected MD3 parse error: {what}");
    }

    fn assert_vec3(actual: [f32; 3], expected: [f32; 3], what: &str) {
        for (index, (a, b)) in actual.into_iter().zip(expected).enumerate() {
            assert!(
                (a - b).abs() < 1.0e-6,
                "{what}[{index}] mismatch: {actual:?} != {expected:?}"
            );
        }
    }

    fn assert_vec2(actual: [f32; 2], expected: [f32; 2], what: &str) {
        for (index, (a, b)) in actual.into_iter().zip(expected).enumerate() {
            assert!(
                (a - b).abs() < 1.0e-6,
                "{what}[{index}] mismatch: {actual:?} != {expected:?}"
            );
        }
    }

    #[test]
    fn parses_minimal_md3() {
        let model = parse(&build_minimal_md3()).expect("parse minimal MD3");
        assert_eq!(model.name, "models/test.md3");
        assert_eq!(model.frame_count, 1);
        assert_vec3(model.bounds_min, [-1.0, -2.0, -3.0], "bounds_min");
        assert_vec3(model.bounds_max, [2.0, 4.0, 8.0], "bounds_max");
        assert!(
            (model.radius - 5.0).abs() < 1.0e-6,
            "radius mismatch: {}",
            model.radius
        );
        assert_eq!(model.surfaces.len(), 1, "surface count");

        let surface = &model.surfaces[0];
        assert_eq!(surface.name, "test_surface");
        assert_eq!(surface.shader, "models/test.tga");
        assert_eq!(surface.positions.len(), 3, "position count");
        assert_vec3(surface.positions[0], [1.0, 0.0, 0.0], "position 0");
        assert_vec3(surface.positions[1], [0.0, 1.0, 0.0], "position 1");
        assert_vec3(surface.positions[2], [0.0, 0.0, -1.0], "position 2");
        assert_eq!(surface.texcoords.len(), 3, "texcoord count");
        assert_vec2(surface.texcoords[0], [0.0, 0.0], "texcoord 0");
        assert_vec2(surface.texcoords[1], [1.0, 0.0], "texcoord 1");
        assert_vec2(surface.texcoords[2], [0.0, 1.0], "texcoord 2");
        assert_eq!(surface.normals.len(), 3, "normal count");
        for (index, normal) in surface.normals.iter().enumerate() {
            assert_vec3(*normal, [0.0, 0.0, 1.0], &format!("normal {index}"));
        }
        assert_eq!(surface.indices, vec![0, 1, 2]);
    }

    #[test]
    fn rejects_invalid_md3_headers() {
        let mut data = build_minimal_md3();
        data[0..4].copy_from_slice(b"IDP4");
        expect_err(&data, "wrong magic");

        let mut data = build_minimal_md3();
        write_i32(&mut data, 4, 14);
        expect_err(&data, "wrong version");

        let data = build_minimal_md3();
        expect_err(&data[..100], "truncated header");

        let mut data = build_minimal_md3();
        write_i32(&mut data, HEADER_NUM_FRAMES, 0);
        expect_err(&data, "zero frames");
    }

    #[test]
    fn rejects_invalid_surfaces_and_indices() {
        let mut data = build_minimal_md3();
        write_u32(&mut data, SURFACE_TRIANGLE_INDEX, 3);
        expect_err(&data, "out-of-range triangle index");

        let mut data = build_minimal_md3();
        write_i32(&mut data, SURFACE_OFS_END, 0);
        expect_err(&data, "zero surface end offset");

        let mut data = build_minimal_md3();
        write_i32(&mut data, SURFACE_OFS_END, 1000);
        expect_err(&data, "surface end past eof");

        let data = build_minimal_md3();
        expect_err(&data[..300], "truncated surface data");
    }

    #[test]
    fn skips_degenerate_triangles() {
        let mut data = build_minimal_md3();
        write_u32(&mut data, SURFACE_TRIANGLE_INDEX + 4, 0);
        let model = parse(&data).expect("parse MD3 with degenerate triangle");
        assert!(
            model.surfaces[0].indices.is_empty(),
            "degenerate triangle should be skipped"
        );
    }

    fn load_asset_model(paks: &PakSet, path: &str) -> Md3Model {
        let bytes = paks
            .read_file(path)
            .expect("read MD3 from pak set")
            .expect("MD3 asset present in pak set");
        parse(&bytes).expect("parse MD3 asset")
    }

    fn assert_model_surfaces_valid(model: &Md3Model, label: &str) {
        for (surface_index, surface) in model.surfaces.iter().enumerate() {
            assert_eq!(
                surface.positions.len(),
                surface.texcoords.len(),
                "{label} surface {surface_index} texcoord count"
            );
            assert_eq!(
                surface.positions.len(),
                surface.normals.len(),
                "{label} surface {surface_index} normal count"
            );
            for (vertex, texcoord) in surface.texcoords.iter().enumerate() {
                assert!(
                    texcoord.iter().all(|component| component.is_finite()),
                    "{label} surface {surface_index} texcoord {vertex} is not finite"
                );
            }
            for (vertex, normal) in surface.normals.iter().enumerate() {
                assert!(
                    normal.iter().all(|component| component.is_finite()),
                    "{label} surface {surface_index} normal {vertex} is not finite"
                );
                let length = normal
                    .iter()
                    .map(|component| component * component)
                    .sum::<f32>()
                    .sqrt();
                assert!(
                    (length - 1.0).abs() < 0.01,
                    "{label} surface {surface_index} normal {vertex} is not unit length: {normal:?}"
                );
            }
            assert!(
                surface.indices.iter().all(|&index| {
                    usize::try_from(index).is_ok_and(|index| index < surface.positions.len())
                }),
                "{label} surface {surface_index} has an out-of-range vertex index"
            );
        }
    }

    #[test]
    fn parses_real_md3_models() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping real MD3 asset test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let plasma = load_asset_model(&paks, "models/weapons2/plasma/plasma.md3");
        assert!(
            !plasma.surfaces.is_empty(),
            "plasma.md3 should have at least one surface"
        );
        let plasma_vertices: usize = plasma
            .surfaces
            .iter()
            .map(|surface| surface.positions.len())
            .sum();
        let plasma_indices: usize = plasma
            .surfaces
            .iter()
            .map(|surface| surface.indices.len())
            .sum();
        assert!(
            plasma_vertices > 0,
            "plasma.md3 should have vertices, got {plasma_vertices}"
        );
        assert!(
            plasma_indices > 0,
            "plasma.md3 should have triangle indices, got {plasma_indices}"
        );
        assert_model_surfaces_valid(&plasma, "plasma");

        let banner = load_asset_model(&paks, "models/mapobjects/banner/banner5.md3");
        assert!(
            !banner.surfaces.is_empty(),
            "banner5.md3 should have surfaces"
        );
        let banner_vertices: usize = banner
            .surfaces
            .iter()
            .map(|surface| surface.positions.len())
            .sum();
        assert!(
            banner_vertices > 0,
            "banner5.md3 should have vertices, got {banner_vertices}"
        );
        assert_model_surfaces_valid(&banner, "banner");
    }
}
