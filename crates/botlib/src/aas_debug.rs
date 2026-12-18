//! AAS runtime frame clock, BSP entity query store, world/optimization summaries,
//! and route path diagnostics (`code/botlib/be_aas_main.c`, `be_aas_bspq3.c`,
//! `be_aas_optimize.c`).
//!
//! This module provides:
//! - [`AasBspEntities`]: a 1-based BSP entity key-value store matching
//!   `AAS_ParseBSPEntities`, `AAS_NextBSPEntity`, `AAS_ValueForBSPEpairKey`,
//!   `AAS_VectorForBSPEpairKey`, `AAS_FloatForBSPEpairKey`,
//!   `AAS_IntForBSPEpairKey`, and [`bsp_model_mins_maxs_origin`].
//! - [`AasClock`] and [`aas_swimming`]: monotonic AAS frame clock / lifecycle host
//!   and liquid-immersion check.
//! - [`summarize_aas_world`], [`inspect_aas_optimization`], and [`trace_route_path`]:
//!   read-only world/optimization summaries and cycle-free multi-hop route tracing.

use std::collections::HashSet;
use std::fmt;

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::q_math::{VEC3_ORIGIN, radius_from_bounds};

use crate::aas_data::AasFace;
use crate::aas_route::AasRouting;
use crate::aas_world::{
    AREA_GROUNDED, AREA_LIQUID, AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA, AREACONTENTS_SLIME,
    AREACONTENTS_TELEPORTER, AREACONTENTS_WATER, AasWorld, AreaId, FACE_LADDER, TRAVEL_ELEVATOR,
    TRAVEL_FUNCBOB, TRAVEL_JUMPPAD, TRAVELTYPE_MASK,
};
use crate::script::{
    SCFL_NOSTRINGESCAPECHARS, SCFL_NOSTRINGWHITESPACES, Script, ScriptError, TokenType,
    strip_double_quotes,
};

/// Vertical probe offset below `origin` used by [`aas_swimming`], corresponding
/// to the bottom of the standard Quake III player bounding box (`mins.z = -24`).
pub const SWIMMING_PROBE_Z_OFFSET: f32 = 24.0;

/// Bitmask of AAS area contents considered swimmable liquid (`LAVA | SLIME | WATER`).
const LIQUID_AREA_CONTENTS: i32 = AREACONTENTS_LAVA | AREACONTENTS_SLIME | AREACONTENTS_WATER;

// ============================================================================
// BSP Entity Query Store (`be_aas_bspq3.c`)
// ============================================================================

/// Error returned while parsing a BSP entity lump with [`AasBspEntities::parse`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BspEntityParseError {
    /// Underlying script tokenization error (`l_script.c`).
    Script(ScriptError),
    /// Encountered a token other than `{` at entity top level.
    UnexpectedToken {
        /// 1-based source line where the unexpected token appeared.
        line: u32,
        /// Text of the unexpected token.
        found: String,
    },
    /// Encountered a non-string token where a quoted epair key was expected.
    ExpectedQuotedKey {
        /// 1-based source line where the invalid key token appeared.
        line: u32,
        /// Text of the invalid token.
        found: String,
    },
    /// Reached end of entity lump before the closing `}` of an entity block.
    UnclosedEntity {
        /// 1-based source line of the unmatched `{`.
        open_line: u32,
    },
}

impl fmt::Display for BspEntityParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Script(error) => write!(f, "BSP entity script error: {error}"),
            Self::UnexpectedToken { line, found } => {
                write!(f, "line {line}: expected '{{', found '{found}'")
            }
            Self::ExpectedQuotedKey { line, found } => {
                write!(f, "line {line}: expected quoted key, found '{found}'")
            }
            Self::UnclosedEntity { open_line } => {
                write!(f, "missing '}}' for entity opened on line {open_line}")
            }
        }
    }
}

