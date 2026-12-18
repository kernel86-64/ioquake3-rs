//! `OpenGL2` cascaded sun shadow maps, projected entity shadows, cubemap reflection probes,
//! and physically-based (PBR) direct lighting helpers.
//!
//! Ported from `code/renderergl2/tr_shadows.c`, `code/renderergl2/tr_light.c`,
//! `code/renderergl2/tr_main.c` (`R_RenderSunShadowMaps`, `R_RenderPshadowMaps`),
//! and `code/renderergl2/glsl/lightall_fp.glsl`.

use std::f32::consts::PI;

/// Maximum number of directional sun shadow map cascades (`MAX_SUN_CASCADES`).
pub const MAX_SUN_CASCADES: usize = 4;

/// Minimum perceptual roughness floor to avoid NDF singularities at `roughness == 0.0`.
const MIN_ROUGHNESS: f32 = 0.01;

/// Epsilon used to detect degenerate (near-zero) vectors and denominators.
const VECTOR_EPSILON_SQ: f32 = 1.0e-12;

/// Configuration for Parallel-Split Shadow Maps (PSSM) sun cascade splitting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CascadeSplitConfig {
    /// View-space near clip distance (clamped to a positive minimum).
    pub near_z: f32,
    /// View-space far shadow distance (must exceed `near_z`).
    pub far_z: f32,
    /// Practical split scheme blend factor in `[0.0, 1.0]` (`0.0` = uniform, `1.0` = logarithmic).
    pub lambda: f32,
    /// Requested number of shadow cascades (clamped to `1..=MAX_SUN_CASCADES`).
    pub cascade_count: usize,
    /// Width and height of each square shadow map texture in texels.
    pub shadow_map_size: u32,
}

impl Default for CascadeSplitConfig {
    fn default() -> Self {
        Self {
            near_z: 8.0,
            far_z: 3072.0,
            lambda: 0.5,
            cascade_count: 3,
            shadow_map_size: 1024,
        }
    }
}

/// Computed light-space matrices and split distances for a single sun shadow cascade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunCascade {
    /// Camera-space near distance of this cascade slice.
    pub split_near: f32,
    /// Camera-space far distance of this cascade slice.
    pub split_far: f32,
    /// Column-major 4x4 world-to-light-view matrix (OpenGL right-handed eye space).
    pub view_matrix: [f32; 16],
    /// Column-major 4x4 texel-snapped orthographic projection matrix.
    pub proj_matrix: [f32; 16],
    /// Combined column-major 4x4 light view-projection matrix (`proj_matrix * view_matrix`).
    pub view_proj: [f32; 16],
    /// World-space span of a single shadow map texel along X and Y.
    pub texel_world_size: f32,
}

/// Projection specification for a single projected entity blob shadow (`pshadow_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PShadowSpec {
    /// World-space center of the shadow-casting entity.
    pub entity_origin: [f32; 3],
    /// Bounding radius of the shadow-casting entity.
    pub entity_radius: f32,
    /// Normalized direction from the entity toward the light source.
    pub light_dir: [f32; 3],
    /// Total projection depth along the shadow direction from the light origin.
    pub light_dist: f32,
    /// Column-major 4x4 world-to-pshadow-view matrix.
    pub view_matrix: [f32; 16],
    /// Column-major 4x4 orthographic projection matrix covering `[-r, r] x [-r, r] x [0, light_dist]`.
    pub proj_matrix: [f32; 16],
    /// Six inward-facing clipping planes `[nx, ny, nz, d]` (`dot(n, p) + d >= 0` inside):
    /// left, right, bottom, top, near, far.
    pub frustum_planes: [[f32; 4]; 6],
}

impl PShadowSpec {
    /// Returns `true` if `point` lies on or inside all six clipping planes of the shadow frustum.
    pub fn contains_point(&self, point: [f32; 3]) -> bool {
        self.frustum_planes.iter().all(|plane| {
            plane[0] * point[0] + plane[1] * point[1] + plane[2] * point[2] + plane[3] >= -1.0e-4
        })
    }
}

