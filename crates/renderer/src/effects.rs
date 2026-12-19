//! Shadow rendering passes, dynamic `videoMap` textures, fullscreen fade overlays,
//! hardware gamma ramps, and screenshot capture helpers
//! (`code/renderergl1/tr_shadows.c`, `tr_image.c`, `tr_backend.c`, `tr_init.c`).

use std::collections::HashMap;

use ioq3_qcommon::q_math::{
    cross_product, dot_product, vector_ma, vector_normalize2, vector_subtract,
};

use crate::gl_state::{
    GL_CLIP_PLANE0, GL_STENCIL_BUFFER_BIT, GlApi, GlStateTracker, MipmapFilter, PolygonOffsetMode,
    TextureWrapMode,
};
use crate::image_proc::{ColorMapping, RgbaImageData, build_intensity_table};
use crate::shader::{
    CullType, GLS_DEPTHMASK_TRUE, GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_ONE,
    GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA, GLS_DSTBLEND_ZERO, GLS_SRCBLEND_DST_COLOR, GLS_SRCBLEND_ONE,
    GLS_SRCBLEND_SRC_ALPHA, ShaderSort,
};
use crate::shadows::{build_shadow_volume_edges, projection_shadow_deform};
use crate::tess::ShaderCommands;
use crate::types::{GlConfig, RF_DEPTHHACK, RF_NOSHADOW, RF_SHADOW_PLANE, RefEntity};

/// OpenGL capability enum for stencil testing (`GL_STENCIL_TEST`).
pub const GL_STENCIL_TEST: u32 = 0x0b90;

/// OpenGL stencil comparison function `GL_NOTEQUAL` (`RB_ShadowFinish`).
pub const GL_NOTEQUAL: u32 = 0x0205;

/// OpenGL stencil comparison function `GL_ALWAYS` (`RB_ShadowTessEnd`).
pub const GL_ALWAYS: u32 = 0x0207;

/// OpenGL stencil operation `GL_KEEP`.
pub const GL_KEEP: u32 = 0x1e00;

/// OpenGL stencil operation `GL_INCR`.
pub const GL_INCR: u32 = 0x1e02;

/// OpenGL stencil operation `GL_DECR`.
pub const GL_DECR: u32 = 0x1e03;

/// Distance in world units to extrude stencil shadow silhouette edges along `-light_dir`
/// (`VectorMA(tess.xyz[i], -512, lightDir, shadowXyz[i])` in `tr_shadows.c`).
pub const STENCIL_SHADOW_EXTRUDE_DISTANCE: f32 = 512.0;

/// Minimum hardware stencil buffer depth required for stencil shadows (`glConfig.stencilBits < 4`).
pub const STENCIL_SHADOW_MIN_BITS: i32 = 4;

/// `GLS_*` state bits used during stencil shadow volume extrusion (`RB_ShadowTessEnd`).
pub const STENCIL_VOLUME_STATE_BITS: u32 = GLS_SRCBLEND_ONE | GLS_DSTBLEND_ZERO;

/// `GLS_*` state bits used during the fullscreen stencil shadow darkening pass (`RB_ShadowFinish`).
pub const STENCIL_FINISH_STATE_BITS: u32 =
    GLS_DEPTHMASK_TRUE | GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO;

/// Debug/volume vertex tint matching `qglColor3f(0.2f, 0.2f, 0.2f)` in `RB_ShadowTessEnd`.
pub const STENCIL_VOLUME_COLOR: [u8; 4] = [51, 51, 51, 255];

/// Fullscreen darkening tint matching `qglColor3f(0.6f, 0.6f, 0.6f)` in `RB_ShadowFinish`.
pub const STENCIL_FINISH_COLOR: [u8; 4] = [153, 153, 153, 255];

/// `GLS_*` state bits for planar projection shadows (`blendFunc filter`, depth write off).
pub const PROJECTION_SHADOW_STATE_BITS: u32 = GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO;

/// Default multiplicative darkening color for planar projection shadows.
pub const DEFAULT_PROJECTION_SHADOW_COLOR: [u8; 4] = [153, 153, 153, 255];

/// Polygon depth offset matching `r_offsetFactor = -1`, `r_offsetUnits = -2` (`tr_init.c`).
pub const PROJECTION_SHADOW_POLYGON_OFFSET: PolygonOffsetMode = PolygonOffsetMode::Enabled {
    factor: -1.0,
    units: -2.0,
};

/// Maximum number of concurrent `videoMap` / cinematic scratch texture slots (`tr.scratchImage[32]`).
pub const MAX_VIDEO_MAP_SLOTS: usize = 32;

/// Default cinematic playback rate in frames per second (`ROQ_DEFAULT_FPS`).
pub const DEFAULT_VIDEO_MAP_FPS: u32 = 30;

/// Minimum permitted `r_gamma` value (`R_SetColorMappings`).
pub const MIN_GAMMA: f32 = 0.5;

/// Maximum permitted `r_gamma` value (`R_SetColorMappings`).
pub const MAX_GAMMA: f32 = 3.0;

/// Identity `r_gamma` value (`R_SetColorMappings`).
pub const DEFAULT_GAMMA: f32 = 1.0;

/// Byte length of an uncompressed 24-bit TGA screenshot header (`RB_TakeScreenshot`).
pub const TGA_HEADER_LEN: usize = 18;

/// Squared cross-product magnitude threshold below which an extruded shadow quad is degenerate.
const DEGENERATE_QUAD_AREA_SQ_EPS: f32 = 1e-12;

/// Shadow rendering mode corresponding to `r_shadows` / `cg_shadows` and the two stencil phases
/// (`tr_shadows.c`, `tr_mesh.c`, `tr_backend.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ShadowMode {
    /// No renderer shadow passes (`r_shadows = 0` or cgame-only blob mark `r_shadows = 1`).
    #[default]
    None,
    /// Planar ground-projected shadows (`r_shadows = 3`, `RB_ProjectionShadowDeform`).
    Projection,
    /// Two-pass extruded stencil volume extrusion (`r_shadows = 2`, `RB_ShadowTessEnd`).
    StencilVolume,
    /// Post-scene fullscreen stencil darkening pass (`r_shadows = 2`, `RB_ShadowFinish`).
    StencilDarken,
}

/// Whether an entity belongs to the world scene or the local player's first-person view.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum EntityPerspective {
    /// Ordinary world or third-person entity.
    #[default]
    World,
    /// Local player's personal model (`RF_THIRD_PERSON` excluded from stencil shadows in `tr_mesh.c`).
    Personal,
}

