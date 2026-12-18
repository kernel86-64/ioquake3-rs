//! Queryable `AasWorld` state, map loading, and spatial/reachability queries.
//!
//! C correspondence: `aasworld` loading in `be_aas_file.c` / `be_aas_main.c`,
//! spatial queries in `be_aas_sample.c`, area flags/ground queries in
//! `be_aas_reach.c`, and travel-flag mapping in `be_aas_route.c`.

use std::fmt;
use std::num::NonZeroU32;

use ioq3_qcommon::files::FileSystem;
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::q_math::{
    cross_product, dot_product, vector_length, vector_ma, vector_normalize, vector_subtract,
};

use crate::aas_data::{AasArea, AasAreaSettings, AasData, AasFace, AasPlane, AasReachability};
use crate::aas_file::{AasFile, AasFileError};
use crate::aas_validate::AasValidationError;

// Presence types (`code/botlib/aasfile.h`).
pub const PRESENCE_NONE: i32 = 1;
pub const PRESENCE_NORMAL: i32 = 2;
pub const PRESENCE_CROUCH: i32 = 4;

// Travel types (`code/botlib/aasfile.h`).
pub const MAX_TRAVELTYPES: i32 = 32;
pub const TRAVEL_INVALID: i32 = 1;
pub const TRAVEL_WALK: i32 = 2;
pub const TRAVEL_CROUCH: i32 = 3;
pub const TRAVEL_BARRIERJUMP: i32 = 4;
pub const TRAVEL_JUMP: i32 = 5;
pub const TRAVEL_LADDER: i32 = 6;
pub const TRAVEL_WALKOFFLEDGE: i32 = 7;
pub const TRAVEL_SWIM: i32 = 8;
pub const TRAVEL_WATERJUMP: i32 = 9;
pub const TRAVEL_TELEPORT: i32 = 10;
pub const TRAVEL_ELEVATOR: i32 = 11;
pub const TRAVEL_ROCKETJUMP: i32 = 12;
pub const TRAVEL_BFGJUMP: i32 = 13;
pub const TRAVEL_GRAPPLEHOOK: i32 = 14;
pub const TRAVEL_DOUBLEJUMP: i32 = 15;
pub const TRAVEL_RAMPJUMP: i32 = 16;
pub const TRAVEL_STRAFEJUMP: i32 = 17;
pub const TRAVEL_JUMPPAD: i32 = 18;
pub const TRAVEL_FUNCBOB: i32 = 19;

pub const TRAVELTYPE_MASK: i32 = 0x00FF_FFFF;
pub const TRAVELFLAG_NOTTEAM1: i32 = 1 << 24;
pub const TRAVELFLAG_NOTTEAM2: i32 = 2 << 24;

// Face flags (`code/botlib/aasfile.h`).
pub const FACE_SOLID: i32 = 1;
pub const FACE_LADDER: i32 = 2;
pub const FACE_GROUND: i32 = 4;
pub const FACE_GAP: i32 = 8;
pub const FACE_LIQUID: i32 = 16;
pub const FACE_LIQUIDSURFACE: i32 = 32;
pub const FACE_BRIDGE: i32 = 64;

// Area contents (`code/botlib/aasfile.h`).
pub const AREACONTENTS_WATER: i32 = 1;
pub const AREACONTENTS_LAVA: i32 = 2;
pub const AREACONTENTS_SLIME: i32 = 4;
pub const AREACONTENTS_CLUSTERPORTAL: i32 = 8;
pub const AREACONTENTS_TELEPORTAL: i32 = 16;
pub const AREACONTENTS_ROUTEPORTAL: i32 = 32;
pub const AREACONTENTS_TELEPORTER: i32 = 64;
pub const AREACONTENTS_JUMPPAD: i32 = 128;
pub const AREACONTENTS_DONOTENTER: i32 = 256;
pub const AREACONTENTS_VIEWPORTAL: i32 = 512;
pub const AREACONTENTS_MOVER: i32 = 1024;
pub const AREACONTENTS_NOTTEAM1: i32 = 2048;
pub const AREACONTENTS_NOTTEAM2: i32 = 4096;
pub const AREACONTENTS_MODELNUMSHIFT: i32 = 24;
pub const AREACONTENTS_MAXMODELNUM: i32 = 0xFF;
pub const AREACONTENTS_MODELNUM: i32 = AREACONTENTS_MAXMODELNUM << AREACONTENTS_MODELNUMSHIFT;

// Area flags (`code/botlib/aasfile.h`).
pub const AREA_GROUNDED: i32 = 1;
pub const AREA_LADDER: i32 = 2;
pub const AREA_LIQUID: i32 = 4;
pub const AREA_DISABLED: i32 = 8;
pub const AREA_BRIDGE: i32 = 16;

// Travel flags (`code/botlib/be_aas.h`).
pub const TFL_INVALID: i32 = 0x0000_0001;
pub const TFL_WALK: i32 = 0x0000_0002;
pub const TFL_CROUCH: i32 = 0x0000_0004;
pub const TFL_BARRIERJUMP: i32 = 0x0000_0008;
pub const TFL_JUMP: i32 = 0x0000_0010;
pub const TFL_LADDER: i32 = 0x0000_0020;
pub const TFL_WALKOFFLEDGE: i32 = 0x0000_0080;
pub const TFL_SWIM: i32 = 0x0000_0100;
pub const TFL_WATERJUMP: i32 = 0x0000_0200;
pub const TFL_TELEPORT: i32 = 0x0000_0400;
pub const TFL_ELEVATOR: i32 = 0x0000_0800;
pub const TFL_ROCKETJUMP: i32 = 0x0000_1000;
pub const TFL_BFGJUMP: i32 = 0x0000_2000;
pub const TFL_GRAPPLEHOOK: i32 = 0x0000_4000;
pub const TFL_DOUBLEJUMP: i32 = 0x0000_8000;
pub const TFL_RAMPJUMP: i32 = 0x0001_0000;
pub const TFL_STRAFEJUMP: i32 = 0x0002_0000;
pub const TFL_JUMPPAD: i32 = 0x0004_0000;
pub const TFL_AIR: i32 = 0x0008_0000;
pub const TFL_WATER: i32 = 0x0010_0000;
pub const TFL_SLIME: i32 = 0x0020_0000;
pub const TFL_LAVA: i32 = 0x0040_0000;
pub const TFL_DONOTENTER: i32 = 0x0080_0000;
pub const TFL_FUNCBOB: i32 = 0x0100_0000;
pub const TFL_FLIGHT: i32 = 0x0200_0000;
pub const TFL_BRIDGE: i32 = 0x0400_0000;
pub const TFL_NOTTEAM1: i32 = 0x0800_0000;
pub const TFL_NOTTEAM2: i32 = 0x1000_0000;

pub const TFL_DEFAULT: i32 = TFL_WALK
    | TFL_CROUCH
    | TFL_BARRIERJUMP
    | TFL_JUMP
    | TFL_LADDER
    | TFL_WALKOFFLEDGE
    | TFL_SWIM
    | TFL_WATERJUMP
    | TFL_TELEPORT
    | TFL_ELEVATOR
    | TFL_AIR
    | TFL_WATER
    | TFL_JUMPPAD
    | TFL_FUNCBOB;

