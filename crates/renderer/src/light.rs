//! Lightgrid sampling and dynamic lighting (`code/renderergl1/tr_light.c`).

use std::sync::LazyLock;

use ioq3_qcommon::q_math::{
    dot_product, vector_length, vector_ma, vector_normalize, vector_normalize2, vector_scale,
    vector_subtract,
};

use crate::types::{MAX_DLIGHTS, RDF_NOWORLDMODEL, RF_LIGHTING_ORIGIN, RF_MINLIGHT, RefEntity};

/// Edge-of-radius light contribution (`DLIGHT_AT_RADIUS`).
pub const DLIGHT_AT_RADIUS: f32 = 16.0;

/// Minimum dlight distance clamp (`DLIGHT_MINIMUM_RADIUS`).
pub const DLIGHT_MINIMUM_RADIUS: f32 = 16.0;

/// Default `r_ambientScale` cvar value.
pub const DEFAULT_AMBIENT_SCALE: f32 = 0.6;

/// Default `r_directedScale` cvar value.
pub const DEFAULT_DIRECTED_SCALE: f32 = 1.0;

const FUNCTABLE_SIZE: usize = 1024;
const FUNCTABLE_MASK: usize = FUNCTABLE_SIZE - 1;

static SIN_TABLE: LazyLock<[f32; FUNCTABLE_SIZE]> = LazyLock::new(|| {
    let mut table = [0.0_f32; FUNCTABLE_SIZE];
    let denom = f32::from(u16::try_from(FUNCTABLE_SIZE - 1).unwrap_or(1023));
    for (i, slot) in table.iter_mut().enumerate() {
        let idx = f32::from(u16::try_from(i).unwrap_or(0));
        let radians = (idx * 360.0 / denom).to_radians();
        *slot = radians.sin();
    }
    table
});

/// Decode a Quake III `lat`/`lng` byte pair into a unit normal using `tr.sinTable`.
#[must_use]
pub fn lat_lng_to_normal(lat: u8, lng: u8) -> [f32; 3] {
    let scale = FUNCTABLE_SIZE / 256;
    let lat_idx = usize::from(lat) * scale;
    let lng_idx = usize::from(lng) * scale;
    let quarter = FUNCTABLE_SIZE / 4;
    let sin_table = &*SIN_TABLE;
    [
        sin_table[(lat_idx + quarter) & FUNCTABLE_MASK] * sin_table[lng_idx],
        sin_table[lat_idx] * sin_table[lng_idx],
        sin_table[(lng_idx + quarter) & FUNCTABLE_MASK],
    ]
}

/// Apply ioq3 overbright color shift and normalization (`R_ColorShiftLightingBytes`).
#[must_use]
pub fn color_shift_lighting_bytes(rgb: [u8; 3], shift: u8) -> [u8; 3] {
    let shift_u32 = u32::from(shift);
    let mut r = u32::from(rgb[0]) << shift_u32;
    let mut g = u32::from(rgb[1]) << shift_u32;
    let mut b = u32::from(rgb[2]) << shift_u32;

    if (r | g | b) > 255 {
        let max = r.max(g).max(b);
        r = (r * 255).checked_div(max).unwrap_or(0);
        g = (g * 255).checked_div(max).unwrap_or(0);
        b = (b * 255).checked_div(max).unwrap_or(0);
    }

    [
        u8::try_from(r).unwrap_or(255),
        u8::try_from(g).unwrap_or(255),
        u8::try_from(b).unwrap_or(255),
    ]
}

/// Sampled lighting result for an entity or point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityLight {
    pub ambient_light: [f32; 3],
    pub directed_light: [f32; 3],
    pub light_dir: [f32; 3],
    pub ambient_light_int: [u8; 4],
}

impl Default for EntityLight {
    fn default() -> Self {
        Self {
            ambient_light: [0.0; 3],
            directed_light: [0.0; 3],
            light_dir: [0.0; 3],
            ambient_light_int: [0, 0, 0, 255],
        }
    }
}