/// Cubemap environment reflection probe with an axis-aligned box-parallax volume (`cubemap_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct CubemapProbe {
    /// Human-readable probe identifier.
    pub name: String,
    /// World-space capture position of the cubemap.
    pub origin: [f32; 3],
    /// World-space minimum corner of the box-parallax proxy volume.
    pub mins: [f32; 3],
    /// World-space maximum corner of the box-parallax proxy volume.
    pub maxs: [f32; 3],
    /// Fallback spherical/cubic parallax half-extent used if `mins..maxs` is degenerate.
    pub parallax_radius: f32,
}

/// Collection of scene cubemap reflection probes (`tr.cubemaps`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CubemapProbeSet {
    probes: Vec<CubemapProbe>,
}

impl CubemapProbeSet {
    /// Creates an empty cubemap probe set.
    pub fn new() -> Self {
        Self { probes: Vec::new() }
    }

    /// Creates a probe set from an existing vector of probes.
    pub fn from_probes(probes: Vec<CubemapProbe>) -> Self {
        Self { probes }
    }

    /// Appends a cubemap probe to the set.
    pub fn push(&mut self, probe: CubemapProbe) {
        self.probes.push(probe);
    }

    /// Returns a slice of all registered cubemap probes.
    pub fn probes(&self) -> &[CubemapProbe] {
        &self.probes
    }

    /// Returns the number of probes in the set.
    pub fn len(&self) -> usize {
        self.probes.len()
    }

    /// Returns `true` if the set contains no probes.
    pub fn is_empty(&self) -> bool {
        self.probes.is_empty()
    }

    /// Finds the nearest cubemap probe to `point` (`R_CubemapForPoint`).
    ///
    /// Returns `Some((index, distance))` for the closest probe with finite distance,
    /// or `None` if the probe set is empty or `point` is non-finite.
    pub fn select_nearest_probe(&self, point: [f32; 3]) -> Option<(usize, f32)> {
        if !is_finite_vec3(point) || self.probes.is_empty() {
            return None;
        }

        let mut best: Option<(usize, f32)> = None;
        for (idx, probe) in self.probes.iter().enumerate() {
            if !is_finite_vec3(probe.origin) {
                continue;
            }
            let diff = vec3_sub(point, probe.origin);
            let dist_sq = vec3_dot(diff, diff);
            if !dist_sq.is_finite() {
                continue;
            }
            let replace = match best {
                None => true,
                Some((_, best_dist_sq)) => dist_sq < best_dist_sq,
            };
            if replace {
                best = Some((idx, dist_sq));
            }
        }

        best.map(|(idx, dist_sq)| (idx, dist_sq.sqrt()))
    }

    /// Computes a box-parallax corrected cubemap lookup direction for a reflection ray.
    ///
    /// Equivalent to calling the module-level [`parallax_correct_reflection`] function.
    pub fn parallax_correct_reflection(
        pos: [f32; 3],
        refl_dir: [f32; 3],
        probe: &CubemapProbe,
    ) -> [f32; 3] {
        parallax_correct_reflection(pos, refl_dir, probe)
    }
}

/// Physically-based metallic-roughness material parameters (`lightall_fp.glsl`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PbrMaterial {
    /// Linear base color / albedo in `[0.0, 1.0]`.
    pub albedo: [f32; 3],
    /// Perceptual roughness in `[0.0, 1.0]` (`0.0` = mirror smooth, `1.0` = fully rough).
    pub roughness: f32,
    /// Metallic factor in `[0.0, 1.0]` (`0.0` = dielectric, `1.0` = conductor/metal).
    pub metallic: f32,
    /// Dielectric reflectance parameter in `[0.0, 1.0]`.
    ///
    /// Mapped to dielectric normal-incidence reflectance via `0.16 * reflectance²`,
    /// so `0.5` yields the standard `0.04` dielectric `F0`.
    pub reflectance: f32,
}