impl ShadowMode {
    /// Map the Quake III `r_shadows` / `cg_shadows` cvar value to a renderer [`ShadowMode`].
    ///
    /// Matches `tr_mesh.c` and `tr_shadows.c`:
    /// - `2` enables stencil shadow volumes ([`Self::StencilVolume`])
    /// - `3` enables planar projection shadows ([`Self::Projection`])
    /// - `0`, `1` (cgame ground blob mark), and other values return [`Self::None`]
    #[must_use]
    pub const fn from_r_shadows(value: i32) -> Self {
        match value {
            2 => Self::StencilVolume,
            3 => Self::Projection,
            _ => Self::None,
        }
    }

    /// Returns `true` when this shadow mode requires a hardware stencil buffer.
    #[must_use]
    pub const fn needs_stencil_buffer(self) -> bool {
        matches!(self, Self::StencilVolume | Self::StencilDarken)
    }

    /// Extra `glClear` buffer bitmask needed at the start of a 3D view (`RB_BeginDrawingView`).
    #[must_use]
    pub const fn clear_buffer_bits(self) -> u32 {
        if self.needs_stencil_buffer() {
            GL_STENCIL_BUFFER_BIT
        } else {
            0
        }
    }

    /// Returns whether an entity surface should emit a shadow draw surface under this mode
    /// (`R_AddMD3Surfaces` in `tr_mesh.c`).
    #[must_use]
    pub const fn should_cast_entity_shadow(
        self,
        entity: &RefEntity,
        fog_num: usize,
        sort: ShaderSort,
        perspective: EntityPerspective,
    ) -> bool {
        if fog_num != 0 || !matches!(sort, ShaderSort::Opaque) {
            return false;
        }
        match self {
            Self::None | Self::StencilDarken => false,
            Self::StencilVolume => {
                matches!(perspective, EntityPerspective::World)
                    && (entity.renderfx & (RF_NOSHADOW | RF_DEPTHHACK)) == 0
            }
            Self::Projection => (entity.renderfx & RF_SHADOW_PLANE) != 0,
        }
    }
}

/// Ready-to-draw triangle geometry paired with its `GLS_*` state bits and face culling mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShadowStageGeometry {
    /// Vertex positions in entity-local or eye space.
    pub xyz: Vec<[f32; 3]>,
    /// Per-vertex texture coordinates.
    pub uv: Vec<[f32; 2]>,
    /// Per-vertex RGBA8 colors.
    pub colors: Vec<[u8; 4]>,
    /// Indexed triangle list (`GL_TRIANGLES`).
    pub indices: Vec<u32>,
    /// Quake III `GLS_*` backend state bitmask.
    pub state_bits: u32,
    /// OpenGL face culling mode.
    pub cull: CullType,
}

impl ShadowStageGeometry {
    /// Returns `true` when this geometry contains no drawable triangles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.xyz.is_empty() || self.indices.len() < 3
    }

    /// Number of indexed triangles in this stage geometry.
    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Submit this geometry as a single-texture stage through [`GlStateTracker`].
    pub fn draw<G: GlApi>(&self, tracker: &mut GlStateTracker<G>, white_tex_id: u32) {
        if self.is_empty() {
            return;
        }
        tracker.draw_single_stage(
            self.state_bits,
            self.cull,
            white_tex_id,
            &self.xyz,
            &self.uv,
            &self.colors,
            &self.indices,
        );
    }
}

/// Stencil buffer write action performed when depth testing passes (`glStencilOp`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum StencilOp {
    /// Leave the stencil value unchanged (`GL_KEEP`).
    #[default]
    Keep,
    /// Increment the stencil value (`GL_INCR`, front-face volume pass).
    Increment,
    /// Decrement the stencil value (`GL_DECR`, back-face volume pass).
    Decrement,
}

impl StencilOp {
    /// Convert to the corresponding OpenGL `GL_*` stencil op constant.
    #[must_use]
    pub const fn to_gl(self) -> u32 {
        match self {
            Self::Keep => GL_KEEP,
            Self::Increment => GL_INCR,
            Self::Decrement => GL_DECR,
        }
    }
}

/// Two-pass extruded stencil shadow volume built from an entity mesh (`RB_ShadowTessEnd`
/// and `RB_ShadowFinish` in `tr_shadows.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StencilShadowPass {
    /// Normalized light direction (pointing toward the light source).
    pub light_dir: [f32; 3],
    /// Extrusion distance along `-light_dir` (defaults to [`STENCIL_SHADOW_EXTRUDE_DISTANCE`]).
    pub extrude_distance: f32,
    /// Non-degenerate directed silhouette edges `(i0, i1)` emitted as extruded quads.
    pub silhouette_edges: Vec<(usize, usize)>,
    /// Front-face shadow volume pass (`CullType::BackSided`, stencil `GL_INCR`).
    pub front_pass: ShadowStageGeometry,
    /// Back-face shadow volume pass (`CullType::FrontSided`, stencil `GL_DECR`).
    pub back_pass: ShadowStageGeometry,
}

impl StencilShadowPass {
    /// Build extruded stencil shadow volume quads using Quake III's default `512.0` unit
    /// extrusion along `-light_dir` (`RB_ShadowTessEnd` + `R_RenderShadowEdges`).
    #[must_use]
    pub fn build(verts: &[[f32; 3]], indices: &[usize], light_dir: [f32; 3]) -> Self {
        Self::build_with_distance(verts, indices, light_dir, STENCIL_SHADOW_EXTRUDE_DISTANCE)
    }

    /// Build extruded stencil shadow volume quads from `u32` triangle indices
    /// (such as [`ShaderCommands::indices`]).
    #[must_use]
    pub fn build_u32(verts: &[[f32; 3]], indices: &[u32], light_dir: [f32; 3]) -> Self {
        let converted: Vec<usize> = indices
            .iter()
            .filter_map(|&idx| usize::try_from(idx).ok())
            .collect();
        if converted.len() != indices.len() {
            return Self::empty(light_dir, STENCIL_SHADOW_EXTRUDE_DISTANCE);
        }
        Self::build(verts, &converted, light_dir)
    }

