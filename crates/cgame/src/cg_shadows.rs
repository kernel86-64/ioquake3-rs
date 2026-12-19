//! Authentic Quake III Arena player & entity shadows (`CG_PlayerShadow` in
//! `code/cgame/cg_players.c`).
//!
//! Supports all four Quake III Arena `cg_shadows` modes:
//! - `0` ([`ShadowMode::Off`]): no player shadows; tags player entities with `RF_NOSHADOW`.
//! - `1` ([`ShadowMode::BlobMark`], Q3A default): traces straight down [`SHADOW_DISTANCE`]
//!   (`128.0`) against [`ClipMap`] (`MASK_PLAYERSOLID`), computes distance-attenuated alpha
//!   `(1.0 - trace.fraction) * 0.6`, and emits a temporary floor decal (`gfx/damage/shadow`)
//!   via `RefExport::mark_fragments` + `RefExport::add_poly_to_scene`.
//! - `2` ([`ShadowMode::Stencil`]): emits no blob mark and ensures player `RefEntity`s lack
//!   `RF_NOSHADOW` so the renderer builds and submits extruded stencil shadow volumes.
//! - `3` ([`ShadowMode::Projected`]): traces the floor height (`shadow_plane = endpos.z + 1.0`)
//!   and sets `RF_SHADOW_PLANE` so the renderer projects flattened entity meshes onto the floor.

use ioq3_game::bg_public::{MASK_PLAYERSOLID, MASK_WATER};
use ioq3_game::g_weapon::SURF_NOIMPACT;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::q_math::{
    cross_product, dot_product, perpendicular_vector, rotate_point_around_vector, vector_ma,
    vector_normalize2, vector_scale, vector_subtract,
};
use ioq3_renderer::types::{PolyVert, QHandle, RF_NOSHADOW, RF_SHADOW_PLANE, RefEntity, RefExport};

use crate::cg_ents::PW_INVIS;
use crate::cg_localents::{MAX_MARK_FRAGMENTS, MAX_MARK_POINTS, MAX_VERTS_ON_MARK_POLY};

/// Maximum vertical trace distance below player origin (`SHADOW_DISTANCE` in `cg_players.c`).
pub const SHADOW_DISTANCE: f32 = 128.0;

/// Radius in world units of the ground-projected blob shadow decal (`CG_PlayerShadow`: `24`).
pub const SHADOW_MARK_RADIUS: f32 = 24.0;

/// Maximum blob shadow alpha at zero height above the floor (`(1.0 - 0.0) * 0.6`).
pub const SHADOW_MAX_ALPHA: f32 = 0.6;

/// Trace bounding box mins matching `mins = {-15, -15, 0}` in `CG_PlayerShadow`.
pub const SHADOW_TRACE_MINS: [f32; 3] = [-15.0, -15.0, 0.0];

/// Trace bounding box maxs matching `maxs = {15, 15, 2}` in `CG_PlayerShadow`.
pub const SHADOW_TRACE_MAXS: [f32; 3] = [15.0, 15.0, 2.0];

/// Canonical shader path for the player ground blob shadow decal.
pub const SHADOW_SHADER_NAME: &str = "gfx/damage/shadow";

/// Surface flag for sky surfaces (`SURF_SKY` in `surfaceflags.h`).
const SURF_SKY: i32 = 0x4;

/// Surface flag for surfaces that reject projected marks (`SURF_NOMARKS` in `surfaceflags.h`).
const SURF_NOMARKS: i32 = 0x20;

/// Surface flag for invisible/nodraw surfaces (`SURF_NODRAW` in `surfaceflags.h`).
const SURF_NODRAW: i32 = 0x80;

/// Combined surface flags onto which player shadows must not be projected.
const SHADOW_SKIP_SURF_MASK: i32 = SURF_SKY | SURF_NOIMPACT | SURF_NOMARKS | SURF_NODRAW;

/// Vertical lift applied to `shadow_plane` above the traced floor (`trace.endpos[2] + 1`).
const SHADOW_PLANE_LIFT: f32 = 1.0;

