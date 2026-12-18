//! Integration tests for GL2 interleaved VAO/VBO packing, static world batching,
//! and GLSL shader permutation synthesis (`crates/renderer/src/gl2_vbo.rs`).

use std::path::Path;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::gl2_vbo::{
    ATTR_ALL_KNOWN, ATTR_BONE_INDEXES, ATTR_BONE_WEIGHTS, ATTR_COLOR, ATTR_INDEX_BONE_INDEXES,
    ATTR_INDEX_BONE_WEIGHTS, ATTR_INDEX_COLOR, ATTR_INDEX_LIGHTCOORD, ATTR_INDEX_LIGHTDIRECTION,
    ATTR_INDEX_NORMAL, ATTR_INDEX_POSITION, ATTR_INDEX_TANGENT, ATTR_INDEX_TEXCOORD,
    ATTR_LIGHTCOORD, ATTR_LIGHTDIRECTION, ATTR_MINIMAL_UV, ATTR_NORMAL, ATTR_POSITION,
    ATTR_TANGENT, ATTR_TEXCOORD, ATTR_WORLD_SURFACE, CALCLEVELSDEF_FIRST_PASS,
    DEPTHBLURDEF_NO_DEPTH, DEPTHBLURDEF_VERTICAL, DLIGHTDEF_USE_DEFORM_VERTEXES,
    FOGDEF_USE_BONE_ANIMATION, FOGDEF_USE_DEFORM_VERTEXES, GENERICDEF_ALL,
    GENERICDEF_USE_BONE_ANIMATION, GENERICDEF_USE_DEFORM_VERTEXES, GENERICDEF_USE_FOG,
    GENERICDEF_USE_RGBAGEN, GENERICDEF_USE_TCGEN_AND_TCMOD, GENERICDEF_USE_VERTEX_ANIMATION,
    GlslCacheStats, GlslProgramCache, GlslProgramFamily, LIGHTDEF_ENTITY_BONE_ANIMATION,
    LIGHTDEF_ENTITY_VERTEX_ANIMATION, LIGHTDEF_LIGHTTYPE_MASK, LIGHTDEF_USE_CUBEMAP,
    LIGHTDEF_USE_DELUXEMAP, LIGHTDEF_USE_LIGHT_VECTOR, LIGHTDEF_USE_LIGHT_VERTEX,
    LIGHTDEF_USE_LIGHTMAP, LIGHTDEF_USE_NORMALMAP, LIGHTDEF_USE_PARALLAXMAP,
    LIGHTDEF_USE_SHADOWMAP, LIGHTDEF_USE_SPECULARMAP, LIGHTDEF_USE_TCGEN_AND_TCMOD,
    MAX_VAO_NAME_LEN, SHADOWMAPDEF_USE_VERTEX_ANIMATION, VaoAttribKind, VaoComponentType,
    VaoDrawSlice, VaoSurfaceInput, VaoVertexInput, VboError, build_packed_vao, compute_vao_layout,
    merge_surface_vaos, synthesize_glsl_program, vao_pack_color, vao_pack_normal, vao_pack_tangent,
    vao_unpack_color, vao_unpack_normal, vao_unpack_tangent, world_surface_to_vao_geometry,
};
use ioq3_renderer::shader::ShaderRegistry;
use ioq3_renderer::world::RenderWorld;

fn sample_vertex(seed: f32) -> VaoVertexInput {
    VaoVertexInput {
        position: [seed * 10.0, seed * -5.0, seed * 2.5],
        normal: [0.0, 0.6, 0.8],
        tangent: [1.0, 0.0, 0.0, -1.0],
        texcoord: [seed * 0.25, 1.0 - seed * 0.125],
        lightcoord: [0.125 + seed * 0.05, 0.75 - seed * 0.05],
        color: [0.25, 0.5, 0.75, 1.0],
        lightdir: [0.0, 0.0, 1.0],
    }
}

fn assert_approx(actual: f32, expected: f32, eps: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual} (diff {diff})"
    );
}

const EXPECTED_ATTRIB_SPECS: [(VaoAttribKind, u32, &str, u8, VaoComponentType, bool, usize); 9] = [
    (
        VaoAttribKind::Position,
        ATTR_INDEX_POSITION,
        "attr_Position",
        3,
        VaoComponentType::F32,
        false,
        12,
    ),
    (
        VaoAttribKind::Normal,
        ATTR_INDEX_NORMAL,
        "attr_Normal",
        4,
        VaoComponentType::I16,
        true,
        8,
    ),
    (
        VaoAttribKind::Tangent,
        ATTR_INDEX_TANGENT,
        "attr_Tangent",
        4,
        VaoComponentType::I16,
        true,
        8,
    ),
    (
        VaoAttribKind::TexCoord,
        ATTR_INDEX_TEXCOORD,
        "attr_TexCoord0",
        2,
        VaoComponentType::F32,
        false,
        8,
    ),
    (
        VaoAttribKind::LightCoord,
        ATTR_INDEX_LIGHTCOORD,
        "attr_TexCoord1",
        2,
        VaoComponentType::F32,
        false,
        8,
    ),
    (
        VaoAttribKind::Color,
        ATTR_INDEX_COLOR,
        "attr_Color",
        4,
        VaoComponentType::U16,
        true,
        8,
    ),
    (
        VaoAttribKind::LightDir,
        ATTR_INDEX_LIGHTDIRECTION,
        "attr_LightDirection",
        4,
        VaoComponentType::I16,
        true,
        8,
    ),
    (
        VaoAttribKind::BoneIndexes,
        ATTR_INDEX_BONE_INDEXES,
        "attr_BoneIndexes",
        4,
        VaoComponentType::U8,
        false,
        4,
    ),
    (
        VaoAttribKind::BoneWeights,
        ATTR_INDEX_BONE_WEIGHTS,
        "attr_BoneWeights",
        4,
        VaoComponentType::U8,
        true,
        4,
    ),
];

