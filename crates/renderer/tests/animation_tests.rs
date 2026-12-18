//! Integration tests for Raven MDR skeletal animation loading, bone skinning,
//! tag interpolation, mesh LOD selection, and model frustum/fog culling.

use std::f32::consts::FRAC_1_SQRT_2;

use ioq3_renderer::animation::{
    CullOutcome, MC_BITS_VECT, MC_BITS_X, MC_BITS_Y, MC_BITS_Z, MC_COMP_BYTES, MDR_IDENT,
    MDR_MAX_BONES, MDR_MAX_LODS, MDR_VERSION, MdrBoneMatrix, MdrError, MdrFrame, MdrLod, MdrModel,
    MdrSurface, MdrTag, MdrVertex, MdrWeight, compress_bone_matrix, compute_fog_num,
    compute_mesh_lod, compute_mesh_lod_for_view, cull_model_bounds, cull_model_frames,
    encode_mdr_compressed, encode_mdr_uncompressed, interpolate_bones, mdr_lerp_tag,
    project_radius, skin_mdr_surface, uncompress_bone_matrix,
};
use ioq3_renderer::frustum::{
    CullResult, Orientationr, ViewParms, setup_frustum, setup_projection,
};
use ioq3_renderer::world::WorldFog;

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for i in 0..3 {
        assert!(
            approx_eq(actual[i], expected[i], eps),
            "{label} component {i}: got {}, expected {} (eps {eps})",
            actual[i],
            expected[i]
        );
    }
}

fn assert_bone_approx(actual: &MdrBoneMatrix, expected: &MdrBoneMatrix, eps: f32, label: &str) {
    for r in 0..3 {
        for c in 0..4 {
            assert!(
                approx_eq(actual.matrix[r][c], expected.matrix[r][c], eps),
                "{label} [{r}][{c}]: got {}, expected {} (eps {eps})",
                actual.matrix[r][c],
                expected.matrix[r][c]
            );
        }
    }
}

fn rot_z_90_with_translation(tx: f32, ty: f32, tz: f32) -> MdrBoneMatrix {
    // 90-degree CCW rotation around +Z: (x, y, z) -> (-y + tx, x + ty, z + tz)
    MdrBoneMatrix {
        matrix: [
            [0.0, -1.0, 0.0, tx],
            [1.0, 0.0, 0.0, ty],
            [0.0, 0.0, 1.0, tz],
        ],
    }
}

fn translation_bone(tx: f32, ty: f32, tz: f32) -> MdrBoneMatrix {
    MdrBoneMatrix {
        matrix: [
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, ty],
            [0.0, 0.0, 1.0, tz],
        ],
    }
}

fn pack_u16s_to_comp(words: [u16; 12]) -> [u8; MC_COMP_BYTES] {
    let mut out = [0_u8; MC_COMP_BYTES];
    for (idx, word) in words.iter().enumerate() {
        let bytes = word.to_le_bytes();
        out[idx * 2] = bytes[0];
        out[idx * 2 + 1] = bytes[1];
    }
    out
}

fn build_sample_frames() -> Vec<MdrFrame> {
    vec![
        MdrFrame {
            bounds: [[-16.0, -16.0, -24.0], [16.0, 16.0, 32.0]],
            local_origin: [0.0, 0.0, 4.0],
            radius: 36.0,
            name: String::from("stand_0"),
            bones: vec![
                MdrBoneMatrix::IDENTITY,
                translation_bone(0.0, 0.0, 16.0),
                translation_bone(8.0, 0.0, 24.0),
            ],
        },
        MdrFrame {
            bounds: [[-20.0, -18.0, -24.0], [20.0, 18.0, 40.0]],
            local_origin: [0.0, 0.0, 8.0],
            radius: 42.0,
            name: String::from("run_1"),
            bones: vec![
                translation_bone(4.0, 0.0, 0.0),
                rot_z_90_with_translation(10.0, 20.0, 30.0),
                translation_bone(12.0, -6.0, 28.0),
            ],
        },
        MdrFrame {
            bounds: [[-22.0, -22.0, -24.0], [22.0, 22.0, 44.0]],
            local_origin: [0.0, 0.0, 10.0],
            radius: 46.0,
            name: String::from("jump_2"),
            bones: vec![
                translation_bone(0.0, 0.0, 8.0),
                translation_bone(0.0, 8.0, 24.0),
                rot_z_90_with_translation(16.0, 4.0, 36.0),
            ],
        },
    ]
}

fn build_sample_torso_surface() -> MdrSurface {
    MdrSurface {
        name: String::from("u_torso"),
        shader: String::from("models/players/raven/torso"),
        shader_index: 3,
        triangles: vec![[0, 1, 2]],
        verts: vec![
            MdrVertex {
                normal: [1.0, 0.0, 0.0],
                tex_coords: [0.0, 0.0],
                weights: vec![MdrWeight {
                    bone_index: 0,
                    bone_weight: 1.0,
                    offset: [0.0, 0.0, 0.0],
                }],
            },
            MdrVertex {
                normal: [0.0, 1.0, 0.0],
                tex_coords: [1.0, 0.0],
                weights: vec![
                    MdrWeight {
                        bone_index: 0,
                        bone_weight: 0.5,
                        offset: [4.0, 0.0, 0.0],
                    },
                    MdrWeight {
                        bone_index: 1,
                        bone_weight: 0.5,
                        offset: [4.0, 0.0, -16.0],
                    },
                ],
            },
            MdrVertex {
                normal: [0.0, 0.0, 1.0],
                tex_coords: [0.5, 1.0],
                weights: vec![MdrWeight {
                    bone_index: 2,
                    bone_weight: 1.0,
                    offset: [0.0, 2.0, 4.0],
                }],
            },
        ],
        bone_refs: vec![0, 1, 2],
    }
}