impl std::error::Error for BspEntityParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Script(error) => Some(error),
            Self::UnexpectedToken { .. }
            | Self::ExpectedQuotedKey { .. }
            | Self::UnclosedEntity { .. } => None,
        }
    }
}

impl From<ScriptError> for BspEntityParseError {
    fn from(error: ScriptError) -> Self {
        Self::Script(error)
    }
}

/// Key-value property pair belonging to a BSP entity (`bsp_epair_t`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BspEpair {
    /// Property key name with enclosing double quotes removed.
    pub key: String,
    /// Property value text with enclosing double quotes removed.
    pub value: String,
}

/// Single parsed BSP entity containing its property pairs (`bsp_entity_t`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BspEntityRecord {
    /// Property pairs belonging to this entity in parsed order.
    pub epairs: Vec<BspEpair>,
}

/// Parsed BSP entity query store matching the 1-based indexing of `be_aas_bspq3.c`.
///
/// Valid entity handles run from `1` through `self.len()` inclusive; handle `0`
/// is reserved as the sentinel/start cursor for [`Self::next_bsp_entity`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AasBspEntities {
    entities: Vec<BspEntityRecord>,
}

impl AasBspEntities {
    /// Parse a raw BSP entity lump string into a queryable store (`AAS_ParseBSPEntities`).
    ///
    /// Uses the botlib script tokenizer with `SCFL_NOSTRINGWHITESPACES | SCFL_NOSTRINGESCAPECHARS`,
    /// stripping enclosing double quotes from every key and value.
    ///
    /// # Errors
    ///
    /// Returns [`BspEntityParseError`] if the lump contains syntax errors, unquoted
    /// keys or values, or an unclosed `{` block.
    pub fn parse(entity_data: &str) -> Result<Self, BspEntityParseError> {
        let mut script = Script::load_memory("entdata", entity_data.as_bytes())?;
        script.set_script_flags(SCFL_NOSTRINGWHITESPACES | SCFL_NOSTRINGESCAPECHARS);

        let mut entities = Vec::new();
        while let Some(open_token) = script.ps_read_token()? {
            if open_token.string != "{" {
                return Err(BspEntityParseError::UnexpectedToken {
                    line: open_token.line,
                    found: open_token.string,
                });
            }
            let open_line = open_token.line;
            let mut epairs = Vec::new();
            let mut closed = false;

            while let Some(token) = script.ps_read_token()? {
                if token.string == "}" {
                    closed = true;
                    break;
                }
                if token.kind != TokenType::String {
                    return Err(BspEntityParseError::ExpectedQuotedKey {
                        line: token.line,
                        found: token.string,
                    });
                }
                let key = strip_double_quotes(&token.string);
                let value_token = script.ps_expect_token_type(TokenType::String, 0)?;
                let value = strip_double_quotes(&value_token.string);
                epairs.push(BspEpair { key, value });
            }

            if !closed {
                return Err(BspEntityParseError::UnclosedEntity { open_line });
            }
            entities.push(BspEntityRecord { epairs });
        }

        Ok(Self { entities })
    }

    /// Parse the entity lump stored in a loaded [`ClipMap`].
    ///
    /// # Errors
    ///
    /// Returns [`BspEntityParseError`] if `clip.entity_string` is malformed.
    pub fn from_clip_map(clip: &ClipMap) -> Result<Self, BspEntityParseError> {
        Self::parse(&clip.entity_string)
    }

    /// Construct a query store directly from prebuilt entity records.
    #[must_use]
    pub fn from_records(entities: Vec<BspEntityRecord>) -> Self {
        Self { entities }
    }

    /// Return the number of parsed BSP entities (excluding the `0` sentinel).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Return `true` when no BSP entities are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Return the [`BspEntityRecord`] for 1-based entity handle `ent`, or `None` if out of range.
    #[must_use]
    pub fn entity(&self, ent: usize) -> Option<&BspEntityRecord> {
        ent.checked_sub(1).and_then(|idx| self.entities.get(idx))
    }

