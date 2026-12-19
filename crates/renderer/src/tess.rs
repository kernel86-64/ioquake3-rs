//! Surface tessellator and per-stage shader evaluation (`tr_shade.c`, `tr_surface.c`).

use ioq3_qcommon::q_math::{
    cross_product, dot_product, make_normal_vectors, perpendicular_vector,
    rotate_point_around_vector, vector_add, vector_length, vector_ma, vector_normalize,
    vector_scale, vector_subtract,
};

use crate::curve::{self, DrawVert, SurfaceGridMesh};
use crate::light::{DLight, EntityLight};
use crate::model::{self, Md3Surface};
use crate::noise::NoiseTable;
use crate::shade_calc::{
    self, AutospriteView, AxisNormalization, DEFAULT_SPECULAR_LIGHT_ORIGIN, MirrorMode, WaveTables,
};
use crate::shader::{AlphaGen, DeformStage, RgbGen, ShaderStage, TcGen};
use crate::types::PolyVert;

/// Default rail ring spacing in world units (`r_railSegmentLength` default).
pub const DEFAULT_RAIL_SEGMENT_LENGTH: f32 = 32.0;

/// Half-width of each lightning bolt ribbon (`RB_SurfaceLightningBolt`).
pub const LIGHTNING_BOLT_WIDTH: f32 = 8.0;

/// Default portal fade range used by `alphaGen portal` when no explicit range is provided.
pub const DEFAULT_PORTAL_RANGE: f32 = 256.0;

/// Whether the camera origin lies inside or outside a fog volume (`RB_CalcFogTexCoords`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FogEyePosition {
    #[default]
    Inside,
    Outside,
}

/// Whether dynamic light projection includes or culls back-facing vertices (`r_dlightBacks`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DlightBackfaceMode {
    /// Matches Quake III's default `r_dlightBacks = 1`.
    #[default]
    Include,
    /// Matches `r_dlightBacks = 0`, clipping vertices whose normal faces away from the light.
    Cull,
}

/// CPU vertex/index accumulator and per-stage shader evaluation buffer (`shaderCommands_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShaderCommands {
    pub xyz: Vec<[f32; 3]>,
    pub normal: Vec<[f32; 3]>,
    pub tex_coords: Vec<[f32; 2]>,
    pub lightmap_coords: Vec<[f32; 2]>,
    pub vertex_colors: Vec<[u8; 4]>,
    pub indices: Vec<u32>,
    pub stage_colors: Vec<[u8; 4]>,
    pub stage_tex_coords: Vec<[f32; 2]>,
    pub dlight_bits: u32,
    pub fog_num: usize,
    pub shader_time: f64,
}

impl ShaderCommands {
    /// Create an empty tessellator buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all accumulated geometry and stage outputs while retaining buffer capacity.
    pub fn clear(&mut self) {
        self.xyz.clear();
        self.normal.clear();
        self.tex_coords.clear();
        self.lightmap_coords.clear();
        self.vertex_colors.clear();
        self.indices.clear();
        self.stage_colors.clear();
        self.stage_tex_coords.clear();
        self.dlight_bits = 0;
        self.fog_num = 0;
        self.shader_time = 0.0;
    }

    /// Append indexed `DrawVert` geometry (`RB_SurfaceFace` / `RB_SurfaceTriangles`).
    pub fn add_draw_verts(&mut self, verts: &[DrawVert], indices: &[u32]) {
        let Ok(vbase) = u32::try_from(self.xyz.len()) else {
            return;
        };

        self.indices.reserve(indices.len());
        for &idx in indices {
            self.indices.push(vbase.saturating_add(idx));
        }

        self.reserve_verts(verts.len());
        for dv in verts {
            self.xyz.push(dv.xyz);
            self.normal.push(dv.normal);
            self.tex_coords.push(dv.st);
            self.lightmap_coords.push(dv.lightmap);
            self.vertex_colors.push(dv.color);
        }
    }

    /// Tessellate a Bezier grid mesh at `lod_error` and append it (`RB_SurfaceGrid`).
    pub fn add_grid_mesh(&mut self, mesh: &SurfaceGridMesh, lod_error: f32) {
        let (verts, indices) = curve::tessellate_grid_at_lod(mesh, lod_error);
        self.add_draw_verts(&verts, &indices);
    }