#[test]
fn attrib_locations_match_q3_gl2_spec() {
    for (kind, location, glsl_name, components, comp_type, normalized, byte_size) in
        EXPECTED_ATTRIB_SPECS
    {
        assert_eq!(kind.location(), location, "location mismatch for {kind:?}");
        assert_eq!(kind.bit(), 1 << location, "bitmask mismatch for {kind:?}");
        assert_eq!(
            kind.glsl_name(),
            glsl_name,
            "GLSL name mismatch for {kind:?}"
        );
        assert_eq!(
            kind.components(),
            components,
            "component count mismatch for {kind:?}"
        );
        assert_eq!(
            kind.component_type(),
            comp_type,
            "component type mismatch for {kind:?}"
        );
        assert_eq!(
            kind.normalized(),
            normalized,
            "normalized flag mismatch for {kind:?}"
        );
        assert_eq!(
            kind.byte_size(),
            byte_size,
            "byte size mismatch for {kind:?}"
        );
    }

    assert_eq!(ATTR_INDEX_POSITION, 0, "position must be location 0");
    assert_eq!(ATTR_INDEX_TEXCOORD, 1, "texcoord must be location 1");
    assert_eq!(ATTR_INDEX_LIGHTCOORD, 2, "lightcoord must be location 2");
    assert_eq!(ATTR_INDEX_TANGENT, 3, "tangent must be location 3");
    assert_eq!(ATTR_INDEX_NORMAL, 4, "normal must be location 4");
    assert_eq!(ATTR_INDEX_COLOR, 5, "color must be location 5");
    assert_eq!(ATTR_INDEX_LIGHTDIRECTION, 7, "lightdir must be location 7");
    assert_eq!(
        ATTR_INDEX_BONE_INDEXES, 8,
        "bone indexes must be location 8"
    );
    assert_eq!(
        ATTR_INDEX_BONE_WEIGHTS, 9,
        "bone weights must be location 9"
    );
}

#[test]
fn minimal_uv_layout_stride_and_offsets() {
    let Ok((stride, attribs)) = compute_vao_layout(ATTR_MINIMAL_UV) else {
        panic!("minimal UV layout must succeed");
    };

    assert_eq!(stride, 20, "pos(12) + uv(8) must produce 20-byte stride");
    assert_eq!(attribs.len(), 2, "minimal UV layout must have 2 attributes");

    assert_eq!(
        attribs[0].kind,
        VaoAttribKind::Position,
        "first attr is Position"
    );
    assert_eq!(
        attribs[0].location, ATTR_INDEX_POSITION,
        "Position location"
    );
    assert_eq!(attribs[0].components, 3, "Position has 3 components");
    assert_eq!(attribs[0].offset, 0, "Position starts at offset 0");
    assert_eq!(
        attribs[0].stride, 20,
        "Position stride matches vertex stride"
    );
    assert!(!attribs[0].normalized, "Position is not normalized");

    assert_eq!(
        attribs[1].kind,
        VaoAttribKind::TexCoord,
        "second attr is TexCoord"
    );
    assert_eq!(
        attribs[1].location, ATTR_INDEX_TEXCOORD,
        "TexCoord location"
    );
    assert_eq!(attribs[1].components, 2, "TexCoord has 2 components");
    assert_eq!(attribs[1].offset, 12, "TexCoord starts at offset 12");
    assert_eq!(
        attribs[1].stride, 20,
        "TexCoord stride matches vertex stride"
    );
    assert!(!attribs[1].normalized, "TexCoord is not normalized");
}

#[test]
fn full_lightall_layout_matches_srfvert_60_bytes() {
    let Ok((stride, attribs)) = compute_vao_layout(ATTR_WORLD_SURFACE) else {
        panic!("full world surface layout must succeed");
    };

    assert_eq!(
        stride, 60,
        "full lightall VAO stride must match srfVert_t (60 bytes)"
    );
    assert_eq!(attribs.len(), 7, "full world surface has 7 attributes");

    let expected_offsets = [
        (VaoAttribKind::Position, 0_usize),
        (VaoAttribKind::Normal, 12),
        (VaoAttribKind::Tangent, 20),
        (VaoAttribKind::TexCoord, 28),
        (VaoAttribKind::LightCoord, 36),
        (VaoAttribKind::Color, 44),
        (VaoAttribKind::LightDir, 52),
    ];

    for (desc, (kind, offset)) in attribs.iter().zip(expected_offsets) {
        assert_eq!(desc.kind, kind, "attribute order must match R_CreateVao2");
        assert_eq!(desc.offset, offset, "offset mismatch for {kind:?}");
        assert_eq!(desc.stride, 60, "stride mismatch for {kind:?}");
    }

    let Ok((skinned_stride, skinned_attribs)) = compute_vao_layout(ATTR_ALL_KNOWN) else {
        panic!("skinned layout with bone attributes must succeed");
    };
    assert_eq!(
        skinned_stride, 68,
        "adding BoneIndexes(4) + BoneWeights(4) yields 68-byte stride"
    );
    assert_eq!(
        skinned_attribs.len(),
        9,
        "all known mask yields 9 attributes"
    );
    assert_eq!(
        skinned_attribs[7].offset, 60,
        "BoneIndexes starts at offset 60"
    );
    assert_eq!(
        skinned_attribs[8].offset, 64,
        "BoneWeights starts at offset 64"
    );
}