    /// Iterate over `(entity_handle, &BspEntityRecord)` pairs with 1-based handles `1..=len`.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &BspEntityRecord)> {
        self.entities
            .iter()
            .enumerate()
            .map(|(idx, record)| (idx + 1, record))
    }

    /// Return the next valid 1-based entity handle after `ent` (`AAS_NextBSPEntity`).
    ///
    /// Passing `0` returns the first entity (`Some(1)`) when non-empty; passing `ent`
    /// returns `Some(ent + 1)` while within `1..=self.len()`, or `None` once exhausted.
    #[must_use]
    pub fn next_bsp_entity(&self, ent: usize) -> Option<usize> {
        let next = ent.checked_add(1)?;
        (next >= 1 && next <= self.entities.len()).then_some(next)
    }

    /// Look up the string value for `key` on 1-based entity `ent` (`AAS_ValueForBSPEpairKey`).
    ///
    /// Key matching is ASCII case-insensitive. When duplicate keys appear on the same
    /// entity, the last parsed entry wins, matching C's prepended epair list.
    #[must_use]
    pub fn value_for_bsp_epair_key(&self, ent: usize, key: &str) -> Option<&str> {
        let record = self.entity(ent)?;
        record
            .epairs
            .iter()
            .rev()
            .find(|epair| epair.key.eq_ignore_ascii_case(key))
            .map(|epair| epair.value.as_str())
    }

    /// Parse a 3-component floating-point vector for `key` on entity `ent`
    /// (`AAS_VectorForBSPEpairKey`).
    ///
    /// Returns `None` if `ent` or `key` is missing, or if the value does not contain
    /// exactly three finite whitespace-separated numbers.
    #[must_use]
    pub fn vector_for_bsp_epair_key(&self, ent: usize, key: &str) -> Option<[f32; 3]> {
        let raw = self.value_for_bsp_epair_key(ent, key)?;
        let mut parts = raw.split_whitespace();
        let x = parts
            .next()?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?;
        let y = parts
            .next()?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?;
        let z = parts
            .next()?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?;
        if parts.next().is_some() {
            return None;
        }
        Some([x, y, z])
    }

    /// Parse a finite floating-point scalar for `key` on entity `ent`
    /// (`AAS_FloatForBSPEpairKey`).
    #[must_use]
    pub fn float_for_bsp_epair_key(&self, ent: usize, key: &str) -> Option<f32> {
        self.value_for_bsp_epair_key(ent, key)?
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
    }

    /// Parse a signed 32-bit integer for `key` on entity `ent` (`AAS_IntForBSPEpairKey`).
    #[must_use]
    pub fn int_for_bsp_epair_key(&self, ent: usize, key: &str) -> Option<i32> {
        self.value_for_bsp_epair_key(ent, key)?
            .trim()
            .parse::<i32>()
            .ok()
    }

    /// Return all 1-based entity handles whose `classname` matches `classname`
    /// (ASCII case-insensitive).
    #[must_use]
    pub fn find_by_classname(&self, classname: &str) -> Vec<usize> {
        let mut matches = Vec::new();
        let mut cursor = 0_usize;
        while let Some(ent) = self.next_bsp_entity(cursor) {
            if self
                .value_for_bsp_epair_key(ent, "classname")
                .is_some_and(|value| value.eq_ignore_ascii_case(classname))
            {
                matches.push(ent);
            }
            cursor = ent;
        }
        matches
    }

    /// Parse an inline BSP model number (`*N`) from entity `ent`'s `model` key, if present.
    #[must_use]
    pub fn inline_model_num(&self, ent: usize) -> Option<usize> {
        self.value_for_bsp_epair_key(ent, "model")
            .and_then(parse_inline_model_num)
    }

    /// Compute `(mins, maxs, origin)` for BSP inline model `model_num` rotated by `angles`
    /// (`AAS_BSPModelMinsMaxsOrigin`).
    ///
    /// Delegates to [`bsp_model_mins_maxs_origin`].
    #[must_use]
    pub fn bsp_model_mins_maxs_origin(
        clip: &ClipMap,
        model_num: usize,
        angles: [f32; 3],
    ) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
        bsp_model_mins_maxs_origin(clip, model_num, angles)
    }
}

