//! Multi-frame MD3 models, `LerpTag`, and skins (`tr_model.c`, `tr_mesh.c`).

use std::fmt;
use std::sync::LazyLock;

use ioq3_qcommon::q_math::vector_normalize;

use crate::types::{Orientation, RF_WRAP_FRAMES};

/// MD3 file magic (`"IDP3"` in little-endian: `('3' << 24) + ('P' << 16) + ('D' << 8) + 'I'`).
pub const MD3_IDENT: i32 = 0x3350_4449;
/// MD3 format version.
pub const MD3_VERSION: i32 = 15;
/// Scale factor for compressed MD3 `i16` vertex coordinates (`1.0 / 64.0`).
pub const MD3_XYZ_SCALE: f32 = 1.0 / 64.0;

/// Maximum `MAX_QPATH` string length in MD3 headers/tags/surfaces/shaders.
const MAX_QPATH: usize = 64;
/// Size of `md3Header_t` in bytes.
const MD3_HEADER_SIZE: usize = 108;
/// Size of `md3Frame_t` in bytes.
const MD3_FRAME_SIZE: usize = 56;
/// Size of `md3Tag_t` in bytes.
const MD3_TAG_SIZE: usize = 112;
/// Size of `md3Surface_t` in bytes.
const MD3_SURFACE_HEADER_SIZE: usize = 108;
/// Size of `md3Shader_t` in bytes.
const MD3_SHADER_SIZE: usize = 68;
/// Size of `md3Triangle_t` in bytes.
const MD3_TRIANGLE_SIZE: usize = 12;
/// Size of `md3St_t` in bytes.
const MD3_ST_SIZE: usize = 8;
/// Size of `md3XyzNormal_t` in bytes.
const MD3_XYZ_NORMAL_SIZE: usize = 8;

const FUNCTABLE_SIZE: usize = 1024;
const FUNCTABLE_MASK: usize = FUNCTABLE_SIZE - 1;
const FUNCTABLE_QUARTER: usize = FUNCTABLE_SIZE / 4;
const LAT_LNG_SCALE: usize = FUNCTABLE_SIZE / 256;

/// Precomputed `tr.sinTable` from `R_Init` (`tr_init.c`) for bit-exact normal decoding.
static SIN_TABLE: LazyLock<[f32; FUNCTABLE_SIZE]> = LazyLock::new(|| {
    let mut table = [0.0_f32; FUNCTABLE_SIZE];
    for (i, slot) in table.iter_mut().enumerate() {
        let idx = u16::try_from(i).unwrap_or(0);
        let deg = f32::from(idx) * 360.0 / 1023.0;
        *slot = deg.to_radians().sin();
    }
    table
});

/// Errors returned when parsing an MD3 binary buffer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelError {
    /// Input buffer is too small to contain the expected header or section.
    UnexpectedEof { context: &'static str },
    /// Header magic does not match `IDP3`.
    InvalidMagic { found: i32 },
    /// Header version does not match `MD3_VERSION` (15).
    UnsupportedVersion { found: i32 },
    /// Model has zero frames or negative counts.
    InvalidCount { field: &'static str, value: i32 },
    /// An offset or size in the MD3 file is out of bounds.
    OutOfBounds { context: &'static str },
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof { context } => write!(f, "unexpected EOF while reading {context}"),
            Self::InvalidMagic { found } => write!(f, "invalid MD3 magic: {found:#010x}"),
            Self::UnsupportedVersion { found } => write!(f, "unsupported MD3 version: {found}"),
            Self::InvalidCount { field, value } => write!(f, "invalid MD3 {field}: {value}"),
            Self::OutOfBounds { context } => write!(f, "MD3 {context} out of bounds"),
        }
    }
}

impl std::error::Error for ModelError {}

/// Per-frame bounding box and local origin (`md3Frame_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct Md3Frame {
    pub bounds: [[f32; 3]; 2],
    pub local_origin: [f32; 3],
    pub radius: f32,
    pub name: String,
}

