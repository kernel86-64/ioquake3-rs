//! Headless integration tests for [`Q3Renderer`] implementing [`RefExport`] via [`MockGl`].

use std::path::Path;
use std::sync::Arc;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::angle_vectors;
use ioq3_renderer::gl_state::{
    GL_BLEND, GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_SRC_ALPHA, GlCall, MipmapFilter, MockGl,
    TextureWrapMode,
};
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

fn encode_uncompressed_tga_rgba(width: u16, height: u16, rgba: [u8; 4]) -> Vec<u8> {
    let pixel_count = usize::from(width) * usize::from(height);
    let [w_lo, w_hi] = width.to_le_bytes();
    let [h_lo, h_hi] = height.to_le_bytes();
    let mut out = Vec::with_capacity(18 + pixel_count * 4);
    out.extend_from_slice(&[
        0, 0, 2, // uncompressed true-color TGA
        0, 0, 0, 0, 0, 0, 0, 0, 0, w_lo, w_hi, h_lo, h_hi, 32,   // 32-bit BGRA
        0x28, // top-left origin + 8 alpha bits
    ]);
    let bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
    for _ in 0..pixel_count {
        out.extend_from_slice(&bgra);
    }
    out
}

fn level0_upload_dims(calls: &[GlCall]) -> Vec<(i32, i32)> {
    calls
        .iter()
        .filter_map(|call| match *call {
            GlCall::TexImage2dRgba {
                level: 0,
                width,
                height,
                ..
            } => Some((width, height)),
            _ => None,
        })
        .collect()
}

fn build_single_wall_bsp(shader_name: &str) -> Vec<u8> {
    let mut lumps: [Vec<u8>; 17] = std::array::from_fn(|_| Vec::new());

    // Lump 0: entities
    lumps[0].extend_from_slice(b"{ \"classname\" \"worldspawn\" }\0");

    // Lump 1: shaders (64-byte name + u32 surface_flags + u32 content_flags)
    let mut raw_name = [0_u8; 64];
    let src = shader_name.as_bytes();
    let copy_len = src.len().min(63);
    raw_name[..copy_len].copy_from_slice(&src[..copy_len]);
    lumps[1].extend_from_slice(&raw_name);
    lumps[1].extend_from_slice(&0_u32.to_le_bytes());
    lumps[1].extend_from_slice(&0_u32.to_le_bytes());

    // Lump 2: 1 plane (x = 256)
    for c in [1.0_f32, 0.0, 0.0, 256.0] {
        lumps[2].extend_from_slice(&c.to_le_bytes());
    }

    // Lump 3: 1 node -> children [-1, -1] (leaf 0 on both sides)
    for v in [0_i32, -1, -1, -512, -512, -512, 512, 512, 512] {
        lumps[3].extend_from_slice(&v.to_le_bytes());
    }

    // Lump 4: 1 leaf (cluster 0, area 0, 1 leaf surface)
    for v in [0_i32, 0, -512, -512, -512, 512, 512, 512, 0, 1, 0, 0] {
        lumps[4].extend_from_slice(&v.to_le_bytes());
    }

    // Lump 5: leafsurfaces -> surface 0
    lumps[5].extend_from_slice(&0_i32.to_le_bytes());

    // Lump 7: world model 0
    for c in [-512.0_f32, -512.0, -512.0, 512.0, 512.0, 512.0] {
        lumps[7].extend_from_slice(&c.to_le_bytes());
    }
    for v in [0_i32, 1, 0, 0] {
        lumps[7].extend_from_slice(&v.to_le_bytes());
    }

    // Lump 10: 4 draw verts forming a wall at x = 128 facing -X (toward viewer at origin)
    let verts: [([f32; 3], [f32; 2]); 4] = [
        ([128.0, -64.0, -64.0], [0.0, 1.0]),
        ([128.0, 64.0, -64.0], [1.0, 1.0]),
        ([128.0, 64.0, 64.0], [1.0, 0.0]),
        ([128.0, -64.0, 64.0], [0.0, 0.0]),
    ];
    for (xyz, st) in verts {
        for c in xyz {
            lumps[10].extend_from_slice(&c.to_le_bytes());
        }
        for c in st {
            lumps[10].extend_from_slice(&c.to_le_bytes());
        }
        for c in [0.5_f32, 0.5] {
            lumps[10].extend_from_slice(&c.to_le_bytes());
        }
        for c in [-1.0_f32, 0.0, 0.0] {
            lumps[10].extend_from_slice(&c.to_le_bytes());
        }
        lumps[10].extend_from_slice(&[255_u8, 255, 255, 255]);
    }

    // Lump 11: 6 indices (2 triangles)
    for idx in [0_i32, 1, 2, 0, 2, 3] {
        lumps[11].extend_from_slice(&idx.to_le_bytes());
    }

    // Lump 13: 1 planar face surface (lightmap 0)
    for v in [0_i32, -1, 1, 0, 4, 0, 6, 0, 0, 0, 0, 0] {
        lumps[13].extend_from_slice(&v.to_le_bytes());
    }
    for c in [0.0_f32; 3] {
        lumps[13].extend_from_slice(&c.to_le_bytes());
    }
    // lightmap_vecs[0..3]: normal is lightmap_vecs[2] = [-1, 0, 0]
    for vec in [[0.0_f32, 0.0, 0.0], [0.0, 0.0, 0.0], [-1.0, 0.0, 0.0]] {
        for c in vec {
            lumps[13].extend_from_slice(&c.to_le_bytes());
        }
    }
    lumps[13].extend_from_slice(&0_i32.to_le_bytes());
    lumps[13].extend_from_slice(&0_i32.to_le_bytes());

    // Lump 14: 1 solid lightmap (128x128 RGB)
    lumps[14].resize(128 * 128 * 3, 180);

    // Lump 16: visibility (1 cluster, 1 byte/cluster, bit 0 set)
    lumps[16].extend_from_slice(&1_i32.to_le_bytes());
    lumps[16].extend_from_slice(&1_i32.to_le_bytes());
    lumps[16].push(0xff);

    let header_size = 8 + 17 * 8;
    let mut bsp = Vec::with_capacity(header_size);
    bsp.extend_from_slice(&ioq3_renderer::world::BSP_IDENT.to_le_bytes());
    bsp.extend_from_slice(&ioq3_renderer::world::BSP_VERSION.to_le_bytes());
    let mut offset = header_size;
    for lump in &lumps {
        let ofs = i32::try_from(offset).unwrap_or(0);
        let len = i32::try_from(lump.len()).unwrap_or(0);
        bsp.extend_from_slice(&ofs.to_le_bytes());
        bsp.extend_from_slice(&len.to_le_bytes());
        offset += lump.len();
    }
    for lump in &lumps {
        bsp.extend_from_slice(lump);
    }
    bsp
}