/// Parse a Quake III inline BSP brush model reference such as `"*1"` into `Some(1)`.
#[must_use]
pub fn parse_inline_model_num(model: &str) -> Option<usize> {
    model.trim().strip_prefix('*')?.parse::<usize>().ok()
}

/// Compute `(mins, maxs, origin)` for BSP inline model `model_num` at `angles`
/// (`AAS_BSPModelMinsMaxsOrigin` / `BotImport_BSPModelMinsMaxsOrigin`).
///
/// When any component of `angles` is non-zero, expands the axial bounds to the
/// rotation-safe cube `[-r, -r, -r]..=[r, r, r]` where `r = radius_from_bounds(mins, maxs)`.
/// `origin` is always `[0.0, 0.0, 0.0]`, matching `sv_bot.c`.
/// Returns `None` if `model_num` is out of range for `clip`.
#[must_use]
pub fn bsp_model_mins_maxs_origin(
    clip: &ClipMap,
    model_num: usize,
    angles: [f32; 3],
) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
    let (mut mins, mut maxs) = clip.model_bounds(model_num)?;
    let is_rotated = angles[0] != 0.0 || angles[1] != 0.0 || angles[2] != 0.0;
    if is_rotated {
        let radius = radius_from_bounds(&mins, &maxs);
        mins = [-radius, -radius, -radius];
        maxs = [radius, radius, radius];
    }
    Some((mins, maxs, VEC3_ORIGIN))
}

// ============================================================================
// AAS Frame Clock & Map Host (`be_aas_main.c`)
// ============================================================================

/// Error returned by [`AasClock::start_frame`] when the supplied timestamp is invalid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AasFrameError {
    /// Frame timestamp is `NaN` or infinite.
    NonFiniteTime {
        /// Rejected timestamp value.
        time: f32,
    },
    /// Frame timestamp is negative.
    NegativeTime {
        /// Rejected negative timestamp value.
        time: f32,
    },
    /// Frame timestamp moved backward relative to the previous frame.
    NonMonotonicTime {
        /// Timestamp recorded on the previous frame.
        previous: f32,
        /// Rejected earlier timestamp.
        current: f32,
    },
}

impl fmt::Display for AasFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteTime { time } => write!(f, "AAS frame time is not finite: {time}"),
            Self::NegativeTime { time } => write!(f, "AAS frame time is negative: {time}"),
            Self::NonMonotonicTime { previous, current } => {
                write!(
                    f,
                    "AAS frame time moved backward from {previous} to {current}"
                )
            }
        }
    }
}

impl std::error::Error for AasFrameError {}

/// Lifecycle state of the AAS runtime host (`aasworld.loaded` / `aasworld.initialized`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AasHostState {
    /// No AAS map is loaded (`loaded = false`, `initialized = false`).
    #[default]
    Unloaded,
    /// An AAS map has been loaded and is awaiting initialization (`loaded = true`, `initialized = false`).
    Loaded,
    /// The loaded AAS map has completed initialization (`loaded = true`, `initialized = true`).
    Initialized,
}

/// Monotonic AAS frame clock and map lifecycle host (`be_aas_main.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasClock {
    time: f32,
    last_delta: f32,
    num_frames: u64,
    state: AasHostState,
}

