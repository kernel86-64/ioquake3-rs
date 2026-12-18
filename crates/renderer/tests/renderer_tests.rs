//! Headless integration tests for [`Q3Renderer`] implementing [`RefExport`] via [`MockGl`].

use std::path::Path;
use std::sync::Arc;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::angle_vectors;
use ioq3_renderer::gl_state::{GlCall, MipmapFilter, MockGl, TextureWrapMode};
use ioq3_renderer::image_proc::RgbaImageData;
use ioq3_renderer::{
    MemoryAssets, PolyVert, Q3Renderer, QHandle, RDF_NOWORLDMODEL, RF_DEPTHHACK, RefDef, RefEntity,
    RefEntityType, RefExport, StereoFrame,
};

fn q3_view_axis(pitch: f32, yaw: f32) -> [[f32; 3]; 3] {
    let (forward, right, up) = angle_vectors(&[pitch, yaw, 0.0]);
    [forward, [-right[0], -right[1], -right[2]], up]
}

#[test]
fn headless_registration_2d_and_interleaved_3d_order() {
    let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
    let cfg = renderer.begin_registration();
    assert_eq!(cfg.vid_width, 640);
    assert_eq!(cfg.vid_height, 480);
    assert!(renderer.white_tex_id() > 0);
    assert!(renderer.default_tex_id() > 0);
    assert!(renderer.dlight_tex_id() > 0);
    assert!(renderer.fog_tex_id() > 0);

    let custom_img = RgbaImageData::new(2, 2, vec![255; 16]).expect("2x2 rgba");
    let custom_tex = renderer.register_rgba_texture(
        "ui/custom_panel",
        &custom_img,
        MipmapFilter::NoMipmap,
        TextureWrapMode::ClampToEdge,
    );
    assert!(custom_tex > 0);

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);

    renderer.set_color(Some([1.0, 0.5, 0.25, 1.0]));
    renderer.draw_stretch_pic(0.0, 0.0, 640.0, 480.0, 0.0, 0.0, 1.0, 1.0, QHandle::INVALID);

    let refdef = RefDef {
        x: 0,
        y: 0,
        width: 640,
        height: 480,
        fov_x: 90.0,
        fov_y: 73.74,
        vieworg: [0.0, 0.0, 0.0],
        viewaxis: q3_view_axis(0.0, 0.0),
        time: 1000,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };
    renderer.clear_scene();
    renderer.add_poly_to_scene(
        QHandle::new(1),
        &[
            PolyVert {
                xyz: [64.0, -16.0, -16.0],
                st: [0.0, 0.0],
                modulate: [255; 4],
            },
            PolyVert {
                xyz: [64.0, 16.0, -16.0],
                st: [1.0, 0.0],
                modulate: [255; 4],
            },
            PolyVert {
                xyz: [64.0, 0.0, 16.0],
                st: [0.5, 1.0],
                modulate: [255; 4],
            },
        ],
    );
    renderer.render_scene(&refdef);

    renderer.set_color(None);
    renderer.draw_stretch_pic(10.0, 10.0, 32.0, 32.0, 0.0, 0.0, 1.0, 1.0, QHandle::INVALID);
    let (frame_count, time_ms) = renderer.end_frame();

    assert_eq!(frame_count, 1);
    assert_eq!(time_ms, 1000);
    assert_eq!(renderer.last_frame_stats().cmds_2d_drawn, 2);

    let calls = renderer.gl_state().gl().calls();
    let ortho_positions: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| matches!(c, GlCall::Ortho { .. }).then_some(idx))
        .collect();
    let proj_loads: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| matches!(c, GlCall::LoadMatrixF(_)).then_some(idx))
        .collect();
    assert!(
        ortho_positions.len() >= 2,
        "expected 2D ortho before and after interleaved 3D render_scene"
    );
    assert!(
        proj_loads
            .iter()
            .any(|&p| p > ortho_positions[0] && p < ortho_positions[1]),
        "expected 3D matrix load interleaved between first and second 2D passes"
    );
}

