//! Unit and real-asset integration tests for [`ioq3_renderer::skin_tags`].

use std::path::Path;
use std::sync::Arc;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{AXIS_DEFAULT, angles_to_axis, cross_product, dot_product};
use ioq3_renderer::gl_state::{GlCall, MockGl};
use ioq3_renderer::model::{MD3_IDENT, MD3_VERSION, Md3Model, Skin};
use ioq3_renderer::shader::ShaderRegistry;
use ioq3_renderer::skin_tags::{
    EntityTransform, FlashState, PlayerRigAssets, PlayerRigPose, TAG_FLASH, TAG_HEAD, TAG_TORSO,
    TAG_WEAPON, attach_rotated_to_tag, attach_to_tag, audit_md3_against_skin,
    audit_md3_against_skin_text, flash_model_path_for, lerp_and_attach, submit_player_rig,
};
use ioq3_renderer::{
    MemoryAssets, Q3Renderer, QHandle, RDF_NOWORLDMODEL, RefDef, RefExport, StereoFrame,
};

const EPS: f32 = 1e-4;

/// +90-degree CCW yaw around +Z (`forward = +Y`, `left = -X`, `up = +Z`).
const ROT_YAW_90: [[f32; 3]; 3] = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];

/// -90-degree pitch (looking straight up `+Z`: `forward = +Z`, `left = +Y`, `up = -X`).
const ROT_PITCH_UP_90: [[f32; 3]; 3] = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];

type TagSpec<'a> = (&'a str, [f32; 3], [[f32; 3]; 3]);

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= EPS,
            "{label}: component {i} mismatch: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn assert_axis_approx(actual: [[f32; 3]; 3], expected: [[f32; 3]; 3], label: &str) {
    for row in 0..3 {
        for col in 0..3 {
            assert!(
                (actual[row][col] - expected[row][col]).abs() <= EPS,
                "{label}: axis[{row}][{col}] mismatch: actual={actual:?}, expected={expected:?}"
            );
        }
    }
}

fn assert_orthonormal_right_handed(axis: [[f32; 3]; 3], label: &str) {
    for (idx, row) in axis.iter().enumerate() {
        let len_sq = dot_product(row, row);
        assert!(
            (len_sq - 1.0).abs() <= EPS,
            "{label}: basis row {idx} is not unit length: len_sq={len_sq}, axis={axis:?}"
        );
    }
    let cross = cross_product(&axis[0], &axis[1]);
    assert_vec3_approx(cross, axis[2], label);
}

fn push_c_string(buf: &mut Vec<u8>, text: &str, fixed_len: usize) {
    let mut tmp = vec![0_u8; fixed_len];
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(fixed_len.saturating_sub(1));
    tmp[..copy_len].copy_from_slice(&bytes[..copy_len]);
    buf.extend_from_slice(&tmp);
}

fn push_vec3(buf: &mut Vec<u8>, v: [f32; 3]) {
    for c in v {
        buf.extend_from_slice(&c.to_le_bytes());
    }
}