impl Default for PbrMaterial {
    fn default() -> Self {
        Self {
            albedo: [0.5, 0.5, 0.5],
            roughness: 0.5,
            metallic: 0.0,
            reflectance: 0.5,
        }
    }
}

impl PbrMaterial {
    /// Computes the Fresnel reflectance at normal incidence (`F0`) for this material.
    ///
    /// Dielectrics use `0.16 * reflectance²` (achromatic), while metals interpolate
    /// linearly toward `albedo` according to `metallic`.
    pub fn f0(&self) -> [f32; 3] {
        let r = sanitize_unit(self.reflectance);
        let dielectric = 0.16 * r * r;
        let m = sanitize_unit(self.metallic);
        let inv_m = 1.0 - m;
        [
            dielectric * inv_m + sanitize_unit(self.albedo[0]) * m,
            dielectric * inv_m + sanitize_unit(self.albedo[1]) * m,
            dielectric * inv_m + sanitize_unit(self.albedo[2]) * m,
        ]
    }
}

/// Computes cascade `(split_near, split_far)` pairs using the PSSM practical split scheme.
///
/// For `m = cfg.cascade_count.clamp(1, MAX_SUN_CASCADES)` and `i = 1..m`, the split boundary
/// blends logarithmic and uniform distributions:
/// `C_i = lambda * n * (f / n)^(i / m) + (1 - lambda) * (n + (f - n) * (i / m))`.
pub fn compute_csm_splits(cfg: &CascadeSplitConfig) -> Vec<(f32, f32)> {
    let count = cfg.cascade_count.clamp(1, MAX_SUN_CASCADES);
    let near = if cfg.near_z.is_finite() {
        cfg.near_z.max(1.0e-3)
    } else {
        1.0
    };
    let far = if cfg.far_z.is_finite() {
        cfg.far_z.max(near + 1.0e-3)
    } else {
        near + 1024.0
    };
    let lambda = if cfg.lambda.is_finite() {
        cfg.lambda.clamp(0.0, 1.0)
    } else {
        0.5
    };

    let count_f = usize_small_to_f32(count);
    let ratio = far / near;

    let mut boundaries = Vec::with_capacity(count + 1);
    boundaries.push(near);
    for i in 1..count {
        let frac = usize_small_to_f32(i) / count_f;
        let log_split = near * ratio.powf(frac);
        let uni_split = near + (far - near) * frac;
        let split = (lambda * log_split + (1.0 - lambda) * uni_split).clamp(near, far);
        boundaries.push(split);
    }
    boundaries.push(far);

    let mut splits = Vec::with_capacity(count);
    for pair in boundaries.windows(2) {
        splits.push((pair[0], pair[1]));
    }
    splits
}

