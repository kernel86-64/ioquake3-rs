//! Per-stage wave, `tcMod`, `rgbGen`, `alphaGen`, and deform evaluators (`tr_shade_calc.c`).

use ioq3_qcommon::q_math::{
    cross_product, dot_product, q_rsqrt, vector_length, vector_normalize, vector_subtract,
};

use crate::noise::NoiseTable;
use crate::shader::{GenFunc, TcModInfo, WaveForm};

pub const FUNCTABLE_SIZE: usize = 1024;
pub const FUNCTABLE_MASK: usize = FUNCTABLE_SIZE - 1;

/// Default dynamic light origin used by `RB_CalcSpecularAlpha`.
pub const DEFAULT_SPECULAR_LIGHT_ORIGIN: [f32; 3] = [-960.0, 1980.0, 96.0];

/// Precomputed 1024-entry periodic waveform lookup tables (`R_Init` in `tr_init.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct WaveTables {
    pub sin: [f32; FUNCTABLE_SIZE],
    pub square: [f32; FUNCTABLE_SIZE],
    pub triangle: [f32; FUNCTABLE_SIZE],
    pub sawtooth: [f32; FUNCTABLE_SIZE],
    pub inverse_sawtooth: [f32; FUNCTABLE_SIZE],
}

impl Default for WaveTables {
    fn default() -> Self {
        Self::new()
    }
}

impl WaveTables {
    /// Build the 1024-entry waveform tables matching `R_Init` in `tr_init.c`.
    #[must_use]
    pub fn new() -> Self {
        let mut sin = [0.0_f32; FUNCTABLE_SIZE];
        let mut square = [0.0_f32; FUNCTABLE_SIZE];
        let mut triangle = [0.0_f32; FUNCTABLE_SIZE];
        let mut sawtooth = [0.0_f32; FUNCTABLE_SIZE];
        let mut inverse_sawtooth = [0.0_f32; FUNCTABLE_SIZE];

        let quarter = FUNCTABLE_SIZE / 4;
        let half = FUNCTABLE_SIZE / 2;
        let table_size_f32 = f32_from_usize(FUNCTABLE_SIZE);
        let max_idx_f32 = f32_from_usize(FUNCTABLE_SIZE - 1);
        let quarter_f32 = f32_from_usize(quarter);

        for i in 0..FUNCTABLE_SIZE {
            let i_f32 = f32_from_usize(i);
            let deg = i_f32 * 360.0 / max_idx_f32;
            sin[i] = f64_to_f32(f64::from(deg).to_radians().sin());
            square[i] = if i < half { 1.0 } else { -1.0 };
            sawtooth[i] = i_f32 / table_size_f32;
            inverse_sawtooth[i] = 1.0 - sawtooth[i];

            if i < half {
                if i < quarter {
                    triangle[i] = i_f32 / quarter_f32;
                } else {
                    triangle[i] = 1.0 - triangle[i - quarter];
                }
            } else {
                triangle[i] = -triangle[i - half];
            }
        }

        Self {
            sin,
            square,
            triangle,
            sawtooth,
            inverse_sawtooth,
        }
    }

    fn table_for(&self, func: GenFunc) -> Option<&[f32; FUNCTABLE_SIZE]> {
        match func {
            GenFunc::Sin => Some(&self.sin),
            GenFunc::Triangle => Some(&self.triangle),
            GenFunc::Square => Some(&self.square),
            GenFunc::Sawtooth => Some(&self.sawtooth),
            GenFunc::InverseSawtooth => Some(&self.inverse_sawtooth),
            GenFunc::None | GenFunc::Noise => None,
        }
    }
}

fn wave_index(phase: f64, frequency: f64, shader_time: f64) -> usize {
    let raw = f64_to_i64((phase + shader_time * frequency) * 1024.0);
    let masked = raw & 1023;
    usize::try_from(masked).unwrap_or(0)
}

fn wave_value(
    table: &[f32; FUNCTABLE_SIZE],
    base: f32,
    amplitude: f32,
    phase: f64,
    frequency: f64,
    shader_time: f64,
) -> f32 {
    let idx = wave_index(phase, frequency, shader_time);
    base + table[idx] * amplitude
}

