//! Integration tests for `tess` (`tr_shade.c`, `tr_surface.c`) and `scene`
//! (`tr_scene.c`, `tr_main.c`).

use ioq3_qcommon::q_math::{dot_product, vector_length, vector_subtract};
use ioq3_renderer::curve::{DrawVert, subdivide_patch_to_grid};
use ioq3_renderer::frustum::{Orientationr, ViewParms};
use ioq3_renderer::light::{DLight, EntityLight};
use ioq3_renderer::model::{Md3Surface, Md3XyzNormal};
use ioq3_renderer::noise::NoiseTable;
use ioq3_renderer::scene::{
    Draw2dCmd, DrawSurf, DrawSurfKey, DrawSurfKind, PORTAL_ENTITY_MATCH_DIST, QSORT_FOGNUM_SHIFT,
    QSORT_REFENTITYNUM_SHIFT, QSORT_SHADERNUM_SHIFT, SceneLight, SceneState,
};
use ioq3_renderer::shade_calc::WaveTables;
use ioq3_renderer::shader::{
    AlphaGen, DeformStage, GenFunc, LIGHTMAP_NONE, MipMode, RgbGen, ShaderRegistry, ShaderSort,
    ShaderStage, TcGen, TcModInfo, WaveForm,
};
use ioq3_renderer::tess::{
    DEFAULT_PORTAL_RANGE, DEFAULT_RAIL_SEGMENT_LENGTH, DlightBackfaceMode, FogEyePosition,
    LIGHTNING_BOLT_WIDTH, ShaderCommands,
};
use ioq3_renderer::{
    MAX_DLIGHTS, MAX_REFENTITIES, PolyVert, QHandle, REFENTITYNUM_WORLD, RefEntity, RefEntityType,
};

const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} +/- {tol}, got {actual}"
    );
}

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], tol: f32, label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "{label}[{i}]: expected {} +/- {tol}, got {}",
            expected[i],
            actual[i]
        );
    }
}

fn assert_vec2_approx(actual: [f32; 2], expected: [f32; 2], tol: f32, label: &str) {
    for i in 0..2 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "{label}[{i}]: expected {} +/- {tol}, got {}",
            expected[i],
            actual[i]
        );
    }
}

fn make_draw_vert(
    xyz: [f32; 3],
    normal: [f32; 3],
    st: [f32; 2],
    lightmap: [f32; 2],
    color: [u8; 4],
) -> DrawVert {
    DrawVert {
        xyz,
        st,
        lightmap,
        normal,
        color,
    }
}

fn make_poly_vert(xyz: [f32; 3], st: [f32; 2], modulate: [u8; 4]) -> PolyVert {
    PolyVert { xyz, st, modulate }
}

fn default_view_at_origin() -> ViewParms {
    ViewParms {
        or: Orientationr {
            origin: [0.0, 0.0, 0.0],
            axis: IDENTITY_AXIS,
            view_origin: [0.0, 0.0, 0.0],
            model_matrix: [0.0; 16],
        },
        fov_x: 90.0,
        fov_y: 90.0,
        z_far: 1024.0,
        ..ViewParms::default()
    }
}

fn encode_lat_lng_z_up() -> u16 {
    // lng = 0 => cos(0) = 1.0 along +Z, sin(0) = 0.0 along X/Y.
    0
}

fn encode_lat_lng_x_pos() -> u16 {
    // lat = 0 => cos(0) = 1.0, sin(0) = 0.0; lng = 64 => 90 deg => sin = 1.0, cos = 0.0.
    64
}

#[test]
fn tess_clear_resets_all_buffers_and_state() {
    let mut tess = ShaderCommands::new();
    let v = make_draw_vert(
        [1.0, 2.0, 3.0],
        [0.0, 0.0, 1.0],
        [0.5, 0.5],
        [0.2, 0.3],
        [10, 20, 30, 40],
    );
    tess.add_draw_verts(&[v, v, v], &[0, 1, 2]);
    tess.dlight_bits = 0b1010;
    tess.fog_num = 3;
    tess.shader_time = 4.25;

    let stage = ShaderStage {
        active: true,
        rgb_gen: RgbGen::Identity,
        alpha_gen: AlphaGen::Identity,
        ..ShaderStage::default()
    };
    tess.evaluate_stage(
        &stage,
        &WaveTables::new(),
        &NoiseTable::new(1),
        [0.0; 3],
        [255; 4],
        [0.0; 2],
        &EntityLight::default(),
    );
    assert_eq!(tess.xyz.len(), 3, "should have 3 verts before clear");
    assert_eq!(
        tess.stage_colors.len(),
        3,
        "should have 3 stage colors before clear"
    );

    tess.clear();
    assert!(tess.xyz.is_empty(), "xyz should be cleared");
    assert!(tess.normal.is_empty(), "normal should be cleared");
    assert!(tess.tex_coords.is_empty(), "tex_coords should be cleared");
    assert!(
        tess.lightmap_coords.is_empty(),
        "lightmap_coords should be cleared"
    );
    assert!(
        tess.vertex_colors.is_empty(),
        "vertex_colors should be cleared"
    );
    assert!(tess.indices.is_empty(), "indices should be cleared");
    assert!(
        tess.stage_colors.is_empty(),
        "stage_colors should be cleared"
    );
    assert!(
        tess.stage_tex_coords.is_empty(),
        "stage_tex_coords should be cleared"
    );
    assert_eq!(tess.dlight_bits, 0, "dlight_bits should reset");
    assert_eq!(tess.fog_num, 0, "fog_num should reset");
    assert!(
        tess.shader_time.abs() < 1e-12,
        "shader_time should reset (got {})",
        tess.shader_time
    );
}

#[test]
fn add_draw_verts_accumulates_and_offsets_indices() {
    let mut tess = ShaderCommands::new();
    let tri = [
        make_draw_vert(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0],
            [0.1, 0.1],
            [255, 0, 0, 255],
        ),
        make_draw_vert(
            [10.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0],
            [0.2, 0.1],
            [0, 255, 0, 255],
        ),
        make_draw_vert(
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0],
            [0.1, 0.2],
            [0, 0, 255, 255],
        ),
    ];
    tess.add_draw_verts(&tri, &[0, 1, 2]);

    let quad = [
        make_draw_vert(
            [1.0, 1.0, 5.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0],
            [0.5, 0.5],
            [100, 110, 120, 200],
        ),
        make_draw_vert(
            [2.0, 1.0, 5.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0],
            [0.6, 0.5],
            [100, 110, 120, 200],
        ),
        make_draw_vert(
            [2.0, 2.0, 5.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0],
            [0.6, 0.6],
            [100, 110, 120, 200],
        ),
        make_draw_vert(
            [1.0, 2.0, 5.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0],
            [0.5, 0.6],
            [100, 110, 120, 200],
        ),
    ];
    tess.add_draw_verts(&quad, &[0, 1, 2, 0, 2, 3]);

    assert_eq!(tess.xyz.len(), 7, "expected 3 + 4 vertices");
    assert_eq!(tess.normal.len(), 7, "normal count should match xyz");
    assert_eq!(
        tess.tex_coords.len(),
        7,
        "tex_coords count should match xyz"
    );
    assert_eq!(
        tess.lightmap_coords.len(),
        7,
        "lightmap_coords count should match xyz"
    );
    assert_eq!(
        tess.vertex_colors.len(),
        7,
        "vertex_colors count should match xyz"
    );
    assert_eq!(
        tess.indices,
        vec![0, 1, 2, 3, 4, 5, 3, 5, 6],
        "second batch indices must be offset by prior vertex count"
    );
    assert_eq!(
        tess.vertex_colors[3],
        [100, 110, 120, 200],
        "vertex color preserved"
    );
    assert_vec2_approx(
        tess.lightmap_coords[5],
        [0.6, 0.6],
        1e-6,
        "lightmap coord preserved",
    );
}

