//! Integration tests for MD3 models, skins, and decal mark projection.

use std::path::Path;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::marks::{MarkSurface, MarkVert, clip_poly_epsilon, mark_fragments};
use ioq3_renderer::model::{
    MD3_IDENT, MD3_VERSION, MD3_XYZ_SCALE, Md3Model, ModelError, Skin, decode_lat_lng_normal,
    lerp_surface_verts, resolve_frame_index,
};
use ioq3_renderer::types::RF_WRAP_FRAMES;

fn push_c_string(buf: &mut Vec<u8>, s: &str, fixed_len: usize) {
    let mut tmp = vec![0_u8; fixed_len];
    let bytes = s.as_bytes();
    let copy_len = bytes.len().min(fixed_len.saturating_sub(1));
    tmp[..copy_len].copy_from_slice(&bytes[..copy_len]);
    buf.extend_from_slice(&tmp);
}

fn push_vec3(buf: &mut Vec<u8>, v: [f32; 3]) {
    for c in v {
        buf.extend_from_slice(&c.to_le_bytes());
    }
}

/// Build a valid 2-frame synthetic MD3 binary with 1 tag and 1 triangle surface.
fn build_synthetic_md3() -> Vec<u8> {
    let num_frames = 2_i32;
    let num_tags = 1_i32;
    let num_surfaces = 1_i32;

    let ofs_frames = 108_i32;
    let ofs_tags = ofs_frames + num_frames * 56;
    let ofs_surfaces = ofs_tags + num_frames * num_tags * 112;

    // Surface layout: 108 header + 1 shader (68) + 1 tri (12) + 3 st (24) + 2*3 xyzNormals (48) = 260
    let surf_ofs_shaders = 108_i32;
    let surf_ofs_triangles = surf_ofs_shaders + 68;
    let surf_ofs_st = surf_ofs_triangles + 12;
    let surf_ofs_xyz = surf_ofs_st + 24;
    let surf_ofs_end = surf_ofs_xyz + 48;
    let ofs_end = ofs_surfaces + surf_ofs_end;

    let mut buf = Vec::new();
    // md3Header_t
    buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
    buf.extend_from_slice(&MD3_VERSION.to_le_bytes());
    push_c_string(&mut buf, "models/test/cube.md3", 64);
    buf.extend_from_slice(&0_i32.to_le_bytes()); // flags
    buf.extend_from_slice(&num_frames.to_le_bytes());
    buf.extend_from_slice(&num_tags.to_le_bytes());
    buf.extend_from_slice(&num_surfaces.to_le_bytes());
    buf.extend_from_slice(&0_i32.to_le_bytes()); // numSkins
    buf.extend_from_slice(&ofs_frames.to_le_bytes());
    buf.extend_from_slice(&ofs_tags.to_le_bytes());
    buf.extend_from_slice(&ofs_surfaces.to_le_bytes());
    buf.extend_from_slice(&ofs_end.to_le_bytes());

    // Frame 0
    push_vec3(&mut buf, [-10.0, -10.0, -10.0]);
    push_vec3(&mut buf, [10.0, 10.0, 10.0]);
    push_vec3(&mut buf, [0.0, 0.0, 0.0]);
    buf.extend_from_slice(&17.32_f32.to_le_bytes());
    push_c_string(&mut buf, "idle0", 16);

    // Frame 1
    push_vec3(&mut buf, [-20.0, -20.0, -20.0]);
    push_vec3(&mut buf, [20.0, 20.0, 20.0]);
    push_vec3(&mut buf, [1.0, 2.0, 3.0]);
    buf.extend_from_slice(&34.64_f32.to_le_bytes());
    push_c_string(&mut buf, "idle1", 16);

    // Tag frame 0
    push_c_string(&mut buf, "tag_weapon", 64);
    push_vec3(&mut buf, [0.0, 0.0, 0.0]);
    push_vec3(&mut buf, [1.0, 0.0, 0.0]);
    push_vec3(&mut buf, [0.0, 1.0, 0.0]);
    push_vec3(&mut buf, [0.0, 0.0, 1.0]);

    // Tag frame 1 (rotated 90 deg around Z)
    push_c_string(&mut buf, "tag_weapon", 64);
    push_vec3(&mut buf, [10.0, 20.0, 30.0]);
    push_vec3(&mut buf, [0.0, 1.0, 0.0]);
    push_vec3(&mut buf, [-1.0, 0.0, 0.0]);
    push_vec3(&mut buf, [0.0, 0.0, 1.0]);

    // Surface header (name with _1 suffix to verify Q3 stripping + lowercasing)
    buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
    push_c_string(&mut buf, "U_Torso_1", 64);
    buf.extend_from_slice(&0_i32.to_le_bytes()); // flags
    buf.extend_from_slice(&num_frames.to_le_bytes());
    buf.extend_from_slice(&1_i32.to_le_bytes()); // numShaders
    buf.extend_from_slice(&3_i32.to_le_bytes()); // numVerts
    buf.extend_from_slice(&1_i32.to_le_bytes()); // numTriangles
    buf.extend_from_slice(&surf_ofs_triangles.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_shaders.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_st.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_xyz.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_end.to_le_bytes());

    // Shader
    push_c_string(&mut buf, "models/players/sarge/default", 64);
    buf.extend_from_slice(&0_i32.to_le_bytes());

    // Triangle
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&1_i32.to_le_bytes());
    buf.extend_from_slice(&2_i32.to_le_bytes());

    // Tex coords (3 verts)
    for st in [[0.0_f32, 0.0], [1.0, 0.0], [0.0, 1.0]] {
        buf.extend_from_slice(&st[0].to_le_bytes());
        buf.extend_from_slice(&st[1].to_le_bytes());
    }

    // Frame 0 xyzNormals: (0,0,0), (64,0,0), (0,64,0), normal = (0,0,1) -> lat=0, lng=0
    let frame0_verts: [([i16; 3], u16); 3] = [([0, 0, 0], 0), ([64, 0, 0], 0), ([0, 64, 0], 0)];
    for (xyz, n) in frame0_verts {
        for c in xyz {
            buf.extend_from_slice(&c.to_le_bytes());
        }
        buf.extend_from_slice(&n.to_le_bytes());
    }

    // Frame 1 xyzNormals: shifted by +128 on Z, normal = (1,0,0) -> lat=0, lng=64
    let frame1_verts: [([i16; 3], u16); 3] =
        [([0, 0, 128], 64), ([64, 0, 128], 64), ([0, 64, 128], 64)];
    for (xyz, n) in frame1_verts {
        for c in xyz {
            buf.extend_from_slice(&c.to_le_bytes());
        }
        buf.extend_from_slice(&n.to_le_bytes());
    }

    buf
}