/// Evaluate a [`WaveForm`] at `shader_time` (`EvalWaveForm`).
#[must_use]
pub fn eval_wave_form(tables: &WaveTables, wf: &WaveForm, shader_time: f64) -> f32 {
    let Some(table) = tables.table_for(wf.func) else {
        return wf.base;
    };
    wave_value(
        table,
        wf.base,
        wf.amplitude,
        f64::from(wf.phase),
        f64::from(wf.frequency),
        shader_time,
    )
}

/// Evaluate a [`WaveForm`] at `shader_time` and clamp to `[0.0, 1.0]` (`EvalWaveFormClamped`).
#[must_use]
pub fn eval_wave_form_clamped(tables: &WaveTables, wf: &WaveForm, shader_time: f64) -> f32 {
    eval_wave_form(tables, wf, shader_time).clamp(0.0, 1.0)
}

/// Evaluate a [`WaveForm`] at `shader_time`, sampling `noise` when `wf.func == GenFunc::Noise`.
#[must_use]
pub fn eval_wave_form_with_noise(
    tables: &WaveTables,
    noise: &NoiseTable,
    wf: &WaveForm,
    shader_time: f64,
) -> f32 {
    if wf.func == GenFunc::Noise {
        let t = (shader_time + f64::from(wf.phase)) * f64::from(wf.frequency);
        wf.base + noise.noise_get_4f(0.0, 0.0, 0.0, t) * wf.amplitude
    } else {
        eval_wave_form(tables, wf, shader_time)
    }
}

/// Apply all `tcMod` transforms in order to `st` (`RB_Calc*TexCoords`).
pub fn calc_tex_mods(
    tables: &WaveTables,
    tex_mods: &[TcModInfo],
    xyz: &[[f32; 3]],
    st: &mut [[f32; 2]],
    shader_time: f64,
    entity_tex_coord: [f32; 2],
) {
    for tc_mod in tex_mods {
        match *tc_mod {
            TcModInfo::Turb(wf) => {
                let now = f64::from(wf.phase) + shader_time * f64::from(wf.frequency);
                for (pos, uv) in xyz.iter().zip(st.iter_mut()) {
                    let s_phase = f64::from(pos[0] + pos[2]) * (1.0 / 128.0) * 0.125 + now;
                    let t_phase = f64::from(pos[1]) * (1.0 / 128.0) * 0.125 + now;
                    let idx_s = usize::try_from(f64_to_i64(s_phase * 1024.0) & 1023).unwrap_or(0);
                    let idx_t = usize::try_from(f64_to_i64(t_phase * 1024.0) & 1023).unwrap_or(0);
                    uv[0] += tables.sin[idx_s] * wf.amplitude;
                    uv[1] += tables.sin[idx_t] * wf.amplitude;
                }
            }
            TcModInfo::Scale(scale) => {
                for uv in st.iter_mut() {
                    uv[0] *= scale[0];
                    uv[1] *= scale[1];
                }
            }
            TcModInfo::Scroll(scroll) => {
                apply_scroll(scroll, shader_time, st);
            }
            TcModInfo::EntityTranslate => {
                apply_scroll(entity_tex_coord, shader_time, st);
            }
            TcModInfo::Stretch(wf) => {
                let p = 1.0 / eval_wave_form(tables, &wf, shader_time);
                let translate = 0.5 - 0.5 * p;
                apply_transform([[p, 0.0], [0.0, p]], [translate, translate], st);
            }
            TcModInfo::Transform { matrix, translate } => {
                apply_transform(matrix, translate, st);
            }
            TcModInfo::Rotate(degs_per_second) => {
                let degs = -f64::from(degs_per_second) * shader_time;
                let index = f64_to_i64(degs * (1024.0 / 360.0));
                let sin_idx = usize::try_from(index & 1023).unwrap_or(0);
                let cos_idx = usize::try_from((index + 256) & 1023).unwrap_or(0);
                let sin_val = tables.sin[sin_idx];
                let cos_val = tables.sin[cos_idx];
                let matrix = [[cos_val, sin_val], [-sin_val, cos_val]];
                let translate = [
                    0.5 - 0.5 * cos_val + 0.5 * sin_val,
                    0.5 - 0.5 * sin_val - 0.5 * cos_val,
                ];
                apply_transform(matrix, translate, st);
            }
        }
    }
}

