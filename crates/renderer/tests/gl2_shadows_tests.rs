//! Integration tests for GL2 cascaded sun shadows, projected entity shadows,
//! cubemap reflection probes, and PBR direct lighting helpers.

use std::f32::consts::PI;

use ioq3_renderer::gl2_shadows::{
    CascadeSplitConfig, CubemapProbe, CubemapProbeSet, MAX_SUN_CASCADES, PbrMaterial,
    build_pshadow_projection, compute_csm_splits, compute_sun_cascades, evaluate_pbr_direct,
    fresnel_schlick, ggx_ndf, parallax_correct_reflection, smith_geometry_ggx,
};

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn mat4_mul_point(m: &[f32; 16], p: [f32; 3]) -> [f32; 4] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15],
    ]
}

fn mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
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

fn vec3_norm(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

fn all_finite(m: &[f32; 16]) -> bool {
    m.iter().all(|v| v.is_finite())
}

#[test]
fn csm_splits_monotonic_and_bounded_across_1_to_4_cascades() {
    for count in 1..=MAX_SUN_CASCADES {
        let cfg = CascadeSplitConfig {
            near_z: 8.0,
            far_z: 4096.0,
            lambda: 0.65,
            cascade_count: count,
            shadow_map_size: 1024,
        };
        let splits = compute_csm_splits(&cfg);
        assert_eq!(splits.len(), count, "expected exact cascade count {count}");
        assert!(
            approx_eq(splits[0].0, cfg.near_z, 1.0e-4),
            "first cascade near split should equal near_z"
        );
        assert!(
            approx_eq(splits[count - 1].1, cfg.far_z, 1.0e-3),
            "last cascade far split should equal far_z"
        );
        for (idx, &(s_near, s_far)) in splits.iter().enumerate() {
            assert!(
                s_near.is_finite() && s_far.is_finite(),
                "cascade {idx} splits must be finite"
            );
            assert!(
                s_near < s_far,
                "cascade {idx} must have strictly increasing near < far"
            );
            if idx > 0 {
                assert!(
                    approx_eq(splits[idx - 1].1, s_near, 1.0e-5),
                    "adjacent cascades must meet contiguously at split boundary {idx}"
                );
            }
        }
    }
}

#[test]
fn csm_splits_clamps_cascade_count_and_lambda_and_invalid_bounds() {
    let zero_cfg = CascadeSplitConfig {
        near_z: 4.0,
        far_z: 1000.0,
        lambda: 0.5,
        cascade_count: 0,
        shadow_map_size: 512,
    };
    let zero_splits = compute_csm_splits(&zero_cfg);
    assert_eq!(
        zero_splits.len(),
        1,
        "cascade_count == 0 must clamp to at least 1 cascade"
    );

    let over_cfg = CascadeSplitConfig {
        cascade_count: 12,
        ..zero_cfg
    };
    let over_splits = compute_csm_splits(&over_cfg);
    assert_eq!(
        over_splits.len(),
        MAX_SUN_CASCADES,
        "cascade_count > MAX_SUN_CASCADES must clamp to MAX_SUN_CASCADES"
    );

    let neg_lambda = compute_csm_splits(&CascadeSplitConfig {
        lambda: -3.0,
        cascade_count: 4,
        ..zero_cfg
    });
    let zero_lambda = compute_csm_splits(&CascadeSplitConfig {
        lambda: 0.0,
        cascade_count: 4,
        ..zero_cfg
    });
    assert_eq!(
        neg_lambda, zero_lambda,
        "negative lambda must clamp to 0.0 (uniform)"
    );

    let high_lambda = compute_csm_splits(&CascadeSplitConfig {
        lambda: 5.0,
        cascade_count: 4,
        ..zero_cfg
    });
    let one_lambda = compute_csm_splits(&CascadeSplitConfig {
        lambda: 1.0,
        cascade_count: 4,
        ..zero_cfg
    });
    assert_eq!(
        high_lambda, one_lambda,
        "lambda > 1.0 must clamp to 1.0 (logarithmic)"
    );

    let inverted_bounds = compute_csm_splits(&CascadeSplitConfig {
        near_z: 500.0,
        far_z: 100.0,
        lambda: 0.5,
        cascade_count: 3,
        shadow_map_size: 512,
    });
    assert_eq!(
        inverted_bounds.len(),
        3,
        "inverted near/far should still produce requested cascade count"
    );
    for &(n, f) in &inverted_bounds {
        assert!(
            n.is_finite() && f.is_finite() && n < f,
            "inverted bounds must be repaired into strictly ordered finite splits"
        );
    }
}

#[test]
fn csm_splits_lambda_interpolates_between_uniform_and_logarithmic() {
    let base = CascadeSplitConfig {
        near_z: 10.0,
        far_z: 1000.0,
        lambda: 0.0,
        cascade_count: 2,
        shadow_map_size: 1024,
    };
    let uniform = compute_csm_splits(&base);
    let logarithmic = compute_csm_splits(&CascadeSplitConfig {
        lambda: 1.0,
        ..base
    });
    let practical = compute_csm_splits(&CascadeSplitConfig {
        lambda: 0.5,
        ..base
    });

    // For near=10, far=1000, m=2: uniform midpoint = 505, log midpoint = sqrt(10*1000) = 100.
    assert!(
        approx_eq(uniform[0].1, 505.0, 1.0e-3),
        "uniform midpoint should be 505.0, got {}",
        uniform[0].1
    );
    assert!(
        approx_eq(logarithmic[0].1, 100.0, 1.0e-3),
        "logarithmic midpoint should be 100.0, got {}",
        logarithmic[0].1
    );
    assert!(
        approx_eq(practical[0].1, 302.5, 1.0e-3),
        "lambda=0.5 midpoint should be average (302.5), got {}",
        practical[0].1
    );
}

#[test]
fn sun_cascades_matrices_finite_and_enclose_frustum_corners() {
    let cfg = CascadeSplitConfig {
        near_z: 8.0,
        far_z: 2048.0,
        lambda: 0.5,
        cascade_count: 4,
        shadow_map_size: 1024,
    };
    let origin = [120.0, -45.0, 64.0];
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let fov_x = 90.0;
    let fov_y = 75.0;
    let sun_dir = [0.4, -0.3, 0.85];

    let cascades = compute_sun_cascades(origin, axis, fov_x, fov_y, sun_dir, &cfg);
    assert_eq!(cascades.len(), 4, "should produce 4 cascades");

    let tan_x = (fov_x * PI / 360.0).tan();
    let tan_y = (fov_y * PI / 360.0).tan();

    for (idx, cascade) in cascades.iter().enumerate() {
        assert!(
            all_finite(&cascade.view_matrix),
            "cascade {idx} view_matrix must be finite"
        );
        assert!(
            all_finite(&cascade.proj_matrix),
            "cascade {idx} proj_matrix must be finite"
        );
        assert!(
            all_finite(&cascade.view_proj),
            "cascade {idx} view_proj must be finite"
        );
        assert!(
            cascade.texel_world_size.is_finite() && cascade.texel_world_size > 0.0,
            "cascade {idx} texel_world_size must be positive and finite"
        );

        let recomputed = mat4_mul(&cascade.proj_matrix, &cascade.view_matrix);
        for elem in 0..16 {
            assert!(
                approx_eq(cascade.view_proj[elem], recomputed[elem], 1.0e-4),
                "cascade {idx} view_proj[{elem}] must match proj * view"
            );
        }

        // Verify all 8 frustum corners of the slice lie inside clip space [-1, 1]^3.
        for &z in &[cascade.split_near, cascade.split_far] {
            let hx = z * tan_x;
            let hy = z * tan_y;
            for &sx in &[-1.0_f32, 1.0_f32] {
                for &sy in &[-1.0_f32, 1.0_f32] {
                    let corner = [origin[0] + z, origin[1] + sx * hx, origin[2] + sy * hy];
                    let clip = mat4_mul_point(&cascade.view_proj, corner);
                    assert!(
                        approx_eq(clip[3], 1.0, 1.0e-5),
                        "orthographic clip w must equal 1.0"
                    );
                    assert!(
                        clip[0] >= -1.001 && clip[0] <= 1.001,
                        "cascade {idx} corner clip x={} outside [-1, 1]",
                        clip[0]
                    );
                    assert!(
                        clip[1] >= -1.001 && clip[1] <= 1.001,
                        "cascade {idx} corner clip y={} outside [-1, 1]",
                        clip[1]
                    );
                    assert!(
                        clip[2] >= -1.001 && clip[2] <= 1.001,
                        "cascade {idx} corner clip z={} outside [-1, 1]",
                        clip[2]
                    );
                }
            }
        }
    }
}

#[test]
fn sun_cascades_texel_snapping_stable_under_subtexel_camera_jitter() {
    let cfg = CascadeSplitConfig {
        near_z: 8.0,
        far_z: 2048.0,
        lambda: 0.5,
        cascade_count: 3,
        shadow_map_size: 512,
    };
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let sun_dir = [0.3, 0.4, 0.86];
    let base_origin = [256.0, 128.0, 32.0];
    let world_point = [420.0, 150.0, 20.0];

    let base_cascades = compute_sun_cascades(base_origin, axis, 90.0, 90.0, sun_dir, &cfg);
    let map_size_f = 512.0_f32;

    // Test several sub-texel camera jitters including positive and negative offsets.
    let jitters = [
        [0.01, -0.02, 0.015],
        [-0.03, 0.025, -0.01],
        [0.05, 0.04, 0.03],
        [1.75, -2.35, 0.85],
    ];

    for jitter in jitters {
        let jittered_origin = [
            base_origin[0] + jitter[0],
            base_origin[1] + jitter[1],
            base_origin[2] + jitter[2],
        ];
        let moved_cascades = compute_sun_cascades(jittered_origin, axis, 90.0, 90.0, sun_dir, &cfg);

        for (idx, (c0, c1)) in base_cascades.iter().zip(moved_cascades.iter()).enumerate() {
            assert!(
                approx_eq(c0.texel_world_size, c1.texel_world_size, 1.0e-4),
                "cascade {idx} texel_world_size must remain invariant under translation"
            );

            let clip0 = mat4_mul_point(&c0.view_proj, world_point);
            let clip1 = mat4_mul_point(&c1.view_proj, world_point);

            let u0 = (clip0[0] * 0.5 + 0.5) * map_size_f;
            let v0 = (clip0[1] * 0.5 + 0.5) * map_size_f;
            let u1 = (clip1[0] * 0.5 + 0.5) * map_size_f;
            let v1 = (clip1[1] * 0.5 + 0.5) * map_size_f;

            let du = u1 - u0;
            let dv = v1 - v0;
            assert!(
                (du - du.round()).abs() < 1.0e-2,
                "cascade {idx} shadow texel U shift ({du}) must be an integer to prevent swimming"
            );
            assert!(
                (dv - dv.round()).abs() < 1.0e-2,
                "cascade {idx} shadow texel V shift ({dv}) must be an integer to prevent swimming"
            );
        }
    }
}

#[test]
fn sun_cascades_handles_vertical_and_degenerate_sun_directions() {
    let cfg = CascadeSplitConfig::default();
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    for sun_dir in [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [0.0, 0.0, 0.0]] {
        let cascades = compute_sun_cascades([0.0, 0.0, 0.0], axis, 90.0, 90.0, sun_dir, &cfg);
        assert_eq!(
            cascades.len(),
            cfg.cascade_count,
            "must return full cascade count for sun_dir={sun_dir:?}"
        );
        for cascade in &cascades {
            assert!(
                all_finite(&cascade.view_matrix)
                    && all_finite(&cascade.proj_matrix)
                    && all_finite(&cascade.view_proj),
                "matrices must be finite for sun_dir={sun_dir:?}"
            );
            assert!(
                cascade.texel_world_size > 0.0 && cascade.texel_world_size.is_finite(),
                "texel_world_size must be positive for sun_dir={sun_dir:?}"
            );
        }
    }
}

#[test]
fn pshadow_projection_valid_matrices_and_frustum_containment() {
    let entity_origin = [100.0, 200.0, 50.0];
    let entity_radius = 24.0;
    let raw_light_dir = [0.0, 0.0, 4.0]; // unnormalized straight-up light
    let max_dist = 256.0;

    let Some(spec) =
        build_pshadow_projection(entity_origin, entity_radius, raw_light_dir, max_dist)
    else {
        panic!("expected valid PShadowSpec for well-formed inputs");
    };

    assert_eq!(
        spec.entity_origin, entity_origin,
        "entity_origin must be preserved"
    );
    assert!(
        approx_eq(spec.entity_radius, entity_radius, 1.0e-5),
        "entity_radius must be preserved"
    );
    assert!(
        approx_eq(spec.light_dir[0], 0.0, 1.0e-5)
            && approx_eq(spec.light_dir[1], 0.0, 1.0e-5)
            && approx_eq(spec.light_dir[2], 1.0, 1.0e-5),
        "light_dir must be normalized to unit length"
    );
    assert!(
        approx_eq(spec.light_dist, max_dist, 1.0e-4),
        "light_dist should equal max_dist when max_dist >= 3 * radius"
    );
    assert!(
        all_finite(&spec.view_matrix) && all_finite(&spec.proj_matrix),
        "pshadow view and proj matrices must be finite"
    );

    // Entity origin should project inside NDC [-1, 1]^3 and be inside all 6 frustum planes.
    let vp = mat4_mul(&spec.proj_matrix, &spec.view_matrix);
    let clip = mat4_mul_point(&vp, entity_origin);
    assert!(
        approx_eq(clip[0], 0.0, 1.0e-4) && approx_eq(clip[1], 0.0, 1.0e-4),
        "entity center must project to shadow map center (0, 0)"
    );
    assert!(
        clip[2] > -1.0 && clip[2] < 1.0,
        "entity center clip Z ({}) must be strictly inside (-1, 1)",
        clip[2]
    );
    assert!(
        spec.contains_point(entity_origin),
        "entity origin must be inside pshadow frustum"
    );

    // A point cast onto the floor below the entity (within light_dist) must be inside.
    assert!(
        spec.contains_point([100.0, 200.0, -50.0]),
        "point below entity along shadow direction must be inside frustum"
    );
    // Point behind light origin (above entity by more than entity_radius) must be outside.
    assert!(
        !spec.contains_point([100.0, 200.0, 50.0 + entity_radius + 10.0]),
        "point behind light origin must be culled by near plane"
    );
    // Point beyond far plane must be outside.
    assert!(
        !spec.contains_point([100.0, 200.0, 50.0 + entity_radius - max_dist - 10.0]),
        "point beyond light_dist must be culled by far plane"
    );
    // Point laterally outside entity_radius must be outside.
    assert!(
        !spec.contains_point([100.0 + entity_radius + 5.0, 200.0, 50.0]),
        "point laterally outside entity_radius must be culled"
    );
}

#[test]
fn pshadow_projection_enforces_minimum_depth_of_three_radii() {
    let Some(spec) = build_pshadow_projection([0.0, 0.0, 0.0], 40.0, [1.0, 1.0, 1.0], 50.0) else {
        panic!("expected valid PShadowSpec");
    };
    assert!(
        approx_eq(spec.light_dist, 120.0, 1.0e-4),
        "light_dist must be raised to at least 3 * entity_radius (120.0), got {}",
        spec.light_dist
    );
}

#[test]
fn pshadow_projection_rejects_degenerate_inputs() {
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], 16.0, [0.0, 0.0, 0.0], 128.0).is_none(),
        "zero light_dir must be rejected"
    );
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], 16.0, [f32::NAN, 0.0, 1.0], 128.0).is_none(),
        "NaN light_dir must be rejected"
    );
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], 16.0, [f32::INFINITY, 0.0, 0.0], 128.0).is_none(),
        "infinite light_dir must be rejected"
    );
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], 0.0, [0.0, 0.0, 1.0], 128.0).is_none(),
        "zero entity_radius must be rejected"
    );
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], -5.0, [0.0, 0.0, 1.0], 128.0).is_none(),
        "negative entity_radius must be rejected"
    );
    assert!(
        build_pshadow_projection([0.0, 0.0, 0.0], 16.0, [0.0, 0.0, 1.0], 0.0).is_none(),
        "zero max_dist must be rejected"
    );
    assert!(
        build_pshadow_projection([f32::NAN, 0.0, 0.0], 16.0, [0.0, 0.0, 1.0], 128.0).is_none(),
        "non-finite entity_origin must be rejected"
    );
}

