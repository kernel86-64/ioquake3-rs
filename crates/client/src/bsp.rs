//! Minimal Quake III BSP (IBSP v46) geometry loader for the window milestone.

use std::fmt;

use ioq3_qcommon::q_math::vector_length;
use ioq3_qcommon::q_shared::Parser;

const HEADER_LUMPS: usize = 17;
const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_DRAW_VERTS: usize = 10;
const LUMP_DRAW_INDEXES: usize = 11;
const LUMP_SURFACES: usize = 13;
const LUMP_LIGHTMAPS: usize = 14;
const BSP_VERSION: u32 = 46;
const DRAW_VERT_SIZE: usize = 44;
const SURFACE_SIZE: usize = 104;
const SHADER_SIZE: usize = 72;
const SHADER_NAME_LEN: usize = 64;
const LIGHTMAP_SIZE: usize = 128;
const LIGHTMAP_BYTES: usize = LIGHTMAP_SIZE * LIGHTMAP_SIZE * 3;

/// BSP parsing error.
#[derive(Debug)]
pub(crate) struct BspError(String);

impl fmt::Display for BspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BspError {}

fn err<T>(message: impl Into<String>) -> Result<T, BspError> {
    Err(BspError(message.into()))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}
fn read_i32(data: &[u8], off: usize) -> Option<i32> {
    let bytes: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}
fn read_f32(data: &[u8], off: usize) -> Option<f32> {
    Some(f32::from_bits(read_u32(data, off)?))
}
fn usize_from_u32(value: u32) -> Result<usize, BspError> {
    usize::try_from(value).map_err(|error| BspError(format!("offset does not fit usize: {error}")))
}

/// One renderable BSP surface (planar or triangle soup).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Surface {
    pub first_index: usize,
    pub num_indexes: usize,
    pub shader: usize,
    pub lightmap: Option<usize>,
}

/// One BSP entity with classname/origin.
#[derive(Clone, Debug)]
pub(crate) struct Entity {
    pub classname: String,
    pub origin: [f32; 3],
}

/// Player spawn extracted from the BSP entity lump.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpawnPoint {
    pub origin: [f32; 3],
    pub yaw: f32,
}

/// Parsed BSP geometry ready for upload/draw.
#[derive(Debug)]
pub(crate) struct BspMap {
    pub positions: Vec<f32>,
    pub texcoords: Vec<f32>,
    pub lightcoords: Vec<f32>,
    pub indices: Vec<u32>,
    pub shaders: Vec<String>,
    pub lightmaps: Vec<u8>,
    pub surfaces: Vec<Surface>,
    pub center: [f32; 3],
    pub radius: f32,
    pub vertex_count: usize,
    pub spawn: Option<SpawnPoint>,
    pub entities: Vec<Entity>,
}

#[derive(Clone, Copy, Debug)]
struct PatchVert {
    pos: [f32; 3],
    st: [f32; 2],
    lm: [f32; 2],
}

fn tessellate_patch(
    control: &[PatchVert],
    width: usize,
    height: usize,
    positions: &mut Vec<f32>,
    texcoords: &mut Vec<f32>,
    lightcoords: &mut Vec<f32>,
    indices: &mut Vec<u32>,
) -> Option<(usize, usize)> {
    const SUBDIV: usize = 4;
    let first_index = indices.len();
    let mut base_vertex = positions.len() / 3;
    for row in (0..height - 2).step_by(2) {
        for col in (0..width - 2).step_by(2) {
            let block_base = base_vertex;
            for sv in 0..=SUBDIV {
                let v = f32::from(u16::try_from(sv).ok()?) / f32::from(u16::try_from(SUBDIV).ok()?);
                let bv = [
                    (1.0_f32 - v) * (1.0_f32 - v),
                    2.0_f32 * v * (1.0_f32 - v),
                    v * v,
                ];
                for su in 0..=SUBDIV {
                    let u =
                        f32::from(u16::try_from(su).ok()?) / f32::from(u16::try_from(SUBDIV).ok()?);
                    let bu = [
                        (1.0_f32 - u) * (1.0_f32 - u),
                        2.0_f32 * u * (1.0_f32 - u),
                        u * u,
                    ];
                    let mut pos = [0.0_f32; 3];
                    let mut st = [0.0_f32; 2];
                    let mut lm = [0.0_f32; 2];
                    for c in 0..3 {
                        for rr in 0..3 {
                            let cp = control[(row + rr) * width + col + c];
                            let weight = bu[c] * bv[rr];
                            for k in 0..3 {
                                pos[k] += weight * cp.pos[k];
                            }
                            for k in 0..2 {
                                st[k] += weight * cp.st[k];
                                lm[k] += weight * cp.lm[k];
                            }
                        }
                    }
                    positions.extend_from_slice(&pos);
                    texcoords.extend_from_slice(&st);
                    lightcoords.extend_from_slice(&lm);
                }
            }
            let stride = SUBDIV + 1;
            for sv in 0..SUBDIV {
                for su in 0..SUBDIV {
                    let i0 = u32::try_from(block_base + sv * stride + su).ok()?;
                    let i1 = u32::try_from(block_base + sv * stride + su + 1).ok()?;
                    let i2 = u32::try_from(block_base + (sv + 1) * stride + su).ok()?;
                    let i3 = u32::try_from(block_base + (sv + 1) * stride + su + 1).ok()?;
                    indices.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
                }
            }
            base_vertex += (SUBDIV + 1) * (SUBDIV + 1);
        }
    }
    Some((first_index, indices.len() - first_index))
}