/// World `LUMP_LIGHTGRID` volumetric lighting data (`R_LoadLightGrid`, `R_LightForPoint`).
#[derive(Clone, Debug, PartialEq)]
pub struct LightGrid {
    origin: [f32; 3],
    inverse_size: [f32; 3],
    bounds: [usize; 3],
    data: Vec<u8>,
}

impl LightGrid {
    /// Parse an IBSP `LUMP_LIGHTGRID` buffer with world bounds and grid cell size.
    #[must_use]
    pub fn from_lump(
        lump: &[u8],
        world_mins: [f32; 3],
        world_maxs: [f32; 3],
        grid_size: [f32; 3],
    ) -> Option<Self> {
        Self::from_lump_with_overbright(lump, world_mins, world_maxs, grid_size, 0)
    }

    /// Parse an IBSP `LUMP_LIGHTGRID` buffer and apply `R_ColorShiftLightingBytes` with `overbright_shift`.
    #[must_use]
    pub fn from_lump_with_overbright(
        lump: &[u8],
        world_mins: [f32; 3],
        world_maxs: [f32; 3],
        grid_size: [f32; 3],
        overbright_shift: u8,
    ) -> Option<Self> {
        if lump.is_empty() || grid_size.iter().any(|&s| s <= 0.0 || !s.is_finite()) {
            return None;
        }

        let mut inverse_size = [0.0_f32; 3];
        let mut origin = [0.0_f32; 3];
        let mut bounds = [0_usize; 3];

        for i in 0..3 {
            inverse_size[i] = 1.0 / grid_size[i];
            origin[i] = grid_size[i] * (world_mins[i] / grid_size[i]).ceil();
            let max_coord = grid_size[i] * (world_maxs[i] / grid_size[i]).floor();
            let bound_f = (max_coord - origin[i]) / grid_size[i] + 1.0;
            if !bound_f.is_finite() || bound_f < 1.0 {
                return None;
            }
            bounds[i] = f32_to_usize_trunc(bound_f)?;
        }

        let num_grid_points = bounds[0].checked_mul(bounds[1])?.checked_mul(bounds[2])?;
        let expected_len = num_grid_points.checked_mul(8)?;
        if lump.len() != expected_len {
            return None;
        }

        let mut data = lump.to_vec();
        if overbright_shift > 0 {
            for cell in data.as_chunks_mut::<8>().0 {
                let amb = color_shift_lighting_bytes([cell[0], cell[1], cell[2]], overbright_shift);
                let dir = color_shift_lighting_bytes([cell[3], cell[4], cell[5]], overbright_shift);
                cell[0..3].copy_from_slice(&amb);
                cell[3..6].copy_from_slice(&dir);
            }
        }

        Some(Self {
            origin,
            inverse_size,
            bounds,
            data,
        })
    }

    /// Grid origin in world coordinates.
    #[must_use]
    pub const fn origin(&self) -> [f32; 3] {
        self.origin
    }

    /// Grid dimensions `[nx, ny, nz]`.
    #[must_use]
    pub const fn bounds(&self) -> [usize; 3] {
        self.bounds
    }

    /// Sample the lightgrid at `point` using default `r_ambientScale` and `r_directedScale` (`R_LightForPoint`).
    #[must_use]
    pub fn light_for_point(&self, point: [f32; 3]) -> EntityLight {
        self.light_for_point_scaled(point, DEFAULT_AMBIENT_SCALE, DEFAULT_DIRECTED_SCALE)
    }