#[test]
fn fx_entities_and_skin_registration_render_cleanly() {
    let mut assets = MemoryAssets::new();
    assets.insert(
        "models/players/sarge/upper_default.skin",
        b"u_torso,models/players/sarge/sarge\ntag_head,\n".to_vec(),
    );

    let mut shaders = ioq3_renderer::shader::ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/fx.shader",
        r"
        fx/beam
        {
            {
                map *white
                blendFunc add
                rgbGen vertex
            }
        }
        ",
    );

    let mut renderer = Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(assets), 800, 600);
    let skin = renderer.register_skin("models/players/sarge/upper_default.skin");
    assert!(skin.is_valid());
    let skin_cached = renderer.register_skin(r"MODELS\PLAYERS\SARGE\UPPER_DEFAULT.SKIN");
    assert_eq!(skin, skin_cached);

    let fx_shader = renderer.register_shader("fx/beam");
    assert!(fx_shader.is_valid());

    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    for re_type in [
        RefEntityType::Sprite,
        RefEntityType::Beam,
        RefEntityType::RailCore,
        RefEntityType::RailRings,
        RefEntityType::Lightning,
    ] {
        renderer.add_ref_entity_to_scene(&RefEntity {
            re_type,
            origin: [128.0, 0.0, 0.0],
            oldorigin: [256.0, 16.0, 8.0],
            radius: 16.0,
            custom_shader: fx_shader,
            shader_rgba: [255, 200, 100, 255],
            ..RefEntity::default()
        });
    }
    renderer.add_light_to_scene([140.0, 0.0, 0.0], 200.0, [1.0, 0.5, 0.2]);
    renderer.add_additive_light_to_scene([180.0, 0.0, 0.0], 150.0, [0.2, 0.5, 1.0]);

    let refdef = RefDef {
        width: 800,
        height: 600,
        viewaxis: q3_view_axis(0.0, 0.0),
        time: 2500,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();

    let stats = renderer.last_frame_stats();
    assert_eq!(stats.draw_surfs_rendered, 5);
    assert!(stats.stages_drawn >= 5);
    assert!(stats.triangles_drawn >= 10);
}

fn first_spawn_origin(entity_string: &str) -> ([f32; 3], f32) {
    let mut best_origin = [0.0_f32; 3];
    let mut best_yaw = 0.0_f32;
    for block in entity_string.split('{').skip(1) {
        let Some(body) = block.split('}').next() else {
            continue;
        };
        let mut is_spawn = false;
        let mut origin = None;
        let mut yaw = 0.0_f32;
        for line in body.lines() {
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() < 4 {
                continue;
            }
            match parts[1] {
                "classname" if parts[3].starts_with("info_player_") => is_spawn = true,
                "origin" => {
                    let nums: Vec<f32> = parts[3]
                        .split_whitespace()
                        .filter_map(|s| s.parse::<f32>().ok())
                        .collect();
                    if nums.len() == 3 {
                        origin = Some([nums[0], nums[1], nums[2] + 26.0]);
                    }
                }
                "angle" => {
                    if let Ok(a) = parts[3].parse::<f32>() {
                        yaw = a;
                    }
                }
                _ => {}
            }
        }
        if is_spawn && let Some(org) = origin {
            best_origin = org;
            best_yaw = yaw;
            break;
        }
    }
    (best_origin, best_yaw)
}