/// Attachment tag for a single frame (`md3Tag_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct Md3Tag {
    pub name: String,
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
}

/// Surface shader reference (`md3Shader_t`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Md3Shader {
    pub name: String,
    pub shader_index: i32,
}

/// Compressed vertex position and lat-lng normal (`md3XyzNormal_t`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Md3XyzNormal {
    pub xyz: [i16; 3],
    pub normal: u16,
}

/// Single MD3 mesh surface (`md3Surface_t`) with all animation frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Md3Surface {
    pub name: String,
    pub flags: i32,
    pub num_frames: usize,
    pub shaders: Vec<Md3Shader>,
    pub triangles: Vec<[u32; 3]>,
    pub tex_coords: Vec<[f32; 2]>,
    pub xyz_normals: Vec<Md3XyzNormal>,
}

/// Parsed MD3 model (`md3Header_t` and all child sections).
#[derive(Clone, Debug, PartialEq)]
pub struct Md3Model {
    pub name: String,
    pub flags: i32,
    pub frames: Vec<Md3Frame>,
    pub num_tags: usize,
    /// Flat array of `frames.len() * num_tags` tags, indexed as `frame * num_tags + tag_idx`.
    pub tags: Vec<Md3Tag>,
    pub surfaces: Vec<Md3Surface>,
}

impl Md3Model {
    /// Parse an MD3 binary buffer (`R_LoadMD3`).
    ///
    /// # Errors
    /// Returns [`ModelError`] if the header magic/version is invalid, counts are
    /// invalid, or any section extends past the buffer bounds.
    pub fn parse(bytes: &[u8]) -> Result<Self, ModelError> {
        if bytes.len() < MD3_HEADER_SIZE {
            return Err(ModelError::UnexpectedEof {
                context: "md3 header",
            });
        }

        let ident = read_i32(bytes, 0)?;
        if ident != MD3_IDENT {
            return Err(ModelError::InvalidMagic { found: ident });
        }

        let version = read_i32(bytes, 4)?;
        if version != MD3_VERSION {
            return Err(ModelError::UnsupportedVersion { found: version });
        }

        let name = read_c_string(bytes, 8, MAX_QPATH)?;
        let flags = read_i32(bytes, 72)?;
        let num_frames = read_positive_count(bytes, 76, "numFrames")?;
        let num_tags = read_nonneg_count(bytes, 80, "numTags")?;
        let num_surfaces = read_nonneg_count(bytes, 84, "numSurfaces")?;
        // bytes[88..92] is numSkins (unused by R_LoadMD3)
        let ofs_frames = read_offset(bytes, 92, "ofsFrames")?;
        let ofs_tags = read_offset(bytes, 96, "ofsTags")?;
        let ofs_surfaces = read_offset(bytes, 100, "ofsSurfaces")?;

        let frames = parse_frames(bytes, ofs_frames, num_frames)?;
        let total_tags = num_frames
            .checked_mul(num_tags)
            .ok_or(ModelError::OutOfBounds {
                context: "tag count overflow",
            })?;
        let tags = parse_tags(bytes, ofs_tags, total_tags)?;
        let surfaces = parse_surfaces(bytes, ofs_surfaces, num_surfaces)?;

        Ok(Self {
            name,
            flags,
            frames,
            num_tags,
            tags,
            surfaces,
        })
    }