#[test]
fn add_grid_mesh_tessellates_patch_at_fine_and_coarse_lod() {
    // 3x3 curved arch patch in X-Z.
    let mut ctrl = Vec::with_capacity(9);
    for row in 0..3 {
        let pos_y = f32::from(u8::try_from(row).expect("row fits u8")) * 64.0;
        let tex_v = f32::from(u8::try_from(row).expect("row fits u8")) * 0.5;
        for col in 0..3 {
            let pos_x = f32::from(u8::try_from(col).expect("col fits u8")) * 64.0;
            let pos_z = if col == 1 { 48.0 } else { 0.0 };
            let tex_u = f32::from(u8::try_from(col).expect("col fits u8")) * 0.5;
            ctrl.push(make_draw_vert(
                [pos_x, pos_y, pos_z],
                [0.0, 0.0, 1.0],
                [tex_u, tex_v],
                [tex_u, tex_v],
                [255, 255, 255, 255],
            ));
        }
    }
    let grid = subdivide_patch_to_grid(3, 3, &ctrl);

    let mut fine = ShaderCommands::new();
    fine.add_grid_mesh(&grid, 100.0);

    let mut coarse = ShaderCommands::new();
    coarse.add_grid_mesh(&grid, 0.0);

    assert!(
        fine.xyz.len() > coarse.xyz.len(),
        "fine LOD ({}) should have more vertices than coarse LOD ({})",
        fine.xyz.len(),
        coarse.xyz.len()
    );
    assert!(
        fine.indices.len() > coarse.indices.len(),
        "fine LOD ({}) should have more indices than coarse LOD ({})",
        fine.indices.len(),
        coarse.indices.len()
    );
    let (expected_coarse_verts, expected_coarse_indices) =
        ioq3_renderer::curve::tessellate_grid_at_lod(&grid, 0.0);
    assert_eq!(
        coarse.xyz.len(),
        expected_coarse_verts.len(),
        "add_grid_mesh must match curve::tessellate_grid_at_lod vertex count"
    );
    assert_eq!(
        coarse.indices, expected_coarse_indices,
        "add_grid_mesh must match curve::tessellate_grid_at_lod indices"
    );
    let max_fine_idx = u32::try_from(fine.xyz.len()).expect("len fits u32");
    for &idx in &fine.indices {
        assert!(
            idx < max_fine_idx,
            "index {idx} out of bounds for {}",
            fine.xyz.len()
        );
    }
}

#[test]
fn add_md3_surface_static_and_interpolated_frames() {
    let surface = Md3Surface {
        name: "body".to_owned(),
        flags: 0,
        num_frames: 2,
        shaders: Vec::new(),
        triangles: vec![[0, 1, 2]],
        tex_coords: vec![[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]],
        xyz_normals: vec![
            // Frame 0: x = 1.0 (64 / 64), normal +Z
            Md3XyzNormal {
                xyz: [64, 0, 0],
                normal: encode_lat_lng_z_up(),
            },
            Md3XyzNormal {
                xyz: [64, 64, 0],
                normal: encode_lat_lng_z_up(),
            },
            Md3XyzNormal {
                xyz: [64, 0, 64],
                normal: encode_lat_lng_z_up(),
            },
            // Frame 1: x = 3.0 (192 / 64), normal +X
            Md3XyzNormal {
                xyz: [192, 0, 0],
                normal: encode_lat_lng_x_pos(),
            },
            Md3XyzNormal {
                xyz: [192, 64, 0],
                normal: encode_lat_lng_x_pos(),
            },
            Md3XyzNormal {
                xyz: [192, 0, 64],
                normal: encode_lat_lng_x_pos(),
            },
        ],
    };

    // When frame == old_frame, backlerp is ignored (matches RB_SurfaceMesh).
    let mut tess = ShaderCommands::new();
    tess.add_md3_surface(&surface, 0, 0, 0.5);
    assert_eq!(tess.xyz.len(), 3, "frame 0 should emit 3 vertices");
    assert_eq!(tess.indices, vec![0, 1, 2], "frame 0 indices");
    assert_vec3_approx(tess.xyz[0], [1.0, 0.0, 0.0], 1e-5, "frame 0 xyz[0]");
    assert_vec3_approx(tess.normal[0], [0.0, 0.0, 1.0], 1e-2, "frame 0 normal +Z");

    // Append interpolated surface: backlerp = 0.25 => 0.25*1.0 + 0.75*3.0 = 2.5.
    tess.add_md3_surface(&surface, 1, 0, 0.25);
    assert_eq!(
        tess.xyz.len(),
        6,
        "appended surface should have 6 total verts"
    );
    assert_eq!(
        tess.indices,
        vec![0, 1, 2, 3, 4, 5],
        "appended MD3 indices offset by 3"
    );
    assert_vec3_approx(tess.xyz[3], [2.5, 0.0, 0.0], 1e-5, "lerped xyz[3]");
    assert_vec2_approx(
        tess.tex_coords[5],
        [0.5, 1.0],
        1e-6,
        "MD3 tex_coord preserved",
    );
    let norm_len = vector_length(&tess.normal[3]);
    assert_approx(
        norm_len,
        1.0,
        1e-3,
        "lerped MD3 normal should be unit length",
    );

    // Empty surface does nothing.
    let empty = Md3Surface {
        name: "empty".to_owned(),
        flags: 0,
        num_frames: 0,
        shaders: Vec::new(),
        triangles: vec![[0, 1, 2]],
        tex_coords: Vec::new(),
        xyz_normals: Vec::new(),
    };
    tess.add_md3_surface(&empty, 0, 0, 0.0);
    assert_eq!(tess.xyz.len(), 6, "empty MD3 surface must not add vertices");
    assert_eq!(
        tess.indices.len(),
        6,
        "empty MD3 surface must not add indices"
    );
}

#[test]
fn add_poly_fan_triangulation_and_degenerate_rejection() {
    let mut tess = ShaderCommands::new();
    let p0 = make_poly_vert([0.0, 0.0, 0.0], [0.0, 0.0], [255, 128, 64, 255]);
    let p1 = make_poly_vert([1.0, 0.0, 0.0], [1.0, 0.0], [255, 128, 64, 255]);
    tess.add_poly(&[]);
    tess.add_poly(&[p0]);
    tess.add_poly(&[p0, p1]);
    assert!(
        tess.xyz.is_empty(),
        "polygons with < 3 verts must be ignored"
    );

    // 5-vertex pentagon -> 3 fan triangles.
    let pentagon = [
        make_poly_vert([0.0, 0.0, 0.0], [0.0, 0.0], [10, 20, 30, 40]),
        make_poly_vert([2.0, 0.0, 0.0], [1.0, 0.0], [10, 20, 30, 40]),
        make_poly_vert([3.0, 2.0, 0.0], [1.0, 0.5], [10, 20, 30, 40]),
        make_poly_vert([1.0, 3.0, 0.0], [0.5, 1.0], [10, 20, 30, 40]),
        make_poly_vert([-1.0, 2.0, 0.0], [0.0, 0.5], [10, 20, 30, 40]),
    ];
    tess.add_poly(&pentagon);
    assert_eq!(tess.xyz.len(), 5, "pentagon emits 5 verts");
    assert_eq!(
        tess.indices,
        vec![0, 1, 2, 0, 2, 3, 0, 3, 4],
        "pentagon fan triangulation"
    );
    assert_eq!(
        tess.vertex_colors[2],
        [10, 20, 30, 40],
        "modulate color preserved"
    );

    // Append a triangle -> indices offset by +5.
    tess.add_poly(&pentagon[..3]);
    assert_eq!(tess.xyz.len(), 8, "total 5 + 3 verts");
    assert_eq!(
        &tess.indices[9..],
        &[5, 6, 7],
        "second poly fan indices offset by prior vertex count"
    );
}