    /// Interpolate an MD3 mesh surface between `old_frame` and `frame` and append it
    /// (`RB_SurfaceMesh`).
    pub fn add_md3_surface(
        &mut self,
        surface: &Md3Surface,
        frame: i32,
        old_frame: i32,
        backlerp: f32,
    ) {
        let effective_backlerp = if old_frame == frame { 0.0 } else { backlerp };
        let lerped = model::lerp_surface_verts(surface, frame, old_frame, effective_backlerp);
        if lerped.is_empty() {
            return;
        }

        let Ok(vbase) = u32::try_from(self.xyz.len()) else {
            return;
        };

        self.indices.reserve(surface.triangles.len() * 3);
        for &[i0, i1, i2] in &surface.triangles {
            self.indices.push(vbase.saturating_add(i0));
            self.indices.push(vbase.saturating_add(i1));
            self.indices.push(vbase.saturating_add(i2));
        }

        self.reserve_verts(lerped.len());
        for ((pos, norm), &st) in lerped.into_iter().zip(surface.tex_coords.iter()) {
            self.xyz.push(pos);
            self.normal.push(norm);
            self.tex_coords.push(st);
            self.lightmap_coords.push([0.0, 0.0]);
            self.vertex_colors.push([255, 255, 255, 255]);
        }
    }

    /// Append a triangle-fan polygon (`RB_SurfacePolychain`).
    pub fn add_poly(&mut self, verts: &[PolyVert]) {
        if verts.len() < 3 {
            return;
        }
        let Ok(vbase) = u32::try_from(self.xyz.len()) else {
            return;
        };

        self.reserve_verts(verts.len());
        for v in verts {
            self.xyz.push(v.xyz);
            self.normal.push([0.0, 0.0, 0.0]);
            self.tex_coords.push(v.st);
            self.lightmap_coords.push([0.0, 0.0]);
            self.vertex_colors.push(v.modulate);
        }

        let tri_count = verts.len() - 2;
        self.indices.reserve(tri_count * 3);
        for i in 0..tri_count {
            if let Ok(offset) = u32::try_from(i) {
                self.indices.push(vbase);
                self.indices.push(vbase.saturating_add(offset + 1));
                self.indices.push(vbase.saturating_add(offset + 2));
            }
        }
    }

    /// Append a camera-facing sprite quad (`RB_SurfaceSprite` + `RB_AddQuadStamp`).
    pub fn add_sprite(
        &mut self,
        origin: [f32; 3],
        radius: f32,
        rotation: f32,
        view_axis: [[f32; 3]; 3],
        color: [u8; 4],
    ) {
        let (left, up) = if rotation == 0.0 {
            (
                vector_scale(&view_axis[1], radius),
                vector_scale(&view_axis[2], radius),
            )
        } else {
            let (s, c) = rotation.to_radians().sin_cos();
            let left = vector_ma(
                &vector_scale(&view_axis[1], c * radius),
                -s * radius,
                &view_axis[2],
            );
            let up = vector_ma(
                &vector_scale(&view_axis[2], c * radius),
                s * radius,
                &view_axis[1],
            );
            (left, up)
        };

        let normal = [-view_axis[0][0], -view_axis[0][1], -view_axis[0][2]];
        self.add_quad_stamp_ext(origin, left, up, normal, color, [0.0, 0.0], [1.0, 1.0]);
    }

    /// Append a camera-oriented beam ribbon from `start` to `end` (`RB_SurfaceBeam`).
    pub fn add_beam(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        width: f32,
        view_org: [f32; 3],
        color: [u8; 4],
    ) {
        let mut dir = vector_subtract(&end, &start);
        if vector_normalize(&mut dir) == 0.0 {
            return;
        }
        let Ok(vbase) = u32::try_from(self.xyz.len()) else {
            return;
        };

        let mut v1 = vector_subtract(&start, &view_org);
        let _ = vector_normalize(&mut v1);
        let mut v2 = vector_subtract(&end, &view_org);
        let _ = vector_normalize(&mut v2);
        let mut side = cross_product(&v1, &v2);
        if vector_normalize(&mut side) == 0.0 {
            side = perpendicular_vector(&dir);
        }

        let mut normal = cross_product(&dir, &side);
        let _ = vector_normalize(&mut normal);
        let half_w = width * 0.5;

        self.reserve_verts(4);
        let corners = [
            (vector_ma(&start, half_w, &side), [0.0, 0.0]),
            (vector_ma(&start, -half_w, &side), [0.0, 1.0]),
            (vector_ma(&end, half_w, &side), [1.0, 0.0]),
            (vector_ma(&end, -half_w, &side), [1.0, 1.0]),
        ];
        for (pos, st) in corners {
            self.xyz.push(pos);
            self.normal.push(normal);
            self.tex_coords.push(st);
            self.lightmap_coords.push([0.0, 0.0]);
            self.vertex_colors.push(color);
        }

        self.indices.extend_from_slice(&[
            vbase,
            vbase + 1,
            vbase + 2,
            vbase + 2,
            vbase + 1,
            vbase + 3,
        ]);
    }