const C_TRACE_STACK_LIMIT: usize = 127;
const ON_EPSILON: f32 = 0.0;

/// Valid non-zero AAS area identifier (`1..=i32::MAX`).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AreaId(NonZeroU32);

impl AreaId {
    /// Construct an [`AreaId`] from a positive signed AAS area number.
    #[must_use]
    pub fn new(raw: i32) -> Option<Self> {
        if raw <= 0 {
            None
        } else {
            NonZeroU32::new(raw.cast_unsigned()).map(Self)
        }
    }

    /// Construct an [`AreaId`] from a positive `usize` table index.
    #[must_use]
    pub fn from_usize(index: usize) -> Option<Self> {
        i32::try_from(index).ok().and_then(Self::new)
    }

    /// Return the signed 32-bit area number used by AAS records.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        self.0.get().cast_signed()
    }

    /// Return the `usize` index into `areas` and `area_settings`.
    #[must_use]
    pub fn index(self) -> usize {
        usize::try_from(self.0.get()).unwrap_or(0)
    }
}

impl fmt::Display for AreaId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// Summary metadata for a single AAS area (`aas_areainfo_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasAreaInfo {
    pub contents: i32,
    pub flags: i32,
    pub presence_type: i32,
    pub cluster: i32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub center: [f32; 3],
}

/// Policy for checking the AAS header's `bsp_checksum` when loading raw bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BspChecksumCheck {
    Ignore,
    Require(i32),
}

/// Policy for verifying the BSP checksum when loading a named map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapChecksumMode {
    VerifyAgainstBsp,
    Expected(i32),
    Ignore,
}

/// Failure while parsing, validating, or loading an [`AasWorld`].
#[derive(Debug)]
pub enum AasWorldError {
    File(AasFileError),
    Validation(AasValidationError),
    Asset(AssetError),
    MissingAas { path: String },
    MissingBsp { path: String },
    BspChecksumMismatch { expected: i32, actual: i32 },
}

impl fmt::Display for AasWorldError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => write!(formatter, "AAS file error: {error}"),
            Self::Validation(error) => write!(formatter, "AAS validation error: {error}"),
            Self::Asset(error) => write!(formatter, "AAS asset error: {error}"),
            Self::MissingAas { path } => write!(formatter, "missing AAS file: {path}"),
            Self::MissingBsp { path } => write!(formatter, "missing BSP file: {path}"),
            Self::BspChecksumMismatch { expected, actual } => {
                write!(
                    formatter,
                    "AAS BSP checksum mismatch: expected {expected}, got {actual}"
                )
            }
        }
    }
}

impl std::error::Error for AasWorldError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => Some(error),
            Self::Validation(error) => Some(error),
            Self::Asset(error) => Some(error),
            Self::MissingAas { .. }
            | Self::MissingBsp { .. }
            | Self::BspChecksumMismatch { .. } => None,
        }
    }
}

impl From<AasFileError> for AasWorldError {
    fn from(error: AasFileError) -> Self {
        Self::File(error)
    }
}

impl From<AasValidationError> for AasWorldError {
    fn from(error: AasValidationError) -> Self {
        Self::Validation(error)
    }
}

impl From<AssetError> for AasWorldError {
    fn from(error: AssetError) -> Self {
        Self::Asset(error)
    }
}

/// Validated, queryable AAS world data for a single map.
#[derive(Clone, Debug, PartialEq)]
pub struct AasWorld {
    data: AasData,
    map_name: Option<String>,
}

impl AasWorld {
    /// Validate decoded AAS data and wrap it as a queryable world.
    ///
    /// # Errors
    ///
    /// Returns [`AasWorldError::Validation`] if cross-record references or
    /// BSP node structure are invalid.
    pub fn from_data(data: AasData) -> Result<Self, AasWorldError> {
        data.validate()?;
        Ok(Self {
            data,
            map_name: None,
        })
    }

    /// Parse, optionally checksum-verify, decode, and validate raw `.aas` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`AasWorldError`] on malformed header/lumps, checksum mismatch,
    /// or validation failure.
    pub fn from_bytes(bytes: &[u8], checksum: BspChecksumCheck) -> Result<Self, AasWorldError> {
        let file = AasFile::parse(bytes)?;
        if let BspChecksumCheck::Require(expected) = checksum
            && file.bsp_checksum() != expected
        {
            return Err(AasWorldError::BspChecksumMismatch {
                expected,
                actual: file.bsp_checksum(),
            });
        }
        let data = AasData::decode(&file);
        Self::from_data(data)
    }

    /// Compute the `sv_mapChecksum` / AAS header `bsp_checksum` for raw `.bsp` bytes.
    #[must_use]
    pub fn bsp_checksum_for_bytes(bsp_bytes: &[u8]) -> i32 {
        ioq3_qcommon::block_checksum(bsp_bytes).cast_signed()
    }

    /// Load `maps/<map>.aas` (and optionally verify against `maps/<map>.bsp`) from a [`PakSet`].
    ///
    /// # Errors
    ///
    /// Returns [`AasWorldError`] if the AAS or required BSP file is missing,
    /// fails checksum verification, or fails parsing/validation.
    pub fn load_map_from_pak(
        paks: &PakSet,
        map_name: &str,
        checksum_mode: MapChecksumMode,
    ) -> Result<Self, AasWorldError> {
        load_map_with(map_name, checksum_mode, |path| {
            paks.read_file(path).map_err(AasWorldError::from)
        })
    }

    /// Load `maps/<map>.aas` (and optionally verify against `maps/<map>.bsp`) from a [`FileSystem`].
    ///
    /// # Errors
    ///
    /// Returns [`AasWorldError`] if the AAS or required BSP file is missing,
    /// fails checksum verification, or fails parsing/validation.
    pub fn load_map_from_fs(
        fs: &FileSystem,
        map_name: &str,
        checksum_mode: MapChecksumMode,
    ) -> Result<Self, AasWorldError> {
        load_map_with(map_name, checksum_mode, |path| {
            fs.read_file(path).map_err(AasWorldError::from)
        })
    }

    /// Access the underlying validated [`AasData`].
    #[must_use]
    pub fn data(&self) -> &AasData {
        &self.data
    }

    /// Return the normalized map stem if loaded via `load_map_from_*`.
    #[must_use]
    pub fn map_name(&self) -> Option<&str> {
        self.map_name.as_deref()
    }