/// Build a valid synthetic MD3 binary with configurable per-frame tags and named surfaces.
fn build_synthetic_md3(
    model_name: &str,
    frames_tags: &[&[TagSpec<'_>]],
    surface_names: &[(&str, &str)],
) -> Vec<u8> {
    let num_frames = i32::try_from(frames_tags.len()).unwrap_or(1);
    let num_tags = i32::try_from(frames_tags.first().map_or(0, |t| t.len())).unwrap_or(0);
    let num_surfaces = i32::try_from(surface_names.len()).unwrap_or(0);

    let ofs_frames = 108_i32;
    let ofs_tags = ofs_frames + num_frames * 56;
    let ofs_surfaces = ofs_tags + num_frames * num_tags * 112;

    let surf_ofs_shaders = 108_i32;
    let surf_ofs_triangles = surf_ofs_shaders + 68;
    let surf_ofs_st = surf_ofs_triangles + 12;
    let surf_ofs_xyz = surf_ofs_st + 24;
    let surf_ofs_end = surf_ofs_xyz + num_frames * 3 * 8;
    let ofs_end = ofs_surfaces + num_surfaces * surf_ofs_end;

    let mut buf = Vec::new();
    buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
    buf.extend_from_slice(&MD3_VERSION.to_le_bytes());
    push_c_string(&mut buf, model_name, 64);
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&num_frames.to_le_bytes());
    buf.extend_from_slice(&num_tags.to_le_bytes());
    buf.extend_from_slice(&num_surfaces.to_le_bytes());
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&ofs_frames.to_le_bytes());
    buf.extend_from_slice(&ofs_tags.to_le_bytes());
    buf.extend_from_slice(&ofs_surfaces.to_le_bytes());
    buf.extend_from_slice(&ofs_end.to_le_bytes());

    for frame_idx in 0..frames_tags.len() {
        push_vec3(&mut buf, [-16.0, -16.0, -16.0]);
        push_vec3(&mut buf, [16.0, 16.0, 16.0]);
        push_vec3(&mut buf, [0.0, 0.0, 0.0]);
        buf.extend_from_slice(&28.0_f32.to_le_bytes());
        push_c_string(&mut buf, &format!("frame{frame_idx}"), 16);
    }

    for frame_tags in frames_tags {
        for &(tag_name, origin, axis) in *frame_tags {
            push_c_string(&mut buf, tag_name, 64);
            push_vec3(&mut buf, origin);
            for row in axis {
                push_vec3(&mut buf, row);
            }
        }
    }

    for &(surf_name, shader_name) in surface_names {
        buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
        push_c_string(&mut buf, surf_name, 64);
        buf.extend_from_slice(&0_i32.to_le_bytes());
        buf.extend_from_slice(&num_frames.to_le_bytes());
        buf.extend_from_slice(&1_i32.to_le_bytes());
        buf.extend_from_slice(&3_i32.to_le_bytes());
        buf.extend_from_slice(&1_i32.to_le_bytes());
        buf.extend_from_slice(&surf_ofs_triangles.to_le_bytes());
        buf.extend_from_slice(&surf_ofs_shaders.to_le_bytes());
        buf.extend_from_slice(&surf_ofs_st.to_le_bytes());
        buf.extend_from_slice(&surf_ofs_xyz.to_le_bytes());
        buf.extend_from_slice(&surf_ofs_end.to_le_bytes());

        push_c_string(&mut buf, shader_name, 64);
        buf.extend_from_slice(&0_i32.to_le_bytes());

        buf.extend_from_slice(&0_i32.to_le_bytes());
        buf.extend_from_slice(&1_i32.to_le_bytes());
        buf.extend_from_slice(&2_i32.to_le_bytes());

        for st in [[0.0_f32, 0.0], [1.0, 0.0], [0.0, 1.0]] {
            buf.extend_from_slice(&st[0].to_le_bytes());
            buf.extend_from_slice(&st[1].to_le_bytes());
        }

        let verts: [([i16; 3], u16); 3] =
            [([0, -256, -256], 0), ([0, 256, -256], 0), ([0, 0, 256], 0)];
        for _ in 0..frames_tags.len() {
            for (xyz, normal) in verts {
                for c in xyz {
                    buf.extend_from_slice(&c.to_le_bytes());
                }
                buf.extend_from_slice(&normal.to_le_bytes());
            }
        }
    }

    buf
}

fn build_synthetic_rig_renderer() -> Q3Renderer<MockGl> {
    let lower_md3 = build_synthetic_md3(
        "models/players/bot/lower.md3",
        &[
            &[(TAG_TORSO, [0.0, 0.0, 20.0], AXIS_DEFAULT)],
            &[(TAG_TORSO, [0.0, 0.0, 28.0], AXIS_DEFAULT)],
        ],
        &[("l_legs", "models/players/bot/legs")],
    );
    let upper_md3 = build_synthetic_md3(
        "models/players/bot/upper.md3",
        &[
            &[
                (TAG_HEAD, [0.0, 0.0, 16.0], AXIS_DEFAULT),
                (TAG_WEAPON, [8.0, -4.0, 4.0], AXIS_DEFAULT),
            ],
            &[
                (TAG_HEAD, [0.0, 0.0, 20.0], AXIS_DEFAULT),
                (TAG_WEAPON, [12.0, -4.0, 4.0], AXIS_DEFAULT),
            ],
        ],
        &[("u_torso", "models/players/bot/torso")],
    );
    let head_md3 = build_synthetic_md3(
        "models/players/bot/head.md3",
        &[&[(TAG_HEAD, [0.0, 0.0, 0.0], AXIS_DEFAULT)]],
        &[("h_head", "models/players/bot/head")],
    );
    let weapon_md3 = build_synthetic_md3(
        "models/weapons2/testgun/testgun.md3",
        &[&[(TAG_FLASH, [24.0, 0.0, 2.0], AXIS_DEFAULT)]],
        &[("w_gun", "models/weapons2/testgun/gun")],
    );
    let flash_md3 = build_synthetic_md3(
        "models/weapons2/testgun/testgun_flash.md3",
        &[&[]],
        &[("f_flash", "models/weapons2/testgun/flash")],
    );

    let mut mem = MemoryAssets::new();
    mem.insert("models/players/bot/lower.md3", lower_md3);
    mem.insert("models/players/bot/upper.md3", upper_md3);
    mem.insert("models/players/bot/head.md3", head_md3);
    mem.insert(
        "models/players/bot/lower_default.skin",
        b"l_legs,bot/solid\ntag_torso,\n".to_vec(),
    );
    mem.insert(
        "models/players/bot/upper_default.skin",
        b"u_torso,bot/solid\ntag_head,\ntag_weapon,\n".to_vec(),
    );
    mem.insert(
        "models/players/bot/head_default.skin",
        b"h_head,bot/solid\ntag_head,\n".to_vec(),
    );
    mem.insert("models/weapons2/testgun/testgun.md3", weapon_md3);
    mem.insert("models/weapons2/testgun/testgun_flash.md3", flash_md3);

    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/bot.shader",
        r"
        bot/solid
        {
            {
                map *white
            }
        }
        models/weapons2/testgun/gun
        {
            {
                map *white
            }
        }
        models/weapons2/testgun/flash
        {
            {
                map *white
                blendFunc add
            }
        }
        ",
    );

    Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(mem), 640, 480)
}