fn build_sample_single_bone_surface(
    name: &str,
    shader: &str,
    shader_index: i32,
    bone_index: u32,
) -> MdrSurface {
    MdrSurface {
        name: String::from(name),
        shader: String::from(shader),
        shader_index,
        triangles: vec![[0, 1, 2]],
        verts: vec![
            MdrVertex {
                normal: [0.0, 0.0, 1.0],
                tex_coords: [0.0, 0.0],
                weights: vec![MdrWeight {
                    bone_index,
                    bone_weight: 1.0,
                    offset: [0.0, 0.0, 2.0],
                }],
            },
            MdrVertex {
                normal: [1.0, 0.0, 0.0],
                tex_coords: [1.0, 0.0],
                weights: vec![MdrWeight {
                    bone_index,
                    bone_weight: 1.0,
                    offset: [2.0, 0.0, 0.0],
                }],
            },
            MdrVertex {
                normal: [0.0, 1.0, 0.0],
                tex_coords: [0.0, 1.0],
                weights: vec![MdrWeight {
                    bone_index,
                    bone_weight: 1.0,
                    offset: [0.0, 2.0, 0.0],
                }],
            },
        ],
        bone_refs: vec![bone_index],
    }
}

fn build_sample_mdr_model() -> MdrModel {
    let torso_surface = build_sample_torso_surface();
    let head_surface =
        build_sample_single_bone_surface("h_head", "models/players/raven/head", 7, 2);
    let low_lod_surface =
        build_sample_single_bone_surface("body_low", "models/players/raven/low", 9, 0);

    MdrModel {
        name: String::from("models/players/raven/character.mdr"),
        num_frames: 3,
        num_bones: 3,
        frames: build_sample_frames(),
        lods: vec![
            MdrLod {
                surfaces: vec![torso_surface, head_surface],
            },
            MdrLod {
                surfaces: vec![low_lod_surface],
            },
        ],
        tags: vec![
            MdrTag {
                bone_index: 1,
                name: String::from("tag_torso"),
            },
            MdrTag {
                bone_index: 2,
                name: String::from("tag_weapon"),
            },
        ],
    }
}

fn default_90deg_view() -> ViewParms {
    let mut view = ViewParms {
        or: Orientationr {
            origin: [0.0, 0.0, 0.0],
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            view_origin: [0.0, 0.0, 0.0],
            model_matrix: [0.0; 16],
        },
        fov_x: 90.0,
        fov_y: 90.0,
        z_far: 1000.0,
        ..Default::default()
    };
    setup_projection(&mut view, 4.0);
    view
}

#[test]
fn mdr_constants_match_ioq3_spec() {
    assert_eq!(MDR_IDENT, *b"RDM5", "MDR magic must be RDM5");
    assert_eq!(MDR_VERSION, 2, "MDR version must be 2");
    assert_eq!(MDR_MAX_BONES, 128, "MDR_MAX_BONES must be 128");
    assert_eq!(MDR_MAX_LODS, 4, "MDR_MAX_LODS must be 4");
    assert_eq!(MC_BITS_X, 16, "MC_BITS_X must match tr_local.h");
    assert_eq!(MC_BITS_Y, 16, "MC_BITS_Y must match tr_local.h");
    assert_eq!(MC_BITS_Z, 16, "MC_BITS_Z must match tr_local.h");
    assert_eq!(MC_BITS_VECT, 16, "MC_BITS_VECT must match tr_local.h");
    assert_eq!(MC_COMP_BYTES, 24, "MC_COMP_BYTES must be 24");
}

#[test]
fn uncompress_bone_matrix_identity_and_translated() {
    // Origin bias = 0x8000 (32768), +1.0 basis = 32768 + 32766 = 65534 (0xFFFE),
    // 0.0 basis = 32768 (0x8000), -1.0 basis = 32768 - 32766 = 2 (0x0002).
    let identity_comp = pack_u16s_to_comp([
        0x8000, 0x8000, 0x8000, // tx=0, ty=0, tz=0
        0xFFFE, 0x8000, 0x8000, // row 0: [1, 0, 0]
        0x8000, 0xFFFE, 0x8000, // row 1: [0, 1, 0]
        0x8000, 0x8000, 0xFFFE, // row 2: [0, 0, 1]
    ]);
    let decoded_id = uncompress_bone_matrix(&identity_comp);
    assert_bone_approx(&decoded_id, &MdrBoneMatrix::IDENTITY, 1e-6, "identity bone");

    // Translated by (16.5, -32.25, 100.75) with 90-degree CCW Z rotation:
    // 16.5 * 64 = 1056 -> 32768 + 1056 = 33824
    // -32.25 * 64 = -2064 -> 32768 - 2064 = 30704
    // 100.75 * 64 = 6448 -> 32768 + 6448 = 39216
    let rot_trans_comp = pack_u16s_to_comp([
        33824, 30704, 39216, // tx=16.5, ty=-32.25, tz=100.75
        0x8000, 0x0002, 0x8000, // row 0: [0, -1, 0]
        0xFFFE, 0x8000, 0x8000, // row 1: [1, 0, 0]
        0x8000, 0x8000, 0xFFFE, // row 2: [0, 0, 1]
    ]);
    let decoded_rt = uncompress_bone_matrix(&rot_trans_comp);
    let expected_rt = rot_z_90_with_translation(16.5, -32.25, 100.75);
    assert_bone_approx(&decoded_rt, &expected_rt, 1e-6, "rotated translated bone");

    // Verify compress -> uncompress round-trip on 45-degree Z rotation + fractional offset.
    let bone_45 = MdrBoneMatrix {
        matrix: [
            [FRAC_1_SQRT_2, -FRAC_1_SQRT_2, 0.0, -12.125],
            [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 48.5],
            [0.0, 0.0, 1.0, -3.75],
        ],
    };
    let roundtrip = uncompress_bone_matrix(&compress_bone_matrix(&bone_45));
    assert_bone_approx(&roundtrip, &bone_45, 1e-4, "45-deg bone round-trip");
}