    /// Build extruded stencil shadow volume quads with a custom extrusion distance.
    ///
    /// Silhouette edges are discovered via [`build_shadow_volume_edges`], extruded by
    /// `extrude_distance` along `-normalized(light_dir)`, triangulated with consistent
    /// `GL_TRIANGLE_STRIP` winding, and filtered to eliminate degenerate zero-area quads.
    #[must_use]
    pub fn build_with_distance(
        verts: &[[f32; 3]],
        indices: &[usize],
        light_dir: [f32; 3],
        extrude_distance: f32,
    ) -> Self {
        if !extrude_distance.is_finite()
            || extrude_distance <= 0.0
            || !light_dir.iter().all(|c| c.is_finite())
        {
            return Self::empty([0.0; 3], extrude_distance);
        }

        let (len, dir) = vector_normalize2(&light_dir);
        if !len.is_finite() || len <= f32::EPSILON {
            return Self::empty([0.0; 3], extrude_distance);
        }

        let raw_edges = build_shadow_volume_edges(verts, indices, dir);
        let mut silhouette_edges = Vec::with_capacity(raw_edges.len());
        let mut xyz = Vec::with_capacity(raw_edges.len().saturating_mul(4));
        let mut uv = Vec::with_capacity(raw_edges.len().saturating_mul(4));
        let mut colors = Vec::with_capacity(raw_edges.len().saturating_mul(4));
        let mut out_indices = Vec::with_capacity(raw_edges.len().saturating_mul(6));

        for (i0, i1) in raw_edges {
            let (Some(&v0), Some(&v2)) = (verts.get(i0), verts.get(i1)) else {
                continue;
            };
            if !v0.iter().all(|c| c.is_finite()) || !v2.iter().all(|c| c.is_finite()) {
                continue;
            }

            let v1 = vector_ma(&v0, -extrude_distance, &dir);
            let v3 = vector_ma(&v2, -extrude_distance, &dir);

            let e1 = vector_subtract(&v1, &v0);
            let e2 = vector_subtract(&v2, &v0);
            let area_vec = cross_product(&e1, &e2);
            let area_sq = dot_product(&area_vec, &area_vec);
            if !area_sq.is_finite() || area_sq <= DEGENERATE_QUAD_AREA_SQ_EPS {
                continue;
            }

            let Ok(base) = u32::try_from(xyz.len()) else {
                break;
            };
            if base.checked_add(3).is_none() {
                break;
            }

            silhouette_edges.push((i0, i1));
            xyz.extend_from_slice(&[v0, v1, v2, v3]);
            uv.extend_from_slice(&[[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]);
            colors.extend_from_slice(&[STENCIL_VOLUME_COLOR; 4]);
            // Matches GL_TRIANGLE_STRIP(v0, v1, v2, v3): even tri (0, 1, 2), odd tri (2, 1, 3).
            out_indices.extend_from_slice(&[
                base,
                base + 1,
                base + 2,
                base + 2,
                base + 1,
                base + 3,
            ]);
        }

        let front_pass = ShadowStageGeometry {
            xyz: xyz.clone(),
            uv: uv.clone(),
            colors: colors.clone(),
            indices: out_indices.clone(),
            state_bits: STENCIL_VOLUME_STATE_BITS,
            cull: CullType::BackSided,
        };
        let back_pass = ShadowStageGeometry {
            xyz,
            uv,
            colors,
            indices: out_indices,
            state_bits: STENCIL_VOLUME_STATE_BITS,
            cull: CullType::FrontSided,
        };

        Self {
            light_dir: dir,
            extrude_distance,
            silhouette_edges,
            front_pass,
            back_pass,
        }
    }

    fn empty(light_dir: [f32; 3], extrude_distance: f32) -> Self {
        Self {
            light_dir,
            extrude_distance,
            silhouette_edges: Vec::new(),
            front_pass: ShadowStageGeometry {
                state_bits: STENCIL_VOLUME_STATE_BITS,
                cull: CullType::BackSided,
                ..ShadowStageGeometry::default()
            },
            back_pass: ShadowStageGeometry {
                state_bits: STENCIL_VOLUME_STATE_BITS,
                cull: CullType::FrontSided,
                ..ShadowStageGeometry::default()
            },
        }
    }

    /// Returns `true` when no non-degenerate silhouette quads were emitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.front_pass.is_empty()
    }

    /// Number of extruded silhouette quads (each quad emits 2 triangles / 6 indices).
    #[must_use]
    pub fn quad_count(&self) -> usize {
        self.silhouette_edges.len()
    }

    /// Stencil operation for the front pass (`GL_INCR`, `CullType::BackSided`).
    #[must_use]
    pub const fn front_stencil_op(&self) -> StencilOp {
        StencilOp::Increment
    }

    /// Stencil operation for the back pass (`GL_DECR`, `CullType::FrontSided`).
    #[must_use]
    pub const fn back_stencil_op(&self) -> StencilOp {
        StencilOp::Decrement
    }

    /// Returns `true` when `silhouette_edges` is non-empty and every referenced vertex has
    /// equal in-degree and out-degree (forming one or more closed silhouette loops).
    #[must_use]
    pub fn is_closed_silhouette(&self) -> bool {
        if self.silhouette_edges.is_empty() {
            return false;
        }
        let mut degree_balance: HashMap<usize, i32> = HashMap::new();
        for &(i0, i1) in &self.silhouette_edges {
            *degree_balance.entry(i0).or_insert(0) += 1;
            *degree_balance.entry(i1).or_insert(0) -= 1;
        }
        degree_balance.values().all(|&balance| balance == 0)
    }

    /// Execute the two-pass stencil shadow volume extrusion through [`GlStateTracker`]
    /// (`RB_ShadowTessEnd`).
    ///
    /// Returns `false` without issuing GL calls when `stencil_bits < STENCIL_SHADOW_MIN_BITS`
    /// or the pass contains no silhouette geometry.
    pub fn execute<G: GlApi>(
        &self,
        tracker: &mut GlStateTracker<G>,
        white_tex_id: u32,
        stencil_bits: i32,
    ) -> bool {
        if stencil_bits < STENCIL_SHADOW_MIN_BITS || self.is_empty() {
            return false;
        }

        tracker.gl_mut().enable(GL_STENCIL_TEST);
        tracker.gl_mut().color_mask([false, false, false, false]);
        tracker.gl_mut().stencil_func(GL_ALWAYS, 1, 255);
        tracker.gl_mut().color4f([0.2, 0.2, 0.2, 1.0]);
        tracker
            .gl_mut()
            .stencil_op(GL_KEEP, GL_KEEP, self.front_stencil_op().to_gl());
        self.front_pass.draw(tracker, white_tex_id);
        tracker
            .gl_mut()
            .stencil_op(GL_KEEP, GL_KEEP, self.back_stencil_op().to_gl());
        self.back_pass.draw(tracker, white_tex_id);
        tracker.gl_mut().color_mask([true, true, true, true]);
        tracker.gl_mut().disable(GL_STENCIL_TEST);
        true
    }