#[test]
fn cubemap_probe_set_selects_nearest_probe_and_handles_empty() {
    let empty = CubemapProbeSet::new();
    assert!(empty.is_empty(), "new probe set must be empty");
    assert!(
        empty.select_nearest_probe([0.0, 0.0, 0.0]).is_none(),
        "empty probe set must return None"
    );

    let mut set = CubemapProbeSet::new();
    set.push(CubemapProbe {
        name: String::from("hallway"),
        origin: [0.0, 0.0, 0.0],
        mins: [-100.0, -100.0, -100.0],
        maxs: [100.0, 100.0, 100.0],
        parallax_radius: 100.0,
    });
    set.push(CubemapProbe {
        name: String::from("atrium"),
        origin: [200.0, 0.0, 0.0],
        mins: [100.0, -100.0, -100.0],
        maxs: [300.0, 100.0, 100.0],
        parallax_radius: 100.0,
    });
    set.push(CubemapProbe {
        name: String::from("courtyard"),
        origin: [0.0, 300.0, 0.0],
        mins: [-100.0, 200.0, -100.0],
        maxs: [100.0, 400.0, 100.0],
        parallax_radius: 100.0,
    });

    assert_eq!(set.len(), 3, "probe set should contain 3 probes");

    let Some((idx, dist)) = set.select_nearest_probe([185.0, 0.0, 0.0]) else {
        panic!("expected a nearest probe match");
    };
    assert_eq!(idx, 1, "atrium probe at x=200 should be nearest to x=185");
    assert!(
        approx_eq(dist, 15.0, 1.0e-4),
        "distance to atrium probe should be 15.0, got {dist}"
    );

    assert!(
        set.select_nearest_probe([f32::NAN, 0.0, 0.0]).is_none(),
        "non-finite query point must return None"
    );
}