    /// Return the AAS file format version (`4` or `5`).
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.data.version
    }

    /// Return the BSP checksum stored in the AAS header.
    #[must_use]
    pub const fn bsp_checksum(&self) -> i32 {
        self.data.bsp_checksum
    }

    /// Return `areas.len()` (including dummy area `0`).
    #[must_use]
    pub fn num_areas(&self) -> usize {
        self.data.areas.len()
    }

    /// Convert a raw signed area number into a checked [`AreaId`] present in this world.
    #[must_use]
    pub fn area_id(&self, raw: i32) -> Option<AreaId> {
        let id = AreaId::new(raw)?;
        if id.index() < self.data.areas.len() {
            Some(id)
        } else {
            None
        }
    }

    /// Return the AAS area containing `point` (`AAS_PointAreaNum`), or `None` if in solid.
    #[must_use]
    pub fn point_area_num(&self, point: [f32; 3]) -> Option<AreaId> {
        let mut node_num = 1_i32;
        while node_num > 0 {
            let node_idx = usize::try_from(node_num).ok()?;
            let node = self.data.nodes.get(node_idx)?;
            let plane_idx = usize::try_from(node.plane_num).ok()?;
            let plane = self.data.planes.get(plane_idx)?;
            let dist = dot_product(&point, &plane.normal) - plane.dist;
            node_num = if dist > 0.0 {
                node.children[0]
            } else {
                node.children[1]
            };
        }
        if node_num == 0 {
            return None;
        }
        self.area_id(node_num.wrapping_neg())
    }

    /// Return the presence type flags at `point` (`AAS_PointPresenceType`).
    #[must_use]
    pub fn point_presence_type(&self, point: [f32; 3]) -> i32 {
        self.point_area_num(point)
            .and_then(|id| self.area_presence_type(id))
            .unwrap_or(PRESENCE_NONE)
    }

    /// Return the [`AasArea`] record for `area`.
    #[must_use]
    pub fn area(&self, area: AreaId) -> Option<&AasArea> {
        self.data.areas.get(area.index())
    }

    /// Return the [`AasAreaSettings`] record for `area`.
    #[must_use]
    pub fn area_settings(&self, area: AreaId) -> Option<&AasAreaSettings> {
        self.data.area_settings.get(area.index())
    }

    /// Return the cluster index (or negative portal index) for `area` (`AAS_AreaCluster`).
    #[must_use]
    pub fn area_cluster(&self, area: AreaId) -> Option<i32> {
        self.area_settings(area).map(|settings| settings.cluster)
    }

    /// Return the presence type bitmask for `area` (`AAS_AreaPresenceType`).
    #[must_use]
    pub fn area_presence_type(&self, area: AreaId) -> Option<i32> {
        self.area_settings(area)
            .map(|settings| settings.presence_type)
    }

    /// Return [`AasAreaInfo`] for `area` (`AAS_AreaInfo`).
    #[must_use]
    pub fn area_info(&self, area: AreaId) -> Option<AasAreaInfo> {
        let a = self.area(area)?;
        let settings = self.area_settings(area)?;
        Some(AasAreaInfo {
            contents: settings.contents,
            flags: settings.area_flags,
            presence_type: settings.presence_type,
            cluster: settings.cluster,
            mins: a.mins,
            maxs: a.maxs,
            center: a.center,
        })
    }

    /// Return the [`AasPlane`] for `plane_num` (`AAS_PlaneFromNum`).
    #[must_use]
    pub fn plane(&self, plane_num: usize) -> Option<&AasPlane> {
        self.data.planes.get(plane_num)
    }

    /// Return `(normal, dist)` for `face_num` (`AAS_FacePlane`).
    #[must_use]
    pub fn face_plane(&self, face_num: usize) -> Option<([f32; 3], f32)> {
        if face_num == 0 {
            return None;
        }
        let face = self.data.faces.get(face_num)?;
        let plane_idx = usize::try_from(face.plane_num).ok()?;
        let plane = self.data.planes.get(plane_idx)?;
        Some((plane.normal, plane.dist))
    }

    /// Return `(mins, maxs)` for a presence type (`AAS_PresenceTypeBoundingBox`).
    #[must_use]
    pub const fn presence_type_bounding_box(presence_type: i32) -> Option<([f32; 3], [f32; 3])> {
        match presence_type {
            PRESENCE_NORMAL => Some(([-15.0, -15.0, -24.0], [15.0, 15.0, 32.0])),
            PRESENCE_CROUCH => Some(([-15.0, -15.0, -24.0], [15.0, 15.0, 8.0])),
            _ => None,
        }
    }

    /// Return up to `max_areas` areas overlapping `[abs_mins, abs_maxs]` (`AAS_BBoxAreas`).
    ///
    /// Matches C `AAS_AASLinkEntity` traversal and area-list ordering. If
    /// `max_areas == 0`, returns an empty `Vec`.
    #[must_use]
    pub fn bbox_areas(
        &self,
        abs_mins: [f32; 3],
        abs_maxs: [f32; 3],
        max_areas: usize,
    ) -> Vec<AreaId> {
        if max_areas == 0 {
            return Vec::new();
        }
        let mut stack = Vec::with_capacity(C_TRACE_STACK_LIMIT);
        stack.push(1_i32);
        let mut discovered = Vec::new();

        while let Some(node_num) = stack.pop() {
            if node_num < 0 {
                if let Some(area) = self.area_id(node_num.wrapping_neg())
                    && !discovered.contains(&area)
                {
                    discovered.push(area);
                }
                continue;
            }
            if node_num == 0 {
                continue;
            }
            let Some(node_idx) = usize::try_from(node_num).ok() else {
                continue;
            };
            let Some(node) = self.data.nodes.get(node_idx) else {
                continue;
            };
            let Some(plane_idx) = usize::try_from(node.plane_num).ok() else {
                continue;
            };
            let Some(plane) = self.data.planes.get(plane_idx) else {
                continue;
            };
            let side = box_on_plane_side2(abs_mins, abs_maxs, plane);
            if (side & 1) != 0 {
                stack.push(node.children[0]);
            }
            if stack.len() >= C_TRACE_STACK_LIMIT {
                break;
            }
            if (side & 2) != 0 {
                stack.push(node.children[1]);
            }
            if stack.len() >= C_TRACE_STACK_LIMIT {
                break;
            }
        }

        // C prepends each newly linked area to a singly/doubly-linked list and then
        // walks from head to tail, producing the reverse of discovery order.
        discovered.reverse();
        discovered.truncate(max_areas);
        discovered
    }

    /// Trace a line segment `[start, end]` through the AAS BSP tree (`AAS_TraceAreas`).
    ///
    /// Returns `(area_id, entry_point)` pairs up to `max_areas`.
    #[must_use]
    pub fn trace_areas(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        max_areas: usize,
    ) -> Vec<(AreaId, [f32; 3])> {
        if max_areas == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut stack = Vec::with_capacity(C_TRACE_STACK_LIMIT);
        stack.push((start, end, 1_i32));

        while let Some((cur_start, cur_end, node_num)) = stack.pop() {
            if node_num < 0 {
                if let Some(area) = self.area_id(node_num.wrapping_neg()) {
                    out.push((area, cur_start));
                    if out.len() >= max_areas {
                        return out;
                    }
                }
                continue;
            }
            if node_num == 0 {
                continue;
            }
            let Some(node_idx) = usize::try_from(node_num).ok() else {
                continue;
            };
            let Some(node) = self.data.nodes.get(node_idx) else {
                continue;
            };
            let Some(plane_idx) = usize::try_from(node.plane_num).ok() else {
                continue;
            };
            let Some(plane) = self.data.planes.get(plane_idx) else {
                continue;
            };

            let front = dot_product(&cur_start, &plane.normal) - plane.dist;
            let back = dot_product(&cur_end, &plane.normal) - plane.dist;

            if front > ON_EPSILON && back > ON_EPSILON {
                stack.push((cur_start, cur_end, node.children[0]));
                if stack.len() >= C_TRACE_STACK_LIMIT {
                    return out;
                }
            } else if front <= ON_EPSILON && back <= ON_EPSILON {
                stack.push((cur_start, cur_end, node.children[1]));
                if stack.len() >= C_TRACE_STACK_LIMIT {
                    return out;
                }
            } else {
                let raw_frac = front / (front - back);
                let frac = raw_frac.clamp(0.0, 1.0);
                let cur_mid = [
                    cur_start[0] + (cur_end[0] - cur_start[0]) * frac,
                    cur_start[1] + (cur_end[1] - cur_start[1]) * frac,
                    cur_start[2] + (cur_end[2] - cur_start[2]) * frac,
                ];
                let side = usize::from(front < 0.0);
                stack.push((cur_mid, cur_end, node.children[1 - side]));
                if stack.len() >= C_TRACE_STACK_LIMIT {
                    return out;
                }
                stack.push((cur_start, cur_mid, node.children[side]));
                if stack.len() >= C_TRACE_STACK_LIMIT {
                    return out;
                }
            }
        }

        out
    }

    /// Return `true` when `point` lies inside `face_num` within `epsilon` (`AAS_PointInsideFace`).
    #[must_use]
    pub fn point_inside_face(&self, face_num: usize, point: [f32; 3], epsilon: f32) -> bool {
        if face_num == 0 {
            return false;
        }
        let Some(face) = self.data.faces.get(face_num) else {
            return false;
        };
        let Some(plane_idx) = usize::try_from(face.plane_num).ok() else {
            return false;
        };
        let Some(plane) = self.data.planes.get(plane_idx) else {
            return false;
        };
        self.inside_face(face, plane.normal, point, epsilon)
    }

    /// Find the first ground face in `area` containing `point` (`AAS_AreaGroundFace`).
    #[must_use]
    pub fn area_ground_face(&self, area: AreaId, point: [f32; 3]) -> Option<usize> {
        let a = self.area(area)?;
        let first = usize::try_from(a.first_face).ok()?;
        let count = usize::try_from(a.num_faces).ok()?;
        let face_refs = self.data.face_index.get(first..first.checked_add(count)?)?;
        for &face_ref in face_refs {
            let face_idx = usize::try_from(face_ref.unsigned_abs()).ok()?;
            let face = self.data.faces.get(face_idx)?;
            if (face.face_flags & FACE_GROUND) == 0 {
                continue;
            }
            let plane_idx = usize::try_from(face.plane_num).ok()?;
            let plane = self.data.planes.get(plane_idx)?;
            let normal = if plane.normal[2] < 0.0 {
                [0.0, 0.0, -1.0]
            } else {
                [0.0, 0.0, 1.0]
            };
            if self.inside_face(face, normal, point, 0.01) {
                return Some(face_idx);
            }
        }
        None
    }

    /// Return the borrowed outgoing reachability slice for `area`.
    #[must_use]
    pub fn area_reachabilities(&self, area: AreaId) -> &[AasReachability] {
        let Some(settings) = self.area_settings(area) else {
            return &[];
        };
        let Ok(first) = usize::try_from(settings.first_reachable_area) else {
            return &[];
        };
        let Ok(count) = usize::try_from(settings.num_reachable_areas) else {
            return &[];
        };
        let Some(end) = first.checked_add(count) else {
            return &[];
        };
        self.data.reachability.get(first..end).unwrap_or(&[])
    }

    /// Return the number of outgoing reachabilities from `area` (`AAS_AreaReachability`).
    #[must_use]
    pub fn area_reachability_count(&self, area: AreaId) -> usize {
        self.area_reachabilities(area).len()
    }

    /// Return the [`AasReachability`] at `index` (returns `None` for dummy `0`).
    #[must_use]
    pub fn reachability(&self, index: usize) -> Option<&AasReachability> {
        if index == 0 {
            return None;
        }
        self.data.reachability.get(index)
    }

    /// Return the borrowed portal index slice for `cluster_index` (`1..clusters.len()`).
    #[must_use]
    pub fn cluster_portals(&self, cluster_index: usize) -> Option<&[i32]> {
        if cluster_index == 0 {
            return None;
        }
        let cluster = self.data.clusters.get(cluster_index)?;
        let first = usize::try_from(cluster.first_portal).ok()?;
        let count = usize::try_from(cluster.num_portals).ok()?;
        let end = first.checked_add(count)?;
        self.data.portal_index.get(first..end)
    }

    /// Return `true` if `area` only allows crouch presence (`AAS_AreaCrouch`).
    #[must_use]
    pub fn area_crouch(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.presence_type & PRESENCE_NORMAL) == 0)
    }

    /// Return `true` if a player can swim in `area` (`AAS_AreaSwim`).
    #[must_use]
    pub fn area_swim(&self, area: AreaId) -> bool {
        self.area_liquid(area)
    }

    /// Return `true` if `area` contains liquid (`AAS_AreaLiquid`).
    #[must_use]
    pub fn area_liquid(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.area_flags & AREA_LIQUID) != 0)
    }

    /// Return `true` if `area` contains lava (`AAS_AreaLava`).
    #[must_use]
    pub fn area_lava(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_LAVA) != 0)
    }

    /// Return `true` if `area` contains slime (`AAS_AreaSlime`).
    #[must_use]
    pub fn area_slime(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_SLIME) != 0)
    }

    /// Return `true` if `area` contains ground faces (`AAS_AreaGrounded`).
    #[must_use]
    pub fn area_grounded(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.area_flags & AREA_GROUNDED) != 0)
    }

    /// Return `true` if `area` contains ladder faces (`AAS_AreaLadder`).
    #[must_use]
    pub fn area_ladder(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.area_flags & AREA_LADDER) != 0)
    }

    /// Return `true` if `area` is a jump pad (`AAS_AreaJumpPad`).
    #[must_use]
    pub fn area_jump_pad(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_JUMPPAD) != 0)
    }

    /// Return `true` if `area` is a teleporter (`AAS_AreaTeleporter`).
    #[must_use]
    pub fn area_teleporter(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_TELEPORTER) != 0)
    }

    /// Return `true` if `area` is a cluster portal (`AAS_AreaClusterPortal`).
    #[must_use]
    pub fn area_cluster_portal(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_CLUSTERPORTAL) != 0)
    }

    /// Return `true` if `area` is marked `AREACONTENTS_DONOTENTER` (`AAS_AreaDoNotEnter`).
    #[must_use]
    pub fn area_do_not_enter(&self, area: AreaId) -> bool {
        self.area_settings(area)
            .is_some_and(|s| (s.contents & AREACONTENTS_DONOTENTER) != 0)
    }

    /// Return the total surface area of all `FACE_GROUND` faces in `area` (`AAS_AreaGroundFaceArea`).
    #[must_use]
    pub fn area_ground_face_area(&self, area: AreaId) -> f32 {
        let Some(a) = self.area(area) else {
            return 0.0;
        };
        let Ok(first) = usize::try_from(a.first_face) else {
            return 0.0;
        };
        let Ok(count) = usize::try_from(a.num_faces) else {
            return 0.0;
        };
        let Some(end) = first.checked_add(count) else {
            return 0.0;
        };
        let Some(face_refs) = self.data.face_index.get(first..end) else {
            return 0.0;
        };
        let mut total = 0.0_f32;
        for &face_ref in face_refs {
            let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
                continue;
            };
            let Some(face) = self.data.faces.get(face_idx) else {
                continue;
            };
            if (face.face_flags & FACE_GROUND) != 0 {
                total += self.face_area(face);
            }
        }
        total
    }

    /// Map a reachability `travel_type` (with optional team bits) to `TFL_*` (`AAS_TravelFlagForType`).
    #[must_use]
    pub const fn travel_flag_for_type(travel_type: i32) -> i32 {
        let mut tfl = 0;
        if (travel_type & TRAVELFLAG_NOTTEAM1) != 0 {
            tfl |= TFL_NOTTEAM1;
        }
        if (travel_type & TRAVELFLAG_NOTTEAM2) != 0 {
            tfl |= TFL_NOTTEAM2;
        }
        let masked = travel_type & TRAVELTYPE_MASK;
        if masked < 0 || masked >= MAX_TRAVELTYPES {
            return TFL_INVALID;
        }
        let base = match masked {
            TRAVEL_WALK => TFL_WALK,
            TRAVEL_CROUCH => TFL_CROUCH,
            TRAVEL_BARRIERJUMP => TFL_BARRIERJUMP,
            TRAVEL_JUMP => TFL_JUMP,
            TRAVEL_LADDER => TFL_LADDER,
            TRAVEL_WALKOFFLEDGE => TFL_WALKOFFLEDGE,
            TRAVEL_SWIM => TFL_SWIM,
            TRAVEL_WATERJUMP => TFL_WATERJUMP,
            TRAVEL_TELEPORT => TFL_TELEPORT,
            TRAVEL_ELEVATOR => TFL_ELEVATOR,
            TRAVEL_ROCKETJUMP => TFL_ROCKETJUMP,
            TRAVEL_BFGJUMP => TFL_BFGJUMP,
            TRAVEL_GRAPPLEHOOK => TFL_GRAPPLEHOOK,
            TRAVEL_DOUBLEJUMP => TFL_DOUBLEJUMP,
            TRAVEL_RAMPJUMP => TFL_RAMPJUMP,
            TRAVEL_STRAFEJUMP => TFL_STRAFEJUMP,
            TRAVEL_JUMPPAD => TFL_JUMPPAD,
            TRAVEL_FUNCBOB => TFL_FUNCBOB,
            _ => TFL_INVALID,
        };
        tfl | base
    }

    /// Project `point` onto the line through `[start, end]` (`AAS_ProjectPointOntoVector`).
    #[must_use]
    pub fn project_point_onto_vector(point: [f32; 3], start: [f32; 3], end: [f32; 3]) -> [f32; 3] {
        let p_vec = vector_subtract(&point, &start);
        let mut dir = vector_subtract(&end, &start);
        let _ = vector_normalize(&mut dir);
        vector_ma(&start, dot_product(&p_vec, &dir), &dir)
    }

    fn inside_face(
        &self,
        face: &AasFace,
        pnormal: [f32; 3],
        point: [f32; 3],
        epsilon: f32,
    ) -> bool {
        let Ok(first) = usize::try_from(face.first_edge) else {
            return false;
        };
        let Ok(count) = usize::try_from(face.num_edges) else {
            return false;
        };
        let Some(end) = first.checked_add(count) else {
            return false;
        };
        let Some(edge_refs) = self.data.edge_index.get(first..end) else {
            return false;
        };
        for &edge_ref in edge_refs {
            let Ok(edge_idx) = usize::try_from(edge_ref.unsigned_abs()) else {
                return false;
            };
            let Some(edge) = self.data.edges.get(edge_idx) else {
                return false;
            };
            let first_vertex = usize::from(edge_ref < 0);
            let Ok(v0_idx) = usize::try_from(edge.vertices[first_vertex]) else {
                return false;
            };
            let Ok(v1_idx) = usize::try_from(edge.vertices[1 - first_vertex]) else {
                return false;
            };
            let Some(&v0) = self.data.vertices.get(v0_idx) else {
                return false;
            };
            let Some(&v1) = self.data.vertices.get(v1_idx) else {
                return false;
            };
            let edge_vec = vector_subtract(&v1, &v0);
            let point_vec = vector_subtract(&point, &v0);
            let sep_normal = cross_product(&edge_vec, &pnormal);
            if dot_product(&point_vec, &sep_normal) < -epsilon {
                return false;
            }
        }
        true
    }

    fn face_area(&self, face: &AasFace) -> f32 {
        let Ok(first) = usize::try_from(face.first_edge) else {
            return 0.0;
        };
        let Ok(count) = usize::try_from(face.num_edges) else {
            return 0.0;
        };
        if count < 3 {
            return 0.0;
        }
        let Some(end) = first.checked_add(count) else {
            return 0.0;
        };
        let Some(edge_refs) = self.data.edge_index.get(first..end) else {
            return 0.0;
        };
        let edge0_ref = edge_refs[0];
        let Ok(edge0_idx) = usize::try_from(edge0_ref.unsigned_abs()) else {
            return 0.0;
        };
        let Some(edge0) = self.data.edges.get(edge0_idx) else {
            return 0.0;
        };
        let side0 = usize::from(edge0_ref < 0);
        let Ok(v_idx) = usize::try_from(edge0.vertices[side0]) else {
            return 0.0;
        };
        let Some(&base_vertex) = self.data.vertices.get(v_idx) else {
            return 0.0;
        };

        let mut total = 0.0_f32;
        for &edge_ref in &edge_refs[1..count - 1] {
            let Ok(seg_idx) = usize::try_from(edge_ref.unsigned_abs()) else {
                continue;
            };
            let Some(edge) = self.data.edges.get(seg_idx) else {
                continue;
            };
            let side = usize::from(edge_ref < 0);
            let Ok(start_idx) = usize::try_from(edge.vertices[side]) else {
                continue;
            };
            let Ok(end_idx) = usize::try_from(edge.vertices[1 - side]) else {
                continue;
            };
            let (Some(&va), Some(&vb)) = (
                self.data.vertices.get(start_idx),
                self.data.vertices.get(end_idx),
            ) else {
                continue;
            };
            let d1 = vector_subtract(&va, &base_vertex);
            let d2 = vector_subtract(&vb, &base_vertex);
            let cross = cross_product(&d1, &d2);
            total += 0.5_f32 * vector_length(&cross);
        }
        total
    }
}