#[test]
fn snorm16_and_unorm16_pack_unpack_roundtrip() {
    let n = [0.267_261_24_f32, -0.534_522_5, 0.801_783_7];
    let packed_n = vao_pack_normal(n);
    assert_eq!(packed_n[3], 0, "R_VaoPackNormal sets 4th component to 0");
    let unpacked_n = vao_unpack_normal(packed_n);
    for axis in 0..3 {
        assert_approx(unpacked_n[axis], n[axis], 1e-4, "normal roundtrip");
    }

    let t = [-1.0_f32, 0.0, 0.5, -1.0];
    let packed_t = vao_pack_tangent(t);
    assert_eq!(packed_t[0], -32_767, "-1.0 packs to -32767");
    assert_eq!(packed_t[3], -32_767, "handedness -1.0 packs to -32767");
    let unpacked_t = vao_unpack_tangent(packed_t);
    for axis in 0..4 {
        assert_approx(unpacked_t[axis], t[axis], 1e-4, "tangent roundtrip");
    }

    let c = [0.0_f32, 0.25, 0.75, 1.0];
    let packed_c = vao_pack_color(c);
    assert_eq!(packed_c[0], 0, "0.0 color packs to 0");
    assert_eq!(packed_c[3], 65_535, "1.0 color packs to 65535");
    let unpacked_c = vao_unpack_color(packed_c);
    for ch in 0..4 {
        assert_approx(unpacked_c[ch], c[ch], 1e-4, "color roundtrip");
    }

    // Clamping and non-finite resilience.
    let clamped_n = vao_pack_normal([5.0, -5.0, f32::NAN]);
    assert_eq!(
        clamped_n,
        [32_767, -32_767, 0, 0],
        "non-finite/clamped normal"
    );
    let clamped_c = vao_pack_color([-1.0, 2.5, f32::INFINITY, f32::NAN]);
    assert_eq!(clamped_c, [0, 65_535, 0, 0], "non-finite/clamped color");
}

#[test]
fn build_packed_vao_little_endian_roundtrip() {
    let verts = [sample_vertex(1.0), sample_vertex(2.0), sample_vertex(3.0)];
    let indices = [0_u32, 1, 2, 2, 1, 0];

    let Ok(vao) = build_packed_vao("test_lightall", &verts, &indices, ATTR_WORLD_SURFACE) else {
        panic!("build_packed_vao should succeed on valid input");
    };

    assert_eq!(vao.name, "test_lightall", "VAO name preserved");
    assert_eq!(vao.vertex_count, 3, "vertex count");
    assert_eq!(vao.index_count, 6, "index count");
    assert_eq!(vao.stride, 60, "full lightall stride");
    assert_eq!(vao.vertex_bytes.len(), 180, "3 * 60 vertex bytes");
    assert_eq!(vao.index_bytes.len(), 24, "6 * 4 index bytes");

    // Verify raw little-endian bytes for vertex 0 position.x (10.0_f32).
    assert_eq!(
        &vao.vertex_bytes[0..4],
        &10.0_f32.to_le_bytes(),
        "position.x must be little-endian f32"
    );
    // Verify raw little-endian bytes for index 2 (2_u32).
    assert_eq!(
        &vao.index_bytes[8..12],
        &2_u32.to_le_bytes(),
        "index[2] must be little-endian u32"
    );

    assert_eq!(
        vao.unpack_indices(),
        indices.to_vec(),
        "index buffer roundtrip must be exact"
    );

    for (idx, expected) in verts.iter().enumerate() {
        let Some(decoded) = vao.unpack_vertex(idx) else {
            panic!("unpack_vertex({idx}) must return Some");
        };
        for axis in 0..3 {
            assert_approx(decoded.position[axis], expected.position[axis], 1e-6, "pos");
            assert_approx(decoded.normal[axis], expected.normal[axis], 1e-4, "normal");
            assert_approx(
                decoded.lightdir[axis],
                expected.lightdir[axis],
                1e-4,
                "lightdir",
            );
        }
        for axis in 0..4 {
            assert_approx(
                decoded.tangent[axis],
                expected.tangent[axis],
                1e-4,
                "tangent",
            );
            assert_approx(decoded.color[axis], expected.color[axis], 1e-4, "color");
        }
        for axis in 0..2 {
            assert_approx(decoded.texcoord[axis], expected.texcoord[axis], 1e-6, "uv");
            assert_approx(
                decoded.lightcoord[axis],
                expected.lightcoord[axis],
                1e-6,
                "lm",
            );
        }
    }

    assert!(
        vao.unpack_vertex(3).is_none(),
        "unpack_vertex past vertex_count must return None"
    );
    assert!(
        vao.attrib(VaoAttribKind::Tangent).is_some(),
        "attrib lookup finds Tangent"
    );
    assert!(
        vao.attrib(VaoAttribKind::BoneIndexes).is_none(),
        "attrib lookup omits disabled BoneIndexes"
    );
}