#[test]
fn cubemap_parallax_at_probe_origin_preserves_reflection_direction() {
    let probe = CubemapProbe {
        name: String::from("room"),
        origin: [10.0, 20.0, 30.0],
        mins: [-90.0, -80.0, -70.0],
        maxs: [110.0, 120.0, 130.0],
        parallax_radius: 100.0,
    };
    let dir = vec3_norm([0.6, -0.3, 0.74]);
    let corrected = CubemapProbeSet::parallax_correct_reflection(probe.origin, dir, &probe);

    for i in 0..3 {
        assert!(
            approx_eq(corrected[i], dir[i], 1.0e-5),
            "at probe origin, parallax correction must preserve direction component {i}"
        );
    }
}

#[test]
fn cubemap_parallax_off_center_hits_exact_aabb_wall() {
    let probe = CubemapProbe {
        name: String::from("box"),
        origin: [0.0, 0.0, 0.0],
        mins: [-10.0, -10.0, -10.0],
        maxs: [10.0, 10.0, 10.0],
        parallax_radius: 10.0,
    };

    // Axis-aligned ray from (0, 5, 0) in +X direction hits +X wall at (10, 5, 0).
    let corrected_axis = parallax_correct_reflection([0.0, 5.0, 0.0], [1.0, 0.0, 0.0], &probe);
    let expected_axis = vec3_norm([10.0, 5.0, 0.0]);
    for i in 0..3 {
        assert!(
            approx_eq(corrected_axis[i], expected_axis[i], 1.0e-5),
            "axis-aligned box parallax component {i} mismatch: got {}, expected {}",
            corrected_axis[i],
            expected_axis[i]
        );
    }

    // Diagonal ray from (5, 0, 0) along (1, 1, 0) hits +X wall at (10, 5, 0) before +Y wall.
    let corrected_diag = parallax_correct_reflection([5.0, 0.0, 0.0], [1.0, 1.0, 0.0], &probe);
    let expected_diag = vec3_norm([10.0, 5.0, 0.0]);
    for i in 0..3 {
        assert!(
            approx_eq(corrected_diag[i], expected_diag[i], 1.0e-5),
            "diagonal box parallax component {i} mismatch: got {}, expected {}",
            corrected_diag[i],
            expected_diag[i]
        );
    }
}