#[test]
fn synthetic_md3_parse_lerp_and_bounds() {
    let bytes = build_synthetic_md3();
    let Ok(model) = Md3Model::parse(&bytes) else {
        panic!("expected synthetic MD3 to parse cleanly");
    };

    assert_eq!(model.name, "models/test/cube.md3", "model name mismatch");
    assert_eq!(model.frames.len(), 2, "expected 2 frames");
    assert_eq!(model.num_tags, 1, "expected 1 tag per frame");
    assert_eq!(model.surfaces.len(), 1, "expected 1 surface");
    assert_eq!(
        model.surfaces[0].name, "u_torso",
        "surface name should be lowercased with _1 stripped"
    );

    // Bounds at frame 0, 1, and out-of-range clamped
    assert_eq!(
        model.model_bounds(0),
        ([-10.0, -10.0, -10.0], [10.0, 10.0, 10.0]),
        "frame 0 bounds mismatch"
    );
    assert_eq!(
        model.model_bounds(99),
        ([-20.0, -20.0, -20.0], [20.0, 20.0, 20.0]),
        "out-of-range frame should clamp to last frame"
    );
    assert_eq!(
        model.model_bounds(-5),
        ([-10.0, -10.0, -10.0], [10.0, 10.0, 10.0]),
        "negative frame should clamp to frame 0"
    );

    // Tag lerping at frac = 0.5
    let Some(tag_mid) = model.lerp_tag(0, 1, 0.5, "tag_weapon") else {
        panic!("expected tag_weapon to be found");
    };
    assert!(
        (tag_mid.origin[0] - 5.0).abs() < 1e-5
            && (tag_mid.origin[1] - 10.0).abs() < 1e-5
            && (tag_mid.origin[2] - 15.0).abs() < 1e-5,
        "lerped tag origin mismatch: {:?}",
        tag_mid.origin
    );
    let axis0_len =
        (tag_mid.axis[0][0].powi(2) + tag_mid.axis[0][1].powi(2) + tag_mid.axis[0][2].powi(2))
            .sqrt();
    assert!(
        (axis0_len - 1.0).abs() < 1e-5,
        "lerped tag axis[0] should be normalized, got {axis0_len}"
    );
    assert!(
        model.lerp_tag(0, 1, 0.5, "tag_missing").is_none(),
        "missing tag should return None"
    );

    // Vertex lerping: backlerp = 0.0 (pure new_frame = 1)
    let surf = &model.surfaces[0];
    let verts_f1 = lerp_surface_verts(surf, 1, 0, 0.0);
    assert_eq!(verts_f1.len(), 3, "expected 3 vertices");
    assert!(
        (verts_f1[0].0[2] - 128.0 * MD3_XYZ_SCALE).abs() < 1e-6,
        "frame 1 z should be 2.0"
    );

    // Vertex lerping: backlerp = 0.5 between frame 0 and frame 1
    let verts_mid = lerp_surface_verts(surf, 1, 0, 0.5);
    assert!(
        (verts_mid[0].0[2] - 1.0).abs() < 1e-5,
        "midpoint z should be 1.0, got {}",
        verts_mid[0].0[2]
    );
    let n_len =
        (verts_mid[0].1[0].powi(2) + verts_mid[0].1[1].powi(2) + verts_mid[0].1[2].powi(2)).sqrt();
    assert!(
        (n_len - 1.0).abs() < 1e-4,
        "interpolated normal should be normalized, got {n_len}"
    );

    // RF_WRAP_FRAMES wrapping
    assert_eq!(
        resolve_frame_index(3, 2, RF_WRAP_FRAMES),
        Some(1),
        "RF_WRAP_FRAMES should wrap frame 3 mod 2 -> 1"
    );
    assert_eq!(
        resolve_frame_index(3, 2, 0),
        Some(1),
        "without RF_WRAP_FRAMES should clamp 3 -> 1"
    );
}

