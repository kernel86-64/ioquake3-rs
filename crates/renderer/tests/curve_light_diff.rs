#![cfg(all(target_os = "linux", target_endian = "little"))]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use ioq3_qcommon::pak::PakSet;
use ioq3_renderer::curve::{
    DEFAULT_LOD_CURVE_ERROR, DEFAULT_SUBDIVISIONS, DrawVert, SurfaceGridMesh, grid_insert_column,
    grid_insert_row, lod_error_for_distance, lod_error_for_volume, subdivide_patch_to_grid,
    subdivide_patch_to_grid_with_subdivisions, tessellate_grid_at_lod,
};
use ioq3_renderer::light::{
    DLight, EntityLight, LightGrid, LightingParams, dlight_surface_mask, lat_lng_to_normal,
    setup_entity_lighting, transform_dlights,
};
use ioq3_renderer::{RDF_NOWORLDMODEL, RF_LIGHTING_ORIGIN, RF_MINLIGHT, RefEntity};

const ASSET_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn compile_c_ref() -> PathBuf {
    static BIN_PATH: OnceLock<PathBuf> = OnceLock::new();
    BIN_PATH.get_or_init(compile_c_ref_once).clone()
}

fn compile_c_ref_once() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| {
            panic!(
                "failed to resolve repo root from {}",
                manifest_dir.display()
            )
        });

    let temp_dir =
        std::env::temp_dir().join(format!("ioq3_curve_light_ref_{}", std::process::id()));
    if let Err(err) = fs::create_dir_all(&temp_dir) {
        panic!("failed to create temp dir {}: {err}", temp_dir.display());
    }

    let gl_stub = r"
#include <stddef.h>
typedef unsigned int GLuint;
typedef unsigned char GLboolean;
typedef int GLint;
typedef unsigned int GLenum;
typedef float GLfloat;
typedef double GLdouble;
typedef int GLsizei;
typedef unsigned int GLbitfield;
typedef float GLclampf;
typedef double GLclampd;
typedef void GLvoid;
typedef unsigned char GLubyte;
typedef signed char GLbyte;
typedef short GLshort;
typedef unsigned short GLushort;
typedef ptrdiff_t GLsizeiptr;
typedef ptrdiff_t GLintptr;
typedef char GLchar;
#define APIENTRY
#define APIENTRYP *
";
    let stub_path = temp_dir.join("SDL_opengl.h");
    if let Err(err) = fs::write(&stub_path, gl_stub) {
        panic!("failed to write SDL_opengl.h stub: {err}");
    }

    let bin_path = temp_dir.join("curve_light_ref");
    let status = Command::new("cc")
        .arg("-O2")
        .arg("-I")
        .arg(&temp_dir)
        .arg("-I")
        .arg(repo_root.join("code/qcommon"))
        .arg("-I")
        .arg(repo_root.join("code/renderercommon"))
        .arg("-I")
        .arg(repo_root.join("code/renderergl1"))
        .arg(manifest_dir.join("tests/curve_light_ref.c"))
        .arg(repo_root.join("code/renderergl1/tr_curve.c"))
        .arg(repo_root.join("code/renderergl1/tr_light.c"))
        .arg(repo_root.join("code/qcommon/q_math.c"))
        .arg("-lm")
        .arg("-o")
        .arg(&bin_path)
        .status()
        .unwrap_or_else(|err| panic!("failed to invoke cc: {err}"));

    assert!(status.success(), "cc failed with status {status}");
    bin_path
}

fn run_c_ref(bin_path: &Path, input: &str) -> String {
    let mut child = Command::new(bin_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|err| panic!("failed to spawn {}: {err}", bin_path.display()));

    let stdin = child.stdin.take();
    let input_bytes = input.as_bytes();
    let output = std::thread::scope(|scope| {
        if let Some(mut stdin) = stdin {
            scope.spawn(move || {
                if let Err(err) = stdin.write_all(input_bytes) {
                    panic!("failed to write stdin to C ref: {err}");
                }
            });
        }
        child
            .wait_with_output()
            .unwrap_or_else(|err| panic!("failed to wait on C ref: {err}"))
    });
    assert!(
        output.status.success(),
        "C ref exited with status {}",
        output.status
    );
    String::from_utf8(output.stdout).unwrap_or_else(|err| panic!("invalid UTF-8 from C ref: {err}"))
}