impl AasClock {
    /// Construct an unloaded AAS clock starting at time `0.0` and frame `0`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            time: 0.0,
            last_delta: 0.0,
            num_frames: 0,
            state: AasHostState::Unloaded,
        }
    }

    /// Advance the AAS runtime clock to `time` and return the elapsed frame delta
    /// (`AAS_StartFrame`).
    ///
    /// When the host is in [`AasHostState::Loaded`], advances it to
    /// [`AasHostState::Initialized`] just as `AAS_StartFrame` invokes `AAS_ContinueInit`.
    /// On error, the clock state is left unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`AasFrameError::NonFiniteTime`] if `time` is `NaN` or infinite,
    /// [`AasFrameError::NegativeTime`] if `time < 0.0`, or
    /// [`AasFrameError::NonMonotonicTime`] if `time < self.aas_time()`.
    pub fn start_frame(&mut self, time: f32) -> Result<f32, AasFrameError> {
        if !time.is_finite() {
            return Err(AasFrameError::NonFiniteTime { time });
        }
        if time < 0.0 {
            return Err(AasFrameError::NegativeTime { time });
        }
        if time < self.time {
            return Err(AasFrameError::NonMonotonicTime {
                previous: self.time,
                current: time,
            });
        }
        let delta = time - self.time;
        self.time = time;
        self.last_delta = delta;
        self.num_frames = self.num_frames.saturating_add(1);
        if self.state == AasHostState::Loaded {
            self.state = AasHostState::Initialized;
        }
        Ok(delta)
    }

    /// Return the current AAS simulation time in seconds (`AAS_Time`).
    #[must_use]
    pub const fn aas_time(&self) -> f32 {
        self.time
    }

    /// Return the frame delta computed by the most recent [`Self::start_frame`] call.
    #[must_use]
    pub const fn last_delta(&self) -> f32 {
        self.last_delta
    }

    /// Return the total number of frames processed by [`Self::start_frame`].
    #[must_use]
    pub const fn num_frames(&self) -> u64 {
        self.num_frames
    }

    /// Return the current host lifecycle state.
    #[must_use]
    pub const fn state(&self) -> AasHostState {
        self.state
    }

    /// Return `true` if an AAS map is currently loaded (`AAS_Loaded`).
    #[must_use]
    pub const fn is_loaded(&self) -> bool {
        matches!(self.state, AasHostState::Loaded | AasHostState::Initialized)
    }

    /// Return `true` if the loaded AAS map has been initialized (`AAS_Initialized`).
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        matches!(self.state, AasHostState::Initialized)
    }

    /// Transition the host to [`AasHostState::Loaded`] as performed by `AAS_LoadMap`.
    pub const fn mark_loaded(&mut self) {
        self.state = AasHostState::Loaded;
    }

    /// Transition the host to [`AasHostState::Initialized`] (`AAS_SetInitialized`).
    pub const fn set_initialized(&mut self) {
        self.state = AasHostState::Initialized;
    }

    /// Reset time, frame count, and lifecycle state to unloaded (`AAS_Shutdown`).
    pub const fn shutdown(&mut self) {
        self.time = 0.0;
        self.last_delta = 0.0;
        self.num_frames = 0;
        self.state = AasHostState::Unloaded;
    }
}

/// Return `true` if the AAS area at `origin - [0, 0, 24]` contains lava, slime, or water
/// (`AAS_Swimming`).
///
/// Samples `world` at `[origin[0], origin[1], origin[2] - 24.0]` and checks
/// `AREACONTENTS_LAVA | AREACONTENTS_SLIME | AREACONTENTS_WATER`.
#[must_use]
pub fn aas_swimming(world: &AasWorld, origin: [f32; 3]) -> bool {
    let probe = [origin[0], origin[1], origin[2] - SWIMMING_PROBE_Z_OFFSET];
    world
        .point_area_num(probe)
        .and_then(|area| world.area_settings(area))
        .is_some_and(|settings| (settings.contents & LIQUID_AREA_CONTENTS) != 0)
}

/// Project `point` orthogonally onto the infinite line passing through `start` and `end`
/// (`AAS_ProjectPointOntoVector`).
#[must_use]
pub fn aas_project_point_onto_vector(point: [f32; 3], start: [f32; 3], end: [f32; 3]) -> [f32; 3] {
    AasWorld::project_point_onto_vector(point, start, end)
}

// ============================================================================
// AAS Area, Optimization & Route Path Diagnostics (`be_aas_optimize.c`)
// ============================================================================