fn render_real_map_and_assert(
    renderer: &mut Q3Renderer<MockGl>,
    map_name: &str,
    armor: QHandle,
    rocketl: QHandle,
    bigchars: QHandle,
) {
    renderer.load_world(map_name);
    let (model_count, spawn_org, yaw) = {
        let world = renderer
            .world()
            .unwrap_or_else(|| panic!("{map_name} world should load"));
        assert!(!world.surfaces().is_empty(), "{map_name} surfaces");
        let (org, angle) = first_spawn_origin(world.entity_string());
        (world.models().len(), org, angle)
    };
    assert!(renderer.in_pvs(spawn_org, spawn_org), "{map_name} self-PVS");
    assert!(
        renderer.light_for_point(spawn_org).is_some(),
        "{map_name} lightgrid"
    );

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();

    if model_count > 1 {
        let bmodel = renderer.register_model("*1");
        assert!(bmodel.is_valid(), "{map_name} *1 bmodel valid");
        assert!(
            renderer.model_bounds(bmodel).is_some(),
            "{map_name} *1 bounds"
        );
        renderer.add_ref_entity_to_scene(&RefEntity {
            re_type: RefEntityType::Model,
            h_model: bmodel,
            ..RefEntity::default()
        });
    }

    let axis = q3_view_axis(0.0, yaw);
    let item_org = [
        spawn_org[0] + axis[0][0] * 120.0,
        spawn_org[1] + axis[0][1] * 120.0,
        spawn_org[2] + axis[0][2] * 120.0,
    ];
    renderer.add_ref_entity_to_scene(&RefEntity {
        re_type: RefEntityType::Model,
        h_model: armor,
        origin: item_org,
        ..RefEntity::default()
    });
    renderer.add_ref_entity_to_scene(&RefEntity {
        re_type: RefEntityType::Model,
        h_model: rocketl,
        renderfx: RF_DEPTHHACK,
        origin: [
            spawn_org[0] + axis[0][0] * 18.0 - axis[1][0] * 8.0 - axis[2][0] * 6.0,
            spawn_org[1] + axis[0][1] * 18.0 - axis[1][1] * 8.0 - axis[2][1] * 6.0,
            spawn_org[2] + axis[0][2] * 18.0 - axis[1][2] * 8.0 - axis[2][2] * 6.0,
        ],
        axis,
        ..RefEntity::default()
    });
    renderer.add_light_to_scene(spawn_org, 280.0, [1.0, 0.75, 0.35]);

    let refdef = RefDef {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
        fov_x: 90.0,
        fov_y: 58.7,
        vieworg: spawn_org,
        viewaxis: axis,
        time: 5000,
        rdflags: 0,
        ..RefDef::default()
    };
    renderer.render_scene(&refdef);

    renderer.set_color(Some([1.0, 1.0, 1.0, 1.0]));
    renderer.draw_stretch_pic(16.0, 16.0, 32.0, 32.0, 0.0, 0.0, 0.0625, 0.0625, bigchars);
    let _ = renderer.end_frame();

    let stats = renderer.last_frame_stats();
    assert!(
        stats.draw_surfs_rendered >= 50,
        "{map_name} expected >= 50 visible draw surfs, got {}",
        stats.draw_surfs_rendered
    );
    assert!(
        stats.triangles_drawn >= 500,
        "{map_name} expected >= 500 triangles, got {}",
        stats.triangles_drawn
    );
    assert_eq!(
        stats.cmds_2d_drawn, 1,
        "{map_name} should draw 1 2D command"
    );

    let calls = renderer.gl_state().gl().calls();
    assert!(
        calls.iter().any(|c| matches!(
            c,
            GlCall::DepthRange { near, far }
                if (*near - 0.0).abs() < 1e-6 && (*far - 0.3).abs() < 1e-6
        )),
        "{map_name} should emit RF_DEPTHHACK glDepthRange(0.0, 0.3) for viewmodel"
    );
}

#[test]
fn real_q3a_maps_render_full_3d_scene_via_ref_export() {
    if !Path::new(DEFAULT_BASEDIR).is_dir() {
        return;
    }

    let paks = Arc::new(PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open baseq3 paks"));
    let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 1280, 720)
        .expect("init renderer");

    let rocketl = renderer.register_model("models/weapons2/rocketl/rocketl.md3");
    assert!(rocketl.is_valid(), "rocketl.md3 should register");
    assert!(
        renderer.model_bounds(rocketl).is_some(),
        "rocketl.md3 should report bounds"
    );
    assert!(
        renderer.lerp_tag(rocketl, 0, 0, 0.0, "tag_flash").is_some(),
        "rocketl.md3 should expose tag_flash"
    );

    let armor = renderer.register_model("models/powerups/armor/armor_red.md3");
    assert!(armor.is_valid(), "armor_red.md3 should register");
    let bigchars = renderer.register_shader_no_mip("gfx/2d/bigchars");
    assert!(bigchars.is_valid(), "bigchars 2D shader should register");

    for map_name in ["q3dm1", "q3dm7", "q3dm17", "q3tourney1"] {
        render_real_map_and_assert(&mut renderer, map_name, armor, rocketl, bigchars);
    }

    let (pts, frags) = renderer.mark_fragments(
        &[
            [-16.0, -16.0, 64.0],
            [16.0, -16.0, 64.0],
            [16.0, 16.0, 64.0],
            [-16.0, 16.0, 64.0],
        ],
        [0.0, 0.0, -64.0],
        64,
        16,
    );
    assert!(pts.len() <= 64 && frags.len() <= 16);
}
