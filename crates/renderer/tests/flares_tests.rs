//! Integration tests for lens flares (`tr_flares.c`) and IQM skeletal models (`tr_model_iqm.c`).

use std::error::Error;
use std::f32::consts::FRAC_1_SQRT_2;

use ioq3_renderer::flares::{
    FLARE_STD_COEFF, Flare, FlareManager, FlareQuad, IQM_BLENDINDEXES, IQM_BLENDWEIGHTS, IQM_COLOR,
    IQM_FLOAT, IQM_MAGIC, IQM_MAX_JOINTS, IQM_NORMAL, IQM_POSITION, IQM_SHORT, IQM_TEXCOORD,
    IQM_UBYTE, IQM_VERSION, IqmError, IqmJoint, IqmMesh, IqmModel, MAX_FLARES, joint_matrix,
};
use ioq3_renderer::frustum::{Orientationr, ViewParms, rotate_for_viewer, setup_projection};

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

/// Builds a standard perspective `ViewParms` at origin looking down `+X` (`640x480`, 90 deg FOV).
fn make_view(origin: [f32; 3], viewport_x: i32, viewport_y: i32) -> ViewParms {
    let mut view = ViewParms {
        or: Orientationr {
            origin,
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            view_origin: origin,
            model_matrix: [0.0; 16],
        },
        viewport_x,
        viewport_y,
        viewport_width: 640,
        viewport_height: 480,
        fov_x: 90.0,
        fov_y: 90.0,
        z_far: 1000.0,
        ..Default::default()
    };
    rotate_for_viewer(&mut view);
    setup_projection(&mut view, 4.0);
    view
}

/// Computes the OpenGL depth-buffer sample `[0, 1]` for an eye-space distance `dist > 0`
/// using the projection matrix in `view`.
fn depth_sample_for_distance(view: &ViewParms, dist: f32) -> f32 {
    let eye_z = -dist;
    let clip_z = eye_z * view.projection_matrix[10] + view.projection_matrix[14];
    let clip_w = eye_z * view.projection_matrix[11];
    (clip_z + clip_w) / (2.0 * clip_w)
}

#[test]
fn flare_add_projects_center_off_center_and_viewport_offset() {
    let view = make_view([0.0, 0.0, 0.0], 0, 0);
    let mut mgr = FlareManager::new();
    assert!(mgr.is_empty(), "new FlareManager must be empty");

    // Directly ahead at 100 units -> center of 640x480 viewport (320, 240), eye_z = -100.
    mgr.add_flare(1, [100.0, 0.0, 0.0], [1.0, 0.5, 0.25], None, &view, 1);
    assert_eq!(mgr.len(), 1, "expected 1 tracked flare");

    let f: &Flare = &mgr.flares()[0];
    assert_eq!(f.surface_id, 1, "surface_id mismatch");
    assert_eq!(f.origin, [100.0, 0.0, 0.0], "origin mismatch");
    assert_eq!(f.color, [1.0, 0.5, 0.25], "color mismatch");
    assert!(
        approx_eq(f.window_x, 320.0, 1e-4),
        "expected center window_x=320, got {}",
        f.window_x
    );
    assert!(
        approx_eq(f.window_y, 240.0, 1e-4),
        "expected center window_y=240, got {}",
        f.window_y
    );
    assert!(
        approx_eq(f.eye_z, -100.0, 1e-4),
        "expected eye_z=-100, got {}",
        f.eye_z
    );
    assert!(!f.visible, "newly added flare must start not visible");
    assert!(!f.in_portal, "main view flare must have in_portal=false");
    assert_eq!(f.added_frame, 1, "added_frame mismatch");
    assert!(
        approx_eq(f.draw_intensity, 0.0, 1e-6),
        "initial draw_intensity must be 0"
    );

    // Off-center point: in Quake coords +Y is left, so y=-50 => eye_x=+50 => ndc_x=+0.5 => x=480;
    // z=+25 => eye_y=+25 => ndc_y=+0.25 => y=300.
    mgr.add_flare(2, [100.0, -50.0, 25.0], [1.0, 1.0, 1.0], None, &view, 1);
    assert_eq!(mgr.len(), 2, "expected 2 tracked flares");
    let f2 = &mgr.flares()[1];
    assert!(
        approx_eq(f2.window_x, 480.0, 1e-4),
        "expected off-center window_x=480, got {}",
        f2.window_x
    );
    assert!(
        approx_eq(f2.window_y, 300.0, 1e-4),
        "expected off-center window_y=300, got {}",
        f2.window_y
    );

    // Non-zero viewport origin shifts window_x and window_y.
    let offset_view = make_view([0.0, 0.0, 0.0], 100, 50);
    mgr.add_flare(3, [100.0, 0.0, 0.0], [0.2, 0.4, 0.6], None, &offset_view, 1);
    let f3 = &mgr.flares()[2];
    assert!(
        approx_eq(f3.window_x, 420.0, 1e-4),
        "expected offset window_x=420, got {}",
        f3.window_x
    );
    assert!(
        approx_eq(f3.window_y, 290.0, 1e-4),
        "expected offset window_y=290, got {}",
        f3.window_y
    );
}