/// Projection depth used when clipping shadow quads against BSP faces (`VectorScale(dir, -20)`).
const SHADOW_PROJECTION_DEPTH: f32 = 20.0;

/// Small normal offset applied to the fallback planar shadow quad to prevent Z-fighting.
const FALLBACK_QUAD_LIFT: f32 = 0.5;

/// Player and entity shadow rendering mode (`cg_shadows` in `code/cgame/cg_main.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ShadowMode {
    /// No player or entity shadows (`cg_shadows 0`).
    Off,
    /// Ground-projected blob shadow decal (`cg_shadows 1`, Q3A default).
    #[default]
    BlobMark,
    /// Extruded hardware stencil shadow volumes (`cg_shadows 2`).
    Stencil,
    /// Planar ground-projected shadow meshes (`cg_shadows 3`).
    Projected,
}

impl ShadowMode {
    /// Parse a Quake III `cg_shadows` integer cvar value (`0`..=`3`).
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        match value {
            1 => Self::BlobMark,
            2 => Self::Stencil,
            3 => Self::Projected,
            _ => Self::Off,
        }
    }

    /// Convert back to the Quake III `cg_shadows` integer cvar value.
    #[must_use]
    pub const fn to_cvar_int(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::BlobMark => 1,
            Self::Stencil => 2,
            Self::Projected => 3,
        }
    }
}

/// Input parameters for evaluating and emitting a player shadow (`CG_PlayerShadow`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerShadowInput {
    /// Interpolated world-space player origin (`cent->lerpOrigin`).
    pub origin: [f32; 3],
    /// Player legs yaw angle in degrees (`cent->pe.legs.yawAngle`).
    pub legs_yaw_deg: f32,
    /// Player powerups bitmask (`cent->currentState.powerups`).
    pub powerups: i32,
    /// Active shadow rendering mode (`cg_shadows`).
    pub mode: ShadowMode,
    /// Registered `gfx/damage/shadow` decal shader handle.
    pub shadow_shader: QHandle,
}

/// Result returned by [`player_shadow`] describing floor shadow placement and
/// per-entity `renderfx` updates for player body parts (`CG_Player`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerShadowResult {
    /// Whether a valid shadow receiver floor was found within [`SHADOW_DISTANCE`].
    pub has_shadow: bool,
    /// World-space Z height of the shadow receiver plane (`trace.endpos[2] + 1.0`).
    pub shadow_plane: f32,
    /// Distance-attenuated shadow alpha in `0.0..=SHADOW_MAX_ALPHA` (`(1.0 - fraction) * 0.6`).
    pub alpha: f32,
    /// Number of blob shadow polygons submitted via [`RefExport::add_poly_to_scene`].
    pub polys_emitted: usize,
    /// Additional `RF_*` flags to OR onto player body `RefEntity`s.
    pub renderfx_add: i32,
    /// `RF_*` flags to clear from player body `RefEntity`s.
    pub renderfx_clear: i32,
}

impl PlayerShadowResult {
    /// Result used when shadows are disabled or suppressed (e.g., `cg_shadows 0` or `PW_INVIS`).
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            has_shadow: false,
            shadow_plane: 0.0,
            alpha: 0.0,
            polys_emitted: 0,
            renderfx_add: RF_NOSHADOW,
            renderfx_clear: RF_SHADOW_PLANE,
        }
    }

    /// Apply computed `renderfx` adjustments and `shadow_plane` to a player body `RefEntity`.
    pub const fn apply_to_entity(self, entity: &mut RefEntity) {
        entity.renderfx = (entity.renderfx & !self.renderfx_clear) | self.renderfx_add;
        entity.shadow_plane = self.shadow_plane;
    }
}