/// Aggregate summary of an [`AasWorld`] and optional [`AasBspEntities`] store.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasWorldSummary {
    /// Number of non-dummy AAS areas (`areas.len().saturating_sub(1)`).
    pub area_count: usize,
    /// Number of non-dummy AAS faces (`faces.len().saturating_sub(1)`).
    pub face_count: usize,
    /// Number of non-dummy reachability links (`reachability.len().saturating_sub(1)`).
    pub reachability_count: usize,
    /// Number of non-dummy routing clusters (`clusters.len().saturating_sub(1)`).
    pub cluster_count: usize,
    /// Number of non-dummy cluster portals (`portals.len().saturating_sub(1)`).
    pub portal_count: usize,
    /// Number of areas carrying `AREA_GROUNDED`.
    pub grounded_areas: usize,
    /// Number of areas flagged as swimmable liquid (`AREA_LIQUID`).
    pub swim_areas: usize,
    /// Number of areas carrying `AREACONTENTS_JUMPPAD`.
    pub jumppad_areas: usize,
    /// Number of areas carrying `AREACONTENTS_TELEPORTER`.
    pub teleporter_areas: usize,
    /// Number of parsed BSP entities when `bsp_entities` is provided (`0` otherwise).
    pub bsp_entity_count: usize,
}

/// Compute aggregate geometry, area-classification, routing, and entity counts for `world`.
#[must_use]
pub fn summarize_aas_world(
    world: &AasWorld,
    bsp_entities: Option<&AasBspEntities>,
) -> AasWorldSummary {
    let data = world.data();
    let mut grounded_areas = 0_usize;
    let mut swim_areas = 0_usize;
    let mut jumppad_areas = 0_usize;
    let mut teleporter_areas = 0_usize;

    for settings in data.area_settings.iter().skip(1) {
        if (settings.area_flags & AREA_GROUNDED) != 0 {
            grounded_areas += 1;
        }
        if (settings.area_flags & AREA_LIQUID) != 0 {
            swim_areas += 1;
        }
        if (settings.contents & AREACONTENTS_JUMPPAD) != 0 {
            jumppad_areas += 1;
        }
        if (settings.contents & AREACONTENTS_TELEPORTER) != 0 {
            teleporter_areas += 1;
        }
    }

    AasWorldSummary {
        area_count: data.areas.len().saturating_sub(1),
        face_count: data.faces.len().saturating_sub(1),
        reachability_count: data.reachability.len().saturating_sub(1),
        cluster_count: data.clusters.len().saturating_sub(1),
        portal_count: data.portals.len().saturating_sub(1),
        grounded_areas,
        swim_areas,
        jumppad_areas,
        teleporter_areas,
        bsp_entity_count: bsp_entities.map_or(0, AasBspEntities::len),
    }
}

/// Read-only inspection report predicting what `AAS_Optimize` (`be_aas_optimize.c`)
/// would retain or strip from an [`AasWorld`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasOptimizationReport {
    /// Total vertices currently present in the world.
    pub total_vertices: usize,
    /// Distinct vertices referenced by retained ladder faces.
    pub retained_vertices: usize,
    /// Total non-dummy edges currently present in the world.
    pub total_edges: usize,
    /// Distinct non-dummy edges referenced by retained ladder faces.
    pub retained_edges: usize,
    /// Total non-dummy faces currently present in the world.
    pub total_faces: usize,
    /// Ladder faces (`FACE_LADDER`) referenced by areas and retained by `AAS_KeepFace`.
    pub retained_faces: usize,
    /// Non-retained faces that `AAS_Optimize` would discard.
    pub droppable_faces: usize,
    /// Reachabilities whose `face_num`/`edge_num` carry special non-index payloads
    /// (`TRAVEL_ELEVATOR`, `TRAVEL_JUMPPAD`, `TRAVEL_FUNCBOB`).
    pub special_encoded_reachabilities: usize,
    /// `true` when zero droppable faces remain.
    pub is_optimized: bool,
}