#[test]
fn build_packed_vao_rejects_out_of_bounds_indices() {
    let verts = [sample_vertex(1.0), sample_vertex(2.0), sample_vertex(3.0)];
    let bad_indices = [0_u32, 1, 3];

    let err = build_packed_vao("bad_idx", &verts, &bad_indices, ATTR_MINIMAL_UV);
    assert_eq!(
        err,
        Err(VboError::IndexOutOfBounds {
            index_position: 2,
            index: 3,
            vertex_count: 3,
        }),
        "out-of-bounds index must return IndexOutOfBounds"
    );
}

#[test]
fn build_packed_vao_validates_inputs() {
    let verts = [sample_vertex(1.0)];
    let indices = [0_u32];

    assert_eq!(
        build_packed_vao("", &verts, &indices, ATTR_MINIMAL_UV),
        Err(VboError::EmptyName),
        "empty VAO name must fail"
    );

    let too_long = "a".repeat(MAX_VAO_NAME_LEN);
    assert_eq!(
        build_packed_vao(&too_long, &verts, &indices, ATTR_MINIMAL_UV),
        Err(VboError::NameTooLong {
            len: MAX_VAO_NAME_LEN,
            max_len: MAX_VAO_NAME_LEN,
        }),
        "name >= MAX_VAO_NAME_LEN must fail"
    );

    assert_eq!(
        build_packed_vao("empty_v", &[], &indices, ATTR_MINIMAL_UV),
        Err(VboError::EmptyVertices),
        "empty vertex slice must fail"
    );
    assert_eq!(
        build_packed_vao("empty_i", &verts, &[], ATTR_MINIMAL_UV),
        Err(VboError::EmptyIndices),
        "empty index slice must fail"
    );
    assert_eq!(
        build_packed_vao("no_mask", &verts, &indices, 0),
        Err(VboError::EmptyAttribMask),
        "zero attribute mask must fail"
    );
    assert_eq!(
        build_packed_vao("bad_mask", &verts, &indices, ATTR_POSITION | (1 << 20)),
        Err(VboError::UnsupportedAttribMask {
            unknown_bits: 1 << 20,
        }),
        "unknown attribute mask bit must fail"
    );
}

#[test]
fn merge_surface_vaos_offsets_and_slice_bounds() {
    let s0_verts = [sample_vertex(1.0), sample_vertex(2.0), sample_vertex(3.0)];
    let s0_indices = [0_u32, 1, 2];

    // Surface 1 has 4 vertices, but only references local vertices 1, 2, 3.
    let s1_verts = [
        sample_vertex(10.0),
        sample_vertex(11.0),
        sample_vertex(12.0),
        sample_vertex(13.0),
    ];
    let s1_indices = [1_u32, 2, 3, 3, 2, 1];

    let s2_verts = [
        sample_vertex(20.0),
        sample_vertex(21.0),
        sample_vertex(22.0),
    ];
    let s2_indices = [0_u32, 2, 1];

    let inputs = [
        VaoSurfaceInput {
            verts: &s0_verts,
            indices: &s0_indices,
        },
        VaoSurfaceInput {
            verts: &s1_verts,
            indices: &s1_indices,
        },
        VaoSurfaceInput {
            verts: &s2_verts,
            indices: &s2_indices,
        },
    ];

    let Ok(merged) = merge_surface_vaos("static_world", &inputs, ATTR_WORLD_SURFACE) else {
        panic!("merge_surface_vaos should succeed");
    };

    assert_eq!(merged.buffer.vertex_count, 10, "3 + 4 + 3 merged vertices");
    assert_eq!(merged.buffer.index_count, 12, "3 + 6 + 3 merged indices");
    assert_eq!(merged.slices.len(), 3, "one VaoDrawSlice per surface");

    assert_eq!(
        merged.slices[0],
        VaoDrawSlice {
            first_index: 0,
            index_count: 3,
            min_vertex: 0,
            max_vertex: 2,
        },
        "surface 0 slice bounds"
    );
    assert_eq!(
        merged.slices[1],
        VaoDrawSlice {
            first_index: 3,
            index_count: 6,
            min_vertex: 4,
            max_vertex: 6,
        },
        "surface 1 slice bounds reflect actually referenced vertices [4..=6]"
    );
    assert_eq!(
        merged.slices[2],
        VaoDrawSlice {
            first_index: 9,
            index_count: 3,
            min_vertex: 7,
            max_vertex: 9,
        },
        "surface 2 slice bounds"
    );

    let unpacked_indices = merged.buffer.unpack_indices();
    assert_eq!(
        unpacked_indices,
        vec![0, 1, 2, 4, 5, 6, 6, 5, 4, 7, 9, 8],
        "rebased global indices must match surface offsets"
    );

    // Check vertex 7 matches s2_verts[0].
    let Some(v7) = merged.buffer.unpack_vertex(7) else {
        panic!("vertex 7 must unpack");
    };
    assert_approx(v7.position[0], s2_verts[0].position[0], 1e-6, "v7.x");
}

#[test]
fn merge_surface_vaos_rejects_empty_and_bad_local_index() {
    assert_eq!(
        merge_surface_vaos("empty_batch", &[], ATTR_MINIMAL_UV),
        Err(VboError::EmptySurfaceBatch),
        "empty surface slice must fail with EmptySurfaceBatch"
    );

    let s0_verts = [sample_vertex(1.0), sample_vertex(2.0), sample_vertex(3.0)];
    let s0_indices = [0_u32, 1, 2];
    let s1_verts = [sample_vertex(4.0), sample_vertex(5.0)];
    let s1_bad_indices = [0_u32, 2];

    let inputs = [
        VaoSurfaceInput {
            verts: &s0_verts,
            indices: &s0_indices,
        },
        VaoSurfaceInput {
            verts: &s1_verts,
            indices: &s1_bad_indices,
        },
    ];

    assert_eq!(
        merge_surface_vaos("bad_merge", &inputs, ATTR_MINIMAL_UV),
        Err(VboError::IndexOutOfBounds {
            index_position: 1,
            index: 2,
            vertex_count: 2,
        }),
        "out-of-bounds local index in second surface must fail"
    );
}