fn parse_hex_f32(tok: &str) -> f32 {
    let bits =
        u32::from_str_radix(tok, 16).unwrap_or_else(|err| panic!("invalid hex f32 '{tok}': {err}"));
    f32::from_bits(bits)
}

fn parse_usize(tok: &str) -> usize {
    tok.parse::<usize>()
        .unwrap_or_else(|err| panic!("invalid usize '{tok}': {err}"))
}

fn parse_u8(tok: &str) -> u8 {
    tok.parse::<u8>()
        .unwrap_or_else(|err| panic!("invalid u8 '{tok}': {err}"))
}

fn push_hex_f32(buf: &mut String, val: f32) {
    use std::fmt::Write as _;
    let _ = write!(buf, "{:08x}", val.to_bits());
}

fn append_subdiv_cmd(
    buf: &mut String,
    width: usize,
    height: usize,
    points: &[DrawVert],
    subdiv: f32,
) {
    use std::fmt::Write as _;
    let _ = write!(buf, "SUBDIV {width} {height} ");
    push_hex_f32(buf, subdiv);
    buf.push('\n');
    for v in points.iter().take(width * height) {
        for f in [
            v.xyz[0],
            v.xyz[1],
            v.xyz[2],
            v.st[0],
            v.st[1],
            v.lightmap[0],
            v.lightmap[1],
            v.normal[0],
            v.normal[1],
            v.normal[2],
        ] {
            push_hex_f32(buf, f);
            buf.push(' ');
        }
        let _ = writeln!(
            buf,
            "{} {} {} {}",
            v.color[0], v.color[1], v.color[2], v.color[3]
        );
    }
}

fn parse_c_grid<'a, I>(tokens: &mut I) -> SurfaceGridMesh
where
    I: Iterator<Item = &'a str>,
{
    let next_tok = |it: &mut I| -> &'a str {
        it.next()
            .unwrap_or_else(|| panic!("unexpected EOF in C ref output"))
    };
    let width = parse_usize(next_tok(tokens));
    let height = parse_usize(next_tok(tokens));
    let lod_origin = [
        parse_hex_f32(next_tok(tokens)),
        parse_hex_f32(next_tok(tokens)),
        parse_hex_f32(next_tok(tokens)),
    ];
    let lod_radius = parse_hex_f32(next_tok(tokens));

    let width_lod_error: Vec<f32> = (0..width)
        .map(|_| parse_hex_f32(next_tok(tokens)))
        .collect();
    let height_lod_error: Vec<f32> = (0..height)
        .map(|_| parse_hex_f32(next_tok(tokens)))
        .collect();

    let mut verts = Vec::with_capacity(width * height);
    for _ in 0..(width * height) {
        verts.push(DrawVert {
            xyz: [
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
            ],
            st: [
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
            ],
            lightmap: [
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
            ],
            normal: [
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
                parse_hex_f32(next_tok(tokens)),
            ],
            color: [
                parse_u8(next_tok(tokens)),
                parse_u8(next_tok(tokens)),
                parse_u8(next_tok(tokens)),
                parse_u8(next_tok(tokens)),
            ],
        });
    }

    SurfaceGridMesh {
        width,
        height,
        verts,
        width_lod_error,
        height_lod_error,
        lod_origin,
        lod_radius,
    }
}

fn assert_approx_f32(a: f32, b: f32, tol: f32, label: &str) {
    let diff = (a - b).abs();
    assert!(
        diff <= tol,
        "{label}: rust={a} c={b} diff={diff} > tol={tol}"
    );
}