#[test]
fn mdr_parse_uncompressed_round_trip() {
    let original = build_sample_mdr_model();
    let encoded = encode_mdr_uncompressed(&original);
    let Ok(parsed) = MdrModel::parse(&encoded) else {
        panic!("expected encoded uncompressed MDR to parse cleanly");
    };

    assert_eq!(parsed, original, "uncompressed MDR round-trip mismatch");
    assert_eq!(
        parsed.model_bounds(0),
        (original.frames[0].bounds[0], original.frames[0].bounds[1]),
        "frame 0 bounds mismatch"
    );
    assert_eq!(
        parsed.model_bounds(99),
        (original.frames[2].bounds[0], original.frames[2].bounds[1]),
        "out-of-range frame bounds must clamp to last frame"
    );

    let Some(lod0) = parsed.select_lod(0) else {
        panic!("expected LOD 0");
    };
    assert_eq!(lod0.surfaces.len(), 2, "LOD 0 should have 2 surfaces");
    let Some(lod_clamped) = parsed.select_lod(10) else {
        panic!("expected clamped LOD");
    };
    assert_eq!(
        lod_clamped.surfaces[0].name, "body_low",
        "excessive LOD index must clamp to coarsest LOD"
    );
}

#[test]
fn mdr_parse_lowercases_surface_names_like_r_loadmdr() {
    let mut model = build_sample_mdr_model();
    model.lods[0].surfaces[0].name = String::from("Upper_Torso_Mesh");
    let encoded = encode_mdr_uncompressed(&model);
    let Ok(parsed) = MdrModel::parse(&encoded) else {
        panic!("expected MDR with mixed-case surface name to parse");
    };
    assert_eq!(
        parsed.lods[0].surfaces[0].name, "upper_torso_mesh",
        "R_LoadMDR lowercases surface names for skin lookup"
    );
}

#[test]
fn mdr_parse_compressed_round_trip() {
    let original = build_sample_mdr_model();
    let encoded = encode_mdr_compressed(&original);

    // Verify negative ofsFrames is written at header offset +80..84 (exact ioq3 R_LoadMDR layout).
    let ofs_frames = i32::from_le_bytes([encoded[80], encoded[81], encoded[82], encoded[83]]);
    assert!(
        ofs_frames < 0,
        "compressed MDR must encode negative ofsFrames, got {ofs_frames}"
    );

    let Ok(parsed) = MdrModel::parse(&encoded) else {
        panic!("expected compressed MDR to parse cleanly");
    };

    assert_eq!(parsed.name, original.name, "compressed model name mismatch");
    assert_eq!(
        parsed.num_frames, original.num_frames,
        "compressed num_frames mismatch"
    );
    assert_eq!(
        parsed.num_bones, original.num_bones,
        "compressed num_bones mismatch"
    );
    assert_eq!(parsed.lods, original.lods, "compressed LODs mismatch");
    assert_eq!(parsed.tags, original.tags, "compressed tags mismatch");

    for (frame_idx, (pf, of)) in parsed.frames.iter().zip(&original.frames).enumerate() {
        assert!(
            pf.name.is_empty(),
            "compressed MDR frames have no name (frame {frame_idx})"
        );
        assert_eq!(pf.bounds, of.bounds, "frame {frame_idx} bounds mismatch");
        assert_eq!(
            pf.local_origin, of.local_origin,
            "frame {frame_idx} local_origin mismatch"
        );
        assert!(
            approx_eq(pf.radius, of.radius, 1e-6),
            "frame {frame_idx} radius mismatch"
        );
        for (bone_idx, (pb, ob)) in pf.bones.iter().zip(&of.bones).enumerate() {
            assert_bone_approx(
                pb,
                ob,
                1e-4,
                &format!("compressed frame {frame_idx} bone {bone_idx}"),
            );
        }
    }
}