fn apply_scroll(scroll: [f32; 2], shader_time: f64, st: &mut [[f32; 2]]) {
    let mut adj_s = f64::from(scroll[0]) * shader_time;
    let mut adj_t = f64::from(scroll[1]) * shader_time;
    adj_s -= adj_s.floor();
    adj_t -= adj_t.floor();
    let ds = f64_to_f32(adj_s);
    let dt = f64_to_f32(adj_t);
    for uv in st.iter_mut() {
        uv[0] += ds;
        uv[1] += dt;
    }
}

fn apply_transform(matrix: [[f32; 2]; 2], translate: [f32; 2], st: &mut [[f32; 2]]) {
    for uv in st.iter_mut() {
        let s = uv[0];
        let t = uv[1];
        uv[0] = s * matrix[0][0] + t * matrix[1][0] + translate[0];
        uv[1] = s * matrix[0][1] + t * matrix[1][1] + translate[1];
    }
}

/// Compute spherical environment-mapped texture coordinates (`RB_CalcEnvironmentTexCoords`).
pub fn calc_environment_tex_coords(
    view_origin: [f32; 3],
    xyz: &[[f32; 3]],
    normals: &[[f32; 3]],
    st: &mut [[f32; 2]],
) {
    for ((v, normal), uv) in xyz.iter().zip(normals.iter()).zip(st.iter_mut()) {
        let mut viewer = vector_subtract(&view_origin, v);
        let len_sq = dot_product(&viewer, &viewer);
        let inv_len = if len_sq > 0.0 { q_rsqrt(len_sq) } else { 0.0 };
        viewer[0] *= inv_len;
        viewer[1] *= inv_len;
        viewer[2] *= inv_len;

        let d = dot_product(normal, &viewer);
        let reflected = [
            normal[0] * 2.0 * d - viewer[0],
            normal[1] * 2.0 * d - viewer[1],
            normal[2] * 2.0 * d - viewer[2],
        ];
        uv[0] = 0.5 + reflected[1] * 0.5;
        uv[1] = 0.5 - reflected[2] * 0.5;
    }
}

/// Compute vertex diffuse lighting (`RB_CalcDiffuseColor`).
pub fn calc_diffuse_color(
    ambient_light: [f32; 3],
    directed_light: [f32; 3],
    light_dir: [f32; 3],
    normals: &[[f32; 3]],
    colors: &mut [[u8; 4]],
) {
    let ambient_bytes = [
        f32_to_u8_clamped(ambient_light[0]),
        f32_to_u8_clamped(ambient_light[1]),
        f32_to_u8_clamped(ambient_light[2]),
        255,
    ];

    for (normal, color) in normals.iter().zip(colors.iter_mut()) {
        let incoming = dot_product(normal, &light_dir);
        if incoming <= 0.0 {
            *color = ambient_bytes;
            continue;
        }
        color[0] = f32_to_u8_clamped(ambient_light[0] + incoming * directed_light[0]);
        color[1] = f32_to_u8_clamped(ambient_light[1] + incoming * directed_light[1]);
        color[2] = f32_to_u8_clamped(ambient_light[2] + incoming * directed_light[2]);
        color[3] = 255;
    }
}