    /// Append a view-aligned railgun core ribbon (`RB_SurfaceRailCore`).
    pub fn add_rail_core(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        view_org: [f32; 3],
        width: f32,
        color: [u8; 4],
    ) {
        let mut dir = vector_subtract(&end, &start);
        let len = vector_normalize(&mut dir);
        if len == 0.0 {
            return;
        }

        let right = rail_side_vector(start, end, dir, view_org);
        self.do_rail_core(start, end, dir, right, len, width, color);
    }

    /// Append perpendicular railgun ring quads along `start..end` (`RB_SurfaceRailRings`).
    pub fn add_rail_rings(&mut self, start: [f32; 3], end: [f32; 3], radius: f32, color: [u8; 4]) {
        let mut dir = vector_subtract(&end, &start);
        let len = vector_normalize(&mut dir);
        if len == 0.0 {
            return;
        }

        let (right, up) = make_normal_vectors(&dir);
        let mut num_segs = f32_to_usize_trunc(len / DEFAULT_RAIL_SEGMENT_LENGTH);
        if num_segs == 0 {
            num_segs = 1;
        }
        if num_segs > 1 {
            num_segs -= 1;
        }
        if num_segs == 0 {
            return;
        }

        let step = vector_scale(&dir, DEFAULT_RAIL_SEGMENT_LENGTH);
        let mut pos = [[0.0_f32; 3]; 4];
        for (i, slot) in pos.iter_mut().enumerate() {
            let deg = 45.0 + f32::from(u8::try_from(i).unwrap_or(0)) * 90.0;
            let (s, c) = deg.to_radians().sin_cos();
            let offset = [
                (right[0] * c + up[0] * s) * radius,
                (right[1] * c + up[1] * s) * radius,
                (right[2] * c + up[2] * s) * radius,
            ];
            let base_pt = vector_add(&start, &offset);
            *slot = if num_segs > 1 {
                vector_add(&base_pt, &step)
            } else {
                base_pt
            };
        }

        let normal = [-dir[0], -dir[1], -dir[2]];
        self.reserve_verts(num_segs * 4);
        self.indices.reserve(num_segs * 6);

        for _ in 0..num_segs {
            let Ok(vbase) = u32::try_from(self.xyz.len()) else {
                return;
            };
            for (j, pt) in pos.iter_mut().enumerate() {
                self.xyz.push(*pt);
                self.normal.push(normal);
                let st_s = if j < 2 { 1.0 } else { 0.0 };
                let st_t = if j != 0 && j != 3 { 1.0 } else { 0.0 };
                self.tex_coords.push([st_s, st_t]);
                self.lightmap_coords.push([0.0, 0.0]);
                self.vertex_colors.push(color);
                *pt = vector_add(pt, &step);
            }

            self.indices.extend_from_slice(&[
                vbase,
                vbase + 1,
                vbase + 3,
                vbase + 3,
                vbase + 1,
                vbase + 2,
            ]);
        }
    }

    /// Append a 4-ribbon crossed lightning bolt from `start` to `end`
    /// (`RB_SurfaceLightningBolt`).
    pub fn add_lightning(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        view_org: [f32; 3],
        color: [u8; 4],
    ) {
        let mut dir = vector_subtract(&end, &start);
        let len = vector_normalize(&mut dir);
        if len == 0.0 {
            return;
        }

        let mut right = rail_side_vector(start, end, dir, view_org);
        for _ in 0..4 {
            self.do_rail_core(start, end, dir, right, len, LIGHTNING_BOLT_WIDTH, color);
            right = rotate_point_around_vector(&dir, &right, 45.0);
        }
    }