#[test]
fn add_sprite_unrotated_and_rotated_90_degrees() {
    let mut tess = ShaderCommands::new();
    let origin = [10.0, 20.0, 30.0];
    let color = [200, 150, 100, 180];
    tess.add_sprite(origin, 5.0, 0.0, IDENTITY_AXIS, color);

    assert_eq!(tess.xyz.len(), 4, "sprite emits 4 verts");
    assert_eq!(
        tess.indices,
        vec![0, 1, 3, 3, 1, 2],
        "RB_AddQuadStamp index layout"
    );
    assert_vec3_approx(tess.xyz[0], [10.0, 25.0, 35.0], 1e-5, "top-left corner");
    assert_vec3_approx(tess.xyz[1], [10.0, 15.0, 35.0], 1e-5, "top-right corner");
    assert_vec3_approx(tess.xyz[2], [10.0, 15.0, 25.0], 1e-5, "bottom-right corner");
    assert_vec3_approx(tess.xyz[3], [10.0, 25.0, 25.0], 1e-5, "bottom-left corner");
    for i in 0..4 {
        assert_vec3_approx(
            tess.normal[i],
            [-1.0, 0.0, 0.0],
            1e-6,
            "sprite faces -forward",
        );
        assert_eq!(tess.vertex_colors[i], color, "sprite color on all 4 verts");
    }
    assert_vec2_approx(tess.tex_coords[0], [0.0, 0.0], 1e-6, "st[0]");
    assert_vec2_approx(tess.tex_coords[1], [1.0, 0.0], 1e-6, "st[1]");
    assert_vec2_approx(tess.tex_coords[2], [1.0, 1.0], 1e-6, "st[2]");
    assert_vec2_approx(tess.tex_coords[3], [0.0, 1.0], 1e-6, "st[3]");

    // 90-degree rotation: left = -5*Z, up = +5*Y.
    tess.clear();
    tess.add_sprite(origin, 5.0, 90.0, IDENTITY_AXIS, color);
    assert_vec3_approx(tess.xyz[0], [10.0, 25.0, 25.0], 1e-4, "rotated 90 corner 0");
    assert_vec3_approx(tess.xyz[1], [10.0, 25.0, 35.0], 1e-4, "rotated 90 corner 1");
    assert_vec3_approx(tess.xyz[2], [10.0, 15.0, 35.0], 1e-4, "rotated 90 corner 2");
    assert_vec3_approx(tess.xyz[3], [10.0, 15.0, 25.0], 1e-4, "rotated 90 corner 3");
}

#[test]
fn add_beam_geometry_width_and_degenerate_guard() {
    let mut tess = ShaderCommands::new();
    tess.add_beam(
        [5.0, 5.0, 5.0],
        [5.0, 5.0, 5.0],
        10.0,
        [0.0, 0.0, 100.0],
        [255; 4],
    );
    assert!(
        tess.xyz.is_empty(),
        "zero-length beam must emit no geometry"
    );

    let start = [0.0, 0.0, 0.0];
    let end = [100.0, 0.0, 0.0];
    let width = 12.0;
    let color = [255, 64, 32, 200];
    tess.add_beam(start, end, width, [50.0, 0.0, 100.0], color);

    assert_eq!(tess.xyz.len(), 4, "beam emits 4 verts");
    assert_eq!(tess.indices, vec![0, 1, 2, 2, 1, 3], "beam quad indices");
    let start_span = vector_length(&vector_subtract(&tess.xyz[0], &tess.xyz[1]));
    let end_span = vector_length(&vector_subtract(&tess.xyz[2], &tess.xyz[3]));
    assert_approx(start_span, width, 1e-4, "beam width at start");
    assert_approx(end_span, width, 1e-4, "beam width at end");
    assert_eq!(tess.vertex_colors[0], color, "beam vertex color");

    // Collinear view_org still produces non-degenerate beam of requested width.
    tess.clear();
    tess.add_beam(start, end, width, [-50.0, 0.0, 0.0], color);
    assert_eq!(
        tess.xyz.len(),
        4,
        "collinear view_org fallback still emits quad"
    );
    let fallback_span = vector_length(&vector_subtract(&tess.xyz[0], &tess.xyz[1]));
    assert_approx(fallback_span, width, 1e-4, "fallback beam width");
}

#[test]
fn add_rail_core_geometry_colors_and_uv_tiling() {
    let mut tess = ShaderCommands::new();
    tess.add_rail_core(
        [1.0, 2.0, 3.0],
        [1.0, 2.0, 3.0],
        [0.0, 0.0, 50.0],
        6.0,
        [255; 4],
    );
    assert!(
        tess.xyz.is_empty(),
        "degenerate rail core must emit nothing"
    );

    let color = [200, 100, 40, 255];
    tess.add_rail_core(
        [0.0, 0.0, 0.0],
        [512.0, 0.0, 0.0],
        [256.0, 0.0, 100.0],
        6.0,
        color,
    );
    assert_eq!(tess.xyz.len(), 4, "rail core emits 4 verts");
    assert_eq!(tess.indices, vec![0, 1, 2, 2, 1, 3], "rail core indices");
    assert_eq!(
        tess.vertex_colors[0],
        [50, 25, 10, 255],
        "first vertex of DoRailCore scales RGB by 0.25"
    );
    assert_eq!(tess.vertex_colors[1], color, "v1 has full entity color");
    assert_eq!(tess.vertex_colors[2], color, "v2 has full entity color");
    assert_eq!(tess.vertex_colors[3], color, "v3 has full entity color");
    assert_vec2_approx(tess.tex_coords[0], [0.0, 0.0], 1e-6, "rail start u=0, v=0");
    assert_vec2_approx(
        tess.tex_coords[2],
        [2.0, 0.0],
        1e-6,
        "rail end u=len/256=2.0",
    );
    let span = vector_length(&vector_subtract(&tess.xyz[0], &tess.xyz[1]));
    assert_approx(
        span,
        12.0,
        1e-4,
        "DoRailCore offsets +width and -width => 2*width",
    );
}

#[test]
fn add_rail_rings_segment_spacing_and_radius() {
    let mut tess = ShaderCommands::new();
    tess.add_rail_rings([0.0; 3], [0.0; 3], 4.0, [255; 4]);
    assert!(tess.xyz.is_empty(), "zero-length rail rings emits nothing");

    // Short shot (< 32 units): 1 disc at start.
    tess.add_rail_rings([0.0, 0.0, 0.0], [20.0, 0.0, 0.0], 4.0, [0, 255, 255, 255]);
    assert_eq!(tess.xyz.len(), 4, "short rail emits 1 disc (4 verts)");
    assert_eq!(tess.indices.len(), 6, "short rail emits 1 disc (6 indices)");
    for pt in &tess.xyz {
        assert_approx(pt[0], 0.0, 1e-5, "short disc lies on x=0 plane");
        assert_approx(
            vector_length(pt),
            4.0,
            1e-4,
            "disc corner distance equals radius",
        );
    }

    // 96-unit shot: floor(96 / 32) = 3, DoRailDiscs decrements to 2 discs and skips first step.
    tess.clear();
    let radius = 6.0;
    tess.add_rail_rings(
        [0.0, 0.0, 0.0],
        [96.0, 0.0, 0.0],
        radius,
        [128, 255, 64, 255],
    );
    assert_eq!(tess.xyz.len(), 8, "96-unit rail emits 2 discs (8 verts)");
    assert_eq!(
        tess.indices.len(),
        12,
        "96-unit rail emits 2 discs (12 indices)"
    );
    for pt in &tess.xyz[..4] {
        assert_approx(
            pt[0],
            DEFAULT_RAIL_SEGMENT_LENGTH,
            1e-4,
            "first disc offset by 1 segment",
        );
        let center_offset = vector_subtract(pt, &[DEFAULT_RAIL_SEGMENT_LENGTH, 0.0, 0.0]);
        assert_approx(
            vector_length(&center_offset),
            radius,
            1e-4,
            "first disc radius",
        );
    }
    for pt in &tess.xyz[4..8] {
        assert_approx(
            pt[0],
            DEFAULT_RAIL_SEGMENT_LENGTH * 2.0,
            1e-4,
            "second disc at 2 * segment length",
        );
    }
}

#[test]
fn add_lightning_emits_four_crossed_ribbons() {
    let mut tess = ShaderCommands::new();
    let color = [160, 200, 255, 255];
    tess.add_lightning(
        [0.0, 0.0, 0.0],
        [256.0, 0.0, 0.0],
        [128.0, 0.0, 100.0],
        color,
    );

    assert_eq!(tess.xyz.len(), 16, "lightning emits 4 ribbons * 4 verts");
    assert_eq!(
        tess.indices.len(),
        24,
        "lightning emits 4 ribbons * 6 indices"
    );

    let mut axes = [[0.0_f32; 3]; 4];
    for (ribbon, axis_slot) in axes.iter_mut().enumerate() {
        let base = ribbon * 4;
        let span_vec = vector_subtract(&tess.xyz[base], &tess.xyz[base + 1]);
        assert_approx(
            vector_length(&span_vec),
            LIGHTNING_BOLT_WIDTH * 2.0,
            1e-4,
            "each lightning ribbon spans 2 * LIGHTNING_BOLT_WIDTH",
        );
        *axis_slot = span_vec;
    }
    // Ribbon 0 and ribbon 2 are rotated by 2 * 45 = 90 degrees around +X.
    let dot_0_2 = dot_product(&axes[0], &axes[2]);
    assert_approx(
        dot_0_2,
        0.0,
        1e-3,
        "ribbon 0 and ribbon 2 must be orthogonal",
    );
}

