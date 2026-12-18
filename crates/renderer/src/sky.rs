//! Skybox face generation and cloud-dome mesh projection (`code/renderergl1/tr_sky.c`).

/// Number of subdivisions per skybox face edge (`SKY_SUBDIVISIONS`).
pub const SKY_SUBDIVISIONS: usize = 8;

/// Half of [`SKY_SUBDIVISIONS`] (`HALF_SKY_SUBDIVISIONS`).
pub const HALF_SKY_SUBDIVISIONS: i32 = 4;

/// World radius used for cloud dome intersection (`R_InitSkyTexCoords`).
const RADIUS_WORLD: f32 = 4096.0;

/// Default `zFar` used when precomputing cloud texture coordinates.
const DEFAULT_CLOUD_ZFAR: f32 = 1024.0;

/// Mapping from cube axis index `0..6` to Q3 skybox texture order (`rt, bk, lf, ft, up, dn`).
pub const SKY_TEX_ORDER: [usize; 6] = [0, 2, 1, 3, 4, 5];

/// Axis-to-world-vector component mapping (`st_to_vec` in `tr_sky.c`).
const ST_TO_VEC: [[i32; 3]; 6] = [
    [3, -1, 2],
    [-3, 1, 2],
    [1, 3, 2],
    [-1, -3, 2],
    [-2, -1, 3],
    [2, -1, -3],
];

/// Precomputed cloud texture coordinates for all 6 faces and `(SKY_SUBDIVISIONS + 1)^2` grid points.
pub type CloudTexCoords = [[[[f32; 2]; SKY_SUBDIVISIONS + 1]; SKY_SUBDIVISIONS + 1]; 6];

/// A single skybox or cloud-dome vertex.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkyVertex {
    pub xyz: [f32; 3],
    pub st: [f32; 2],
}

/// One oriented quad face of the Q3 skybox.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyBoxFace {
    pub axis: usize,
    pub tex_index: usize,
    pub corners: [SkyVertex; 4],
}

impl SkyBoxFace {
    /// Build all 6 oriented skybox faces for a given `box_size` (`zFar / 1.75`).
    #[must_use]
    pub fn build_all(box_size: f32) -> [Self; 6] {
        std::array::from_fn(|axis| {
            let corners = [
                make_sky_vec(-1.0, -1.0, axis, box_size, 0.0, 1.0),
                make_sky_vec(1.0, -1.0, axis, box_size, 0.0, 1.0),
                make_sky_vec(1.0, 1.0, axis, box_size, 0.0, 1.0),
                make_sky_vec(-1.0, 1.0, axis, box_size, 0.0, 1.0),
            ];
            Self {
                axis,
                tex_index: SKY_TEX_ORDER[axis],
                corners,
            }
        })
    }
}

/// Project `(s, t)` in `[-1.0, 1.0]` onto cube face `axis` (`MakeSkyVec` in `tr_sky.c`).
#[must_use]
pub fn make_sky_vec(
    s_coord: f32,
    t_coord: f32,
    axis: usize,
    box_size: f32,
    sky_min: f32,
    sky_max: f32,
) -> SkyVertex {
    let box_coords = [s_coord * box_size, t_coord * box_size, box_size];
    let mapping = ST_TO_VEC[axis.min(5)];
    let mut xyz = [0.0_f32; 3];

    for (dst, &k) in xyz.iter_mut().zip(mapping.iter()) {
        let idx = usize::try_from(k.unsigned_abs() - 1).unwrap_or(0);
        *dst = if k < 0 {
            -box_coords[idx]
        } else {
            box_coords[idx]
        };
    }

    let tex_u = f32::midpoint(s_coord, 1.0).clamp(sky_min, sky_max);
    let tex_v = 1.0 - f32::midpoint(t_coord, 1.0).clamp(sky_min, sky_max);

    SkyVertex {
        xyz,
        st: [tex_u, tex_v],
    }
}