#[test]
fn md3_parse_rejects_invalid_inputs() {
    assert_eq!(
        Md3Model::parse(&[0_u8; 16]),
        Err(ModelError::UnexpectedEof {
            context: "md3 header"
        }),
        "short buffer should return UnexpectedEof"
    );

    let mut bad_magic = build_synthetic_md3();
    bad_magic[0] = b'X';
    assert!(
        matches!(
            Md3Model::parse(&bad_magic),
            Err(ModelError::InvalidMagic { .. })
        ),
        "corrupt magic should return InvalidMagic"
    );

    let mut bad_ver = build_synthetic_md3();
    bad_ver[4..8].copy_from_slice(&14_i32.to_le_bytes());
    assert_eq!(
        Md3Model::parse(&bad_ver),
        Err(ModelError::UnsupportedVersion { found: 14 }),
        "wrong version should return UnsupportedVersion"
    );

    let mut zero_frames = build_synthetic_md3();
    zero_frames[76..80].copy_from_slice(&0_i32.to_le_bytes());
    assert_eq!(
        Md3Model::parse(&zero_frames),
        Err(ModelError::InvalidCount {
            field: "numFrames",
            value: 0
        }),
        "zero frames should return InvalidCount"
    );
}

#[test]
fn decode_lat_lng_normal_cardinal_directions() {
    let up = decode_lat_lng_normal(0);
    assert!(up[2] > 0.99, "lat=0,lng=0 should point +Z, got {up:?}");

    let x_dir = decode_lat_lng_normal(64);
    assert!(
        x_dir[0] > 0.99,
        "lat=0,lng=64 should point +X, got {x_dir:?}"
    );

    let y_dir = decode_lat_lng_normal((64 << 8) | 64);
    assert!(
        y_dir[1] > 0.99,
        "lat=64,lng=64 should point +Y, got {y_dir:?}"
    );
}