#[test]
fn world_surface_textures_reupload_on_set_picmip_while_hud_and_nopicmip_stay_crisp() {
    let mut assets = MemoryAssets::new();
    assets.insert(
        "textures/picmip_test/wall.tga",
        encode_uncompressed_tga_rgba(256, 256, [220, 120, 60, 255]),
    );
    assets.insert(
        "gfx/2d/hud_digit.tga",
        encode_uncompressed_tga_rgba(64, 64, [255, 255, 255, 255]),
    );
    assets.insert(
        "textures/picmip_test/sign_nopicmip.tga",
        encode_uncompressed_tga_rgba(128, 128, [80, 200, 240, 255]),
    );

    let mut shaders = ioq3_renderer::shader::ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/picmip_test.shader",
        r"
        textures/picmip_test/sign_nopicmip
        {
            nopicmip
            {
                map textures/picmip_test/sign_nopicmip.tga
            }
        }
        ",
    );

    let mut renderer = Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(assets), 640, 480);
    let bsp_bytes = build_single_wall_bsp("textures/picmip_test/wall");
    renderer
        .load_world_bytes(&bsp_bytes)
        .expect("load synthetic single-wall BSP");

    let hud_shader = renderer.register_shader_no_mip("gfx/2d/hud_digit");
    let nopicmip_shader = renderer.register_shader("textures/picmip_test/sign_nopicmip");
    assert!(hud_shader.is_valid());
    assert!(nopicmip_shader.is_valid());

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
        ..RefDef::default()
    };

    let poly_verts = [
        PolyVert {
            xyz: [96.0, -32.0, -32.0],
            st: [0.0, 1.0],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [96.0, 32.0, -32.0],
            st: [1.0, 1.0],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [96.0, 0.0, 32.0],
            st: [0.5, 0.0],
            modulate: [255; 4],
        },
    ];
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_poly_to_scene(nopicmip_shader, &poly_verts);
    renderer.render_scene(&refdef);
    renderer.draw_stretch_pic(16.0, 16.0, 64.0, 64.0, 0.0, 0.0, 1.0, 1.0, hud_shader);
    let _ = renderer.end_frame();
    assert!(renderer.last_frame_stats().draw_surfs_rendered >= 2);

    let level0_frame1 = level0_upload_dims(renderer.gl_state().gl().calls());
    assert!(
        level0_frame1.contains(&(256, 256)),
        "initial r_picmip=0 world surface should upload 256x256: {level0_frame1:?}"
    );
    assert!(
        level0_frame1.contains(&(128, 128)),
        "nopicmip shader should upload 128x128: {level0_frame1:?}"
    );
    assert!(
        level0_frame1.contains(&(64, 64)),
        "2D HUD shader should upload 64x64: {level0_frame1:?}"
    );

    // Change `r_picmip` to 5: ONLY the world wall re-uploads at 8x8 (256 >> 5).
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.set_picmip(5);
    assert_eq!(
        level0_upload_dims(renderer.gl_state().gl().calls()),
        vec![(8, 8)],
        "set_picmip(5) must re-upload ONLY the mipmapped world texture at 8x8, not HUD or nopicmip"
    );

    // Change `r_picmip` back to 0: restores crisp 256x256 world wall.
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.set_picmip(0);
    assert_eq!(
        level0_upload_dims(renderer.gl_state().gl().calls()),
        vec![(256, 256)],
        "set_picmip(0) must restore the world surface texture to full 256x256"
    );
}