#[test]
fn apply_deforms_move_wave_bulge_and_normals() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(77);

    let mut tess = ShaderCommands::new();
    tess.add_draw_verts(
        &[
            make_draw_vert(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.25, 0.0],
                [0.0, 0.0],
                [255; 4],
            ),
            make_draw_vert(
                [10.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.5, 0.0],
                [0.0, 0.0],
                [255; 4],
            ),
            make_draw_vert(
                [0.0, 10.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.75, 0.0],
                [0.0, 0.0],
                [255; 4],
            ),
        ],
        &[0, 1, 2],
    );
    tess.shader_time = 0.25;
    let const_wave = WaveForm {
        func: GenFunc::Square,
        base: 2.0,
        amplitude: 0.0,
        phase: 0.0,
        frequency: 0.0,
    };
    tess.apply_deforms(
        &[
            DeformStage::Move {
                move_vector: [1.0, -2.0, 0.5],
                wave: const_wave,
            },
            DeformStage::Wave {
                spread: 0.0,
                wave: WaveForm {
                    func: GenFunc::Sin,
                    base: 3.0,
                    amplitude: 0.0,
                    phase: 0.0,
                    frequency: 0.0,
                },
            },
        ],
        &tables,
        &noise,
        [0.0; 3],
        IDENTITY_AXIS,
    );
    // Move adds [2, -4, 1], Wave adds [0, 0, 3] along normal => [2, -4, 4] for v0.
    assert_vec3_approx(
        tess.xyz[0],
        [2.0, -4.0, 4.0],
        1e-5,
        "Move + Wave displacement",
    );

    let z_before = tess.xyz[0][2];
    tess.apply_deforms(
        &[
            DeformStage::Bulge {
                width: 4.0,
                height: 5.0,
                speed: 1.0,
            },
            DeformStage::Normals {
                amplitude: 0.5,
                frequency: 1.0,
            },
        ],
        &tables,
        &noise,
        [0.0; 3],
        IDENTITY_AXIS,
    );
    assert!(
        (tess.xyz[0][2] - z_before).abs() > 1e-3,
        "Bulge should displace vertex along normal"
    );
    assert_approx(
        vector_length(&tess.normal[0]),
        1.0,
        1e-4,
        "DeformStage::Normals keeps unit length",
    );
}

#[test]
fn apply_deforms_autosprite() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(77);

    let mut tess = ShaderCommands::new();
    let quad = [
        make_draw_vert(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0],
            [0.0, 0.0],
            [200, 100, 50, 255],
        ),
        make_draw_vert(
            [10.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0],
            [0.0, 0.0],
            [1, 2, 3, 4],
        ),
        make_draw_vert(
            [10.0, 10.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0],
            [0.0, 0.0],
            [1, 2, 3, 4],
        ),
        make_draw_vert(
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0],
            [0.0, 0.0],
            [1, 2, 3, 4],
        ),
    ];
    tess.add_draw_verts(&quad, &[0, 1, 2, 0, 2, 3]);
    tess.apply_deforms(
        &[DeformStage::Autosprite],
        &tables,
        &noise,
        [0.0; 3],
        IDENTITY_AXIS,
    );
    assert_eq!(
        tess.indices,
        vec![0, 1, 3, 3, 1, 2],
        "Autosprite rebuilds quad indices"
    );
    for pt in &tess.xyz {
        assert_approx(
            pt[0],
            5.0,
            1e-4,
            "Autosprite quad lies on plane x = midpoint.x (5.0)",
        );
    }
    assert_vec3_approx(
        tess.normal[0],
        [-1.0, 0.0, 0.0],
        1e-6,
        "Autosprite faces -view_axis[0]",
    );
    assert_eq!(
        tess.vertex_colors[3],
        [200, 100, 50, 255],
        "Autosprite propagates v0 color"
    );
}

#[test]
fn apply_deforms_autosprite2() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(77);

    // Autosprite2 pivots an elongated quad along its major Z axis toward camera forward (+X).
    let mut tess = ShaderCommands::new();
    let tall_quad = [
        make_draw_vert(
            [-2.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0],
            [0.0, 0.0],
            [255; 4],
        ),
        make_draw_vert(
            [2.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0],
            [0.0, 0.0],
            [255; 4],
        ),
        make_draw_vert(
            [2.0, 0.0, 20.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0],
            [0.0, 0.0],
            [255; 4],
        ),
        make_draw_vert(
            [-2.0, 0.0, 20.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0],
            [0.0, 0.0],
            [255; 4],
        ),
    ];
    tess.add_draw_verts(&tall_quad, &[0, 1, 2, 0, 2, 3]);
    tess.apply_deforms(
        &[DeformStage::Autosprite2],
        &tables,
        &noise,
        [0.0; 3],
        IDENTITY_AXIS,
    );
    for pt in &tess.xyz {
        assert_approx(pt[0], 0.0, 1e-4, "Autosprite2 rotates minor axis out of X");
        assert_approx(
            pt[1].abs(),
            2.0,
            1e-4,
            "Autosprite2 preserves half-width along Y",
        );
    }
}

fn make_stage_test_tess() -> ShaderCommands {
    let mut tess = ShaderCommands::new();
    tess.add_draw_verts(
        &[
            make_draw_vert(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0],
                [0.0, 0.0],
                [100, 150, 200, 80],
            ),
            make_draw_vert(
                [128.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.5, 0.5],
                [0.0, 0.0],
                [50, 60, 70, 120],
            ),
            make_draw_vert(
                [300.0, 0.0, 0.0],
                [0.0, 0.0, -1.0],
                [1.0, 1.0],
                [0.0, 0.0],
                [10, 20, 30, 200],
            ),
        ],
        &[0, 1, 2],
    );
    tess.shader_time = 0.25;
    tess
}

struct ColorGenCase {
    label: &'static str,
    rgb_gen: RgbGen,
    alpha_gen: AlphaGen,
    constant_color: [u8; 4],
    expected: [u8; 4],
}

#[test]
fn evaluate_stage_vertex_entity_const_and_identity_colors() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(42);
    let mut tess = make_stage_test_tess();
    let ent_rgba = [40, 80, 120, 160];
    let ent_light = EntityLight::default();

    let cases = [
        ColorGenCase {
            label: "Identity",
            rgb_gen: RgbGen::Identity,
            alpha_gen: AlphaGen::Identity,
            constant_color: [255; 4],
            expected: [255, 255, 255, 255],
        },
        ColorGenCase {
            label: "Entity + OneMinusEntity",
            rgb_gen: RgbGen::Entity,
            alpha_gen: AlphaGen::OneMinusEntity,
            constant_color: [255; 4],
            expected: [40, 80, 120, 95],
        },
        ColorGenCase {
            label: "OneMinusEntity + Entity",
            rgb_gen: RgbGen::OneMinusEntity,
            alpha_gen: AlphaGen::Entity,
            constant_color: [255; 4],
            expected: [215, 175, 135, 160],
        },
        ColorGenCase {
            label: "Vertex + Identity preserves alpha",
            rgb_gen: RgbGen::Vertex,
            alpha_gen: AlphaGen::Identity,
            constant_color: [255; 4],
            expected: [100, 150, 200, 80],
        },
        ColorGenCase {
            label: "ExactVertex + OneMinusVertex",
            rgb_gen: RgbGen::ExactVertex,
            alpha_gen: AlphaGen::OneMinusVertex,
            constant_color: [255; 4],
            expected: [100, 150, 200, 175],
        },
        ColorGenCase {
            label: "OneMinusVertex + Vertex",
            rgb_gen: RgbGen::OneMinusVertex,
            alpha_gen: AlphaGen::Vertex,
            constant_color: [255; 4],
            expected: [155, 105, 55, 80],
        },
        ColorGenCase {
            label: "Const + Skip",
            rgb_gen: RgbGen::Const,
            alpha_gen: AlphaGen::Skip,
            constant_color: [12, 34, 56, 78],
            expected: [12, 34, 56, 78],
        },
        ColorGenCase {
            label: "IdentityLighting + Const",
            rgb_gen: RgbGen::IdentityLighting,
            alpha_gen: AlphaGen::Const,
            constant_color: [12, 34, 56, 78],
            expected: [255, 255, 255, 78],
        },
    ];

    for case in cases {
        let stage = ShaderStage {
            active: true,
            rgb_gen: case.rgb_gen,
            alpha_gen: case.alpha_gen,
            constant_color: case.constant_color,
            ..ShaderStage::default()
        };
        tess.evaluate_stage(
            &stage, &tables, &noise, [0.0; 3], ent_rgba, [0.0; 2], &ent_light,
        );
        assert_eq!(tess.stage_colors[0], case.expected, "case: {}", case.label);
    }
}