    /// Apply shader vertex deformations in order (`RB_DeformTessGeometry`).
    pub fn apply_deforms(
        &mut self,
        deforms: &[DeformStage],
        tables: &WaveTables,
        noise: &NoiseTable,
        _view_org: [f32; 3],
        view_axis: [[f32; 3]; 3],
    ) {
        let time_f64 = self.shader_time;
        let time_ms = f64_to_i32_trunc(self.shader_time * 1000.0);

        for deform in deforms {
            match *deform {
                DeformStage::Wave { spread, wave } => {
                    shade_calc::deform_wave(
                        tables,
                        spread,
                        &wave,
                        time_f64,
                        &mut self.xyz,
                        &self.normal,
                    );
                }
                DeformStage::Normals {
                    amplitude,
                    frequency,
                } => {
                    shade_calc::deform_normals(
                        noise,
                        amplitude,
                        frequency,
                        time_f64,
                        &self.xyz,
                        &mut self.normal,
                    );
                }
                DeformStage::Bulge {
                    width,
                    height,
                    speed,
                } => {
                    shade_calc::deform_bulge(
                        tables,
                        width,
                        height,
                        speed,
                        time_ms,
                        &mut self.xyz,
                        &self.normal,
                        &self.tex_coords,
                    );
                }
                DeformStage::Move { move_vector, wave } => {
                    shade_calc::deform_move(tables, move_vector, &wave, time_f64, &mut self.xyz);
                }
                DeformStage::Autosprite => {
                    let view = AutospriteView {
                        view_axis,
                        entity_axis: None,
                        axis_normalization: AxisNormalization::Normalized,
                        mirror: MirrorMode::Normal,
                    };
                    shade_calc::deform_autosprite(
                        &view,
                        &mut self.xyz,
                        &mut self.normal,
                        &mut self.tex_coords,
                        &mut self.vertex_colors,
                    );
                    let quad_count = self.xyz.len() / 4;
                    if quad_count > 0 {
                        self.indices.clear();
                        self.indices.reserve(quad_count * 6);
                        for q in 0..quad_count {
                            if let Ok(base) = u32::try_from(q * 4) {
                                self.indices.extend_from_slice(&[
                                    base,
                                    base + 1,
                                    base + 3,
                                    base + 3,
                                    base + 1,
                                    base + 2,
                                ]);
                            }
                            let start = q * 4;
                            if start + 3 < self.lightmap_coords.len() {
                                self.lightmap_coords[start..start + 4]
                                    .copy_from_slice(&self.tex_coords[start..start + 4]);
                            }
                        }
                    }
                }
                DeformStage::Autosprite2 => {
                    shade_calc::deform_autosprite2(
                        view_axis[0],
                        None,
                        &mut self.xyz,
                        &self.indices,
                    );
                }
                DeformStage::ProjectionShadow | DeformStage::Text(_) => {}
            }
        }
    }