/// Compute specular highlight into the alpha channel (`RB_CalcSpecularAlpha`).
pub fn calc_specular_alpha(
    view_origin: [f32; 3],
    light_origin: [f32; 3],
    xyz: &[[f32; 3]],
    normals: &[[f32; 3]],
    colors: &mut [[u8; 4]],
) {
    for ((v, normal), color) in xyz.iter().zip(normals.iter()).zip(colors.iter_mut()) {
        let mut light_dir = vector_subtract(&light_origin, v);
        let ld_sq = dot_product(&light_dir, &light_dir);
        let ld_inv = if ld_sq > 0.0 { q_rsqrt(ld_sq) } else { 0.0 };
        light_dir[0] *= ld_inv;
        light_dir[1] *= ld_inv;
        light_dir[2] *= ld_inv;

        let d = dot_product(normal, &light_dir);
        let reflected = [
            normal[0] * 2.0 * d - light_dir[0],
            normal[1] * 2.0 * d - light_dir[1],
            normal[2] * 2.0 * d - light_dir[2],
        ];

        let viewer = vector_subtract(&view_origin, v);
        let vw_sq = dot_product(&viewer, &viewer);
        let ilength = if vw_sq > 0.0 { q_rsqrt(vw_sq) } else { 0.0 };
        let l = dot_product(&reflected, &viewer) * ilength;

        color[3] = if l < 0.0 {
            0
        } else {
            let l2 = l * l;
            let l4 = l2 * l2;
            f32_to_u8_clamped(l4 * 255.0)
        };
    }
}

/// Compute uniform vertex RGBA from a waveform (`RB_CalcWaveColor`).
pub fn calc_wave_color(
    tables: &WaveTables,
    noise: &NoiseTable,
    wf: &WaveForm,
    shader_time: f64,
    identity_light: f32,
    colors: &mut [[u8; 4]],
) {
    let glow = if wf.func == GenFunc::Noise {
        let t = (shader_time + f64::from(wf.phase)) * f64::from(wf.frequency);
        wf.base + noise.noise_get_4f(0.0, 0.0, 0.0, t) * wf.amplitude
    } else {
        eval_wave_form(tables, wf, shader_time) * identity_light
    };
    let clamped = glow.clamp(0.0, 1.0);
    let v = f32_to_u8_clamped((255.0 * clamped).round());
    let rgba = [v, v, v, 255];
    for color in colors.iter_mut() {
        *color = rgba;
    }
}

/// Compute vertex alpha from a clamped waveform (`RB_CalcWaveAlpha`).
pub fn calc_wave_alpha(
    tables: &WaveTables,
    wf: &WaveForm,
    shader_time: f64,
    colors: &mut [[u8; 4]],
) {
    let glow = eval_wave_form_clamped(tables, wf, shader_time);
    let v = f32_to_u8_clamped(255.0 * glow);
    for color in colors.iter_mut() {
        color[3] = v;
    }
}

/// Modulate vertex RGB channels by `1.0 - fog_factor` (`RB_CalcModulateColorsByFog`).
pub fn calc_modulate_colors_by_fog(fog_factors: &[f32], colors: &mut [[u8; 4]]) {
    for (&fog, color) in fog_factors.iter().zip(colors.iter_mut()) {
        let f = 1.0 - fog;
        color[0] = f32_to_u8_clamped(f32::from(color[0]) * f);
        color[1] = f32_to_u8_clamped(f32::from(color[1]) * f);
        color[2] = f32_to_u8_clamped(f32::from(color[2]) * f);
    }
}

/// Modulate vertex alpha channel by `1.0 - fog_factor` (`RB_CalcModulateAlphasByFog`).
pub fn calc_modulate_alphas_by_fog(fog_factors: &[f32], colors: &mut [[u8; 4]]) {
    for (&fog, color) in fog_factors.iter().zip(colors.iter_mut()) {
        let f = 1.0 - fog;
        color[3] = f32_to_u8_clamped(f32::from(color[3]) * f);
    }
}

/// Modulate all vertex RGBA channels by `1.0 - fog_factor` (`RB_CalcModulateRGBAsByFog`).
pub fn calc_modulate_rgbas_by_fog(fog_factors: &[f32], colors: &mut [[u8; 4]]) {
    for (&fog, color) in fog_factors.iter().zip(colors.iter_mut()) {
        let f = 1.0 - fog;
        color[0] = f32_to_u8_clamped(f32::from(color[0]) * f);
        color[1] = f32_to_u8_clamped(f32::from(color[1]) * f);
        color[2] = f32_to_u8_clamped(f32::from(color[2]) * f);
        color[3] = f32_to_u8_clamped(f32::from(color[3]) * f);
    }
}