fn pak0_basedir() -> Option<&'static Path> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    basedir.join("pak0.pk3").is_file().then_some(basedir)
}

fn audit_real_character_skins(
    renderer: &mut Q3Renderer<MockGl>,
    paks: &PakSet,
    character: &str,
    skin_name: &str,
) {
    for part in ["lower", "upper", "head"] {
        let md3_path = format!("models/players/{character}/{part}.md3");
        let skin_path = format!("models/players/{character}/{part}_{skin_name}.skin");

        let Ok(Some(md3_bytes)) = paks.read_file(&md3_path) else {
            panic!("missing {md3_path} in pak0.pk3");
        };
        let Ok(md3) = Md3Model::parse(&md3_bytes) else {
            panic!("failed to parse {md3_path}");
        };
        let Ok(Some(skin_bytes)) = paks.read_file(&skin_path) else {
            panic!("missing {skin_path} in pak0.pk3");
        };
        let skin_text = String::from_utf8_lossy(&skin_bytes);
        let skin = Skin::parse(&skin_text);
        let report = audit_md3_against_skin(&md3, &skin);

        assert!(
            report.surface_count > 0,
            "{md3_path} should contain at least one surface"
        );
        assert!(
            report.is_complete(),
            "{character}/{part} ({skin_name}) skin audit incomplete: {report:?}"
        );
        assert_eq!(
            report.mapped_surfaces, report.surface_count,
            "{character}/{part}: every surface must resolve in {skin_path}"
        );
        for shader_name in &report.shader_names {
            assert!(
                !shader_name.is_empty(),
                "{character}/{part}: empty shader name in {skin_path}"
            );
            assert!(
                renderer.register_shader(shader_name).is_valid(),
                "{character}/{part}: shader {shader_name} should register"
            );
        }
    }
}

fn assert_character_tags_resolve(
    renderer: &Q3Renderer<MockGl>,
    character: &str,
    assets: &PlayerRigAssets,
) {
    assert!(
        renderer
            .lerp_tag(assets.legs_model, 0, 5, 0.5, TAG_TORSO)
            .is_some(),
        "{character}: lower.md3 must resolve {TAG_TORSO}"
    );
    assert!(
        renderer
            .lerp_tag(assets.torso_model, 0, 5, 0.5, TAG_HEAD)
            .is_some(),
        "{character}: upper.md3 must resolve {TAG_HEAD}"
    );
    assert!(
        renderer
            .lerp_tag(assets.torso_model, 0, 5, 0.5, TAG_WEAPON)
            .is_some(),
        "{character}: upper.md3 must resolve {TAG_WEAPON}"
    );
    assert!(
        renderer
            .lerp_tag(assets.weapon_model, 0, 0, 1.0, TAG_FLASH)
            .is_some(),
        "{character}: weapon model must resolve {TAG_FLASH}"
    );
}

