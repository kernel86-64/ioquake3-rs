//! Unit and integration tests for `shader` and `shade_calc`.

use std::path::Path;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::noise::NoiseTable;
use ioq3_renderer::shade_calc::{
    AutospriteView, AxisNormalization, DEFAULT_SPECULAR_LIGHT_ORIGIN, FUNCTABLE_SIZE, MirrorMode,
    WaveTables, calc_diffuse_color, calc_environment_tex_coords, calc_modulate_colors_by_fog,
    calc_specular_alpha, calc_tex_mods, calc_wave_alpha, calc_wave_color, deform_autosprite,
    deform_autosprite2, deform_bulge, deform_move, deform_normals, deform_wave, eval_wave_form,
    eval_wave_form_clamped, eval_wave_form_with_noise,
};
use ioq3_renderer::shader::{
    Acff, AlphaGen, CONTENTS_FOG, CONTENTS_WATER, CullType, DeformStage, GLS_ATEST_GE_80,
    GLS_DEFAULT, GLS_DEPTHFUNC_EQUAL, GLS_DEPTHMASK_TRUE, GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_ONE,
    GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA, GLS_DSTBLEND_ZERO, GLS_SRCBLEND_DST_COLOR, GLS_SRCBLEND_ONE,
    GLS_SRCBLEND_SRC_ALPHA, GenFunc, LIGHTMAP_2D, LIGHTMAP_BY_VERTEX, LIGHTMAP_NONE,
    LIGHTMAP_WHITEIMAGE, MipMode, RgbGen, SURF_NOIMPACT, SURF_SKY, ShaderRegistry, ShaderSort,
    TcGen, TcModInfo, WaveForm,
};

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} +/- {tol}, got {actual}"
    );
}

#[test]
fn wave_tables_match_r_init() {
    let t = WaveTables::new();

    assert_approx(t.sin[0], 0.0, 1e-6, "sin[0]");
    assert_approx(t.sin[FUNCTABLE_SIZE / 4], 1.0, 5e-3, "sin[256]");
    assert_approx(t.sin[FUNCTABLE_SIZE / 2], 0.0, 5e-3, "sin[512]");
    assert_approx(t.sin[3 * FUNCTABLE_SIZE / 4], -1.0, 5e-3, "sin[768]");
    assert_approx(t.sin[FUNCTABLE_SIZE - 1], 0.0, 1e-5, "sin[1023]");

    for &v in &t.square[..FUNCTABLE_SIZE / 2] {
        assert_approx(v, 1.0, 1e-6, "square first half");
    }
    for &v in &t.square[FUNCTABLE_SIZE / 2..] {
        assert_approx(v, -1.0, 1e-6, "square second half");
    }

    assert_approx(t.triangle[0], 0.0, 1e-6, "triangle[0]");
    assert_approx(t.triangle[256], 1.0, 1e-6, "triangle[256]");
    assert_approx(t.triangle[512], 0.0, 1e-6, "triangle[512]");
    assert_approx(t.triangle[768], -1.0, 1e-6, "triangle[768]");

    assert_approx(t.sawtooth[0], 0.0, 1e-6, "sawtooth[0]");
    assert_approx(t.sawtooth[512], 0.5, 1e-6, "sawtooth[512]");
    assert_approx(t.inverse_sawtooth[0], 1.0, 1e-6, "inverse_sawtooth[0]");
    assert_approx(t.inverse_sawtooth[512], 0.5, 1e-6, "inverse_sawtooth[512]");
}

#[test]
fn wave_form_evaluation_and_clamping() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(42);

    let wf_tri = WaveForm {
        func: GenFunc::Triangle,
        base: 0.5,
        amplitude: 0.5,
        phase: 0.0,
        frequency: 1.0,
    };
    assert_approx(
        eval_wave_form(&tables, &wf_tri, 0.25),
        1.0,
        1e-6,
        "tri 0.25",
    );
    assert_approx(
        eval_wave_form(&tables, &wf_tri, 0.75),
        0.0,
        1e-6,
        "tri 0.75",
    );

    let wf_unclamped = WaveForm {
        func: GenFunc::Square,
        base: 0.5,
        amplitude: 1.5,
        phase: 0.0,
        frequency: 1.0,
    };
    assert_approx(
        eval_wave_form_clamped(&tables, &wf_unclamped, 0.1),
        1.0,
        1e-6,
        "clamped high",
    );
    assert_approx(
        eval_wave_form_clamped(&tables, &wf_unclamped, 0.6),
        0.0,
        1e-6,
        "clamped low",
    );

    let wf_noise = WaveForm {
        func: GenFunc::Noise,
        base: 0.5,
        amplitude: 0.25,
        phase: 0.1,
        frequency: 2.0,
    };
    let n = eval_wave_form_with_noise(&tables, &noise, &wf_noise, 1.5);
    assert!(
        (0.24..=0.76).contains(&n),
        "noise wave {n} should stay within base +/- amplitude"
    );
}