    /// Construct the fullscreen darkening quad geometry drawn by `RB_ShadowFinish`.
    #[must_use]
    pub fn finish_quad() -> ShadowStageGeometry {
        ShadowStageGeometry {
            xyz: vec![
                [-100.0, 100.0, -10.0],
                [100.0, 100.0, -10.0],
                [100.0, -100.0, -10.0],
                [-100.0, -100.0, -10.0],
            ],
            uv: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: vec![STENCIL_FINISH_COLOR; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
            state_bits: STENCIL_FINISH_STATE_BITS,
            cull: CullType::TwoSided,
        }
    }

    /// Execute the post-scene stencil shadow darkening quad through [`GlStateTracker`]
    /// (`RB_ShadowFinish`).
    ///
    /// Returns `false` without issuing GL calls when `mode` does not use stencil shadows or
    /// `stencil_bits < STENCIL_SHADOW_MIN_BITS`.
    pub fn execute_finish<G: GlApi>(
        tracker: &mut GlStateTracker<G>,
        white_tex_id: u32,
        mode: ShadowMode,
        stencil_bits: i32,
    ) -> bool {
        if !mode.needs_stencil_buffer() || stencil_bits < STENCIL_SHADOW_MIN_BITS {
            return false;
        }

        tracker.gl_mut().enable(GL_STENCIL_TEST);
        tracker.gl_mut().stencil_func(GL_NOTEQUAL, 0, 255);
        tracker.gl_mut().disable(GL_CLIP_PLANE0);
        tracker.gl_mut().load_identity();
        tracker.gl_mut().color4f([0.6, 0.6, 0.6, 1.0]);
        Self::finish_quad().draw(tracker, white_tex_id);
        tracker.gl_mut().color4f([1.0, 1.0, 1.0, 1.0]);
        tracker.gl_mut().disable(GL_STENCIL_TEST);
        true
    }
}

/// Planar ground-projected shadow pass wrapping [`projection_shadow_deform`]
/// (`RB_ProjectionShadowDeform` in `tr_shadows.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectionShadowPass {
    /// World-space Z height of the shadow receiver plane (`entity.shadow_plane`).
    pub shadow_plane: f32,
    /// Ground-projected shadow mesh configured with multiplicative darkening state.
    pub geometry: ShadowStageGeometry,
}

impl ProjectionShadowPass {
    /// Project `verts` onto `shadow_plane` along `light_dir` and build a darkened draw stage
    /// using `GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO`.
    #[must_use]
    pub fn build(
        verts: &[[f32; 3]],
        indices: &[u32],
        light_dir: [f32; 3],
        entity_axis: [[f32; 3]; 3],
        entity_origin: [f32; 3],
        shadow_plane: f32,
    ) -> Self {
        let mut projected = verts.to_vec();
        projection_shadow_deform(
            &mut projected,
            light_dir,
            entity_axis,
            entity_origin,
            shadow_plane,
        );

        let vert_count = projected.len();
        let mut valid_indices = Vec::with_capacity(indices.len());
        for &[i0, i1, i2] in indices.as_chunks::<3>().0 {
            let in_bounds = [i0, i1, i2]
                .into_iter()
                .all(|idx| usize::try_from(idx).is_ok_and(|i| i < vert_count));
            if in_bounds {
                valid_indices.extend_from_slice(&[i0, i1, i2]);
            }
        }

        let geometry = ShadowStageGeometry {
            xyz: projected,
            uv: vec![[0.0, 0.0]; vert_count],
            colors: vec![DEFAULT_PROJECTION_SHADOW_COLOR; vert_count],
            indices: valid_indices,
            state_bits: PROJECTION_SHADOW_STATE_BITS,
            cull: CullType::FrontSided,
        };

        Self {
            shadow_plane,
            geometry,
        }
    }

    /// Build a [`ProjectionShadowPass`] directly from an accumulated [`ShaderCommands`] buffer.
    #[must_use]
    pub fn from_tess(
        tess: &ShaderCommands,
        light_dir: [f32; 3],
        entity_axis: [[f32; 3]; 3],
        entity_origin: [f32; 3],
        shadow_plane: f32,
    ) -> Self {
        Self::build(
            &tess.xyz,
            &tess.indices,
            light_dir,
            entity_axis,
            entity_origin,
            shadow_plane,
        )
    }

    /// Override the uniform RGBA8 multiplicative darkening color applied to projected vertices.
    #[must_use]
    pub fn with_color(mut self, color: [u8; 4]) -> Self {
        self.geometry.colors.fill(color);
        self
    }

    /// Returns `true` when the projection pass has no drawable triangles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.geometry.is_empty()
    }

    /// Number of projected shadow triangles.
    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.geometry.triangle_count()
    }

    /// Submit the projected shadow pass with polygon offset enabled to prevent Z-fighting
    /// against the ground plane.
    pub fn execute<G: GlApi>(&self, tracker: &mut GlStateTracker<G>, white_tex_id: u32) -> bool {
        if self.is_empty() {
            return false;
        }
        tracker.set_polygon_offset(PROJECTION_SHADOW_POLYGON_OFFSET);
        self.geometry.draw(tracker, white_tex_id);
        tracker.set_polygon_offset(PolygonOffsetMode::Disabled);
        true
    }
}

/// Outcome of a tick-gated [`VideoMapTexture`] frame update.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VideoMapUpdate {
    /// A new RGBA frame was uploaded to OpenGL and bound to the returned texture ID.
    Uploaded(u32),
    /// Frame tick had not advanced, so the existing uploaded texture ID was retained.
    Cached(u32),
    /// Frame dimensions were zero or the RGBA buffer size did not match `width * height * 4`.
    InvalidFrame,
}

impl VideoMapUpdate {
    /// Returns the active OpenGL texture ID for [`Self::Uploaded`] and [`Self::Cached`], or
    /// `None` for [`Self::InvalidFrame`].
    #[must_use]
    pub const fn tex_id(self) -> Option<u32> {
        match self {
            Self::Uploaded(id) | Self::Cached(id) => Some(id),
            Self::InvalidFrame => None,
        }
    }
}

/// Dynamic RGBA texture slot for animated shader `videoMap` stages and `RoQ` cinematics
/// (`RE_UploadCinematic`, `R_BindAnimatedImage`, `tr.scratchImage`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VideoMapTexture {
    name: String,
    width: u32,
    height: u32,
    tex_id: u32,
    fps: u32,
    last_tick: Option<u64>,
    uploaded_frames: u64,
}

impl Default for VideoMapTexture {
    fn default() -> Self {
        Self::new("")
    }
}

