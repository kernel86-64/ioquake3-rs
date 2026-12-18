use std::path::Path;

use ioq3_qcommon::files::FileSystem;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::image_proc::{
    BUILTIN_IMAGE_SIZE, ColorMapping, FOG_S, FOG_T, LightScaleMode, RgbaImageData,
    WHITE_IMAGE_SIZE, build_intensity_table, build_mip_chain, create_default_image,
    create_dlight_image, create_fog_image, create_white_image, load_image_from_fs,
    load_image_from_pak, mip_map, resample_texture,
};
use ioq3_renderer::sky::{
    SKY_SUBDIVISIONS, SKY_TEX_ORDER, SkyBoxFace, SkyCloudMesh, calc_cloud_tex_coords,
};

#[test]
fn resample_texture_upsamples_and_downsamples() {
    let src = RgbaImageData {
        width: 2,
        height: 2,
        rgba: vec![
            10, 20, 30, 255, // (0, 0)
            50, 60, 70, 255, // (1, 0)
            90, 100, 110, 255, // (0, 1)
            130, 140, 150, 255, // (1, 1)
        ],
    };

    let up = resample_texture(&src, 2, 2, 4, 4);
    assert_eq!(up.width, 4, "upsampled width");
    assert_eq!(up.height, 4, "upsampled height");
    assert_eq!(up.rgba.len(), 4 * 4 * 4, "upsampled byte count");
    assert_eq!(
        up.pixel(0, 0),
        Some([10, 20, 30, 255]),
        "top-left corner preserved"
    );
    assert_eq!(
        up.pixel(3, 3),
        Some([130, 140, 150, 255]),
        "bottom-right corner preserved"
    );

    let down = resample_texture(&up, 4, 4, 2, 2);
    assert_eq!(down, src, "4x4 -> 2x2 round-trip matches original");
}

#[test]
fn resample_texture_npot_to_pot_and_zero_guard() {
    let npot = RgbaImageData {
        width: 3,
        height: 3,
        rgba: vec![128; 3 * 3 * 4],
    };
    let pot = resample_texture(&npot, 3, 3, 4, 4);
    assert_eq!(pot.width, 4, "POT width");
    assert_eq!(pot.height, 4, "POT height");
    assert!(
        pot.rgba.iter().all(|&b| b == 128),
        "uniform image stays uniform after resampling"
    );

    let empty = resample_texture(&npot, 3, 3, 0, 4);
    assert!(empty.rgba.is_empty(), "zero out_width returns empty buffer");
}

#[test]
fn mip_map_and_chain_exact_box_filter() {
    let mut rgba = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4_u8 {
        for x in 0..4_u8 {
            let v = y * 16 + x * 4;
            rgba.extend_from_slice(&[v, v + 1, v + 2, 255]);
        }
    }
    let img = RgbaImageData {
        width: 4,
        height: 4,
        rgba,
    };

    let m1 = mip_map(&img);
    assert_eq!((m1.width, m1.height), (2, 2), "4x4 mips to 2x2");
    // Top-left 2x2 block: (0,0)=0, (1,0)=4, (0,1)=16, (1,1)=20 -> avg R = 40/4 = 10
    assert_eq!(
        m1.pixel(0, 0),
        Some([10, 11, 12, 255]),
        "2x2 box filter average"
    );

    let strip = RgbaImageData {
        width: 8,
        height: 4,
        rgba: vec![200; 8 * 4 * 4],
    };
    let chain = build_mip_chain(&strip);
    let dims: Vec<(u32, u32)> = chain.iter().map(|m| (m.width, m.height)).collect();
    assert_eq!(
        dims,
        vec![(8, 4), (4, 2), (2, 1), (1, 1)],
        "full mipmap chain dimensions"
    );
    assert_eq!(mip_map(&chain[3]), chain[3], "1x1 mip_map is idempotent");
}