    /// Sample the lightgrid at `point` with explicit `ambient_scale` and `directed_scale`.
    #[must_use]
    pub fn light_for_point_scaled(
        &self,
        point: [f32; 3],
        ambient_scale: f32,
        directed_scale: f32,
    ) -> EntityLight {
        let mut pos = [0_usize; 3];
        let mut frac = [0.0_f32; 3];

        for i in 0..3 {
            let v = (point[i] - self.origin[i]) * self.inverse_size[i];
            let floored = v.floor();
            frac[i] = v - floored;
            pos[i] = if floored <= 0.0 {
                0
            } else {
                let max_idx = self.bounds[i].saturating_sub(1);
                f32_to_usize_trunc(floored).map_or(max_idx, |idx| idx.min(max_idx))
            };
        }

        let grid_step = [
            8_usize,
            8 * self.bounds[0],
            8 * self.bounds[0] * self.bounds[1],
        ];
        let base_offset = pos[0] * grid_step[0] + pos[1] * grid_step[1] + pos[2] * grid_step[2];

        let mut ambient_light = [0.0_f32; 3];
        let mut directed_light = [0.0_f32; 3];
        let mut direction = [0.0_f32; 3];
        let mut total_factor = 0.0_f32;

        for corner in 0..8_usize {
            let mut factor = 1.0_f32;
            let mut offset = base_offset;
            let mut valid = true;

            for (axis, (&step, &bound)) in grid_step.iter().zip(self.bounds.iter()).enumerate() {
                if (corner & (1 << axis)) != 0 {
                    if pos[axis] + 1 >= bound {
                        valid = false;
                        break;
                    }
                    factor *= frac[axis];
                    offset += step;
                } else {
                    factor *= 1.0 - frac[axis];
                }
            }

            if !valid {
                continue;
            }

            let Some(sample) = self.data.get(offset..offset + 8) else {
                continue;
            };

            if u16::from(sample[0]) + u16::from(sample[1]) + u16::from(sample[2]) == 0 {
                continue;
            }

            total_factor += factor;
            for c in 0..3 {
                ambient_light[c] += factor * f32::from(sample[c]);
                directed_light[c] += factor * f32::from(sample[3 + c]);
            }

            let normal = lat_lng_to_normal(sample[7], sample[6]);
            direction = vector_ma(&direction, factor, &normal);
        }

        if total_factor > 0.0 && total_factor < 0.99 {
            let inv = 1.0 / total_factor;
            ambient_light = vector_scale(&ambient_light, inv);
            directed_light = vector_scale(&directed_light, inv);
        }

        ambient_light = vector_scale(&ambient_light, ambient_scale);
        directed_light = vector_scale(&directed_light, directed_scale);
        let (_, light_dir) = vector_normalize2(&direction);

        EntityLight {
            ambient_light,
            directed_light,
            light_dir,
            ambient_light_int: [0, 0, 0, 255],
        }
    }
}

/// Dynamic light source (`dlight_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DLight {
    pub origin: [f32; 3],
    pub color: [f32; 3],
    pub radius: f32,
    pub transformed: [f32; 3],
}

/// Transform dynamic light origins into an orientation's local space (`R_TransformDlights`).
pub fn transform_dlights(dlights: &mut [DLight], origin: [f32; 3], axis: &[[f32; 3]; 3]) {
    for dl in dlights {
        let temp = vector_subtract(&dl.origin, &origin);
        dl.transformed[0] = dot_product(&temp, &axis[0]);
        dl.transformed[1] = dot_product(&temp, &axis[1]);
        dl.transformed[2] = dot_product(&temp, &axis[2]);
    }
}

/// Compute the 32-bit bitmask of dynamic lights whose spheres intersect `bounds` (`R_DlightBmodel`).
#[must_use]
pub fn dlight_surface_mask(dlights: &[DLight], bounds: &[[f32; 3]; 2]) -> u32 {
    let mut mask = 0_u32;
    for (i, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
        let outside = (0..3).any(|j| {
            dl.transformed[j] - bounds[1][j] > dl.radius
                || bounds[0][j] - dl.transformed[j] > dl.radius
        });
        if !outside {
            mask |= 1_u32 << i;
        }
    }
    mask
}

/// Global lighting parameters used by `setup_entity_lighting`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightingParams {
    pub identity_light: f32,
    pub identity_light_byte: u8,
    pub sun_direction: [f32; 3],
    pub ambient_scale: f32,
    pub directed_scale: f32,
    /// In ioq3 `tr_light.c`, line 328 unconditionally adds `identity_light * 32` (`if (1 /* RF_MINLIGHT */)`).
    pub always_minlight: bool,
}