impl VideoMapTexture {
    /// Create a new un-uploaded `videoMap` texture slot with default [`DEFAULT_VIDEO_MAP_FPS`].
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self::with_fps(name, DEFAULT_VIDEO_MAP_FPS)
    }

    /// Create a new un-uploaded `videoMap` texture slot with an explicit target playback rate.
    ///
    /// Passing `fps == 0` falls back to [`DEFAULT_VIDEO_MAP_FPS`].
    #[must_use]
    pub fn with_fps(name: impl Into<String>, fps: u32) -> Self {
        Self {
            name: name.into(),
            width: 0,
            height: 0,
            tex_id: 0,
            fps: if fps == 0 { DEFAULT_VIDEO_MAP_FPS } else { fps },
            last_tick: None,
            uploaded_frames: 0,
        }
    }

    /// Shader `videoMap` asset name associated with this slot.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Width in pixels of the currently uploaded frame (`0` if un-uploaded).
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels of the currently uploaded frame (`0` if un-uploaded).
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// `(width, height)` dimensions of the currently uploaded frame.
    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// OpenGL texture ID currently backing this slot (`0` if not yet uploaded).
    #[must_use]
    pub const fn tex_id(&self) -> u32 {
        self.tex_id
    }

    /// Returns `true` when a valid texture has been uploaded to OpenGL.
    #[must_use]
    pub const fn is_uploaded(&self) -> bool {
        self.tex_id != 0
    }

    /// Last frame tick uploaded to OpenGL, if any.
    #[must_use]
    pub const fn last_tick(&self) -> Option<u64> {
        self.last_tick
    }

    /// Total number of RGBA frame uploads performed by this slot.
    #[must_use]
    pub const fn uploaded_frames(&self) -> u64 {
        self.uploaded_frames
    }

    /// Playback rate in frames per second used by [`Self::tick_for_time_ms`].
    #[must_use]
    pub const fn fps(&self) -> u32 {
        self.fps
    }

    /// Convert a millisecond playback timestamp into a monotonic video frame tick.
    #[must_use]
    pub fn tick_for_time_ms(&self, time_ms: u64) -> u64 {
        time_ms.saturating_mul(u64::from(self.fps)) / 1000
    }

    /// Upload a new RGBA frame immediately via [`GlStateTracker::upload_rgba_texture`], replacing
    /// and deleting any previously uploaded texture.
    ///
    /// Uses [`MipmapFilter::NoMipmap`] and [`TextureWrapMode::ClampToEdge`], matching
    /// `RE_UploadCinematic` (`tr_backend.c`). Returns `None` if `frame` is empty or invalid,
    /// leaving any previously uploaded texture intact.
    pub fn upload_frame<G: GlApi>(
        &mut self,
        tracker: &mut GlStateTracker<G>,
        frame: &RgbaImageData,
    ) -> Option<u32> {
        let new_id = tracker.upload_rgba_texture(
            frame,
            MipmapFilter::NoMipmap,
            TextureWrapMode::ClampToEdge,
        );
        if new_id == 0 {
            return None;
        }
        let previous = self.tex_id;
        self.tex_id = new_id;
        self.width = frame.width;
        self.height = frame.height;
        self.uploaded_frames = self.uploaded_frames.saturating_add(1);
        if previous != 0 {
            tracker.delete_texture(previous);
        }
        Some(new_id)
    }

    /// Upload a raw `(width, height, rgba)` frame buffer (such as the output of
    /// `ioq3_cgame::cin::RoqDecoder::dimensions` and `current_frame_rgba`).
    pub fn upload_rgba_slice<G: GlApi>(
        &mut self,
        tracker: &mut GlStateTracker<G>,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Option<u32> {
        let img = RgbaImageData::new(width, height, rgba.to_vec())?;
        self.upload_frame(tracker, &img)
    }

    /// Upload `frame` only when `tick` has advanced beyond the last uploaded tick (or when no
    /// texture has been uploaded yet).
    pub fn update_for_tick<G: GlApi>(
        &mut self,
        tracker: &mut GlStateTracker<G>,
        tick: u64,
        frame: &RgbaImageData,
    ) -> VideoMapUpdate {
        if self.tex_id != 0 && self.last_tick.is_some_and(|prev| tick <= prev) {
            return VideoMapUpdate::Cached(self.tex_id);
        }
        match self.upload_frame(tracker, frame) {
            Some(new_id) => {
                self.last_tick = Some(tick);
                VideoMapUpdate::Uploaded(new_id)
            }
            None => VideoMapUpdate::InvalidFrame,
        }
    }

    /// Tick-gated convenience wrapper accepting a raw `(width, height, rgba)` slice directly from
    /// a cinematic decoder such as `RoqDecoder`.
    pub fn update_rgba_for_tick<G: GlApi>(
        &mut self,
        tracker: &mut GlStateTracker<G>,
        tick: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> VideoMapUpdate {
        if self.tex_id != 0 && self.last_tick.is_some_and(|prev| tick <= prev) {
            return VideoMapUpdate::Cached(self.tex_id);
        }
        match self.upload_rgba_slice(tracker, width, height, rgba) {
            Some(new_id) => {
                self.last_tick = Some(tick);
                VideoMapUpdate::Uploaded(new_id)
            }
            None => VideoMapUpdate::InvalidFrame,
        }
    }

    /// Bind this slot's OpenGL texture on `unit` (`0` or `1`) if uploaded.
    pub fn bind<G: GlApi>(&self, tracker: &mut GlStateTracker<G>, unit: usize) -> bool {
        if self.tex_id == 0 {
            return false;
        }
        tracker.bind_texture(unit, self.tex_id);
        true
    }

    /// Delete the backing OpenGL texture (if any) and reset dimensions and tick state.
    pub fn release<G: GlApi>(&mut self, tracker: &mut GlStateTracker<G>) {
        if self.tex_id != 0 {
            tracker.delete_texture(self.tex_id);
            self.tex_id = 0;
        }
        self.width = 0;
        self.height = 0;
        self.last_tick = None;
    }
}

/// Fixed-capacity bank of up to [`MAX_VIDEO_MAP_SLOTS`] dynamic `videoMap` texture slots
/// (`tr.scratchImage[32]`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VideoMapBank {
    slots: Vec<VideoMapTexture>,
}

impl VideoMapBank {
    /// Create an empty `videoMap` slot bank.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a named `videoMap` slot, returning an existing case-insensitive match or
    /// allocating a new slot up to [`MAX_VIDEO_MAP_SLOTS`].
    pub fn register(&mut self, name: impl Into<String>, fps: u32) -> Option<usize> {
        let name_str = name.into();
        if let Some(existing) = self.find_by_name(&name_str) {
            return Some(existing);
        }
        if self.slots.len() >= MAX_VIDEO_MAP_SLOTS {
            return None;
        }
        let idx = self.slots.len();
        self.slots.push(VideoMapTexture::with_fps(name_str, fps));
        Some(idx)
    }