fn box_on_plane_side2(abs_mins: [f32; 3], abs_maxs: [f32; 3], plane: &AasPlane) -> i32 {
    let mut corner0 = [0.0_f32; 3];
    let mut corner1 = [0.0_f32; 3];
    for i in 0..3 {
        if plane.normal[i] < 0.0 {
            corner0[i] = abs_mins[i];
            corner1[i] = abs_maxs[i];
        } else {
            corner1[i] = abs_mins[i];
            corner0[i] = abs_maxs[i];
        }
    }
    let dist1 = dot_product(&plane.normal, &corner0) - plane.dist;
    let dist2 = dot_product(&plane.normal, &corner1) - plane.dist;
    let mut sides = 0;
    if dist1 >= 0.0 {
        sides = 1;
    }
    if dist2 < 0.0 {
        sides |= 2;
    }
    sides
}

fn normalize_map_stem(map_name: &str) -> String {
    let normalized = map_name.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    let without_prefix = if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("maps/") {
        &trimmed[5..]
    } else {
        trimmed
    };
    let is_map_ext = std::path::Path::new(without_prefix)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("aas") || ext.eq_ignore_ascii_case("bsp"));
    if is_map_ext {
        without_prefix[..without_prefix.len() - 4].to_string()
    } else {
        without_prefix.to_string()
    }
}