    /// Interpolate a named attachment tag between two frames (`R_LerpTag`).
    ///
    /// Out-of-range frame indices are clamped to `0..self.frames.len()`, matching
    /// `R_GetTag`. Returns `None` if the model has no frames or `tag_name` is
    /// not present in both frames.
    pub fn lerp_tag(
        &self,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<Orientation> {
        let start = self.get_tag(start_frame, tag_name)?;
        let end = self.get_tag(end_frame, tag_name)?;

        let front_lerp = frac;
        let back_lerp = 1.0 - frac;

        let mut origin = [0.0_f32; 3];
        let mut axis = [[0.0_f32; 3]; 3];

        for i in 0..3 {
            origin[i] = start.origin[i] * back_lerp + end.origin[i] * front_lerp;
            axis[0][i] = start.axis[0][i] * back_lerp + end.axis[0][i] * front_lerp;
            axis[1][i] = start.axis[1][i] * back_lerp + end.axis[1][i] * front_lerp;
            axis[2][i] = start.axis[2][i] * back_lerp + end.axis[2][i] * front_lerp;
        }

        vector_normalize(&mut axis[0]);
        vector_normalize(&mut axis[1]);
        vector_normalize(&mut axis[2]);

        Some(Orientation { origin, axis })
    }

    /// Return `(mins, maxs)` bounding box for `frame` (`R_ModelBounds`).
    ///
    /// Out-of-range frame indices are clamped to `0..self.frames.len()`.
    pub fn model_bounds(&self, frame: i32) -> ([f32; 3], [f32; 3]) {
        let Some(idx) = clamp_frame_index(frame, self.frames.len()) else {
            return ([0.0; 3], [0.0; 3]);
        };
        let f = &self.frames[idx];
        (f.bounds[0], f.bounds[1])
    }

    fn get_tag(&self, frame: i32, tag_name: &str) -> Option<&Md3Tag> {
        let frame_idx = clamp_frame_index(frame, self.frames.len())?;
        let start = frame_idx.checked_mul(self.num_tags)?;
        let end = start.checked_add(self.num_tags)?;
        let frame_tags = self.tags.get(start..end)?;
        frame_tags.iter().find(|tag| tag.name == tag_name)
    }
}

/// Decode a compressed 16-bit MD3 lat-lng normal into a unit-ish `[x, y, z]` vector.
pub fn decode_lat_lng_normal(lat_lng: u16) -> [f32; 3] {
    let lat = usize::from((lat_lng >> 8) & 0xff) * LAT_LNG_SCALE;
    let lng = usize::from(lat_lng & 0xff) * LAT_LNG_SCALE;
    let table = &*SIN_TABLE;
    [
        table[(lat + FUNCTABLE_QUARTER) & FUNCTABLE_MASK] * table[lng & FUNCTABLE_MASK],
        table[lat & FUNCTABLE_MASK] * table[lng & FUNCTABLE_MASK],
        table[(lng + FUNCTABLE_QUARTER) & FUNCTABLE_MASK],
    ]
}

/// Resolve a frame index with optional `RF_WRAP_FRAMES` wrapping or clamping (`R_AddMD3Surfaces`).
pub fn resolve_frame_index(frame: i32, num_frames: usize, renderfx: i32) -> Option<usize> {
    if num_frames == 0 {
        return None;
    }
    if (renderfx & RF_WRAP_FRAMES) != 0 {
        let count = i32::try_from(num_frames).ok()?;
        let wrapped = frame.rem_euclid(count);
        usize::try_from(wrapped).ok()
    } else {
        clamp_frame_index(frame, num_frames)
    }
}

/// Interpolate surface vertex positions and normals between `old_frame` and `frame`
/// (`LerpMeshVertexes_scalar`).
///
/// Out-of-range frame indices are clamped to `0..surface.num_frames`.
pub fn lerp_surface_verts(
    surface: &Md3Surface,
    frame: i32,
    old_frame: i32,
    backlerp: f32,
) -> Vec<([f32; 3], [f32; 3])> {
    let num_verts = surface.tex_coords.len();
    if num_verts == 0 || surface.num_frames == 0 {
        return Vec::new();
    }

    let Some(new_idx) = clamp_frame_index(frame, surface.num_frames) else {
        return Vec::new();
    };
    let Some(old_idx) = clamp_frame_index(old_frame, surface.num_frames) else {
        return Vec::new();
    };

    let Some(new_verts) = surface_frame_slice(surface, new_idx, num_verts) else {
        return Vec::new();
    };

    if backlerp == 0.0 {
        return new_verts
            .iter()
            .map(|v| {
                let xyz = [
                    f32::from(v.xyz[0]) * MD3_XYZ_SCALE,
                    f32::from(v.xyz[1]) * MD3_XYZ_SCALE,
                    f32::from(v.xyz[2]) * MD3_XYZ_SCALE,
                ];
                let normal = decode_lat_lng_normal(v.normal);
                (xyz, normal)
            })
            .collect();
    }

    let Some(old_verts) = surface_frame_slice(surface, old_idx, num_verts) else {
        return Vec::new();
    };

    let new_xyz_scale = MD3_XYZ_SCALE * (1.0 - backlerp);
    let old_xyz_scale = MD3_XYZ_SCALE * backlerp;
    let new_normal_scale = 1.0 - backlerp;
    let old_normal_scale = backlerp;

    old_verts
        .iter()
        .zip(new_verts.iter())
        .map(|(old_v, new_v)| {
            let xyz = [
                f32::from(old_v.xyz[0]) * old_xyz_scale + f32::from(new_v.xyz[0]) * new_xyz_scale,
                f32::from(old_v.xyz[1]) * old_xyz_scale + f32::from(new_v.xyz[1]) * new_xyz_scale,
                f32::from(old_v.xyz[2]) * old_xyz_scale + f32::from(new_v.xyz[2]) * new_xyz_scale,
            ];
            let old_n = decode_lat_lng_normal(old_v.normal);
            let new_n = decode_lat_lng_normal(new_v.normal);
            let mut normal = [
                old_n[0] * old_normal_scale + new_n[0] * new_normal_scale,
                old_n[1] * old_normal_scale + new_n[1] * new_normal_scale,
                old_n[2] * old_normal_scale + new_n[2] * new_normal_scale,
            ];
            vector_normalize(&mut normal);
            (xyz, normal)
        })
        .collect()
}

/// Single surface-to-shader entry in a `.skin` file (`skinSurface_t`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkinSurface {
    pub name: String,
    pub shader: String,
}