#[test]
fn evaluate_stage_lighting_waveform_portal_specular_and_fog_colors() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(42);
    let mut tess = make_stage_test_tess();
    let ent_rgba = [40, 80, 120, 160];
    let ent_light = EntityLight {
        ambient_light: [20.0, 30.0, 40.0],
        directed_light: [100.0, 50.0, 20.0],
        light_dir: [0.0, 0.0, 1.0],
        ambient_light_int: [20, 30, 40, 255],
    };

    // RgbGen::LightingDiffuse + AlphaGen::Portal
    let mut stage = ShaderStage {
        active: true,
        rgb_gen: RgbGen::LightingDiffuse,
        alpha_gen: AlphaGen::Portal,
        ..ShaderStage::default()
    };
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], ent_rgba, [0.0; 2], &ent_light,
    );
    assert_eq!(
        tess.stage_colors[0],
        [120, 80, 60, 0],
        "v0 lit diffuse + portal alpha 0"
    );
    assert_eq!(
        tess.stage_colors[1],
        [20, 30, 40, 127],
        "v1 ambient diffuse + half portal alpha (DEFAULT_PORTAL_RANGE={DEFAULT_PORTAL_RANGE})"
    );
    assert_eq!(
        tess.stage_colors[2],
        [20, 30, 40, 255],
        "v2 clamped portal alpha 255"
    );

    // RgbGen::Waveform + AlphaGen::Waveform (Triangle at t=0.25 => 1.0)
    stage.rgb_gen = RgbGen::Waveform;
    stage.rgb_wave = WaveForm {
        func: GenFunc::Triangle,
        base: 0.0,
        amplitude: 0.5,
        phase: 0.0,
        frequency: 1.0,
    };
    stage.alpha_gen = AlphaGen::Waveform;
    stage.alpha_wave = WaveForm {
        func: GenFunc::Square,
        base: 0.5,
        amplitude: 0.5,
        phase: 0.0,
        frequency: 1.0,
    };
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], ent_rgba, [0.0; 2], &ent_light,
    );
    assert_eq!(
        tess.stage_colors[0],
        [128, 128, 128, 255],
        "Waveform RGB and Alpha"
    );

    // AlphaGen::LightingSpecular with aligned view reflection
    let mut spec_tess = ShaderCommands::new();
    spec_tess.add_draw_verts(
        &[make_draw_vert(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0],
            [0.0, 0.0],
            [255; 4],
        )],
        &[0],
    );
    stage.rgb_gen = RgbGen::Identity;
    stage.alpha_gen = AlphaGen::LightingSpecular;
    spec_tess.evaluate_stage(
        &stage,
        &tables,
        &noise,
        [960.0, -1980.0, 96.0],
        ent_rgba,
        [0.0; 2],
        &ent_light,
    );
    assert!(
        spec_tess.stage_colors[0][3] > 240,
        "aligned specular highlight should be near 255, got {}",
        spec_tess.stage_colors[0][3]
    );

    // RgbGen::Fog uses stage.constant_color.
    stage.rgb_gen = RgbGen::Fog;
    stage.alpha_gen = AlphaGen::Skip;
    stage.constant_color = [64, 96, 128, 255];
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], ent_rgba, [0.0; 2], &ent_light,
    );
    assert_eq!(tess.stage_colors[0], [64, 96, 128, 255], "RgbGen::Fog");
}

#[test]
fn evaluate_stage_tc_gen_modes() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(9);
    let ent_light = EntityLight::default();

    let mut tess = ShaderCommands::new();
    tess.add_draw_verts(
        &[make_draw_vert(
            [10.0, 20.0, 30.0],
            [0.0, 0.0, 1.0],
            [0.25, 0.5],
            [0.75, 0.125],
            [255; 4],
        )],
        &[0],
    );
    tess.shader_time = 1.0;

    let mut stage = ShaderStage {
        active: true,
        rgb_gen: RgbGen::Identity,
        alpha_gen: AlphaGen::Identity,
        ..ShaderStage::default()
    };

    stage.bundle[0].tc_gen = TcGen::Texture;
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.25, 0.5],
        1e-6,
        "TcGen::Texture",
    );

    stage.bundle[0].tc_gen = TcGen::Lightmap;
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.75, 0.125],
        1e-6,
        "TcGen::Lightmap",
    );

    stage.bundle[0].tc_gen = TcGen::Vector([[0.1, 0.0, 0.0], [0.0, 0.0, 0.5]]);
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(tess.stage_tex_coords[0], [1.0, 15.0], 1e-5, "TcGen::Vector");

    stage.bundle[0].tc_gen = TcGen::EnvironmentMapped;
    tess.evaluate_stage(
        &stage,
        &tables,
        &noise,
        [10.0, 20.0, 130.0],
        [255; 4],
        [0.0; 2],
        &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.5, 0.0],
        1e-3,
        "TcGen::EnvironmentMapped",
    );

    // TcGen::Bad clears coords and skips tcMods (matching tr_shade.c early return).
    stage.bundle[0].tc_gen = TcGen::Bad;
    stage.bundle[0].tc_mods = vec![TcModInfo::Scroll([0.5, 0.5])];
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(tess.stage_tex_coords[0], [0.0, 0.0], 1e-6, "TcGen::Bad");
}

#[test]
fn evaluate_stage_tc_mod_pipelines() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(9);
    let ent_light = EntityLight::default();

    let mut tess = ShaderCommands::new();
    tess.add_draw_verts(
        &[make_draw_vert(
            [10.0, 20.0, 30.0],
            [0.0, 0.0, 1.0],
            [0.25, 0.5],
            [0.75, 0.125],
            [255; 4],
        )],
        &[0],
    );
    tess.shader_time = 1.0;

    let mut stage = ShaderStage {
        active: true,
        rgb_gen: RgbGen::Identity,
        alpha_gen: AlphaGen::Identity,
        ..ShaderStage::default()
    };

    stage.bundle[0].tc_gen = TcGen::Texture;
    stage.bundle[0].tc_mods = vec![TcModInfo::Scale([2.0, 0.5]), TcModInfo::Scroll([0.25, 0.5])];
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.75, 0.75],
        1e-6,
        "Scale + Scroll",
    );

    stage.bundle[0].tc_gen = TcGen::Lightmap;
    stage.bundle[0].tc_mods = vec![TcModInfo::EntityTranslate];
    tess.evaluate_stage(
        &stage,
        &tables,
        &noise,
        [0.0; 3],
        [255; 4],
        [0.1, 0.2],
        &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.85, 0.325],
        1e-6,
        "Lightmap + EntityTranslate",
    );

    stage.bundle[0].tc_gen = TcGen::Identity;
    stage.bundle[0].tc_mods = vec![TcModInfo::Transform {
        matrix: [[1.0, 0.0], [0.0, 1.0]],
        translate: [0.3, 0.4],
    }];
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.3, 0.4],
        1e-6,
        "Identity + Transform",
    );

    stage.bundle[0].tc_gen = TcGen::Texture;
    stage.bundle[0].tc_mods = vec![
        TcModInfo::Rotate(90.0),
        TcModInfo::Stretch(WaveForm {
            func: GenFunc::Square,
            base: 2.0,
            amplitude: 0.0,
            phase: 0.0,
            frequency: 0.0,
        }),
        TcModInfo::Turb(WaveForm {
            func: GenFunc::Sin,
            base: 0.0,
            amplitude: 0.1,
            phase: 0.0,
            frequency: 1.0,
        }),
    ];
    tess.evaluate_stage(
        &stage, &tables, &noise, [0.0; 3], [255; 4], [0.0; 2], &ent_light,
    );
    assert!(
        tess.stage_tex_coords[0][0].is_finite() && tess.stage_tex_coords[0][1].is_finite(),
        "Rotate + Stretch + Turb yields finite tex coords"
    );
}