#[test]
fn cubemap_parallax_fallback_radius_and_degenerate_dir() {
    let fallback_probe = CubemapProbe {
        name: String::from("radius_only"),
        origin: [0.0, 0.0, 0.0],
        mins: [0.0, 0.0, 0.0],
        maxs: [0.0, 0.0, 0.0],
        parallax_radius: 10.0,
    };
    let corrected = parallax_correct_reflection([0.0, 5.0, 0.0], [1.0, 0.0, 0.0], &fallback_probe);
    let expected = vec3_norm([10.0, 5.0, 0.0]);
    for i in 0..3 {
        assert!(
            approx_eq(corrected[i], expected[i], 1.0e-5),
            "degenerate AABB should fall back to parallax_radius cube on axis {i}"
        );
    }

    let zero_out = parallax_correct_reflection([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], &fallback_probe);
    assert_eq!(
        zero_out,
        [0.0, 0.0, 0.0],
        "degenerate zero reflection vector must return [0, 0, 0]"
    );
}

#[test]
fn pbr_fresnel_schlick_endpoints_and_monotonicity() {
    let f0 = [0.04, 0.12, 0.85];

    let at_normal = fresnel_schlick(1.0, f0);
    for i in 0..3 {
        assert!(
            approx_eq(at_normal[i], f0[i], 1.0e-6),
            "Fresnel at normal incidence (cos=1) must equal f0[{i}]"
        );
    }

    let at_grazing = fresnel_schlick(0.0, f0);
    for (i, &val) in at_grazing.iter().enumerate() {
        assert!(
            approx_eq(val, 1.0, 1.0e-6),
            "Fresnel at grazing angle (cos=0) must equal 1.0 on channel {i}, got {val}"
        );
    }

    let mut prev = at_normal;
    for step in 1..=10_u16 {
        let cos_theta = 1.0 - f32::from(step) / 10.0;
        let curr = fresnel_schlick(cos_theta, f0);
        for i in 0..3 {
            assert!(
                curr[i] >= prev[i] - 1.0e-6,
                "Fresnel must increase monotonically toward grazing angles on channel {i}"
            );
        }
        prev = curr;
    }
}