/// Parsed `.skin` file mapping lowercased surface names to shader paths (`RE_RegisterSkin`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Skin {
    pub surfaces: Vec<SkinSurface>,
}

impl Skin {
    /// Parse `.skin` text, lowercasing surface names and ignoring `tag_*` lines (`RE_RegisterSkin`).
    pub fn parse(text: &str) -> Self {
        let mut surfaces = Vec::new();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((raw_surf, raw_shader)) = line.split_once(',') else {
                continue;
            };
            let surf_name = raw_surf.trim().to_ascii_lowercase();
            if surf_name.is_empty() || surf_name.contains("tag_") {
                continue;
            }
            let shader = raw_shader.trim().to_string();
            surfaces.push(SkinSurface {
                name: surf_name,
                shader,
            });
        }
        Self { surfaces }
    }

    /// Look up the shader name for a surface (case-insensitive).
    pub fn shader_for_surface(&self, surface_name: &str) -> Option<&str> {
        let lower = surface_name.to_ascii_lowercase();
        self.surfaces
            .iter()
            .find(|entry| entry.name == lower)
            .map(|entry| entry.shader.as_str())
    }
}

fn clamp_frame_index(frame: i32, num_frames: usize) -> Option<usize> {
    if num_frames == 0 {
        return None;
    }
    if frame <= 0 {
        return Some(0);
    }
    let idx = usize::try_from(frame).unwrap_or(num_frames - 1);
    Some(idx.min(num_frames - 1))
}

fn surface_frame_slice(
    surface: &Md3Surface,
    frame_idx: usize,
    num_verts: usize,
) -> Option<&[Md3XyzNormal]> {
    let start = frame_idx.checked_mul(num_verts)?;
    let end = start.checked_add(num_verts)?;
    surface.xyz_normals.get(start..end)
}