#[test]
fn merge_real_q3dm1_bsp_world_surfaces_into_static_vao() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }

    let Ok(paks) = PakSet::open(basedir) else {
        panic!("open baseq3 pk3s");
    };
    let Ok(Some(bsp_bytes)) = paks.read_file("maps/q3dm1.bsp") else {
        return;
    };

    let Ok(mut shaders) = ShaderRegistry::from_pak_set(&paks) else {
        panic!("load ShaderRegistry from baseq3");
    };
    let Ok(world) = RenderWorld::load(&bsp_bytes, &mut shaders, 2) else {
        panic!("load q3dm1 RenderWorld");
    };

    let extracted: Vec<(Vec<VaoVertexInput>, Vec<u32>)> = world
        .surfaces()
        .iter()
        .filter_map(world_surface_to_vao_geometry)
        .collect();
    assert!(
        extracted.len() > 100,
        "q3dm1 should yield > 100 renderable BSP surfaces, got {}",
        extracted.len()
    );

    let inputs: Vec<VaoSurfaceInput<'_>> = extracted
        .iter()
        .map(|(verts, indices)| VaoSurfaceInput { verts, indices })
        .collect();

    let Ok(merged) = merge_surface_vaos("q3dm1_world_vao", &inputs, ATTR_WORLD_SURFACE) else {
        panic!("merging q3dm1 world surfaces into a static VAO must succeed");
    };

    assert_eq!(
        merged.buffer.stride, 60,
        "q3dm1 static VAO stride is 60 bytes"
    );
    assert_eq!(
        merged.slices.len(),
        extracted.len(),
        "slice count matches extracted surface count"
    );

    let all_indices = merged.buffer.unpack_indices();
    for (surf_idx, slice) in merged.slices.iter().enumerate() {
        let start = usize::try_from(slice.first_index).unwrap_or(usize::MAX);
        let count = usize::try_from(slice.index_count).unwrap_or(0);
        let end = start.saturating_add(count);
        assert!(
            end <= all_indices.len(),
            "slice {surf_idx} index range [{start}..{end}] exceeds merged index count"
        );
        assert!(
            slice.min_vertex <= slice.max_vertex,
            "slice {surf_idx} min_vertex must be <= max_vertex"
        );
        for &global_idx in &all_indices[start..end] {
            assert!(
                global_idx >= slice.min_vertex && global_idx <= slice.max_vertex,
                "slice {surf_idx} global index {global_idx} outside [{}..={}]",
                slice.min_vertex,
                slice.max_vertex
            );
        }
    }

    // Spot-check first surface's first vertex round-trip against extracted geometry.
    let Some(first_unpacked) = merged.buffer.unpack_vertex(0) else {
        panic!("first q3dm1 vertex must unpack");
    };
    let expected_first = extracted[0].0[0];
    for axis in 0..3 {
        assert_approx(
            first_unpacked.position[axis],
            expected_first.position[axis],
            1e-5,
            "q3dm1 vertex 0 position",
        );
    }
}

#[test]
fn synthesize_all_eleven_glsl_families_valid_headers_and_uniforms() {
    assert_eq!(
        GlslProgramFamily::ALL.len(),
        11,
        "GlslProgramFamily::ALL must list all 11 families"
    );

    for family in GlslProgramFamily::ALL {
        let src = synthesize_glsl_program(family, 0, 150);
        assert_eq!(src.family, family, "family metadata preserved");
        assert_eq!(src.variant_flags, 0, "variant flags preserved");
        assert!(
            src.defines_header.starts_with("#version 150\n"),
            "{family:?} header must begin with #version 150"
        );
        assert!(
            src.vertex_source.contains("#define attribute in\n"),
            "{family:?} GLSL 150 vertex shader must map attribute -> in"
        );
        assert!(
            src.fragment_source.contains("out vec4 out_Color;\n"),
            "{family:?} GLSL 150 fragment shader must declare out_Color"
        );
        assert!(
            src.vertex_source.contains("void main()"),
            "{family:?} vertex shader must define main()"
        );
        assert!(
            src.fragment_source.contains("void main()"),
            "{family:?} fragment shader must define main()"
        );
        assert!(
            !src.uniforms.is_empty(),
            "{family:?} must expose at least one uniform"
        );
        assert!(
            !family.name().is_empty(),
            "{family:?} must have a non-empty shader stem name"
        );

        for uniform in &src.uniforms {
            let declared =
                src.vertex_source.contains(uniform) || src.fragment_source.contains(uniform);
            assert!(
                declared,
                "{family:?}: reported uniform '{uniform}' must appear in synthesized GLSL source"
            );
        }
    }
}