fn collect_modelview_matrices(calls: &[GlCall]) -> Vec<[f32; 16]> {
    let mut mode = ioq3_renderer::gl_state::GL_MODELVIEW;
    let mut out = Vec::new();
    for call in calls {
        match *call {
            GlCall::MatrixMode(m) => mode = m,
            GlCall::LoadMatrixF(mat) if mode == ioq3_renderer::gl_state::GL_MODELVIEW => {
                out.push(mat);
            }
            _ => {}
        }
    }
    out
}

fn off_axis_tracer_quad() -> [PolyVert; 4] {
    [
        PolyVert {
            xyz: [30.0, -3.0, 18.0],
            st: [0.1, 0.1],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [30.0, -5.0, 18.0],
            st: [0.9, 0.1],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [130.0, -4.0, 20.0],
            st: [0.9, 0.9],
            modulate: [255; 4],
        },
        PolyVert {
            xyz: [130.0, -2.0, 20.0],
            st: [0.1, 0.9],
            modulate: [255; 4],
        },
    ]
}

#[test]
fn non_model_fx_entities_use_world_modelview_matrix_not_double_translation() {
    let mut shaders = ioq3_renderer::shader::ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/fx_world_matrix.shader",
        "fx/world_beam { cull none { map *white\n blendFunc GL_ONE GL_ONE\n rgbGen vertex } }",
    );
    let mut renderer = Q3Renderer::with_assets(
        MockGl::new(),
        shaders,
        Box::new(MemoryAssets::new()),
        800,
        600,
    );
    let beam_shader = renderer.register_shader("fx/world_beam");
    assert!(beam_shader.is_valid());

    let refdef = RefDef {
        width: 800,
        height: 600,
        fov_x: 90.0,
        fov_y: 73.74,
        vieworg: [100.0, 200.0, 50.0],
        viewaxis: q3_view_axis(0.0, 0.0),
        time: 2000,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();
    let world_matrix = *collect_modelview_matrices(renderer.gl_state().gl().calls())
        .first()
        .expect("set_3d_view must load world modelview matrix");

    renderer.gl_state_mut().gl_mut().clear_calls();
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
            origin: [150.0, 220.0, 44.0],
            oldorigin: [600.0, 200.0, 50.0],
            radius: 12.0,
            custom_shader: beam_shader,
            shader_rgba: [255; 4],
            ..RefEntity::default()
        });
    }
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();

    assert_eq!(renderer.last_frame_stats().draw_surfs_rendered, 5);
    let calls = renderer.gl_state().gl().calls();
    let loaded_matrices = collect_modelview_matrices(calls);
    let drawn_stages = calls
        .iter()
        .filter(|c| matches!(c, GlCall::DrawArraysStage { indices, .. } if !indices.is_empty()))
        .count();
    assert_eq!(
        drawn_stages, 5,
        "all 5 FX entity types must emit draw calls"
    );
    assert!(loaded_matrices.len() >= 2);
    for m in &loaded_matrices {
        for (a, b) in m.iter().zip(world_matrix.iter()) {
            assert!(
                (a - b).abs() < 1e-4,
                "non-Model FX entity must use world modelview matrix (no double translation)"
            );
        }
    }
}