#[test]
fn skin_parse_ignores_tags_and_lowercases_surfaces() {
    let text = "\
        u_torso,models/players/sarge/red.tga\n\
        tag_head,\n\
        TAG_WEAPON,\n\
        L_Legs,models/players/sarge/red_legs.tga\n\
        \n\
        h_head,models/players/sarge/red_head.tga\n";

    let skin = Skin::parse(text);
    assert_eq!(skin.surfaces.len(), 3, "expected 3 non-tag surfaces");
    assert_eq!(
        skin.shader_for_surface("U_Torso"),
        Some("models/players/sarge/red.tga"),
        "torso shader lookup failed"
    );
    assert_eq!(
        skin.shader_for_surface("l_legs"),
        Some("models/players/sarge/red_legs.tga"),
        "legs shader lookup failed"
    );
    assert_eq!(
        skin.shader_for_surface("tag_head"),
        None,
        "tag_head should not be in skin surfaces"
    );
}

#[test]
fn clip_poly_epsilon_splits_quad_at_x_zero() {
    let quad = [
        [-2.0, -2.0, 0.0],
        [2.0, -2.0, 0.0],
        [2.0, 2.0, 0.0],
        [-2.0, 2.0, 0.0],
    ];
    let clipped = clip_poly_epsilon(&quad, [1.0, 0.0, 0.0], 0.0, 0.01);
    assert_eq!(clipped.len(), 4, "clipped half-quad should have 4 verts");
    for p in &clipped {
        assert!(
            p[0] >= -0.01,
            "all clipped points should have x >= 0, got {p:?}"
        );
    }

    let empty = clip_poly_epsilon(&quad, [1.0, 0.0, 0.0], 10.0, 0.01);
    assert!(empty.is_empty(), "quad behind plane should clip to empty");
}