#[test]
fn synthesize_glsl_version_120_vs_330_compatibility_preamble() {
    let legacy = synthesize_glsl_program(GlslProgramFamily::Generic, 0, 120);
    assert!(
        legacy.defines_header.starts_with("#version 120\n"),
        "GLSL 120 header starts with #version 120"
    );
    assert!(
        !legacy.vertex_source.contains("#define attribute in"),
        "GLSL 120 must not rewrite attribute keyword"
    );
    assert!(
        !legacy.fragment_source.contains("out vec4 out_Color;"),
        "GLSL 120 must use built-in gl_FragColor"
    );

    let core330 = synthesize_glsl_program(GlslProgramFamily::Generic, 0, 330);
    assert!(
        core330.defines_header.starts_with("#version 330\n"),
        "GLSL 330 header starts with #version 330"
    );
    assert!(
        core330.vertex_source.contains("#define attribute in\n"),
        "GLSL 330 vertex shader maps attribute -> in"
    );
    assert!(
        core330
            .fragment_source
            .contains("#define texture2D texture\n"),
        "GLSL 330 fragment shader maps texture2D -> texture"
    );
}

#[test]
fn generic_permutations_defines_and_uniforms() {
    let flags = GENERICDEF_USE_DEFORM_VERTEXES
        | GENERICDEF_USE_TCGEN_AND_TCMOD
        | GENERICDEF_USE_VERTEX_ANIMATION
        | GENERICDEF_USE_FOG
        | GENERICDEF_USE_RGBAGEN;
    let prog = synthesize_glsl_program(GlslProgramFamily::Generic, flags, 150);

    for define in [
        "#define USE_DEFORM_VERTEXES\n",
        "#define USE_TCGEN\n",
        "#define USE_TCMOD\n",
        "#define USE_VERTEX_ANIMATION\n",
        "#define USE_FOG\n",
        "#define USE_RGBAGEN\n",
    ] {
        assert!(
            prog.defines_header.contains(define),
            "Generic defines_header missing {define:?}"
        );
    }

    for uniform in [
        "u_ModelViewProjectionMatrix",
        "u_DiffuseMap",
        "u_DeformGen",
        "u_DeformParams",
        "u_Time",
        "u_TCGen0",
        "u_DiffuseTexMatrix0",
        "u_VertexLerp",
        "u_FogDistance",
        "u_FogDepth",
        "u_FogColorMask",
        "u_ColorGen",
        "u_AlphaGen",
        "u_AmbientLight",
        "u_DirectedLight",
    ] {
        assert!(
            prog.uniforms.contains(&uniform),
            "Generic uniforms missing {uniform}"
        );
    }

    // Bone animation path when vertex animation is not set.
    let bone_prog = synthesize_glsl_program(
        GlslProgramFamily::Generic,
        GENERICDEF_USE_BONE_ANIMATION,
        150,
    );
    assert!(
        bone_prog
            .defines_header
            .contains("#define USE_BONE_ANIMATION\n"),
        "Generic bone variant defines USE_BONE_ANIMATION"
    );
    assert!(
        bone_prog.uniforms.contains(&"u_BoneMatrix"),
        "Generic bone variant declares u_BoneMatrix"
    );
    let bone_attribs = GlslProgramFamily::Generic.required_attribs(GENERICDEF_USE_BONE_ANIMATION);
    assert_eq!(
        bone_attribs & (ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS),
        ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS,
        "Generic bone variant requires bone attributes"
    );

    // Ensure GENERICDEF_ALL does not emit mutually exclusive bone animation alongside vertex animation.
    let all_prog = synthesize_glsl_program(GlslProgramFamily::Generic, GENERICDEF_ALL, 150);
    assert!(
        all_prog
            .defines_header
            .contains("#define USE_VERTEX_ANIMATION\n"),
        "vertex animation enabled in GENERICDEF_ALL"
    );
    assert!(
        !all_prog
            .defines_header
            .contains("#define USE_BONE_ANIMATION\n"),
        "vertex animation suppresses mutually exclusive USE_BONE_ANIMATION"
    );
}

#[test]
fn lightall_lightmap_pbr_permutation_defines_and_uniforms() {
    let flags = LIGHTDEF_USE_LIGHTMAP
        | LIGHTDEF_USE_NORMALMAP
        | LIGHTDEF_USE_DELUXEMAP
        | LIGHTDEF_USE_SPECULARMAP
        | LIGHTDEF_USE_PARALLAXMAP
        | LIGHTDEF_USE_SHADOWMAP
        | LIGHTDEF_USE_TCGEN_AND_TCMOD
        | LIGHTDEF_USE_CUBEMAP;

    assert_eq!(
        flags & LIGHTDEF_LIGHTTYPE_MASK,
        LIGHTDEF_USE_LIGHTMAP,
        "LIGHTTYPE_MASK extracts lightmap mode"
    );

    let prog = synthesize_glsl_program(GlslProgramFamily::LightAll, flags, 330);

    for define in [
        "#define USE_LIGHT\n",
        "#define USE_LIGHTMAP\n",
        "#define USE_NORMALMAP\n",
        "#define USE_DELUXEMAP\n",
        "#define USE_SPECULARMAP\n",
        "#define USE_PARALLAXMAP\n",
        "#define USE_SHADOWMAP\n",
        "#define USE_TCGEN\n",
        "#define USE_TCMOD\n",
        "#define USE_CUBEMAP\n",
    ] {
        assert!(
            prog.defines_header.contains(define),
            "LightAll defines_header missing {define:?}"
        );
    }
    assert!(
        !prog.defines_header.contains("#define USE_FAST_LIGHT\n"),
        "normal/specular LightAll must not enable USE_FAST_LIGHT"
    );

    for uniform in [
        "u_ModelViewProjectionMatrix",
        "u_DiffuseMap",
        "u_LightMap",
        "u_NormalMap",
        "u_DeluxeMap",
        "u_SpecularMap",
        "u_ShadowMap",
        "u_CubeMap",
        "u_ViewOrigin",
        "u_PrimaryLightOrigin",
        "u_PrimaryLightColor",
        "u_PrimaryLightAmbient",
        "u_NormalScale",
        "u_SpecularScale",
        "u_EnableTextures",
        "u_CubeMapInfo",
    ] {
        assert!(
            prog.uniforms.contains(&uniform),
            "LightAll uniforms missing {uniform}"
        );
    }

    let req = GlslProgramFamily::LightAll.required_attribs(flags);
    assert_eq!(
        req,
        ATTR_POSITION
            | ATTR_TEXCOORD
            | ATTR_LIGHTCOORD
            | ATTR_TANGENT
            | ATTR_NORMAL
            | ATTR_COLOR
            | ATTR_LIGHTDIRECTION,
        "full lightmap+normalmap LightAll requires all 7 world surface attributes"
    );
}