    /// Evaluate a shader stage into `stage_colors` and `stage_tex_coords`
    /// (`ComputeColors` + `ComputeTexCoords` in `tr_shade.c`).
    #[expect(
        clippy::too_many_arguments,
        reason = "matches explicit per-stage evaluation inputs required by tr_shade.c"
    )]
    pub fn evaluate_stage(
        &mut self,
        stage: &ShaderStage,
        tables: &WaveTables,
        noise: &NoiseTable,
        view_org: [f32; 3],
        entity_rgba: [u8; 4],
        entity_tex_coord: [f32; 2],
        entity_light: &EntityLight,
    ) {
        let num_verts = self.xyz.len();
        if num_verts == 0 {
            self.stage_colors.clear();
            self.stage_tex_coords.clear();
            return;
        }

        self.stage_colors.resize(num_verts, [255, 255, 255, 255]);
        self.stage_tex_coords.resize(num_verts, [0.0, 0.0]);

        let time_f64 = self.shader_time;
        self.compute_stage_rgb(stage, tables, noise, time_f64, entity_rgba, entity_light);
        self.compute_stage_alpha(stage, tables, time_f64, view_org, entity_rgba);
        self.compute_stage_tex_coords(stage, tables, time_f64, view_org, entity_tex_coord);
    }

    fn compute_stage_rgb(
        &mut self,
        stage: &ShaderStage,
        tables: &WaveTables,
        noise: &NoiseTable,
        time_f64: f64,
        entity_rgba: [u8; 4],
        entity_light: &EntityLight,
    ) {
        match stage.rgb_gen {
            RgbGen::Identity | RgbGen::IdentityLighting | RgbGen::Bad => {
                self.stage_colors.fill([255, 255, 255, 255]);
            }
            RgbGen::LightingDiffuse => {
                shade_calc::calc_diffuse_color(
                    entity_light.ambient_light,
                    entity_light.directed_light,
                    entity_light.light_dir,
                    &self.normal,
                    &mut self.stage_colors,
                );
            }
            RgbGen::ExactVertex | RgbGen::Vertex => {
                for (dst, &src) in self.stage_colors.iter_mut().zip(self.vertex_colors.iter()) {
                    *dst = src;
                }
            }
            RgbGen::Const | RgbGen::Fog => {
                self.stage_colors.fill(stage.constant_color);
            }
            RgbGen::OneMinusVertex => {
                for (dst, &src) in self.stage_colors.iter_mut().zip(self.vertex_colors.iter()) {
                    *dst = [255 - src[0], 255 - src[1], 255 - src[2], 255];
                }
            }
            RgbGen::Waveform => {
                shade_calc::calc_wave_color(
                    tables,
                    noise,
                    &stage.rgb_wave,
                    time_f64,
                    1.0,
                    &mut self.stage_colors,
                );
            }
            RgbGen::Entity => {
                self.stage_colors.fill(entity_rgba);
            }
            RgbGen::OneMinusEntity => {
                self.stage_colors.fill([
                    255 - entity_rgba[0],
                    255 - entity_rgba[1],
                    255 - entity_rgba[2],
                    255 - entity_rgba[3],
                ]);
            }
        }
    }

    fn compute_stage_alpha(
        &mut self,
        stage: &ShaderStage,
        tables: &WaveTables,
        time_f64: f64,
        view_org: [f32; 3],
        entity_rgba: [u8; 4],
    ) {
        match stage.alpha_gen {
            AlphaGen::Skip => {}
            AlphaGen::Identity => {
                if !matches!(stage.rgb_gen, RgbGen::Identity | RgbGen::Vertex) {
                    for color in &mut self.stage_colors {
                        color[3] = 255;
                    }
                }
            }
            AlphaGen::Const => {
                if stage.rgb_gen != RgbGen::Const {
                    for color in &mut self.stage_colors {
                        color[3] = stage.constant_color[3];
                    }
                }
            }
            AlphaGen::Waveform => {
                shade_calc::calc_wave_alpha(
                    tables,
                    &stage.alpha_wave,
                    time_f64,
                    &mut self.stage_colors,
                );
            }
            AlphaGen::LightingSpecular => {
                shade_calc::calc_specular_alpha(
                    view_org,
                    DEFAULT_SPECULAR_LIGHT_ORIGIN,
                    &self.xyz,
                    &self.normal,
                    &mut self.stage_colors,
                );
            }
            AlphaGen::Entity => {
                for color in &mut self.stage_colors {
                    color[3] = entity_rgba[3];
                }
            }
            AlphaGen::OneMinusEntity => {
                let inv_a = 255 - entity_rgba[3];
                for color in &mut self.stage_colors {
                    color[3] = inv_a;
                }
            }
            AlphaGen::Vertex => {
                if stage.rgb_gen != RgbGen::Vertex {
                    for (dst, &src) in self.stage_colors.iter_mut().zip(self.vertex_colors.iter()) {
                        dst[3] = src[3];
                    }
                }
            }
            AlphaGen::OneMinusVertex => {
                for (dst, &src) in self.stage_colors.iter_mut().zip(self.vertex_colors.iter()) {
                    dst[3] = 255 - src[3];
                }
            }
            AlphaGen::Portal => {
                self.calc_portal_alpha(view_org, DEFAULT_PORTAL_RANGE);
            }
        }
    }

    fn compute_stage_tex_coords(
        &mut self,
        stage: &ShaderStage,
        tables: &WaveTables,
        time_f64: f64,
        view_org: [f32; 3],
        entity_tex_coord: [f32; 2],
    ) {
        let bundle = &stage.bundle[0];
        match bundle.tc_gen {
            TcGen::Identity | TcGen::Fog => {
                self.stage_tex_coords.fill([0.0, 0.0]);
            }
            TcGen::Texture => {
                for (dst, &src) in self.stage_tex_coords.iter_mut().zip(self.tex_coords.iter()) {
                    *dst = src;
                }
            }
            TcGen::Lightmap => {
                for (dst, &src) in self
                    .stage_tex_coords
                    .iter_mut()
                    .zip(self.lightmap_coords.iter())
                {
                    *dst = src;
                }
            }
            TcGen::Vector([s_vec, t_vec]) => {
                for (pos, uv) in self.xyz.iter().zip(self.stage_tex_coords.iter_mut()) {
                    uv[0] = dot_product(pos, &s_vec);
                    uv[1] = dot_product(pos, &t_vec);
                }
            }
            TcGen::EnvironmentMapped => {
                shade_calc::calc_environment_tex_coords(
                    view_org,
                    &self.xyz,
                    &self.normal,
                    &mut self.stage_tex_coords,
                );
            }
            TcGen::Bad => {
                self.stage_tex_coords.fill([0.0, 0.0]);
                return;
            }
        }

        if !bundle.tc_mods.is_empty() {
            shade_calc::calc_tex_mods(
                tables,
                &bundle.tc_mods,
                &self.xyz,
                &mut self.stage_tex_coords,
                time_f64,
                entity_tex_coord,
            );
        }
    }

    /// Compute distance-based portal alpha in `stage_colors` (`AGEN_PORTAL` in `tr_shade.c`).
    pub fn calc_portal_alpha(&mut self, view_org: [f32; 3], portal_range: f32) {
        let range = if portal_range > 0.0 && portal_range.is_finite() {
            portal_range
        } else {
            DEFAULT_PORTAL_RANGE
        };

        for (pos, color) in self.xyz.iter().zip(self.stage_colors.iter_mut()) {
            let delta = vector_subtract(pos, &view_org);
            let frac = vector_length(&delta) / range;
            color[3] = if frac <= 0.0 {
                0
            } else if frac >= 1.0 {
                255
            } else {
                f32_to_u8_trunc(frac * 255.0)
            };
        }
    }

    /// Compute `(s, t)` fog lookup texture coordinates for all accumulated vertices
    /// (`RB_CalcFogTexCoords` in `tr_shade_calc.c`).
    ///
    /// `fog_plane`, when `Some((normal, dist))`, is the inward-facing fog boundary plane
    /// (`fog->surface`) where `dot(p, normal) - dist > 0` lies inside the fog volume.
    #[must_use]
    pub fn compute_fog_pass(
        &self,
        fog_plane: Option<([f32; 3], f32)>,
        tc_scale: f32,
        view_org: [f32; 3],
        view_forward: [f32; 3],
        eye_position: FogEyePosition,
    ) -> Vec<[f32; 2]> {
        let fog_dist_vec = vector_scale(&view_forward, tc_scale);
        let fog_dist_offset = -dot_product(&view_org, &view_forward) * tc_scale + (1.0 / 512.0);

        let (fog_depth_normal, fog_depth_offset, eye_t) = match fog_plane {
            Some((normal, dist)) => {
                let offset = -dist;
                let eye = dot_product(&view_org, &normal) + offset;
                (normal, offset, eye)
            }
            None => ([0.0, 0.0, 0.0], 0.0, 1.0),
        };

        let mut out = Vec::with_capacity(self.xyz.len());
        for pos in &self.xyz {
            let s = dot_product(pos, &fog_dist_vec) + fog_dist_offset;
            let raw_t = dot_product(pos, &fog_depth_normal) + fog_depth_offset;
            let t = match eye_position {
                FogEyePosition::Outside => {
                    if raw_t < 1.0 {
                        1.0 / 32.0
                    } else {
                        let denom = raw_t - eye_t;
                        if denom.abs() <= f32::EPSILON {
                            31.0 / 32.0
                        } else {
                            1.0 / 32.0 + (30.0 / 32.0) * raw_t / denom
                        }
                    }
                }
                FogEyePosition::Inside => {
                    if raw_t < 0.0 {
                        1.0 / 32.0
                    } else {
                        31.0 / 32.0
                    }
                }
            };
            out.push([s, t]);
        }
        out
    }

    /// Project a dynamic light onto the tessellated surface, returning per-vertex
    /// `(tex_coords, colors, hit_indices)` (`ProjectDlightTexture_scalar` in `tr_shade.c`).
    #[must_use]
    pub fn compute_dlight_pass(&self, dlight: &DLight) -> (Vec<[f32; 2]>, Vec<[u8; 4]>, Vec<u32>) {
        self.compute_dlight_pass_with_mode(dlight, DlightBackfaceMode::Include)
    }

    /// Project a dynamic light with explicit backface culling policy (`r_dlightBacks`).
    #[must_use]
    pub fn compute_dlight_pass_with_mode(
        &self,
        dlight: &DLight,
        backface_mode: DlightBackfaceMode,
    ) -> (Vec<[f32; 2]>, Vec<[u8; 4]>, Vec<u32>) {
        let radius = dlight.radius;
        if self.xyz.is_empty() || radius <= 0.0 || !radius.is_finite() {
            return (Vec::new(), Vec::new(), Vec::new());
        }

        let origin = dlight.transformed;
        let scale = 1.0 / radius;
        let float_color = [
            dlight.color[0] * 255.0,
            dlight.color[1] * 255.0,
            dlight.color[2] * 255.0,
        ];

        let num_verts = self.xyz.len();
        let mut tex_coords = Vec::with_capacity(num_verts);
        let mut colors = Vec::with_capacity(num_verts);
        let mut clip_bits = Vec::with_capacity(num_verts);

        for (i, pos) in self.xyz.iter().enumerate() {
            let dist = vector_subtract(&origin, pos);
            let u = 0.5 + dist[0] * scale;
            let v = 0.5 + dist[1] * scale;
            tex_coords.push([u, v]);

            let mut clip = 0_u8;
            let mut modulate = 0.0_f32;

            let normal = self.normal.get(i).copied().unwrap_or([0.0, 0.0, 0.0]);
            if backface_mode == DlightBackfaceMode::Cull && dot_product(&dist, &normal) < 0.0 {
                clip = 63;
            } else {
                if u < 0.0 {
                    clip |= 1;
                } else if u > 1.0 {
                    clip |= 2;
                }
                if v < 0.0 {
                    clip |= 4;
                } else if v > 1.0 {
                    clip |= 8;
                }

                if dist[2] > radius {
                    clip |= 16;
                    modulate = 0.0;
                } else if dist[2] < -radius {
                    clip |= 32;
                    modulate = 0.0;
                } else {
                    let abs_z = dist[2].abs();
                    if abs_z < radius * 0.5 {
                        modulate = 1.0;
                    } else {
                        modulate = 2.0 * (radius - abs_z) * scale;
                    }
                }
            }

            clip_bits.push(clip);
            colors.push([
                f32_to_u8_rounded(float_color[0] * modulate),
                f32_to_u8_rounded(float_color[1] * modulate),
                f32_to_u8_rounded(float_color[2] * modulate),
                255,
            ]);
        }

        let mut hit_indices = Vec::new();
        for &[a, b, c] in self.indices.as_chunks::<3>().0 {
            let (Ok(ia), Ok(ib), Ok(ic)) =
                (usize::try_from(a), usize::try_from(b), usize::try_from(c))
            else {
                continue;
            };
            let (Some(&ca), Some(&cb), Some(&cc)) =
                (clip_bits.get(ia), clip_bits.get(ib), clip_bits.get(ic))
            else {
                continue;
            };
            if (ca & cb & cc) != 0 {
                continue;
            }
            hit_indices.push(a);
            hit_indices.push(b);
            hit_indices.push(c);
        }

        (tex_coords, colors, hit_indices)
    }

    fn reserve_verts(&mut self, additional: usize) {
        self.xyz.reserve(additional);
        self.normal.reserve(additional);
        self.tex_coords.reserve(additional);
        self.lightmap_coords.reserve(additional);
        self.vertex_colors.reserve(additional);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors RB_AddQuadStampExt parameter set"
    )]
    fn add_quad_stamp_ext(
        &mut self,
        origin: [f32; 3],
        left: [f32; 3],
        up: [f32; 3],
        normal: [f32; 3],
        color: [u8; 4],
        st_min: [f32; 2],
        st_max: [f32; 2],
    ) {
        let Ok(ndx) = u32::try_from(self.xyz.len()) else {
            return;
        };

        self.indices
            .extend_from_slice(&[ndx, ndx + 1, ndx + 3, ndx + 3, ndx + 1, ndx + 2]);

        let corners = [
            (
                [
                    origin[0] + left[0] + up[0],
                    origin[1] + left[1] + up[1],
                    origin[2] + left[2] + up[2],
                ],
                [st_min[0], st_min[1]],
            ),
            (
                [
                    origin[0] - left[0] + up[0],
                    origin[1] - left[1] + up[1],
                    origin[2] - left[2] + up[2],
                ],
                [st_max[0], st_min[1]],
            ),
            (
                [
                    origin[0] - left[0] - up[0],
                    origin[1] - left[1] - up[1],
                    origin[2] - left[2] - up[2],
                ],
                [st_max[0], st_max[1]],
            ),
            (
                [
                    origin[0] + left[0] - up[0],
                    origin[1] + left[1] - up[1],
                    origin[2] + left[2] - up[2],
                ],
                [st_min[0], st_max[1]],
            ),
        ];

        self.reserve_verts(4);
        for (pos, st) in corners {
            self.xyz.push(pos);
            self.normal.push(normal);
            self.tex_coords.push(st);
            self.lightmap_coords.push(st);
            self.vertex_colors.push(color);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors DoRailCore parameters from tr_surface.c"
    )]
    fn do_rail_core(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        dir: [f32; 3],
        up: [f32; 3],
        len: f32,
        span_width: f32,
        color: [u8; 4],
    ) {
        let Ok(vbase) = u32::try_from(self.xyz.len()) else {
            return;
        };

        let t = len / 256.0;
        let mut normal = cross_product(&dir, &up);
        let _ = vector_normalize(&mut normal);
        let dim_color = [color[0] >> 2, color[1] >> 2, color[2] >> 2, color[3]];

        let verts = [
            (vector_ma(&start, span_width, &up), [0.0, 0.0], dim_color),
            (vector_ma(&start, -span_width, &up), [0.0, 1.0], color),
            (vector_ma(&end, span_width, &up), [t, 0.0], color),
            (vector_ma(&end, -span_width, &up), [t, 1.0], color),
        ];

        self.reserve_verts(4);
        for (pos, st, col) in verts {
            self.xyz.push(pos);
            self.normal.push(normal);
            self.tex_coords.push(st);
            self.lightmap_coords.push([0.0, 0.0]);
            self.vertex_colors.push(col);
        }

        self.indices.extend_from_slice(&[
            vbase,
            vbase + 1,
            vbase + 2,
            vbase + 2,
            vbase + 1,
            vbase + 3,
        ]);
    }
}