fn normalize_surface_name(raw: &str) -> String {
    let mut lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() > 2 && bytes[bytes.len() - 2] == b'_' {
        lower.truncate(bytes.len() - 2);
    }
    lower
}

fn parse_frames(
    bytes: &[u8],
    ofs_frames: usize,
    num_frames: usize,
) -> Result<Vec<Md3Frame>, ModelError> {
    let mut frames = Vec::with_capacity(num_frames);
    for i in 0..num_frames {
        let base = ofs_frames
            .checked_add(
                i.checked_mul(MD3_FRAME_SIZE)
                    .ok_or(ModelError::OutOfBounds {
                        context: "frame offset overflow",
                    })?,
            )
            .ok_or(ModelError::OutOfBounds {
                context: "frame offset overflow",
            })?;
        let end = base
            .checked_add(MD3_FRAME_SIZE)
            .ok_or(ModelError::OutOfBounds {
                context: "frame end overflow",
            })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 frames",
            });
        }
        let bounds = [read_vec3(bytes, base)?, read_vec3(bytes, base + 12)?];
        let local_origin = read_vec3(bytes, base + 24)?;
        let radius = read_f32(bytes, base + 36)?;
        let name = read_c_string(bytes, base + 40, 16)?;
        frames.push(Md3Frame {
            bounds,
            local_origin,
            radius,
            name,
        });
    }
    Ok(frames)
}

fn parse_tags(bytes: &[u8], ofs_tags: usize, total_tags: usize) -> Result<Vec<Md3Tag>, ModelError> {
    let mut tags = Vec::with_capacity(total_tags);
    for i in 0..total_tags {
        let base = ofs_tags
            .checked_add(i.checked_mul(MD3_TAG_SIZE).ok_or(ModelError::OutOfBounds {
                context: "tag offset overflow",
            })?)
            .ok_or(ModelError::OutOfBounds {
                context: "tag offset overflow",
            })?;
        let end = base
            .checked_add(MD3_TAG_SIZE)
            .ok_or(ModelError::OutOfBounds {
                context: "tag end overflow",
            })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 tags",
            });
        }
        let name = read_c_string(bytes, base, MAX_QPATH)?;
        let origin = read_vec3(bytes, base + 64)?;
        let axis = [
            read_vec3(bytes, base + 76)?,
            read_vec3(bytes, base + 88)?,
            read_vec3(bytes, base + 100)?,
        ];
        tags.push(Md3Tag { name, origin, axis });
    }
    Ok(tags)
}

