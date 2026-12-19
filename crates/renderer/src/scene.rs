//! Scene submission, draw-surface sorting, portal views, and 2D draw queue
//! (`tr_scene.c`, `tr_main.c`).

use std::cmp::Ordering;

use ioq3_qcommon::q_math::{
    cross_product, dot_product, perpendicular_vector, rotate_point_around_vector,
    vector_length_squared, vector_ma, vector_scale, vector_subtract,
};

use crate::frustum::{self, Orientationr, ViewParms};
use crate::light::DLight;
use crate::shader::ShaderSort;
use crate::types::{MAX_DLIGHTS, MAX_REFENTITIES, PolyVert, QHandle, RefEntity, RefEntityType};

/// Bit shift of the 5-bit fog index in Q3's packed 32-bit sort key (`QSORT_FOGNUM_SHIFT`).
pub const QSORT_FOGNUM_SHIFT: u32 = 2;

/// Bit shift of the 10-bit entity index in Q3's packed 32-bit sort key
/// (`QSORT_REFENTITYNUM_SHIFT`).
pub const QSORT_REFENTITYNUM_SHIFT: u32 = 7;

/// Bit shift of the 14-bit sorted shader index in Q3's packed 32-bit sort key
/// (`QSORT_SHADERNUM_SHIFT`).
pub const QSORT_SHADERNUM_SHIFT: u32 = 17;

/// Maximum distance from a portal plane to match a `PortalSurface` entity (`tr_main.c`).
pub const PORTAL_ENTITY_MATCH_DIST: f32 = 64.0;

const PORTAL_SORT_VALUE: u8 = 1;

/// Surface payload identifier referenced by a sorted [`DrawSurf`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DrawSurfKind {
    WorldSurface(usize),
    BrushModelSurface {
        model_index: usize,
        surface_index: usize,
    },
    Md3Surface {
        model_handle: QHandle,
        surface_index: usize,
    },
    StencilShadowMd3 {
        model_handle: QHandle,
        surface_index: usize,
    },
    ProjectionShadowMd3 {
        model_handle: QHandle,
        surface_index: usize,
    },
    Poly(usize),
    Sprite,
    Beam,
    RailCore,
    RailRings,
    Lightning,
    Flare(usize),
}

/// Sort key for draw surfaces matching Quake III's `R_AddDrawSurf` / `R_DecomposeSort`
/// ordering: `sort` tier -> `shader_index` -> `entity_num` -> `fog_index` -> `dlight_map`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct DrawSurfKey {
    pub sort: u8,
    pub shader_index: u16,
    pub entity_num: u16,
    pub fog_index: u8,
    pub dlight_map: u8,
}

impl DrawSurfKey {
    /// Convert a [`ShaderSort`] variant to its numeric sort tier byte.
    #[must_use]
    pub const fn sort_tier(sort: ShaderSort) -> u8 {
        match sort {
            ShaderSort::Bad => 0,
            ShaderSort::Portal => 1,
            ShaderSort::Environment => 2,
            ShaderSort::Opaque => 3,
            ShaderSort::Decal => 4,
            ShaderSort::SeeThrough => 5,
            ShaderSort::Banner => 6,
            ShaderSort::Fog => 7,
            ShaderSort::Underwater => 8,
            ShaderSort::Blend0 => 9,
            ShaderSort::Blend1 => 10,
            ShaderSort::Blend2 => 11,
            ShaderSort::Blend3 => 12,
            ShaderSort::Blend6 => 13,
            ShaderSort::StencilShadow => 14,
            ShaderSort::AlmostNearest => 15,
            ShaderSort::Nearest => 16,
        }
    }

    /// Pack `(shader_index, entity_num, fog_index, dlight_map)` into Quake III's 32-bit
    /// `drawSurf_t::sort` bitfield (`R_AddDrawSurf` in `tr_main.c`).
    #[must_use]
    pub fn pack_qsort(self) -> u32 {
        let shader_bits = (u32::from(self.shader_index) & 0x3fff) << QSORT_SHADERNUM_SHIFT;
        let entity_bits = (u32::from(self.entity_num) & 0x03ff) << QSORT_REFENTITYNUM_SHIFT;
        let fog_bits = (u32::from(self.fog_index) & 0x1f) << QSORT_FOGNUM_SHIFT;
        let dlight_bits = u32::from(self.dlight_map) & 0x03;
        shader_bits | entity_bits | fog_bits | dlight_bits
    }

    /// Unpack a Quake III 32-bit `drawSurf_t::sort` bitfield (`R_DecomposeSort`).
    #[must_use]
    pub fn unpack_qsort(packed: u32, sort: u8) -> Self {
        let shader_index = u16::try_from((packed >> QSORT_SHADERNUM_SHIFT) & 0x3fff).unwrap_or(0);
        let entity_num = u16::try_from((packed >> QSORT_REFENTITYNUM_SHIFT) & 0x03ff).unwrap_or(0);
        let fog_index = u8::try_from((packed >> QSORT_FOGNUM_SHIFT) & 0x1f).unwrap_or(0);
        let dlight_map = u8::try_from(packed & 0x03).unwrap_or(0);
        Self {
            sort,
            shader_index,
            entity_num,
            fog_index,
            dlight_map,
        }
    }
}