fn rail_side_vector(start: [f32; 3], end: [f32; 3], dir: [f32; 3], view_org: [f32; 3]) -> [f32; 3] {
    let mut v1 = vector_subtract(&start, &view_org);
    let _ = vector_normalize(&mut v1);
    let mut v2 = vector_subtract(&end, &view_org);
    let _ = vector_normalize(&mut v2);
    let mut right = cross_product(&v1, &v2);
    if vector_normalize(&mut right) == 0.0 {
        right = perpendicular_vector(&dir);
    }
    right
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped finite millisecond shader time matches Q3 tr_shade.c int truncation"
)]
fn f64_to_i32_trunc(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let bits = value.to_bits();
    let negative = (bits >> 31) != 0;
    let exp_bits = (bits >> 23) & 0xff;
    let mantissa = bits & 0x7f_ffff;
    let exp = i32::try_from(exp_bits).unwrap_or(0) - 127;
    if exp < 0 {
        return 0;
    }
    if exp >= 31 {
        return if negative { i32::MIN } else { i32::MAX };
    }
    let sig = mantissa | 0x80_0000;
    let exp_u32 = u32::try_from(exp).unwrap_or(0);
    let mag_u32 = if exp_u32 >= 23 {
        sig << (exp_u32 - 23)
    } else {
        sig >> (23 - exp_u32)
    };
    let mag = i32::try_from(mag_u32).unwrap_or(i32::MAX);
    if negative { mag.wrapping_neg() } else { mag }
}