    /// Look up a registered slot index by case-insensitive name.
    #[must_use]
    pub fn find_by_name(&self, name: &str) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.name().eq_ignore_ascii_case(name))
    }

    /// Borrow a `videoMap` slot by index.
    #[must_use]
    pub fn get(&self, slot: usize) -> Option<&VideoMapTexture> {
        self.slots.get(slot)
    }

    /// Mutably borrow a `videoMap` slot by index.
    #[must_use]
    pub fn get_mut(&mut self, slot: usize) -> Option<&mut VideoMapTexture> {
        self.slots.get_mut(slot)
    }

    /// Number of registered slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Returns `true` when no `videoMap` slots are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Release all backing OpenGL textures in the bank.
    pub fn release_all<G: GlApi>(&mut self, tracker: &mut GlStateTracker<G>) {
        for slot in &mut self.slots {
            slot.release(tracker);
        }
    }
}

/// Blending mode for [`ScreenFadeEffect`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ScreenFadeBlend {
    /// Standard alpha blend (`SRC_ALPHA`, `ONE_MINUS_SRC_ALPHA`) for fade-to-black / damage tint.
    #[default]
    Alpha,
    /// Additive flash (`SRC_ALPHA`, `ONE`) for bright screen flashes / teleports.
    Additive,
    /// Multiplicative darkening (`DST_COLOR`, `ZERO`) smoothly interpolating from white to `color`.
    Multiply,
}

impl ScreenFadeBlend {
    /// Quake III `GLS_*` state bits for a 2D fullscreen overlay using this blend mode.
    #[must_use]
    pub const fn state_bits(self) -> u32 {
        match self {
            Self::Alpha => {
                GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
            }
            Self::Additive => GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE,
            Self::Multiply => GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO,
        }
    }
}

/// Timed or constant fullscreen 2D color fade/tint overlay rendered through [`GlStateTracker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenFadeEffect {
    /// Normalized target RGB color in `[0.0, 1.0]`.
    pub color: [f32; 3],
    /// Starting fade opacity in `[0.0, 1.0]`.
    pub start_alpha: f32,
    /// Ending fade opacity in `[0.0, 1.0]`.
    pub end_alpha: f32,
    /// Start timestamp in milliseconds.
    pub start_time_ms: i32,
    /// Transition duration in milliseconds (`<= 0` means instantaneous / constant).
    pub duration_ms: i32,
    /// Blending equation applied to the fullscreen quad.
    pub blend: ScreenFadeBlend,
}

impl Default for ScreenFadeEffect {
    fn default() -> Self {
        Self::constant([0.0, 0.0, 0.0], 0.0, ScreenFadeBlend::Alpha)
    }
}

impl ScreenFadeEffect {
    /// Construct a timed fullscreen fade effect.
    #[must_use]
    pub const fn new(
        color: [f32; 3],
        start_alpha: f32,
        end_alpha: f32,
        start_time_ms: i32,
        duration_ms: i32,
        blend: ScreenFadeBlend,
    ) -> Self {
        Self {
            color,
            start_alpha,
            end_alpha,
            start_time_ms,
            duration_ms,
            blend,
        }
    }

    /// Construct a constant-opacity fullscreen tint overlay.
    #[must_use]
    pub const fn constant(color: [f32; 3], alpha: f32, blend: ScreenFadeBlend) -> Self {
        Self {
            color,
            start_alpha: alpha,
            end_alpha: alpha,
            start_time_ms: 0,
            duration_ms: 0,
            blend,
        }
    }

    /// Construct a fade-out effect transitioning alpha from `0.0` to `1.0`.
    #[must_use]
    pub const fn fade_out(color: [f32; 3], start_time_ms: i32, duration_ms: i32) -> Self {
        Self::new(
            color,
            0.0,
            1.0,
            start_time_ms,
            duration_ms,
            ScreenFadeBlend::Alpha,
        )
    }

    /// Construct a fade-in effect transitioning alpha from `1.0` to `0.0`.
    #[must_use]
    pub const fn fade_in(color: [f32; 3], start_time_ms: i32, duration_ms: i32) -> Self {
        Self::new(
            color,
            1.0,
            0.0,
            start_time_ms,
            duration_ms,
            ScreenFadeBlend::Alpha,
        )
    }

    /// Evaluate the clamped fade opacity in `[0.0, 1.0]` at `time_ms`.
    #[must_use]
    pub fn alpha_at(&self, time_ms: i32) -> f32 {
        let start = clamp_unit(self.start_alpha);
        let end = clamp_unit(self.end_alpha);
        if self.duration_ms <= 0 {
            return if time_ms >= self.start_time_ms {
                end
            } else {
                start
            };
        }
        let elapsed = time_ms.saturating_sub(self.start_time_ms);
        if elapsed <= 0 {
            return start;
        }
        if elapsed >= self.duration_ms {
            return end;
        }
        let frac = (i32_to_f32(elapsed) / i32_to_f32(self.duration_ms)).clamp(0.0, 1.0);
        (start + (end - start) * frac).clamp(0.0, 1.0)
    }

    /// Evaluate the clamped `[r, g, b, alpha]` overlay color at `time_ms`.
    #[must_use]
    pub fn rgba_at(&self, time_ms: i32) -> [f32; 4] {
        [
            clamp_unit(self.color[0]),
            clamp_unit(self.color[1]),
            clamp_unit(self.color[2]),
            self.alpha_at(time_ms),
        ]
    }

    /// Evaluate the effective OpenGL vertex color at `time_ms`.
    ///
    /// For [`ScreenFadeBlend::Multiply`], RGB is interpolated from `[1.0, 1.0, 1.0]` at
    /// `alpha = 0.0` to `self.color` at `alpha = 1.0` so zero opacity leaves the framebuffer
    /// unmodified.
    #[must_use]
    pub fn effective_rgba_at(&self, time_ms: i32) -> [f32; 4] {
        let [r, g, b, a] = self.rgba_at(time_ms);
        match self.blend {
            ScreenFadeBlend::Alpha | ScreenFadeBlend::Additive => [r, g, b, a],
            ScreenFadeBlend::Multiply => [
                1.0 + (r - 1.0) * a,
                1.0 + (g - 1.0) * a,
                1.0 + (b - 1.0) * a,
                1.0,
            ],
        }
    }