fn assert_grid_matches(rust: &SurfaceGridMesh, c: &SurfaceGridMesh, case_name: &str) {
    assert_eq!(rust.width, c.width, "{case_name}: width mismatch");
    assert_eq!(rust.height, c.height, "{case_name}: height mismatch");
    for i in 0..3 {
        assert_approx_f32(
            rust.lod_origin[i],
            c.lod_origin[i],
            1e-4,
            &format!("{case_name}: lod_origin[{i}]"),
        );
    }
    assert_approx_f32(
        rust.lod_radius,
        c.lod_radius,
        1e-4,
        &format!("{case_name}: lod_radius"),
    );
    for (i, (&r, &ce)) in rust
        .width_lod_error
        .iter()
        .zip(c.width_lod_error.iter())
        .enumerate()
    {
        assert_approx_f32(r, ce, 1e-4, &format!("{case_name}: width_lod_error[{i}]"));
    }
    for (i, (&r, &ce)) in rust
        .height_lod_error
        .iter()
        .zip(c.height_lod_error.iter())
        .enumerate()
    {
        assert_approx_f32(r, ce, 1e-4, &format!("{case_name}: height_lod_error[{i}]"));
    }
    for (i, (rv, cv)) in rust.verts.iter().zip(c.verts.iter()).enumerate() {
        for j in 0..3 {
            assert_approx_f32(
                rv.xyz[j],
                cv.xyz[j],
                1e-4,
                &format!("{case_name}: vert[{i}].xyz[{j}]"),
            );
            assert_approx_f32(
                rv.normal[j],
                cv.normal[j],
                1e-4,
                &format!("{case_name}: vert[{i}].normal[{j}]"),
            );
        }
        for j in 0..2 {
            assert_approx_f32(
                rv.st[j],
                cv.st[j],
                1e-5,
                &format!("{case_name}: vert[{i}].st[{j}]"),
            );
            assert_approx_f32(
                rv.lightmap[j],
                cv.lightmap[j],
                1e-5,
                &format!("{case_name}: vert[{i}].lightmap[{j}]"),
            );
        }
        assert_eq!(rv.color, cv.color, "{case_name}: vert[{i}].color");
    }
}

fn make_patch(width: usize, height: usize, arch_height: f32, twist: f32) -> Vec<DrawVert> {
    let mut pts = Vec::with_capacity(width * height);
    for j in 0..height {
        for i in 0..width {
            let u = f32::from(u16::try_from(i).unwrap_or(0));
            let v = f32::from(u16::try_from(j).unwrap_or(0));
            let mid_u = (f32::from(u16::try_from(width - 1).unwrap_or(1))) * 0.5;
            let z = arch_height * (1.0 - ((u - mid_u) / mid_u.max(1.0)).powi(2))
                + twist * ((v * 0.7).sin());
            pts.push(DrawVert {
                xyz: [u * 64.0, v * 64.0, z],
                st: [u * 0.25, v * 0.25],
                lightmap: [u * 0.125, v * 0.125],
                normal: [0.0, 0.0, 1.0],
                color: [
                    u8::try_from((i * 37 + j * 13) % 255).unwrap_or(0),
                    u8::try_from((i * 19 + j * 41) % 255).unwrap_or(0),
                    u8::try_from((i * 53 + j * 7) % 255).unwrap_or(0),
                    255,
                ],
            });
        }
    }
    pts
}