#[test]
fn mdr_parse_error_cases() {
    let valid = encode_mdr_uncompressed(&build_sample_mdr_model());

    // Truncated header
    assert_eq!(
        MdrModel::parse(&valid[..32]),
        Err(MdrError::Truncated),
        "short buffer must fail with Truncated"
    );

    // Truncated payload (ofsEnd exceeds buffer length)
    assert_eq!(
        MdrModel::parse(&valid[..valid.len() - 8]),
        Err(MdrError::Truncated),
        "payload shorter than ofsEnd must fail with Truncated"
    );

    // Invalid ident
    let mut bad_ident = valid.clone();
    bad_ident[0..4].copy_from_slice(b"IDP3");
    assert_eq!(
        MdrModel::parse(&bad_ident),
        Err(MdrError::InvalidIdent),
        "wrong magic must fail with InvalidIdent"
    );

    // Invalid version
    let mut bad_ver = valid.clone();
    bad_ver[4..8].copy_from_slice(&15_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&bad_ver),
        Err(MdrError::InvalidVersion),
        "wrong version must fail with InvalidVersion"
    );

    // Invalid counts: num_frames == 0, num_frames < 0, num_bones > MDR_MAX_BONES, num_lods > MDR_MAX_LODS
    let mut zero_frames = valid.clone();
    zero_frames[72..76].copy_from_slice(&0_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&zero_frames),
        Err(MdrError::InvalidCounts),
        "zero frames must fail with InvalidCounts"
    );

    let mut neg_frames = valid.clone();
    neg_frames[72..76].copy_from_slice(&(-2_i32).to_le_bytes());
    assert_eq!(
        MdrModel::parse(&neg_frames),
        Err(MdrError::InvalidCounts),
        "negative frame count must fail with InvalidCounts"
    );

    let mut too_many_bones = valid.clone();
    too_many_bones[76..80].copy_from_slice(&129_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&too_many_bones),
        Err(MdrError::InvalidCounts),
        "num_bones > MDR_MAX_BONES must fail with InvalidCounts"
    );

    let mut too_many_lods = valid.clone();
    too_many_lods[84..88].copy_from_slice(&5_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&too_many_lods),
        Err(MdrError::InvalidCounts),
        "num_lods > MDR_MAX_LODS must fail with InvalidCounts"
    );

    // Invalid offsets: ofs_frames == 0, ofs_frames inside header, ofs_frames == i32::MIN, ofs_end < 104
    let mut zero_ofs_frames = valid.clone();
    zero_ofs_frames[80..84].copy_from_slice(&0_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&zero_ofs_frames),
        Err(MdrError::InvalidOffset),
        "zero ofsFrames must fail with InvalidOffset"
    );

    let mut inside_hdr_ofs_frames = valid.clone();
    inside_hdr_ofs_frames[80..84].copy_from_slice(&64_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&inside_hdr_ofs_frames),
        Err(MdrError::InvalidOffset),
        "ofsFrames inside header must fail with InvalidOffset"
    );

    let mut min_ofs_frames = valid.clone();
    min_ofs_frames[80..84].copy_from_slice(&i32::MIN.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&min_ofs_frames),
        Err(MdrError::InvalidOffset),
        "i32::MIN ofsFrames must fail with InvalidOffset"
    );

    let mut small_ofs_end = valid;
    small_ofs_end[100..104].copy_from_slice(&32_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&small_ofs_end),
        Err(MdrError::InvalidOffset),
        "ofsEnd smaller than header must fail with InvalidOffset"
    );

    // Verify Display and std::error::Error implementations produce non-empty messages.
    for err in [
        MdrError::InvalidIdent,
        MdrError::InvalidVersion,
        MdrError::Truncated,
        MdrError::InvalidCounts,
        MdrError::InvalidOffset,
    ] {
        let dyn_err: &dyn std::error::Error = &err;
        assert!(
            !dyn_err.to_string().is_empty(),
            "MdrError Display string must be non-empty for {err:?}"
        );
    }
}

#[test]
fn interpolate_bones_blends_frontlerp_and_backlerp() {
    let frame_a = MdrFrame {
        bounds: [[-1.0; 3], [1.0; 3]],
        local_origin: [0.0; 3],
        radius: 2.0,
        name: String::from("new"),
        bones: vec![translation_bone(10.0, 20.0, 30.0)],
    };
    let frame_b = MdrFrame {
        bounds: [[-1.0; 3], [1.0; 3]],
        local_origin: [0.0; 3],
        radius: 2.0,
        name: String::from("old"),
        bones: vec![translation_bone(2.0, 4.0, 6.0)],
    };

    // backlerp = 0.0 -> 100% frame_a
    let at_zero = interpolate_bones(&frame_a, &frame_b, 0.0);
    assert_eq!(at_zero.len(), 1, "expected 1 bone");
    assert_bone_approx(&at_zero[0], &frame_a.bones[0], 1e-6, "backlerp=0.0");

    // backlerp = 1.0 -> 100% frame_b
    let at_one = interpolate_bones(&frame_a, &frame_b, 1.0);
    assert_bone_approx(&at_one[0], &frame_b.bones[0], 1e-6, "backlerp=1.0");

    // backlerp = 0.25 -> 0.75 * frame_a + 0.25 * frame_b = (8.0, 16.0, 24.0)
    let at_quarter = interpolate_bones(&frame_a, &frame_b, 0.25);
    assert_bone_approx(
        &at_quarter[0],
        &translation_bone(8.0, 16.0, 24.0),
        1e-5,
        "backlerp=0.25",
    );
}