/// Computes texel-snapped directional sun shadow cascades for a Quake-convention camera
/// (`R_RenderSunShadowMaps`).
///
/// `camera_axis` uses Quake's camera basis: `[forward, left, up]`. `fov_x` and `fov_y`
/// are full field-of-view angles in degrees. `sun_dir` points from the scene toward the sun;
/// if degenerate, it falls back to `[0.0, 0.0, 1.0]`.
///
/// Each cascade uses a world-fixed light view orientation and snaps its orthographic bounds
/// to exact multiples of `texel_world_size` to prevent shadow swimming under camera translation.
pub fn compute_sun_cascades(
    camera_origin: [f32; 3],
    camera_axis: [[f32; 3]; 3],
    fov_x: f32,
    fov_y: f32,
    sun_dir: [f32; 3],
    cfg: &CascadeSplitConfig,
) -> Vec<SunCascade> {
    let splits = compute_csm_splits(cfg);
    let origin = if is_finite_vec3(camera_origin) {
        camera_origin
    } else {
        [0.0, 0.0, 0.0]
    };

    let sun_unit = vec3_normalize(sun_dir).unwrap_or([0.0, 0.0, 1.0]);
    let light_forward = vec3_scale(sun_unit, -1.0);
    let (light_right, light_up, light_back) = build_light_basis(light_forward);

    // World-origin light view matrix ensures world points map to translation-invariant
    // light-space coordinates before texel snapping.
    let view_matrix = mat4_view(light_right, light_up, light_back, [0.0, 0.0, 0.0]);

    let safe_fov_x = if fov_x.is_finite() {
        fov_x.clamp(1.0, 179.0)
    } else {
        90.0
    };
    let safe_fov_y = if fov_y.is_finite() {
        fov_y.clamp(1.0, 179.0)
    } else {
        90.0
    };
    let tan_half_x = (safe_fov_x.to_radians() * 0.5).tan();
    let tan_half_y = (safe_fov_y.to_radians() * 0.5).tan();

    let map_size = cfg.shadow_map_size.max(1);
    let map_size_f = u32_to_f32(map_size);
    let usable_texels = if map_size > 1 {
        u32_to_f32(map_size - 1)
    } else {
        1.0
    };

    let mut cascades = Vec::with_capacity(splits.len());
    for (split_near, split_far) in splits {
        let corners = frustum_slice_corners(
            origin,
            camera_axis,
            tan_half_x,
            tan_half_y,
            split_near,
            split_far,
        );

        let mut min_pt = [f32::INFINITY; 3];
        let mut max_pt = [f32::NEG_INFINITY; 3];
        for corner in corners {
            let ls = mat4_transform_point(&view_matrix, corner);
            for axis in 0..3 {
                min_pt[axis] = min_pt[axis].min(ls[axis]);
                max_pt[axis] = max_pt[axis].max(ls[axis]);
            }
        }

        let extent_x = (max_pt[0] - min_pt[0]).max(1.0e-3);
        let extent_y = (max_pt[1] - min_pt[1]).max(1.0e-3);
        let raw_span = extent_x.max(extent_y);

        // Reserve 1 texel of padding across the map so rounding the frustum center to an
        // integer texel boundary still encloses all 8 frustum corners inside [-1, 1].
        let texel_world_size = raw_span / usable_texels;
        let snapped_span = texel_world_size * map_size_f;

        let center_x = f32::midpoint(min_pt[0], max_pt[0]);
        let center_y = f32::midpoint(min_pt[1], max_pt[1]);

        let left_texel = ((center_x - 0.5 * snapped_span) / texel_world_size).round();
        let bottom_texel = ((center_y - 0.5 * snapped_span) / texel_world_size).round();

        let left = left_texel * texel_world_size;
        let right = left + snapped_span;
        let bottom = bottom_texel * texel_world_size;
        let top = bottom + snapped_span;

        // OpenGL eye space looks down -Z, so depth along light_forward is -ls[2].
        let z_near_raw = -max_pt[2];
        let z_far_raw = -min_pt[2];
        let z_span_raw = (z_far_raw - z_near_raw).max(1.0e-3);
        let z_texels = (z_span_raw / texel_world_size).ceil().max(1.0) + 1.0;
        let z_snapped_span = z_texels * texel_world_size;
        let z_center = f32::midpoint(z_near_raw, z_far_raw);
        let z_near_texel = ((z_center - 0.5 * z_snapped_span) / texel_world_size).round();
        let z_near = z_near_texel * texel_world_size;
        let z_far = z_near + z_snapped_span;

        let proj_matrix = mat4_ortho(left, right, bottom, top, z_near, z_far);
        let view_proj = mat4_multiply(&proj_matrix, &view_matrix);

        cascades.push(SunCascade {
            split_near,
            split_far,
            view_matrix,
            proj_matrix,
            view_proj,
            texel_world_size,
        });
    }

    cascades
}