fn render_and_verify_real_character_rig(
    renderer: &mut Q3Renderer<MockGl>,
    character: &str,
    assets: &PlayerRigAssets,
    refdef: &RefDef,
) {
    assert_character_tags_resolve(renderer, character, assets);

    // Upright frames 0..1 (frames ~10..29 are BOTH_DEATH1 falling to the ground).
    let pose_off = PlayerRigPose {
        origin: [140.0, 0.0, 0.0],
        legs_axis: angles_to_axis(&[0.0, 180.0, 0.0]),
        torso_local_axis: angles_to_axis(&[0.0, 20.0, 0.0]),
        head_local_axis: angles_to_axis(&[-10.0, -15.0, 0.0]),
        legs_frame: 1,
        legs_old_frame: 0,
        legs_backlerp: 0.4,
        torso_frame: 1,
        torso_old_frame: 0,
        torso_backlerp: 0.3,
        muzzle_flash: FlashState::Off,
    };

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    let submitted_off = submit_player_rig(renderer, assets, &pose_off);
    assert!(
        submitted_off.torso.origin[2] > submitted_off.legs.origin[2],
        "{character}: torso should attach above legs origin (torso={:?}, legs={:?})",
        submitted_off.torso.origin,
        submitted_off.legs.origin
    );
    assert!(
        submitted_off.head.origin[2] > submitted_off.torso.origin[2],
        "{character}: head should attach above torso origin (head={:?}, torso={:?})",
        submitted_off.head.origin,
        submitted_off.torso.origin
    );
    assert!(
        submitted_off.weapon.is_some(),
        "{character}: weapon transform should resolve"
    );
    assert!(
        submitted_off.flash.is_none(),
        "{character}: flash should be None for FlashState::Off"
    );
    for (part_name, axis) in [
        ("torso", submitted_off.torso.axis),
        ("head", submitted_off.head.axis),
    ] {
        for (row_idx, row) in axis.iter().enumerate() {
            let len = dot_product(row, row).sqrt();
            assert!(
                (len - 1.0).abs() <= 2e-2,
                "{character} {part_name} axis[{row_idx}] should be near-unit length, got {len}"
            );
        }
    }

    renderer.render_scene(refdef);
    let _ = renderer.end_frame();
    let stats_off = renderer.last_frame_stats();
    assert!(
        stats_off.draw_surfs_rendered >= 4 && stats_off.triangles_drawn > 100,
        "{character}: expected >= 4 draw surfs and > 100 tris with FlashState::Off, got {stats_off:?}"
    );

    let pose_lit = PlayerRigPose {
        muzzle_flash: FlashState::Lit,
        ..pose_off
    };
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    let submitted_lit = submit_player_rig(renderer, assets, &pose_lit);
    assert!(
        submitted_lit.weapon.is_some() && submitted_lit.flash.is_some(),
        "{character}: both weapon and flash transforms should resolve when Lit"
    );
    renderer.render_scene(refdef);
    let _ = renderer.end_frame();
    let stats_lit = renderer.last_frame_stats();
    assert!(
        stats_lit.draw_surfs_rendered > stats_off.draw_surfs_rendered,
        "{character}: FlashState::Lit should draw more surfaces ({}) than Off ({})",
        stats_lit.draw_surfs_rendered,
        stats_off.draw_surfs_rendered
    );
    assert!(
        stats_lit.triangles_drawn > stats_off.triangles_drawn,
        "{character}: FlashState::Lit should draw more triangles ({}) than Off ({})",
        stats_lit.triangles_drawn,
        stats_off.triangles_drawn
    );
    let draw_calls = renderer
        .gl_state()
        .gl()
        .calls()
        .iter()
        .filter(|call| matches!(call, GlCall::DrawArraysStage { .. }))
        .count();
    assert!(
        draw_calls >= stats_lit.stages_drawn && draw_calls > 0,
        "{character}: expected non-zero MockGl DrawArraysStage calls, got {draw_calls}"
    );
}

#[test]
fn attach_to_tag_identity_and_translation() {
    let identity_parent = EntityTransform::default();
    let identity_tag = ioq3_renderer::Orientation::default();
    let attached = attach_to_tag(&identity_parent, &identity_tag);
    assert_eq!(
        attached,
        EntityTransform::IDENTITY,
        "identity parent + identity tag must yield identity transform"
    );

    let translated_parent = EntityTransform::from_origin([12.0, -4.0, 8.0]);
    let offset_tag = ioq3_renderer::Orientation {
        origin: [3.0, 7.0, 24.0],
        axis: AXIS_DEFAULT,
    };
    let child = attach_to_tag(&translated_parent, &offset_tag);
    assert_vec3_approx(child.origin, [15.0, 3.0, 32.0], "translated child origin");
    assert_axis_approx(child.axis, AXIS_DEFAULT, "translated child axis");

    let roundtrip = EntityTransform::from(ioq3_renderer::Orientation::from(child));
    assert_eq!(
        roundtrip, child,
        "EntityTransform <-> Orientation roundtrip must be lossless"
    );
}