#[test]
fn compute_fog_pass_inside_outside_and_no_plane() {
    let mut tess = ShaderCommands::new();
    tess.add_draw_verts(
        &[
            make_draw_vert(
                [100.0, 0.0, 5.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [100.0, 0.0, -10.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
        ],
        &[0, 1],
    );
    let tc_scale = 0.001;
    let view_forward = [1.0, 0.0, 0.0];
    let expected_s = 100.0 * tc_scale + (1.0 / 512.0);

    // 1. No fog plane, eye inside => t = 31/32.
    let no_plane_in = tess.compute_fog_pass(
        None,
        tc_scale,
        [0.0, 0.0, 0.0],
        view_forward,
        FogEyePosition::Inside,
    );
    assert_vec2_approx(
        no_plane_in[0],
        [expected_s, 31.0 / 32.0],
        1e-6,
        "no plane inside",
    );

    // 2. No fog plane, eye outside => t = 1/32.
    let no_plane_out = tess.compute_fog_pass(
        None,
        tc_scale,
        [0.0, 0.0, 0.0],
        view_forward,
        FogEyePosition::Outside,
    );
    assert_vec2_approx(
        no_plane_out[0],
        [expected_s, 1.0 / 32.0],
        1e-6,
        "no plane outside",
    );

    // 3. Fog plane z <= 0 => inward normal [0, 0, -1], dist = 0 (raw_t = -z).
    let fog_plane = Some(([0.0, 0.0, -1.0], 0.0));
    // Eye outside at z = +10 (eye_t = -10).
    let plane_out = tess.compute_fog_pass(
        fog_plane,
        tc_scale,
        [0.0, 0.0, 10.0],
        view_forward,
        FogEyePosition::Outside,
    );
    // v0 at z=+5 => raw_t = -5 < 1 => t = 1/32.
    assert_vec2_approx(
        plane_out[0],
        [expected_s, 1.0 / 32.0],
        1e-6,
        "v0 above fog (eye outside)",
    );
    // v1 at z=-10 => raw_t = 10 >= 1 => t = 1/32 + (30/32) * 10 / (10 - (-10)) = 0.5.
    assert_vec2_approx(
        plane_out[1],
        [expected_s, 0.5],
        1e-6,
        "v1 halfway into fog (eye outside)",
    );

    // Eye inside at z = -10.
    let plane_in = tess.compute_fog_pass(
        fog_plane,
        tc_scale,
        [0.0, 0.0, -10.0],
        view_forward,
        FogEyePosition::Inside,
    );
    assert_vec2_approx(
        plane_in[0],
        [expected_s, 1.0 / 32.0],
        1e-6,
        "v0 outside fog (eye inside)",
    );
    assert_vec2_approx(
        plane_in[1],
        [expected_s, 31.0 / 32.0],
        1e-6,
        "v1 inside fog (eye inside)",
    );
}

#[test]
fn compute_dlight_pass_projection_falloff_clipping_and_backface_mode() {
    let mut tess = ShaderCommands::new();
    // Triangle 0 near origin (lit), Triangle 1 far away at x=500 (clipped).
    tess.add_draw_verts(
        &[
            make_draw_vert(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, -1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [0.0, 0.0, 75.0],
                [0.0, 0.0, -1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [25.0, 0.0, 0.0],
                [0.0, 0.0, -1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [500.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [520.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
            make_draw_vert(
                [500.0, 20.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [0.0; 2],
                [255; 4],
            ),
        ],
        &[0, 1, 2, 3, 4, 5],
    );

    let dlight = DLight {
        origin: [0.0, 0.0, 0.0],
        color: [1.0, 0.5, 0.25],
        radius: 100.0,
        transformed: [0.0, 0.0, 0.0],
    };

    let (uvs, colors, hits) = tess.compute_dlight_pass(&dlight);
    assert_eq!(uvs.len(), 6, "per-vertex UVs for all vertices");
    assert_eq!(colors.len(), 6, "per-vertex colors for all vertices");
    assert_eq!(hits, vec![0, 1, 2], "far triangle must be clipped out");

    // v0 at light origin: uv = [0.5, 0.5], modulate = 1.0 -> [255, 128, 64, 255].
    assert_vec2_approx(uvs[0], [0.5, 0.5], 1e-6, "v0 dlight uv");
    assert_eq!(colors[0], [255, 128, 64, 255], "v0 full dlight color");

    // v1 at z=75 (|dist.z|=75 in [50, 100]): modulate = 2*(100-75)/100 = 0.5.
    assert_eq!(
        colors[1],
        [128, 64, 32, 255],
        "v1 half height-falloff color"
    );

    // v2 at x=25: dist.x = -25 => u = 0.5 - 0.25 = 0.25.
    assert_vec2_approx(uvs[2], [0.25, 0.5], 1e-6, "v2 offset dlight uv");

    // Backface culling mode: place light at z=+90 (above all triangle 0 verts z=0,75,0)
    // while triangle 0 normals face -Z. Default mode includes it; Cull mode culls it.
    let above_light = DLight {
        origin: [0.0, 0.0, 90.0],
        color: [1.0, 1.0, 1.0],
        radius: 100.0,
        transformed: [0.0, 0.0, 90.0],
    };
    let (_, _, included_hits) = tess.compute_dlight_pass(&above_light);
    assert_eq!(
        included_hits,
        vec![0, 1, 2],
        "default mode (r_dlightBacks=1) includes back-facing triangle within radius"
    );
    let (_, _, culled_hits) =
        tess.compute_dlight_pass_with_mode(&above_light, DlightBackfaceMode::Cull);
    assert!(
        culled_hits.is_empty(),
        "triangle facing away from light should be culled under DlightBackfaceMode::Cull"
    );

    // Zero radius returns empty.
    let zero_light = DLight {
        radius: 0.0,
        ..dlight
    };
    let (z_uv, z_col, z_hits) = tess.compute_dlight_pass(&zero_light);
    assert!(
        z_uv.is_empty() && z_col.is_empty() && z_hits.is_empty(),
        "non-positive radius dlight must return empty"
    );
}

#[test]
fn draw_surf_key_ordering_matches_q3_decompose_sort() {
    let portal = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Portal),
        shader_index: 5,
        entity_num: 1023,
        fog_index: 3,
        dlight_map: 1,
    };
    let opaque_sh10_ent0 = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 10,
        entity_num: 0,
        fog_index: 0,
        dlight_map: 0,
    };
    let opaque_sh10_ent1_fog0_dl0 = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 10,
        entity_num: 1,
        fog_index: 0,
        dlight_map: 0,
    };
    let opaque_sh10_ent1_fog0_dl1 = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 10,
        entity_num: 1,
        fog_index: 0,
        dlight_map: 1,
    };
    let opaque_sh10_ent1_fog2_dl0 = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 10,
        entity_num: 1,
        fog_index: 2,
        dlight_map: 0,
    };
    let opaque_sh11_ent0 = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 11,
        entity_num: 0,
        fog_index: 0,
        dlight_map: 0,
    };
    let blend = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Blend0),
        shader_index: 20,
        entity_num: 0,
        fog_index: 0,
        dlight_map: 0,
    };

    let ordered = [
        portal,
        opaque_sh10_ent0,
        opaque_sh10_ent1_fog0_dl0,
        opaque_sh10_ent1_fog0_dl1,
        opaque_sh10_ent1_fog2_dl0,
        opaque_sh11_ent0,
        blend,
    ];
    for pair in ordered.windows(2) {
        assert!(pair[0] < pair[1], "expected {:?} < {:?}", pair[0], pair[1]);
        assert!(
            pair[0].pack_qsort() < pair[1].pack_qsort(),
            "packed 32-bit qsort must preserve order for {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    // Exact bit-field pack/unpack roundtrip at max field widths.
    let max_key = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Nearest),
        shader_index: 0x3fff,
        entity_num: 0x03ff,
        fog_index: 0x1f,
        dlight_map: 0x03,
    };
    let packed = max_key.pack_qsort();
    assert_eq!(
        packed,
        (0x3fff << QSORT_SHADERNUM_SHIFT)
            | (0x03ff << QSORT_REFENTITYNUM_SHIFT)
            | (0x1f << QSORT_FOGNUM_SHIFT)
            | 0x03,
        "packed bits must match tr_local.h QSORT_* shifts"
    );
    assert_eq!(
        DrawSurfKey::unpack_qsort(packed, max_key.sort),
        max_key,
        "unpack_qsort must round-trip all fields"
    );
}