/// Builds an orthographic projected blob shadow specification for an entity (`R_RenderPshadowMaps`).
///
/// `light_dir` points from the entity toward the light source. Returns `None` if `light_dir`
/// is degenerate/non-finite, `entity_origin` is non-finite, or `entity_radius`/`max_dist` is
/// non-positive or non-finite.
pub fn build_pshadow_projection(
    entity_origin: [f32; 3],
    entity_radius: f32,
    light_dir: [f32; 3],
    max_dist: f32,
) -> Option<PShadowSpec> {
    if !is_finite_vec3(entity_origin)
        || !entity_radius.is_finite()
        || entity_radius <= 0.0
        || !max_dist.is_finite()
        || max_dist <= 0.0
    {
        return None;
    }

    let light_unit = vec3_normalize(light_dir)?;
    let light_dist = max_dist.max(entity_radius * 3.0);

    // Position the shadow camera `entity_radius` in front of the entity toward the light.
    let light_origin = vec3_add(entity_origin, vec3_scale(light_unit, entity_radius));
    let light_forward = vec3_scale(light_unit, -1.0);
    let (right, up, back) = build_light_basis(light_forward);

    let view_matrix = mat4_view(right, up, back, light_origin);
    let proj_matrix = mat4_ortho(
        -entity_radius,
        entity_radius,
        -entity_radius,
        entity_radius,
        0.0,
        light_dist,
    );

    // Build six inward-facing clipping planes: dot(n, p) + d >= 0 inside the shadow box.
    let frustum_planes = [
        plane_from_normal_point(
            right,
            vec3_add(light_origin, vec3_scale(right, -entity_radius)),
        ),
        plane_from_normal_point(
            vec3_scale(right, -1.0),
            vec3_add(light_origin, vec3_scale(right, entity_radius)),
        ),
        plane_from_normal_point(up, vec3_add(light_origin, vec3_scale(up, -entity_radius))),
        plane_from_normal_point(
            vec3_scale(up, -1.0),
            vec3_add(light_origin, vec3_scale(up, entity_radius)),
        ),
        plane_from_normal_point(light_forward, light_origin),
        plane_from_normal_point(
            vec3_scale(light_forward, -1.0),
            vec3_add(light_origin, vec3_scale(light_forward, light_dist)),
        ),
    ];

    Some(PShadowSpec {
        entity_origin,
        entity_radius,
        light_dir: light_unit,
        light_dist,
        view_matrix,
        proj_matrix,
        frustum_planes,
    })
}

/// Computes exact box-parallax reflection vector correction for a cubemap probe
/// (`USE_BOX_CUBEMAP_PARALLAX` / `hitCube` in `lightall_fp.glsl`).
///
/// Intersects the ray `pos + t * normalize(refl_dir)` against the probe's world-space AABB
/// `[probe.mins, probe.maxs]` (or a cube of half-extent `probe.parallax_radius` around
/// `probe.origin` if the AABB is degenerate) and returns the normalized vector from
/// `probe.origin` to the nearest forward intersection point.
pub fn parallax_correct_reflection(
    pos: [f32; 3],
    refl_dir: [f32; 3],
    probe: &CubemapProbe,
) -> [f32; 3] {
    let Some(dir) = vec3_normalize(refl_dir) else {
        return [0.0, 0.0, 0.0];
    };
    if !is_finite_vec3(pos) || !is_finite_vec3(probe.origin) {
        return dir;
    }

    let (box_min, box_max) = effective_probe_bounds(probe);

    let mut t_nearest = f32::INFINITY;
    for i in 0..3 {
        if dir[i].abs() > 1.0e-8 {
            let t0 = (box_min[i] - pos[i]) / dir[i];
            let t1 = (box_max[i] - pos[i]) / dir[i];
            let t_exit = t0.max(t1);
            if t_exit.is_finite() {
                t_nearest = t_nearest.min(t_exit);
            }
        }
    }

    if !t_nearest.is_finite() || t_nearest <= 0.0 {
        return dir;
    }

    let hit_point = vec3_add(pos, vec3_scale(dir, t_nearest));
    let corrected = vec3_sub(hit_point, probe.origin);
    vec3_normalize(corrected).unwrap_or(dir)
}