/// Evaluate and emit a Quake III Arena player shadow (`CG_PlayerShadow`).
///
/// Traces straight down [`SHADOW_DISTANCE`] (`128.0`) from `input.origin` against `clip`
/// using `MASK_PLAYERSOLID`, skipping invalid, submerged, sky, or nodraw surfaces:
/// - [`ShadowMode::Off`] (or invisible player `PW_INVIS`): emits zero polygons and sets
///   `RF_NOSHADOW`.
/// - [`ShadowMode::BlobMark`]: computes `alpha = (1.0 - trace.fraction) * 0.6` and submits
///   a temporary `gfx/damage/shadow` decal polygon onto the floor via `mark_fragments` and
///   `add_poly_to_scene`.
/// - [`ShadowMode::Stencil`]: emits zero blob polygons and clears `RF_NOSHADOW` so the
///   renderer can extrude hardware stencil shadow volumes from the player's MD3 meshes.
/// - [`ShadowMode::Projected`]: emits zero blob polygons and sets `RF_SHADOW_PLANE` when a
///   valid floor surface is hit within [`SHADOW_DISTANCE`].
pub fn player_shadow<R: RefExport>(
    input: &PlayerShadowInput,
    clip: Option<&ClipMap>,
    renderer: &mut R,
) -> PlayerShadowResult {
    if input.mode == ShadowMode::Off || (input.powerups & (1 << PW_INVIS)) != 0 {
        return PlayerShadowResult::disabled();
    }

    let floor_hit = clip.and_then(|cm| trace_shadow_floor(cm, input.origin));

    match input.mode {
        ShadowMode::Off => PlayerShadowResult::disabled(),
        ShadowMode::Stencil => {
            let (has_shadow, shadow_plane, alpha) = match floor_hit {
                Some(hit) => (true, hit.shadow_plane, hit.alpha),
                None => (false, 0.0, 0.0),
            };
            PlayerShadowResult {
                has_shadow,
                shadow_plane,
                alpha,
                polys_emitted: 0,
                renderfx_add: 0,
                renderfx_clear: RF_NOSHADOW | RF_SHADOW_PLANE,
            }
        }
        ShadowMode::Projected => match floor_hit {
            Some(hit) => PlayerShadowResult {
                has_shadow: true,
                shadow_plane: hit.shadow_plane,
                alpha: hit.alpha,
                polys_emitted: 0,
                renderfx_add: RF_SHADOW_PLANE,
                renderfx_clear: RF_NOSHADOW,
            },
            None => PlayerShadowResult::disabled(),
        },
        ShadowMode::BlobMark => {
            let Some(hit) = floor_hit else {
                return PlayerShadowResult {
                    has_shadow: false,
                    shadow_plane: 0.0,
                    alpha: 0.0,
                    polys_emitted: 0,
                    renderfx_add: 0,
                    renderfx_clear: RF_SHADOW_PLANE,
                };
            };
            let polys_emitted = if input.shadow_shader.is_valid() && hit.alpha > 0.0 {
                emit_blob_shadow_decal(
                    input.shadow_shader,
                    hit.endpos,
                    hit.normal,
                    input.legs_yaw_deg,
                    hit.alpha,
                    renderer,
                )
            } else {
                0
            };
            PlayerShadowResult {
                has_shadow: true,
                shadow_plane: hit.shadow_plane,
                alpha: hit.alpha,
                polys_emitted,
                renderfx_add: 0,
                renderfx_clear: RF_SHADOW_PLANE,
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ShadowFloorHit {
    endpos: [f32; 3],
    normal: [f32; 3],
    shadow_plane: f32,
    alpha: f32,
}

fn trace_shadow_floor(clip: &ClipMap, origin: [f32; 3]) -> Option<ShadowFloorHit> {
    if !origin.iter().all(|c| c.is_finite()) {
        return None;
    }

    let end = [origin[0], origin[1], origin[2] - SHADOW_DISTANCE];
    let trace = box_trace(
        clip,
        origin,
        end,
        SHADOW_TRACE_MINS,
        SHADOW_TRACE_MAXS,
        0,
        MASK_PLAYERSOLID,
        false,
    );

    if trace.fraction >= 1.0 || trace.startsolid || trace.allsolid {
        return None;
    }
    if (trace.surface_flags & SHADOW_SKIP_SURF_MASK) != 0 {
        return None;
    }
    if (trace.contents & MASK_WATER) != 0
        || (clip.point_contents(trace.endpos, 0) & MASK_WATER) != 0
    {
        return None;
    }

    let (normal_len, normal) = vector_normalize2(&trace.plane.normal);
    if !normal_len.is_finite() || normal_len <= f32::EPSILON {
        return None;
    }

    let alpha = (1.0 - trace.fraction).clamp(0.0, 1.0) * SHADOW_MAX_ALPHA;
    Some(ShadowFloorHit {
        endpos: trace.endpos,
        normal,
        shadow_plane: trace.endpos[2] + SHADOW_PLANE_LIFT,
        alpha,
    })
}

fn emit_blob_shadow_decal<R: RefExport>(
    shader: QHandle,
    origin: [f32; 3],
    normal: [f32; 3],
    yaw_deg: f32,
    alpha: f32,
    renderer: &mut R,
) -> usize {
    let perp = perpendicular_vector(&normal);
    let axis2 = rotate_point_around_vector(&normal, &perp, yaw_deg);
    let axis1 = cross_product(&normal, &axis2);

    let radius = SHADOW_MARK_RADIUS;
    let tex_coord_scale = 0.5 / radius;
    let original_points = build_shadow_quad(origin, axis1, axis2, radius);
    let projection = vector_scale(&normal, -SHADOW_PROJECTION_DEPTH);

    let (points, fragments) = renderer.mark_fragments(
        &original_points,
        projection,
        MAX_MARK_POINTS,
        MAX_MARK_FRAGMENTS,
    );

    let alpha_u8 = float_unit_to_u8(alpha);
    let modulate = [alpha_u8, alpha_u8, alpha_u8, alpha_u8];

    if fragments.is_empty() {
        let fallback_verts = [
            PolyVert {
                xyz: vector_ma(&original_points[0], FALLBACK_QUAD_LIFT, &normal),
                st: [0.0, 0.0],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&original_points[1], FALLBACK_QUAD_LIFT, &normal),
                st: [1.0, 0.0],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&original_points[2], FALLBACK_QUAD_LIFT, &normal),
                st: [1.0, 1.0],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&original_points[3], FALLBACK_QUAD_LIFT, &normal),
                st: [0.0, 1.0],
                modulate,
            },
        ];
        renderer.add_poly_to_scene(shader, &fallback_verts);
        return 1;
    }

    let mut emitted = 0_usize;
    for frag in fragments {
        let num_points = frag.num_points.min(MAX_VERTS_ON_MARK_POLY);
        if num_points < 3 {
            continue;
        }
        let Some(end) = frag.first_point.checked_add(num_points) else {
            continue;
        };
        let Some(slice) = points.get(frag.first_point..end) else {
            continue;
        };

        let mut verts = Vec::with_capacity(num_points);
        for &xyz in slice {
            let delta = vector_subtract(&xyz, &origin);
            let s = 0.5 + dot_product(&delta, &axis1) * tex_coord_scale;
            let t = 0.5 + dot_product(&delta, &axis2) * tex_coord_scale;
            verts.push(PolyVert {
                xyz,
                st: [s, t],
                modulate,
            });
        }
        renderer.add_poly_to_scene(shader, &verts);
        emitted += 1;
    }

    emitted
}

fn build_shadow_quad(
    origin: [f32; 3],
    axis1: [f32; 3],
    axis2: [f32; 3],
    radius: f32,
) -> [[f32; 3]; 4] {
    let mut quad = [[0.0_f32; 3]; 4];
    for i in 0..3 {
        quad[0][i] = origin[i] - radius * axis1[i] - radius * axis2[i];
        quad[1][i] = origin[i] + radius * axis1[i] - radius * axis2[i];
        quad[2][i] = origin[i] + radius * axis1[i] + radius * axis2[i];
        quad[3][i] = origin[i] - radius * axis1[i] + radius * axis2[i];
    }
    quad
}

fn float_unit_to_u8(channel: f32) -> u8 {
    f32_to_u8_clamped(channel.clamp(0.0, 1.0) * 255.0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "input is verified finite and clamped to [0.0, 255.0] before u8 conversion"
)]
fn f32_to_u8_clamped(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    value as u8
}