#[test]
fn curve_subdivide_and_lod_matches_c() {
    let bin = compile_c_ref();
    let cases = [
        (
            "flat_3x3",
            3_usize,
            3_usize,
            0.0_f32,
            0.0_f32,
            DEFAULT_SUBDIVISIONS,
        ),
        ("arch_3x3", 3, 3, 48.0, 0.0, DEFAULT_SUBDIVISIONS),
        ("arch_3x5", 3, 5, 64.0, 16.0, DEFAULT_SUBDIVISIONS),
        ("arch_5x3", 5, 3, 64.0, 12.0, DEFAULT_SUBDIVISIONS),
        ("dome_5x5", 5, 5, 96.0, 24.0, DEFAULT_SUBDIVISIONS),
        ("tall_3x7", 3, 7, 32.0, 40.0, DEFAULT_SUBDIVISIONS),
        ("wide_7x5", 7, 5, 80.0, 20.0, 2.0),
        ("large_9x9", 9, 9, 128.0, 32.0, DEFAULT_SUBDIVISIONS),
    ];

    let mut input = String::new();
    let mut patches = Vec::new();
    for &(name, w, h, arch, twist, subdiv) in &cases {
        let pts = make_patch(w, h, arch, twist);
        append_subdiv_cmd(&mut input, w, h, &pts, subdiv);
        patches.push((name, w, h, pts, subdiv));
    }

    let output = run_c_ref(&bin, &input);
    let mut tokens = output.split_whitespace();

    for (name, w, h, pts, subdiv) in patches {
        let c_grid = parse_c_grid(&mut tokens);
        let r_grid = if (subdiv - DEFAULT_SUBDIVISIONS).abs() < f32::EPSILON {
            subdivide_patch_to_grid(w, h, &pts)
        } else {
            subdivide_patch_to_grid_with_subdivisions(w, h, &pts, subdiv)
        };
        assert_grid_matches(&r_grid, &c_grid, name);

        // Verify LOD error and tessellation produce valid triangles.
        let err_close = lod_error_for_distance(100.0, r_grid.lod_radius, DEFAULT_LOD_CURVE_ERROR);
        let err_far = lod_error_for_distance(2000.0, r_grid.lod_radius, DEFAULT_LOD_CURVE_ERROR);
        assert!(
            err_close >= err_far,
            "{name}: closer LOD error should be >= far"
        );

        let (v_close, i_close) = tessellate_grid_at_lod(&r_grid, err_close);
        let (v_far, i_far) = tessellate_grid_at_lod(&r_grid, err_far);
        assert!(
            !v_close.is_empty() && !i_close.is_empty(),
            "{name}: close tessellation empty"
        );
        assert!(
            !v_far.is_empty() && !i_far.is_empty(),
            "{name}: far tessellation empty"
        );
        assert!(
            i_close.len() >= i_far.len(),
            "{name}: close tessellation should have >= triangles than far"
        );
        assert!(
            i_close
                .iter()
                .all(|&idx| usize::try_from(idx).unwrap_or(usize::MAX) < v_close.len()),
            "{name}: out-of-bounds index in close tessellation"
        );
    }

    let vol_err = lod_error_for_volume(
        [100.0, 0.0, 0.0],
        32.0,
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        DEFAULT_LOD_CURVE_ERROR,
    );
    assert_approx_f32(vol_err, 250.0 / 68.0, 1e-5, "lod_error_for_volume");

    // Verify grid_insert_column / grid_insert_row preserve valid meshes.
    let base_grid = subdivide_patch_to_grid(3, 3, &make_patch(3, 3, 48.0, 0.0));
    if base_grid.width >= 2 && base_grid.height >= 2 {
        let with_col = grid_insert_column(&base_grid, 1, 1, [32.0, 32.0, 50.0], 0.5);
        assert!(with_col.is_some(), "grid_insert_column failed");
        let with_row = grid_insert_row(&base_grid, 1, 1, [32.0, 32.0, 50.0], 0.5);
        assert!(with_row.is_some(), "grid_insert_row failed");
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "single differential test comparing LightGrid and entity lighting against C reference"
)]
#[test]
fn lightgrid_and_entity_lighting_matches_c() {
    use std::fmt::Write as _;

    let bin = compile_c_ref();
    let world_mins = [-64.0_f32, -64.0, -128.0];
    let world_maxs = [192.0_f32, 192.0, 256.0];
    let grid_size = [64.0_f32, 64.0, 128.0];
    // Bounds: x in [-64, 192] -> 5; y in [-64, 192] -> 5; z in [-128, 256] -> 4 => 100 cells.
    let nx = 5_usize;
    let ny = 5_usize;
    let nz = 4_usize;

    let mut lump = Vec::with_capacity(nx * ny * nz * 8);
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                let in_wall = x == 2 && y == 2 && z == 1;
                if in_wall {
                    lump.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
                } else {
                    let r = u8::try_from((x * 40 + y * 15 + 20).min(255)).unwrap_or(255);
                    let g = u8::try_from((y * 45 + z * 25 + 15).min(255)).unwrap_or(255);
                    let b = u8::try_from((z * 50 + x * 10 + 30).min(255)).unwrap_or(255);
                    let dr = r.saturating_add(30);
                    let dg = g.saturating_add(20);
                    let db = b.saturating_add(10);
                    let lng = u8::try_from((x * 37 + z * 53) % 256).unwrap_or(0);
                    let lat = u8::try_from((y * 41 + x * 19) % 256).unwrap_or(0);
                    lump.extend_from_slice(&[r, g, b, dr, dg, db, lng, lat]);
                }
            }
        }
    }

    let grid = LightGrid::from_lump(&lump, world_mins, world_maxs, grid_size)
        .unwrap_or_else(|| panic!("LightGrid::from_lump returned None"));
    assert_eq!(grid.bounds(), [nx, ny, nz]);
    assert_eq!(grid.origin(), [-64.0, -64.0, -128.0]);

    let sample_points = [
        [0.0_f32, 0.0, 0.0],
        [32.0, 32.0, 64.0],
        [-64.0, -64.0, -128.0],
        [192.0, 192.0, 256.0],
        [-200.0, 0.0, 0.0],
        [500.0, 500.0, 500.0],
        [60.0, 60.0, 0.0], // adjacent to wall cell (2,2,1)
        [12.5, 99.25, -45.75],
    ];

    let mut input = String::new();
    let _ = write!(input, "LIGHTGRID {nx} {ny} {nz} ");
    for f in [
        grid.origin()[0],
        grid.origin()[1],
        grid.origin()[2],
        grid_size[0],
        grid_size[1],
        grid_size[2],
        0.6_f32,
        1.0_f32,
    ] {
        push_hex_f32(&mut input, f);
        input.push(' ');
    }
    let _ = writeln!(input, "{}", sample_points.len());
    for byte in &lump {
        let _ = write!(input, "{byte:02x} ");
    }
    input.push('\n');
    for pt in &sample_points {
        for f in pt {
            push_hex_f32(&mut input, *f);
            input.push(' ');
        }
        input.push('\n');
    }

    // Also test setup_entity_lighting cases.
    let dlights = [
        DLight {
            origin: [40.0, 20.0, 10.0],
            color: [1.0, 0.5, 0.25],
            radius: 200.0,
            transformed: [0.0; 3],
        },
        DLight {
            origin: [15.0, 15.0, 15.0],
            color: [0.2, 0.8, 1.0],
            radius: 120.0,
            transformed: [0.0; 3],
        },
    ];

    let ent_cases = [
        (
            "grid_minlight",
            RefEntity {
                renderfx: RF_MINLIGHT,
                origin: [20.0, 30.0, 10.0],
                lighting_origin: [0.0, 0.0, 0.0],
                axis: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                ..RefEntity::default()
            },
            0_i32,
            true,
            &dlights[..],
        ),
        (
            "lighting_origin",
            RefEntity {
                renderfx: RF_LIGHTING_ORIGIN,
                origin: [500.0, 500.0, 500.0],
                lighting_origin: [32.0, 32.0, 64.0],
                ..RefEntity::default()
            },
            0_i32,
            true,
            &dlights[..1],
        ),
        (
            "noworldmodel",
            RefEntity {
                renderfx: 0,
                origin: [10.0, 10.0, 10.0],
                ..RefEntity::default()
            },
            RDF_NOWORLDMODEL,
            true,
            &dlights[..],
        ),
    ];

    for (_, ent, rdflags, has_grid, dls) in &ent_cases {
        let _ = writeln!(input, "SETUP_ENTITY {} {}", ent.renderfx, rdflags);
        for f in [
            ent.origin[0],
            ent.origin[1],
            ent.origin[2],
            ent.lighting_origin[0],
            ent.lighting_origin[1],
            ent.lighting_origin[2],
        ] {
            push_hex_f32(&mut input, f);
            input.push(' ');
        }
        for row in &ent.axis {
            for f in row {
                push_hex_f32(&mut input, *f);
                input.push(' ');
            }
        }
        let has_grid_int = i32::from(*has_grid);
        let _ = writeln!(input, "{has_grid_int} {}", dls.len());
        for dl in *dls {
            for f in [
                dl.origin[0],
                dl.origin[1],
                dl.origin[2],
                dl.color[0],
                dl.color[1],
                dl.color[2],
                dl.radius,
            ] {
                push_hex_f32(&mut input, f);
                input.push(' ');
            }
            input.push('\n');
        }
    }

    let output = run_c_ref(&bin, &input);
    let mut tokens = output.split_whitespace();
    let next_f32 = |it: &mut std::str::SplitWhitespace<'_>| -> f32 {
        let tok = it
            .next()
            .unwrap_or_else(|| panic!("unexpected EOF in C light output"));
        parse_hex_f32(tok)
    };

    for (idx, &pt) in sample_points.iter().enumerate() {
        let c_amb = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_directed = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_light_dir = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let r = grid.light_for_point(pt);
        for c in 0..3 {
            assert_approx_f32(
                r.ambient_light[c],
                c_amb[c],
                1e-4,
                &format!("point[{idx}].ambient[{c}]"),
            );
            assert_approx_f32(
                r.directed_light[c],
                c_directed[c],
                1e-4,
                &format!("point[{idx}].directed[{c}]"),
            );
            assert_approx_f32(
                r.light_dir[c],
                c_light_dir[c],
                1e-4,
                &format!("point[{idx}].light_dir[{c}]"),
            );
        }
    }

    let params = LightingParams::default();
    for (name, ent, rdflags, has_grid, dls) in &ent_cases {
        let c_amb = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_directed = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_light_dir = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_int = [
            parse_u8(tokens.next().unwrap_or("0")),
            parse_u8(tokens.next().unwrap_or("0")),
            parse_u8(tokens.next().unwrap_or("0")),
            parse_u8(tokens.next().unwrap_or("255")),
        ];
        let r: EntityLight = setup_entity_lighting(
            ent,
            *rdflags,
            if *has_grid { Some(&grid) } else { None },
            dls,
            &params,
        );
        for c in 0..3 {
            assert_approx_f32(
                r.ambient_light[c],
                c_amb[c],
                1e-4,
                &format!("{name}: ambient[{c}]"),
            );
            assert_approx_f32(
                r.directed_light[c],
                c_directed[c],
                1e-4,
                &format!("{name}: directed[{c}]"),
            );
            assert_approx_f32(
                r.light_dir[c],
                c_light_dir[c],
                1e-4,
                &format!("{name}: light_dir[{c}]"),
            );
            assert!(
                r.ambient_light_int[c].abs_diff(c_int[c]) <= 1,
                "{name}: ambient_light_int[{c}] rust={} c={}",
                r.ambient_light_int[c],
                c_int[c]
            );
        }
        assert_eq!(r.ambient_light_int[3], c_int[3]);
    }

    // Verify transform_dlights and dlight_surface_mask.
    let mut td = dlights;
    transform_dlights(
        &mut td,
        [10.0, 0.0, 0.0],
        &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );
    assert_approx_f32(td[0].transformed[0], 30.0, 1e-5, "dlight[0].transformed[0]");
    let mask_near = dlight_surface_mask(&td, &[[-10.0, -10.0, -10.0], [50.0, 50.0, 50.0]]);
    assert_eq!(mask_near, 0b11);
    let mask_far = dlight_surface_mask(&td, &[[1000.0, 1000.0, 1000.0], [1100.0, 1100.0, 1100.0]]);
    assert_eq!(mask_far, 0);

    // Verify lat_lng_to_normal produces unit vectors.
    let n = lat_lng_to_normal(0, 64);
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    assert_approx_f32(len, 1.0, 1e-4, "lat_lng_to_normal unit length");
}