/// Parse IBSP v46 geometry (draw vertices, indices, planar/soup surfaces).
#[expect(
    clippy::too_many_lines,
    reason = "linear IBSP lump parser kept in one function for easy parity review"
)]
pub(crate) fn parse(data: &[u8]) -> Result<BspMap, BspError> {
    if data.len() < 8 + HEADER_LUMPS * 8 {
        return err("BSP file too small");
    }
    if data.get(0..4) != Some(b"IBSP") {
        return err("not an IBSP file");
    }
    let version = read_u32(data, 4).ok_or_else(|| BspError("missing version".to_string()))?;
    if version != BSP_VERSION {
        return err(format!(
            "unsupported BSP version {version} (expected {BSP_VERSION})"
        ));
    }
    let mut lumps = [(0_usize, 0_usize); HEADER_LUMPS];
    for (i, lump) in lumps.iter_mut().enumerate() {
        let off = usize_from_u32(
            read_u32(data, 8 + i * 8)
                .ok_or_else(|| BspError("truncated lump table".to_string()))?,
        )?;
        let len = usize_from_u32(
            read_u32(data, 12 + i * 8)
                .ok_or_else(|| BspError("truncated lump table".to_string()))?,
        )?;
        let end = off
            .checked_add(len)
            .ok_or_else(|| BspError("lump range overflow".to_string()))?;
        if end > data.len() {
            return err(format!("lump {i} out of range"));
        }
        *lump = (off, len);
    }

    let (entity_offset, entity_len) = lumps[LUMP_ENTITIES];
    let entity_data = data
        .get(entity_offset..entity_offset + entity_len)
        .ok_or_else(|| BspError("truncated entity lump".to_string()))?;
    let (spawn, entities) = parse_entities(entity_data);

    let (shader_offset, shader_len) = lumps[LUMP_SHADERS];
    if shader_len % SHADER_SIZE != 0 {
        return err("shader lump size is not a multiple of 72");
    }
    let mut shaders = Vec::with_capacity(shader_len / SHADER_SIZE);
    for i in 0..shader_len / SHADER_SIZE {
        let base = shader_offset + i * SHADER_SIZE;
        let raw = data
            .get(base..base + SHADER_NAME_LEN)
            .ok_or_else(|| BspError("truncated shader name".to_string()))?;
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        shaders.push(String::from_utf8_lossy(&raw[..end]).into_owned());
    }

    let (voff, vlen) = lumps[LUMP_DRAW_VERTS];
    if vlen % DRAW_VERT_SIZE != 0 {
        return err("drawVert lump size is not a multiple of 44");
    }
    let vertex_count = vlen / DRAW_VERT_SIZE;
    let mut positions = Vec::with_capacity(vertex_count * 3);
    let mut texcoords = Vec::with_capacity(vertex_count * 2);
    let mut lightcoords = Vec::with_capacity(vertex_count * 2);
    let mut mins = [f32::INFINITY; 3];
    let mut maxs = [f32::NEG_INFINITY; 3];
    for i in 0..vertex_count {
        let base = voff + i * DRAW_VERT_SIZE;
        let x = read_f32(data, base).ok_or_else(|| BspError("bad vertex".to_string()))?;
        let y = read_f32(data, base + 4).ok_or_else(|| BspError("bad vertex".to_string()))?;
        let z = read_f32(data, base + 8).ok_or_else(|| BspError("bad vertex".to_string()))?;
        let s_coord = read_f32(data, base + 12).unwrap_or(0.0);
        let t_coord = read_f32(data, base + 16).unwrap_or(0.0);
        let lms = read_f32(data, base + 20).unwrap_or(0.0);
        let lmt = read_f32(data, base + 24).unwrap_or(0.0);
        positions.extend_from_slice(&[x, y, z]);
        texcoords.extend_from_slice(&[s_coord, t_coord]);
        lightcoords.extend_from_slice(&[lms, lmt]);
        mins[0] = mins[0].min(x);
        mins[1] = mins[1].min(y);
        mins[2] = mins[2].min(z);
        maxs[0] = maxs[0].max(x);
        maxs[1] = maxs[1].max(y);
        maxs[2] = maxs[2].max(z);
    }

    let (ioff, ilen) = lumps[LUMP_DRAW_INDEXES];
    if ilen % 4 != 0 {
        return err("drawIndexes lump size is not a multiple of 4");
    }
    let raw_index_count = ilen / 4;
    // IBSP v46 draw indexes are local to each surface's vertex range, so keep the
    // raw lump separate and remap it into `indices` while walking surfaces.
    let mut raw_indices = Vec::with_capacity(raw_index_count);
    for i in 0..raw_index_count {
        let idx = read_u32(data, ioff + i * 4).ok_or_else(|| BspError("bad index".to_string()))?;
        raw_indices.push(idx);
    }
    let mut indices: Vec<u32> = Vec::with_capacity(raw_index_count);

    let (lm_offset, lm_len) = lumps[LUMP_LIGHTMAPS];
    let lm_data = data
        .get(lm_offset..lm_offset + lm_len)
        .ok_or_else(|| BspError("truncated lightmap lump".to_string()))?;
    let lightmap_count = lm_len / LIGHTMAP_BYTES;

    let (surface_offset, surface_len) = lumps[LUMP_SURFACES];
    if surface_len % SURFACE_SIZE != 0 {
        return err("surface lump size is not a multiple of 104");
    }
    let surface_count = surface_len / SURFACE_SIZE;
    let mut surfaces = Vec::new();
    for i in 0..surface_count {
        let base = surface_offset + i * SURFACE_SIZE;
        let shader_num = read_i32(data, base).unwrap_or(0);
        let shader_index = usize::try_from(shader_num).unwrap_or(0);
        let shader_index = if shaders.is_empty() {
            0
        } else {
            shader_index.min(shaders.len() - 1)
        };
        let surface_type = read_i32(data, base + 8).unwrap_or(0);
        let first_vert = read_i32(data, base + 12).unwrap_or(0);
        let lm_num = read_i32(data, base + 28).unwrap_or(-1);
        let lightmap = usize::try_from(lm_num)
            .ok()
            .filter(|&index| index < lightmap_count);
        if surface_type != 1 && surface_type != 2 && surface_type != 3 {
            continue;
        }
        let patch_width = read_i32(data, base + 96).unwrap_or(0);
        let patch_height = read_i32(data, base + 100).unwrap_or(0);
        let num_verts = read_i32(data, base + 16).unwrap_or(0);
        let (first_index, num_indexes) = if surface_type == 2 {
            let Ok(pw) = usize::try_from(patch_width) else {
                continue;
            };
            let Ok(ph) = usize::try_from(patch_height) else {
                continue;
            };
            let Ok(fv) = usize::try_from(first_vert) else {
                continue;
            };
            let Ok(nv) = usize::try_from(num_verts) else {
                continue;
            };
            let Some(vert_end) = fv.checked_add(nv) else {
                continue;
            };
            if pw < 3
                || ph < 3
                || pw % 2 == 0
                || ph % 2 == 0
                || pw * ph > nv
                || vert_end > vertex_count
            {
                continue;
            }
            let mut control = Vec::with_capacity(pw * ph);
            let mut ok = true;
            for i in 0..pw * ph {
                let vi = fv + i;
                let Some(pos) = positions.get(vi * 3..vi * 3 + 3) else {
                    ok = false;
                    break;
                };
                let Some(st) = texcoords.get(vi * 2..vi * 2 + 2) else {
                    ok = false;
                    break;
                };
                let Some(lm) = lightcoords.get(vi * 2..vi * 2 + 2) else {
                    ok = false;
                    break;
                };
                control.push(PatchVert {
                    pos: [pos[0], pos[1], pos[2]],
                    st: [st[0], st[1]],
                    lm: [lm[0], lm[1]],
                });
            }
            if !ok {
                continue;
            }
            let Some(result) = tessellate_patch(
                &control,
                pw,
                ph,
                &mut positions,
                &mut texcoords,
                &mut lightcoords,
                &mut indices,
            ) else {
                continue;
            };
            result
        } else {
            let Ok(fv) = usize::try_from(first_vert) else {
                continue;
            };
            let Ok(nv) = usize::try_from(num_verts) else {
                continue;
            };
            let Some(vert_end) = fv.checked_add(nv) else {
                continue;
            };
            let first_index_raw = read_i32(data, base + 20).unwrap_or(0);
            let Ok(first_raw_index) = usize::try_from(first_index_raw) else {
                continue;
            };
            let Ok(num_indexes) = usize::try_from(read_i32(data, base + 24).unwrap_or(0)) else {
                continue;
            };
            let Some(raw_index_end) = first_raw_index.checked_add(num_indexes) else {
                continue;
            };
            if nv == 0
                || vert_end > vertex_count
                || num_indexes == 0
                || num_indexes % 3 != 0
                || raw_index_end > raw_indices.len()
            {
                continue;
            }
            let first_index = indices.len();
            for &local in &raw_indices[first_raw_index..raw_index_end] {
                let Ok(local) = usize::try_from(local) else {
                    return err("surface index out of vertex range");
                };
                if local >= nv {
                    return err("surface index out of vertex range");
                }
                let global = fv + local;
                if global >= positions.len() / 3 {
                    return err("surface index out of vertex range");
                }
                let Ok(global) = u32::try_from(global) else {
                    return err("surface index out of vertex range");
                };
                indices.push(global);
            }
            (first_index, num_indexes)
        };
        surfaces.push(Surface {
            first_index,
            num_indexes,
            shader: shader_index,
            lightmap,
        });
    }

    let final_vertex_count = positions.len() / 3;
    if indices
        .iter()
        .any(|&index| usize::try_from(index).map_or(true, |index| index >= final_vertex_count))
    {
        return err("final index out of vertex range");
    }

    let center = [
        f32::midpoint(mins[0], maxs[0]),
        f32::midpoint(mins[1], maxs[1]),
        f32::midpoint(mins[2], maxs[2]),
    ];
    let radius = vector_length(&[
        maxs[0] - center[0],
        maxs[1] - center[1],
        maxs[2] - center[2],
    ])
    .max(256.0_f32);
    Ok(BspMap {
        positions,
        texcoords,
        lightcoords,
        indices,
        shaders,
        lightmaps: lm_data.to_vec(),
        surfaces,
        center,
        radius,
        vertex_count,
        spawn,
        entities,
    })
}