#[test]
fn color_mapping_luts_and_light_scaling() {
    let identity = ColorMapping::new(1.0, 0);
    assert_eq!(identity.overbright_bits, 0, "overbright 0 preserved");
    assert_eq!(identity.gamma_table[0], 0, "gamma LUT[0] == 0");
    assert_eq!(identity.gamma_table[128], 128, "identity gamma LUT[128]");
    assert_eq!(identity.gamma_table[255], 255, "identity gamma LUT[255]");

    let overbright = ColorMapping::new(1.0, 5);
    assert_eq!(
        overbright.overbright_bits, 2,
        "overbright_bits clamped to 2"
    );
    assert_eq!(
        overbright.gamma_table[32], 128,
        "overbright 2 shifts 32 -> 128"
    );
    assert_eq!(
        overbright.gamma_table[100], 255,
        "overbright 2 clamps at 255"
    );

    let intensity = build_intensity_table(2.0);
    assert_eq!(intensity[64], 128, "intensity 2.0 doubles 64 -> 128");
    assert_eq!(intensity[200], 255, "intensity clamps at 255");

    let mut img = RgbaImageData {
        width: 1,
        height: 1,
        rgba: vec![32, 64, 128, 77],
    };
    overbright.light_scale_with_mode(&mut img, &intensity, LightScaleMode::IntensityAndGamma);
    assert_eq!(
        img.rgba,
        vec![255, 255, 255, 77],
        "IntensityAndGamma scales RGB and preserves alpha"
    );
}

#[test]
fn builtin_procedural_images_match_q3_tables() {
    let white = create_white_image();
    assert_eq!(
        (white.width, white.height),
        (WHITE_IMAGE_SIZE, WHITE_IMAGE_SIZE),
        "*white dimensions"
    );
    assert!(white.rgba.iter().all(|&b| b == 255), "*white is solid 255");

    let default_img = create_default_image();
    assert_eq!(
        (default_img.width, default_img.height),
        (BUILTIN_IMAGE_SIZE, BUILTIN_IMAGE_SIZE),
        "*default dimensions"
    );
    assert_eq!(
        default_img.pixel(0, 0),
        Some([255, 255, 255, 255]),
        "*default border is white"
    );
    assert_eq!(
        default_img.pixel(5, 5),
        Some([32, 32, 32, 32]),
        "*default interior is 32"
    );

    let dlight = create_dlight_image();
    assert_eq!(
        (dlight.width, dlight.height),
        (BUILTIN_IMAGE_SIZE, BUILTIN_IMAGE_SIZE),
        "*dlight dimensions"
    );
    assert_eq!(
        dlight.pixel(0, 0),
        Some([0, 0, 0, 255]),
        "*dlight corner falls off to 0"
    );
    assert_eq!(
        dlight.pixel(7, 7),
        Some([255, 255, 255, 255]),
        "*dlight center is saturated 255"
    );
    assert_eq!(
        dlight.pixel(7, 7),
        dlight.pixel(8, 8),
        "*dlight is symmetric around center"
    );

    let fog = create_fog_image();
    assert_eq!((fog.width, fog.height), (FOG_S, FOG_T), "*fog dimensions");
    assert_eq!(
        fog.pixel(0, 15),
        Some([255, 255, 255, 0]),
        "*fog column 0 has zero alpha"
    );
    assert_eq!(
        fog.pixel(128, 0),
        Some([255, 255, 255, 0]),
        "*fog row 0 (t < 1/32) has zero alpha"
    );
    assert_eq!(
        fog.pixel(255, 31),
        Some([255, 255, 255, 255]),
        "*fog far corner saturates at 255 alpha"
    );
}