/// Return `true` if `face` is retained by `AAS_KeepFace` in `be_aas_optimize.c`
/// (only `FACE_LADDER` faces are kept).
#[must_use]
pub const fn aas_keep_face(face: &AasFace) -> bool {
    (face.face_flags & FACE_LADDER) != 0
}

/// Return `true` if `travel_type` encodes non-index payload data in `face_num`/`edge_num`
/// (`TRAVEL_ELEVATOR`, `TRAVEL_JUMPPAD`, or `TRAVEL_FUNCBOB`) and is skipped during
/// `AAS_Optimize` face/edge index remapping.
#[must_use]
pub const fn reachability_uses_encoded_face_edge(travel_type: i32) -> bool {
    matches!(
        travel_type & TRAVELTYPE_MASK,
        TRAVEL_ELEVATOR | TRAVEL_JUMPPAD | TRAVEL_FUNCBOB
    )
}

/// Inspect `world` to determine which faces, edges, vertices, and reachabilities
/// would be kept or discarded by `AAS_Optimize` (`be_aas_optimize.c`).
#[must_use]
pub fn inspect_aas_optimization(world: &AasWorld) -> AasOptimizationReport {
    let data = world.data();
    let mut kept_faces = vec![false; data.faces.len()];
    let mut kept_edges = vec![false; data.edges.len()];
    let mut kept_vertices = vec![false; data.vertices.len()];

    for area in data.areas.iter().skip(1) {
        let Ok(first_face) = usize::try_from(area.first_face) else {
            continue;
        };
        let Ok(num_faces) = usize::try_from(area.num_faces) else {
            continue;
        };
        let Some(face_end) = first_face.checked_add(num_faces) else {
            continue;
        };
        let Some(face_refs) = data.face_index.get(first_face..face_end) else {
            continue;
        };
        for &face_ref in face_refs {
            let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
                continue;
            };
            if face_idx == 0 {
                continue;
            }
            let Some(face) = data.faces.get(face_idx) else {
                continue;
            };
            if !aas_keep_face(face) {
                continue;
            }
            let Some(face_slot) = kept_faces.get_mut(face_idx) else {
                continue;
            };
            if *face_slot {
                continue;
            }
            *face_slot = true;

            mark_face_edges_and_vertices(data, face, &mut kept_edges, &mut kept_vertices);
        }
    }

    let total_faces = data.faces.len().saturating_sub(1);
    let retained_faces = kept_faces.iter().skip(1).filter(|&&kept| kept).count();
    let droppable_faces = total_faces.saturating_sub(retained_faces);

    let total_edges = data.edges.len().saturating_sub(1);
    let retained_edges = kept_edges.iter().skip(1).filter(|&&kept| kept).count();

    let total_vertices = data.vertices.len();
    let retained_vertices = kept_vertices.iter().filter(|&&kept| kept).count();

    let special_encoded_reachabilities = data
        .reachability
        .iter()
        .skip(1)
        .filter(|reach| reachability_uses_encoded_face_edge(reach.travel_type))
        .count();

    AasOptimizationReport {
        total_vertices,
        retained_vertices,
        total_edges,
        retained_edges,
        total_faces,
        retained_faces,
        droppable_faces,
        special_encoded_reachabilities,
        is_optimized: droppable_faces == 0,
    }
}