/// Compute spherical cloud dome texture coordinates for a given `cloud_height`
/// (`R_InitSkyTexCoords` in `tr_sky.c`).
#[must_use]
pub fn calc_cloud_tex_coords(cloud_height: f32) -> CloudTexCoords {
    let mut coords = [[[[0.0_f32; 2]; SKY_SUBDIVISIONS + 1]; SKY_SUBDIVISIONS + 1]; 6];
    let box_size = DEFAULT_CLOUD_ZFAR / 1.75;
    let half_subd = f32::from(u16::try_from(HALF_SKY_SUBDIVISIONS).unwrap_or(4));

    for (axis, face_coords) in coords.iter_mut().enumerate() {
        for (t, row) in face_coords.iter_mut().enumerate() {
            let t_subd = f32::from(u16::try_from(t).unwrap_or(0)) - half_subd;
            let tf = t_subd / half_subd;
            for (s, cell) in row.iter_mut().enumerate() {
                let s_subd = f32::from(u16::try_from(s).unwrap_or(0)) - half_subd;
                let sf = s_subd / half_subd;
                let sky_vec = make_sky_vec(sf, tf, axis, box_size, 0.0, 1.0).xyz;

                let dot =
                    sky_vec[0] * sky_vec[0] + sky_vec[1] * sky_vec[1] + sky_vec[2] * sky_vec[2];
                let disc = sky_vec[2] * sky_vec[2] * RADIUS_WORLD * RADIUS_WORLD
                    + 2.0 * dot * RADIUS_WORLD * cloud_height
                    + dot * cloud_height * cloud_height;
                let p = (1.0 / (2.0 * dot))
                    * (-2.0 * sky_vec[2] * RADIUS_WORLD + 2.0 * disc.max(0.0).sqrt());

                let vx = sky_vec[0] * p;
                let vy = sky_vec[1] * p;
                let vz = sky_vec[2] * p + RADIUS_WORLD;
                let len = (vx * vx + vy * vy + vz * vz).sqrt();

                let (s_rad, t_rad) = if len > 0.0 {
                    (
                        (vx / len).clamp(-1.0, 1.0).acos(),
                        (vy / len).clamp(-1.0, 1.0).acos(),
                    )
                } else {
                    (0.0, 0.0)
                };

                *cell = [s_rad, t_rad];
            }
        }
    }

    coords
}

/// Subdivided cloud-dome mesh generated from skybox face bounds (`FillCloudBox` / `FillCloudySkySide`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkyCloudMesh {
    pub vertices: Vec<SkyVertex>,
    pub indices: Vec<u32>,
}

impl SkyCloudMesh {
    /// Build a subdivided cloud-dome mesh for the given `cloud_height`, `box_size`,
    /// and per-face `[s_min, s_max]` / `[t_min, t_max]` bounds in `[-1.0, 1.0]`.
    #[must_use]
    pub fn build_cloud_mesh(
        cloud_height: f32,
        box_size: f32,
        s_min: [f32; 6],
        s_max: [f32; 6],
        t_min: [f32; 6],
        t_max: [f32; 6],
    ) -> Self {
        let cloud_tex_coords = calc_cloud_tex_coords(cloud_height);
        let half_f = f32::from(u16::try_from(HALF_SKY_SUBDIVISIONS).unwrap_or(4));
        let mut vertices = Vec::new();
        let mut indices = Vec::new();

        for axis in 0..5 {
            let s0 = (s_min[axis] * half_f).floor() / half_f;
            let t0 = (t_min[axis] * half_f).floor() / half_f;
            let s1 = (s_max[axis] * half_f).ceil() / half_f;
            let t1 = (t_max[axis] * half_f).ceil() / half_f;

            if s0 >= s1 || t0 >= t1 {
                continue;
            }

            let s_min_subd =
                f32_to_i32_round(s0 * half_f).clamp(-HALF_SKY_SUBDIVISIONS, HALF_SKY_SUBDIVISIONS);
            let t_min_subd =
                f32_to_i32_round(t0 * half_f).clamp(-HALF_SKY_SUBDIVISIONS, HALF_SKY_SUBDIVISIONS);
            let s_max_subd =
                f32_to_i32_round(s1 * half_f).clamp(-HALF_SKY_SUBDIVISIONS, HALF_SKY_SUBDIVISIONS);
            let t_max_subd =
                f32_to_i32_round(t1 * half_f).clamp(-HALF_SKY_SUBDIVISIONS, HALF_SKY_SUBDIVISIONS);

            if s_min_subd >= s_max_subd || t_min_subd >= t_max_subd {
                continue;
            }

            let vertex_start = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
            let s_width = u32::try_from(s_max_subd - s_min_subd + 1).unwrap_or(0);
            let t_height = u32::try_from(t_max_subd - t_min_subd + 1).unwrap_or(0);

            for t_subd in t_min_subd..=t_max_subd {
                let t_idx = usize::try_from(t_subd + HALF_SKY_SUBDIVISIONS).unwrap_or(0);
                let tf = f32::from(i16::try_from(t_subd).unwrap_or(0)) / half_f;
                for s_subd in s_min_subd..=s_max_subd {
                    let s_idx = usize::try_from(s_subd + HALF_SKY_SUBDIVISIONS).unwrap_or(0);
                    let sf = f32::from(i16::try_from(s_subd).unwrap_or(0)) / half_f;
                    let pos = make_sky_vec(sf, tf, axis, box_size, 0.0, 1.0).xyz;
                    let st = cloud_tex_coords[axis][t_idx][s_idx];
                    vertices.push(SkyVertex { xyz: pos, st });
                }
            }

            for t in 0..t_height.saturating_sub(1) {
                for s in 0..s_width.saturating_sub(1) {
                    let i00 = vertex_start + s + t * s_width;
                    let i01 = vertex_start + s + (t + 1) * s_width;
                    let i10 = vertex_start + s + 1 + t * s_width;
                    let i11 = vertex_start + s + 1 + (t + 1) * s_width;

                    indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
                }
            }
        }

        Self { vertices, indices }
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C ri.ftol(sky_mins * HALF_SKY_SUBDIVISIONS) conversion"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    value.round() as i32
}