fn parse_entities(data: &[u8]) -> (Option<SpawnPoint>, Vec<Entity>) {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"entities");
    let mut cursor: Option<&[u8]> = Some(data);
    let mut in_entity = false;
    let mut expect_key = true;
    let mut key = Vec::new();
    let mut classname = Vec::new();
    let mut origin = None;
    let mut yaw = 0.0_f32;
    let mut best: Option<SpawnPoint> = None;
    let mut entities = Vec::new();
    loop {
        let token = parser.parse(&mut cursor);
        if token.is_empty() {
            if cursor.is_none() {
                break;
            }
            continue;
        }
        if token == b"{" {
            in_entity = true;
            expect_key = true;
            key.clear();
            classname.clear();
            origin = None;
            yaw = 0.0;
            continue;
        }
        if token == b"}" {
            if in_entity
                && !classname.is_empty()
                && let Some(origin) = origin
            {
                let name = String::from_utf8_lossy(&classname).into_owned();
                if name.starts_with("info_player_")
                    && (best.is_none() || name == "info_player_deathmatch")
                {
                    best = Some(SpawnPoint { origin, yaw });
                }
                entities.push(Entity {
                    classname: name,
                    origin,
                });
            }
            in_entity = false;
            continue;
        }
        if !in_entity {
            continue;
        }
        if expect_key {
            key = token;
            expect_key = false;
        } else {
            let value = token;
            expect_key = true;
            if key == b"classname" {
                classname = value;
            } else if key == b"origin" {
                let text = String::from_utf8_lossy(&value);
                let mut parts = text.split_whitespace();
                let x = parts.next().and_then(|v| v.parse::<f32>().ok());
                let y = parts.next().and_then(|v| v.parse::<f32>().ok());
                let z = parts.next().and_then(|v| v.parse::<f32>().ok());
                if let (Some(x), Some(y), Some(z)) = (x, y, z) {
                    origin = Some([x, y, z]);
                }
            } else if key == b"angle" {
                let text = String::from_utf8_lossy(&value);
                if let Ok(parsed) = text.trim().parse::<f32>() {
                    yaw = parsed;
                }
            }
        }
    }
    (best, entities)
}