fn read_le_i32(bytes: &[u8], offset: usize) -> i32 {
    let slice = &bytes[offset..offset + 4];
    i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn read_le_f32(bytes: &[u8], offset: usize) -> f32 {
    let slice = &bytes[offset..offset + 4];
    f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn bsp_lump(bsp: &[u8], lump_index: usize) -> &[u8] {
    let dir_offset = 8 + lump_index * 8;
    let ofs = usize::try_from(read_le_i32(bsp, dir_offset)).unwrap_or(0);
    let len = usize::try_from(read_le_i32(bsp, dir_offset + 4)).unwrap_or(0);
    &bsp[ofs..ofs + len]
}

#[expect(
    clippy::too_many_lines,
    reason = "asset-gated differential test over all q3dm1.bsp patches and lightgrid"
)]
#[test]
fn q3dm1_patches_and_lightgrid_match_c() {
    use std::fmt::Write as _;

    let baseq3 = Path::new(ASSET_DIR);
    if !baseq3.is_dir() {
        return;
    }

    let paks = PakSet::open(baseq3)
        .unwrap_or_else(|err| panic!("failed to open {}: {err}", baseq3.display()));
    let bsp = paks
        .read_file("maps/q3dm1.bsp")
        .unwrap_or_else(|err| panic!("failed to read maps/q3dm1.bsp: {err}"))
        .unwrap_or_else(|| panic!("maps/q3dm1.bsp not found in pak set"));

    assert_eq!(&bsp[0..4], b"IBSP");
    assert_eq!(read_le_i32(&bsp, 4), 46);

    let models_lump = bsp_lump(&bsp, 7);
    let world_mins = [
        read_le_f32(models_lump, 0),
        read_le_f32(models_lump, 4),
        read_le_f32(models_lump, 8),
    ];
    let world_maxs = [
        read_le_f32(models_lump, 12),
        read_le_f32(models_lump, 16),
        read_le_f32(models_lump, 20),
    ];

    let lightgrid_lump = bsp_lump(&bsp, 15);
    let grid_size = [64.0_f32, 64.0, 128.0];
    let grid = LightGrid::from_lump(lightgrid_lump, world_mins, world_maxs, grid_size)
        .unwrap_or_else(|| panic!("q3dm1 LUMP_LIGHTGRID failed to parse"));

    let drawverts_lump = bsp_lump(&bsp, 10);
    let surfaces_lump = bsp_lump(&bsp, 13);
    let num_surfaces = surfaces_lump.len() / 104;

    let mut patches = Vec::new();
    for s in 0..num_surfaces {
        let base = s * 104;
        let surface_type = read_le_i32(surfaces_lump, base + 8);
        if surface_type != 2 {
            continue;
        }
        let first_vert = usize::try_from(read_le_i32(surfaces_lump, base + 12)).unwrap_or(0);
        let patch_width = usize::try_from(read_le_i32(surfaces_lump, base + 96)).unwrap_or(0);
        let patch_height = usize::try_from(read_le_i32(surfaces_lump, base + 100)).unwrap_or(0);
        if patch_width == 0 || patch_height == 0 {
            continue;
        }
        let mut pts = Vec::with_capacity(patch_width * patch_height);
        for v_idx in 0..(patch_width * patch_height) {
            let vbase = (first_vert + v_idx) * 44;
            pts.push(DrawVert {
                xyz: [
                    read_le_f32(drawverts_lump, vbase),
                    read_le_f32(drawverts_lump, vbase + 4),
                    read_le_f32(drawverts_lump, vbase + 8),
                ],
                st: [
                    read_le_f32(drawverts_lump, vbase + 12),
                    read_le_f32(drawverts_lump, vbase + 16),
                ],
                lightmap: [
                    read_le_f32(drawverts_lump, vbase + 20),
                    read_le_f32(drawverts_lump, vbase + 24),
                ],
                normal: [
                    read_le_f32(drawverts_lump, vbase + 28),
                    read_le_f32(drawverts_lump, vbase + 32),
                    read_le_f32(drawverts_lump, vbase + 36),
                ],
                color: [
                    drawverts_lump[vbase + 40],
                    drawverts_lump[vbase + 41],
                    drawverts_lump[vbase + 42],
                    drawverts_lump[vbase + 43],
                ],
            });
        }
        patches.push((patch_width, patch_height, pts));
    }
    assert!(!patches.is_empty(), "expected patches in q3dm1.bsp");

    let mut input = String::new();
    for (w, h, pts) in &patches {
        append_subdiv_cmd(&mut input, *w, *h, pts, DEFAULT_SUBDIVISIONS);
    }

    let [nx, ny, nz] = grid.bounds();
    let sample_pts = [
        [0.0_f32, 0.0, 64.0],
        [
            f32::midpoint(world_mins[0], world_maxs[0]),
            f32::midpoint(world_mins[1], world_maxs[1]),
            f32::midpoint(world_mins[2], world_maxs[2]),
        ],
        [
            world_mins[0] + 128.0,
            world_mins[1] + 128.0,
            world_mins[2] + 128.0,
        ],
        [
            world_maxs[0] - 128.0,
            world_maxs[1] - 128.0,
            world_maxs[2] - 128.0,
        ],
    ];
    let _ = write!(input, "LIGHTGRID {nx} {ny} {nz} ");
    for f in [
        grid.origin()[0],
        grid.origin()[1],
        grid.origin()[2],
        grid_size[0],
        grid_size[1],
        grid_size[2],
        0.6_f32,
        1.0_f32,
    ] {
        push_hex_f32(&mut input, f);
        input.push(' ');
    }
    let _ = writeln!(input, "{}", sample_pts.len());
    for byte in lightgrid_lump {
        let _ = write!(input, "{byte:02x} ");
    }
    input.push('\n');
    for pt in &sample_pts {
        for f in pt {
            push_hex_f32(&mut input, *f);
            input.push(' ');
        }
        input.push('\n');
    }

    let bin = compile_c_ref();
    let output = run_c_ref(&bin, &input);
    let mut tokens = output.split_whitespace();

    for (idx, (w, h, pts)) in patches.iter().enumerate() {
        let c_grid = parse_c_grid(&mut tokens);
        let r_grid = subdivide_patch_to_grid(*w, *h, pts);
        assert_grid_matches(&r_grid, &c_grid, &format!("q3dm1_patch_{idx}"));
    }

    let next_f32 = |it: &mut std::str::SplitWhitespace<'_>| -> f32 {
        let tok = it
            .next()
            .unwrap_or_else(|| panic!("unexpected EOF in q3dm1 C light output"));
        parse_hex_f32(tok)
    };
    for (idx, &pt) in sample_pts.iter().enumerate() {
        let c_amb = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_directed = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let c_light_dir = [
            next_f32(&mut tokens),
            next_f32(&mut tokens),
            next_f32(&mut tokens),
        ];
        let r = grid.light_for_point(pt);
        for c in 0..3 {
            assert_approx_f32(
                r.ambient_light[c],
                c_amb[c],
                1e-4,
                &format!("q3dm1_point[{idx}].ambient[{c}]"),
            );
            assert_approx_f32(
                r.directed_light[c],
                c_directed[c],
                1e-4,
                &format!("q3dm1_point[{idx}].directed[{c}]"),
            );
            assert_approx_f32(
                r.light_dir[c],
                c_light_dir[c],
                1e-4,
                &format!("q3dm1_point[{idx}].light_dir[{c}]"),
            );
        }
    }
}