impl Ord for DrawSurfKey {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.sort,
            self.shader_index,
            self.entity_num,
            self.fog_index,
            self.dlight_map,
        )
            .cmp(&(
                other.sort,
                other.shader_index,
                other.entity_num,
                other.fog_index,
                other.dlight_map,
            ))
    }
}

impl PartialOrd for DrawSurfKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A single submitted draw surface awaiting sorting and backend rendering (`drawSurf_t`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawSurf {
    pub key: DrawSurfKey,
    pub shader_handle: QHandle,
    pub kind: DrawSurfKind,
}

/// Queued 2D draw command (`RC_SET_COLOR` / `RC_STRETCH_PIC` in `tr_cmds.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Draw2dCmd {
    SetColor(Option<[f32; 4]>),
    StretchPic {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s1: f32,
        t1: f32,
        s2: f32,
        t2: f32,
        shader: QHandle,
    },
    StretchRawTex {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tex_id: u32,
    },
}

/// Discrete polygon submitted via `RE_AddPolyToScene` (`srfPoly_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScenePoly {
    pub shader: QHandle,
    pub verts: Vec<PolyVert>,
}

/// Dynamic light submitted via `RE_AddLightToScene` / `RE_AddAdditiveLightToScene` (`dlight_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneLight {
    pub origin: [f32; 3],
    pub color: [f32; 3],
    pub radius: f32,
    pub additive: bool,
}