fn load_map_with<F>(
    map_name: &str,
    checksum_mode: MapChecksumMode,
    read_file: F,
) -> Result<AasWorld, AasWorldError>
where
    F: Fn(&str) -> Result<Option<Vec<u8>>, AasWorldError>,
{
    let stem = normalize_map_stem(map_name);
    let aas_path = format!("maps/{stem}.aas");
    let checksum = match checksum_mode {
        MapChecksumMode::VerifyAgainstBsp => {
            let bsp_path = format!("maps/{stem}.bsp");
            let bsp_bytes =
                read_file(&bsp_path)?.ok_or(AasWorldError::MissingBsp { path: bsp_path })?;
            BspChecksumCheck::Require(AasWorld::bsp_checksum_for_bytes(&bsp_bytes))
        }
        MapChecksumMode::Expected(expected) => BspChecksumCheck::Require(expected),
        MapChecksumMode::Ignore => BspChecksumCheck::Ignore,
    };

    let aas_bytes = read_file(&aas_path)?.ok_or(AasWorldError::MissingAas { path: aas_path })?;
    let mut world = AasWorld::from_bytes(&aas_bytes, checksum)?;
    world.map_name = Some(stem);
    Ok(world)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aas_data::{AasBBox, AasCluster, AasEdge, AasNode, AasPortal};
    use crate::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AAS_VERSION};
    use ioq3_qcommon::pak::DEFAULT_BASEDIR;
    use std::path::Path;

    #[expect(
        clippy::too_many_lines,
        reason = "serializes all 14 AAS lumps into a v5 test binary"
    )]
    fn encode_v5_aas(data: &AasData) -> Vec<u8> {
        let mut lumps: [Vec<u8>; 14] = std::array::from_fn(|_| Vec::new());

        for r in &data.bboxes {
            lumps[0].extend_from_slice(&r.presence_type.to_le_bytes());
            lumps[0].extend_from_slice(&r.flags.to_le_bytes());
            for v in r.mins.into_iter().chain(r.maxs) {
                lumps[0].extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
        for r in &data.vertices {
            for v in r {
                lumps[1].extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
        for r in &data.planes {
            for v in r.normal {
                lumps[2].extend_from_slice(&v.to_bits().to_le_bytes());
            }
            lumps[2].extend_from_slice(&r.dist.to_bits().to_le_bytes());
            lumps[2].extend_from_slice(&r.plane_type.to_le_bytes());
        }
        for r in &data.edges {
            for v in r.vertices {
                lumps[3].extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in &data.edge_index {
            lumps[4].extend_from_slice(&v.to_le_bytes());
        }
        for r in &data.faces {
            for v in [
                r.plane_num,
                r.face_flags,
                r.num_edges,
                r.first_edge,
                r.front_area,
                r.back_area,
            ] {
                lumps[5].extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in &data.face_index {
            lumps[6].extend_from_slice(&v.to_le_bytes());
        }
        for r in &data.areas {
            for v in [r.area_num, r.num_faces, r.first_face] {
                lumps[7].extend_from_slice(&v.to_le_bytes());
            }
            for v in r.mins.into_iter().chain(r.maxs).chain(r.center) {
                lumps[7].extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
        for r in &data.area_settings {
            for v in [
                r.contents,
                r.area_flags,
                r.presence_type,
                r.cluster,
                r.cluster_area_num,
                r.num_reachable_areas,
                r.first_reachable_area,
            ] {
                lumps[8].extend_from_slice(&v.to_le_bytes());
            }
        }
        for r in &data.reachability {
            for v in [r.area_num, r.face_num, r.edge_num] {
                lumps[9].extend_from_slice(&v.to_le_bytes());
            }
            for v in r.start.into_iter().chain(r.end) {
                lumps[9].extend_from_slice(&v.to_bits().to_le_bytes());
            }
            lumps[9].extend_from_slice(&r.travel_type.to_le_bytes());
            lumps[9].extend_from_slice(&r.travel_time.to_le_bytes());
            lumps[9].extend_from_slice(&[0_u8; 2]);
        }
        for r in &data.nodes {
            lumps[10].extend_from_slice(&r.plane_num.to_le_bytes());
            for v in r.children {
                lumps[10].extend_from_slice(&v.to_le_bytes());
            }
        }
        for r in &data.portals {
            for v in [
                r.area_num,
                r.front_cluster,
                r.back_cluster,
                r.cluster_area_num[0],
                r.cluster_area_num[1],
            ] {
                lumps[11].extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in &data.portal_index {
            lumps[12].extend_from_slice(&v.to_le_bytes());
        }
        for r in &data.clusters {
            for v in [
                r.num_areas,
                r.num_reachability_areas,
                r.num_portals,
                r.first_portal,
            ] {
                lumps[13].extend_from_slice(&v.to_le_bytes());
            }
        }

        let mut bytes = vec![0_u8; AAS_HEADER_SIZE];
        bytes[0..4].copy_from_slice(&AAS_IDENT.to_le_bytes());
        bytes[4..8].copy_from_slice(&AAS_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&data.bsp_checksum.to_le_bytes());
        let mut offset = AAS_HEADER_SIZE;
        for (index, lump) in lumps.iter().enumerate() {
            let desc = 12 + index * 8;
            let ofs = i32::try_from(offset).unwrap_or(0);
            let len = i32::try_from(lump.len()).unwrap_or(0);
            bytes[desc..desc + 4].copy_from_slice(&ofs.to_le_bytes());
            bytes[desc + 4..desc + 8].copy_from_slice(&len.to_le_bytes());
            bytes.extend_from_slice(lump);
            offset += lump.len();
        }
        for (index, byte) in bytes[8..AAS_HEADER_SIZE].iter_mut().enumerate() {
            *byte ^= u8::try_from(index % 256).unwrap_or(0).wrapping_mul(119);
        }
        bytes
    }

    #[expect(
        clippy::too_many_lines,
        reason = "builds a multi-area synthetic AAS world for spatial/flag tests"
    )]
    fn synthetic_data(bsp_checksum: i32) -> AasData {
        // 3 areas split by x=0 and y=0 (with z<0 solid leaf):
        // Node 1: z >= 0 -> Node 2, z < 0 -> solid leaf 0
        // Node 2: x >= 0 -> Area 1 (x>0, z>0), x < 0 -> Node 3
        // Node 3: y >= 0 -> Area 2 (x<=0, y>0, z>0), y < 0 -> Area 3 (x<=0, y<=0, z>0)
        AasData {
            version: AAS_VERSION,
            bsp_checksum,
            bboxes: vec![AasBBox::default()],
            vertices: vec![
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],   // 1
                [10.0, 0.0, 0.0],  // 2
                [10.0, 20.0, 0.0], // 3
                [0.0, 20.0, 0.0],  // 4
            ],
            planes: vec![
                AasPlane {
                    normal: [0.0, 0.0, 1.0],
                    dist: 0.0,
                    plane_type: 2,
                },
                AasPlane {
                    normal: [1.0, 0.0, 0.0],
                    dist: 0.0,
                    plane_type: 0,
                },
                AasPlane {
                    normal: [0.0, 1.0, 0.0],
                    dist: 0.0,
                    plane_type: 1,
                },
            ],
            edges: vec![
                AasEdge::default(),
                AasEdge { vertices: [1, 2] }, // 1: (0,0)->(10,0)
                AasEdge { vertices: [2, 3] }, // 2: (10,0)->(10,20)
                AasEdge { vertices: [3, 4] }, // 3: (10,20)->(0,20)
                AasEdge { vertices: [4, 1] }, // 4: (0,20)->(0,0)
            ],
            edge_index: vec![0, -4, -3, -2, -1],
            faces: vec![
                AasFace::default(),
                AasFace {
                    plane_num: 0,
                    face_flags: FACE_GROUND,
                    num_edges: 4,
                    first_edge: 1,
                    front_area: 1,
                    back_area: 0,
                },
            ],
            face_index: vec![0, 1],
            areas: vec![
                AasArea::default(),
                AasArea {
                    area_num: 1,
                    num_faces: 1,
                    first_face: 1,
                    mins: [0.0, -50.0, 0.0],
                    maxs: [100.0, 50.0, 64.0],
                    center: [50.0, 0.0, 32.0],
                },
                AasArea {
                    area_num: 2,
                    num_faces: 0,
                    first_face: 0,
                    mins: [-100.0, 0.0, 0.0],
                    maxs: [0.0, 100.0, 64.0],
                    center: [-50.0, 50.0, 32.0],
                },
                AasArea {
                    area_num: 3,
                    num_faces: 0,
                    first_face: 0,
                    mins: [-100.0, -100.0, 0.0],
                    maxs: [0.0, 0.0, 64.0],
                    center: [-50.0, -50.0, 32.0],
                },
            ],
            area_settings: vec![
                AasAreaSettings::default(),
                AasAreaSettings {
                    contents: AREACONTENTS_TELEPORTER,
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 0,
                    num_reachable_areas: 1,
                    first_reachable_area: 1,
                },
                AasAreaSettings {
                    contents: AREACONTENTS_LAVA | AREACONTENTS_DONOTENTER,
                    area_flags: AREA_LIQUID | AREA_LADDER,
                    presence_type: PRESENCE_CROUCH,
                    cluster: -1,
                    cluster_area_num: 0,
                    num_reachable_areas: 1,
                    first_reachable_area: 2,
                },
                AasAreaSettings {
                    contents: AREACONTENTS_SLIME
                        | AREACONTENTS_JUMPPAD
                        | AREACONTENTS_CLUSTERPORTAL,
                    area_flags: 0,
                    presence_type: PRESENCE_NORMAL,
                    cluster: 2,
                    cluster_area_num: 0,
                    num_reachable_areas: 0,
                    first_reachable_area: 0,
                },
            ],
            reachability: vec![
                AasReachability::default(),
                AasReachability {
                    area_num: 2,
                    face_num: 1,
                    edge_num: 1,
                    start: [5.0, 5.0, 1.0],
                    end: [-5.0, 5.0, 1.0],
                    travel_type: TRAVEL_WALK,
                    travel_time: 50,
                },
                AasReachability {
                    area_num: 3,
                    face_num: 0,
                    edge_num: 0,
                    start: [-5.0, 5.0, 1.0],
                    end: [-5.0, -5.0, 1.0],
                    travel_type: TRAVEL_JUMP | TRAVELFLAG_NOTTEAM1,
                    travel_time: 120,
                },
            ],
            nodes: vec![
                AasNode::default(),
                AasNode {
                    plane_num: 0,
                    children: [2, 0],
                },
                AasNode {
                    plane_num: 1,
                    children: [-1, 3],
                },
                AasNode {
                    plane_num: 2,
                    children: [-2, -3],
                },
            ],
            portals: vec![
                AasPortal::default(),
                AasPortal {
                    area_num: 2,
                    front_cluster: 1,
                    back_cluster: 2,
                    cluster_area_num: [1, 1],
                },
            ],
            portal_index: vec![1],
            clusters: vec![
                AasCluster::default(),
                AasCluster {
                    num_areas: 2,
                    num_reachability_areas: 2,
                    num_portals: 1,
                    first_portal: 0,
                },
                AasCluster {
                    num_areas: 2,
                    num_reachability_areas: 2,
                    num_portals: 1,
                    first_portal: 0,
                },
            ],
        }
    }

    #[test]
    fn area_id_boundaries() {
        assert_eq!(AreaId::new(0), None);
        assert_eq!(AreaId::new(-1), None);
        assert_eq!(AreaId::new(i32::MIN), None);
        let one = AreaId::new(1).expect("positive area id");
        assert_eq!(one.as_i32(), 1);
        assert_eq!(one.index(), 1);
        assert_eq!(AreaId::from_usize(0), None);
        assert_eq!(AreaId::from_usize(usize::MAX), None);
        assert_eq!(AreaId::new(i32::MAX).map(AreaId::as_i32), Some(i32::MAX));
    }

    #[test]
    fn from_data_and_bytes_validate_and_check_checksum() {
        let mut invalid = synthetic_data(123);
        invalid.nodes.truncate(1);
        assert!(matches!(
            AasWorld::from_data(invalid),
            Err(AasWorldError::Validation(
                AasValidationError::MissingRootNode { .. }
            ))
        ));

        let data = synthetic_data(123);
        let bytes = encode_v5_aas(&data);
        assert!(matches!(
            AasWorld::from_bytes(&bytes, BspChecksumCheck::Require(999)),
            Err(AasWorldError::BspChecksumMismatch {
                expected: 999,
                actual: 123
            })
        ));
        let ok = AasWorld::from_bytes(&bytes, BspChecksumCheck::Require(123))
            .expect("matching checksum loads");
        assert_eq!(ok.bsp_checksum(), 123);
        assert_eq!(ok.version(), AAS_VERSION);
        assert_eq!(ok.num_areas(), 4);
        assert!(AasWorld::from_bytes(&bytes, BspChecksumCheck::Ignore).is_ok());
    }

    #[test]
    fn load_map_from_fs_verifies_bsp_checksum_and_normalizes_names() {
        let dir = std::env::temp_dir().join(format!("ioq3-aas-world-fs-{}", std::process::id()));
        let maps_dir = dir.join("maps");
        std::fs::create_dir_all(&maps_dir).expect("create temp maps dir");

        let bsp_bytes = b"IBSP-synthetic-map-bytes";
        let checksum = AasWorld::bsp_checksum_for_bytes(bsp_bytes);
        let aas_bytes = encode_v5_aas(&synthetic_data(checksum));
        std::fs::write(maps_dir.join("testmap.bsp"), bsp_bytes).expect("write bsp");
        std::fs::write(maps_dir.join("testmap.aas"), &aas_bytes).expect("write aas");

        let fs = FileSystem::new(&dir);
        for name in ["testmap", "maps/testmap", "testmap.aas", "maps/testmap.bsp"] {
            let world = AasWorld::load_map_from_fs(&fs, name, MapChecksumMode::VerifyAgainstBsp)
                .expect("load map with matching BSP");
            assert_eq!(world.map_name(), Some("testmap"));
            assert_eq!(world.bsp_checksum(), checksum);
        }

        std::fs::write(maps_dir.join("testmap.bsp"), b"modified-bsp").expect("modify bsp");
        assert!(matches!(
            AasWorld::load_map_from_fs(&fs, "testmap", MapChecksumMode::VerifyAgainstBsp),
            Err(AasWorldError::BspChecksumMismatch { .. })
        ));
        assert!(AasWorld::load_map_from_fs(&fs, "testmap", MapChecksumMode::Ignore).is_ok());

        std::fs::remove_file(maps_dir.join("testmap.bsp")).expect("remove bsp");
        assert!(matches!(
            AasWorld::load_map_from_fs(&fs, "testmap", MapChecksumMode::VerifyAgainstBsp),
            Err(AasWorldError::MissingBsp { .. })
        ));

        std::fs::remove_file(maps_dir.join("testmap.aas")).expect("remove aas");
        assert!(matches!(
            AasWorld::load_map_from_fs(&fs, "testmap", MapChecksumMode::Ignore),
            Err(AasWorldError::MissingAas { .. })
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spatial_and_reachability_queries_work_on_synthetic_world() {
        let world = AasWorld::from_data(synthetic_data(0)).expect("valid synthetic world");
        let a1 = world.area_id(1).expect("area 1");
        let a2 = world.area_id(2).expect("area 2");
        let a3 = world.area_id(3).expect("area 3");

        assert_eq!(world.point_area_num([5.0, 5.0, 5.0]), Some(a1));
        assert_eq!(world.point_area_num([-5.0, 5.0, 5.0]), Some(a2));
        assert_eq!(world.point_area_num([-5.0, -5.0, 5.0]), Some(a3));
        assert_eq!(world.point_area_num([5.0, 5.0, -1.0]), None);

        assert_eq!(
            world.point_presence_type([5.0, 5.0, 5.0]),
            PRESENCE_NORMAL | PRESENCE_CROUCH
        );
        assert_eq!(world.point_presence_type([5.0, 5.0, -1.0]), PRESENCE_NONE);

        let info = world.area_info(a1).expect("area 1 info");
        assert_eq!(info.cluster, 1);
        assert_eq!(info.flags, AREA_GROUNDED);
        assert_eq!(world.area_cluster(a2), Some(-1));
        assert_eq!(world.area_reachability_count(a1), 1);
        assert_eq!(world.area_reachabilities(a1)[0].area_num, 2);
        assert_eq!(world.cluster_portals(1), Some(&[1][..]));
        assert_eq!(world.cluster_portals(0), None);

        assert!(world.area_grounded(a1));
        assert!(world.area_teleporter(a1));
        assert!(world.area_crouch(a2));
        assert!(world.area_swim(a2));
        assert!(world.area_lava(a2));
        assert!(world.area_ladder(a2));
        assert!(world.area_do_not_enter(a2));
        assert!(world.area_slime(a3));
        assert!(world.area_jump_pad(a3));
        assert!(world.area_cluster_portal(a3));

        assert!(world.point_inside_face(1, [5.0, 10.0, 0.0], 0.01));
        assert!(!world.point_inside_face(1, [15.0, 10.0, 0.0], 0.01));
        assert_eq!(world.area_ground_face(a1, [5.0, 10.0, 0.0]), Some(1));
        assert!((world.area_ground_face_area(a1) - 200.0).abs() < 1e-4);

        assert_eq!(
            world.bbox_areas([-10.0, -10.0, 1.0], [10.0, 10.0, 10.0], 0),
            Vec::new()
        );
        assert_eq!(
            world
                .bbox_areas([-10.0, -10.0, 1.0], [10.0, 10.0, 10.0], 10)
                .len(),
            3
        );
        assert_eq!(
            world.trace_areas([5.0, 5.0, 5.0], [-5.0, -1.0, 5.0], 0),
            Vec::new()
        );
        let traced = world.trace_areas([5.0, 5.0, 5.0], [-5.0, -1.0, 5.0], 10);
        assert_eq!(traced.len(), 3);
        assert_eq!(traced[0].0, a1);
        assert_eq!(traced[1].0, a2);
        assert_eq!(traced[2].0, a3);

        assert_eq!(
            AasWorld::presence_type_bounding_box(PRESENCE_NORMAL),
            Some(([-15.0, -15.0, -24.0], [15.0, 15.0, 32.0]))
        );
        assert_eq!(AasWorld::presence_type_bounding_box(PRESENCE_NONE), None);

        assert_eq!(
            AasWorld::travel_flag_for_type(TRAVEL_JUMP | TRAVELFLAG_NOTTEAM1),
            TFL_JUMP | TFL_NOTTEAM1
        );
        assert_eq!(AasWorld::travel_flag_for_type(-1), TFL_INVALID);

        let proj =
            AasWorld::project_point_onto_vector([3.0, 4.0, 5.0], [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        assert!((proj[0] - 3.0).abs() < 1e-5);
        assert!(proj[1].abs() < 1e-5);
        assert!(proj[2].abs() < 1e-5);
    }

    #[test]
    fn loads_available_pk3_maps_with_bsp_checksum_verification() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.exists() {
            eprintln!("skipping PK3 AasWorld corpus test: {DEFAULT_BASEDIR} missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open local baseq3 PK3 archives");
        let aas_maps = paks.file_list("maps", ".aas");
        assert!(!aas_maps.is_empty(), "expected local AAS maps");

        let mut verified = 0_usize;
        let mut missing_bsp = 0_usize;
        for aas_name in aas_maps {
            let stem = normalize_map_stem(&aas_name);
            let bsp_entry = format!("maps/{stem}.bsp");
            if paks.contains_file(&bsp_entry) {
                let world = AasWorld::load_map_from_pak(
                    &paks,
                    &aas_name,
                    MapChecksumMode::VerifyAgainstBsp,
                )
                .unwrap_or_else(|error| panic!("failed to load {aas_name}: {error}"));
                assert!(world.num_areas() > 1, "{aas_name} should have areas");
                let first_area = world.area_id(1).expect("area 1 exists");
                let info = world.area_info(first_area).expect("area 1 info exists");
                let _ = world.point_area_num(info.center);
                let _ = world.area_reachabilities(first_area);
                verified += 1;
            } else {
                assert!(matches!(
                    AasWorld::load_map_from_pak(
                        &paks,
                        &aas_name,
                        MapChecksumMode::VerifyAgainstBsp
                    ),
                    Err(AasWorldError::MissingBsp { .. })
                ));
                let world = AasWorld::load_map_from_pak(&paks, &aas_name, MapChecksumMode::Ignore)
                    .unwrap_or_else(|error| {
                        panic!("failed to load {aas_name} without BSP: {error}")
                    });
                assert!(world.num_areas() > 1);
                missing_bsp += 1;
            }
        }
        eprintln!(
            "AasWorld verified {verified} maps against BSP checksums ({missing_bsp} without companion BSP)"
        );
        assert!(
            verified > 0,
            "expected at least one verified BSP/AAS map pair"
        );
    }
}