#[test]
fn pbr_ggx_ndf_peak_roughness_behavior_and_normalization() {
    // At roughness = 1.0 (alpha = 1.0), GGX NDF is isotropic 1 / PI for all n_dot_h.
    let expected_isotropic = 1.0 / PI;
    for &nh in &[0.0_f32, 0.25, 0.5, 0.75, 1.0] {
        let d = ggx_ndf(nh, 1.0);
        assert!(
            approx_eq(d, expected_isotropic, 1.0e-5),
            "GGX NDF at roughness=1.0 should equal 1/PI ({expected_isotropic}), got {d}"
        );
    }

    // Smoother surface must have a sharper/higher specular peak at n_dot_h = 1.0.
    let smooth_peak = ggx_ndf(1.0, 0.2);
    let rough_peak = ggx_ndf(1.0, 0.8);
    assert!(
        smooth_peak > rough_peak * 10.0,
        "smoother GGX peak ({smooth_peak}) must greatly exceed rough peak ({rough_peak})"
    );

    // Check hemisphere normalization: 2*PI * integral_0^1 D(cos_theta) * cos_theta d(cos_theta) == 1.
    let steps = 2000_u16;
    let dc = 1.0 / f32::from(steps);
    for &roughness in &[0.25_f32, 0.5, 0.85, 1.0] {
        let mut integral = 0.0_f32;
        for i in 0..steps {
            let c = (f32::from(i) + 0.5) * dc;
            integral += ggx_ndf(c, roughness) * c * dc;
        }
        let norm = 2.0 * PI * integral;
        assert!(
            approx_eq(norm, 1.0, 1.5e-2),
            "GGX NDF hemisphere integral for roughness={roughness} should be ~1.0, got {norm}"
        );
    }
}