#[test]
fn scene_sort_draw_surfs_orders_by_key_and_is_stable() {
    let mut scene = SceneState::new();
    let k_portal = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Portal),
        shader_index: 1,
        entity_num: u16::try_from(REFENTITYNUM_WORLD).expect("world entity num fits u16"),
        fog_index: 0,
        dlight_map: 0,
    };
    let k_opaque = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Opaque),
        shader_index: 5,
        entity_num: 2,
        fog_index: 0,
        dlight_map: 0,
    };
    let k_nearest = DrawSurfKey {
        sort: DrawSurfKey::sort_tier(ShaderSort::Nearest),
        shader_index: 99,
        entity_num: 0,
        fog_index: 0,
        dlight_map: 0,
    };

    scene.add_draw_surf(DrawSurf {
        key: k_nearest,
        shader_handle: QHandle::new(9),
        kind: DrawSurfKind::Sprite,
    });
    scene.add_draw_surf(DrawSurf {
        key: k_opaque,
        shader_handle: QHandle::new(5),
        kind: DrawSurfKind::WorldSurface(10),
    });
    scene.add_draw_surf(DrawSurf {
        key: k_portal,
        shader_handle: QHandle::new(1),
        kind: DrawSurfKind::WorldSurface(0),
    });
    scene.add_draw_surf(DrawSurf {
        key: k_opaque,
        shader_handle: QHandle::new(5),
        kind: DrawSurfKind::WorldSurface(20),
    });

    scene.sort_draw_surfs();
    let kinds: Vec<DrawSurfKind> = scene.draw_surfs.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        vec![
            DrawSurfKind::WorldSurface(0),
            DrawSurfKind::WorldSurface(10),
            DrawSurfKind::WorldSurface(20),
            DrawSurfKind::Sprite,
        ],
        "draw surfs must sort by key and preserve submission order for equal keys"
    );
}

#[test]
fn scene_submission_limits_and_validation() {
    let mut scene = SceneState::new();

    // Entity NaN guard & MAX_REFENTITIES cap.
    let nan_ent = RefEntity {
        origin: [f32::NAN, 0.0, 0.0],
        ..RefEntity::default()
    };
    scene.add_ref_entity(&nan_ent);
    assert!(
        scene.entities.is_empty(),
        "entity with NaN origin must be dropped"
    );

    for _ in 0..(MAX_REFENTITIES + 10) {
        scene.add_ref_entity(&RefEntity::default());
    }
    assert_eq!(
        scene.entities.len(),
        MAX_REFENTITIES,
        "entities must cap at MAX_REFENTITIES"
    );

    // Poly shader & vertex count guards.
    let tri = [
        make_poly_vert([0.0, 0.0, 0.0], [0.0, 0.0], [255; 4]),
        make_poly_vert([1.0, 0.0, 0.0], [1.0, 0.0], [255; 4]),
        make_poly_vert([0.0, 1.0, 0.0], [0.0, 1.0], [255; 4]),
    ];
    scene.add_poly(QHandle::INVALID, &tri);
    scene.add_poly(QHandle::new(1), &tri[..2]);
    assert!(
        scene.polys.is_empty(),
        "invalid shader or <3 vert poly must be dropped"
    );
    scene.add_poly(QHandle::new(7), &tri);
    assert_eq!(scene.polys.len(), 1, "valid poly accepted");
    assert_eq!(
        scene.polys[0].shader,
        QHandle::new(7),
        "poly shader handle preserved"
    );

    // Dynamic lights: invalid intensity / NaN origin / MAX_DLIGHTS cap / additive flag.
    scene.add_light([0.0; 3], 0.0, [1.0, 1.0, 1.0]);
    scene.add_light([0.0; 3], -10.0, [1.0, 1.0, 1.0]);
    scene.add_light([f32::INFINITY, 0.0, 0.0], 100.0, [1.0, 1.0, 1.0]);
    assert!(scene.lights.is_empty(), "invalid lights must be dropped");

    scene.add_light([1.0, 2.0, 3.0], 100.0, [1.0, 0.5, 0.0]);
    scene.add_additive_light([4.0, 5.0, 6.0], 200.0, [0.0, 0.5, 1.0]);
    assert!(!scene.lights[0].additive, "add_light sets additive = false");
    assert!(
        scene.lights[1].additive,
        "add_additive_light sets additive = true"
    );
    let expected_dl = SceneLight {
        origin: [1.0, 2.0, 3.0],
        color: [1.0, 0.5, 0.0],
        radius: 100.0,
        additive: false,
    }
    .to_dlight();
    assert_eq!(
        expected_dl.transformed,
        [1.0, 2.0, 3.0],
        "to_dlight initializes transformed"
    );

    for _ in 0..(MAX_DLIGHTS + 5) {
        scene.add_light([0.0; 3], 50.0, [1.0; 3]);
    }
    assert_eq!(
        scene.lights.len(),
        MAX_DLIGHTS,
        "lights must cap at MAX_DLIGHTS"
    );
}

#[test]
fn scene_clear_preserves_2d_queue_and_take_drains_fifo() {
    let mut scene = SceneState::new();
    scene.add_ref_entity(&RefEntity::default());
    scene.add_light([0.0; 3], 50.0, [1.0; 3]);
    scene.push_2d(Draw2dCmd::SetColor(Some([1.0, 0.0, 0.0, 1.0])));
    scene.push_2d(Draw2dCmd::StretchPic {
        x: 10.0,
        y: 20.0,
        w: 64.0,
        h: 32.0,
        s1: 0.0,
        t1: 0.0,
        s2: 1.0,
        t2: 1.0,
        shader: QHandle::new(3),
    });
    scene.push_2d(Draw2dCmd::SetColor(None));

    scene.clear_scene();
    assert!(scene.entities.is_empty(), "clear_scene clears entities");
    assert!(scene.polys.is_empty(), "clear_scene clears polys");
    assert!(scene.lights.is_empty(), "clear_scene clears lights");
    assert!(scene.draw_surfs.is_empty(), "clear_scene clears draw_surfs");

    let cmds = scene.take_2d_cmds();
    assert_eq!(
        cmds.len(),
        3,
        "clear_scene must preserve 2D queue until take_2d_cmds"
    );
    assert!(
        matches!(cmds[0], Draw2dCmd::SetColor(Some(_))),
        "first 2D cmd"
    );
    assert!(
        matches!(cmds[1], Draw2dCmd::StretchPic { .. }),
        "second 2D cmd"
    );
    assert!(matches!(cmds[2], Draw2dCmd::SetColor(None)), "third 2D cmd");
    assert!(
        scene.take_2d_cmds().is_empty(),
        "second take_2d_cmds must be empty"
    );
}

fn portal_scene_with_surface() -> SceneState {
    let mut scene = SceneState::new();
    scene.add_draw_surf(DrawSurf {
        key: DrawSurfKey {
            sort: DrawSurfKey::sort_tier(ShaderSort::Portal),
            shader_index: 1,
            entity_num: u16::try_from(REFENTITYNUM_WORLD).unwrap_or(1023),
            fog_index: 0,
            dlight_map: 0,
        },
        shader_handle: QHandle::new(1),
        kind: DrawSurfKind::WorldSurface(0),
    });
    scene
}