#[test]
fn flare_add_culls_behind_outside_frustum_and_backfacing_normal() {
    let view = make_view([0.0, 0.0, 0.0], 0, 0);
    let mut mgr = FlareManager::new();

    // Behind viewer, closer than z_near (4), farther than z_far (1000), outside X/Y FOV.
    let culled_points = [
        [-50.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [1200.0, 0.0, 0.0],
        [100.0, 150.0, 0.0],
        [100.0, -150.0, 0.0],
        [100.0, 0.0, 150.0],
        [100.0, 0.0, -150.0],
    ];
    for (idx, pt) in culled_points.iter().enumerate() {
        mgr.add_flare(idx, *pt, [1.0, 1.0, 1.0], None, &view, 1);
    }
    assert!(
        mgr.is_empty(),
        "all out-of-frustum / behind-camera points should be culled"
    );

    // Normal facing away from viewer (+X when viewer is at origin looking at [100, 0, 0]).
    mgr.add_flare(
        10,
        [100.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        Some([1.0, 0.0, 0.0]),
        &view,
        1,
    );
    assert!(
        mgr.is_empty(),
        "flare with normal facing away from viewer must be culled"
    );

    // Zero viewport dimensions must cull.
    let mut empty_vp = view;
    empty_vp.viewport_width = 0;
    mgr.add_flare(11, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &empty_vp, 1);
    assert!(mgr.is_empty(), "zero-width viewport must cull flares");

    // Normal angled toward viewer: local=(-1, 0, 0), dot((-1,0,0), (-0.6, 0.8, 0)) = 0.6.
    mgr.add_flare(
        12,
        [100.0, 0.0, 0.0],
        [1.0, 0.5, 0.25],
        Some([-0.6, 0.8, 0.0]),
        &view,
        1,
    );
    assert_eq!(mgr.len(), 1, "front-facing normal should be accepted");
    let f = &mgr.flares()[0];
    assert!(
        approx_eq(f.color[0], 0.6, 1e-5)
            && approx_eq(f.color[1], 0.3, 1e-5)
            && approx_eq(f.color[2], 0.15, 1e-5),
        "color should be scaled by dot(local, normal)=0.6, got {:?}",
        f.color
    );

    // Zero normal is treated as omnidirectional (d = 1.0).
    mgr.add_flare(
        13,
        [100.0, 0.0, 0.0],
        [0.4, 0.5, 0.6],
        Some([0.0, 0.0, 0.0]),
        &view,
        1,
    );
    assert_eq!(mgr.len(), 2, "zero normal should be accepted");
    assert_eq!(
        mgr.flares()[1].color,
        [0.4, 0.5, 0.6],
        "zero normal must preserve full color"
    );
}

#[test]
fn flare_manager_max_capacity_portal_separation_and_clear() {
    let view = make_view([0.0, 0.0, 0.0], 0, 0);
    let mut mgr = FlareManager::new();

    for id in 0..MAX_FLARES {
        mgr.add_flare(id, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 1);
    }
    assert_eq!(
        mgr.len(),
        MAX_FLARES,
        "should accept up to MAX_FLARES entries"
    );

    // Adding a 129th distinct surface must be ignored.
    mgr.add_flare(999, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 1);
    assert_eq!(
        mgr.len(),
        MAX_FLARES,
        "must not exceed MAX_FLARES={MAX_FLARES}"
    );

    // Updating an existing flare when full must still succeed.
    mgr.add_flare(0, [200.0, 0.0, 0.0], [0.5, 0.5, 0.5], None, &view, 2);
    assert_eq!(
        mgr.flares()[0].origin,
        [200.0, 0.0, 0.0],
        "existing flare should update even when pool is full"
    );
    assert_eq!(
        mgr.flares()[0].added_frame,
        2,
        "existing flare added_frame should update to 2"
    );

    mgr.clear();
    assert!(mgr.is_empty(), "clear must empty the flare pool");

    // Same surface_id in main view vs portal view must be tracked independently.
    let mut portal_view = view;
    portal_view.is_portal = true;
    mgr.add_flare(42, [100.0, 0.0, 0.0], [1.0, 0.0, 0.0], None, &view, 1);
    mgr.add_flare(
        42,
        [150.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        None,
        &portal_view,
        1,
    );
    assert_eq!(
        mgr.len(),
        2,
        "main view and portal view flares must be tracked separately"
    );
    assert!(
        !mgr.flares()[0].in_portal && mgr.flares()[1].in_portal,
        "portal flags mismatch"
    );
}

#[test]
fn flare_visibility_fade_in_fade_out_depth_bias_and_frame_gap_reset() {
    let view = make_view([0.0, 0.0, 0.0], 0, 0);
    let mut mgr = FlareManager::new();
    mgr.add_flare(7, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 1);

    // Unoccluded at far plane (depth = 1.0), fade_rate = 5.0 / sec.
    mgr.update_flare_visibility(7, 1.0, 1000, 5.0);
    let f = &mgr.flares()[0];
    assert!(f.visible, "unoccluded flare must become visible");
    assert_eq!(
        f.fade_time, 999,
        "transition to visible sets fade_time = view_time - 1"
    );
    assert!(
        approx_eq(f.draw_intensity, 0.005, 1e-5),
        "expected initial fade-in intensity 0.005, got {}",
        f.draw_intensity
    );

    // Consecutive frame (frame 2) preserves fade_time and ramps intensity smoothly.
    mgr.add_flare(7, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 2);
    mgr.update_flare_visibility(7, 1.0, 1100, 5.0);
    assert!(
        approx_eq(mgr.flares()[0].draw_intensity, 0.505, 1e-5),
        "expected mid fade-in intensity 0.505, got {}",
        mgr.flares()[0].draw_intensity
    );

    // Clamp at 1.0 after sufficient time.
    mgr.add_flare(7, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 3);
    mgr.update_flare_visibility(7, 1.0, 1300, 5.0);
    assert!(
        approx_eq(mgr.flares()[0].draw_intensity, 1.0, 1e-6),
        "fully faded-in intensity must clamp to 1.0"
    );

    // Depth bias test: occluder at d=80 (20 units in front of flare at d=100) is within 24-unit bias.
    let depth_80 = depth_sample_for_distance(&view, 80.0);
    mgr.update_flare_visibility(7, depth_80, 1350, 5.0);
    assert!(
        mgr.flares()[0].visible,
        "occluder 20 units in front must stay visible (< 24 bias)"
    );

    // Occluder at d=70 (30 units in front of flare at d=100) exceeds 24-unit bias -> fades out.
    let depth_70 = depth_sample_for_distance(&view, 70.0);
    mgr.update_flare_visibility(7, depth_70, 1400, 5.0);
    assert!(
        !mgr.flares()[0].visible,
        "occluder 30 units in front must mark flare occluded"
    );
    assert_eq!(
        mgr.flares()[0].fade_time,
        1399,
        "transition to occluded sets fade_time = view_time - 1"
    );
    assert!(
        approx_eq(mgr.flares()[0].draw_intensity, 0.995, 1e-5),
        "expected initial fade-out intensity 0.995, got {}",
        mgr.flares()[0].draw_intensity
    );

    mgr.update_flare_visibility(7, depth_70, 1500, 5.0);
    assert!(
        approx_eq(mgr.flares()[0].draw_intensity, 0.495, 1e-5),
        "expected mid fade-out intensity 0.495, got {}",
        mgr.flares()[0].draw_intensity
    );

    mgr.update_flare_visibility(7, depth_70, 1700, 5.0);
    assert!(
        approx_eq(mgr.flares()[0].draw_intensity, 0.0, 1e-6),
        "fully faded-out intensity must clamp to 0.0"
    );

    // Make visible again on frame 4, then jump to frame 8 (gap > 1 resets visibility).
    mgr.add_flare(7, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 4);
    mgr.update_flare_visibility(7, 1.0, 2000, 5.0);
    assert!(
        mgr.flares()[0].visible,
        "flare should become visible again on frame 4"
    );

    mgr.add_flare(7, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 8);
    assert!(
        !mgr.flares()[0].visible && approx_eq(mgr.flares()[0].draw_intensity, 0.0, 1e-6),
        "frame gap must reset visible and draw_intensity"
    );

    // Prune stale removes flares older than frame_count - 1.
    mgr.prune_stale(10);
    assert!(
        mgr.is_empty(),
        "prune_stale(10) must drop flare last added at frame 8"
    );

    // Unknown surface_id is a safe no-op.
    mgr.update_flare_visibility(12345, 1.0, 3000, 5.0);
    assert!(
        mgr.is_empty(),
        "updating nonexistent flare must remain empty"
    );
}

#[test]
fn flare_build_quads_geometry_uvs_and_distance_falloff() {
    let view = make_view([0.0, 0.0, 0.0], 0, 0);
    let mut mgr = FlareManager::new();

    // Near flare (d=50), far flare (d=400), and occluded flare (d=100).
    mgr.add_flare(1, [50.0, 0.0, 0.0], [1.0, 0.5, 0.0], None, &view, 1);
    mgr.add_flare(2, [400.0, 0.0, 0.0], [1.0, 0.5, 0.0], None, &view, 1);
    mgr.add_flare(3, [100.0, 0.0, 0.0], [1.0, 1.0, 1.0], None, &view, 1);

    // Fade near and far flares up to full draw_intensity=1.0; keep flare 3 occluded.
    mgr.update_flare_visibility(1, 1.0, 1000, 7.0);
    mgr.update_flare_visibility(1, 1.0, 2000, 7.0);
    mgr.update_flare_visibility(2, 1.0, 1000, 7.0);
    mgr.update_flare_visibility(2, 1.0, 2000, 7.0);
    mgr.update_flare_visibility(3, 0.0, 2000, 7.0);

    let quads: Vec<FlareQuad> = mgr.build_flare_quads(40.0, FLARE_STD_COEFF, 480.0);
    assert_eq!(
        quads.len(),
        2,
        "only the 2 visible flares should generate quads"
    );

    // Hand-worked geometry for d=50, flare_size=40, view_height=480 (effective_width=640):
    // size = 640 * (40/640 + 8/50) = 40 + 102.4 = 142.4, centered at (320, 240).
    let expected_size = 142.4_f32;
    let near = &quads[0];
    assert!(
        approx_eq(near.verts[0][0], 320.0 - expected_size, 1e-3)
            && approx_eq(near.verts[0][1], 240.0 - expected_size, 1e-3)
            && approx_eq(near.verts[0][2], 0.0, 1e-6),
        "near quad vertex 0 mismatch: {:?}",
        near.verts[0]
    );
    assert!(
        approx_eq(near.verts[1][0], 320.0 - expected_size, 1e-3)
            && approx_eq(near.verts[1][1], 240.0 + expected_size, 1e-3),
        "near quad vertex 1 mismatch: {:?}",
        near.verts[1]
    );
    assert!(
        approx_eq(near.verts[2][0], 320.0 + expected_size, 1e-3)
            && approx_eq(near.verts[2][1], 240.0 + expected_size, 1e-3),
        "near quad vertex 2 mismatch: {:?}",
        near.verts[2]
    );
    assert!(
        approx_eq(near.verts[3][0], 320.0 + expected_size, 1e-3)
            && approx_eq(near.verts[3][1], 240.0 - expected_size, 1e-3),
        "near quad vertex 3 mismatch: {:?}",
        near.verts[3]
    );
    assert_eq!(
        near.uv,
        [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
        "flare quad UVs mismatch"
    );
    assert_eq!(near.color[3], 255, "flare quad alpha must be 255");
    assert_eq!(near.color[2], 0, "zero blue input must stay 0");
    assert!(
        near.color[0] > near.color[1] && near.color[1] > 0,
        "expected red > green > 0, got {:?}",
        near.color
    );

    // Distance falloff: far flare at d=400 must be smaller and dimmer than near flare at d=50.
    let far = &quads[1];
    let near_half = 0.5 * (near.verts[2][0] - near.verts[0][0]);
    let far_half = 0.5 * (far.verts[2][0] - far.verts[0][0]);
    assert!(
        near_half > far_half,
        "nearer flare size ({near_half}) must exceed distant flare size ({far_half})"
    );
    assert!(
        near.color[0] > far.color[0],
        "nearer flare intensity ({}) must exceed distant flare intensity ({})",
        near.color[0],
        far.color[0]
    );

    // flare_fade <= 0.0 defaults to FLARE_STD_COEFF (150.0).
    let default_coeff_quads = mgr.build_flare_quads(40.0, 0.0, 480.0);
    assert_eq!(
        default_coeff_quads, quads,
        "flare_fade=0 must default to FLARE_STD_COEFF"
    );

    // Non-positive view_height yields no quads.
    assert!(
        mgr.build_flare_quads(40.0, 150.0, 0.0).is_empty(),
        "zero view_height must emit no quads"
    );
}

// ============================================================================
// Synthetic IQM builder and tests
// ============================================================================

struct RawMesh {
    name: u32,
    material: u32,
    first_vertex: u32,
    num_vertices: u32,
    first_triangle: u32,
    num_triangles: u32,
}

struct RawJoint {
    name: u32,
    parent: i32,
    translate: [f32; 3],
    rotate: [f32; 4],
    scale: [f32; 3],
}

struct GeometryOffsets {
    num_va: u32,
    ofs_va: u32,
    ofs_tris: u32,
    ofs_meshes: u32,
}

fn to_u32(val: usize) -> u32 {
    u32::try_from(val).unwrap_or_else(|err| panic!("value {val} does not fit in u32: {err}"))
}

fn write_u32_at(out: &mut [u8], ofs: usize, val: u32) {
    out[ofs..ofs + 4].copy_from_slice(&val.to_le_bytes());
}

fn append_unsigned(out: &mut Vec<u8>, val: u32) {
    out.extend_from_slice(&val.to_le_bytes());
}

fn append_signed(out: &mut Vec<u8>, val: i32) {
    out.extend_from_slice(&val.to_le_bytes());
}

fn append_float(out: &mut Vec<u8>, val: f32) {
    out.extend_from_slice(&val.to_le_bytes());
}

struct IqmBuilder {
    text: Vec<u8>,
    positions: Vec<[f32; 3]>,
    texcoords: Vec<[f32; 2]>,
    normals: Vec<[f32; 3]>,
    include_blend_and_color: bool,
    triangles: Vec<[u32; 3]>,
    meshes: Vec<RawMesh>,
    joints: Vec<RawJoint>,
    num_poses: u32,
    num_frames: u32,
    num_framechannels: u32,
    include_bounds: bool,
}

impl IqmBuilder {
    fn new() -> Self {
        Self {
            text: Vec::new(),
            positions: Vec::new(),
            texcoords: Vec::new(),
            normals: Vec::new(),
            include_blend_and_color: false,
            triangles: Vec::new(),
            meshes: Vec::new(),
            joints: Vec::new(),
            num_poses: 0,
            num_frames: 0,
            num_framechannels: 0,
            include_bounds: false,
        }
    }

    fn add_text(&mut self, s: &str) -> u32 {
        let ofs = to_u32(self.text.len());
        self.text.extend_from_slice(s.as_bytes());
        self.text.push(0);
        ofs
    }

    fn write_geometry_sections(&self, buf: &mut Vec<u8>) -> GeometryOffsets {
        if self.meshes.is_empty() {
            return GeometryOffsets {
                num_va: 0,
                ofs_va: 0,
                ofs_tris: 0,
                ofs_meshes: 0,
            };
        }

        let ofs_pos = to_u32(buf.len());
        for p in &self.positions {
            for c in p {
                append_float(buf, *c);
            }
        }
        let ofs_uv = to_u32(buf.len());
        for uv in &self.texcoords {
            append_float(buf, uv[0]);
            append_float(buf, uv[1]);
        }
        let ofs_nrm = to_u32(buf.len());
        for n in &self.normals {
            for c in n {
                append_float(buf, *c);
            }
        }

        let mut va_entries = vec![
            (IQM_POSITION, 0_u32, IQM_FLOAT, 3_u32, ofs_pos),
            (IQM_TEXCOORD, 0_u32, IQM_FLOAT, 2_u32, ofs_uv),
            (IQM_NORMAL, 0_u32, IQM_FLOAT, 3_u32, ofs_nrm),
        ];

        if self.include_blend_and_color {
            let ofs_blend_idx = to_u32(buf.len());
            for _ in 0..self.positions.len() {
                buf.extend_from_slice(&[0, 0, 0, 0]);
            }
            let ofs_blend_wt = to_u32(buf.len());
            for _ in 0..self.positions.len() {
                buf.extend_from_slice(&[255, 0, 0, 0]);
            }
            let ofs_col = to_u32(buf.len());
            for _ in 0..self.positions.len() {
                buf.extend_from_slice(&[255, 128, 64, 255]);
            }
            va_entries.push((IQM_BLENDINDEXES, 0, IQM_UBYTE, 4, ofs_blend_idx));
            va_entries.push((IQM_BLENDWEIGHTS, 0, IQM_UBYTE, 4, ofs_blend_wt));
            va_entries.push((IQM_COLOR, 0, IQM_UBYTE, 4, ofs_col));
        }

        let ofs_va = to_u32(buf.len());
        for &(ty, flags, fmt, sz, ofs) in &va_entries {
            append_unsigned(buf, ty);
            append_unsigned(buf, flags);
            append_unsigned(buf, fmt);
            append_unsigned(buf, sz);
            append_unsigned(buf, ofs);
        }

        let ofs_tris = to_u32(buf.len());
        for tri in &self.triangles {
            append_unsigned(buf, tri[0]);
            append_unsigned(buf, tri[1]);
            append_unsigned(buf, tri[2]);
        }

        let ofs_meshes = to_u32(buf.len());
        for mesh in &self.meshes {
            append_unsigned(buf, mesh.name);
            append_unsigned(buf, mesh.material);
            append_unsigned(buf, mesh.first_vertex);
            append_unsigned(buf, mesh.num_vertices);
            append_unsigned(buf, mesh.first_triangle);
            append_unsigned(buf, mesh.num_triangles);
        }

        GeometryOffsets {
            num_va: to_u32(va_entries.len()),
            ofs_va,
            ofs_tris,
            ofs_meshes,
        }
    }

    fn write_skeleton_sections(&self, buf: &mut Vec<u8>) -> (u32, u32, u32, u32) {
        let ofs_joints = if self.joints.is_empty() {
            0
        } else {
            let ofs = to_u32(buf.len());
            for joint in &self.joints {
                append_unsigned(buf, joint.name);
                append_signed(buf, joint.parent);
                for c in joint.translate {
                    append_float(buf, c);
                }
                for c in joint.rotate {
                    append_float(buf, c);
                }
                for c in joint.scale {
                    append_float(buf, c);
                }
            }
            ofs
        };

        let ofs_poses = if self.num_poses == 0 {
            0
        } else {
            let ofs = to_u32(buf.len());
            for idx in 0..self.num_poses {
                let parent = if idx == 0 { -1_i32 } else { 0_i32 };
                append_signed(buf, parent);
                append_unsigned(buf, 1_u32);
                for _ in 0..10 {
                    append_float(buf, 0.0);
                }
                for _ in 0..10 {
                    append_float(buf, 1.0);
                }
            }
            ofs
        };

        let ofs_frames = if self.num_poses > 0 && self.num_frames > 0 && self.num_framechannels > 0
        {
            let ofs = to_u32(buf.len());
            let count = self.num_frames * self.num_framechannels;
            for v in 0..count {
                let sample = u16::try_from(v & 0xffff).unwrap_or(0);
                buf.extend_from_slice(&sample.to_le_bytes());
            }
            ofs
        } else {
            0
        };

        let ofs_bounds = if self.include_bounds && self.num_frames > 0 {
            let ofs = to_u32(buf.len());
            for _ in 0..self.num_frames {
                for c in [-10.0_f32, -10.0, -10.0, 10.0, 10.0, 10.0, 14.14, 17.32] {
                    append_float(buf, c);
                }
            }
            ofs
        } else {
            0
        };

        (ofs_joints, ofs_poses, ofs_frames, ofs_bounds)
    }

    fn build(&self) -> Vec<u8> {
        let mut buf = vec![0_u8; 124];
        buf[0..16].copy_from_slice(IQM_MAGIC);
        write_u32_at(&mut buf, 16, IQM_VERSION);

        let ofs_text = if self.text.is_empty() {
            0
        } else {
            let ofs = to_u32(buf.len());
            buf.extend_from_slice(&self.text);
            ofs
        };

        let geom = self.write_geometry_sections(&mut buf);
        let (ofs_joints, ofs_poses, ofs_frames, ofs_bounds) =
            self.write_skeleton_sections(&mut buf);

        let filesize = to_u32(buf.len());
        write_u32_at(&mut buf, 20, filesize);
        write_u32_at(&mut buf, 28, to_u32(self.text.len()));
        write_u32_at(&mut buf, 32, ofs_text);
        write_u32_at(&mut buf, 36, to_u32(self.meshes.len()));
        write_u32_at(&mut buf, 40, geom.ofs_meshes);
        write_u32_at(&mut buf, 44, geom.num_va);
        write_u32_at(&mut buf, 48, to_u32(self.positions.len()));
        write_u32_at(&mut buf, 52, geom.ofs_va);
        write_u32_at(&mut buf, 56, to_u32(self.triangles.len()));
        write_u32_at(&mut buf, 60, geom.ofs_tris);
        write_u32_at(&mut buf, 68, to_u32(self.joints.len()));
        write_u32_at(&mut buf, 72, ofs_joints);
        write_u32_at(&mut buf, 76, self.num_poses);
        write_u32_at(&mut buf, 80, ofs_poses);
        write_u32_at(&mut buf, 92, self.num_frames);
        write_u32_at(&mut buf, 96, self.num_framechannels);
        write_u32_at(&mut buf, 100, ofs_frames);
        write_u32_at(&mut buf, 104, ofs_bounds);

        buf
    }
}

fn build_full_synthetic_iqm() -> Vec<u8> {
    let mut b = IqmBuilder::new();
    let body_name = b.add_text("body");
    let body_mat = b.add_text("models/players/test/body");
    let head_name = b.add_text("head");
    let head_mat = b.add_text("models/players/test/head");
    let root_name = b.add_text("root");
    let spine_name = b.add_text("spine");

    b.positions = vec![
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [0.0, 10.0, 0.0],
        [0.0, 0.0, 20.0],
    ];
    b.texcoords = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    b.normals = vec![
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
    ];
    b.include_blend_and_color = true;
    b.triangles = vec![[0, 1, 2], [1, 2, 3]];
    b.meshes = vec![
        RawMesh {
            name: body_name,
            material: body_mat,
            first_vertex: 0,
            num_vertices: 3,
            first_triangle: 0,
            num_triangles: 1,
        },
        RawMesh {
            name: head_name,
            material: head_mat,
            first_vertex: 1,
            num_vertices: 3,
            first_triangle: 1,
            num_triangles: 1,
        },
    ];
    b.joints = vec![
        RawJoint {
            name: root_name,
            parent: -1,
            translate: [0.0, 0.0, 0.0],
            rotate: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        },
        RawJoint {
            name: spine_name,
            parent: 0,
            translate: [0.0, 0.0, 32.0],
            rotate: [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            scale: [1.0, 2.0, 1.0],
        },
    ];
    b.num_poses = 2;
    b.num_frames = 3;
    b.num_framechannels = 2;
    b.include_bounds = true;
    b.build()
}

#[test]
fn iqm_parse_valid_model_with_meshes_joints_poses_and_frames() {
    let bytes = build_full_synthetic_iqm();
    let model = IqmModel::parse(&bytes).expect("synthetic IQM must parse cleanly");

    assert_eq!(model.version, IQM_VERSION, "version mismatch");
    assert_eq!(model.num_frames, 3, "num_frames mismatch");
    assert_eq!(model.positions.len(), 4, "positions len mismatch");
    assert_eq!(model.texcoords.len(), 4, "texcoords len mismatch");
    assert_eq!(model.normals.len(), 4, "normals len mismatch");
    assert_eq!(
        model.triangles,
        vec![[0, 1, 2], [1, 2, 3]],
        "triangles mismatch"
    );
    assert_eq!(
        model.positions[3],
        [0.0, 0.0, 20.0],
        "vertex 3 position mismatch"
    );
    assert_eq!(model.texcoords[2], [0.0, 1.0], "vertex 2 uv mismatch");
    assert_eq!(
        model.normals[3],
        [1.0, 0.0, 0.0],
        "vertex 3 normal mismatch"
    );

    assert_eq!(
        model.meshes,
        vec![
            IqmMesh {
                name: "body".to_string(),
                material: "models/players/test/body".to_string(),
                first_vertex: 0,
                num_vertices: 3,
                first_triangle: 0,
                num_triangles: 1,
            },
            IqmMesh {
                name: "head".to_string(),
                material: "models/players/test/head".to_string(),
                first_vertex: 1,
                num_vertices: 3,
                first_triangle: 1,
                num_triangles: 1,
            },
        ],
        "meshes mismatch"
    );

    assert_eq!(
        model.joints,
        vec![
            IqmJoint {
                name: "root".to_string(),
                parent: -1,
                translate: [0.0, 0.0, 0.0],
                rotate: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            IqmJoint {
                name: "spine".to_string(),
                parent: 0,
                translate: [0.0, 0.0, 32.0],
                rotate: [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
                scale: [1.0, 2.0, 1.0],
            },
        ],
        "joints mismatch"
    );

    // Extra trailing bytes after header.filesize are permitted (matches R_LoadIQM).
    let mut padded = bytes;
    padded.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
    let padded_model = IqmModel::parse(&padded).expect("trailing bytes past filesize must parse");
    assert_eq!(
        padded_model, model,
        "padded buffer must produce identical model"
    );
}

#[test]
fn iqm_parse_animation_only_and_static_mesh_models() {
    // Skeleton / animation-only IQM (0 meshes, 2 joints, 4 frames).
    let mut anim = IqmBuilder::new();
    let root = anim.add_text("root");
    let arm = anim.add_text("arm");
    anim.joints = vec![
        RawJoint {
            name: root,
            parent: -1,
            translate: [0.0, 0.0, 0.0],
            rotate: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
        RawJoint {
            name: arm,
            parent: 0,
            translate: [5.0, 0.0, 10.0],
            rotate: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    ];
    anim.num_poses = 2;
    anim.num_frames = 4;
    anim.num_framechannels = 2;
    let anim_model = IqmModel::parse(&anim.build()).expect("animation-only IQM must parse");
    assert!(
        anim_model.meshes.is_empty() && anim_model.positions.is_empty(),
        "animation-only IQM must have empty mesh data"
    );
    assert_eq!(anim_model.joints.len(), 2, "expected 2 joints");
    assert_eq!(anim_model.num_frames, 4, "expected 4 frames");

    // Static mesh IQM (1 mesh, 0 joints, 0 frames).
    let mut static_mesh = IqmBuilder::new();
    let name = static_mesh.add_text("crate");
    let mat = static_mesh.add_text("textures/crate");
    static_mesh.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    static_mesh.texcoords = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    static_mesh.normals = vec![[0.0, 0.0, 1.0]; 3];
    static_mesh.triangles = vec![[0, 1, 2]];
    static_mesh.meshes = vec![RawMesh {
        name,
        material: mat,
        first_vertex: 0,
        num_vertices: 3,
        first_triangle: 0,
        num_triangles: 1,
    }];
    let static_model = IqmModel::parse(&static_mesh.build()).expect("static IQM must parse");
    assert_eq!(static_model.meshes.len(), 1, "expected 1 mesh");
    assert!(static_model.joints.is_empty(), "expected 0 joints");
    assert_eq!(static_model.num_frames, 0, "expected 0 frames");
}

#[test]
fn iqm_parse_rejects_invalid_headers() {
    let err = IqmModel::parse(&[0_u8; 32]).expect_err("short buffer must fail");
    assert_eq!(
        err,
        IqmError::UnexpectedEof {
            context: "iqm header"
        },
        "expected UnexpectedEof on short buffer"
    );

    let base = build_full_synthetic_iqm();

    // Missing NUL terminator in magic
    let mut bad_magic = base.clone();
    bad_magic[15] = b'!';
    assert_eq!(
        IqmModel::parse(&bad_magic),
        Err(IqmError::InvalidMagic),
        "corrupt magic must return InvalidMagic"
    );

    // Unsupported version
    let mut bad_ver = base.clone();
    bad_ver[16..20].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&bad_ver),
        Err(IqmError::UnsupportedVersion { found: 1 }),
        "version 1 must return UnsupportedVersion"
    );

    // Invalid filesize (> 16 MiB and < header size)
    let mut huge_size = base.clone();
    let over_limit = to_u32((16_usize << 20) + 1);
    huge_size[20..24].copy_from_slice(&over_limit.to_le_bytes());
    assert!(
        matches!(
            IqmModel::parse(&huge_size),
            Err(IqmError::InvalidFileSize { .. })
        ),
        "oversized filesize must return InvalidFileSize"
    );
    let mut tiny_size = base.clone();
    tiny_size[20..24].copy_from_slice(&64_u32.to_le_bytes());
    assert!(
        matches!(
            IqmModel::parse(&tiny_size),
            Err(IqmError::InvalidFileSize { .. })
        ),
        "filesize < 124 must return InvalidFileSize"
    );

    // Too many joints (> IQM_MAX_JOINTS)
    let mut too_many_joints = base.clone();
    let bad_joint_count = to_u32(IQM_MAX_JOINTS + 1);
    too_many_joints[68..72].copy_from_slice(&bad_joint_count.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&too_many_joints),
        Err(IqmError::TooManyJoints {
            count: bad_joint_count
        }),
        "joint count > 128 must return TooManyJoints"
    );

    // Pose/joint mismatch
    let mut pose_mismatch = base;
    pose_mismatch[76..80].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&pose_mismatch),
        Err(IqmError::PoseJointMismatch {
            poses: 1,
            joints: 2
        }),
        "mismatched pose/joint count must return PoseJointMismatch"
    );

    // Verify Display + std::error::Error trait implementation.
    let err_obj: Box<dyn Error> = Box::new(IqmError::InvalidMagic);
    assert!(
        !err_obj.to_string().is_empty(),
        "IqmError Display output must be non-empty"
    );
}

#[test]
fn iqm_parse_rejects_invalid_sections() {
    let base = build_full_synthetic_iqm();

    // Missing required vertex array (overwrite IQM_NORMAL type to IQM_CUSTOM=0x10)
    let ofs_va = usize::try_from(u32::from_le_bytes([base[52], base[53], base[54], base[55]]))
        .expect("ofs_va");
    let mut missing_normal = base.clone();
    let normal_va = ofs_va + 2 * 20;
    missing_normal[normal_va..normal_va + 4].copy_from_slice(&0x10_u32.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&missing_normal),
        Err(IqmError::MissingVertexArray { kind: "IQM_NORMAL" }),
        "missing IQM_NORMAL must return MissingVertexArray"
    );

    // Unsupported vertex array format (IQM_SHORT)
    let mut bad_va_fmt = base.clone();
    bad_va_fmt[ofs_va + 8..ofs_va + 12].copy_from_slice(&IQM_SHORT.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&bad_va_fmt),
        Err(IqmError::InvalidVertexArray {
            array_type: IQM_POSITION,
            format: IQM_SHORT,
            size: 3
        }),
        "unsupported IQM_SHORT format must return InvalidVertexArray"
    );

    // Out-of-range triangle vertex index
    let ofs_tris = usize::try_from(u32::from_le_bytes([base[60], base[61], base[62], base[63]]))
        .expect("ofs_tris");
    let mut bad_tri = base.clone();
    bad_tri[ofs_tris + 4..ofs_tris + 8].copy_from_slice(&4_u32.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&bad_tri),
        Err(IqmError::InvalidTriangleIndex {
            triangle: 0,
            vertex: 4,
            num_vertices: 4
        }),
        "vertex index == num_vertices must return InvalidTriangleIndex"
    );

    // Invalid joint parent (-2 and >= num_joints)
    let ofs_joints = usize::try_from(u32::from_le_bytes([base[72], base[73], base[74], base[75]]))
        .expect("ofs_joints");
    let mut bad_parent_neg = base.clone();
    bad_parent_neg[ofs_joints + 4..ofs_joints + 8].copy_from_slice(&(-2_i32).to_le_bytes());
    assert_eq!(
        IqmModel::parse(&bad_parent_neg),
        Err(IqmError::InvalidJointParent {
            joint: 0,
            parent: -2
        }),
        "parent < -1 must return InvalidJointParent"
    );
    let mut bad_parent_hi = base.clone();
    bad_parent_hi[ofs_joints + 4..ofs_joints + 8].copy_from_slice(&2_i32.to_le_bytes());
    assert_eq!(
        IqmModel::parse(&bad_parent_hi),
        Err(IqmError::InvalidJointParent {
            joint: 0,
            parent: 2
        }),
        "parent >= num_joints must return InvalidJointParent"
    );

    // Out-of-bounds offset overflow
    let mut overflow_ofs = base;
    overflow_ofs[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(
        matches!(
            IqmModel::parse(&overflow_ofs),
            Err(IqmError::OutOfBounds { .. })
        ),
        "u32::MAX mesh offset must return OutOfBounds"
    );
}

#[test]
fn iqm_parse_never_panics_on_truncated_prefixes_or_garbage() {
    let valid = build_full_synthetic_iqm();
    for len in 0..valid.len() {
        let res = IqmModel::parse(&valid[..len]);
        assert!(
            res.is_err(),
            "truncated prefix of length {len} must return Err"
        );
    }

    // Deterministic LCG garbage inputs of various lengths.
    let mut state = 0x1234_5678_u32;
    for len in [0_usize, 1, 16, 123, 124, 256, 512] {
        let mut garbage = Vec::with_capacity(len);
        for _ in 0..len {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            garbage.push(u8::try_from((state >> 24) & 0xff).unwrap_or(0));
        }
        assert!(
            IqmModel::parse(&garbage).is_err(),
            "random garbage of length {len} must return Err"
        );
    }
}

fn transform_point_3x4(mat: &[f32; 12], p: [f32; 3]) -> [f32; 3] {
    [
        mat[0] * p[0] + mat[1] * p[1] + mat[2] * p[2] + mat[3],
        mat[4] * p[0] + mat[5] * p[1] + mat[6] * p[2] + mat[7],
        mat[8] * p[0] + mat[9] * p[1] + mat[10] * p[2] + mat[11],
    ]
}

#[test]
fn joint_matrix_identity_translation_scale_and_rotations() {
    // Identity quaternion + unit scale + zero translation -> 3x4 identity.
    let id = joint_matrix([0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0]);
    let expected_id = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    assert_eq!(id, expected_id, "identity joint_matrix mismatch");

    // Translation + non-uniform scale with identity rotation.
    let st = joint_matrix([10.0, -20.0, 30.0], [0.0, 0.0, 0.0, 1.0], [2.0, 3.0, 4.0]);
    let expected_st = [
        2.0, 0.0, 0.0, 10.0, 0.0, 3.0, 0.0, -20.0, 0.0, 0.0, 4.0, 30.0,
    ];
    assert_eq!(st, expected_st, "scale+translate joint_matrix mismatch");

    // +90 degree rotation around Z: quat = [0, 0, sin(45 deg), cos(45 deg)].
    let rot_z = joint_matrix(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
        [1.0, 1.0, 1.0],
    );
    let px = transform_point_3x4(&rot_z, [1.0, 0.0, 0.0]);
    let py = transform_point_3x4(&rot_z, [0.0, 1.0, 0.0]);
    let pz = transform_point_3x4(&rot_z, [0.0, 0.0, 1.0]);
    assert!(
        approx_eq(px[0], 0.0, 1e-5) && approx_eq(px[1], 1.0, 1e-5) && approx_eq(px[2], 0.0, 1e-5),
        "+90 deg Z rot of (1,0,0) should be (0,1,0), got {px:?}"
    );
    assert!(
        approx_eq(py[0], -1.0, 1e-5) && approx_eq(py[1], 0.0, 1e-5) && approx_eq(py[2], 0.0, 1e-5),
        "+90 deg Z rot of (0,1,0) should be (-1,0,0), got {py:?}"
    );
    assert!(
        approx_eq(pz[0], 0.0, 1e-5) && approx_eq(pz[1], 0.0, 1e-5) && approx_eq(pz[2], 1.0, 1e-5),
        "+90 deg Z rot of (0,0,1) should be (0,0,1), got {pz:?}"
    );

    // +90 degree rotation around X: quat = [sin(45 deg), 0, 0, cos(45 deg)] sends (0,1,0) -> (0,0,1).
    let rot_x = joint_matrix(
        [5.0, -3.0, 2.0],
        [FRAC_1_SQRT_2, 0.0, 0.0, FRAC_1_SQRT_2],
        [2.0, 3.0, 4.0],
    );
    // Row 0: scale[0]*[1,0,0] + 5 = [2, 0, 0, 5]
    // Row 1: scale[1]*[0,0,-1] - 3 = [0, 0, -3, -3]
    // Row 2: scale[2]*[0,1,0] + 2 = [0, 4, 0, 2]
    // Point (1, 1, 1) -> (2+5, -3-3, 4+2) = (7, -6, 6).
    let combined = transform_point_3x4(&rot_x, [1.0, 1.0, 1.0]);
    assert!(
        approx_eq(combined[0], 7.0, 1e-5)
            && approx_eq(combined[1], -6.0, 1e-5)
            && approx_eq(combined[2], 6.0, 1e-5),
        "combined scale+rotX+translate mismatch: got {combined:?}"
    );
}