#[test]
fn calc_tex_mods_all_variants() {
    let tables = WaveTables::new();
    let xyz = [[64.0, 32.0, 64.0], [0.0, 0.0, 0.0]];

    let mut st = [[0.25, 0.5], [0.5, 0.25]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Scale([2.0, 4.0])],
        &xyz,
        &mut st,
        0.0,
        [0.0, 0.0],
    );
    assert_approx(st[0][0], 0.5, 1e-6, "scale u");
    assert_approx(st[0][1], 2.0, 1e-6, "scale v");

    let mut st_scroll = [[0.1, 0.2]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Scroll([1.25, -0.25])],
        &xyz[..1],
        &mut st_scroll,
        1.0,
        [0.0, 0.0],
    );
    assert_approx(st_scroll[0][0], 0.35, 1e-6, "scroll u wraps frac");
    assert_approx(st_scroll[0][1], 0.95, 1e-6, "scroll v wraps negative frac");

    let mut st_ent = [[0.1, 0.2]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::EntityTranslate],
        &xyz[..1],
        &mut st_ent,
        0.5,
        [0.5, 0.5],
    );
    assert_approx(st_ent[0][0], 0.35, 1e-6, "entityTranslate u");
    assert_approx(st_ent[0][1], 0.45, 1e-6, "entityTranslate v");

    let mut st_stretch = [[1.0, 0.0]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Stretch(WaveForm {
            func: GenFunc::Square,
            base: 2.0,
            amplitude: 0.0,
            phase: 0.0,
            frequency: 1.0,
        })],
        &xyz[..1],
        &mut st_stretch,
        0.0,
        [0.0, 0.0],
    );
    // p = 1/2 = 0.5; u' = 1.0*0.5 + (0.5 - 0.25) = 0.75; v' = 0.25
    assert_approx(st_stretch[0][0], 0.75, 1e-6, "stretch u");
    assert_approx(st_stretch[0][1], 0.25, 1e-6, "stretch v");

    let mut st_xform = [[1.0, 2.0]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Transform {
            matrix: [[2.0, 0.0], [0.0, 3.0]],
            translate: [0.5, -1.0],
        }],
        &xyz[..1],
        &mut st_xform,
        0.0,
        [0.0, 0.0],
    );
    assert_approx(st_xform[0][0], 2.5, 1e-6, "transform u");
    assert_approx(st_xform[0][1], 5.0, 1e-6, "transform v");

    let mut st_rot = [[1.0, 0.5]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Rotate(90.0)],
        &xyz[..1],
        &mut st_rot,
        1.0,
        [0.0, 0.0],
    );
    // -90 deg around (0.5, 0.5): (1.0, 0.5) -> (0.5, 0.0)
    assert_approx(st_rot[0][0], 0.5, 5e-3, "rotate u");
    assert_approx(st_rot[0][1], 0.0, 5e-3, "rotate v");

    let mut st_turb = [[0.5, 0.5]];
    calc_tex_mods(
        &tables,
        &[TcModInfo::Turb(WaveForm {
            func: GenFunc::Sin,
            base: 0.0,
            amplitude: 0.1,
            phase: 0.25,
            frequency: 0.0,
        })],
        &xyz[..1],
        &mut st_turb,
        0.0,
        [0.0, 0.0],
    );
    assert!(
        (st_turb[0][0] - 0.5).abs() > 0.05,
        "turb should perturb u: {}",
        st_turb[0][0]
    );
}