fn mark_face_edges_and_vertices(
    data: &crate::aas_data::AasData,
    face: &AasFace,
    kept_edges: &mut [bool],
    kept_vertices: &mut [bool],
) {
    let Ok(first_edge) = usize::try_from(face.first_edge) else {
        return;
    };
    let Ok(num_edges) = usize::try_from(face.num_edges) else {
        return;
    };
    let Some(edge_end) = first_edge.checked_add(num_edges) else {
        return;
    };
    let Some(edge_refs) = data.edge_index.get(first_edge..edge_end) else {
        return;
    };

    for &edge_ref in edge_refs {
        let Ok(edge_idx) = usize::try_from(edge_ref.unsigned_abs()) else {
            continue;
        };
        if edge_idx == 0 {
            continue;
        }
        let Some(edge_slot) = kept_edges.get_mut(edge_idx) else {
            continue;
        };
        if *edge_slot {
            continue;
        }
        *edge_slot = true;
        let Some(edge) = data.edges.get(edge_idx) else {
            continue;
        };
        for vertex_raw in edge.vertices {
            if let Ok(vertex_idx) = usize::try_from(vertex_raw)
                && let Some(vertex_slot) = kept_vertices.get_mut(vertex_idx)
            {
                *vertex_slot = true;
            }
        }
    }
}

/// Single reachability hop along a traced AAS route path.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RouteStep {
    /// Destination AAS area entered by taking this reachability.
    pub area_num: usize,
    /// One-based reachability index in [`AasWorld`] taken for this hop.
    pub reachability_num: usize,
    /// Raw AAS travel type (`TRAVEL_*`, possibly including team restriction bits).
    pub travel_type: i32,
    /// World-space starting point of this reachability transition.
    pub start: [f32; 3],
    /// World-space destination point of this reachability transition.
    pub end: [f32; 3],
    /// Reachability travel time in hundredths of a second.
    pub travel_time: u16,
}

/// Walk reachability hops from `start_area` (`start_origin`) to `goal_area` using `routing`
/// to produce an inspectable, cycle-free sequence of [`RouteStep`] hops.
///
/// Stops early if `goal_area` is reached, `max_steps` hops are collected, no route
/// exists, an invalid reachability is returned, or a hop would revisit an already
/// visited area (including `start_area`). Returns an empty `Vec` when
/// `start_area == goal_area`, `max_steps == 0`, or either area index is invalid.
#[must_use]
pub fn trace_route_path(
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    start_area: usize,
    start_origin: [f32; 3],
    goal_area: usize,
    travel_flags: i32,
    max_steps: usize,
) -> Vec<RouteStep> {
    if max_steps == 0 {
        return Vec::new();
    }
    let Some(start_id) = AreaId::from_usize(start_area).filter(|&id| world.area(id).is_some())
    else {
        return Vec::new();
    };
    let Some(goal_id) = AreaId::from_usize(goal_area).filter(|&id| world.area(id).is_some()) else {
        return Vec::new();
    };
    if start_id == goal_id {
        return Vec::new();
    }

    let mut visited = HashSet::new();
    visited.insert(start_id);

    let mut steps = Vec::new();
    let mut cur_area = start_id;
    let mut cur_origin = start_origin;

    for _ in 0..max_steps {
        if cur_area == goal_id {
            break;
        }
        let Some((travel_time, reach_num)) =
            routing.area_route_to_goal_area(cur_area, Some(cur_origin), goal_id, travel_flags)
        else {
            break;
        };
        if travel_time <= 0 || reach_num <= 0 {
            break;
        }
        let Ok(reach_idx) = usize::try_from(reach_num) else {
            break;
        };
        let Some(&reach) = world.reachability(reach_idx) else {
            break;
        };
        let Some(next_area) = world.area_id(reach.area_num) else {
            break;
        };
        if !visited.insert(next_area) {
            break;
        }

        steps.push(RouteStep {
            area_num: next_area.index(),
            reachability_num: reach_idx,
            travel_type: reach.travel_type,
            start: reach.start,
            end: reach.end,
            travel_time: reach.travel_time,
        });

        cur_area = next_area;
        cur_origin = reach.end;
    }

    steps
}

/// Sum the per-hop `travel_time` values across a slice of [`RouteStep`] hops
/// (in hundredths of a second).
#[must_use]
pub fn route_path_total_time(steps: &[RouteStep]) -> u32 {
    steps.iter().fold(0_u32, |acc, step| {
        acc.saturating_add(u32::from(step.travel_time))
    })
}