/// Displace vertices along their normals by a wave function (`RB_CalcDeformVertexes`).
pub fn deform_wave(
    tables: &WaveTables,
    spread: f32,
    wf: &WaveForm,
    shader_time: f64,
    xyz: &mut [[f32; 3]],
    normals: &[[f32; 3]],
) {
    if wf.frequency == 0.0 {
        let scale = eval_wave_form(tables, wf, shader_time);
        for (pos, normal) in xyz.iter_mut().zip(normals.iter()) {
            pos[0] += normal[0] * scale;
            pos[1] += normal[1] * scale;
            pos[2] += normal[2] * scale;
        }
        return;
    }

    let Some(table) = tables.table_for(wf.func) else {
        return;
    };
    for (pos, normal) in xyz.iter_mut().zip(normals.iter()) {
        let off = (pos[0] + pos[1] + pos[2]) * spread;
        let scale = wave_value(
            table,
            wf.base,
            wf.amplitude,
            f64::from(wf.phase + off),
            f64::from(wf.frequency),
            shader_time,
        );
        pos[0] += normal[0] * scale;
        pos[1] += normal[1] * scale;
        pos[2] += normal[2] * scale;
    }
}

/// Perturb vertex normals using 4D noise (`RB_CalcDeformNormals`).
pub fn deform_normals(
    noise: &NoiseTable,
    amplitude: f32,
    frequency: f32,
    shader_time: f64,
    xyz: &[[f32; 3]],
    normals: &mut [[f32; 3]],
) {
    let t = shader_time * f64::from(frequency);
    let s = 0.98_f32;
    for (pos, normal) in xyz.iter().zip(normals.iter_mut()) {
        normal[0] += amplitude * noise.noise_get_4f(pos[0] * s, pos[1] * s, pos[2] * s, t);
        normal[1] += amplitude * noise.noise_get_4f(100.0 + pos[0] * s, pos[1] * s, pos[2] * s, t);
        normal[2] += amplitude * noise.noise_get_4f(200.0 + pos[0] * s, pos[1] * s, pos[2] * s, t);
        let _ = vector_normalize(normal);
    }
}

/// Bulge vertices along their normals using U coordinate and time (`RB_CalcBulgeVertexes`).
#[expect(
    clippy::too_many_arguments,
    reason = "explicit vertex attribute slices and bulge parameters"
)]
pub fn deform_bulge(
    tables: &WaveTables,
    width: f32,
    height: f32,
    speed: f32,
    refdef_time_ms: i32,
    xyz: &mut [[f32; 3]],
    normals: &[[f32; 3]],
    st: &[[f32; 2]],
) {
    let now = f64::from(refdef_time_ms) * 0.001 * f64::from(speed);
    let scale_factor = f64::from(f32_from_usize(FUNCTABLE_SIZE)) / (std::f64::consts::PI * 2.0);

    for ((pos, normal), uv) in xyz.iter_mut().zip(normals.iter()).zip(st.iter()) {
        let off = f64_to_i64(scale_factor * (f64::from(uv[0] * width) + now));
        let idx = usize::try_from(off & 1023).unwrap_or(0);
        let scale = tables.sin[idx] * height;
        pos[0] += normal[0] * scale;
        pos[1] += normal[1] * scale;
        pos[2] += normal[2] * scale;
    }
}

/// Translate all vertices along `move_vector` scaled by a waveform (`RB_CalcMoveVertexes`).
pub fn deform_move(
    tables: &WaveTables,
    move_vector: [f32; 3],
    wf: &WaveForm,
    shader_time: f64,
    xyz: &mut [[f32; 3]],
) {
    let scale = eval_wave_form(tables, wf, shader_time);
    let offset = [
        move_vector[0] * scale,
        move_vector[1] * scale,
        move_vector[2] * scale,
    ];
    for pos in xyz.iter_mut() {
        pos[0] += offset[0];
        pos[1] += offset[1];
        pos[2] += offset[2];
    }
}