#[test]
fn real_pak0_tracer_poly_and_lightning_render_bright_additive_geometry() {
    if !Path::new(DEFAULT_BASEDIR).is_dir() {
        eprintln!("skipping real_pak0_tracer_poly test: {DEFAULT_BASEDIR} missing");
        return;
    }
    let paks = Arc::new(PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open baseq3 paks"));
    let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), paks, 1280, 720).expect("init");

    let tracer_shader = renderer.register_shader_no_mip("gfx/misc/tracer");
    let lightning_shader = renderer.register_shader("lightningBoltNew");
    let rail_shader = renderer.register_shader("railCore");
    assert!(tracer_shader.is_valid() && lightning_shader.is_valid() && rail_shader.is_valid());

    let refdef = RefDef {
        width: 1280,
        height: 720,
        fov_x: 90.0,
        fov_y: 58.7,
        vieworg: [0.0, 0.0, 26.0],
        viewaxis: q3_view_axis(0.0, 0.0),
        time: 1500,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_poly_to_scene(tracer_shader, &off_axis_tracer_quad());
    renderer.add_ref_entity_to_scene(&RefEntity {
        re_type: RefEntityType::Lightning,
        origin: [20.0, -4.0, 18.0],
        oldorigin: [500.0, 0.0, 26.0],
        custom_shader: lightning_shader,
        shader_rgba: [255; 4],
        ..RefEntity::default()
    });
    renderer.add_ref_entity_to_scene(&RefEntity {
        re_type: RefEntityType::RailCore,
        origin: [20.0, -4.0, 18.0],
        oldorigin: [500.0, 0.0, 26.0],
        radius: 4.0,
        custom_shader: rail_shader,
        shader_rgba: [100, 220, 255, 255],
        ..RefEntity::default()
    });
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();

    let stats = renderer.last_frame_stats();
    assert_eq!(stats.draw_surfs_rendered, 3);
    assert_eq!(stats.stages_drawn, 4);

    let calls = renderer.gl_state().gl().calls();
    let has_16x16_l0 = calls.iter().any(|c| {
        matches!(
            c,
            GlCall::TexImage2dRgba {
                level: 0,
                width: 16,
                height: 16,
                ..
            }
        )
    });
    let has_8x8_l1 = calls.iter().any(|c| {
        matches!(
            c,
            GlCall::TexImage2dRgba {
                level: 1,
                width: 8,
                height: 8,
                ..
            }
        )
    });
    assert!(
        has_16x16_l0,
        "gfx/misc/tracer must upload real 16x16 tracer2.jpg at level 0"
    );
    assert!(
        !has_8x8_l1,
        "register_shader_no_mip(gfx/misc/tracer) must not generate dark downsampled mipmaps"
    );
    assert!(calls.iter().any(|c| matches!(
        c,
        GlCall::DrawArraysStage { xyz, colors, indices, .. }
            if xyz.len() == 4 && indices.len() == 6 && colors.iter().all(|c| *c == [255; 4])
    )));
    assert!(calls.iter().any(|c| matches!(
        c,
        GlCall::DrawArraysStage { xyz, indices, .. } if xyz.len() == 16 && indices.len() == 24
    )));
}