#[test]
fn lightall_light_modes_and_fast_light_fallback() {
    let lm_fast = synthesize_glsl_program(GlslProgramFamily::LightAll, LIGHTDEF_USE_LIGHTMAP, 150);
    assert!(
        lm_fast.defines_header.contains("#define USE_FAST_LIGHT\n"),
        "lightmap without normal/specular enables USE_FAST_LIGHT"
    );
    assert!(
        lm_fast.defines_header.contains("#define USE_LIGHTMAP\n"),
        "lightmap mode defines USE_LIGHTMAP"
    );
    assert!(
        lm_fast.uniforms.contains(&"u_LightMap"),
        "lightmap mode declares u_LightMap"
    );

    let vec_prog =
        synthesize_glsl_program(GlslProgramFamily::LightAll, LIGHTDEF_USE_LIGHT_VECTOR, 150);
    assert!(
        vec_prog
            .defines_header
            .contains("#define USE_LIGHT_VECTOR\n"),
        "light vector mode defines USE_LIGHT_VECTOR"
    );
    for uniform in [
        "u_LightOrigin",
        "u_LightRadius",
        "u_DirectedLight",
        "u_AmbientLight",
    ] {
        assert!(
            vec_prog.uniforms.contains(&uniform),
            "light vector mode must declare {uniform}"
        );
    }

    let vert_prog =
        synthesize_glsl_program(GlslProgramFamily::LightAll, LIGHTDEF_USE_LIGHT_VERTEX, 150);
    assert!(
        vert_prog
            .defines_header
            .contains("#define USE_LIGHT_VERTEX\n"),
        "vertex light mode defines USE_LIGHT_VERTEX"
    );
    assert_eq!(
        GlslProgramFamily::LightAll.required_attribs(LIGHTDEF_USE_LIGHT_VERTEX)
            & ATTR_LIGHTDIRECTION,
        ATTR_LIGHTDIRECTION,
        "vertex light mode binds attr_LightDirection"
    );
}

#[test]
fn lightall_entity_vertex_and_bone_animation_precedence() {
    let vert_anim = synthesize_glsl_program(
        GlslProgramFamily::LightAll,
        LIGHTDEF_USE_LIGHT_VECTOR | LIGHTDEF_ENTITY_VERTEX_ANIMATION,
        150,
    );
    assert!(
        vert_anim
            .defines_header
            .contains("#define USE_MODELMATRIX\n"),
        "entity vertex anim defines USE_MODELMATRIX"
    );
    assert!(
        vert_anim
            .defines_header
            .contains("#define USE_VERTEX_ANIMATION\n"),
        "entity vertex anim defines USE_VERTEX_ANIMATION"
    );
    assert!(
        vert_anim.uniforms.contains(&"u_ModelMatrix")
            && vert_anim.uniforms.contains(&"u_VertexLerp"),
        "entity vertex anim declares u_ModelMatrix and u_VertexLerp"
    );

    let bone_anim = synthesize_glsl_program(
        GlslProgramFamily::LightAll,
        LIGHTDEF_USE_LIGHT_VECTOR | LIGHTDEF_ENTITY_BONE_ANIMATION,
        150,
    );
    assert!(
        bone_anim
            .defines_header
            .contains("#define USE_BONE_ANIMATION\n"),
        "entity bone anim defines USE_BONE_ANIMATION"
    );
    assert!(
        bone_anim.uniforms.contains(&"u_BoneMatrix"),
        "entity bone anim declares u_BoneMatrix"
    );
    assert_eq!(
        GlslProgramFamily::LightAll.required_attribs(LIGHTDEF_ENTITY_BONE_ANIMATION)
            & (ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS),
        ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS,
        "entity bone anim requires bone attributes"
    );
}