#[test]
fn skin_mdr_surface_rigid_one_bone_and_two_bone_smooth_blend() {
    // Bone 0: pure translation by (10, 0, 0), identity rotation
    let bone0 = translation_bone(10.0, 0.0, 0.0);
    // Bone 1: 90-degree CCW Z rotation + translation (0, 20, 0)
    let bone1 = rot_z_90_with_translation(0.0, 20.0, 0.0);
    let skeleton = [bone0, bone1];

    let surface = MdrSurface {
        name: String::from("arm"),
        shader: String::from("textures/arm"),
        shader_index: 1,
        triangles: vec![[0, 1, 2]],
        verts: vec![
            // Vertex 0: 100% bone 0, local offset (2, 3, 4), normal (1, 0, 0)
            // Expected xyz = (12, 3, 4), normal = (1, 0, 0)
            MdrVertex {
                normal: [1.0, 0.0, 0.0],
                tex_coords: [0.1, 0.2],
                weights: vec![MdrWeight {
                    bone_index: 0,
                    bone_weight: 1.0,
                    offset: [2.0, 3.0, 4.0],
                }],
            },
            // Vertex 1: 100% bone 1 (90-deg CCW Z + translate (0, 20, 0)),
            // local offset (3, 1, 5), normal (1, 0, 0)
            // Rotated offset = (-1, 3, 5) + (0, 20, 0) = (-1, 23, 5)
            // Rotated normal = (0, 1, 0)
            MdrVertex {
                normal: [1.0, 0.0, 0.0],
                tex_coords: [0.3, 0.4],
                weights: vec![MdrWeight {
                    bone_index: 1,
                    bone_weight: 1.0,
                    offset: [3.0, 1.0, 5.0],
                }],
            },
            // Vertex 2: 50/50 blend between bone 0 and bone 1
            // Bone 0 contribution: offset (2, 0, 0) -> (12, 0, 0), normal (1, 0, 0)
            // Bone 1 contribution: offset (2, 0, 0) -> (0, 22, 0), normal (0, 1, 0)
            // Blended xyz = 0.5*(12, 0, 0) + 0.5*(0, 22, 0) = (6, 11, 0)
            // Blended normal = normalize(0.5*(1,0,0) + 0.5*(0,1,0)) = (sqrt(2)/2, sqrt(2)/2, 0)
            MdrVertex {
                normal: [1.0, 0.0, 0.0],
                tex_coords: [0.5, 0.75],
                weights: vec![
                    MdrWeight {
                        bone_index: 0,
                        bone_weight: 0.5,
                        offset: [2.0, 0.0, 0.0],
                    },
                    MdrWeight {
                        bone_index: 1,
                        bone_weight: 0.5,
                        offset: [2.0, 0.0, 0.0],
                    },
                ],
            },
            // Vertex 3: out-of-range bone index is safely skipped (no panic)
            MdrVertex {
                normal: [0.0, 0.0, 1.0],
                tex_coords: [0.9, 1.0],
                weights: vec![MdrWeight {
                    bone_index: 99,
                    bone_weight: 1.0,
                    offset: [1.0, 2.0, 3.0],
                }],
            },
        ],
        bone_refs: vec![0, 1],
    };

    let skinned = skin_mdr_surface(&surface, &skeleton);
    assert_eq!(skinned.len(), 4, "expected 4 skinned vertices");

    // Vertex 0: rigid translated
    assert_vec3_approx(skinned[0].xyz, [12.0, 3.0, 4.0], 1e-5, "rigid bone 0 xyz");
    assert_vec3_approx(skinned[0].normal, [1.0, 0.0, 0.0], 1e-5, "rigid bone 0 nrm");
    assert_eq!(skinned[0].st, [0.1, 0.2], "rigid bone 0 st");

    // Vertex 1: rigid rotated + translated
    assert_vec3_approx(skinned[1].xyz, [-1.0, 23.0, 5.0], 1e-5, "rigid bone 1 xyz");
    assert_vec3_approx(skinned[1].normal, [0.0, 1.0, 0.0], 1e-5, "rigid bone 1 nrm");
    assert_eq!(skinned[1].st, [0.3, 0.4], "rigid bone 1 st");

    // Vertex 2: 50/50 2-bone smooth blend with normalized normal
    assert_vec3_approx(skinned[2].xyz, [6.0, 11.0, 0.0], 1e-5, "2-bone blend xyz");
    assert_vec3_approx(
        skinned[2].normal,
        [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
        1e-5,
        "2-bone blend normalized normal",
    );
    let n_len = (skinned[2].normal[0].powi(2)
        + skinned[2].normal[1].powi(2)
        + skinned[2].normal[2].powi(2))
    .sqrt();
    assert!(
        approx_eq(n_len, 1.0, 1e-5),
        "2-bone blended normal must have unit length, got {n_len}"
    );
    assert_eq!(skinned[2].st, [0.5, 0.75], "2-bone blend st");

    // Vertex 3: out-of-range bone safely yields zeroed position & normal
    assert_eq!(skinned[3].xyz, [0.0, 0.0, 0.0], "oob bone xyz");
    assert_eq!(skinned[3].normal, [0.0, 0.0, 0.0], "oob bone normal");
    assert_eq!(skinned[3].st, [0.9, 1.0], "oob bone st");
}

#[test]
fn mdr_lerp_tag_interpolates_and_transposes_bone_axis() {
    let model = MdrModel {
        name: String::from("models/test/tag.mdr"),
        num_frames: 2,
        num_bones: 1,
        frames: vec![
            MdrFrame {
                bounds: [[-10.0; 3], [10.0; 3]],
                local_origin: [0.0; 3],
                radius: 18.0,
                name: String::from("f0"),
                bones: vec![MdrBoneMatrix::IDENTITY],
            },
            MdrFrame {
                bounds: [[-10.0; 3], [10.0; 3]],
                local_origin: [0.0; 3],
                radius: 18.0,
                name: String::from("f1"),
                // 90 deg CCW around Z: col 0 = [0, 1, 0], col 1 = [-1, 0, 0], col 2 = [0, 0, 1]
                bones: vec![rot_z_90_with_translation(10.0, 20.0, 30.0)],
            },
        ],
        lods: Vec::new(),
        tags: vec![MdrTag {
            bone_index: 0,
            name: String::from("tag_weapon"),
        }],
    };

    // frac = 0.0 -> frame 0 identity
    let Some(t0) = mdr_lerp_tag(&model, "tag_weapon", 0, 1, 0.0) else {
        panic!("expected tag_weapon at frac=0");
    };
    assert_vec3_approx(t0.origin, [0.0, 0.0, 0.0], 1e-6, "tag frac=0 origin");
    assert_vec3_approx(t0.axis[0], [1.0, 0.0, 0.0], 1e-6, "tag frac=0 axis[0]");
    assert_vec3_approx(t0.axis[1], [0.0, 1.0, 0.0], 1e-6, "tag frac=0 axis[1]");
    assert_vec3_approx(t0.axis[2], [0.0, 0.0, 1.0], 1e-6, "tag frac=0 axis[2]");

    // frac = 1.0 -> frame 1 with transposed basis (axis[j][k] = bone.matrix[k][j])
    let Some(t1) = mdr_lerp_tag(&model, "tag_weapon", 0, 1, 1.0) else {
        panic!("expected tag_weapon at frac=1");
    };
    assert_vec3_approx(t1.origin, [10.0, 20.0, 30.0], 1e-6, "tag frac=1 origin");
    assert_vec3_approx(t1.axis[0], [0.0, 1.0, 0.0], 1e-6, "tag frac=1 axis[0]");
    assert_vec3_approx(t1.axis[1], [-1.0, 0.0, 0.0], 1e-6, "tag frac=1 axis[1]");
    assert_vec3_approx(t1.axis[2], [0.0, 0.0, 1.0], 1e-6, "tag frac=1 axis[2]");

    // frac = 0.5 -> midpoint origin and normalized 45-degree axes
    let Some(t_mid) = mdr_lerp_tag(&model, "tag_weapon", 0, 1, 0.5) else {
        panic!("expected tag_weapon at frac=0.5");
    };
    assert_vec3_approx(t_mid.origin, [5.0, 10.0, 15.0], 1e-5, "tag frac=0.5 origin");
    assert_vec3_approx(
        t_mid.axis[0],
        [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
        1e-5,
        "tag frac=0.5 axis[0]",
    );
    assert_vec3_approx(
        t_mid.axis[1],
        [-FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
        1e-5,
        "tag frac=0.5 axis[1]",
    );
    assert_vec3_approx(t_mid.axis[2], [0.0, 0.0, 1.0], 1e-5, "tag frac=0.5 axis[2]");

    // Out-of-range frame clamps to last frame (frame 1)
    let Some(t_clamped) = mdr_lerp_tag(&model, "tag_weapon", 99, 99, 0.5) else {
        panic!("expected clamped tag_weapon");
    };
    assert_vec3_approx(t_clamped.origin, [10.0, 20.0, 30.0], 1e-5, "clamped tag");

    // Unknown tag returns None
    assert!(
        mdr_lerp_tag(&model, "tag_nonexistent", 0, 1, 0.5).is_none(),
        "unknown tag must return None"
    );
}

#[test]
fn compute_mesh_lod_near_medium_far_and_bias_clamping() {
    let view_origin = [0.0, 0.0, 0.0];
    let radius = 32.0;
    let lod_scale = 5.0; // Quake III default r_lodscale
    let num_lods = 3;

    // Near (dist = 50): projected_radius = 0.64, flod = 1 - 3.2 = -2.2 -> LOD 0
    assert_eq!(
        compute_mesh_lod(
            [50.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            0,
            num_lods
        ),
        0,
        "near entity must select LOD 0"
    );

    // Medium (dist = 250): projected_radius = 0.128, flod = 1 - 0.64 = 0.36, 0.36 * 3 = 1.08 -> LOD 1
    assert_eq!(
        compute_mesh_lod(
            [250.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            0,
            num_lods
        ),
        1,
        "medium-distance entity must select LOD 1"
    );

    // Far (dist = 1000): projected_radius = 0.032, flod = 1 - 0.16 = 0.84, 0.84 * 3 = 2.52 -> LOD 2
    assert_eq!(
        compute_mesh_lod(
            [1000.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            0,
            num_lods
        ),
        2,
        "far entity must select max LOD (2)"
    );

    // At view origin (dist = 0, e.g. view weapon): fallback to flod = 0 -> LOD 0
    assert_eq!(
        compute_mesh_lod(view_origin, view_origin, radius, lod_scale, 0, num_lods),
        0,
        "entity at view origin must select LOD 0"
    );
}

#[test]
fn compute_mesh_lod_bias_scale_and_degenerate_clamping() {
    let view_origin = [0.0, 0.0, 0.0];
    let radius = 32.0;
    let lod_scale = 5.0;
    let num_lods = 3;

    // r_lodbias shifts and clamps cleanly within 0..num_lods
    assert_eq!(
        compute_mesh_lod(
            [50.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            1,
            num_lods
        ),
        1,
        "positive lodbias must push near LOD 0 to LOD 1"
    );
    assert_eq!(
        compute_mesh_lod(
            [50.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            10,
            num_lods
        ),
        2,
        "large positive lodbias must clamp at num_lods - 1"
    );
    assert_eq!(
        compute_mesh_lod(
            [1000.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            -1,
            num_lods
        ),
        1,
        "negative lodbias must pull far LOD 2 to LOD 1"
    );
    assert_eq!(
        compute_mesh_lod(
            [1000.0, 0.0, 0.0],
            view_origin,
            radius,
            lod_scale,
            -10,
            num_lods
        ),
        0,
        "large negative lodbias must clamp at 0"
    );

    // r_lodscale > 20 is clamped to 20 per tr_mesh.c
    let at_20 = compute_mesh_lod([1000.0, 0.0, 0.0], view_origin, radius, 20.0, 0, 4);
    let at_100 = compute_mesh_lod([1000.0, 0.0, 0.0], view_origin, radius, 100.0, 0, 4);
    assert_eq!(at_20, at_100, "lod_scale above 20 must clamp to 20");

    // Degenerate num_lods (0 or 1) always returns 0
    assert_eq!(
        compute_mesh_lod([1000.0, 0.0, 0.0], view_origin, radius, lod_scale, 3, 1),
        0,
        "single-LOD model always selects LOD 0"
    );
    assert_eq!(
        compute_mesh_lod([1000.0, 0.0, 0.0], view_origin, radius, lod_scale, 3, 0),
        0,
        "zero-LOD model safely returns 0"
    );
}

#[test]
fn project_radius_and_view_lod_match_tr_mesh() {
    let view = default_90deg_view();

    // Entity 250 units ahead along +X with radius 32: proj[5] = 1.0 -> pr = 32/250 = 0.128
    let pr = project_radius(32.0, [250.0, 0.0, 0.0], &view);
    assert!(
        approx_eq(pr, 32.0 / 250.0, 1e-5),
        "90-deg FOV ProjectRadius mismatch: got {pr}"
    );
    assert_eq!(
        compute_mesh_lod_for_view([250.0, 0.0, 0.0], 32.0, 5.0, 0, 3, &view),
        1,
        "view-based LOD should match medium-distance LOD 1"
    );

    // Behind viewer (dist <= 0) returns projected radius 0.0 -> LOD 0
    assert!(
        approx_eq(project_radius(32.0, [-10.0, 0.0, 0.0], &view), 0.0, 1e-6),
        "behind-camera ProjectRadius must be 0.0"
    );
    assert_eq!(
        compute_mesh_lod_for_view([-10.0, 0.0, 0.0], 32.0, 5.0, 0, 3, &view),
        0,
        "behind-camera object falls back to LOD 0"
    );
}

#[test]
fn cull_model_bounds_inside_clipping_and_outside_frustum() {
    let mut view = default_90deg_view();
    setup_frustum(&mut view);
    let identity_axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let box_bounds = [[-5.0, -5.0, -5.0], [5.0, 5.0, 5.0]];
    let sphere_radius = (75.0_f32).sqrt(); // corner distance of [-5,5]^3

    // Completely inside frustum at x = 100
    assert_eq!(
        cull_model_bounds(
            box_bounds,
            [0.0, 0.0, 0.0],
            sphere_radius,
            [100.0, 0.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::In,
        "model centered well inside frustum must be CullOutcome::In"
    );

    // Straddling the +Y frustum side plane (y = x for 90-deg FOV): placed at [50, 50, 0]
    assert_eq!(
        cull_model_bounds(
            box_bounds,
            [0.0, 0.0, 0.0],
            sphere_radius,
            [50.0, 50.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::Clip,
        "model straddling frustum side plane must be CullOutcome::Clip"
    );

    // Completely behind camera (x = -40)
    assert_eq!(
        cull_model_bounds(
            box_bounds,
            [0.0, 0.0, 0.0],
            sphere_radius,
            [-40.0, 0.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::Out,
        "model behind camera must be CullOutcome::Out"
    );

    // Completely outside +Y side plane (at [20, 60, 0])
    assert_eq!(
        cull_model_bounds(
            box_bounds,
            [0.0, 0.0, 0.0],
            sphere_radius,
            [20.0, 60.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::Out,
        "model far to the side must be CullOutcome::Out"
    );

    // Sphere clips plane, but actual thin OBB is strictly outside:
    // Plane 1 normal = (1/sqrt2, -1/sqrt2, 0), dist = 0; inside iff x > y.
    // Thin box along Z: x in [-1, 1], y in [-1, 1], z in [-50, 50], radius = 50.02.
    // Place at [10, 15, 0]: center dist to plane 1 = (10 - 15)/sqrt2 = -3.535 (within +/-50 -> sphere Clips),
    // but max (x - y) across corners is (11 - 14) = -3 < 0 -> all 8 OBB corners are strictly behind plane 1!
    assert_eq!(
        cull_model_bounds(
            [[-1.0, -1.0, -50.0], [1.0, 1.0, 50.0]],
            [0.0, 0.0, 0.0],
            50.05,
            [10.0, 15.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::Out,
        "8-corner OBB refinement must cull box whose sphere clips plane"
    );

    // Non-normalized (upscaled 10x) entity axis skips sphere cull and tests scaled OBB corners:
    // Small box [-1, 1]^3 scaled 10x becomes [-10, 10]^3 around [100, 95, 0] -> straddles y = x -> Clip!
    // (Whereas unscaled sphere radius 1.73 at [100, 95, 0] has dist to plane 1 = 3.53 > 1.73 and would wrongly say In!)
    let scaled_axis = [[10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]];
    assert_eq!(
        cull_model_bounds(
            [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]],
            [0.0, 0.0, 0.0],
            1.74,
            [100.0, 95.0, 0.0],
            scaled_axis,
            &view.frustum,
        ),
        CullOutcome::Clip,
        "scaled entity axis must skip sphere early-out and cull via 8-corner OBB"
    );

    // Verify CullOutcome <-> CullResult round-trip conversions
    assert_eq!(CullResult::from(CullOutcome::In), CullResult::In, "In map");
    assert_eq!(
        CullResult::from(CullOutcome::Clip),
        CullResult::Clip,
        "Clip map"
    );
    assert_eq!(
        CullResult::from(CullOutcome::Out),
        CullResult::Out,
        "Out map"
    );
    assert_eq!(
        CullOutcome::from(CullResult::Clip),
        CullOutcome::Clip,
        "rev"
    );
}

#[test]
fn cull_model_frames_and_compute_fog_num() {
    let mut view = default_90deg_view();
    setup_frustum(&mut view);
    let identity_axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    let frame_inside = MdrFrame {
        bounds: [[-5.0, -5.0, -5.0], [5.0, 5.0, 5.0]],
        local_origin: [0.0, 0.0, 0.0],
        radius: 9.0,
        name: String::from("in"),
        bones: Vec::new(),
    };
    let frame_outside = MdrFrame {
        bounds: [[-5.0, 90.0, -5.0], [5.0, 100.0, 5.0]],
        local_origin: [0.0, 95.0, 0.0],
        radius: 9.0,
        name: String::from("out"),
        bones: Vec::new(),
    };

    // One frame inside + one frame outside -> merged OBB straddles plane -> Clip
    assert_eq!(
        cull_model_frames(
            &frame_inside,
            &frame_outside,
            [50.0, 0.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::Clip,
        "two-frame cull with one frame in and one out must return Clip"
    );

    // Both frames inside -> fast sphere early-out returns In
    assert_eq!(
        cull_model_frames(
            &frame_inside,
            &frame_inside,
            [100.0, 0.0, 0.0],
            identity_axis,
            &view.frustum,
        ),
        CullOutcome::In,
        "two-frame cull with both frames in must return In"
    );

    // Fog volume lookup (index 0 is sentinel unfogged entry, real fogs start at 1)
    let fogs = vec![
        WorldFog::default(),
        WorldFog {
            bounds: [[100.0, -50.0, -50.0], [200.0, 50.0, 50.0]],
            ..Default::default()
        },
        WorldFog {
            bounds: [[300.0, -50.0, -50.0], [400.0, 50.0, 50.0]],
            ..Default::default()
        },
    ];

    assert_eq!(
        compute_fog_num([150.0, 0.0, 0.0], [0.0, 0.0, 0.0], 10.0, &fogs),
        1,
        "entity inside fog volume 1 must return fog index 1"
    );
    assert_eq!(
        compute_fog_num([350.0, 0.0, 0.0], [0.0, 0.0, 0.0], 10.0, &fogs),
        2,
        "entity inside fog volume 2 must return fog index 2"
    );
    assert_eq!(
        compute_fog_num([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 10.0, &fogs),
        0,
        "entity outside all fog volumes must return 0"
    );
}

#[test]
fn cull_model_bounds_rotated_entity_axis_and_obb() {
    let mut view = default_90deg_view();
    setup_frustum(&mut view);

    // Long thin box along local +X: [-1, 1] x [-1, 1] x [-1, 1] stretched along X to [0, 40].
    // Rotate entity 90 degrees CCW around Z so local +X maps to world +Y!
    // Placed at [30, 0, 0]: unrotated it spans x in [30, 70], y in [-1, 1] (In),
    // but rotated 90 deg around Z it spans x in [29, 31], y in [0, 40], crossing y = x at (30, 30) -> Clip!
    let rot_z_90 = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let bounds = [[0.0, -1.0, -1.0], [40.0, 1.0, 1.0]];
    let local_origin = [20.0, 0.0, 0.0];
    let radius = (402.0_f32).sqrt();

    assert_eq!(
        cull_model_bounds(
            bounds,
            local_origin,
            radius,
            [30.0, 0.0, 0.0],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            &view.frustum,
        ),
        CullOutcome::In,
        "unrotated forward-pointing box at x=30..70 must be In"
    );

    assert_eq!(
        cull_model_bounds(
            bounds,
            local_origin,
            radius,
            [30.0, 0.0, 0.0],
            rot_z_90,
            &view.frustum,
        ),
        CullOutcome::Clip,
        "90-deg rotated box crossing +Y frustum plane must be Clip"
    );
}

#[test]
fn mdr_parse_corrupt_inner_sections_return_typed_errors() {
    let valid = encode_mdr_uncompressed(&build_sample_mdr_model());
    let ofs_lods_raw = i32::from_le_bytes([valid[88], valid[89], valid[90], valid[91]]);
    let Ok(ofs_lods) = usize::try_from(ofs_lods_raw) else {
        panic!("valid encoded MDR must have non-negative ofs_lods");
    };

    // Corrupt LOD 0 ofsEnd to be smaller than mdrLOD_t header (12 bytes)
    let mut bad_lod_end = valid.clone();
    bad_lod_end[ofs_lods + 8..ofs_lods + 12].copy_from_slice(&4_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&bad_lod_end),
        Err(MdrError::InvalidOffset),
        "LOD ofsEnd < 12 must fail with InvalidOffset"
    );

    // Corrupt first surface numVerts to exceed SHADER_MAX_VERTEXES (1000)
    let surf0 = ofs_lods + 12;
    let mut too_many_verts = valid.clone();
    too_many_verts[surf0 + 140..surf0 + 144].copy_from_slice(&1000_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&too_many_verts),
        Err(MdrError::InvalidCounts),
        "surface numVerts >= SHADER_MAX_VERTEXES must fail with InvalidCounts"
    );

    // Corrupt first surface ofsVerts to point inside the surface header (< 168)
    let mut bad_surf_verts = valid;
    bad_surf_verts[surf0 + 144..surf0 + 148].copy_from_slice(&32_i32.to_le_bytes());
    assert_eq!(
        MdrModel::parse(&bad_surf_verts),
        Err(MdrError::InvalidOffset),
        "surface ofsVerts < 168 must fail with InvalidOffset"
    );
}

#[test]
fn end_to_end_mdr_parse_interpolate_and_skin_pipeline() {
    let encoded = encode_mdr_uncompressed(&build_sample_mdr_model());
    let Ok(model) = MdrModel::parse(&encoded) else {
        panic!("expected sample MDR to parse");
    };

    // Interpolate 50/50 between frame 1 (bone 0 at +4 X) and frame 0 (bone 0 at 0)
    let bones = interpolate_bones(&model.frames[1], &model.frames[0], 0.5);
    let Some(lod0) = model.select_lod(0) else {
        panic!("expected LOD 0");
    };
    let skinned = skin_mdr_surface(&lod0.surfaces[0], &bones);

    assert_eq!(skinned.len(), 3, "torso surface has 3 vertices");
    // Vertex 0 has weight 1.0 on bone 0 with offset (0, 0, 0) -> midpoint translation (2, 0, 0)
    assert_vec3_approx(skinned[0].xyz, [2.0, 0.0, 0.0], 1e-5, "pipeline vert 0 xyz");
    assert_vec3_approx(
        skinned[0].normal,
        [1.0, 0.0, 0.0],
        1e-5,
        "pipeline vert 0 normal",
    );
}