#[test]
fn stretch_pic_console_shader_stage0_disables_blend_for_opaque_backdrop() {
    // Authentic `scripts/gfx.shader` `console` definition: stage 0 uses `blendFunc GL_ONE GL_ZERO`
    // (opaque, ignoring `console01.tga`'s non-255 alpha channel) and stage 1 uses `blendFunc add`.
    let mut assets = MemoryAssets::new();
    assets.insert(
        "gfx/misc/console01.tga",
        encode_uncompressed_tga_rgba(8, 8, [64, 48, 32, 200]),
    );
    assets.insert(
        "gfx/misc/console02.tga",
        encode_uncompressed_tga_rgba(8, 8, [120, 40, 20, 255]),
    );
    assets.insert(
        "gfx/2d/implicit_icon.tga",
        encode_uncompressed_tga_rgba(8, 8, [255, 255, 255, 128]),
    );

    let mut shaders = ioq3_renderer::shader::ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/gfx.shader",
        r"
        console
        {
            nopicmip
            nomipmaps
            {
                map gfx/misc/console01.tga
                blendFunc GL_ONE GL_ZERO
                tcMod scroll .02 0
                tcmod scale 2 1
            }
            {
                map gfx/misc/console02.tga
                blendFunc add
                tcMod turb 0 .1 0 .1
                tcMod scale 2 1
                tcmod scroll 0.2 .1
            }
        }
        ",
    );

    let mut renderer = Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(assets), 640, 480);
    let console_shader = renderer.register_shader_no_mip("console");
    let implicit_icon = renderer.register_shader_no_mip("gfx/2d/implicit_icon");
    assert!(console_shader.is_valid());
    assert!(implicit_icon.is_valid());

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.set_color(Some([1.0, 1.0, 1.0, 1.0]));
    renderer.draw_stretch_pic(0.0, 0.0, 640.0, 240.0, 0.0, 0.0, 1.0, 1.0, console_shader);
    renderer.draw_stretch_pic(16.0, 16.0, 32.0, 32.0, 0.0, 0.0, 1.0, 1.0, implicit_icon);
    let _ = renderer.end_frame();

    let calls = renderer.gl_state().gl().calls();
    let mut blend_enabled = false;
    let mut blend_func = (0_u32, 0_u32);
    let mut draw_states = Vec::new();
    for call in calls {
        match *call {
            GlCall::Enable(GL_BLEND) => blend_enabled = true,
            GlCall::Disable(GL_BLEND) => blend_enabled = false,
            GlCall::BlendFunc { src, dst } => blend_func = (src, dst),
            GlCall::DrawArraysStage { .. } => draw_states.push((blend_enabled, blend_func)),
            _ => {}
        }
    }

    assert_eq!(
        draw_states.len(),
        3,
        "expected 2 console stages + 1 implicit 2D icon stage, got {draw_states:?}"
    );
    assert!(
        !draw_states[0].0,
        "console stage 0 (`blendFunc GL_ONE GL_ZERO`) must disable GL_BLEND so console01.tga renders 100% opaque"
    );
    assert!(
        draw_states[1].0 && draw_states[1].1 == (GL_ONE, GL_ONE),
        "console stage 1 (`blendFunc add`) must enable additive (GL_ONE, GL_ONE) blending, got {:?}",
        draw_states[1]
    );
    assert!(
        draw_states[2].0 && draw_states[2].1 == (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA),
        "implicit LIGHTMAP_2D shader must keep standard (GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA) blending, got {:?}",
        draw_states[2]
    );
}

fn push_md3_cstr(buf: &mut Vec<u8>, text: &str, len: usize) {
    let bytes = text.as_bytes();
    let take = bytes.len().min(len.saturating_sub(1));
    buf.extend_from_slice(&bytes[..take]);
    buf.resize(buf.len() + (len - take), 0);
}