/// Mirror mode for [`deform_autosprite`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MirrorMode {
    #[default]
    Normal,
    Mirrored,
}

/// Axis normalization state for [`deform_autosprite`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AxisNormalization {
    #[default]
    Normalized,
    NonNormalized,
}

/// View/entity orientation inputs for [`deform_autosprite`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutospriteView {
    pub view_axis: [[f32; 3]; 3],
    pub entity_axis: Option<[[f32; 3]; 3]>,
    pub axis_normalization: AxisNormalization,
    pub mirror: MirrorMode,
}

fn global_vector_to_local(v: [f32; 3], axis: [[f32; 3]; 3]) -> [f32; 3] {
    [
        dot_product(&v, &axis[0]),
        dot_product(&v, &axis[1]),
        dot_product(&v, &axis[2]),
    ]
}

/// Rebuild independent quads as camera-facing sprites (`AutospriteDeform`).
pub fn deform_autosprite(
    view: &AutospriteView,
    xyz: &mut [[f32; 3]],
    normals: &mut [[f32; 3]],
    st: &mut [[f32; 2]],
    colors: &mut [[u8; 4]],
) {
    let (left_dir, up_dir) = if let Some(ent_axis) = view.entity_axis {
        (
            global_vector_to_local(view.view_axis[1], ent_axis),
            global_vector_to_local(view.view_axis[2], ent_axis),
        )
    } else {
        (view.view_axis[1], view.view_axis[2])
    };

    let face_normal = [
        -view.view_axis[0][0],
        -view.view_axis[0][1],
        -view.view_axis[0][2],
    ];

    let quad_count = xyz.len() / 4;
    for q in 0..quad_count {
        let base = q * 4;
        let mid = [
            0.25 * (xyz[base][0] + xyz[base + 1][0] + xyz[base + 2][0] + xyz[base + 3][0]),
            0.25 * (xyz[base][1] + xyz[base + 1][1] + xyz[base + 2][1] + xyz[base + 3][1]),
            0.25 * (xyz[base][2] + xyz[base + 1][2] + xyz[base + 2][2] + xyz[base + 3][2]),
        ];
        let delta = vector_subtract(&xyz[base], &mid);
        let radius = vector_length(&delta) * 0.707;

        let mut left = [
            left_dir[0] * radius,
            left_dir[1] * radius,
            left_dir[2] * radius,
        ];
        let mut up = [up_dir[0] * radius, up_dir[1] * radius, up_dir[2] * radius];

        if view.mirror == MirrorMode::Mirrored {
            left = [-left[0], -left[1], -left[2]];
        }

        if view.axis_normalization == AxisNormalization::NonNormalized
            && let Some(ent_axis) = view.entity_axis
        {
            let axis_len = vector_length(&ent_axis[0]);
            let inv = if axis_len == 0.0 { 0.0 } else { 1.0 / axis_len };
            left = [left[0] * inv, left[1] * inv, left[2] * inv];
            up = [up[0] * inv, up[1] * inv, up[2] * inv];
        }

        xyz[base] = [
            mid[0] + left[0] + up[0],
            mid[1] + left[1] + up[1],
            mid[2] + left[2] + up[2],
        ];
        xyz[base + 1] = [
            mid[0] - left[0] + up[0],
            mid[1] - left[1] + up[1],
            mid[2] - left[2] + up[2],
        ];
        xyz[base + 2] = [
            mid[0] - left[0] - up[0],
            mid[1] - left[1] - up[1],
            mid[2] - left[2] - up[2],
        ];
        xyz[base + 3] = [
            mid[0] + left[0] - up[0],
            mid[1] + left[1] - up[1],
            mid[2] + left[2] - up[2],
        ];

        if base + 3 < normals.len() {
            normals[base] = face_normal;
            normals[base + 1] = face_normal;
            normals[base + 2] = face_normal;
            normals[base + 3] = face_normal;
        }
        if base + 3 < st.len() {
            st[base] = [0.0, 0.0];
            st[base + 1] = [1.0, 0.0];
            st[base + 2] = [1.0, 1.0];
            st[base + 3] = [0.0, 1.0];
        }
        if base + 3 < colors.len() {
            let c = colors[base];
            colors[base + 1] = c;
            colors[base + 2] = c;
            colors[base + 3] = c;
        }
    }
}