#[test]
fn pbr_smith_geometry_bounds_and_monotonicity() {
    assert!(
        approx_eq(smith_geometry_ggx(0.0, 0.5, 0.5), 0.0, 1.0e-6),
        "Smith G must be 0 when n_dot_v == 0"
    );
    assert!(
        approx_eq(smith_geometry_ggx(0.5, -0.2, 0.5), 0.0, 1.0e-6),
        "Smith G must be 0 when n_dot_l < 0"
    );
    assert!(
        approx_eq(smith_geometry_ggx(1.0, 1.0, 0.5), 1.0, 1.0e-6),
        "Smith G must be 1.0 at normal incidence/view"
    );

    let g_smooth = smith_geometry_ggx(0.5, 0.5, 0.2);
    let g_mid = smith_geometry_ggx(0.5, 0.5, 0.5);
    let g_rough = smith_geometry_ggx(0.5, 0.5, 0.9);
    assert!(
        g_smooth > g_mid && g_mid > g_rough && g_rough > 0.0 && g_smooth <= 1.0,
        "Smith G must be in (0, 1] and decrease as roughness increases: {g_smooth}, {g_mid}, {g_rough}"
    );
}

#[test]
fn pbr_direct_back_facing_light_and_view_return_zero() {
    let mat = PbrMaterial {
        albedo: [0.8, 0.6, 0.4],
        roughness: 0.4,
        metallic: 0.0,
        reflectance: 0.5,
    };
    let n = [0.0, 0.0, 1.0];
    let v = [0.0, 0.0, 1.0];
    let white = [1.0, 1.0, 1.0];

    assert_eq!(
        evaluate_pbr_direct(n, v, [0.0, 0.0, -1.0], white, &mat),
        [0.0, 0.0, 0.0],
        "light directly behind surface must yield [0, 0, 0]"
    );
    assert_eq!(
        evaluate_pbr_direct(n, v, [1.0, 0.0, 0.0], white, &mat),
        [0.0, 0.0, 0.0],
        "light perpendicular to normal (n.l == 0) must yield [0, 0, 0]"
    );
    assert_eq!(
        evaluate_pbr_direct(n, [0.0, 0.0, -1.0], [0.0, 0.0, 1.0], white, &mat),
        [0.0, 0.0, 0.0],
        "view behind surface must yield [0, 0, 0]"
    );
    assert_eq!(
        evaluate_pbr_direct([0.0, 0.0, 0.0], v, [0.0, 0.0, 1.0], white, &mat),
        [0.0, 0.0, 0.0],
        "zero normal must yield [0, 0, 0]"
    );
}