#[test]
fn attach_to_tag_yaw_90_rotation() {
    let parent = EntityTransform::from_angles([10.0, 20.0, 30.0], [0.0, 90.0, 0.0]);
    assert_axis_approx(parent.axis, ROT_YAW_90, "parent +90 yaw axis");

    let tag_unrotated = ioq3_renderer::Orientation {
        origin: [4.0, 2.0, 5.0],
        axis: AXIS_DEFAULT,
    };
    let child_same_facing = attach_to_tag(&parent, &tag_unrotated);
    assert_vec3_approx(
        child_same_facing.origin,
        [8.0, 24.0, 35.0],
        "rotated parent tag origin projection",
    );
    assert_axis_approx(
        child_same_facing.axis,
        ROT_YAW_90,
        "unrotated tag preserves parent +90 yaw",
    );

    let tag_yaw_90 = ioq3_renderer::Orientation {
        origin: [4.0, 2.0, 5.0],
        axis: ROT_YAW_90,
    };
    let child_180 = attach_to_tag(&parent, &tag_yaw_90);
    assert_vec3_approx(
        child_180.origin,
        [8.0, 24.0, 35.0],
        "rotated tag origin depends only on parent axis",
    );
    assert_axis_approx(
        child_180.axis,
        [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        "+90 yaw parent + +90 yaw tag must compose to 180 yaw",
    );
    assert_orthonormal_right_handed(child_180.axis, "child_180 basis");
}

#[test]
fn attach_rotated_to_tag_non_commuting_order_matches_c() {
    let parent_identity = EntityTransform::from_origin([5.0, -3.0, 2.0]);
    let tag_yaw = ioq3_renderer::Orientation {
        origin: [1.0, 2.0, 3.0],
        axis: ROT_YAW_90,
    };

    let via_rotated = attach_rotated_to_tag(&parent_identity, AXIS_DEFAULT, &tag_yaw);
    let via_direct = attach_to_tag(&parent_identity, &tag_yaw);
    assert_eq!(
        via_rotated, via_direct,
        "identity child_local_axis must equal attach_to_tag"
    );

    // Non-commuting: child_local = pitch up 90, tag = yaw 90, parent = identity.
    // Expected = child_local * tag = [[0,0,1], [-1,0,0], [0,-1,0]].
    let pitched_on_yaw_tag = attach_rotated_to_tag(&parent_identity, ROT_PITCH_UP_90, &tag_yaw);
    assert_vec3_approx(
        pitched_on_yaw_tag.origin,
        [6.0, -1.0, 5.0],
        "rotated tag origin",
    );
    assert_axis_approx(
        pitched_on_yaw_tag.axis,
        [[0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        "child_local_axis * tag.axis order mismatch",
    );
    assert_orthonormal_right_handed(pitched_on_yaw_tag.axis, "pitched_on_yaw_tag");

    // All three non-identity: (yaw90 * pitch_up90) * yaw90 = [[-1,0,0], [0,0,-1], [0,-1,0]].
    let parent_yaw = EntityTransform::new([0.0, 0.0, 0.0], ROT_YAW_90);
    let tag_pitch = ioq3_renderer::Orientation {
        origin: [0.0, 0.0, 10.0],
        axis: ROT_PITCH_UP_90,
    };
    let triple = attach_rotated_to_tag(&parent_yaw, ROT_YAW_90, &tag_pitch);
    assert_vec3_approx(triple.origin, [0.0, 0.0, 10.0], "triple chain origin");
    assert_axis_approx(
        triple.axis,
        [[-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, -1.0, 0.0]],
        "(child_local * tag) * parent 3-matrix composition",
    );
    assert_orthonormal_right_handed(triple.axis, "triple basis");
}

#[test]
fn composed_three_level_chain_legs_torso_head_and_weapon() {
    let legs = EntityTransform::new([100.0, 200.0, 10.0], ROT_YAW_90);

    let tag_torso = ioq3_renderer::Orientation {
        origin: [2.0, 0.0, 24.0],
        axis: AXIS_DEFAULT,
    };
    let torso = attach_rotated_to_tag(&legs, ROT_YAW_90, &tag_torso);
    assert_vec3_approx(torso.origin, [100.0, 202.0, 34.0], "torso world origin");
    assert_axis_approx(
        torso.axis,
        [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        "torso world axis (180 yaw)",
    );

    let tag_head = ioq3_renderer::Orientation {
        origin: [3.0, -1.0, 18.0],
        axis: AXIS_DEFAULT,
    };
    let head = attach_rotated_to_tag(&torso, ROT_PITCH_UP_90, &tag_head);
    assert_vec3_approx(head.origin, [97.0, 203.0, 52.0], "head world origin");
    assert_axis_approx(
        head.axis,
        [[0.0, 0.0, 1.0], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]],
        "head world axis (180 yaw then look up 90)",
    );
    assert_orthonormal_right_handed(head.axis, "head world basis");

    let tag_weapon = ioq3_renderer::Orientation {
        origin: [8.0, -4.0, 6.0],
        axis: AXIS_DEFAULT,
    };
    let weapon = attach_to_tag(&torso, &tag_weapon);
    assert_vec3_approx(weapon.origin, [92.0, 206.0, 40.0], "weapon world origin");
    assert_axis_approx(weapon.axis, torso.axis, "weapon inherits torso axis");

    let tag_flash = ioq3_renderer::Orientation {
        origin: [20.0, 0.0, 2.0],
        axis: AXIS_DEFAULT,
    };
    let flash = attach_to_tag(&weapon, &tag_flash);
    assert_vec3_approx(flash.origin, [72.0, 206.0, 42.0], "flash world origin");
    assert_axis_approx(flash.axis, torso.axis, "flash inherits weapon axis");
}

#[test]
fn lerp_and_attach_interpolates_frames_and_rejects_missing_tag() {
    let md3_bytes = build_synthetic_md3(
        "models/test/legs.md3",
        &[
            &[(TAG_TORSO, [0.0, 0.0, 20.0], AXIS_DEFAULT)],
            &[(TAG_TORSO, [10.0, 0.0, 30.0], ROT_YAW_90)],
        ],
        &[("l_legs", "models/test/legs")],
    );

    let mut assets = MemoryAssets::new();
    assets.insert("models/test/legs.md3", md3_bytes);
    let mut renderer = Q3Renderer::with_assets(
        MockGl::new(),
        ShaderRegistry::new(),
        Box::new(assets),
        640,
        480,
    );
    let handle = renderer.register_model("models/test/legs.md3");
    assert!(handle.is_valid(), "synthetic legs.md3 should register");

    let parent = EntityTransform::new([100.0, 0.0, 0.0], ROT_YAW_90);

    let Some(at_start) = lerp_and_attach(&renderer, handle, &parent, TAG_TORSO, 0, 1, 0.0) else {
        panic!("expected tag_torso at frac=0.0");
    };
    assert_vec3_approx(at_start.origin, [100.0, 0.0, 20.0], "frac=0.0 origin");
    assert_axis_approx(at_start.axis, ROT_YAW_90, "frac=0.0 axis");

    let Some(at_mid) = lerp_and_attach(&renderer, handle, &parent, TAG_TORSO, 0, 1, 0.5) else {
        panic!("expected tag_torso at frac=0.5");
    };
    assert_vec3_approx(at_mid.origin, [100.0, 5.0, 25.0], "frac=0.5 origin");
    assert_orthonormal_right_handed(at_mid.axis, "frac=0.5 normalized axis");

    let Some(at_end) = lerp_and_attach(&renderer, handle, &parent, TAG_TORSO, 0, 1, 1.0) else {
        panic!("expected tag_torso at frac=1.0");
    };
    assert_vec3_approx(at_end.origin, [100.0, 10.0, 30.0], "frac=1.0 origin");
    assert_axis_approx(
        at_end.axis,
        [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        "frac=1.0 axis",
    );

    assert!(
        lerp_and_attach(&renderer, handle, &parent, "tag_nonexistent", 0, 1, 0.5).is_none(),
        "unknown tag should return None"
    );
    assert!(
        lerp_and_attach(&renderer, QHandle::INVALID, &parent, TAG_TORSO, 0, 1, 0.5).is_none(),
        "invalid model handle should return None"
    );
}

#[test]
fn flash_model_path_derivation() {
    let cases = [
        (
            "models/weapons2/rocketl/rocketl.md3",
            "models/weapons2/rocketl/rocketl_flash.md3",
        ),
        (
            "models/weapons2/machinegun/machinegun.MD3",
            "models/weapons2/machinegun/machinegun_flash.md3",
        ),
        (
            "models/v1.2/railgun/railgun",
            "models/v1.2/railgun/railgun_flash.md3",
        ),
        ("rocketl", "rocketl_flash.md3"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            flash_model_path_for(input),
            expected,
            "flash path derivation mismatch for {input:?}"
        );
    }
}

#[test]
fn synthetic_rig_unarmed_defaults_skin_and_skips_weapon_and_flash() {
    let mut renderer = build_synthetic_rig_renderer();

    let unarmed = PlayerRigAssets::register(&mut renderer, "bot", "", None);
    assert!(
        unarmed.is_body_complete(),
        "empty skin name should default to 'default' and load full body"
    );
    assert!(!unarmed.has_weapon(), "unarmed rig should have no weapon");
    assert!(!unarmed.has_flash(), "unarmed rig should have no flash");

    let pose_unarmed = PlayerRigPose {
        origin: [128.0, 0.0, 0.0],
        muzzle_flash: FlashState::Lit,
        ..PlayerRigPose::default()
    };
    renderer.clear_scene();
    let unarmed_submitted = submit_player_rig(&mut renderer, &unarmed, &pose_unarmed);
    assert!(
        unarmed_submitted.weapon.is_none() && unarmed_submitted.flash.is_none(),
        "unarmed rig must not attach weapon or flash"
    );
}

#[test]
fn synthetic_rig_submission_backlerp_and_flash() {
    let mut renderer = build_synthetic_rig_renderer();

    // Armed rig: old_frame=0 -> frame=1, backlerp=0.25 => frac=0.75.
    let armed = PlayerRigAssets::register(
        &mut renderer,
        "bot",
        "default",
        Some("models/weapons2/testgun/testgun.md3"),
    );
    assert!(
        armed.is_body_complete() && armed.has_weapon() && armed.has_flash(),
        "armed synthetic rig should register body, weapon, and flash"
    );

    let pose_off = PlayerRigPose {
        origin: [128.0, 0.0, 0.0],
        legs_frame: 1,
        legs_old_frame: 0,
        legs_backlerp: 0.25,
        torso_frame: 1,
        torso_old_frame: 0,
        torso_backlerp: 0.25,
        muzzle_flash: FlashState::Off,
        ..PlayerRigPose::default()
    };
    let refdef = RefDef {
        width: 640,
        height: 480,
        vieworg: [0.0, 0.0, 24.0],
        viewaxis: AXIS_DEFAULT,
        time: 1000,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    let submitted_off = submit_player_rig(&mut renderer, &armed, &pose_off);
    assert_vec3_approx(
        submitted_off.torso.origin,
        [128.0, 0.0, 26.0],
        "backlerp=0.25 torso origin (75% toward frame 1)",
    );
    assert_vec3_approx(
        submitted_off.head.origin,
        [128.0, 0.0, 45.0],
        "backlerp=0.25 head origin",
    );
    let Some(weapon_tr) = submitted_off.weapon else {
        panic!("armed rig should resolve tag_weapon");
    };
    assert_vec3_approx(
        weapon_tr.origin,
        [139.0, -4.0, 30.0],
        "backlerp=0.25 weapon origin",
    );
    assert!(
        submitted_off.flash.is_none(),
        "FlashState::Off should not submit flash"
    );
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();
    assert_eq!(
        renderer.last_frame_stats().draw_surfs_rendered,
        4,
        "4 surfaces expected with FlashState::Off"
    );

    let pose_lit = PlayerRigPose {
        muzzle_flash: FlashState::Lit,
        ..pose_off
    };
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    let submitted_lit = submit_player_rig(&mut renderer, &armed, &pose_lit);
    let Some(flash_tr) = submitted_lit.flash else {
        panic!("FlashState::Lit should resolve tag_flash");
    };
    assert_vec3_approx(
        flash_tr.origin,
        [163.0, -4.0, 32.0],
        "FlashState::Lit flash world origin",
    );
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();
    let stats_lit = renderer.last_frame_stats();
    assert_eq!(
        stats_lit.draw_surfs_rendered, 5,
        "5 surfaces expected with FlashState::Lit"
    );
    assert_eq!(
        stats_lit.triangles_drawn, 5,
        "5 triangles expected with FlashState::Lit"
    );
}

#[test]
fn audit_md3_against_skin_complete_partial_and_empty_entries() {
    let bytes = build_synthetic_md3(
        "models/players/sarge/upper_1.md3",
        &[&[]],
        &[
            ("U_Torso_1", "fallback_torso"),
            ("U_RShoulder_1", "fallback_shoulder"),
            ("U_Extra", "fallback_extra"),
        ],
    );
    let Ok(md3) = Md3Model::parse(&bytes) else {
        panic!("synthetic multi-surface MD3 should parse");
    };

    let complete_skin = Skin::parse(
        "tag_head,\n\
         u_torso,models/players/sarge/band.tga\n\
         U_RSHOULDER,models/players/sarge/band.tga\n\
         u_extra,models/players/sarge/extra.tga\n\
         tag_weapon,\n",
    );
    let complete = audit_md3_against_skin(&md3, &complete_skin);
    assert_eq!(complete.surface_count, 3, "expected 3 surfaces");
    assert_eq!(complete.mapped_surfaces, 3, "all 3 surfaces should map");
    assert!(
        complete.missing_surfaces.is_empty(),
        "complete skin should have no missing surfaces"
    );
    assert!(complete.is_complete(), "complete audit should report true");
    assert_eq!(
        complete.shader_names,
        vec![
            "models/players/sarge/band.tga",
            "models/players/sarge/band.tga",
            "models/players/sarge/extra.tga",
        ],
        "shader_names should follow MD3 surface order"
    );

    let partial = audit_md3_against_skin_text(
        &md3,
        "tag_torso,\n\
         u_torso,models/players/sarge/band.tga\n\
         u_rshoulder,\n",
    );
    assert_eq!(partial.surface_count, 3, "expected 3 surfaces");
    assert_eq!(partial.mapped_surfaces, 1, "only u_torso should be mapped");
    assert!(!partial.is_complete(), "partial audit must not be complete");
    assert_eq!(
        partial.missing_surfaces,
        vec!["u_rshoulder", "u_extra"],
        "empty shader and absent surface must both appear in missing_surfaces"
    );
    assert_eq!(
        partial.shader_names,
        vec!["models/players/sarge/band.tga"],
        "only non-empty resolved shaders belong in shader_names"
    );
}

#[test]
fn real_q3a_character_rigs_tags_skins_and_render() {
    let Some(basedir) = pak0_basedir() else {
        return;
    };

    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open Q3A pak set at {DEFAULT_BASEDIR}");
    };
    let paks = Arc::new(paks);
    let Ok(mut renderer) = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 800, 600)
    else {
        panic!("failed to initialize Q3Renderer from pak0.pk3");
    };

    let refdef = RefDef {
        x: 0,
        y: 0,
        width: 800,
        height: 600,
        fov_x: 90.0,
        fov_y: 73.74,
        vieworg: [0.0, 0.0, 24.0],
        viewaxis: AXIS_DEFAULT,
        time: 2000,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    let weapon_path = "models/weapons2/rocketl/rocketl.md3";
    for character in ["sarge", "visor", "anarki", "major", "crash"] {
        let assets =
            PlayerRigAssets::register(&mut renderer, character, "default", Some(weapon_path));
        assert!(
            assets.is_body_complete() && assets.has_weapon() && assets.has_flash(),
            "{character}: body models, default skins, rocketl, and rocketl_flash must all register"
        );
        audit_real_character_skins(&mut renderer, &paks, character, "default");
        render_and_verify_real_character_rig(&mut renderer, character, &assets, &refdef);
    }
}

#[test]
fn real_q3a_team_skins_and_weapon_flash_variants() {
    let Some(basedir) = pak0_basedir() else {
        return;
    };

    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open Q3A pak set at {DEFAULT_BASEDIR}");
    };
    let paks = Arc::new(paks);
    let Ok(mut renderer) = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
    else {
        panic!("failed to initialize Q3Renderer from pak0.pk3");
    };

    for character in ["sarge", "visor", "anarki", "major", "crash"] {
        for team_skin in ["red", "blue"] {
            audit_real_character_skins(&mut renderer, &paks, character, team_skin);
        }
    }

    let weapons = [
        "models/weapons2/rocketl/rocketl.md3",
        "models/weapons2/machinegun/machinegun.md3",
        "models/weapons2/railgun/railgun.md3",
        "models/weapons2/plasma/plasma.md3",
        "models/weapons2/shotgun/shotgun.md3",
    ];
    let refdef = RefDef {
        width: 640,
        height: 480,
        vieworg: [0.0, 0.0, 24.0],
        viewaxis: AXIS_DEFAULT,
        time: 3000,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    for weapon_path in weapons {
        let assets = PlayerRigAssets::register(&mut renderer, "sarge", "red", Some(weapon_path));
        assert!(
            assets.is_body_complete() && assets.has_weapon() && assets.has_flash(),
            "{weapon_path}: expected complete sarge/red rig with weapon + flash"
        );

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        let pose = PlayerRigPose {
            origin: [150.0, 0.0, 0.0],
            legs_axis: angles_to_axis(&[0.0, 180.0, 0.0]),
            muzzle_flash: FlashState::Lit,
            ..PlayerRigPose::default()
        };
        let submitted = submit_player_rig(&mut renderer, &assets, &pose);
        assert!(
            submitted.weapon.is_some() && submitted.flash.is_some(),
            "{weapon_path}: expected both weapon and flash transforms to resolve"
        );
        renderer.render_scene(&refdef);
        let _ = renderer.end_frame();
        let stats = renderer.last_frame_stats();
        assert!(
            stats.draw_surfs_rendered >= 5 && stats.triangles_drawn > 100,
            "{weapon_path}: expected >= 5 draw surfs and > 100 tris, got {stats:?}"
        );
    }
}