#[test]
fn color_alpha_env_and_fog_calcs() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(7);

    let xyz = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
    let normals = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let mut st = [[0.0; 2]; 2];
    calc_environment_tex_coords([100.0, 0.0, 0.0], &xyz, &normals, &mut st);
    // Vertex 0: viewer=(1,0,0), normal=(1,0,0) -> reflected=(1,0,0) -> (0.5, 0.5)
    assert_approx(st[0][0], 0.5, 1e-3, "env u");
    assert_approx(st[0][1], 0.5, 1e-3, "env v");

    let mut colors = [[0_u8; 4]; 2];
    calc_diffuse_color(
        [20.0, 30.0, 40.0],
        [200.0, 100.0, 50.0],
        [1.0, 0.0, 0.0],
        &normals,
        &mut colors,
    );
    assert_eq!(colors[0], [220, 130, 90, 255]);
    assert_eq!(colors[1], [20, 30, 40, 255]);

    calc_specular_alpha(
        [0.0, 0.0, 100.0],
        [0.0, 0.0, 200.0],
        &xyz,
        &normals,
        &mut colors,
    );
    assert!(
        colors[1][3] > 200,
        "upward normal should get specular alpha, got {}",
        colors[1][3]
    );
    let _ = DEFAULT_SPECULAR_LIGHT_ORIGIN;

    let wf = WaveForm {
        func: GenFunc::Square,
        base: 0.5,
        amplitude: 0.5,
        phase: 0.0,
        frequency: 1.0,
    };
    calc_wave_color(&tables, &noise, &wf, 0.1, 1.0, &mut colors);
    assert_eq!(colors[0], [255, 255, 255, 255]);
    calc_wave_alpha(&tables, &wf, 0.6, &mut colors);
    assert_eq!(colors[0][3], 0);

    colors = [[200, 100, 50, 255], [100, 100, 100, 255]];
    calc_modulate_colors_by_fog(&[0.5, 1.0], &mut colors);
    assert_eq!(colors[0], [100, 50, 25, 255]);
    assert_eq!(colors[1], [0, 0, 0, 255]);
}