#[test]
fn mark_fragments_projects_onto_face_grid_and_triangles() {
    // Decal quad in XY plane at z = 5 (wound clockwise when viewed from +Z), projecting -Z onto z = 0 surfaces.
    let decal_poly = [
        [-4.0, 4.0, 5.0],
        [4.0, 4.0, 5.0],
        [4.0, -4.0, 5.0],
        [-4.0, -4.0, 5.0],
    ];
    let projection = [0.0, 0.0, -10.0];

    // 1. Planar Face at z = 0 facing +Z (opposite projection)
    let face_verts = [
        [-10.0, -10.0, 0.0],
        [10.0, -10.0, 0.0],
        [10.0, 10.0, 0.0],
        [-10.0, 10.0, 0.0],
    ];
    let face_indices = [0_u32, 1, 2, 0, 2, 3];
    let face_surface = MarkSurface::Face {
        plane_normal: [0.0, 0.0, 1.0],
        plane_dist: 0.0,
        verts: &face_verts,
        indices: &face_indices,
    };

    let (pts, frags) = mark_fragments(&decal_poly, projection, &[face_surface], 128, 16);
    assert_eq!(
        frags.len(),
        2,
        "expected 2 clipped triangle fragments on face"
    );
    assert!(!pts.is_empty(), "expected clipped points on face");
    for p in &pts {
        assert!(
            p[0].abs() <= 4.5 && p[1].abs() <= 4.5 && p[2].abs() < 1e-4,
            "fragment point out of expected decal bounds: {p:?}"
        );
    }

    // 2. Grid 2x2 at z = 0 (winding so tri_normal_dot < -0.1)
    let grid_verts = [
        MarkVert {
            xyz: [-10.0, -10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [10.0, -10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [-10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
    ];
    let grid_surface = MarkSurface::Grid {
        width: 2,
        height: 2,
        verts: &grid_verts,
    };
    let (_g_pts, g_frags) = mark_fragments(&decal_poly, projection, &[grid_surface], 128, 16);
    assert!(
        !g_frags.is_empty(),
        "expected at least 1 fragment on grid surface"
    );

    // 3. Triangles surface + max_fragments limit
    let tri_verts = [
        MarkVert {
            xyz: [-10.0, -10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [10.0, -10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
        MarkVert {
            xyz: [-10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
        },
    ];
    let tri_surface = MarkSurface::Triangles {
        verts: &tri_verts,
        indices: &[0, 1, 2, 0, 2, 3],
    };
    let (_t_pts, t_frags) = mark_fragments(&decal_poly, projection, &[tri_surface], 128, 1);
    assert_eq!(t_frags.len(), 1, "max_fragments=1 should cap output at 1");
}

#[test]
fn q3a_assets_load_md3_models_and_skins() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        return;
    }

    let Ok(pak) = PakSet::open(basedir) else {
        panic!("failed to open Q3A pak set at {DEFAULT_BASEDIR}");
    };

    // Player, weapon, and item MD3 models from pak0.pk3
    let model_paths = [
        "models/players/sarge/lower.md3",
        "models/players/sarge/upper.md3",
        "models/players/sarge/head.md3",
        "models/weapons2/rocketl/rocketl.md3",
        "models/powerups/armor/armor_red.md3",
    ];

    for path in model_paths {
        let Ok(Some(bytes)) = pak.read_file(path) else {
            panic!("missing Q3A MD3 asset: {path}");
        };
        let Ok(model) = Md3Model::parse(&bytes) else {
            panic!("failed to parse Q3A MD3 asset: {path}");
        };
        assert!(
            !model.frames.is_empty(),
            "{path} should have at least 1 frame"
        );
        assert!(
            !model.surfaces.is_empty(),
            "{path} should have at least 1 surface"
        );
        let verts = lerp_surface_verts(&model.surfaces[0], 0, 0, 0.0);
        assert_eq!(
            verts.len(),
            model.surfaces[0].tex_coords.len(),
            "{path} surface 0 vertex count mismatch"
        );
    }

    // Verify tag lerping on sarge lower -> torso
    let Ok(Some(lower_bytes)) = pak.read_file("models/players/sarge/lower.md3") else {
        panic!("missing sarge lower.md3");
    };
    let Ok(lower) = Md3Model::parse(&lower_bytes) else {
        panic!("failed to parse sarge lower.md3");
    };
    let tag = lower.lerp_tag(0, 1, 0.5, "tag_torso");
    assert!(tag.is_some(), "sarge lower.md3 should have tag_torso");

    // Verify .skin file parsing
    let Ok(Some(skin_bytes)) = pak.read_file("models/players/sarge/lower_default.skin") else {
        panic!("missing sarge lower_default.skin");
    };
    let skin_text = String::from_utf8_lossy(&skin_bytes);
    let skin = Skin::parse(&skin_text);
    assert!(
        !skin.surfaces.is_empty(),
        "sarge lower_default.skin should have at least 1 surface"
    );
    assert!(
        skin.shader_for_surface("l_legs").is_some(),
        "sarge lower_default.skin should map l_legs"
    );
}