#[test]
fn pbr_direct_metallic_vs_dielectric_f0_and_diffuse_response() {
    let gold_albedo = [1.0, 0.72, 0.25];
    let metal = PbrMaterial {
        albedo: gold_albedo,
        roughness: 0.35,
        metallic: 1.0,
        reflectance: 0.5,
    };
    let dielectric = PbrMaterial {
        albedo: gold_albedo,
        roughness: 0.35,
        metallic: 0.0,
        reflectance: 0.5,
    };

    // Check F0 directly: metal uses albedo, dielectric uses achromatic 0.04.
    let metal_f0 = metal.f0();
    let diel_f0 = dielectric.f0();
    for i in 0..3 {
        assert!(
            approx_eq(metal_f0[i], gold_albedo[i], 1.0e-6),
            "metallic F0[{i}] must equal albedo[{i}]"
        );
        assert!(
            approx_eq(diel_f0[i], 0.04, 1.0e-6),
            "dielectric F0[{i}] at reflectance=0.5 must equal 0.04"
        );
    }

    // At head-on specular alignment (N = V = L), metallic specular should be strongly tinted
    // by gold_albedo (R > G > B) and far brighter than dielectric specular.
    let n = [0.0, 0.0, 1.0];
    let white = [1.0, 1.0, 1.0];
    let metal_head_on = evaluate_pbr_direct(n, n, n, white, &metal);
    let diel_head_on = evaluate_pbr_direct(n, n, n, white, &dielectric);
    assert!(
        metal_head_on[0] > metal_head_on[1] && metal_head_on[1] > metal_head_on[2],
        "metallic specular reflection must preserve gold tint: {metal_head_on:?}"
    );
    assert!(
        metal_head_on[0] > diel_head_on[0] * 3.0,
        "conductor red reflectance ({}) should greatly exceed dielectric ({}) at specular peak",
        metal_head_on[0],
        diel_head_on[0]
    );

    // For a smooth black-albedo metal vs smooth white-albedo dielectric off-specular,
    // a rough-ish dielectric retains diffuse albedo while metal has zero diffuse term.
    let smooth_metal = PbrMaterial {
        albedo: [1.0, 1.0, 1.0],
        roughness: 0.15,
        metallic: 1.0,
        reflectance: 0.5,
    };
    let smooth_dielectric = PbrMaterial {
        albedo: [1.0, 1.0, 1.0],
        roughness: 0.15,
        metallic: 0.0,
        reflectance: 0.5,
    };
    let v_off = vec3_norm([0.8, 0.0, 0.6]);
    let l_off = vec3_norm([0.8, 0.0, 0.6]); // same side as view -> far from mirror reflection!
    let m_off = evaluate_pbr_direct(n, v_off, l_off, white, &smooth_metal);
    let d_off = evaluate_pbr_direct(n, v_off, l_off, white, &smooth_dielectric);
    assert!(
        d_off[0] > m_off[0] * 5.0,
        "off-specular dielectric diffuse ({}) must exceed zero-diffuse smooth metal ({})",
        d_off[0],
        m_off[0]
    );
}