fn build_closed_cube_md3(shader_name: &str) -> Vec<u8> {
    const MD3_IDENT: i32 = 0x3350_4449; // "IDP3"
    const MD3_VERSION: i32 = 15;

    // 8 cube vertices scaled by 64 (MD3 XYZ_SCALE = 1/64 -> +/-16 world units).
    let verts: [[i16; 3]; 8] = [
        [-1024, -1024, -1024],
        [1024, -1024, -1024],
        [1024, 1024, -1024],
        [-1024, 1024, -1024],
        [-1024, -1024, 1024],
        [1024, -1024, 1024],
        [1024, 1024, 1024],
        [-1024, 1024, 1024],
    ];
    let tris: [[i32; 3]; 12] = [
        [4, 5, 6],
        [4, 6, 7],
        [0, 2, 1],
        [0, 3, 2],
        [1, 2, 6],
        [1, 6, 5],
        [0, 4, 7],
        [0, 7, 3],
        [3, 7, 6],
        [3, 6, 2],
        [0, 1, 5],
        [0, 5, 4],
    ];

    let num_frames = 1_i32;
    let num_tags = 0_i32;
    let num_surfaces = 1_i32;
    let num_verts = i32::try_from(verts.len()).unwrap_or(8);
    let num_tris = i32::try_from(tris.len()).unwrap_or(12);

    let ofs_frames = 108_i32;
    let ofs_tags = ofs_frames + num_frames * 56;
    let ofs_surfaces = ofs_tags;

    let surf_ofs_shaders = 108_i32;
    let surf_ofs_triangles = surf_ofs_shaders + 68;
    let surf_ofs_st = surf_ofs_triangles + num_tris * 12;
    let surf_ofs_xyz = surf_ofs_st + num_verts * 8;
    let surf_ofs_end = surf_ofs_xyz + num_frames * num_verts * 8;
    let ofs_end = ofs_surfaces + surf_ofs_end;

    let mut buf = Vec::new();
    buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
    buf.extend_from_slice(&MD3_VERSION.to_le_bytes());
    push_md3_cstr(&mut buf, "models/test/cube.md3", 64);
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&num_frames.to_le_bytes());
    buf.extend_from_slice(&num_tags.to_le_bytes());
    buf.extend_from_slice(&num_surfaces.to_le_bytes());
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&ofs_frames.to_le_bytes());
    buf.extend_from_slice(&ofs_tags.to_le_bytes());
    buf.extend_from_slice(&ofs_surfaces.to_le_bytes());
    buf.extend_from_slice(&ofs_end.to_le_bytes());

    for c in [-16.0_f32, -16.0, -16.0, 16.0, 16.0, 16.0, 0.0, 0.0, 0.0] {
        buf.extend_from_slice(&c.to_le_bytes());
    }
    buf.extend_from_slice(&28.0_f32.to_le_bytes());
    push_md3_cstr(&mut buf, "frame0", 16);

    buf.extend_from_slice(&MD3_IDENT.to_le_bytes());
    push_md3_cstr(&mut buf, "cube_surf", 64);
    buf.extend_from_slice(&0_i32.to_le_bytes());
    buf.extend_from_slice(&num_frames.to_le_bytes());
    buf.extend_from_slice(&1_i32.to_le_bytes());
    buf.extend_from_slice(&num_verts.to_le_bytes());
    buf.extend_from_slice(&num_tris.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_triangles.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_shaders.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_st.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_xyz.to_le_bytes());
    buf.extend_from_slice(&surf_ofs_end.to_le_bytes());

    push_md3_cstr(&mut buf, shader_name, 64);
    buf.extend_from_slice(&0_i32.to_le_bytes());

    for tri in tris {
        for idx in tri {
            buf.extend_from_slice(&idx.to_le_bytes());
        }
    }
    for _ in 0..verts.len() {
        buf.extend_from_slice(&0.0_f32.to_le_bytes());
        buf.extend_from_slice(&0.0_f32.to_le_bytes());
    }
    for xyz in verts {
        for c in xyz {
            buf.extend_from_slice(&c.to_le_bytes());
        }
        buf.extend_from_slice(&0_u16.to_le_bytes());
    }

    buf
}

fn setup_cube_shadow_renderer() -> (Q3Renderer<MockGl>, RefDef, RefEntity) {
    use ioq3_renderer::shader::ShaderRegistry;

    let mut assets = MemoryAssets::new();
    assets.insert(
        "models/test/cube.md3",
        build_closed_cube_md3("textures/test/opaque_cube"),
    );
    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/test_cube.shader",
        "textures/test/opaque_cube { { map $whiteimage } }",
    );

    let mut renderer = Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(assets), 640, 480);
    let cube_model = renderer.register_model("models/test/cube.md3");
    assert!(
        cube_model.is_valid(),
        "synthetic cube MD3 must register cleanly"
    );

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
    let cube_entity = RefEntity {
        re_type: RefEntityType::Model,
        h_model: cube_model,
        origin: [96.0, 0.0, 0.0],
        oldorigin: [96.0, 0.0, 0.0],
        axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        shader_rgba: [255, 255, 255, 255],
        ..RefEntity::default()
    };
    (renderer, refdef, cube_entity)
}