/// Evaluates Schlick's Fresnel reflectance approximation.
///
/// Returns `f0 + (1 - f0) * (1 - clamp(cos_theta, 0, 1))⁵`.
pub fn fresnel_schlick(cos_theta: f32, f0: [f32; 3]) -> [f32; 3] {
    let c = 1.0 - sanitize_unit(cos_theta);
    let c2 = c * c;
    let c5 = c2 * c2 * c;
    let f0_r = sanitize_unit(f0[0]);
    let f0_g = sanitize_unit(f0[1]);
    let f0_b = sanitize_unit(f0[2]);
    [
        f0_r + (1.0 - f0_r) * c5,
        f0_g + (1.0 - f0_g) * c5,
        f0_b + (1.0 - f0_b) * c5,
    ]
}

/// Evaluates the Trowbridge-Reitz GGX normal distribution function (`D`).
///
/// Uses `alpha = roughness²` (perceptual roughness remapping), clamped to avoid singularities
/// at `roughness == 0.0`.
pub fn ggx_ndf(n_dot_h: f32, roughness: f32) -> f32 {
    let r = sanitize_roughness(roughness);
    let alpha = r * r;
    let alpha2 = alpha * alpha;
    let nh = sanitize_unit(n_dot_h);
    let nh2 = nh * nh;
    // Written as (1 - nh²) + nh² * alpha² to avoid catastrophic cancellation near nh == 1.
    let denom = (1.0 - nh2) + nh2 * alpha2;
    alpha2 / (PI * denom * denom)
}

/// Evaluates the separable Smith-GGX masking-shadowing geometry term (`G`).
///
/// Returns a value in `[0.0, 1.0]`, returning `0.0` if either `n_dot_v <= 0.0` or
/// `n_dot_l <= 0.0`.
pub fn smith_geometry_ggx(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    if !n_dot_v.is_finite() || !n_dot_l.is_finite() || n_dot_v <= 0.0 || n_dot_l <= 0.0 {
        return 0.0;
    }

    let r = sanitize_roughness(roughness);
    let alpha = r * r;
    let alpha2 = alpha * alpha;

    smith_g1_ggx(n_dot_v.min(1.0), alpha2) * smith_g1_ggx(n_dot_l.min(1.0), alpha2)
}