#[test]
fn pbr_direct_hemisphere_energy_conservation() {
    // Integrate directional-hemispherical reflectance rho(v) = integral_Omega Lo(v, l) d_omega
    // over the upper hemisphere for white unit light [1, 1, 1] and white albedo [1, 1, 1].
    // Energy conservation requires 0 < rho(v) <= 1.0 for every material & view angle.
    let materials = [
        PbrMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.25,
            metallic: 0.0,
            reflectance: 0.5,
        },
        PbrMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.8,
            metallic: 0.0,
            reflectance: 0.5,
        },
        PbrMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.35,
            metallic: 1.0,
            reflectance: 0.5,
        },
        PbrMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.9,
            metallic: 1.0,
            reflectance: 0.5,
        },
    ];

    let n = [0.0, 0.0, 1.0];
    let white = [1.0, 1.0, 1.0];
    let views = [
        [0.0, 0.0, 1.0],
        vec3_norm([0.5, 0.0, 0.866]),
        vec3_norm([0.866, 0.0, 0.5]),
    ];

    let n_theta = 72_u16;
    let n_phi = 96_u16;
    let d_theta = (0.5 * PI) / f32::from(n_theta);
    let d_phi = (2.0 * PI) / f32::from(n_phi);

    for mat in &materials {
        for &v in &views {
            let mut energy = 0.0_f32;
            for it in 0..n_theta {
                let theta = (f32::from(it) + 0.5) * d_theta;
                let sin_t = theta.sin();
                let cos_t = theta.cos();
                for ip in 0..n_phi {
                    let phi = (f32::from(ip) + 0.5) * d_phi;
                    let l = [sin_t * phi.cos(), sin_t * phi.sin(), cos_t];
                    let lo = evaluate_pbr_direct(n, v, l, white, mat);
                    assert!(
                        lo[0].is_finite() && lo[0] >= 0.0,
                        "PBR radiance must be finite and non-negative"
                    );
                    energy += lo[0] * sin_t * d_theta * d_phi;
                }
            }
            assert!(
                energy > 0.05 && energy <= 1.01,
                "hemisphere reflectance must conserve energy (0 < rho <= 1): got {energy} for {mat:?}, v={v:?}"
            );
        }
    }
}