#[test]
fn stencil_shadows_r_shadows_2_wire_into_md3_scene_rendering() {
    use ioq3_renderer::effects::{
        GL_ALWAYS, GL_DECR, GL_INCR, GL_KEEP, GL_NOTEQUAL, GL_STENCIL_TEST,
    };
    use ioq3_renderer::gl_state::GL_STENCIL_BUFFER_BIT;
    use ioq3_renderer::{RF_NOSHADOW, ShadowRenderMode};

    let (mut renderer, refdef, cube_entity) = setup_cube_shadow_renderer();

    assert_eq!(
        renderer.shadow_mode(),
        ShadowRenderMode::Off,
        "Q3Renderer must default to ShadowRenderMode::Off"
    );
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_ref_entity_to_scene(&cube_entity);
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();
    assert_eq!(
        renderer.last_frame_stats().stencil_shadow_volumes_drawn,
        0,
        "ShadowRenderMode::Off must draw zero stencil volumes"
    );

    renderer.set_shadow_mode(ShadowRenderMode::from_cvar_int(2));
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_ref_entity_to_scene(&cube_entity);
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();

    let stats = renderer.last_frame_stats();
    assert_eq!(
        stats.stencil_shadow_volumes_drawn, 1,
        "r_shadows=2 must build and submit stencil shadow volume for opaque MD3"
    );
    assert!(
        stats.stencil_shadow_finish_drawn,
        "r_shadows=2 must execute RB_ShadowFinish when stencil volumes were drawn"
    );
    let calls = renderer.gl_state().gl().calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, GlCall::Clear(mask) if (mask & GL_STENCIL_BUFFER_BIT) != 0)),
        "r_shadows=2 must clear GL_STENCIL_BUFFER_BIT"
    );
    assert!(
        calls.contains(&GlCall::Enable(GL_STENCIL_TEST))
            && calls.contains(&GlCall::ColorMask([false, false, false, false]))
            && calls.contains(&GlCall::StencilFunc {
                func: GL_ALWAYS,
                ref_val: 1,
                mask: 255,
            })
            && calls.contains(&GlCall::StencilOp {
                fail: GL_KEEP,
                zfail: GL_KEEP,
                zpass: GL_INCR,
            })
            && calls.contains(&GlCall::StencilOp {
                fail: GL_KEEP,
                zfail: GL_KEEP,
                zpass: GL_DECR,
            })
            && calls.contains(&GlCall::StencilFunc {
                func: GL_NOTEQUAL,
                ref_val: 0,
                mask: 255,
            }),
        "r_shadows=2 must issue full RB_ShadowTessEnd + RB_ShadowFinish stencil GL sequence"
    );

    let no_shadow_cube = RefEntity {
        renderfx: RF_NOSHADOW,
        ..cube_entity
    };
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_ref_entity_to_scene(&no_shadow_cube);
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();
    assert_eq!(
        renderer.last_frame_stats().stencil_shadow_volumes_drawn,
        0,
        "RF_NOSHADOW entity must not cast stencil shadow volume"
    );
    assert!(
        !renderer.last_frame_stats().stencil_shadow_finish_drawn,
        "RB_ShadowFinish must skip when zero stencil shadow volumes were emitted"
    );
}

#[test]
fn projected_shadows_r_shadows_3_wire_into_md3_scene_rendering() {
    use ioq3_renderer::gl_state::{GL_DST_COLOR, GL_ZERO};
    use ioq3_renderer::{RF_SHADOW_PLANE, ShadowRenderMode};

    let (mut renderer, refdef, cube_entity) = setup_cube_shadow_renderer();
    renderer.set_shadow_mode(ShadowRenderMode::from_cvar_int(3));
    let projected_cube = RefEntity {
        renderfx: RF_SHADOW_PLANE,
        shadow_plane: -16.0,
        ..cube_entity
    };

    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);
    renderer.clear_scene();
    renderer.add_ref_entity_to_scene(&projected_cube);
    renderer.render_scene(&refdef);
    let _ = renderer.end_frame();

    let proj_calls = renderer.gl_state().gl().calls();
    assert!(
        proj_calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ZERO,
        }),
        "r_shadows=3 projected shadow must use multiplicative DST_COLOR/ZERO blend"
    );
}