fn parse_surfaces(
    bytes: &[u8],
    ofs_surfaces: usize,
    num_surfaces: usize,
) -> Result<Vec<Md3Surface>, ModelError> {
    let mut surfaces = Vec::with_capacity(num_surfaces);
    let mut surf_offset = ofs_surfaces;

    for _ in 0..num_surfaces {
        let header_end =
            surf_offset
                .checked_add(MD3_SURFACE_HEADER_SIZE)
                .ok_or(ModelError::OutOfBounds {
                    context: "surface header",
                })?;
        if header_end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 surface header",
            });
        }

        // ident at +0 (skipped/overwritten with SF_MD3 in C)
        let raw_name = read_c_string(bytes, surf_offset + 4, MAX_QPATH)?;
        let name = normalize_surface_name(&raw_name);
        let flags = read_i32(bytes, surf_offset + 68)?;
        let num_frames = read_nonneg_count(bytes, surf_offset + 72, "surface.numFrames")?;
        let num_shaders = read_nonneg_count(bytes, surf_offset + 76, "surface.numShaders")?;
        let num_verts = read_nonneg_count(bytes, surf_offset + 80, "surface.numVerts")?;
        let num_triangles = read_nonneg_count(bytes, surf_offset + 84, "surface.numTriangles")?;
        let ofs_triangles = read_offset(bytes, surf_offset + 88, "surface.ofsTriangles")?;
        let ofs_shaders = read_offset(bytes, surf_offset + 92, "surface.ofsShaders")?;
        let ofs_st = read_offset(bytes, surf_offset + 96, "surface.ofsSt")?;
        let ofs_xyz_normals = read_offset(bytes, surf_offset + 100, "surface.ofsXyzNormals")?;
        let ofs_end = read_offset(bytes, surf_offset + 104, "surface.ofsEnd")?;

        let shaders = parse_shaders(bytes, surf_offset + ofs_shaders, num_shaders)?;
        let triangles = parse_triangles(bytes, surf_offset + ofs_triangles, num_triangles)?;
        let tex_coords = parse_tex_coords(bytes, surf_offset + ofs_st, num_verts)?;
        let total_xyz = num_verts
            .checked_mul(num_frames)
            .ok_or(ModelError::OutOfBounds {
                context: "surface xyz count overflow",
            })?;
        let xyz_normals = parse_xyz_normals(bytes, surf_offset + ofs_xyz_normals, total_xyz)?;

        surfaces.push(Md3Surface {
            name,
            flags,
            num_frames,
            shaders,
            triangles,
            tex_coords,
            xyz_normals,
        });

        surf_offset = surf_offset
            .checked_add(ofs_end)
            .ok_or(ModelError::OutOfBounds {
                context: "surface ofsEnd overflow",
            })?;
    }

    Ok(surfaces)
}

fn parse_shaders(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<Md3Shader>, ModelError> {
    let mut shaders = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset
            .checked_add(
                i.checked_mul(MD3_SHADER_SIZE)
                    .ok_or(ModelError::OutOfBounds {
                        context: "shader offset",
                    })?,
            )
            .ok_or(ModelError::OutOfBounds {
                context: "shader offset",
            })?;
        let end = base
            .checked_add(MD3_SHADER_SIZE)
            .ok_or(ModelError::OutOfBounds {
                context: "shader end",
            })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 shaders",
            });
        }
        let name = read_c_string(bytes, base, MAX_QPATH)?;
        let shader_index = read_i32(bytes, base + MAX_QPATH)?;
        shaders.push(Md3Shader { name, shader_index });
    }
    Ok(shaders)
}

fn parse_triangles(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<[u32; 3]>, ModelError> {
    let mut tris = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset
            .checked_add(
                i.checked_mul(MD3_TRIANGLE_SIZE)
                    .ok_or(ModelError::OutOfBounds {
                        context: "triangle offset",
                    })?,
            )
            .ok_or(ModelError::OutOfBounds {
                context: "triangle offset",
            })?;
        let end = base
            .checked_add(MD3_TRIANGLE_SIZE)
            .ok_or(ModelError::OutOfBounds {
                context: "triangle end",
            })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 triangles",
            });
        }
        let i0 = read_u32(bytes, base)?;
        let i1 = read_u32(bytes, base + 4)?;
        let i2 = read_u32(bytes, base + 8)?;
        tris.push([i0, i1, i2]);
    }
    Ok(tris)
}

fn parse_tex_coords(
    bytes: &[u8],
    offset: usize,
    count: usize,
) -> Result<Vec<[f32; 2]>, ModelError> {
    let mut sts = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset
            .checked_add(i.checked_mul(MD3_ST_SIZE).ok_or(ModelError::OutOfBounds {
                context: "st offset",
            })?)
            .ok_or(ModelError::OutOfBounds {
                context: "st offset",
            })?;
        let end = base
            .checked_add(MD3_ST_SIZE)
            .ok_or(ModelError::OutOfBounds { context: "st end" })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof { context: "md3 st" });
        }
        let s = read_f32(bytes, base)?;
        let t = read_f32(bytes, base + 4)?;
        sts.push([s, t]);
    }
    Ok(sts)
}