fn f32_to_usize_trunc(value: f32) -> usize {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let bits = value.to_bits();
    let exp_bits = (bits >> 23) & 0xff;
    let mantissa = bits & 0x7f_ffff;
    let exp = i32::try_from(exp_bits).unwrap_or(0) - 127;
    if exp < 0 {
        return 0;
    }
    let Ok(exp_u32) = u32::try_from(exp) else {
        return 0;
    };
    if exp_u32 >= usize::BITS {
        return usize::MAX;
    }
    let sig = mantissa | 0x80_0000;
    if exp_u32 >= 23 {
        usize::try_from(sig)
            .ok()
            .and_then(|s| s.checked_shl(exp_u32 - 23))
            .unwrap_or(usize::MAX)
    } else {
        usize::try_from(sig >> (23 - exp_u32)).unwrap_or(0)
    }
}

fn f32_to_u8_trunc(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    u8::try_from(f32_to_i32_trunc(value)).unwrap_or(255)
}

fn f32_to_u8_rounded(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    u8::try_from(f32_to_i32_trunc(value.round())).unwrap_or(255)
}

#[cfg(test)]
mod tests {
    use super::{f32_to_i32_trunc, f32_to_u8_rounded, f32_to_u8_trunc, f32_to_usize_trunc};

    #[test]
    fn ieee_float_conversions_handle_edges() {
        assert_eq!(f32_to_i32_trunc(0.0), 0, "zero");
        assert_eq!(f32_to_i32_trunc(1.9), 1, "positive frac truncates");
        assert_eq!(f32_to_i32_trunc(-1.9), -1, "negative frac truncates");
        assert_eq!(f32_to_i32_trunc(1500.0), 1500, "exact integer");
        assert_eq!(f32_to_i32_trunc(f32::NAN), 0, "NaN maps to zero");
        assert_eq!(
            f32_to_i32_trunc(3.0e9),
            i32::MAX,
            "large positive clamps to i32::MAX"
        );
        assert_eq!(
            f32_to_i32_trunc(-3.0e9),
            i32::MIN,
            "large negative clamps to i32::MIN"
        );
        assert_eq!(f32_to_u8_trunc(-5.0), 0, "negative clamps to 0");
        assert_eq!(f32_to_u8_trunc(300.0), 255, "above 255 clamps to 255");
        assert_eq!(f32_to_u8_trunc(127.9), 127, "truncation");
        assert_eq!(f32_to_u8_rounded(127.6), 128, "rounding");
        assert_eq!(f32_to_usize_trunc(96.0 / 32.0), 3, "exact usize trunc");
        assert_eq!(f32_to_usize_trunc(-1.0), 0, "negative usize trunc");
    }
}