/// Evaluates energy-conserving direct PBR lighting (Cook-Torrance GGX specular + Lambert diffuse).
///
/// `n`, `v`, and `l` are world-space surface normal, view direction (toward camera), and light
/// direction (toward light); they are normalized internally. Returns `[0.0, 0.0, 0.0]` when the
/// light or viewer is behind the surface (`n · l <= 0` or `n · v <= 0`) or any vector is degenerate.
pub fn evaluate_pbr_direct(
    n: [f32; 3],
    v: [f32; 3],
    l: [f32; 3],
    light_color: [f32; 3],
    mat: &PbrMaterial,
) -> [f32; 3] {
    let (Some(n_unit), Some(v_unit), Some(l_unit)) =
        (vec3_normalize(n), vec3_normalize(v), vec3_normalize(l))
    else {
        return [0.0, 0.0, 0.0];
    };

    let n_dot_l = vec3_dot(n_unit, l_unit);
    let n_dot_v = vec3_dot(n_unit, v_unit);
    if n_dot_l <= 0.0 || n_dot_v <= 0.0 {
        return [0.0, 0.0, 0.0];
    }

    let Some(h_unit) = vec3_normalize(vec3_add(v_unit, l_unit)) else {
        return [0.0, 0.0, 0.0];
    };

    let n_dot_h = vec3_dot(n_unit, h_unit).clamp(0.0, 1.0);
    let v_dot_h = vec3_dot(v_unit, h_unit).clamp(0.0, 1.0);

    let f0 = mat.f0();
    let fresnel = fresnel_schlick(v_dot_h, f0);
    let fresnel_v = fresnel_schlick(n_dot_v, f0);
    let fresnel_l = fresnel_schlick(n_dot_l, f0);
    let ndf = ggx_ndf(n_dot_h, mat.roughness);
    let geom = smith_geometry_ggx(n_dot_v, n_dot_l, mat.roughness);

    let spec_denom = (4.0 * n_dot_v * n_dot_l).max(1.0e-6);
    let spec_factor = (ndf * geom) / spec_denom;

    let metallic = sanitize_unit(mat.metallic);
    let diffuse_scale = (1.0 - metallic) / PI;

    let mut out = [0.0_f32; 3];
    for i in 0..3 {
        let lc = if light_color[i].is_finite() {
            light_color[i].max(0.0)
        } else {
            0.0
        };
        let albedo_i = sanitize_unit(mat.albedo[i]);
        // Energy-conserving reciprocal diffuse transmission across both view and light
        // Fresnel interfaces, vanishing cleanly for metals and at grazing angles.
        let kd = (1.0 - fresnel_v[i]).clamp(0.0, 1.0)
            * (1.0 - fresnel_l[i]).clamp(0.0, 1.0)
            * diffuse_scale;
        let diffuse = kd * albedo_i;
        let specular = spec_factor * fresnel[i];
        out[i] = (diffuse + specular) * lc * n_dot_l;
    }
    out
}

fn smith_g1_ggx(n_dot_x: f32, alpha2: f32) -> f32 {
    let denom = n_dot_x + (alpha2 + (1.0 - alpha2) * n_dot_x * n_dot_x).sqrt();
    if denom <= 0.0 {
        0.0
    } else {
        (2.0 * n_dot_x) / denom
    }
}

fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_roughness(roughness: f32) -> f32 {
    if roughness.is_finite() {
        roughness.clamp(MIN_ROUGHNESS, 1.0)
    } else {
        0.5
    }
}

fn effective_probe_bounds(probe: &CubemapProbe) -> ([f32; 3], [f32; 3]) {
    let valid_aabb = is_finite_vec3(probe.mins)
        && is_finite_vec3(probe.maxs)
        && (0..3).all(|i| (probe.maxs[i] - probe.mins[i]).abs() > 1.0e-6);

    if valid_aabb {
        let mins = [
            probe.mins[0].min(probe.maxs[0]),
            probe.mins[1].min(probe.maxs[1]),
            probe.mins[2].min(probe.maxs[2]),
        ];
        let maxs = [
            probe.mins[0].max(probe.maxs[0]),
            probe.mins[1].max(probe.maxs[1]),
            probe.mins[2].max(probe.maxs[2]),
        ];
        (mins, maxs)
    } else {
        let r = if probe.parallax_radius.is_finite() && probe.parallax_radius > 1.0e-4 {
            probe.parallax_radius
        } else {
            1.0
        };
        (
            [
                probe.origin[0] - r,
                probe.origin[1] - r,
                probe.origin[2] - r,
            ],
            [
                probe.origin[0] + r,
                probe.origin[1] + r,
                probe.origin[2] + r,
            ],
        )
    }
}