impl Default for LightingParams {
    fn default() -> Self {
        Self {
            identity_light: 1.0,
            identity_light_byte: 255,
            sun_direction: [0.0, 0.0, 1.0],
            ambient_scale: DEFAULT_AMBIENT_SCALE,
            directed_scale: DEFAULT_DIRECTED_SCALE,
            always_minlight: true,
        }
    }
}

/// Compute entity ambient/directed lighting and local light direction (`R_SetupEntityLighting`).
#[must_use]
pub fn setup_entity_lighting(
    entity: &RefEntity,
    rdflags: i32,
    light_grid: Option<&LightGrid>,
    dlights: &[DLight],
    params: &LightingParams,
) -> EntityLight {
    let light_origin = if (entity.renderfx & RF_LIGHTING_ORIGIN) != 0 {
        entity.lighting_origin
    } else {
        entity.origin
    };

    let mut light = if (rdflags & RDF_NOWORLDMODEL) == 0 {
        if let Some(grid) = light_grid {
            grid.light_for_point_scaled(light_origin, params.ambient_scale, params.directed_scale)
        } else {
            default_world_light(params)
        }
    } else {
        default_world_light(params)
    };

    if params.always_minlight || (entity.renderfx & RF_MINLIGHT) != 0 {
        let add = params.identity_light * 32.0;
        for c in &mut light.ambient_light {
            *c += add;
        }
    }

    let directed_len = vector_length(&light.directed_light);
    let mut light_dir_acc = vector_scale(&light.light_dir, directed_len);

    for dl in dlights {
        let mut dir = vector_subtract(&dl.origin, &light_origin);
        let mut d = vector_normalize(&mut dir);

        let power = DLIGHT_AT_RADIUS * (dl.radius * dl.radius);
        if d < DLIGHT_MINIMUM_RADIUS {
            d = DLIGHT_MINIMUM_RADIUS;
        }
        d = power / (d * d);

        light.directed_light = vector_ma(&light.directed_light, d, &dl.color);
        light_dir_acc = vector_ma(&light_dir_acc, d, &dir);
    }

    let max_ambient = f32::from(params.identity_light_byte);
    for c in &mut light.ambient_light {
        if *c > max_ambient {
            *c = max_ambient;
        }
    }

    light.ambient_light_int = [
        float_to_u8_clamped(light.ambient_light[0]),
        float_to_u8_clamped(light.ambient_light[1]),
        float_to_u8_clamped(light.ambient_light[2]),
        0xff,
    ];

    let _ = vector_normalize(&mut light_dir_acc);
    light.light_dir = [
        dot_product(&light_dir_acc, &entity.axis[0]),
        dot_product(&light_dir_acc, &entity.axis[1]),
        dot_product(&light_dir_acc, &entity.axis[2]),
    ];

    light
}

fn default_world_light(params: &LightingParams) -> EntityLight {
    let base = params.identity_light * 150.0;
    EntityLight {
        ambient_light: [base; 3],
        directed_light: [base; 3],
        light_dir: params.sun_direction,
        ambient_light_int: [0, 0, 0, 255],
    }
}

fn float_to_u8_clamped(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    let rounded = value.round();
    for candidate in 0..=255_u8 {
        if f32::from(candidate) >= rounded {
            return candidate;
        }
    }
    255
}

fn f32_to_usize_trunc(value: f32) -> Option<usize> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let bits = value.to_bits();
    let exp_bits = (bits >> 23) & 0xff;
    let mantissa = bits & 0x7f_ffff;
    let exp = i32::try_from(exp_bits).ok()? - 127;
    if exp < 0 {
        return Some(0);
    }
    let exp_u32 = u32::try_from(exp).ok()?;
    if exp_u32 >= usize::BITS {
        return None;
    }
    let sig = mantissa | 0x80_0000;
    let shifted = if exp_u32 >= 23 {
        usize::try_from(sig).ok()?.checked_shl(exp_u32 - 23)?
    } else {
        usize::try_from(sig >> (23 - exp_u32)).ok()?
    };
    Some(shifted)
}