const EDGE_VERTS: [[usize; 2]; 6] = [[0, 1], [0, 2], [0, 3], [1, 2], [1, 3], [2, 3]];

/// Pivot rectangular quads along their major axis toward the camera (`Autosprite2Deform`).
pub fn deform_autosprite2(
    view_forward: [f32; 3],
    entity_axis: Option<[[f32; 3]; 3]>,
    xyz: &mut [[f32; 3]],
    indexes: &[u32],
) {
    let forward = if let Some(ent_axis) = entity_axis {
        global_vector_to_local(view_forward, ent_axis)
    } else {
        view_forward
    };

    let quad_count = xyz.len() / 4;
    for q in 0..quad_count {
        let base = q * 4;
        let idx_base = q * 6;
        if idx_base + 5 >= indexes.len() {
            break;
        }

        let mut lengths = [999_999.0_f32; 2];
        let mut nums = [0_usize; 2];

        for (j, &[e0, e1]) in EDGE_VERTS.iter().enumerate() {
            let diff = vector_subtract(&xyz[base + e0], &xyz[base + e1]);
            let l = dot_product(&diff, &diff);
            if l < lengths[0] {
                nums[1] = nums[0];
                lengths[1] = lengths[0];
                nums[0] = j;
                lengths[0] = l;
            } else if l < lengths[1] {
                nums[1] = j;
                lengths[1] = l;
            }
        }

        let mut mid = [[0.0_f32; 3]; 2];
        for j in 0..2 {
            let v1 = xyz[base + EDGE_VERTS[nums[j]][0]];
            let v2 = xyz[base + EDGE_VERTS[nums[j]][1]];
            mid[j] = [
                f32::midpoint(v1[0], v2[0]),
                f32::midpoint(v1[1], v2[1]),
                f32::midpoint(v1[2], v2[2]),
            ];
        }

        let major = vector_subtract(&mid[1], &mid[0]);
        let mut minor = cross_product(&major, &forward);
        let _ = vector_normalize(&mut minor);

        for j in 0..2 {
            let e0 = EDGE_VERTS[nums[j]][0];
            let e1 = EDGE_VERTS[nums[j]][1];
            let half_len = 0.5 * lengths[j].sqrt();

            let target0 = u32::try_from(base + e0).unwrap_or(u32::MAX);
            let target1 = u32::try_from(base + e1).unwrap_or(u32::MAX);
            let mut found_edge = false;
            for k in 0..5 {
                if indexes[idx_base + k] == target0 && indexes[idx_base + k + 1] == target1 {
                    found_edge = true;
                    break;
                }
            }

            let sign = if found_edge { -1.0 } else { 1.0 };
            xyz[base + e0] = [
                mid[j][0] + sign * half_len * minor[0],
                mid[j][1] + sign * half_len * minor[1],
                mid[j][2] + sign * half_len * minor[2],
            ];
            xyz[base + e1] = [
                mid[j][0] - sign * half_len * minor[0],
                mid[j][1] - sign * half_len * minor[1],
                mid[j][2] - sign * half_len * minor[2],
            ];
        }
    }
}

fn f32_from_usize(v: usize) -> f32 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "table indices and sizes are <= 1024, exact in f32"
    )]
    {
        v as f32
    }
}

fn f64_to_f32(v: f64) -> f32 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "matches C narrowing from double math functions to float"
    )]
    {
        v as f32
    }
}

fn f64_to_i64(v: f64) -> i64 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "matches C (int64_t) truncation for wave table indexing"
    )]
    {
        v as i64
    }
}

fn f32_to_u8_clamped(v: f32) -> u8 {
    let clamped = v.clamp(0.0, 255.0);
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is clamped to [0.0, 255.0] before truncation to u8"
    )]
    {
        clamped as u8
    }
}