    /// Returns `true` when the overlay has non-zero visual contribution at `time_ms`.
    #[must_use]
    pub fn is_active(&self, time_ms: i32) -> bool {
        self.alpha_at(time_ms) > 0.0
    }

    /// Returns `true` when a timed transition has reached or passed its end timestamp.
    #[must_use]
    pub const fn is_finished(&self, time_ms: i32) -> bool {
        self.duration_ms > 0 && time_ms.saturating_sub(self.start_time_ms) >= self.duration_ms
    }

    /// Draw the fullscreen overlay in 2D orthographic coordinates via [`GlStateTracker`].
    ///
    /// Returns `false` without issuing GL calls when the viewport is non-positive or the fade is
    /// inactive at `time_ms`.
    pub fn draw<G: GlApi>(
        &self,
        tracker: &mut GlStateTracker<G>,
        white_tex_id: u32,
        viewport_width: i32,
        viewport_height: i32,
        time_ms: i32,
    ) -> bool {
        if viewport_width <= 0 || viewport_height <= 0 || !self.is_active(time_ms) {
            return false;
        }

        tracker.set_2d_view(viewport_width, viewport_height);
        let w = i32_to_f32(viewport_width);
        let h = i32_to_f32(viewport_height);
        let rgba = self.effective_rgba_at(time_ms);
        let rgba8 = [
            normalized_channel_to_u8(rgba[0]),
            normalized_channel_to_u8(rgba[1]),
            normalized_channel_to_u8(rgba[2]),
            normalized_channel_to_u8(rgba[3]),
        ];
        let xyz = [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let colors = [rgba8; 4];
        let indices = [3_u32, 0, 2, 2, 0, 1];

        tracker.gl_mut().color4f(rgba);
        tracker.draw_single_stage(
            self.blend.state_bits(),
            CullType::TwoSided,
            white_tex_id,
            &xyz,
            &uv,
            &colors,
            &indices,
        );
        true
    }
}

/// Whether the display device supports hardware gamma ramps (`glConfig.deviceSupportsGamma`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HardwareGammaSupport {
    /// Hardware gamma ramps are supported (enables fullscreen overbright shifting).
    #[default]
    Supported,
    /// Hardware gamma ramps are unavailable (forces `overbright_bits = 0`).
    Unsupported,
}

/// 256-entry RGB hardware gamma ramp, overbright shift, and intensity LUT
/// (`R_SetColorMappings`, `R_GammaCorrect`, and `GLimp_SetGamma` in `tr_image.c` / `sdl_gamma.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct GammaTable {
    /// Red channel 8-bit hardware gamma LUT (`s_gammatable`).
    pub red: [u8; 256],
    /// Green channel 8-bit hardware gamma LUT (`s_gammatable`).
    pub green: [u8; 256],
    /// Blue channel 8-bit hardware gamma LUT (`s_gammatable`).
    pub blue: [u8; 256],
    /// Texture intensity LUT (`s_intensitytable`).
    pub intensity_table: [u8; 256],
    /// Effective clamped gamma value in `[MIN_GAMMA, MAX_GAMMA]`.
    pub gamma: f32,
    /// Effective clamped intensity multiplier (`>= 1.0`).
    pub intensity: f32,
    /// Effective overbright bit shift (`0`, `1`, or `2`).
    pub overbright_bits: u8,
    /// `tr.identityLight = 1.0 / (1 << overbright_bits)`.
    pub identity_light: f32,
    /// `tr.identityLightByte = 255 >> overbright_bits`.
    pub identity_light_byte: u8,
}

impl Default for GammaTable {
    fn default() -> Self {
        Self::new(DEFAULT_GAMMA, 0)
    }
}

impl GammaTable {
    /// Build a 256-entry RGB hardware gamma ramp and overbright LUT (`R_SetColorMappings`).
    ///
    /// Non-finite `gamma` defaults to `1.0`, finite `gamma` is clamped to `[0.5, 3.0]`, and
    /// `overbright_bits` is clamped to `0..=2`.
    #[must_use]
    pub fn new(gamma: f32, overbright_bits: u8) -> Self {
        Self::with_intensity(gamma, overbright_bits, 1.0)
    }

    /// Build a [`GammaTable`] with explicit `r_gamma`, `r_overBrightBits`, and `r_intensity`.
    #[must_use]
    pub fn with_intensity(gamma: f32, overbright_bits: u8, intensity: f32) -> Self {
        let clamped_gamma = if gamma.is_finite() {
            gamma.clamp(MIN_GAMMA, MAX_GAMMA)
        } else {
            DEFAULT_GAMMA
        };
        let clamped_intensity = if intensity.is_finite() {
            intensity.max(1.0)
        } else {
            1.0
        };
        let mapping = ColorMapping::new(clamped_gamma, overbright_bits);
        let shift = mapping.overbright_bits;
        let intensity_table = build_intensity_table(clamped_intensity);
        let identity_light = 1.0 / f32::from(1_u16 << shift);
        let identity_light_byte = 255_u8 >> shift;

        Self {
            red: mapping.gamma_table,
            green: mapping.gamma_table,
            blue: mapping.gamma_table,
            intensity_table,
            gamma: clamped_gamma,
            intensity: clamped_intensity,
            overbright_bits: shift,
            identity_light,
            identity_light_byte,
        }
    }

    /// Compute the effective [`GammaTable`] from [`GlConfig`] hardware limits, matching
    /// `R_SetColorMappings` (`tr_image.c:1271-1342`):
    ///
    /// - Windowed mode or missing hardware gamma support forces `overbright_bits = 0`.
    /// - Color depth `> 16` permits up to 2 overbright bits; `<= 16` permits at most 1.
    #[must_use]
    pub fn from_gl_config(
        gl_config: &GlConfig,
        gamma: f32,
        requested_overbright_bits: i32,
        intensity: f32,
        hw_gamma: HardwareGammaSupport,
    ) -> Self {
        let effective_overbright = if hw_gamma == HardwareGammaSupport::Unsupported
            || !gl_config.is_fullscreen
            || requested_overbright_bits <= 0
        {
            0_u8
        } else {
            let cap = if gl_config.color_bits > 16 {
                2_u8
            } else {
                1_u8
            };
            u8::try_from(requested_overbright_bits)
                .unwrap_or(cap)
                .min(cap)
        };
        Self::with_intensity(gamma, effective_overbright, intensity)
    }

    /// Return the equivalent [`ColorMapping`] for texture light-scaling helpers in `image_proc`.
    #[must_use]
    pub const fn color_mapping(&self) -> ColorMapping {
        ColorMapping {
            gamma_table: self.red,
            overbright_bits: self.overbright_bits,
        }
    }