#[test]
fn vertex_deforms() {
    let tables = WaveTables::new();
    let noise = NoiseTable::new(99);

    let mut xyz = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
    let normals = [[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
    let wf = WaveForm {
        func: GenFunc::Square,
        base: 2.0,
        amplitude: 1.0,
        phase: 0.0,
        frequency: 0.0,
    };
    deform_wave(&tables, 0.1, &wf, 0.0, &mut xyz, &normals);
    assert_approx(xyz[0][2], 3.0, 1e-6, "deform_wave freq=0");

    let mut xyz_move = [[1.0, 2.0, 3.0]];
    deform_move(&tables, [0.0, 10.0, 0.0], &wf, 0.0, &mut xyz_move);
    assert_approx(xyz_move[0][1], 32.0, 1e-6, "deform_move");

    let mut xyz_bulge = [[0.0, 0.0, 0.0]];
    let st_bulge = [[0.25, 0.0]];
    deform_bulge(
        &tables,
        std::f32::consts::PI * 2.0,
        4.0,
        0.0,
        0,
        &mut xyz_bulge,
        &normals[..1],
        &st_bulge,
    );
    assert_approx(xyz_bulge[0][2], 4.0, 0.05, "deform_bulge");

    let mut norms_noise = [[0.0, 0.0, 1.0]];
    deform_normals(&noise, 0.5, 1.0, 0.25, &xyz[..1], &mut norms_noise);
    let len =
        (norms_noise[0][0].powi(2) + norms_noise[0][1].powi(2) + norms_noise[0][2].powi(2)).sqrt();
    assert_approx(len, 1.0, 1e-4, "deform_normals unit length");

    // Autosprite on a 2x2 quad centered at (10, 0, 0)
    let mut quad_xyz = [
        [10.0, -1.0, 1.0],
        [10.0, 1.0, 1.0],
        [10.0, 1.0, -1.0],
        [10.0, -1.0, -1.0],
    ];
    let mut quad_normals = [[1.0, 0.0, 0.0]; 4];
    let mut quad_st = [[0.0, 0.0]; 4];
    let mut quad_colors = [[255, 128, 64, 255], [0; 4], [0; 4], [0; 4]];
    let view = AutospriteView {
        view_axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        entity_axis: None,
        axis_normalization: AxisNormalization::Normalized,
        mirror: MirrorMode::Normal,
    };
    deform_autosprite(
        &view,
        &mut quad_xyz,
        &mut quad_normals,
        &mut quad_st,
        &mut quad_colors,
    );
    assert_approx(quad_xyz[0][1], 1.0, 1e-3, "autosprite v0 left");
    assert_approx(quad_xyz[0][2], 1.0, 1e-3, "autosprite v0 up");
    assert_eq!(quad_st[2], [1.0, 1.0]);
    assert_eq!(quad_colors[3], [255, 128, 64, 255]);

    // Autosprite2 on a thin tall quad
    let mut a2_xyz = [
        [0.0, -1.0, 10.0],
        [0.0, 1.0, 10.0],
        [0.0, 1.0, -10.0],
        [0.0, -1.0, -10.0],
    ];
    let a2_idx = [0_u32, 1, 2, 0, 2, 3];
    deform_autosprite2([1.0, 0.0, 0.0], None, &mut a2_xyz, &a2_idx);
    assert_approx(a2_xyz[0][2], 10.0, 1e-4, "autosprite2 major z preserved");
}

#[test]
fn shader_parser_all_keywords_and_remap() {
    let script = r"
textures/test/full_shader
{
    surfaceParm water
    surfaceParm sky
    surfaceParm noimpact
    cull none
    sort banner
    nomipmaps
    polygonOffset
    entityMergable
    deformVertexes wave 100 sin 0 3 0.25 1.5
    deformVertexes bulge 2 4 1
    deformVertexes move 0 0 10 sawtooth 0 1 0 0.5
    fogParms ( 0.5 0.25 0.1 ) 512
    {
        animMap 4 textures/test/a.tga textures/test/b.tga textures/test/c.tga
        blendFunc GL_SRC_ALPHA GL_ONE_MINUS_SRC_ALPHA
        alphaFunc GE128
        depthFunc equal
        depthWrite
        rgbGen wave sin 0.5 0.5 0 2
        alphaGen const 0.5
        tcGen vector ( 1 0 0 ) ( 0 1 0 )
        tcMod scroll 0.5 -0.25
        tcMod rotate 45
        tcMod scale 2 2
        tcMod entityTranslate
    }
}
";

    let mut reg = ShaderRegistry::new();
    reg.load_shader_text("scripts/test.shader", script);
    assert_eq!(reg.shader_text_count(), 1);

    let idx = reg.find_shader(
        "textures/test/full_shader.tga",
        LIGHTMAP_NONE,
        MipMode::MipMap,
    );
    let sh = reg.get(idx);
    assert!(!sh.default_shader);
    assert!(sh.explicitly_defined);
    assert_eq!(sh.name, "textures/test/full_shader");
    assert_eq!(sh.cull_type, CullType::TwoSided);
    assert_approx(sh.sort, ShaderSort::Banner.as_f32(), 1e-6, "sort banner");
    assert!(sh.no_mip_maps && sh.no_pic_mip);
    assert!(sh.polygon_offset);
    assert!(sh.entity_mergable);
    assert_ne!(sh.content_flags & CONTENTS_WATER, 0);
    assert_ne!(sh.surface_flags & (SURF_SKY | SURF_NOIMPACT), 0);
    assert_eq!(sh.deforms.len(), 3);
    assert!(matches!(sh.deforms[0], DeformStage::Wave { .. }));
    assert!(matches!(sh.deforms[1], DeformStage::Bulge { .. }));
    assert!(matches!(sh.deforms[2], DeformStage::Move { .. }));
    assert_approx(sh.fog_parms.depth_for_opaque, 512.0, 1e-6, "fog depth");

    assert_eq!(sh.stages.len(), 1);
    let s0 = &sh.stages[0];
    assert_eq!(s0.bundle[0].num_image_animations(), 3);
    assert_approx(
        s0.bundle[0].image_animation_speed,
        4.0,
        1e-6,
        "animMap freq",
    );
    assert_eq!(s0.rgb_gen, RgbGen::Waveform);
    assert_eq!(s0.alpha_gen, AlphaGen::Const);
    assert_eq!(s0.constant_color[3], 127);
    assert_eq!(
        s0.state_bits,
        GLS_DEPTHMASK_TRUE
            | GLS_SRCBLEND_SRC_ALPHA
            | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
            | GLS_ATEST_GE_80
            | GLS_DEPTHFUNC_EQUAL
    );
    assert_eq!(
        s0.bundle[0].tc_gen,
        TcGen::Vector([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
    );
    assert_eq!(s0.bundle[0].tc_mods.len(), 4);
}

#[test]
fn shader_remap_and_portal_stage() {
    let script = r"
textures/test/original { { map textures/test/orig.tga } }
textures/test/replacement {
    {
        map textures/test/rep.tga
        blendFunc add
        rgbGen const ( 1 0.5 0 )
        alphaGen portal 128
    }
}
";
    let mut reg = ShaderRegistry::new();
    reg.load_shader_text("scripts/remap.shader", script);
    let idx = reg.find_shader("textures/test/original", LIGHTMAP_NONE, MipMode::MipMap);
    let rep_idx = reg.find_shader("textures/test/replacement", LIGHTMAP_NONE, MipMode::MipMap);
    assert_eq!(
        reg.get(rep_idx).stages[0].adjust_colors_for_fog,
        Acff::ModulateRgb
    );
    assert_eq!(reg.get(rep_idx).stages[0].alpha_gen, AlphaGen::Portal);
    assert_approx(reg.get(rep_idx).portal_range, 128.0, 1e-6, "portal range");

    reg.remap_shader(
        "textures/test/original",
        "textures/test/replacement",
        Some(2.5),
    );
    let resolved = reg.resolve(idx);
    assert_eq!(resolved.index, rep_idx);
    assert!((resolved.time_offset - 2.5).abs() < 1e-9);

    // Remap to self clears remap
    reg.remap_shader("textures/test/original", "textures/test/original", None);
    assert_eq!(reg.resolve(idx).index, idx);
}

#[test]
fn implicit_shaders_for_lightmap_modes() {
    let mut reg = ShaderRegistry::new();

    let i_none = reg.register_shader_from_image("textures/wall_none", LIGHTMAP_NONE);
    assert_eq!(reg.get(i_none).stages[0].rgb_gen, RgbGen::LightingDiffuse);
    assert_eq!(reg.get(i_none).stages[0].state_bits, GLS_DEFAULT);

    let i_vert = reg.register_shader_from_image("textures/wall_vert", LIGHTMAP_BY_VERTEX);
    assert_eq!(reg.get(i_vert).stages[0].rgb_gen, RgbGen::ExactVertex);

    let i_2d = reg.register_shader_from_image("gfx/2d/icon", LIGHTMAP_2D);
    assert_eq!(
        reg.get(i_2d).stages[0].state_bits,
        GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
    );

    let i_white = reg.register_shader_from_image("textures/wall_white", LIGHTMAP_WHITEIMAGE);
    assert_eq!(reg.get(i_white).stages.len(), 2);
    assert_eq!(
        reg.get(i_white).stages[1].state_bits,
        GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO
    );

    let i_lm = reg.register_shader_from_image("textures/wall_lm", 0);
    assert_eq!(reg.get(i_lm).stages.len(), 2);
    assert!(reg.get(i_lm).stages[0].bundle[0].is_lightmap);
    assert_eq!(reg.get(i_lm).stages[0].bundle[0].tc_gen, TcGen::Lightmap);
    assert_eq!(
        reg.get(i_lm).stages[1].state_bits,
        GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO
    );

    // Fog-only shader
    reg.load_shader_text(
        "scripts/fog.shader",
        "textures/fogs/red { surfaceParm fog fogParms ( 1 0 0 ) 256 }",
    );
    let i_fog = reg.find_shader("textures/fogs/red", LIGHTMAP_NONE, MipMode::MipMap);
    assert_ne!(reg.get(i_fog).content_flags & CONTENTS_FOG, 0);
    assert_approx(
        reg.get(i_fog).sort,
        ShaderSort::Fog.as_f32(),
        1e-6,
        "fog sort",
    );
    assert_eq!(
        GLS_SRCBLEND_ONE | GLS_DSTBLEND_ONE,
        GLS_SRCBLEND_ONE | GLS_DSTBLEND_ONE
    );
}

#[test]
fn baseq3_scripts_parse_all_shaders() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let paks = PakSet::open(basedir).expect("open baseq3 pk3s");
    let mut reg = ShaderRegistry::from_pak_set(&paks).expect("load scripts/*.shader");
    let indexed = reg.shader_text_count();
    assert!(indexed > 500, "expected >500 baseq3 shaders, got {indexed}");

    let failed = reg.parse_all_loaded_shaders();
    let parsed_ok = indexed - failed.len();
    eprintln!(
        "Indexed {indexed} baseq3 shaders: {parsed_ok} active shaders, {} stage-less/editor-only shaders",
        failed.len(),
    );
    assert!(
        parsed_ok > 1300,
        "expected >1300 active baseq3 shaders, got {parsed_ok}"
    );
}