#[test]
fn auxiliary_family_permutations_shadowfill_fogpass_dlight_calclevels_depthblur() {
    let sf = synthesize_glsl_program(
        GlslProgramFamily::ShadowFill,
        SHADOWMAPDEF_USE_VERTEX_ANIMATION,
        150,
    );
    assert!(
        sf.defines_header.contains("#define USE_VERTEX_ANIMATION\n"),
        "ShadowFill vertex anim define"
    );
    assert!(
        sf.uniforms.contains(&"u_LightOrigin") && sf.uniforms.contains(&"u_LightRadius"),
        "ShadowFill depth uniforms"
    );

    let pshadow = synthesize_glsl_program(GlslProgramFamily::PShadow, 0, 150);
    assert!(
        pshadow.defines_header.contains("#define USE_PCF\n")
            && pshadow.defines_header.contains("#define USE_DISCARD\n"),
        "PShadow enables USE_PCF and USE_DISCARD"
    );
    assert!(
        pshadow.uniforms.contains(&"u_ShadowMap") && pshadow.uniforms.contains(&"u_LightForward"),
        "PShadow uniforms"
    );

    let fog = synthesize_glsl_program(
        GlslProgramFamily::FogPass,
        FOGDEF_USE_DEFORM_VERTEXES | FOGDEF_USE_BONE_ANIMATION,
        150,
    );
    assert!(
        fog.defines_header.contains("#define USE_DEFORM_VERTEXES\n")
            && fog.defines_header.contains("#define USE_BONE_ANIMATION\n"),
        "FogPass deform+bone defines"
    );
    assert!(
        fog.uniforms.contains(&"u_FogDistance") && fog.uniforms.contains(&"u_BoneMatrix"),
        "FogPass uniforms"
    );

    let dlight = synthesize_glsl_program(
        GlslProgramFamily::DLight,
        DLIGHTDEF_USE_DEFORM_VERTEXES,
        150,
    );
    assert!(
        dlight
            .defines_header
            .contains("#define USE_DEFORM_VERTEXES\n"),
        "DLight deform define"
    );
    assert!(
        dlight.uniforms.contains(&"u_DlightInfo") && dlight.uniforms.contains(&"u_DiffuseMap"),
        "DLight uniforms"
    );

    let levels_first = synthesize_glsl_program(
        GlslProgramFamily::CalcLevels4x,
        CALCLEVELSDEF_FIRST_PASS,
        150,
    );
    assert!(
        levels_first.defines_header.contains("#define FIRST_PASS\n"),
        "CalcLevels4x first pass defines FIRST_PASS"
    );
    let levels_next = synthesize_glsl_program(GlslProgramFamily::CalcLevels4x, 0, 150);
    assert!(
        !levels_next.defines_header.contains("#define FIRST_PASS\n"),
        "CalcLevels4x subsequent pass omits FIRST_PASS"
    );

    let blur_horiz_depth = synthesize_glsl_program(GlslProgramFamily::DepthBlur, 0, 150);
    assert!(
        blur_horiz_depth
            .defines_header
            .contains("#define USE_HORIZONTAL_BLUR\n")
            && blur_horiz_depth
                .defines_header
                .contains("#define USE_DEPTH\n"),
        "DepthBlur default is horizontal with depth"
    );

    let blur_vert_nodepth = synthesize_glsl_program(
        GlslProgramFamily::DepthBlur,
        DEPTHBLURDEF_VERTICAL | DEPTHBLURDEF_NO_DEPTH,
        150,
    );
    assert!(
        blur_vert_nodepth
            .defines_header
            .contains("#define USE_VERTICAL_BLUR\n")
            && !blur_vert_nodepth
                .defines_header
                .contains("#define USE_DEPTH\n"),
        "DepthBlur vertical no-depth flags"
    );
}

#[test]
fn glsl_program_cache_hits_misses_and_clear() {
    let mut cache = GlslProgramCache::new(330);
    assert_eq!(cache.glsl_version(), 330, "cache targets GLSL 330");
    assert!(cache.is_empty(), "new cache starts empty");
    assert_eq!(
        cache.stats(),
        GlslCacheStats {
            hits: 0,
            misses: 0,
            cached_programs: 0,
        },
        "initial stats are zero"
    );
    assert!(
        cache.get(GlslProgramFamily::Generic, 0).is_none(),
        "read-only get on empty cache returns None"
    );
    assert_eq!(
        cache.stats().misses,
        0,
        "read-only get does not increment misses"
    );

    // First lookup: miss.
    let first_vs = cache
        .get_or_synthesize(GlslProgramFamily::LightAll, LIGHTDEF_USE_LIGHTMAP)
        .vertex_source
        .clone();
    assert_eq!(
        cache.stats(),
        GlslCacheStats {
            hits: 0,
            misses: 1,
            cached_programs: 1,
        },
        "first lookup records 1 miss"
    );

    // Second lookup of same key: hit.
    let second_vs = cache
        .get_or_synthesize(GlslProgramFamily::LightAll, LIGHTDEF_USE_LIGHTMAP)
        .vertex_source
        .clone();
    assert_eq!(first_vs, second_vs, "cached vertex source matches");
    assert_eq!(
        cache.stats(),
        GlslCacheStats {
            hits: 1,
            misses: 1,
            cached_programs: 1,
        },
        "repeated lookup records 1 hit"
    );

    // Distinct variant and distinct family: 2 more misses.
    let _ = cache.get_or_synthesize(
        GlslProgramFamily::LightAll,
        LIGHTDEF_USE_LIGHTMAP | LIGHTDEF_USE_NORMALMAP,
    );
    let _ = cache.get_or_synthesize(GlslProgramFamily::ToneMap, 0);
    assert_eq!(cache.len(), 3, "3 distinct permutations cached");
    assert_eq!(
        cache.stats(),
        GlslCacheStats {
            hits: 1,
            misses: 3,
            cached_programs: 3,
        },
        "stats reflect 1 hit and 3 misses"
    );

    // Read-only peek finds cached entry without changing hit count.
    assert!(
        cache.get(GlslProgramFamily::ToneMap, 0).is_some(),
        "peek finds cached ToneMap"
    );
    assert_eq!(cache.stats().hits, 1, "read-only get preserves hit count");

    cache.clear();
    assert!(cache.is_empty(), "clear empties cache");
    assert_eq!(
        cache.stats(),
        GlslCacheStats::default(),
        "clear resets hit/miss counters"
    );
}