    /// Expand the 8-bit RGB LUTs into 16-bit OS/SDL hardware gamma ramps (`GLimp_SetGamma` in
    /// `code/sdl/sdl_gamma.c`: `(val << 8) | val`).
    #[must_use]
    pub fn ramp_u16(&self) -> ([u16; 256], [u16; 256], [u16; 256]) {
        let expand = |channel: &[u8; 256]| -> [u16; 256] {
            let mut out = [0_u16; 256];
            for (dst, &src) in out.iter_mut().zip(channel.iter()) {
                let wide = u16::from(src);
                *dst = (wide << 8) | wide;
            }
            out
        };
        (expand(&self.red), expand(&self.green), expand(&self.blue))
    }

    /// Apply the gamma table in place to every byte of a packed RGB/BGR buffer (`R_GammaCorrect`).
    pub fn gamma_correct_bytes(&self, buffer: &mut [u8]) {
        for byte in buffer.iter_mut() {
            *byte = self.red[usize::from(*byte)];
        }
    }

    /// Apply per-channel RGB gamma correction in place to packed 24-bit RGB bytes.
    pub fn apply_rgb(&self, rgb: &mut [u8]) {
        for pixel in rgb.as_chunks_mut::<3>().0 {
            pixel[0] = self.red[usize::from(pixel[0])];
            pixel[1] = self.green[usize::from(pixel[1])];
            pixel[2] = self.blue[usize::from(pixel[2])];
        }
    }

    /// Apply per-channel RGB gamma correction in place to packed 32-bit RGBA bytes, leaving
    /// alpha unchanged.
    pub fn apply_rgba(&self, rgba: &mut [u8]) {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[0] = self.red[usize::from(pixel[0])];
            pixel[1] = self.green[usize::from(pixel[1])];
            pixel[2] = self.blue[usize::from(pixel[2])];
        }
    }

    /// Apply per-channel RGB gamma correction in place to an [`RgbaImageData`] buffer.
    pub fn apply_image(&self, img: &mut RgbaImageData) {
        self.apply_rgba(&mut img.rgba);
    }

    /// Returns `true` if `red`, `green`, and `blue` LUTs are all monotonically non-decreasing.
    #[must_use]
    pub fn is_monotonic(&self) -> bool {
        [&self.red, &self.green, &self.blue]
            .into_iter()
            .all(|lut| lut.windows(2).all(|pair| pair[0] <= pair[1]))
    }

    /// Returns `true` if `red`, `green`, and `blue` LUTs are all the exact identity mapping
    /// `lut[i] == i`.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        (0..=u8::MAX).all(|i| {
            let idx = usize::from(i);
            self.red[idx] == i && self.green[idx] == i && self.blue[idx] == i
        })
    }
}

/// Capture an RGBA8 framebuffer rectangle via [`GlStateTracker::read_pixels_rgba`], optionally
/// applying software gamma correction (`R_GammaCorrect` in `RB_TakeScreenshot`).
pub fn capture_screenshot_rgba<G: GlApi>(
    tracker: &mut GlStateTracker<G>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    gamma: Option<&GammaTable>,
) -> Option<RgbaImageData> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let w = u32::try_from(width).ok()?;
    let h = u32::try_from(height).ok()?;
    let pixels = tracker.read_pixels_rgba(x, y, width, height);
    let mut img = RgbaImageData::new(w, h, pixels)?;
    if let Some(table) = gamma {
        table.apply_image(&mut img);
    }
    Some(img)
}

/// Encode an [`RgbaImageData`] framebuffer into Quake III's uncompressed 24-bit BGR TGA format
/// (`RB_TakeScreenshot` in `tr_init.c`).
///
/// Returns `None` if dimensions are zero, exceed `u16::MAX`, or the RGBA byte count does not
/// equal `width * height * 4`.
#[must_use]
pub fn encode_tga_rgb24(img: &RgbaImageData) -> Option<Vec<u8>> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let width_u16 = u16::try_from(img.width).ok()?;
    let height_u16 = u16::try_from(img.height).ok()?;
    let pixel_count = usize::from(width_u16).checked_mul(usize::from(height_u16))?;
    let expected_rgba = pixel_count.checked_mul(4)?;
    if img.rgba.len() != expected_rgba {
        return None;
    }

    let payload_len = pixel_count.checked_mul(3)?;
    let total_len = TGA_HEADER_LEN.checked_add(payload_len)?;
    let mut out = Vec::with_capacity(total_len);

    let mut header = [0_u8; TGA_HEADER_LEN];
    header[2] = 2; // uncompressed true-color image
    let w_le = width_u16.to_le_bytes();
    let h_le = height_u16.to_le_bytes();
    header[12] = w_le[0];
    header[13] = w_le[1];
    header[14] = h_le[0];
    header[15] = h_le[1];
    header[16] = 24; // 24-bit BGR pixels
    out.extend_from_slice(&header);

    // Swap RGB -> BGR matching `RB_TakeScreenshot`.
    for pixel in img.rgba.as_chunks::<4>().0 {
        out.push(pixel[2]);
        out.push(pixel[1]);
        out.push(pixel[0]);
    }
    Some(out)
}

/// Read back an OpenGL framebuffer rectangle, optionally apply gamma correction, and encode as an
/// uncompressed 24-bit TGA screenshot (`RB_TakeScreenshot`).
pub fn capture_screenshot_tga<G: GlApi>(
    tracker: &mut GlStateTracker<G>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    gamma: Option<&GammaTable>,
) -> Option<Vec<u8>> {
    let img = capture_screenshot_rgba(tracker, x, y, width, height, gamma)?;
    encode_tga_rgb24(&img)
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Exact two's-complement split converting `i32` to `f32` without bare `as` casts.
fn i32_to_f32(value: i32) -> f32 {
    let bytes = value.to_le_bytes();
    let lo = u16::from_le_bytes([bytes[0], bytes[1]]);
    let hi = i16::from_le_bytes([bytes[2], bytes[3]]);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

/// Convert a normalized color channel in `[0.0, 1.0]` to `0..=255` with C truncation semantics.
fn normalized_channel_to_u8(channel: f32) -> u8 {
    if !channel.is_finite() || channel <= 0.0 {
        return 0;
    }
    let scaled = channel.clamp(0.0, 1.0) * 255.0;
    let mut result = 0_u8;
    let mut bit = 128_u8;
    while bit > 0 {
        let candidate = result | bit;
        if f32::from(candidate) <= scaled {
            result = candidate;
        }
        bit >>= 1;
    }
    result
}