impl SceneLight {
    /// Convert into a world-space [`DLight`] ready for `light::transform_dlights`.
    #[must_use]
    pub const fn to_dlight(self) -> DLight {
        DLight {
            origin: self.origin,
            color: self.color,
            radius: self.radius,
            transformed: self.origin,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LightBlendMode {
    Modulate,
    Additive,
}

/// Per-scene render submission state and 2D draw command queue (`tr_scene.c`, `tr_main.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneState {
    pub entities: Vec<RefEntity>,
    pub polys: Vec<ScenePoly>,
    pub lights: Vec<SceneLight>,
    pub draw_surfs: Vec<DrawSurf>,
    pub cmds_2d: Vec<Draw2dCmd>,
}

impl SceneState {
    /// Create an empty scene state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear 3D scene submissions (`RE_ClearScene`), preserving queued 2D commands.
    pub fn clear_scene(&mut self) {
        self.entities.clear();
        self.polys.clear();
        self.lights.clear();
        self.draw_surfs.clear();
    }

    /// Submit a render entity (`RE_AddRefEntityToScene`), dropping entries past
    /// [`MAX_REFENTITIES`] or with `NaN` origin components.
    pub fn add_ref_entity(&mut self, entity: &RefEntity) {
        if self.entities.len() >= MAX_REFENTITIES {
            return;
        }
        if entity.origin.iter().any(|c| c.is_nan()) {
            return;
        }
        self.entities.push(*entity);
    }

    /// Submit a discrete polygon (`RE_AddPolyToScene`), ignoring invalid shader handles
    /// or degenerate polygons with fewer than 3 vertices.
    pub fn add_poly(&mut self, shader: QHandle, verts: &[PolyVert]) {
        if !shader.is_valid() || verts.len() < 3 {
            return;
        }
        self.polys.push(ScenePoly {
            shader,
            verts: verts.to_vec(),
        });
    }

    /// Submit a standard (multiplicative/modulative) dynamic light (`RE_AddLightToScene`).
    pub fn add_light(&mut self, origin: [f32; 3], intensity: f32, color: [f32; 3]) {
        self.add_dynamic_light(origin, intensity, color, LightBlendMode::Modulate);
    }

    /// Submit an additive dynamic light (`RE_AddAdditiveLightToScene`).
    pub fn add_additive_light(&mut self, origin: [f32; 3], intensity: f32, color: [f32; 3]) {
        self.add_dynamic_light(origin, intensity, color, LightBlendMode::Additive);
    }

    /// Append a draw surface to the current view's draw-surface list (`R_AddDrawSurf`).
    pub fn add_draw_surf(&mut self, surf: DrawSurf) {
        self.draw_surfs.push(surf);
    }

    /// Stably sort draw surfaces by [`DrawSurfKey`] (`R_SortDrawSurfs` / `R_RadixSort`).
    pub fn sort_draw_surfs(&mut self) {
        self.draw_surfs.sort_by_key(|s| s.key);
    }

    /// Enqueue a 2D drawing command (`RE_SetColor` / `RE_StretchPic`).
    pub fn push_2d(&mut self, cmd: Draw2dCmd) {
        self.cmds_2d.push(cmd);
    }

    /// Drain and return all queued 2D drawing commands in submission order.
    #[must_use]
    pub fn take_2d_cmds(&mut self) -> Vec<Draw2dCmd> {
        std::mem::take(&mut self.cmds_2d)
    }

    /// Locate a `RefEntityType::PortalSurface` entity matching an `SS_PORTAL` surface plane
    /// and construct its mirrored/portal [`ViewParms`] via [`frustum::mirror_view_by_surface`]
    /// (`R_GetPortalOrientations` + `R_MirrorViewBySurface` in `tr_main.c`).
    ///
    /// Returns `None` if `view.is_portal` is already set, no `SS_PORTAL` draw surface is
    /// present in `draw_surfs`, `surface_plane` has a zero normal, or no
    /// [`RefEntityType::PortalSurface`] entity lies within [`PORTAL_ENTITY_MATCH_DIST`] units
    /// of `surface_plane`.
    #[must_use]
    pub fn find_portal_view(
        &self,
        view: &ViewParms,
        surface_plane: ([f32; 3], f32),
        time_ms: i32,
    ) -> Option<ViewParms> {
        if view.is_portal {
            return None;
        }
        if !self
            .draw_surfs
            .iter()
            .any(|ds| ds.key.sort == PORTAL_SORT_VALUE)
        {
            return None;
        }

        let (plane_normal, plane_dist) = surface_plane;
        if vector_length_squared(&plane_normal) == 0.0 {
            return None;
        }

        let surf_axis_0 = plane_normal;
        let surf_axis_1 = perpendicular_vector(&surf_axis_0);
        let surf_axis_2 = cross_product(&surf_axis_0, &surf_axis_1);

        for ent in &self.entities {
            if ent.re_type != RefEntityType::PortalSurface {
                continue;
            }

            let d = dot_product(&ent.origin, &plane_normal) - plane_dist;
            if d > PORTAL_ENTITY_MATCH_DIST || d < -PORTAL_ENTITY_MATCH_DIST {
                continue;
            }

            let mut surface = Orientationr {
                origin: [0.0; 3],
                axis: [surf_axis_0, surf_axis_1, surf_axis_2],
                view_origin: [0.0; 3],
                model_matrix: [0.0; 16],
            };
            let mut camera = Orientationr::default();

            let origin_delta = vector_subtract(&ent.oldorigin, &ent.origin);
            let is_mirror_entity = vector_length_squared(&origin_delta) == 0.0;
            if is_mirror_entity {
                surface.origin = vector_scale(&plane_normal, plane_dist);
                camera.origin = surface.origin;
                camera.axis = [negate(surface.axis[0]), surface.axis[1], surface.axis[2]];
            } else {
                surface.origin = vector_ma(&ent.origin, -d, &surface.axis[0]);
                camera.origin = ent.oldorigin;
                camera.axis = [negate(ent.axis[0]), negate(ent.axis[1]), ent.axis[2]];

                let rot_deg = portal_camera_rotation(ent, time_ms);
                if rot_deg != 0.0 {
                    camera.axis[1] =
                        rotate_point_around_vector(&camera.axis[0], &camera.axis[1], rot_deg);
                    camera.axis[2] = cross_product(&camera.axis[0], &camera.axis[1]);
                }
            }

            let mut portal_view = frustum::mirror_view_by_surface(view, &surface, &camera)?;
            portal_view.pvs_origin = ent.oldorigin;
            return Some(portal_view);
        }

        None
    }

    fn add_dynamic_light(
        &mut self,
        origin: [f32; 3],
        intensity: f32,
        color: [f32; 3],
        mode: LightBlendMode,
    ) {
        if self.lights.len() >= MAX_DLIGHTS {
            return;
        }
        if intensity <= 0.0 || !intensity.is_finite() {
            return;
        }
        if origin.iter().any(|c| !c.is_finite()) {
            return;
        }
        self.lights.push(SceneLight {
            origin,
            color,
            radius: intensity,
            additive: mode == LightBlendMode::Additive,
        });
    }
}

fn portal_camera_rotation(ent: &RefEntity, time_ms: i32) -> f32 {
    if ent.oldframe != 0 {
        if ent.frame != 0 {
            let deg = (f64::from(time_ms) * 0.001 * f64::from(ent.frame)).rem_euclid(360.0);
            f64_to_f32(deg)
        } else {
            let bob = (f64::from(time_ms) * 0.003).sin();
            f64_to_f32(f64::from(ent.skin_num) + bob * 4.0)
        }
    } else if ent.skin_num != 0 {
        i32_to_f32(ent.skin_num)
    } else {
        0.0
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "reduced periodic portal rotation angle narrowed from f64 to f32"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

fn negate(v: [f32; 3]) -> [f32; 3] {
    [-v[0], -v[1], -v[2]]
}

fn i32_to_f32(v: i32) -> f32 {
    let hi = i16::try_from(v >> 16).unwrap_or(0);
    let lo = u16::try_from(v & 0xffff).unwrap_or(0);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

#[cfg(test)]
mod tests {
    use super::i32_to_f32;

    #[test]
    fn i32_to_f32_exact_across_signs() {
        let cases = [0, 1, -1, 1000, -1000, 65535, 65536, -65536, 1_000_000];
        for v in cases {
            let diff = (f64::from(i32_to_f32(v)) - f64::from(v)).abs();
            assert!(diff < 1e-6, "mismatch for {v}: diff {diff}");
        }
    }
}