fn parse_xyz_normals(
    bytes: &[u8],
    offset: usize,
    count: usize,
) -> Result<Vec<Md3XyzNormal>, ModelError> {
    let mut verts = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset
            .checked_add(
                i.checked_mul(MD3_XYZ_NORMAL_SIZE)
                    .ok_or(ModelError::OutOfBounds {
                        context: "xyz offset",
                    })?,
            )
            .ok_or(ModelError::OutOfBounds {
                context: "xyz offset",
            })?;
        let end = base
            .checked_add(MD3_XYZ_NORMAL_SIZE)
            .ok_or(ModelError::OutOfBounds { context: "xyz end" })?;
        if end > bytes.len() {
            return Err(ModelError::UnexpectedEof {
                context: "md3 xyzNormals",
            });
        }
        let x = read_i16(bytes, base)?;
        let y = read_i16(bytes, base + 2)?;
        let z = read_i16(bytes, base + 4)?;
        let normal = read_u16(bytes, base + 6)?;
        verts.push(Md3XyzNormal {
            xyz: [x, y, z],
            normal,
        });
    }
    Ok(verts)
}

fn read_i16(bytes: &[u8], offset: usize) -> Result<i16, ModelError> {
    let slice: [u8; 2] = bytes
        .get(offset..offset + 2)
        .and_then(|s| s.try_into().ok())
        .ok_or(ModelError::UnexpectedEof { context: "i16" })?;
    Ok(i16::from_le_bytes(slice))
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, ModelError> {
    let slice: [u8; 2] = bytes
        .get(offset..offset + 2)
        .and_then(|s| s.try_into().ok())
        .ok_or(ModelError::UnexpectedEof { context: "u16" })?;
    Ok(u16::from_le_bytes(slice))
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32, ModelError> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or(ModelError::UnexpectedEof { context: "i32" })?;
    Ok(i32::from_le_bytes(slice))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, ModelError> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or(ModelError::UnexpectedEof { context: "u32" })?;
    Ok(u32::from_le_bytes(slice))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, ModelError> {
    let slice: [u8; 4] = bytes
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or(ModelError::UnexpectedEof { context: "f32" })?;
    Ok(f32::from_le_bytes(slice))
}

fn read_vec3(bytes: &[u8], offset: usize) -> Result<[f32; 3], ModelError> {
    Ok([
        read_f32(bytes, offset)?,
        read_f32(bytes, offset + 4)?,
        read_f32(bytes, offset + 8)?,
    ])
}

fn read_c_string(bytes: &[u8], offset: usize, max_len: usize) -> Result<String, ModelError> {
    let end = offset
        .checked_add(max_len)
        .ok_or(ModelError::OutOfBounds { context: "string" })?;
    let slice = bytes
        .get(offset..end)
        .ok_or(ModelError::UnexpectedEof { context: "string" })?;
    let nul_pos = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Ok(String::from_utf8_lossy(&slice[..nul_pos]).into_owned())
}

fn read_positive_count(
    bytes: &[u8],
    offset: usize,
    field: &'static str,
) -> Result<usize, ModelError> {
    let raw = read_i32(bytes, offset)?;
    if raw < 1 {
        return Err(ModelError::InvalidCount { field, value: raw });
    }
    usize::try_from(raw)
        .ok()
        .ok_or(ModelError::InvalidCount { field, value: raw })
}

fn read_nonneg_count(
    bytes: &[u8],
    offset: usize,
    field: &'static str,
) -> Result<usize, ModelError> {
    let raw = read_i32(bytes, offset)?;
    usize::try_from(raw)
        .ok()
        .ok_or(ModelError::InvalidCount { field, value: raw })
}

fn read_offset(bytes: &[u8], offset: usize, context: &'static str) -> Result<usize, ModelError> {
    let raw = read_i32(bytes, offset)?;
    usize::try_from(raw)
        .ok()
        .ok_or(ModelError::OutOfBounds { context })
}