fn frustum_slice_corners(
    camera_origin: [f32; 3],
    camera_axis: [[f32; 3]; 3],
    tan_half_x: f32,
    tan_half_y: f32,
    split_near: f32,
    split_far: f32,
) -> [[f32; 3]; 8] {
    let forward = camera_axis[0];
    let left = camera_axis[1];
    let up = camera_axis[2];

    let near_center = vec3_add(camera_origin, vec3_scale(forward, split_near));
    let far_center = vec3_add(camera_origin, vec3_scale(forward, split_far));

    let nx = split_near * tan_half_x;
    let ny = split_near * tan_half_y;
    let fx = split_far * tan_half_x;
    let fy = split_far * tan_half_y;

    let near_l = vec3_scale(left, nx);
    let near_u = vec3_scale(up, ny);
    let far_l = vec3_scale(left, fx);
    let far_u = vec3_scale(up, fy);

    [
        vec3_add(vec3_add(near_center, near_l), near_u),
        vec3_add(vec3_sub(near_center, near_l), near_u),
        vec3_sub(vec3_add(near_center, near_l), near_u),
        vec3_sub(vec3_sub(near_center, near_l), near_u),
        vec3_add(vec3_add(far_center, far_l), far_u),
        vec3_add(vec3_sub(far_center, far_l), far_u),
        vec3_sub(vec3_add(far_center, far_l), far_u),
        vec3_sub(vec3_sub(far_center, far_l), far_u),
    ]
}

fn build_light_basis(light_forward: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let world_up = [0.0, 0.0, 1.0];
    let ref_up = if vec3_dot(light_forward, world_up).abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        world_up
    };
    let right = vec3_normalize(vec3_cross(light_forward, ref_up)).unwrap_or([1.0, 0.0, 0.0]);
    let up = vec3_normalize(vec3_cross(right, light_forward)).unwrap_or([0.0, 1.0, 0.0]);
    let back = vec3_scale(light_forward, -1.0);
    (right, up, back)
}

fn plane_from_normal_point(normal: [f32; 3], point: [f32; 3]) -> [f32; 4] {
    [normal[0], normal[1], normal[2], -vec3_dot(normal, point)]
}

fn mat4_view(right: [f32; 3], up: [f32; 3], back: [f32; 3], origin: [f32; 3]) -> [f32; 16] {
    [
        right[0],
        up[0],
        back[0],
        0.0,
        right[1],
        up[1],
        back[1],
        0.0,
        right[2],
        up[2],
        back[2],
        0.0,
        -vec3_dot(origin, right),
        -vec3_dot(origin, up),
        -vec3_dot(origin, back),
        1.0,
    ]
}

fn mat4_ortho(left: f32, right: f32, bottom: f32, top: f32, z_near: f32, z_far: f32) -> [f32; 16] {
    let inv_w = 1.0 / (right - left);
    let inv_h = 1.0 / (top - bottom);
    let inv_d = 1.0 / (z_far - z_near);
    [
        2.0 * inv_w,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 * inv_h,
        0.0,
        0.0,
        0.0,
        0.0,
        -2.0 * inv_d,
        0.0,
        -(right + left) * inv_w,
        -(top + bottom) * inv_h,
        -(z_far + z_near) * inv_d,
        1.0,
    ]
}

fn mat4_multiply(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

fn mat4_transform_point(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn is_finite_vec3(v: [f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn vec3_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn vec3_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec3_scale(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn vec3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec3_normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    if !is_finite_vec3(v) {
        return None;
    }
    let len_sq = vec3_dot(v, v);
    if !len_sq.is_finite() || len_sq <= VECTOR_EPSILON_SQ {
        return None;
    }
    let inv_len = 1.0 / len_sq.sqrt();
    Some([v[0] * inv_len, v[1] * inv_len, v[2] * inv_len])
}

fn u32_to_f32(value: u32) -> f32 {
    let hi = u16::try_from(value >> 16).unwrap_or(u16::MAX);
    let lo = u16::try_from(value & 0xFFFF).unwrap_or(u16::MAX);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

fn usize_small_to_f32(value: usize) -> f32 {
    let clamped = u16::try_from(value).unwrap_or(u16::MAX);
    f32::from(clamped)
}