#[test]
fn load_real_q3_textures_from_pak_and_fs() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }

    let paks = match PakSet::open(basedir) {
        Ok(paks) => paks,
        Err(err) => panic!("failed to open baseq3 paks: {err}"),
    };
    let bigchars = match load_image_from_pak(&paks, "gfx/2d/bigchars") {
        Ok(Some(img)) => img,
        Ok(None) => panic!("expected gfx/2d/bigchars in baseq3 paks"),
        Err(err) => panic!("failed to load gfx/2d/bigchars from pak: {err}"),
    };
    assert!(
        bigchars.width > 0 && bigchars.height > 0,
        "decoded bigchars has positive dimensions"
    );
    let expected_len = usize::try_from(bigchars.width)
        .ok()
        .and_then(|w| usize::try_from(bigchars.height).ok().map(|h| w * h * 4));
    assert_eq!(
        Some(bigchars.rgba.len()),
        expected_len,
        "decoded bigchars RGBA byte length matches dimensions"
    );

    let missing = match load_image_from_pak(&paks, "textures/does_not_exist_12345") {
        Ok(res) => res,
        Err(err) => panic!("unexpected error for missing texture: {err}"),
    };
    assert!(missing.is_none(), "missing texture returns Ok(None)");

    let mut fs = FileSystem::new(basedir);
    fs.add_search_path(basedir);
    let from_fs = match load_image_from_fs(&fs, "gfx/2d/bigchars.tga") {
        Ok(res) => res,
        Err(err) => panic!("failed to load gfx/2d/bigchars.tga from fs: {err}"),
    };
    assert_eq!(
        from_fs,
        Some(bigchars),
        "FileSystem and PakSet decode identical bigchars image"
    );
}

#[test]
fn skybox_faces_and_cloud_mesh_geometry() {
    let box_size = 512.0;
    let faces = SkyBoxFace::build_all(box_size);
    for (axis, face) in faces.iter().enumerate() {
        assert_eq!(face.axis, axis, "face axis index matches");
        assert_eq!(
            face.tex_index, SKY_TEX_ORDER[axis],
            "face tex_index matches Q3 sky_texorder"
        );
        for corner in &face.corners {
            let max_coord = corner.xyz.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            assert!(
                (max_coord - box_size).abs() < 1e-4,
                "skybox corner lies on cube of radius {box_size}"
            );
            assert!(
                (0.0..=1.0).contains(&corner.st[0]) && (0.0..=1.0).contains(&corner.st[1]),
                "skybox UV in [0, 1]"
            );
        }
    }

    let cloud_coords = calc_cloud_tex_coords(128.0);
    for face in &cloud_coords {
        for row in face {
            for uv in row {
                assert!(
                    uv[0].is_finite() && uv[1].is_finite(),
                    "cloud tex coords must be finite"
                );
                assert!(
                    (0.0..=std::f32::consts::PI + 1e-4).contains(&uv[0])
                        && (0.0..=std::f32::consts::PI + 1e-4).contains(&uv[1]),
                    "cloud tex coords are valid acos angles in [0, pi]"
                );
            }
        }
    }

    let mesh =
        SkyCloudMesh::build_cloud_mesh(128.0, box_size, [-1.0; 6], [1.0; 6], [-1.0; 6], [1.0; 6]);
    let verts_per_face = (SKY_SUBDIVISIONS + 1) * (SKY_SUBDIVISIONS + 1);
    let tris_per_face = SKY_SUBDIVISIONS * SKY_SUBDIVISIONS * 2;
    assert_eq!(
        mesh.vertices.len(),
        5 * verts_per_face,
        "5 non-bottom faces with (8+1)^2 vertices each"
    );
    assert_eq!(
        mesh.indices.len(),
        5 * tris_per_face * 3,
        "5 non-bottom faces with 8*8*2 triangles each"
    );
    let vcount = u32::try_from(mesh.vertices.len()).unwrap_or(0);
    assert!(
        mesh.indices.iter().all(|&idx| idx < vcount),
        "all cloud mesh indices in bounds"
    );

    let empty =
        SkyCloudMesh::build_cloud_mesh(128.0, box_size, [1.0; 6], [-1.0; 6], [1.0; 6], [-1.0; 6]);
    assert!(
        empty.vertices.is_empty() && empty.indices.is_empty(),
        "inverted sky bounds produce empty cloud mesh"
    );
}