#[test]
fn scene_find_portal_view_mirror_and_guards() {
    let base_view = default_view_at_origin();
    let plane = ([-1.0, 0.0, 0.0], -100.0);

    // Without an SS_PORTAL draw surface, returns None even if entity exists.
    let mut empty_scene = SceneState::new();
    let mirror_ent = RefEntity {
        re_type: RefEntityType::PortalSurface,
        origin: [100.0, 0.0, 0.0],
        oldorigin: [100.0, 0.0, 0.0],
        ..RefEntity::default()
    };
    empty_scene.add_ref_entity(&mirror_ent);
    assert!(
        empty_scene.find_portal_view(&base_view, plane, 0).is_none(),
        "must return None when no SS_PORTAL draw surface is present"
    );

    // Mirror reflects origin [0,0,0] across x=100 to [200,0,0] and flips forward to -X.
    let mut scene = portal_scene_with_surface();
    scene.add_ref_entity(&mirror_ent);
    let mirror_view = scene
        .find_portal_view(&base_view, plane, 0)
        .expect("mirror portal view should be constructed");
    assert!(mirror_view.is_portal, "mirror sets is_portal");
    assert!(
        mirror_view.is_mirror,
        "mirror flips handedness so is_mirror == true"
    );
    assert_vec3_approx(
        mirror_view.or.origin,
        [200.0, 0.0, 0.0],
        1e-4,
        "mirrored camera origin",
    );
    assert_vec3_approx(
        mirror_view.or.axis[0],
        [-1.0, 0.0, 0.0],
        1e-4,
        "mirrored camera forward",
    );
    assert_vec3_approx(
        mirror_view.pvs_origin,
        [100.0, 0.0, 0.0],
        1e-4,
        "mirror pvs_origin",
    );

    // Recursive portal and zero plane normal both return None.
    assert!(
        scene.find_portal_view(&mirror_view, plane, 0).is_none(),
        "nested portal view must be rejected"
    );
    assert!(
        scene
            .find_portal_view(&base_view, ([0.0, 0.0, 0.0], 0.0), 0)
            .is_none(),
        "degenerate plane normal must return None"
    );

    // Entity beyond PORTAL_ENTITY_MATCH_DIST (64) is ignored.
    scene.entities.clear();
    scene.add_ref_entity(&RefEntity {
        re_type: RefEntityType::PortalSurface,
        origin: [100.0 + PORTAL_ENTITY_MATCH_DIST + 1.0, 0.0, 0.0],
        oldorigin: [100.0 + PORTAL_ENTITY_MATCH_DIST + 1.0, 0.0, 0.0],
        ..RefEntity::default()
    });
    assert!(
        scene.find_portal_view(&base_view, plane, 0).is_none(),
        "portal entity farther than 64 units from plane must not match"
    );
}

#[test]
fn scene_find_portal_view_remote_camera_and_rotations() {
    let base_view = default_view_at_origin();
    let plane = ([-1.0, 0.0, 0.0], -100.0);
    let mut scene = portal_scene_with_surface();

    // Remote portal camera at [500, 200, 50] facing +Y (right-handed).
    scene.add_ref_entity(&RefEntity {
        re_type: RefEntityType::PortalSurface,
        origin: [100.0, 0.0, 0.0],
        oldorigin: [500.0, 200.0, 50.0],
        axis: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        ..RefEntity::default()
    });
    let remote_view = scene
        .find_portal_view(&base_view, plane, 0)
        .expect("remote portal view should be constructed");
    assert!(remote_view.is_portal, "remote portal sets is_portal");
    assert!(
        !remote_view.is_mirror,
        "remote portal preserves handedness (is_mirror == false)"
    );
    assert_vec3_approx(
        remote_view.or.origin,
        [500.0, 100.0, 50.0],
        1e-4,
        "remote view origin",
    );
    assert_vec3_approx(
        remote_view.or.axis[0],
        [0.0, 1.0, 0.0],
        1e-4,
        "remote view looks +Y",
    );
    assert_vec3_approx(
        remote_view.pvs_origin,
        [500.0, 200.0, 50.0],
        1e-4,
        "remote pvs_origin",
    );

    // Continuous rotation (oldframe != 0, frame = 90 deg/s at time = 1000 ms).
    scene.entities[0].oldframe = 1;
    scene.entities[0].frame = 90;
    let rotated_view = scene
        .find_portal_view(&base_view, plane, 1000)
        .expect("rotating portal view should be constructed");
    assert!(
        rotated_view.or.axis[1][2].abs() > 0.99,
        "90-degree roll around forward axis should rotate left vector into +/-Z, got {:?}",
        rotated_view.or.axis[1]
    );

    // Static roll offset via skin_num (oldframe == 0, skin_num == 90).
    scene.entities[0].oldframe = 0;
    scene.entities[0].frame = 0;
    scene.entities[0].skin_num = 90;
    let static_roll = scene
        .find_portal_view(&base_view, plane, 0)
        .expect("static-roll portal view should be constructed");
    assert!(
        static_roll.or.axis[1][2].abs() > 0.99,
        "skin_num=90 roll should rotate left vector into +/-Z, got {:?}",
        static_roll.or.axis[1]
    );

    // Bobbing rotation (oldframe != 0, frame == 0, skin_num == 0).
    scene.entities[0].oldframe = 1;
    scene.entities[0].skin_num = 0;
    let bob_view = scene
        .find_portal_view(&base_view, plane, 500)
        .expect("bobbing portal view should be constructed");
    assert!(
        bob_view.or.axis[1][2].abs() > 1e-3,
        "bobbing portal should apply small non-zero roll at t=500ms, got {:?}",
        bob_view.or.axis[1]
    );
}

#[test]
fn end_to_end_parsed_shader_and_tessellator_pipeline() {
    let mut registry = ShaderRegistry::new();
    registry.load_shader_text(
        "scripts/test_tess.shader",
        r"
        textures/test/banner
        {
            deformVertexes move 0 0 10 square 1 0 0 0
            {
                map textures/test/banner.tga
                rgbGen entity
                alphaGen const 0.5
                tcMod scale 2 4
                tcMod scroll 0.5 0.25
            }
        }
        ",
    );
    let idx = registry.find_shader("textures/test/banner", LIGHTMAP_NONE, MipMode::MipMap);
    let shader = registry.get(idx);
    assert!(!shader.default_shader, "shader should parse cleanly");
    assert_eq!(shader.deforms.len(), 1, "expected 1 deform stage");
    assert_eq!(shader.stages.len(), 1, "expected 1 render stage");

    let mut tess = ShaderCommands::new();
    tess.shader_time = 1.0;
    tess.add_sprite([0.0, 0.0, 0.0], 4.0, 0.0, IDENTITY_AXIS, [255; 4]);

    let tables = WaveTables::new();
    let noise = NoiseTable::new(1);
    tess.apply_deforms(&shader.deforms, &tables, &noise, [0.0; 3], IDENTITY_AXIS);
    tess.evaluate_stage(
        &shader.stages[0],
        &tables,
        &noise,
        [0.0; 3],
        [100, 150, 200, 255],
        [0.0; 2],
        &EntityLight::default(),
    );

    // Move shifts Z by +10 on every corner (corner 0 started at z = +4 -> now z = +14).
    assert_approx(tess.xyz[0][2], 14.0, 1e-4, "deformed corner 0 z");
    assert_approx(tess.xyz[2][2], 6.0, 1e-4, "deformed corner 2 z");
    // Stage color: entity RGB [100, 150, 200], const alpha 0.5 * 255 = 127.
    assert_eq!(
        tess.stage_colors[0],
        [100, 150, 200, 127],
        "evaluated stage color"
    );
    // Corner 0 UV: [0*2 + 0.5, 0*4 + 0.25] = [0.5, 0.25].
    assert_vec2_approx(
        tess.stage_tex_coords[0],
        [0.5, 0.25],
        1e-5,
        "evaluated corner 0 UV",
    );
    // Corner 2 UV: [1*2 + 0.5, 1*4 + 0.25] = [2.5, 4.25].
    assert_vec2_approx(
        tess.stage_tex_coords[2],
        [2.5, 4.25],
        1e-5,
        "evaluated corner 2 UV",
    );
}
